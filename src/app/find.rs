//! Find in files: `:find <text>` searches the working tree with `rg` (or
//! `git grep` when ripgrep is not installed) and shows the hits in place of
//! the diff. Enter jumps to the hit when its file is in the loaded diff and
//! opens `$EDITOR` at the line otherwise; `e` always opens the editor.
//! From the code view the hit opens there instead.
//!
//! The search runs on a worker thread and the list fills as it reads; a
//! new search kills the one before. Finished searches are kept per
//! repository and query (`FIND_CACHE_ENTRIES`): searching again shows them
//! at once while the search runs again behind them. `<leader>m` /
//! `<leader>M` step through the hits without the list.
//!
//! The same view lists code-intelligence results (`src/app/lsp.rs`):
//! [`ResultList`] gives it a title in place of the search header.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{App, InputMode};
use crate::editor::EditorTarget;
use crate::model::LineSide;
use crate::syntax::HighlightedSpans;
use crate::vcs::git::file_view::{self, FileContent};

/// Hits beyond this are dropped and the view says so.
pub const FIND_MAX_HITS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindHit {
    /// Repository-relative path, as the diff's display paths are.
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct FindState {
    pub query: String,
    pub hits: Vec<FindHit>,
    pub selected: usize,
    pub scroll_offset: usize,
    /// Rows available, refreshed each render.
    pub viewport_height: usize,
    /// `rg` or `git grep`, for the title.
    pub tool: &'static str,
    pub truncated: bool,
    /// Set when the hits are not a search: the header reads this instead
    /// (`Usages of x (12)`).
    pub title: Option<String>,
    /// A remark after the title (`index building 3/6, results may be
    /// incomplete`).
    pub note: Option<String>,
    /// The directory relative hit paths are under, when it is not the
    /// repository root (a pull request's local checkout, a submodule).
    pub root: Option<PathBuf>,
    /// A search is still reading; more hits may come.
    pub searching: bool,
    /// The list was asked for from the code view: Esc goes back there and
    /// Enter opens the hit there.
    pub from_code_view: bool,
    /// The selected hit has been opened, so stepping moves past it.
    pub visited: bool,
    /// The selected hit's file, for the preview beside the list.
    pub preview: Option<FindPreview>,
}

/// What the results view shows of the selected hit's file: the working
/// tree's copy (what was searched), read when the selection moves to
/// another file, and coloured only around the rows on screen.
#[derive(Debug, Default)]
pub struct FindPreview {
    /// The hit's path, and the directory it is relative to.
    pub path: PathBuf,
    pub root: PathBuf,
    /// Lines with tabs expanded, as the code view shows them.
    pub lines: Vec<String>,
    /// Why there is nothing to show (binary, too large, gone).
    pub problem: Option<String>,
    /// Syntax colours for lines `colored_from..colored_from + colored.len()`.
    pub colored_from: usize,
    pub colored: Vec<Option<HighlightedSpans>>,
}

/// Lines coloured above the preview's window so that a comment or string
/// opened above it is coloured as one.
const PREVIEW_WARMUP_LINES: usize = 200;

/// Hits that are not a text search, listed in the find results view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultList {
    /// The view's header (`Definition of x`).
    pub title: String,
    pub note: Option<String>,
    /// See [`FindState::root`].
    pub root: Option<PathBuf>,
    /// Paths are relative to `root` when inside it and absolute otherwise.
    /// Columns count bytes from one, as a search's do.
    pub hits: Vec<FindHit>,
}

/// `path:line:column:text` as `rg --column` and `git grep --column` print
/// it. Paths may contain `:`, so the split is the first `:N:M:` run.
pub(crate) fn parse_grep_line(line: &str) -> Option<FindHit> {
    for (idx, _) in line.match_indices(':') {
        let rest = &line[idx + 1..];
        let mut fields = rest.splitn(3, ':');
        let (Some(line_no), Some(column), Some(text)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let (Ok(line_no), Ok(column)) = (line_no.parse::<u32>(), column.parse::<u32>()) {
            return Some(FindHit {
                path: PathBuf::from(&line[..idx]),
                line: line_no,
                column,
                text: text.to_string(),
            });
        }
    }
    None
}

/// How a search ended, as the worker reports it.
#[derive(Debug)]
pub(crate) struct FindDone {
    tool: &'static str,
    truncated: bool,
}

/// What the search worker sends: hits as they are read, then the end.
#[derive(Debug)]
pub(crate) enum FindEvent {
    Hits(Vec<FindHit>),
    Done(std::result::Result<FindDone, String>),
}

/// A search running on a worker thread. Dropping it kills the search, so
/// a new search, or one for another repository, never waits for the last.
pub(crate) struct FindJob {
    rx: Receiver<FindEvent>,
    child: Arc<Mutex<Option<Child>>>,
    cancel: Arc<AtomicBool>,
    root: PathBuf,
    query: String,
    /// Hits held back while a cached list is on screen: they replace it,
    /// if they differ, once the search has finished.
    holding: Option<Vec<FindHit>>,
}

impl Drop for FindJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Ok(mut child) = self.child.lock()
            && let Some(child) = child.as_mut()
        {
            let _ = child.kill();
        }
    }
}

/// A finished search, kept so that searching again shows it at once.
#[derive(Debug, Clone)]
pub(crate) struct CachedFind {
    root: PathBuf,
    query: String,
    hits: Vec<FindHit>,
    tool: &'static str,
    truncated: bool,
}

/// Searches remembered per repository and query.
const FIND_CACHE_ENTRIES: usize = 16;

/// Hits are sent in batches of this many, or after this long.
const FIND_BATCH_HITS: usize = 200;
const FIND_BATCH_EVERY: Duration = Duration::from_millis(30);

/// Fixed-string, smart-case search of `root` with `rg`, or `git grep`
/// when ripgrep is not installed, streamed to `tx` as it is read. Exit
/// status 1 from either tool means "no matches", not failure.
fn stream_search(
    root: &Path,
    query: &str,
    child_slot: &Mutex<Option<Child>>,
    cancel: &AtomicBool,
    tx: &Sender<FindEvent>,
) -> std::result::Result<FindDone, String> {
    let case_insensitive = query.chars().all(|c| !c.is_uppercase());
    let mut rg_args = vec![
        "--line-number",
        "--column",
        "--no-heading",
        "--color",
        "never",
        "--fixed-strings",
    ];
    if case_insensitive {
        rg_args.push("--ignore-case");
    }
    rg_args.extend(["-e", query]);
    let spawn = |program: &str, args: &[&str]| {
        Command::new(program)
            .current_dir(root)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let mut git_args: Vec<&str> = vec!["grep", "-n", "--column", "-I", "-F"];
    if case_insensitive {
        git_args.push("-i");
    }
    git_args.extend(["-e", query, "--"]);
    let (child, tool) = match spawn("rg", &rg_args) {
        Ok(child) => (child, "rg"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => match spawn("git", &git_args) {
            Ok(child) => (child, "git grep"),
            Err(err) => return Err(format!("git grep could not start: {err}")),
        },
        Err(err) => return Err(format!("rg could not start: {err}")),
    };
    let started = Instant::now();
    let (stdout, stderr) = {
        let mut slot = child_slot
            .lock()
            .map_err(|_| "search stopped".to_string())?;
        *slot = Some(child);
        let child = slot.as_mut().expect("just stored");
        (child.stdout.take(), child.stderr.take())
    };
    // Read stderr on the side, or a chatty tool could fill the pipe and
    // stall before its last hit.
    let stderr = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });

    let mut batch = Vec::new();
    let mut last_sent = Instant::now();
    let mut count = 0usize;
    let mut truncated = false;
    if let Some(stdout) = stdout {
        for line in BufReader::new(stdout).split(b'\n') {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Ok(line) = line else { break };
            let line = String::from_utf8_lossy(&line);
            let Some(hit) = parse_grep_line(line.trim_end_matches('\r')) else {
                continue;
            };
            if count == FIND_MAX_HITS {
                truncated = true;
                break;
            }
            count += 1;
            batch.push(hit);
            if batch.len() >= FIND_BATCH_HITS || last_sent.elapsed() >= FIND_BATCH_EVERY {
                if tx
                    .send(FindEvent::Hits(std::mem::take(&mut batch)))
                    .is_err()
                {
                    break;
                }
                last_sent = Instant::now();
            }
        }
    }
    if !batch.is_empty() {
        let _ = tx.send(FindEvent::Hits(batch));
    }
    let stopped_early = truncated || cancel.load(Ordering::Relaxed);
    let status = {
        let mut slot = child_slot
            .lock()
            .map_err(|_| "search stopped".to_string())?;
        let Some(mut child) = slot.take() else {
            return Err("search stopped".to_string());
        };
        if stopped_early {
            let _ = child.kill();
        }
        child.wait().ok()
    };
    let stderr = stderr.join().unwrap_or_default();
    let code = status.and_then(|status| status.code());
    if tool == "git grep" {
        let logged: Vec<String> = git_args.iter().map(|arg| arg.to_string()).collect();
        let ok = stopped_early || matches!(code, Some(0 | 1));
        crate::git_console::record(&logged, code, ok, started.elapsed(), &stderr);
    }
    if stopped_early || matches!(code, Some(0 | 1)) {
        Ok(FindDone { tool, truncated })
    } else {
        Err(format!("{tool} failed: {}", stderr.trim()))
    }
}

fn spawn_find(root: PathBuf, query: String, holding: bool) -> FindJob {
    let (tx, rx) = channel();
    let child = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let (worker_child, worker_cancel) = (Arc::clone(&child), Arc::clone(&cancel));
    let (worker_root, worker_query) = (root.clone(), query.clone());
    std::thread::spawn(move || {
        let done = stream_search(
            &worker_root,
            &worker_query,
            &worker_child,
            &worker_cancel,
            &tx,
        );
        let _ = tx.send(FindEvent::Done(done));
    });
    FindJob {
        rx,
        child,
        cancel,
        root,
        query,
        holding: holding.then(Vec::new),
    }
}

/// Hits in the order the list shows them once a search is done: by file,
/// then line. The tools search files in parallel and print them in
/// whatever order they finish.
fn sort_hits(hits: &mut [FindHit]) {
    hits.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
}

impl App {
    /// Where the results view was asked for: the code view (or a results
    /// view opened from it), or the review.
    fn find_from_code_view(&self) -> bool {
        if self.code_view.is_none() {
            return false;
        }
        match self.input_mode {
            InputMode::CodeView => true,
            InputMode::FindResults => self.find.from_code_view,
            InputMode::Command => self.command_return_mode == InputMode::CodeView,
            _ => false,
        }
    }

    /// `:find <text>` / `:grep <text>`: the results view opens at once and
    /// fills as the search reads. A search already made in this repository
    /// shows its last results straight away while it runs again; they are
    /// replaced only if something changed.
    pub fn find_in_files(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            self.set_error("Usage: :find <text>");
            return;
        }
        let from_code_view = self.find_from_code_view();
        let root = self.vcs_info.root_path.clone();
        let cached = self
            .find_cache
            .iter()
            .position(|entry| entry.root == root && entry.query == query)
            .map(|at| self.find_cache.remove(at));
        let (hits, tool, truncated) = match &cached {
            Some(entry) => (entry.hits.clone(), entry.tool, entry.truncated),
            None => (Vec::new(), "", false),
        };
        if let Some(entry) = cached {
            self.find_cache.insert(0, entry);
        }
        self.find = FindState {
            query: query.to_string(),
            hits,
            selected: 0,
            scroll_offset: 0,
            viewport_height: self.find.viewport_height,
            tool,
            truncated,
            title: None,
            note: None,
            root: None,
            searching: true,
            from_code_view,
            visited: false,
            preview: None,
        };
        let holding = !self.find.hits.is_empty();
        self.find_job = Some(spawn_find(root, query.to_string(), holding));
        self.input_mode = InputMode::FindResults;
    }

    /// Main-loop tick: take the hits a running search has read. Returns
    /// whether the screen changed.
    pub fn poll_find(&mut self) -> bool {
        let Some(job) = self.find_job.as_mut() else {
            return false;
        };
        let mut changed = false;
        let mut finished = None;
        loop {
            match job.rx.try_recv() {
                Ok(FindEvent::Hits(hits)) => match job.holding.as_mut() {
                    Some(held) => held.extend(hits),
                    None => {
                        self.find.hits.extend(hits);
                        changed = true;
                    }
                },
                Ok(FindEvent::Done(done)) => {
                    finished = Some(done);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = Some(Err("the search stopped".to_string()));
                    break;
                }
            }
        }
        if let Some(done) = finished
            && let Some(job) = self.find_job.take()
        {
            self.finish_find(job, done);
            changed = true;
        }
        changed
    }

    fn finish_find(&mut self, mut job: FindJob, done: std::result::Result<FindDone, String>) {
        self.find.searching = false;
        let done = match done {
            Ok(done) => done,
            Err(e) => {
                self.set_error(format!("Find failed: {e}"));
                if self.find.hits.is_empty() && self.input_mode == InputMode::FindResults {
                    self.exit_find_results();
                }
                return;
            }
        };
        // A selection the user moved stays on its hit through the sort; one
        // still at the top stays at the top.
        let selected = (self.find.selected > 0)
            .then(|| self.find.hits.get(self.find.selected).cloned())
            .flatten();
        if let Some(mut fresh) = job.holding.take() {
            sort_hits(&mut fresh);
            if fresh != self.find.hits {
                self.find.hits = fresh;
                if self.input_mode == InputMode::FindResults {
                    self.set_message("Results updated: the files changed since the last search");
                }
            }
        } else {
            sort_hits(&mut self.find.hits);
        }
        self.find.tool = done.tool;
        self.find.truncated = done.truncated;
        // The selection stays on its hit through the sort.
        self.find.selected = selected
            .and_then(|hit| self.find.hits.iter().position(|h| *h == hit))
            .unwrap_or(0)
            .min(self.find.hits.len().saturating_sub(1));

        self.find_cache
            .retain(|entry| !(entry.root == job.root && entry.query == job.query));
        self.find_cache.insert(
            0,
            CachedFind {
                root: job.root.clone(),
                query: job.query.clone(),
                hits: self.find.hits.clone(),
                tool: done.tool,
                truncated: done.truncated,
            },
        );
        self.find_cache.truncate(FIND_CACHE_ENTRIES);

        if self.find.hits.is_empty() {
            self.set_message(format!("No matches for \"{}\"", job.query));
            if self.input_mode == InputMode::FindResults {
                self.exit_find_results();
            }
        }
    }

    /// Make the preview ready for the selected hit with `rows` rows on
    /// screen: read its file when the selection has moved to another one,
    /// colour the lines around it. Returns the hit and the first line
    /// (0-based) to show, the hit's line as near the middle as the file
    /// allows.
    pub(crate) fn prepare_find_preview(&mut self, rows: usize) -> Option<(FindHit, usize)> {
        let count = self.find.hits.len();
        let hit = self
            .find
            .hits
            .get(self.find.selected.min(count.checked_sub(1)?))?
            .clone();
        let root = self
            .find
            .root
            .clone()
            .unwrap_or_else(|| self.vcs_info.root_path.clone());
        let stale = self
            .find
            .preview
            .as_ref()
            .is_none_or(|p| p.path != hit.path || p.root != root);
        if stale {
            let mut preview = FindPreview {
                path: hit.path.clone(),
                root: root.clone(),
                ..FindPreview::default()
            };
            match file_view::read_file(&root, &hit.path, None) {
                Ok(FileContent::Text(text)) => {
                    preview.lines = text.lines().map(super::code_view::clean_line).collect();
                }
                Ok(FileContent::Binary) => preview.problem = Some("Binary file".to_string()),
                Ok(FileContent::TooLarge(bytes)) => {
                    preview.problem = Some(format!(
                        "Too large to preview ({:.1} MB)",
                        bytes as f64 / (1024.0 * 1024.0)
                    ));
                }
                Err(e) => preview.problem = Some(e.to_string().trim().to_string()),
            }
            self.find.preview = Some(preview);
        }
        let highlighter = self.theme.syntax_highlighter();
        let preview = self.find.preview.as_mut()?;
        let len = preview.lines.len();
        let target = (hit.line.saturating_sub(1) as usize).min(len.saturating_sub(1));
        let top = target
            .saturating_sub(rows / 2)
            .min(len.saturating_sub(rows));
        let end = (top + rows).min(len);
        let covered =
            preview.colored_from <= top && preview.colored_from + preview.colored.len() >= end;
        if !covered && len > 0 {
            let from = top.saturating_sub(PREVIEW_WARMUP_LINES);
            // A screen more below, so moving down the same file stays cheap.
            let to = (end + rows).min(len);
            let window = &preview.lines[from..to];
            let plain = window
                .iter()
                .any(|line| line.len() > super::code_view::HIGHLIGHT_MAX_LINE_BYTES);
            preview.colored = if plain {
                vec![None; window.len()]
            } else {
                highlighter
                    .highlight_file_lines(&hit.path, window)
                    .unwrap_or_else(|| vec![None; window.len()])
            };
            preview.colored_from = from;
        }
        Some((hit, top))
    }

    /// Show `hits` for `query`; with none, just say so and stay put.
    pub fn open_find_results(&mut self, query: &str, mut hits: Vec<FindHit>, tool: &'static str) {
        let truncated = hits.len() > FIND_MAX_HITS;
        hits.truncate(FIND_MAX_HITS);
        self.find_job = None;
        self.find = FindState {
            query: query.to_string(),
            hits,
            selected: 0,
            scroll_offset: 0,
            viewport_height: self.find.viewport_height,
            tool,
            truncated,
            title: None,
            note: None,
            root: None,
            searching: false,
            from_code_view: self.find_from_code_view(),
            visited: false,
            preview: None,
        };
        if self.find.hits.is_empty() {
            self.set_message(format!("No matches for \"{query}\""));
            return;
        }
        self.input_mode = InputMode::FindResults;
    }

    /// Show a titled list of locations in the results view. The caller
    /// says what to do with an empty one; nothing is shown for it here.
    pub fn open_result_list(&mut self, mut list: ResultList) {
        if list.hits.is_empty() {
            return;
        }
        let truncated = list.hits.len() > FIND_MAX_HITS;
        list.hits.truncate(FIND_MAX_HITS);
        self.find_job = None;
        self.find = FindState {
            query: String::new(),
            hits: list.hits,
            selected: 0,
            scroll_offset: 0,
            viewport_height: self.find.viewport_height,
            tool: "",
            truncated,
            title: Some(list.title),
            note: list.note,
            root: list.root,
            searching: false,
            from_code_view: self.find_from_code_view(),
            visited: false,
            preview: None,
        };
        self.input_mode = InputMode::FindResults;
    }

    /// `:find` with no text, and `<leader>F`: bring the last results back
    /// on the hit last opened, or prompt for a search when there are none.
    pub fn reopen_find_results(&mut self) {
        if self.find.hits.is_empty() && !self.find.searching {
            self.start_find_prompt();
            return;
        }
        if self.input_mode != InputMode::FindResults {
            self.find.from_code_view = self.find_from_code_view();
        }
        self.input_mode = InputMode::FindResults;
    }

    /// The command line, pre-filled with `find `: from the results view's
    /// `/`, and from `<leader>F` when there is nothing to bring back.
    pub fn start_find_prompt(&mut self) {
        match self.input_mode {
            InputMode::FindResults => self.input_mode = self.find_return_mode(),
            // `:find` with no text: the new prompt returns where that one would.
            InputMode::Command => self.input_mode = self.command_return_mode,
            _ => {}
        }
        self.enter_command_mode();
        self.command_buffer = "find ".to_string();
    }

    /// The mode the results view gives the keys back to.
    fn find_return_mode(&self) -> InputMode {
        if self.find.from_code_view && self.code_view.is_some() {
            InputMode::CodeView
        } else {
            InputMode::Normal
        }
    }

    pub fn exit_find_results(&mut self) {
        self.input_mode = self.find_return_mode();
    }

    pub fn find_select_down(&mut self, n: usize) {
        let last = self.find.hits.len().saturating_sub(1);
        self.find.selected = (self.find.selected + n.max(1)).min(last);
    }

    pub fn find_select_up(&mut self, n: usize) {
        self.find.selected = self.find.selected.saturating_sub(n.max(1));
    }

    pub fn find_select_first(&mut self) {
        self.find.selected = 0;
    }

    pub fn find_select_last(&mut self) {
        self.find.selected = self.find.hits.len().saturating_sub(1);
    }

    pub fn find_page(&mut self, down: bool, half: bool) {
        let rows = self.find.viewport_height.max(2);
        let n = if half { rows / 2 } else { rows };
        if down {
            self.find_select_down(n);
        } else {
            self.find_select_up(n);
        }
    }

    /// Enter: from the code view, the hit opens there. From the review it
    /// jumps to the hit when its file is in the loaded diff and opens
    /// `$EDITOR` at the line otherwise. `e` (`force_editor`) always opens
    /// the editor.
    pub fn find_open_selected(&mut self, force_editor: bool) {
        let Some(hit) = self.find.hits.get(self.find.selected).cloned() else {
            return;
        };
        self.exit_find_results();
        if force_editor {
            self.find_open_in_editor(&hit);
            return;
        }
        self.find_visit(&hit, false);
    }

    /// `<leader>m` / `<leader>M` (`:cnext` / `:cprev`): the next or previous
    /// hit of the last search, in whichever file it is, without the list.
    /// The first step opens the hit the list is on.
    pub fn find_step(&mut self, forward: bool) {
        let count = self.find.hits.len();
        if count == 0 {
            self.set_message("No search results to step through: :find <text>");
            return;
        }
        if self.input_mode == InputMode::FindResults {
            self.exit_find_results();
        }
        let current = self.find.selected.min(count - 1);
        let (next, wrapped) = if !self.find.visited {
            (current, false)
        } else if forward {
            ((current + 1) % count, current + 1 == count)
        } else {
            ((current + count - 1) % count, current == 0)
        };
        self.find.selected = next;
        let hit = self.find.hits[next].clone();
        self.find_visit(&hit, true);
        let more = if self.find.searching { "+" } else { "" };
        let wrap = match (wrapped, forward) {
            (true, true) => " \u{00b7} wrapped to the first",
            (true, false) => " \u{00b7} wrapped to the last",
            _ => "",
        };
        self.set_message(format!(
            "Match {}/{count}{more} \u{00b7} {}:{}{wrap}",
            next + 1,
            hit.path.display(),
            hit.line
        ));
    }

    /// Show `hit`: in the code view when that is where the keys are, or
    /// where the results were asked for. From the review, in the diff when
    /// the review has the file; otherwise in the code view when `stepping`
    /// (no editor is started for each step), else in the editor.
    fn find_visit(&mut self, hit: &FindHit, stepping: bool) {
        self.find.visited = true;
        // Paths of a list with its own root (a pull request's checkout, a
        // submodule) are not the code view's.
        let own_root = self
            .find
            .root
            .as_ref()
            .is_none_or(|root| *root == self.vcs_info.root_path);
        let query = (self.find.title.is_none() && !self.find.query.is_empty())
            .then(|| self.find.query.clone());
        if own_root && self.code_view.is_some() && self.input_mode == InputMode::CodeView {
            self.find.from_code_view = true;
            self.code_view_open_hit(&hit.path, hit.line, query.as_deref());
            return;
        }
        let in_diff = self
            .diff_files
            .iter()
            .position(|file| file.display_path() == &hit.path);
        if let Some(idx) = in_diff {
            self.jump_to_file(idx);
            self.go_to_source_line(hit.line, LineSide::New);
            if !stepping {
                self.set_message(format!("{}:{}", hit.path.display(), hit.line));
            }
            return;
        }
        if stepping && own_root && self.input_mode == InputMode::Normal {
            self.open_code_view(false);
            if self.input_mode == InputMode::CodeView {
                self.find.from_code_view = true;
                self.code_view_open_hit(&hit.path, hit.line, query.as_deref());
                return;
            }
        }
        self.find_open_in_editor(hit);
    }

    fn find_open_in_editor(&mut self, hit: &FindHit) {
        let root = self.find.root.as_ref().unwrap_or(&self.vcs_info.root_path);
        // A titled list knows the symbol's column; a text search goes to
        // the line, as it always has.
        let column = self.find.title.is_some().then(|| hit_char_column(hit));
        self.pending_editor_target = Some(EditorTarget {
            path: root.join(&hit.path),
            line: Some(hit.line),
            column,
            label: hit.path.display().to_string(),
        });
    }
}

/// A hit's column counted in characters, which is what an editor wants;
/// the hit carries bytes. Falls back to the byte count when the line text
/// does not reach that far (it is clipped, or could not be read).
pub(crate) fn hit_char_column(hit: &FindHit) -> u32 {
    let bytes = usize::try_from(hit.column.saturating_sub(1)).unwrap_or(usize::MAX);
    match hit.text.get(..bytes) {
        Some(before) => u32::try_from(before.chars().count())
            .unwrap_or(u32::MAX)
            .saturating_add(1),
        None => hit.column.max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grep_lines_including_paths_with_colons() {
        let hit = parse_grep_line("src/app/mod.rs:12:5:    pub fn x() {").expect("hit");
        assert_eq!(hit.path, PathBuf::from("src/app/mod.rs"));
        assert_eq!((hit.line, hit.column), (12, 5));
        assert_eq!(hit.text, "    pub fn x() {");

        let odd = parse_grep_line("notes/a:b.md:3:1:text: with colons").expect("hit");
        assert_eq!(odd.path, PathBuf::from("notes/a:b.md"));
        assert_eq!((odd.line, odd.column), (3, 1));
        assert_eq!(odd.text, "text: with colons");

        assert!(parse_grep_line("no numbers here").is_none());
        assert!(parse_grep_line("").is_none());
    }

    #[test]
    fn a_hit_column_is_converted_from_bytes_to_characters() {
        let hit = |column: u32, text: &str| FindHit {
            path: PathBuf::from("a.cpp"),
            line: 1,
            column,
            text: text.to_string(),
        };
        assert_eq!(hit_char_column(&hit(5, "int x = 1;")), 5);
        // "\u{e9}" is two bytes: byte column 12 is the 10th character.
        assert_eq!(
            hit_char_column(&hit(12, "auto \u{e9}t\u{e9} = area();")),
            10
        );
        // Past the text there is, or inside a character: the bytes stand.
        assert_eq!(hit_char_column(&hit(40, "short")), 40);
        assert_eq!(hit_char_column(&hit(7, "auto \u{e9}t")), 7);
        assert_eq!(hit_char_column(&hit(0, "")), 1);
    }
}
