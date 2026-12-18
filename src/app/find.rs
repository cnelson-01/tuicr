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
//! Only the first search of a repository goes to `rg` / `git grep`: it
//! starts the build of a trigram index (`find_index.rs`), and from then on
//! a search reads only the files that can hold the query, or have changed.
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

use super::{App, ChoiceOption, ChoicePrompt, ChoiceThen, InputMode, find_index};
use crate::editor::EditorTarget;
use crate::lsp::symbol::{Ident, candidates, identifiers};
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
    /// A whole-word, case-sensitive search (`*`, `:find -w`), not a
    /// fixed-string smart-case one.
    pub word: bool,
    /// The keys move a cursor in the preview, not the list's selection.
    pub preview_focus: bool,
    /// The preview's cursor; `None` until the preview is focused, and
    /// again whenever the selection moves.
    pub cursor: Option<PreviewCursor>,
    /// Searches this one was reached from with `*`, newest last, for
    /// `Ctrl-o`.
    pub back: Vec<FindBack>,
}

/// The cursor in the preview: a line, a byte column in it (the word there
/// is the one `*` searches for), and the first line on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewCursor {
    pub line: usize,
    pub col: usize,
    pub top: usize,
}

/// A search to go back to, and the hit that was selected in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindBack {
    pub query: String,
    pub word: bool,
    pub hit: Option<FindHit>,
}

/// Lines kept between the preview's cursor and the edge of the window.
const PREVIEW_SCROLL_MARGIN: usize = 3;

/// Lines `w` / `b` look through for the next word.
const PREVIEW_WORD_SEARCH_LINES: usize = 200;

/// Searches kept for `Ctrl-o`.
const FIND_BACK_LIMIT: usize = 50;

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
    /// Files whose hits are to be dropped: an index search reports its
    /// own answer before it has checked the tree, and these turned out to
    /// be deleted or ignored since.
    retract: Vec<PathBuf>,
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
    word: bool,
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
    word: bool,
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
    word: bool,
    index: Option<&Path>,
    child_slot: &Mutex<Option<Child>>,
    cancel: &AtomicBool,
    tx: &Sender<FindEvent>,
) -> std::result::Result<FindDone, String> {
    let case_insensitive = !word && query.chars().all(|c| !c.is_uppercase());
    if let Some(index) = index
        && let Some(done) = search_index(root, index, query, word, case_insensitive, cancel, tx)
    {
        return Ok(done);
    }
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
    } else {
        rg_args.push("--case-sensitive");
    }
    if word {
        rg_args.push("--word-regexp");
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
    if word {
        git_args.push("-w");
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
    tracing::info!(
        ms = started.elapsed().as_millis() as u64,
        tool,
        hits = count,
        "find with a tool"
    );
    if stopped_early || matches!(code, Some(0 | 1)) {
        Ok(FindDone {
            tool,
            truncated,
            retract: Vec::new(),
        })
    } else {
        Err(format!("{tool} failed: {}", stderr.trim()))
    }
}

/// Search through the trigram index. `None` when there is no index to go
/// by (the first search of a repository, which starts its build) or the
/// index cannot be read: nothing was reported, and the search goes to the
/// tools.
fn search_index(
    root: &Path,
    index: &Path,
    query: &str,
    word: bool,
    case_insensitive: bool,
    cancel: &AtomicBool,
    tx: &Sender<FindEvent>,
) -> Option<FindDone> {
    let matcher = find_index::Matcher::new(query, word, case_insensitive).ok()?;
    let trigrams = find_index::query_trigrams(query, case_insensitive);
    let started = Instant::now();
    let searched = find_index::search(
        root,
        index,
        &matcher,
        &trigrams,
        FIND_MAX_HITS,
        cancel,
        &mut |hits| tx.send(FindEvent::Hits(hits)).is_ok(),
    );
    match searched {
        Ok((find_index::Outcome::Done { truncated, retract }, stats)) => {
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                first_ms = stats.first_ms,
                files = stats.files,
                read = stats.read,
                changed = stats.changed,
                rebuilding = stats.rebuilding,
                "find through the index"
            );
            Some(FindDone {
                tool: "index",
                truncated,
                retract: retract.into_iter().map(PathBuf::from).collect(),
            })
        }
        Ok((find_index::Outcome::NoIndex, _)) => None,
        Err(err) => {
            tracing::warn!(index = %index.display(), %err, "find index unreadable");
            None
        }
    }
}

fn spawn_find(
    root: PathBuf,
    query: String,
    word: bool,
    holding: bool,
    index: Option<PathBuf>,
) -> FindJob {
    let (tx, rx) = channel();
    let child = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let (worker_child, worker_cancel) = (Arc::clone(&child), Arc::clone(&cancel));
    let (worker_root, worker_query) = (root.clone(), query.clone());
    std::thread::spawn(move || {
        let done = stream_search(
            &worker_root,
            &worker_query,
            word,
            index.as_deref(),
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
        word,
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
    /// replaced only if something changed. `-w <word>` searches for the
    /// whole word, case and all.
    pub fn find_in_files(&mut self, query: &str) {
        let query = query.trim();
        let (word, query) = match query.strip_prefix("-w ") {
            Some(rest) => (true, rest.trim()),
            None => (false, query),
        };
        if query.is_empty() {
            self.set_error("Usage: :find [-w] <text>");
            return;
        }
        self.find_text(query, word, true);
    }

    /// Search for `query`. `remember` puts the search on screen now on the
    /// list `Ctrl-o` goes back through.
    fn find_text(&mut self, query: &str, word: bool, remember: bool) {
        let from_code_view = self.find_from_code_view();
        let root = self.vcs_info.root_path.clone();
        let mut back = std::mem::take(&mut self.find.back);
        let is_search = self.find.title.is_none() && !self.find.query.is_empty();
        let same = self.find.query == query && self.find.word == word;
        if remember && is_search && !same {
            back.push(FindBack {
                query: self.find.query.clone(),
                word: self.find.word,
                hit: self.find.hits.get(self.find.selected).cloned(),
            });
            if back.len() > FIND_BACK_LIMIT {
                back.remove(0);
            }
        }
        let cached = self
            .find_cache
            .iter()
            .position(|entry| entry.root == root && entry.query == query && entry.word == word)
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
            viewport_height: self.find.viewport_height,
            tool,
            truncated,
            searching: true,
            from_code_view,
            word,
            back,
            ..FindState::default()
        };
        let holding = !self.find.hits.is_empty();
        // A pull request review has no directory of its own to index.
        let index = self
            .find_index_dir
            .as_deref()
            .filter(|_| root.is_dir())
            .map(|base| find_index::index_file(base, &root));
        self.find_job = Some(spawn_find(root, query.to_string(), word, holding, index));
        self.input_mode = InputMode::FindResults;
    }

    /// `Ctrl-o` in the results: the search this one was reached from, on
    /// the hit that was selected there.
    pub fn find_go_back(&mut self) {
        let Some(previous) = self.find.back.pop() else {
            self.set_message("No earlier search to go back to");
            return;
        };
        self.find_text(&previous.query, previous.word, false);
        if let Some(hit) = previous.hit
            && let Some(at) = self.find.hits.iter().position(|h| *h == hit)
        {
            self.find.selected = at;
        }
    }

    /// `*`: search the whole project for `word` as a whole word, from
    /// wherever the keys are (the results, the review, the code view).
    pub fn find_word(&mut self, word: &str) {
        self.find_text(word, true, true);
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
        if !done.retract.is_empty() {
            let gone = |hit: &FindHit| done.retract.contains(&hit.path);
            self.find.hits.retain(|hit| !gone(hit));
            if let Some(held) = job.holding.as_mut() {
                held.retain(|hit| !gone(hit));
            }
        }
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

        self.find_cache.retain(|entry| {
            !(entry.root == job.root && entry.query == job.query && entry.word == job.word)
        });
        self.find_cache.insert(
            0,
            CachedFind {
                root: job.root.clone(),
                query: job.query.clone(),
                word: job.word,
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
    /// Read the selected hit's file into the preview, unless it is there
    /// already. Returns the hit.
    fn load_find_preview(&mut self) -> Option<FindHit> {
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
        Some(hit)
    }

    pub(crate) fn prepare_find_preview(&mut self, rows: usize) -> Option<(FindHit, usize)> {
        let hit = self.load_find_preview()?;
        let highlighter = self.theme.syntax_highlighter();
        let preview = self.find.preview.as_mut()?;
        let len = preview.lines.len();
        let target = (hit.line.saturating_sub(1) as usize).min(len.saturating_sub(1));
        let top = match self.find.cursor.as_mut() {
            // The cursor's line stays on screen, a few lines from the edge.
            Some(cursor) => {
                cursor.line = cursor.line.min(len.saturating_sub(1));
                let margin = PREVIEW_SCROLL_MARGIN.min(rows.saturating_sub(1) / 2);
                let mut top = cursor.top;
                if cursor.line < top + margin {
                    top = cursor.line.saturating_sub(margin);
                }
                if cursor.line + margin + 1 > top + rows {
                    top = cursor.line + margin + 1 - rows;
                }
                cursor.top = top.min(len.saturating_sub(rows));
                cursor.top
            }
            None => target
                .saturating_sub(rows / 2)
                .min(len.saturating_sub(rows)),
        };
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
            back: std::mem::take(&mut self.find.back),
            ..FindState::default()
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
            ..FindState::default()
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

    /// `Tab` / `l` in the list: the keys move a cursor in the preview,
    /// starting on the hit.
    pub fn find_focus_preview(&mut self) {
        let Some(hit) = self.load_find_preview() else {
            return;
        };
        let hit = &hit;
        if self.find.cursor.is_none() {
            let line = hit.line.saturating_sub(1) as usize;
            self.find.cursor = Some(PreviewCursor {
                line,
                col: preview_column(hit),
                top: line.saturating_sub(self.find.viewport_height / 2),
            });
        }
        self.find.preview_focus = true;
    }

    /// `Tab` / `Esc` in the preview: back to the list, the cursor kept
    /// until the selection moves.
    pub fn find_focus_list(&mut self) {
        self.find.preview_focus = false;
    }

    fn preview_lines(&self) -> &[String] {
        self.find
            .preview
            .as_ref()
            .map_or(&[][..], |preview| &preview.lines[..])
    }

    /// Move the preview's cursor `delta` lines, keeping its column.
    pub fn find_preview_move(&mut self, delta: isize) {
        let len = self.preview_lines().len();
        if let Some(cursor) = self.find.cursor.as_mut() {
            cursor.line = cursor
                .line
                .saturating_add_signed(delta)
                .min(len.saturating_sub(1));
        }
    }

    pub fn find_preview_to(&mut self, last: bool) {
        let len = self.preview_lines().len();
        if let Some(cursor) = self.find.cursor.as_mut() {
            cursor.line = if last { len.saturating_sub(1) } else { 0 };
        }
    }

    /// `w` / `l` and `b` / `h` in the preview: the next or previous word,
    /// on the following lines when the line has no more.
    pub fn find_preview_word(&mut self, forward: bool) {
        let Some(cursor) = self.find.cursor else {
            return;
        };
        let lines = self.preview_lines();
        let mut line = cursor.line;
        let mut col = Some(cursor.col);
        // From the word the cursor is on, not from inside it.
        if let Some(text) = lines.get(line)
            && let Some(on) = identifiers(text)
                .into_iter()
                .find(|ident| ident.range.contains(&cursor.col))
        {
            col = Some(if forward {
                on.range.end
            } else {
                on.range.start
            });
        }
        for _ in 0..PREVIEW_WORD_SEARCH_LINES {
            let Some(text) = lines.get(line) else { break };
            let idents = identifiers(text);
            let found = if forward {
                idents
                    .iter()
                    .find(|ident| col.is_none_or(|col| ident.range.start >= col))
            } else {
                idents
                    .iter()
                    .rev()
                    .find(|ident| col.is_none_or(|col| ident.range.start < col))
            };
            if let Some(ident) = found {
                let start = ident.range.start;
                if let Some(cursor) = self.find.cursor.as_mut() {
                    cursor.line = line;
                    cursor.col = start;
                }
                return;
            }
            col = None;
            line = if forward {
                line + 1
            } else {
                match line.checked_sub(1) {
                    Some(up) => up,
                    None => break,
                }
            };
        }
    }

    /// Enter / `e` in the preview: open the cursor's line.
    pub fn find_preview_open(&mut self, force_editor: bool) {
        let (Some(cursor), Some(preview)) = (self.find.cursor, self.find.preview.as_ref()) else {
            return;
        };
        let hit = FindHit {
            path: preview.path.clone(),
            line: u32::try_from(cursor.line + 1).unwrap_or(u32::MAX),
            column: 1,
            text: String::new(),
        };
        self.exit_find_results();
        if force_editor {
            self.find_open_in_editor(&hit);
        } else {
            self.find_visit(&hit, false);
        }
    }

    /// `*` in the results: find the word under the preview's cursor, or
    /// at the selected hit, everywhere.
    pub fn find_word_in_results(&mut self) {
        let word = if self.find.preview_focus {
            self.find.cursor.and_then(|cursor| {
                let line = self.preview_lines().get(cursor.line)?;
                word_at(line, cursor.col)
            })
        } else {
            self.find.hits.get(self.find.selected).and_then(|hit| {
                let col = usize::try_from(hit.column.saturating_sub(1)).unwrap_or(0);
                word_at(&hit.text, col)
            })
        };
        match word {
            Some(ident) => self.find_word(&ident.name),
            None => self.set_message("No word there to find"),
        }
    }

    /// `<leader>*` in the review or the code view: find a word of the
    /// cursor line everywhere. The word clicked on, the line's only one,
    /// or one picked from a prompt.
    pub fn find_word_under_cursor(&mut self) {
        let line = if self.input_mode == InputMode::CodeView {
            self.code_view
                .as_ref()
                .and_then(|view| view.doc.as_ref())
                .and_then(|doc| doc.lines.get(doc.cursor))
                .cloned()
        } else {
            if let Some((side, char_offset)) = self.lsp_click_on_cursor_row()
                && let Some(text) = self.content_for_side(self.diff_state.cursor_line, side)
                && let Some(ident) = crate::lsp::symbol::identifier_at_char(text, char_offset)
            {
                self.find_word(&ident.name);
                return;
            }
            self.content_for_side(self.diff_state.cursor_line, self.effective_cursor_side())
                .map(str::to_string)
        };
        let Some(line) = line else {
            self.set_message("Not on a line of code");
            return;
        };
        let mut words: Vec<String> = candidates(&line)
            .into_iter()
            .map(|ident| ident.name)
            .collect();
        match words.len() {
            0 => self.set_message("No word on this line to find"),
            1 => self.find_word(&words[0]),
            _ => {
                words.truncate(super::lsp::PICK_KEYS.chars().count());
                let options = super::lsp::PICK_KEYS
                    .chars()
                    .zip(&words)
                    .map(|(key, word)| ChoiceOption {
                        key,
                        label: "",
                        description: word.clone(),
                    })
                    .collect();
                self.open_choice(ChoicePrompt {
                    heading: " Find ",
                    title: "Find which word everywhere?".to_string(),
                    detail: vec![line.trim().chars().take(100).collect()],
                    options,
                    default: '1',
                    then: ChoiceThen::FindWord(words),
                    return_mode: self.input_mode,
                });
            }
        }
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
        self.find.preview_focus = false;
        self.input_mode = self.find_return_mode();
    }

    pub fn find_select_down(&mut self, n: usize) {
        self.find.cursor = None;
        let last = self.find.hits.len().saturating_sub(1);
        self.find.selected = (self.find.selected + n.max(1)).min(last);
    }

    pub fn find_select_up(&mut self, n: usize) {
        self.find.cursor = None;
        self.find.selected = self.find.selected.saturating_sub(n.max(1));
    }

    pub fn find_select_first(&mut self) {
        self.find.cursor = None;
        self.find.selected = 0;
    }

    pub fn find_select_last(&mut self) {
        self.find.cursor = None;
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

/// The byte column of `hit` in its line as the preview holds it (tabs
/// expanded).
fn preview_column(hit: &FindHit) -> usize {
    let bytes = usize::try_from(hit.column.saturating_sub(1)).unwrap_or(usize::MAX);
    hit.text
        .get(..bytes)
        .map_or(0, |before| super::code_view::clean_line(before).len())
}

/// The word `*` takes at byte `col` of `line`: the identifier there, else
/// the next one on the line, else the last one before it.
pub(crate) fn word_at(line: &str, col: usize) -> Option<Ident> {
    let idents = identifiers(line);
    if let Some(at) = idents
        .iter()
        .find(|ident| ident.range.contains(&col) || ident.range.end == col)
    {
        return Some(at.clone());
    }
    idents
        .iter()
        .find(|ident| ident.range.start > col)
        .or_else(|| idents.last())
        .cloned()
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
