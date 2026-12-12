//! C/C++ code intelligence in the diff: go to definition, find usages and
//! symbol info for a symbol on the cursor line, answered by clangd through
//! [`crate::lsp`]. Also `:lsp` (status, restart, stop) and `:lsp cmake`.
//!
//! The rules of `crate::lsp` hold here too, and this module is where the
//! first two are kept for the UI:
//!
//! - **Nothing happens until asked.** [`LspState`] holds no client until a
//!   lookup or an `:lsp` command needs one, and building the client starts
//!   nothing either. The status-bar hint looks at a file name and nothing
//!   else.
//! - **The main thread never waits on the server.** A lookup resolves the
//!   symbol and the document text, hands the query to the client and
//!   returns; [`App::poll_lsp`] takes the answer on a later tick. The one
//!   read done here is the document itself, a single file of bounded size
//!   (a `git show` for a committed revision).
//!
//! The diff cursor has a line and no column, so a lookup starts by
//! choosing a symbol on the line: the identifier under the last mouse
//! click when that click is on the cursor row, else the line's one
//! identifier, else a one-key picker over its identifiers. The column sent
//! to the server is then found on the *document's* line, not the displayed
//! one (which has its tabs expanded).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use super::{
    AnnotatedLine, App, ChoiceOption, ChoicePrompt, ChoiceThen, DiffSource, FindHit, InputMode,
    ResultList, SelPoint,
};
use crate::config::LspConfig;
use crate::forge::local_git::read_blob;
use crate::lsp::cmake::{self, CmakeOutcome};
use crate::lsp::symbol::{self, Ident};
use crate::lsp::transport::Connector;
use crate::lsp::{
    ClientConfig, DocumentPosition, Event, Hit, LspClient, Query, QueryResult, RequestId,
    ServerState, StateDir, is_c_family,
};
use crate::model::LineSide;

/// A document larger than this is not sent to the server: reading it would
/// hold the main thread, and the server would parse it on every request.
pub const MAX_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;

/// Documents whose text is kept, so asking twice about one file reads it
/// once and the client sees the same text again.
const MAX_CACHED_DOCUMENTS: usize = 8;

/// How long a result stays in the message bar. A signature takes longer to
/// read than "Saved".
const RESULT_MESSAGE_TTL: Duration = Duration::from_secs(8);

/// Keys of the symbol picker, in order: digits, then letters. `y` and `n`
/// answer every confirm prompt, so they are not offered.
pub(in crate::app) const PICK_KEYS: &str = "123456789abcdefghijklmopqrstuvwxz";

const MSG_DISABLED: &str =
    "Code intelligence is off: set enabled = true under [lsp] in the config to use it";
const MSG_NO_CHECKOUT: &str =
    "Code intelligence needs a local checkout of the repository; this review has none";
const MSG_NOT_ON_CODE: &str = "Put the cursor on a line of code to look up a symbol";
const MSG_NO_REVIEW: &str = "Code intelligence works on a diff: open a review first";
const MSG_NO_SYMBOL: &str =
    "No symbol on this line to look up (keywords, numbers and strings do not count)";
const MSG_NO_STATE_DIR: &str = "Code intelligence has nowhere to keep its state: no cache directory on this platform (set TUICR_LSP_STATE_DIR)";

/// What is asked about a symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspOp {
    Definition,
    Usages,
    /// `full` opens the whole text; otherwise one line goes to the message
    /// bar.
    Info {
        full: bool,
    },
}

impl LspOp {
    /// `Definition of`, as in "Definition of x".
    fn phrase(self) -> &'static str {
        match self {
            LspOp::Definition => "Definition of",
            LspOp::Usages => "Usages of",
            LspOp::Info { .. } => "Info on",
        }
    }
}

/// A request the server has not answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspPending {
    pub id: RequestId,
    pub op: LspOp,
    pub symbol: String,
    /// Asked by name across the project (`workspace/symbol`), because the
    /// line has no place in the reviewed revision.
    pub by_name: bool,
    /// The file (as the diff names it) and new-side line asked from.
    origin: Option<(PathBuf, u32)>,
    /// The directory the diff's paths are under.
    base: PathBuf,
    /// The submodule under review, relative to the repository root.
    submodule: Option<PathBuf>,
    /// The review the question was asked in. An answer is for that review
    /// and no other (see [`same_review`]).
    review: DiffSource,
    pub started: Instant,
}

/// An answer waiting for the diff to be on screen again.
struct LspReady {
    pending: LspPending,
    result: QueryResult,
    caveat: Option<String>,
}

/// A line of code a symbol is looked up on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CodeLine {
    /// The file as the diff names it.
    display_path: PathBuf,
    /// Its path in the reviewed revision.
    new_path: PathBuf,
    /// The row's text as displayed (tabs expanded).
    content: String,
    /// The line's number in the reviewed revision; `None` on a row only
    /// the old side has.
    new_lineno: Option<u32>,
}

/// The symbol picker's choices and what they are for.
struct SymbolPick {
    op: LspOp,
    line: CodeLine,
    idents: Vec<Ident>,
}

/// Where the last mouse click in the diff landed, with the row's text at
/// the time so a click made before the diff changed is not trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffClick {
    point: SelPoint,
    content: String,
}

/// Which revision the diff's new side shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NewSide {
    Worktree,
    /// The index (a staged review).
    Index,
    Commit(String),
}

struct CachedDocument {
    path: PathBuf,
    /// The commit the text is from; `None` for the working tree.
    commit: Option<String>,
    /// Modification time and length of the worktree file when read.
    stamp: Option<(Option<SystemTime>, u64)>,
    text: Arc<str>,
}

/// The repository as code intelligence sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LspRoots {
    /// The worktree root: the server's root and working directory.
    root: PathBuf,
    /// The directory the diff's paths are relative to: the root, or the
    /// submodule under review.
    base: PathBuf,
    submodule: Option<PathBuf>,
}

/// Runs the CMake configure. A seam, so tests do not run CMake.
pub(crate) type CmakeRunner =
    Arc<dyn Fn(&Path, &StateDir, &[String], &AtomicBool) -> CmakeOutcome + Send + Sync>;

/// Makes the connection to a server. A seam, so tests script one.
pub(crate) type ConnectorFactory = Box<dyn FnMut() -> Box<dyn Connector>>;

/// A `:lsp cmake` run on its worker thread. Dropping it stops CMake.
struct CmakeRun {
    cancel: Arc<AtomicBool>,
    outcome: Receiver<CmakeOutcome>,
    thread: Option<JoinHandle<()>>,
    started: Instant,
}

impl Drop for CmakeRun {
    fn drop(&mut self) {
        // The run notices the flag within a moment and kills CMake, so the
        // join is short; it is what keeps a child from outliving tuicr.
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the full-screen details view shows in place of the current error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailsView {
    /// The code-intelligence status, read afresh for every frame.
    LspStatus,
    Text {
        title: String,
        text: String,
    },
}

/// Code-intelligence state on [`App`]. Empty until the first lookup.
pub struct LspState {
    /// `[lsp]` from the config.
    pub config: LspConfig,
    client: Option<LspClient>,
    pending: Option<LspPending>,
    ready: Option<LspReady>,
    pick: Option<SymbolPick>,
    last_click: Option<DiffClick>,
    documents: Vec<CachedDocument>,
    /// The server's state as last reported, for the spinner's wording.
    server_state: ServerState,
    /// The reason given with the last failed request, so the server's own
    /// report of the same failure is not shown on top of it.
    last_failure: Option<String>,
    cmake: Option<CmakeRun>,
    /// How the last `:lsp cmake` ended, for the status view.
    cmake_last: Option<String>,
    spinner_frame: Option<u128>,
    /// Where state directories go; `None` is the user's cache directory.
    state_base: Option<PathBuf>,
    connector: Option<ConnectorFactory>,
    cmake_runner: Option<CmakeRunner>,
}

impl Default for LspState {
    fn default() -> Self {
        Self {
            config: LspConfig::default(),
            client: None,
            pending: None,
            ready: None,
            pick: None,
            last_click: None,
            documents: Vec::new(),
            server_state: ServerState::Off,
            last_failure: None,
            cmake: None,
            cmake_last: None,
            spinner_frame: None,
            state_base: None,
            connector: None,
            cmake_runner: None,
        }
    }
}

impl LspState {
    /// The request in flight, if any.
    pub fn pending(&self) -> Option<&LspPending> {
        self.pending.as_ref()
    }

    /// Whether a client exists (it may not have started a server).
    pub fn has_client(&self) -> bool {
        self.client.is_some()
    }

    /// Whether `:lsp cmake` is running.
    pub fn cmake_running(&self) -> bool {
        self.cmake.is_some()
    }

    /// Keep state under `base` and reach servers through `connector`.
    #[cfg(test)]
    pub(crate) fn use_test_server(&mut self, base: PathBuf, connector: ConnectorFactory) {
        self.state_base = Some(base);
        self.connector = Some(connector);
    }

    #[cfg(test)]
    pub(crate) fn use_cmake_runner(&mut self, runner: CmakeRunner) {
        self.cmake_runner = Some(runner);
    }

    #[cfg(test)]
    pub(crate) fn client(&self) -> Option<&LspClient> {
        self.client.as_ref()
    }
}

/// Whether two diff sources are the same review. A pull request is the
/// same one while its repository, number and head are (its title or state
/// may be refreshed under a lookup); anything else has to match exactly.
fn same_review(asked_in: &DiffSource, current: &DiffSource) -> bool {
    match (asked_in, current) {
        (DiffSource::PullRequest(a), DiffSource::PullRequest(b)) => a.key == b.key,
        _ => asked_in == current,
    }
}

/// `text` clipped to `max` characters, with an ellipsis when cut.
fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// `message`, with the reason the answer may be incomplete after it.
fn with_caveat(message: String, caveat: Option<&str>) -> String {
    match caveat {
        Some(caveat) => format!("{message} ({caveat})"),
        None => message,
    }
}

/// A result location as the results view lists it: the path as the diff
/// would name it when the file is under the review's base directory, the
/// absolute path otherwise.
fn find_hit(hit: &Hit, submodule: Option<&Path>) -> FindHit {
    let path = match (&hit.rel_path, submodule) {
        (Some(rel), None) => rel.clone(),
        (Some(rel), Some(sub)) => rel
            .strip_prefix(sub)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| hit.path.clone()),
        (None, _) => hit.path.clone(),
    };
    // A file that could not be read has no line to show; say what the
    // symbol is instead.
    let text = if hit.text.is_empty() {
        match (&hit.symbol, &hit.container) {
            (Some(symbol), Some(container)) => {
                format!("{} {container}::{}", symbol.kind, symbol.name)
            }
            (Some(symbol), None) => format!("{} {}", symbol.kind, symbol.name),
            (None, Some(container)) => format!("in {container}"),
            (None, None) => String::new(),
        }
    } else {
        hit.text.clone()
    };
    FindHit {
        path,
        line: hit.line,
        column: hit.column,
        text,
    }
}

impl App {
    // ── Entry points ─────────────────────────────────────────────────────

    /// `<leader>d` / `:def [name]`: go to the definition of a symbol on the
    /// cursor line.
    pub fn lsp_definition(&mut self, name: Option<&str>) {
        self.lsp_lookup(LspOp::Definition, name);
    }

    /// `<leader>u` / `:usages [name]`: list every use of a symbol on the
    /// cursor line.
    pub fn lsp_usages(&mut self, name: Option<&str>) {
        self.lsp_lookup(LspOp::Usages, name);
    }

    /// `<leader>i` / `:info [name]`: what a symbol on the cursor line is.
    /// `full` (`:info!`) opens the whole text.
    pub fn lsp_info(&mut self, name: Option<&str>, full: bool) {
        self.lsp_lookup(LspOp::Info { full }, name);
    }

    /// Whether the status bar should offer the lookup keys: the diff is
    /// focused on a C-family file and code intelligence is on. Looks at
    /// the file's name only.
    pub fn lsp_hints_apply(&self) -> bool {
        self.lsp.config.enabled
            && self.focused_panel == super::FocusedPanel::Diff
            && self
                .diff_files
                .get(self.diff_state.current_file_idx)
                .is_some_and(|file| !file.is_commit_message && is_c_family(file.display_path()))
    }

    /// Remember where a mouse click landed in the diff: a lookup on that
    /// row takes the identifier under it.
    pub fn note_diff_click(&mut self, point: SelPoint) {
        if !self.lsp.config.enabled {
            return;
        }
        self.lsp.last_click =
            self.content_for_side(point.annotation_idx, point.side)
                .map(|content| DiffClick {
                    point,
                    content: content.to_string(),
                });
    }

    /// What is running, for the status bar's spinner: a label and how long
    /// it has been going.
    pub fn lsp_activity(&self) -> Option<(String, Duration)> {
        if let Some(pending) = &self.lsp.pending {
            let starting = if self.lsp.server_state == ServerState::Starting {
                " (starting clangd)"
            } else {
                ""
            };
            return Some((
                format!(
                    "{} {}\u{2026}{starting}",
                    pending.op.phrase(),
                    clip_chars(&pending.symbol, 40)
                ),
                pending.started.elapsed(),
            ));
        }
        self.lsp.cmake.as_ref().map(|run| {
            (
                "cmake configuring\u{2026}".to_string(),
                run.started.elapsed(),
            )
        })
    }

    // ── Choosing the symbol ──────────────────────────────────────────────

    fn lsp_lookup(&mut self, op: LspOp, name: Option<&str>) {
        if !self.lsp.config.enabled {
            self.set_warning(MSG_DISABLED);
            return;
        }
        if !matches!(self.input_mode, InputMode::Normal | InputMode::FindResults) {
            self.set_warning(MSG_NO_REVIEW);
            return;
        }

        // A name given on the command line: on this line when it is there,
        // by name across the project otherwise.
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
            let name = name.rsplit("::").next().unwrap_or(name).to_string();
            match self.lsp_code_line(self.effective_cursor_side()) {
                Ok(line) => {
                    let on_line = symbol::identifiers(&line.content)
                        .into_iter()
                        .find(|ident| ident.name == name);
                    self.lsp_request(op, &line, &name, on_line.map(|ident| ident.occurrence));
                }
                Err(why) => self.set_warning(why),
            }
            return;
        }

        // The identifier under the last click, when the click is on this
        // row and on an identifier.
        if let Some((side, char_offset)) = self.lsp_click_on_cursor_row()
            && let Ok(line) = self.lsp_code_line(side)
            && let Some(ident) = symbol::identifier_at_char(&line.content, char_offset)
        {
            self.lsp_request(op, &line, &ident.name, Some(ident.occurrence));
            return;
        }

        let line = match self.lsp_code_line(self.effective_cursor_side()) {
            Ok(line) => line,
            Err(why) => {
                self.set_warning(why);
                return;
            }
        };
        let mut idents = symbol::candidates(&line.content);
        match idents.len() {
            0 => self.set_warning(MSG_NO_SYMBOL),
            1 => {
                let ident = idents.remove(0);
                self.lsp_request(op, &line, &ident.name, Some(ident.occurrence));
            }
            _ => self.lsp_open_picker(op, line, idents),
        }
    }

    /// The code line under the diff cursor, read from `side` where the row
    /// has two. `Err` says why there is nothing to look up.
    fn lsp_code_line(&self, side: LineSide) -> Result<CodeLine, String> {
        let cursor = self.diff_state.cursor_line;
        let file_idx = match self.line_annotations.get(cursor) {
            Some(
                AnnotatedLine::DiffLine { file_idx, .. }
                | AnnotatedLine::SideBySideLine { file_idx, .. },
            ) => *file_idx,
            Some(AnnotatedLine::ExpandedContext { gap_id, .. }) => gap_id.file_idx,
            _ => return Err(MSG_NOT_ON_CODE.to_string()),
        };
        let (Some(file), Some(line)) = (
            self.diff_files.get(file_idx),
            self.diff_line_for_side(cursor, side),
        ) else {
            return Err(MSG_NOT_ON_CODE.to_string());
        };
        if file.is_commit_message || file.is_binary {
            return Err(MSG_NOT_ON_CODE.to_string());
        }
        let display_path = file.display_path().clone();
        if !is_c_family(&display_path) {
            return Err(format!(
                "Code intelligence covers C, C++ and Objective-C files; {} is not one",
                display_path.display()
            ));
        }
        Ok(CodeLine {
            new_path: file
                .new_path
                .clone()
                .unwrap_or_else(|| display_path.clone()),
            display_path,
            content: line.content.clone(),
            new_lineno: line.new_lineno,
        })
    }

    /// The side and character offset of a mouse position on the cursor
    /// row: the start of a selection, else the last click. `None` when
    /// neither is on this row, or the row has changed since.
    pub(in crate::app) fn lsp_click_on_cursor_row(&self) -> Option<(LineSide, usize)> {
        let cursor = self.diff_state.cursor_line;
        let point = match self.visual_selection {
            Some(selection) => selection.ordered().0,
            None => {
                let click = self.lsp.last_click.as_ref()?;
                if self.content_for_side(click.point.annotation_idx, click.point.side)
                    != Some(click.content.as_str())
                {
                    return None;
                }
                click.point
            }
        };
        if point.annotation_idx != cursor {
            return None;
        }
        // In side-by-side a row may have one side only; a click on the
        // blank half is not a click on the other half's text.
        if let Some(AnnotatedLine::SideBySideLine {
            del_line_idx,
            add_line_idx,
            ..
        }) = self.line_annotations.get(cursor)
        {
            let has_side = match point.side {
                LineSide::Old => del_line_idx.is_some(),
                LineSide::New => add_line_idx.is_some(),
            };
            if !has_side {
                return None;
            }
        }
        Some((point.side, point.char_offset))
    }

    fn lsp_open_picker(&mut self, op: LspOp, line: CodeLine, mut idents: Vec<Ident>) {
        let total = idents.len();
        idents.truncate(PICK_KEYS.chars().count());
        let options: Vec<ChoiceOption> = PICK_KEYS
            .chars()
            .zip(&idents)
            .map(|(key, ident)| ChoiceOption {
                key,
                label: "",
                description: ident.name.clone(),
            })
            .collect();
        let mut detail = vec![clip_chars(line.content.trim(), 100)];
        if total > idents.len() {
            let command = match op {
                LspOp::Definition => "def",
                LspOp::Usages => "usages",
                LspOp::Info { .. } => "info",
            };
            detail.push(format!(
                "\u{2026} and {} more: name one with :{command} <name>",
                total - idents.len()
            ));
        }
        let prompt = ChoicePrompt {
            heading: " Symbol ",
            title: format!("{} which symbol?", op.phrase()),
            detail,
            options,
            default: '1',
            then: ChoiceThen::LspSymbol,
            return_mode: self.input_mode,
        };
        self.lsp.pick = Some(SymbolPick { op, line, idents });
        self.open_choice(prompt);
    }

    /// A key on the symbol picker (the prompt has already closed).
    pub(in crate::app) fn lsp_pick_symbol(&mut self, key: char) {
        let Some(pick) = self.lsp.pick.take() else {
            return;
        };
        let chosen = PICK_KEYS
            .chars()
            .position(|candidate| candidate == key)
            .and_then(|index| pick.idents.get(index));
        if let Some(ident) = chosen {
            self.lsp_request(pick.op, &pick.line, &ident.name, Some(ident.occurrence));
        }
    }

    /// Esc on the symbol picker.
    pub(in crate::app) fn lsp_cancel_pick(&mut self) {
        self.lsp.pick = None;
    }

    // ── Asking ───────────────────────────────────────────────────────────

    /// Ask about `name` on `line`. `occurrence` says which appearance of
    /// the name on the line is meant; `None` means the name is not on the
    /// line at all, and the question goes to the project by name.
    fn lsp_request(&mut self, op: LspOp, line: &CodeLine, name: &str, occurrence: Option<usize>) {
        let roots = match self.lsp_roots() {
            Ok(roots) => roots,
            Err(why) => {
                self.set_warning(why);
                return;
            }
        };
        let mut origin = None;
        let query = match (line.new_lineno, occurrence) {
            (Some(lineno), Some(occurrence)) => {
                let text = match self.lsp_document_text(&roots, &line.new_path) {
                    Ok(text) => text,
                    Err(why) => {
                        self.set_warning(why);
                        return;
                    }
                };
                let Ok(byte_offset) = symbol::locate(&text, lineno, name, occurrence) else {
                    self.set_warning(format!(
                        "`{name}` is not on line {lineno} of {}: the file no longer matches the diff (:e reloads it)",
                        line.display_path.display()
                    ));
                    return;
                };
                origin = Some((line.display_path.clone(), lineno));
                let position = DocumentPosition {
                    path: roots.base.join(&line.new_path),
                    text,
                    line: lineno,
                    byte_offset,
                };
                match op {
                    LspOp::Definition => Query::Definition(position),
                    LspOp::Usages => Query::References(position),
                    LspOp::Info { .. } => Query::Hover(position),
                }
            }
            // A row only the old side has, or a name that is not on the
            // line: there is no position to ask about, so ask by name.
            _ => Query::WorkspaceSymbol {
                name: name.to_string(),
                exact: true,
            },
        };
        let by_name = matches!(query, Query::WorkspaceSymbol { .. });

        let client = match self.lsp_client(&roots.root) {
            Ok(client) => client,
            Err(why) => {
                self.set_warning(why);
                return;
            }
        };
        let id = client.supersede(query);
        self.lsp.pending = Some(LspPending {
            id,
            op,
            symbol: name.to_string(),
            by_name,
            origin,
            base: roots.base,
            submodule: roots.submodule,
            review: self.diff_source.clone(),
            started: Instant::now(),
        });
        self.lsp.ready = None;
        self.lsp.last_failure = None;
        // The spinner takes the message's place until the answer is in.
        self.message = None;
    }

    /// The worktree the review reads from. In pull request mode
    /// `vcs_info.root_path` is the forge identity, not a directory; the
    /// backend's local checkout stands in when there is one.
    fn lsp_roots(&self) -> Result<LspRoots, String> {
        let root = if self.vcs_info.root_path.is_absolute() {
            self.vcs_info.root_path.clone()
        } else {
            self.forge_backend
                .as_deref()
                .and_then(|backend| backend.local_checkout_path())
                .filter(|path| path.is_absolute())
                .ok_or_else(|| MSG_NO_CHECKOUT.to_string())?
        };
        // A submodule review's paths are relative to the submodule.
        let submodule = self.submodule_review_path();
        let base = match &submodule {
            Some(sub) => root.join(sub),
            None => root.clone(),
        };
        Ok(LspRoots {
            root,
            base,
            submodule,
        })
    }

    /// The client for the worktree at `root`, made on first use. Making it
    /// starts nothing. A client for another worktree is shut down first,
    /// and one whose worker thread is gone (it panicked, and cannot be
    /// brought back) is replaced, so a lookup or `:lsp restart` after a
    /// crash starts over instead of failing for the rest of the session.
    fn lsp_client(&mut self, root: &Path) -> Result<&mut LspClient, String> {
        let stale = self.lsp.client.as_ref().is_some_and(|client| {
            client.config().given_root != root
                || (!client.has_started()
                    && matches!(client.status().state, ServerState::Failed(_)))
        });
        if stale {
            if let Some(old) = self.lsp.client.take() {
                old.discard();
            }
            self.lsp_forget_requests();
        }
        if self.lsp.client.is_none() {
            let config = match &self.lsp.state_base {
                Some(base) => ClientConfig::clangd(root, base, &self.lsp.config),
                None => ClientConfig::clangd_default(root, &self.lsp.config)
                    .ok_or_else(|| MSG_NO_STATE_DIR.to_string())?,
            };
            let client = match self.lsp.connector.as_mut() {
                Some(connect) => LspClient::with_connector(config, connect()),
                None => LspClient::new(config),
            };
            self.lsp.server_state = ServerState::Off;
            self.lsp.client = Some(client);
        }
        self.lsp
            .client
            .as_mut()
            .ok_or_else(|| MSG_NO_STATE_DIR.to_string())
    }

    fn lsp_forget_requests(&mut self) {
        self.lsp.pending = None;
        self.lsp.ready = None;
        self.lsp.documents.clear();
    }

    /// Which revision the new side of the diff shows.
    fn lsp_new_side(&self) -> NewSide {
        match &self.diff_source {
            DiffSource::CommitRange(_) => match self.ref_commit() {
                Some(commit) => NewSide::Commit(commit.to_string()),
                None => NewSide::Worktree,
            },
            DiffSource::PullRequest(pr) => NewSide::Commit(pr.key.head_sha.clone()),
            DiffSource::Staged => NewSide::Index,
            DiffSource::Submodule(sub) if sub.staged => NewSide::Index,
            _ => NewSide::Worktree,
        }
    }

    /// The text of `rel_path` in the reviewed revision: the server is sent
    /// exactly this, so positions in it are positions in the diff's new
    /// side. A committed revision is read from git; when git does not have
    /// it (another VCS, a pull request head that was never fetched) the
    /// worktree file stands in, and the caller's check that the symbol is
    /// on the line catches a file that differs there.
    fn lsp_document_text(&mut self, roots: &LspRoots, rel_path: &Path) -> Result<Arc<str>, String> {
        let path = roots.base.join(rel_path);
        let too_large = |bytes: u64| {
            format!(
                "{} is too large for code intelligence ({}; the limit is {})",
                rel_path.display(),
                megabytes(bytes),
                megabytes(MAX_DOCUMENT_BYTES)
            )
        };
        match self.lsp_new_side() {
            NewSide::Commit(commit) => {
                if let Some(cached) =
                    self.lsp.documents.iter().find(|doc| {
                        doc.path == path && doc.commit.as_deref() == Some(commit.as_str())
                    })
                {
                    return Ok(Arc::clone(&cached.text));
                }
                if let Some(text) = read_blob(&roots.base, &commit, rel_path) {
                    if text.len() as u64 > MAX_DOCUMENT_BYTES {
                        return Err(too_large(text.len() as u64));
                    }
                    let text: Arc<str> = Arc::from(text);
                    self.lsp_cache_document(CachedDocument {
                        path,
                        commit: Some(commit),
                        stamp: None,
                        text: Arc::clone(&text),
                    });
                    return Ok(text);
                }
            }
            NewSide::Index => {
                // `:<path>` names the index's copy. It changes with every
                // `git add`, so it is read each time.
                if let Some(text) = read_blob(&roots.base, "", rel_path) {
                    if text.len() as u64 > MAX_DOCUMENT_BYTES {
                        return Err(too_large(text.len() as u64));
                    }
                    return Ok(Arc::from(text));
                }
            }
            NewSide::Worktree => {}
        }

        let meta = std::fs::metadata(&path)
            .map_err(|err| format!("Cannot read {}: {err}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("Cannot read {}: not a file", path.display()));
        }
        if meta.len() > MAX_DOCUMENT_BYTES {
            return Err(too_large(meta.len()));
        }
        let stamp = Some((meta.modified().ok(), meta.len()));
        if let Some(cached) = self
            .lsp
            .documents
            .iter()
            .find(|doc| doc.path == path && doc.commit.is_none() && doc.stamp == stamp)
        {
            return Ok(Arc::clone(&cached.text));
        }
        let bytes =
            std::fs::read(&path).map_err(|err| format!("Cannot read {}: {err}", path.display()))?;
        let text: Arc<str> = Arc::from(String::from_utf8_lossy(&bytes).as_ref());
        self.lsp_cache_document(CachedDocument {
            path,
            commit: None,
            stamp,
            text: Arc::clone(&text),
        });
        Ok(text)
    }

    fn lsp_cache_document(&mut self, document: CachedDocument) {
        let documents = &mut self.lsp.documents;
        documents.retain(|doc| !(doc.path == document.path && doc.commit == document.commit));
        if documents.len() >= MAX_CACHED_DOCUMENTS {
            documents.remove(0);
        }
        documents.push(document);
    }

    // ── Answers ──────────────────────────────────────────────────────────

    /// Main-loop tick: take what the client and a CMake run have to say.
    /// Returns whether the screen changed (or a spinner has to turn).
    pub fn poll_lsp(&mut self) -> bool {
        let mut changed = self.poll_lsp_cmake();
        changed |= self.lsp_drop_requests_of_another_review();

        let mut events = Vec::new();
        if let Some(client) = self.lsp.client.as_mut() {
            while let Some(event) = client.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            changed |= self.lsp_handle_event(event);
        }

        // An answer waits while something else has the screen (the command
        // line, a comment being written) and lands once the diff is back.
        if matches!(self.input_mode, InputMode::Normal | InputMode::FindResults)
            && let Some(ready) = self.lsp.ready.take()
        {
            changed = true;
            self.lsp_apply(ready);
        }

        // Redraw when the spinner's frame changes, not on every tick: a
        // frame lasts two ticks and a redraw rebuilds the whole diff.
        let frame = self
            .lsp_activity()
            .map(|(_, elapsed)| elapsed.as_millis() / 100);
        if frame != self.lsp.spinner_frame {
            self.lsp.spinner_frame = frame;
            changed = true;
        }
        changed
    }

    /// A lookup belongs to the review it was asked in. When another review
    /// has been loaded since (`:compare`, the commit selector, another
    /// pull request), the question is withdrawn and an answer already in
    /// hand is dropped: listed over the new review, or used to move its
    /// cursor, it would be about files and lines that review may not have.
    /// Reloading the same review keeps the lookup.
    fn lsp_drop_requests_of_another_review(&mut self) -> bool {
        let mut dropped = false;
        if self
            .lsp
            .pending
            .as_ref()
            .is_some_and(|pending| !same_review(&pending.review, &self.diff_source))
            && let Some(pending) = self.lsp.pending.take()
        {
            if let Some(client) = self.lsp.client.as_mut() {
                client.cancel(pending.id);
            }
            dropped = true;
        }
        if self
            .lsp
            .ready
            .as_ref()
            .is_some_and(|ready| !same_review(&ready.pending.review, &self.diff_source))
        {
            self.lsp.ready = None;
            dropped = true;
        }
        dropped
    }

    /// Take one event from the client. Returns whether anything on screen
    /// depends on it: an indexing server reports progress file by file,
    /// and a redraw rebuilds the whole diff, so news nobody is looking at
    /// does not ask for one.
    fn lsp_handle_event(&mut self, event: Event) -> bool {
        let status_shown = self.input_mode == InputMode::MessageDetails
            && self.details == Some(DetailsView::LspStatus);
        match event {
            Event::State(state) => {
                let mut changed = status_shown || self.lsp.pending.is_some();
                if let ServerState::Failed(why) = &state
                    && self.lsp.pending.is_none()
                    && self.lsp.last_failure.as_deref() != Some(why.as_str())
                {
                    // It went down with nobody waiting on it; the next
                    // request starts it again.
                    self.set_warning(format!(
                        "clangd is not running: {why} (:lsp has the details)"
                    ));
                    changed = true;
                }
                self.lsp.server_state = state;
                changed
            }
            Event::Index(_) => status_shown,
            Event::Reply {
                id, result, caveat, ..
            } => {
                // An answer to a question that has since been replaced is
                // dropped.
                if self
                    .lsp
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.id == id)
                    && let Some(pending) = self.lsp.pending.take()
                {
                    self.lsp.ready = Some(LspReady {
                        pending,
                        result,
                        caveat,
                    });
                }
                true
            }
            Event::Failed { id, error, .. } => {
                if self
                    .lsp
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.id == id)
                    && let Some(pending) = self.lsp.pending.take()
                {
                    let why = error.to_string();
                    self.set_error(format!(
                        "{} `{}` failed: {why}",
                        pending.op.phrase(),
                        pending.symbol
                    ));
                    self.lsp.last_failure = Some(why);
                }
                true
            }
        }
    }

    /// A message that stays long enough to read a signature.
    fn lsp_message(&mut self, text: String) {
        self.set_message(text);
        if let Some(message) = self.message.as_mut() {
            message.expires_at = Some(Instant::now() + RESULT_MESSAGE_TTL);
        }
    }

    fn lsp_apply(&mut self, ready: LspReady) {
        let LspReady {
            pending,
            result,
            caveat,
        } = ready;
        let caveat = caveat.as_deref();
        let symbol = pending.symbol.clone();
        match result {
            QueryResult::Hover(hover) => {
                let Some(hover) = hover else {
                    self.lsp_message(format!("No information for `{symbol}`"));
                    return;
                };
                let text = hover.plain_text();
                if matches!(pending.op, LspOp::Info { full: true }) {
                    if self.input_mode == InputMode::FindResults {
                        self.exit_find_results();
                    }
                    self.open_details(DetailsView::Text {
                        title: format!("Info on {symbol}"),
                        text,
                    });
                    return;
                }
                let summary = hover.summary();
                let more = text.lines().filter(|line| !line.trim().is_empty()).count() > 1;
                if summary.is_empty() {
                    self.lsp_message(format!("No information for `{symbol}`"));
                } else if more {
                    self.lsp_message(format!("{summary}  (:info! shows all)"));
                } else {
                    self.lsp_message(summary);
                }
            }
            QueryResult::Locations(hits) => {
                let hits: Vec<FindHit> = hits
                    .iter()
                    .map(|hit| find_hit(hit, pending.submodule.as_deref()))
                    .collect();
                self.lsp_apply_locations(&pending, hits, caveat);
            }
        }
    }

    fn lsp_apply_locations(
        &mut self,
        pending: &LspPending,
        hits: Vec<FindHit>,
        caveat: Option<&str>,
    ) {
        let symbol = &pending.symbol;
        if hits.is_empty() {
            let message = if pending.by_name {
                format!("No symbol named `{symbol}` found")
            } else {
                match pending.op {
                    LspOp::Definition => format!("No definition found for `{symbol}`"),
                    LspOp::Usages => format!("No usages of `{symbol}` found"),
                    LspOp::Info { .. } => format!("No information for `{symbol}`"),
                }
            };
            self.lsp_message(with_caveat(message, caveat));
            return;
        }

        // One definition, in a file the diff shows (not one a file-tree
        // filter hides): go there.
        if pending.op == LspOp::Definition
            && let [hit] = hits.as_slice()
            && let Some(file_idx) = self
                .diff_files
                .iter()
                .position(|file| file.display_path() == &hit.path)
            && self.file_idx_passes_filter(file_idx)
        {
            if self.input_mode == InputMode::FindResults {
                self.exit_find_results();
            }
            if pending.origin.as_ref() == Some(&(hit.path.clone(), hit.line)) {
                self.lsp_message(with_caveat(
                    format!("`{symbol}` is defined on this line"),
                    caveat,
                ));
                return;
            }
            self.message = None;
            self.jump_to_file(file_idx);
            self.go_to_source_line(hit.line, LineSide::New);
            // The jump may have had something to say (the line is not in
            // the diff); that is the more useful message.
            if self.message.is_none() {
                self.lsp_message(with_caveat(
                    format!(
                        "Definition of {symbol}: {}:{}",
                        hit.path.display(),
                        hit.line
                    ),
                    caveat,
                ));
            }
            return;
        }

        let count = hits.len();
        let title = if pending.by_name {
            format!("Symbols named {symbol} ({count})")
        } else {
            match pending.op {
                LspOp::Usages => format!("Usages of {symbol} ({count})"),
                LspOp::Definition | LspOp::Info { .. } => format!("Definition of {symbol}"),
            }
        };
        self.message = None;
        self.open_result_list(ResultList {
            title,
            note: caveat.map(str::to_string),
            root: Some(pending.base.clone()),
            hits,
        });
    }

    // ── The details view ─────────────────────────────────────────────────

    /// Show `view` full screen, scrollable, until `q` or Esc.
    pub fn open_details(&mut self, view: DetailsView) {
        if self.input_mode != InputMode::MessageDetails {
            self.overlay_return_mode = self.input_mode;
        }
        self.details = Some(view);
        self.input_mode = InputMode::MessageDetails;
        self.help_state.scroll_offset = 0;
    }

    /// The title and text of the details view, when it is showing
    /// something other than the current error.
    pub fn details_content(&self) -> Option<(String, String)> {
        match self.details.as_ref()? {
            DetailsView::LspStatus => Some((
                "Code intelligence".to_string(),
                self.lsp_status_lines().join("\n"),
            )),
            DetailsView::Text { title, text } => Some((title.clone(), text.clone())),
        }
    }

    // ── `:lsp` ───────────────────────────────────────────────────────────

    /// The client for this review's worktree, for the `:lsp` commands.
    fn lsp_client_for_review(&mut self) -> Result<&mut LspClient, String> {
        if !self.lsp.config.enabled {
            return Err(MSG_DISABLED.to_string());
        }
        let roots = self.lsp_roots()?;
        self.lsp_client(&roots.root)
    }

    /// `:lsp`: the server's state, its binary, the compile database in use
    /// and how it was found, and where the state lives.
    pub fn lsp_show_status(&mut self) {
        match self.lsp_client_for_review() {
            Ok(_) => self.open_details(DetailsView::LspStatus),
            Err(why) => self.set_warning(why),
        }
    }

    /// The lines `:lsp` shows.
    pub fn lsp_status_lines(&self) -> Vec<String> {
        if !self.lsp.config.enabled {
            return vec![MSG_DISABLED.to_string()];
        }
        let Some(client) = self.lsp.client.as_ref() else {
            return vec!["clangd: off (starts on first use)".to_string()];
        };
        let mut lines = client.status().lines();
        if let Some(run) = &self.lsp.cmake {
            lines.push(format!(
                "cmake: configuring for {}s, log {}",
                run.started.elapsed().as_secs(),
                client.config().state.cmake_log().display()
            ));
        } else if let Some(last) = &self.lsp.cmake_last {
            lines.push(format!("cmake: {last}"));
        }
        lines.push(String::new());
        lines.push(
            ":lsp restart  start clangd afresh (looks for the compile database again)".to_string(),
        );
        lines.push(":lsp stop     stop clangd until the next request".to_string());
        lines.push(
            ":lsp cmake [args]  configure with CMake outside the repository to get a compile database"
                .to_string(),
        );
        lines
    }

    /// `:lsp restart`: stop the server if it runs and start it again.
    pub fn lsp_restart(&mut self) {
        match self.lsp_client_for_review() {
            Ok(client) => {
                client.restart();
                self.lsp.pending = None;
                self.lsp.ready = None;
                self.lsp.last_failure = None;
                self.set_message("clangd: restarting");
            }
            Err(why) => self.set_warning(why),
        }
    }

    /// `:lsp stop`: stop the server. The next request starts it again.
    pub fn lsp_stop(&mut self) {
        if !self.lsp.config.enabled {
            self.set_warning(MSG_DISABLED);
            return;
        }
        let running = |client: &LspClient| {
            matches!(
                client.status().state,
                ServerState::Starting | ServerState::Ready
            )
        };
        match self.lsp.client.as_mut() {
            Some(client) if running(client) => {
                client.stop();
                self.lsp.pending = None;
                self.lsp.ready = None;
                self.set_message("clangd: stopped; the next request starts it again");
            }
            _ => self.set_message("clangd is not running"),
        }
    }

    /// `:lsp cmake [args]`: configure the project with CMake into the
    /// state directory, on a worker thread, to get a compile database.
    /// Configuring runs the project's CMake code, which is why it happens
    /// only on this command.
    pub fn lsp_cmake(&mut self, args: &str) {
        if self.lsp.cmake.is_some() {
            self.set_warning("cmake is already configuring; wait for it to finish (:lsp shows it)");
            return;
        }
        let extra = match cmake::parse_extra_args(args) {
            Ok(extra) => extra,
            Err(why) => {
                self.set_warning(format!(":lsp cmake: {why}"));
                return;
            }
        };
        let (root, state) = match self.lsp_client_for_review() {
            Ok(client) => (client.config().root.clone(), client.config().state.clone()),
            Err(why) => {
                self.set_warning(why);
                return;
            }
        };
        let runner: CmakeRunner = match &self.lsp.cmake_runner {
            Some(runner) => Arc::clone(runner),
            None => Arc::new(cmake::configure),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let flag = Arc::clone(&cancel);
        let spawned = std::thread::Builder::new()
            .name("tuicr-cmake".to_string())
            .spawn(move || {
                let _ = tx.send(runner(&root, &state, &extra, &flag));
            });
        match spawned {
            Ok(thread) => {
                self.lsp.cmake = Some(CmakeRun {
                    cancel,
                    outcome: rx,
                    thread: Some(thread),
                    started: Instant::now(),
                });
                self.lsp.cmake_last = None;
                self.message = None;
            }
            Err(err) => self.set_error(format!("cmake was not run: {err}")),
        }
    }

    fn poll_lsp_cmake(&mut self) -> bool {
        let Some(run) = self.lsp.cmake.as_ref() else {
            return false;
        };
        let outcome = match run.outcome.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.lsp.cmake = None;
                self.lsp.cmake_last = Some("stopped unexpectedly".to_string());
                self.set_error("cmake stopped unexpectedly");
                return true;
            }
        };
        self.lsp.cmake = None;
        self.lsp.cmake_last = Some(outcome.summary.clone());
        if outcome.cancelled {
            return true;
        }
        if outcome.success {
            // A restart looks for the compile database again and finds
            // the one just written.
            if let Some(client) = self.lsp.client.as_mut() {
                client.restart();
            }
            self.lsp.pending = None;
            self.lsp.ready = None;
            self.lsp_message(format!("{}; clangd restarted to use it", outcome.summary));
        } else {
            self.set_error(outcome.summary);
        }
        true
    }

    // ── Lifecycle ────────────────────────────────────────────────────────

    /// HEAD moved: what the server knows is about another revision. Stop
    /// it without waiting; the next request starts a fresh one.
    pub(in crate::app) fn lsp_head_moved(&mut self) {
        if let Some(client) = self.lsp.client.as_mut() {
            client.stop();
        }
        self.lsp_forget_requests();
        self.lsp.last_click = None;
    }

    /// Quit: stop a CMake run and shut the server down, waiting (briefly,
    /// with a deadline) until both are gone. Dropping the `App` does the
    /// same, so an early return or a panic that unwinds leaves nothing
    /// running either.
    pub fn shutdown_lsp(&mut self) {
        self.lsp.cmake = None;
        self.lsp.pending = None;
        self.lsp.ready = None;
        self.lsp.client = None;
    }
}
