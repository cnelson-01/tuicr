//! Code view (`<leader>v`, `:code`): a read-only, editor-style look at the
//! repository in the middle of a review.
//!
//! The screen is laid out like an IDE: the project's folder tree on the
//! left, one whole file in the middle with a blame (annotate) gutter, and a
//! file-history panel underneath on request. The review itself is not
//! touched while the view is open, so leaving it lands on the diff exactly
//! where it was left.
//!
//! Opening must be instant, so only the file list and the file's text are
//! read on the main thread. Blame, history and change marks are computed by
//! worker threads that are given the repository root and nothing else, and
//! their results are picked up by [`App::poll_code_view`]. Syntax colours
//! are computed on the main thread a chunk at a time, because the
//! highlighter cannot cross threads.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::{App, DiffSource, FileTreeItem, FocusedPanel, InputMode};
use crate::editor::EditorTarget;
use crate::model::{DiffFile, LineOrigin, LineSide};
use crate::syntax::{FileHighlightCursor, HighlightedSpans, SyntaxHighlighter};
use crate::ui::text_utils::{SearchPattern, wrapped_row_char_ranges};
use crate::vcs::BlameLine;
use crate::vcs::git::file_view::{self, FileContent, FileRevision, LineMark, LineMarks};
use crate::vcs::traits::VcsType;

/// Columns a tab advances to the next multiple of.
const TAB_WIDTH: usize = 4;
/// Lines coloured per main-loop tick while the view catches up to the
/// cursor, and per frame for what is about to be drawn.
const HIGHLIGHT_TICK_LINES: usize = 800;
const HIGHLIGHT_FRAME_LINES: usize = 1200;
/// Files past these sizes are shown without syntax colours.
const HIGHLIGHT_MAX_LINES: usize = 200_000;
pub(crate) const HIGHLIGHT_MAX_LINE_BYTES: usize = 3000;
/// How long the history cursor rests on a row before that revision is shown.
const PREVIEW_DELAY: Duration = Duration::from_millis(120);
const JUMP_LIMIT: usize = 100;
/// Most rows the go-to-file filter lists.
const FILTER_ROW_LIMIT: usize = 400;
/// Lines kept between the cursor and the edge of the window.
const SCROLL_MARGIN: usize = 3;

/// Which of the code view's panes takes the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeFocus {
    Tree,
    Code,
    History,
}

/// Where `zt` / `zz` / `zb` put the cursor line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recenter {
    Top,
    Center,
    Bottom,
}

/// A file at a revision; `None` is the working tree.
pub type DocKey = (PathBuf, Option<String>);

/// The blame of one file at one revision.
pub struct FileBlame {
    pub lines: Vec<Option<BlameLine>>,
    /// Every distinct commit time in the file, oldest first. A line's rank
    /// in it is how recent the line is, which is what colours the gutter.
    times: Vec<i64>,
}

impl FileBlame {
    fn new(lines: Vec<Option<BlameLine>>) -> Self {
        let mut times: Vec<i64> = lines.iter().flatten().map(|l| l.time.timestamp()).collect();
        times.sort_unstable();
        times.dedup();
        Self { lines, times }
    }

    /// The blame of the 0-based line `idx`.
    pub fn line(&self, idx: usize) -> Option<&BlameLine> {
        self.lines.get(idx).and_then(Option::as_ref)
    }

    /// `0.0` for the file's oldest commit, `1.0` for its newest.
    pub fn recency(&self, line: &BlameLine) -> f32 {
        if self.times.len() < 2 {
            return 1.0;
        }
        let stamp = line.time.timestamp();
        let rank = self.times.partition_point(|t| *t < stamp);
        rank as f32 / (self.times.len() - 1) as f32
    }
}

/// What a file turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocBody {
    Text,
    Binary,
    TooLarge(u64),
    /// The file could not be read at this revision; the text says why.
    Missing(String),
}

/// The file in the middle pane.
pub struct CodeDoc {
    pub path: PathBuf,
    pub revision: Option<String>,
    /// `working tree`, or the revision's short id.
    pub rev_label: String,
    /// Date and subject of the revision; empty for the working tree.
    pub rev_note: String,
    pub body: DocBody,
    /// The file's lines with tabs expanded and control characters dropped.
    pub lines: Vec<String>,
    /// Syntax colours for the first lines of the file; grows as the view
    /// moves down.
    pub highlighted: Vec<Option<HighlightedSpans>>,
    highlight: Option<FileHighlightCursor>,
    /// 0-based cursor line, first visible line and first visible column.
    pub cursor: usize,
    pub scroll: usize,
    pub h_scroll: usize,
    /// Width in columns of the widest line.
    pub max_width: usize,
    /// Columns lines wrap at; 0 while they pan instead.
    pub wrap_width: usize,
    wrap_skip: (usize, usize),
    pub marks: LineMarks,
    mark_stops: Vec<u32>,
    /// Whose changes the marks show: `this review`, `uncommitted`, a short
    /// commit id; empty while there are none.
    pub marks_label: String,
    /// Put the cursor on the first mark once the marks arrive.
    first_mark_pending: bool,
    /// The file reads here as it does in the review's version, so a line
    /// number here is one of the review's: comments can be written on it
    /// and the review's comments are shown in it.
    pub review_side: bool,
    /// Rows drawn under a line besides its text: the comments on it, and
    /// the comment being written there. Set by the renderer every frame.
    note_rows: BTreeMap<usize, usize>,
}

pub(crate) fn clean_line(line: &str) -> String {
    if !line.contains(|c: char| c.is_control()) {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len() + 8);
    let mut col = 0;
    for ch in line.chars() {
        if ch == '\t' {
            let n = TAB_WIDTH - col % TAB_WIDTH;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else if !ch.is_control() {
            out.push(ch);
            col += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
    }
    out
}

impl CodeDoc {
    fn load(
        root: &Path,
        highlighter: &SyntaxHighlighter,
        path: PathBuf,
        revision: Option<String>,
    ) -> Self {
        let (body, lines): (DocBody, Vec<String>) =
            match file_view::read_file(root, &path, revision.as_deref()) {
                Ok(FileContent::Text(text)) => {
                    (DocBody::Text, text.lines().map(clean_line).collect())
                }
                Ok(FileContent::Binary) => (DocBody::Binary, Vec::new()),
                Ok(FileContent::TooLarge(bytes)) => (DocBody::TooLarge(bytes), Vec::new()),
                Err(e) => (
                    DocBody::Missing(e.to_string().trim().to_string()),
                    Vec::new(),
                ),
            };
        let plain = lines.len() > HIGHLIGHT_MAX_LINES
            || lines.iter().any(|l| l.len() > HIGHLIGHT_MAX_LINE_BYTES);
        let highlight = if plain {
            None
        } else {
            highlighter.start_file(&path, lines.first().map(String::as_str))
        };
        let max_width = lines.iter().map(|l| l.width()).max().unwrap_or(0);
        let (rev_label, rev_note) = match revision.as_deref() {
            None => ("working tree".to_string(), String::new()),
            Some(rev) => match file_view::describe_revision(root, rev) {
                Ok((short, time, subject)) => {
                    (short, format!("{} {subject}", time.format("%Y-%m-%d")))
                }
                Err(_) => (short_sha(rev), String::new()),
            },
        };
        Self {
            path,
            revision,
            rev_label,
            rev_note,
            body,
            lines,
            highlighted: Vec::new(),
            highlight,
            cursor: 0,
            scroll: 0,
            h_scroll: 0,
            max_width,
            wrap_width: 0,
            wrap_skip: (0, 0),
            marks: LineMarks::default(),
            mark_stops: Vec::new(),
            marks_label: String::new(),
            first_mark_pending: false,
            review_side: false,
            note_rows: BTreeMap::new(),
        }
    }

    pub fn key(&self) -> DocKey {
        (self.path.clone(), self.revision.clone())
    }

    /// Colour lines up to `upto`, at most `budget` of them. Returns whether
    /// any were coloured.
    pub(crate) fn highlight_through(
        &mut self,
        highlighter: &SyntaxHighlighter,
        upto: usize,
        budget: usize,
    ) -> bool {
        let Some(cursor) = self.highlight.as_mut() else {
            return false;
        };
        let done = self.highlighted.len();
        let end = upto.min(self.lines.len()).min(done + budget);
        if end <= done {
            return false;
        }
        let more = highlighter.highlight_more(cursor, &self.lines[done..end]);
        self.highlighted.extend(more);
        if self.highlighted.len() >= self.lines.len() {
            self.highlight = None;
        }
        true
    }

    fn set_marks(&mut self, marks: LineMarks, label: &str) {
        self.mark_stops = marks.stops();
        self.marks_label = if marks.is_empty() {
            String::new()
        } else {
            label.to_string()
        };
        self.marks = marks;
    }

    fn last_line(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    /// Rows line `idx` takes in the window: its text, and the comments
    /// drawn under it.
    pub(crate) fn rows(&self, idx: usize) -> usize {
        self.text_rows(idx) + self.note_rows.get(&idx).copied().unwrap_or(0)
    }

    /// Rows the text of line `idx` takes.
    pub(crate) fn text_rows(&self, idx: usize) -> usize {
        match self.lines.get(idx) {
            // A character is never wider than its bytes, so a line of few
            // enough bytes fits without measuring it.
            Some(line) if self.wrap_width > 0 && line.len() > self.wrap_width => {
                wrapped_row_char_ranges(line, self.wrap_width).len()
            }
            _ => 1,
        }
    }

    /// How many rows the renderer draws under each line this frame.
    pub(crate) fn set_note_rows(&mut self, rows: BTreeMap<usize, usize>) {
        self.note_rows = rows;
    }

    /// Rows of the top line scrolled off above the window: a wrapped line
    /// taller than the window scrolls by rows.
    pub(crate) fn wrap_skip(&self) -> usize {
        let (line, rows) = self.wrap_skip;
        if self.wrap_width > 0 && line == self.scroll {
            rows
        } else {
            0
        }
    }

    fn set_wrap_skip(&mut self, rows: usize) {
        self.wrap_skip = (self.scroll, rows);
    }

    fn is_tall(&self, idx: usize, height: usize) -> bool {
        self.wrap_width > 0 && self.text_rows(idx) > height
    }

    /// Scroll `rows` rows inside the cursor's line when it is taller than
    /// the window and has more to show that way.
    fn scroll_in_tall_line(&mut self, rows: usize, down: bool, height: usize) -> bool {
        if !self.is_tall(self.cursor, height) {
            return false;
        }
        if self.scroll != self.cursor {
            if down {
                self.scroll = self.cursor;
                self.set_wrap_skip(0);
            }
            return down;
        }
        let skip = self.wrap_skip();
        let last = self.rows(self.cursor) - height;
        if if down { skip >= last } else { skip == 0 } {
            return false;
        }
        self.set_wrap_skip(if down {
            skip.saturating_add(rows).min(last)
        } else {
            skip.saturating_sub(rows)
        });
        true
    }

    /// Put the end of the cursor's line in the window when the line is
    /// taller than that: where a motion coming from below enters it.
    fn show_tall_line_tail(&mut self, height: usize) {
        if self.is_tall(self.cursor, height) {
            self.scroll = self.cursor;
            self.set_wrap_skip(self.rows(self.cursor) - height);
        }
    }

    /// The first line of a window with at most `budget` rows above `line`.
    fn top_above(&self, line: usize, budget: usize) -> usize {
        let mut top = line;
        let mut used = 0;
        while top > 0 {
            used += self.rows(top - 1);
            if used > budget {
                break;
            }
            top -= 1;
        }
        top
    }

    /// The first line of a window that ends with `line`.
    fn top_for_bottom(&self, line: usize, height: usize) -> usize {
        self.top_above(line, height.saturating_sub(self.rows(line)))
    }

    /// The last line the window shows in full, or its first line.
    fn last_shown(&self, height: usize) -> usize {
        let mut used = self.rows(self.scroll).saturating_sub(self.wrap_skip());
        let mut line = self.scroll;
        while line < self.last_line() {
            used += self.rows(line + 1);
            if used > height {
                break;
            }
            line += 1;
        }
        line
    }

    fn max_scroll(&self, height: usize) -> usize {
        self.top_for_bottom(self.last_line(), height)
    }

    /// Keep the cursor inside the file and the window around the cursor.
    fn settle(&mut self, height: usize) {
        self.cursor = self.cursor.min(self.last_line());
        let height = height.max(1);
        let margin = SCROLL_MARGIN.min(height.saturating_sub(1) / 2);
        // Inside a tall line there is no margin to keep above the cursor.
        let inside = self.cursor == self.scroll && self.wrap_skip() > 0;
        if !inside && self.cursor < self.scroll + margin {
            self.scroll = self.cursor.saturating_sub(margin);
        }
        let bottom = (self.cursor + margin).min(self.last_line());
        if bottom > self.last_shown(height) {
            let top = self.top_for_bottom(bottom, height).min(self.cursor);
            self.scroll = self.scroll.max(top);
        }
        self.scroll = self.scroll.min(self.max_scroll(height));
    }

    /// Keep the cursor on screen without re-applying the margin, so a
    /// click near the edge of the window does not make it scroll.
    fn keep_cursor_on_screen(&mut self, height: usize) {
        self.cursor = self.cursor.min(self.last_line());
        let height = height.max(1);
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        }
        if self.cursor > self.last_shown(height) {
            self.scroll = self.top_for_bottom(self.cursor, height);
        }
        self.scroll = self.scroll.min(self.max_scroll(height));
        // Drop an offset left over from another line or another width.
        let skip = if self.is_tall(self.scroll, height) {
            self.wrap_skip().min(self.rows(self.scroll) - 1)
        } else {
            0
        };
        self.set_wrap_skip(skip);
    }

    fn recenter(&mut self, height: usize, how: Recenter) {
        let height = height.max(1);
        self.scroll = match how {
            Recenter::Top => self.cursor,
            Recenter::Center => {
                let room = height.saturating_sub(self.rows(self.cursor));
                self.top_above(self.cursor, (height / 2).min(room))
            }
            Recenter::Bottom => self.top_for_bottom(self.cursor, height),
        };
        self.scroll = self.scroll.min(self.max_scroll(height));
        self.set_wrap_skip(0);
    }

    fn go_to(&mut self, line: usize, height: usize) {
        self.cursor = line.min(self.last_line());
        let visible = self.cursor >= self.scroll && self.cursor <= self.last_shown(height.max(1));
        if visible {
            self.settle(height);
        } else {
            self.recenter(height, Recenter::Center);
        }
    }

    /// Move the cursor `delta` lines; a plain `j` / `k` first reads through
    /// a wrapped line that is taller than the window.
    fn move_cursor(&mut self, delta: isize, height: usize) {
        let height = height.max(1);
        if delta.abs() == 1 && self.scroll_in_tall_line(1, delta > 0, height) {
            return;
        }
        let before = self.cursor;
        self.cursor = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.last_line());
        self.settle(height);
        if delta == -1 && self.cursor != before {
            self.show_tall_line_tail(height);
        }
    }

    /// Move the cursor over `rows` rows of wrapped text, stopping at a line
    /// taller than the window so a page never steps over part of it.
    fn move_rows(&mut self, rows: usize, down: bool, height: usize) {
        let height = height.max(1);
        if self.scroll_in_tall_line(rows, down, height) {
            return;
        }
        let before = self.cursor;
        let mut used = 0;
        loop {
            let next = if down {
                self.cursor + 1
            } else {
                self.cursor.wrapping_sub(1)
            };
            if next >= self.lines.len() {
                break;
            }
            let taken = self.rows(next);
            if used > 0 && used + taken > rows {
                break;
            }
            used += taken;
            self.cursor = next;
            if used >= rows || taken > height {
                break;
            }
        }
        self.settle(height);
        if !down && self.cursor != before {
            self.show_tall_line_tail(height);
        }
    }

    /// Move the window `delta` rows, dragging the cursor only when it would
    /// leave it. Lines move whole, except ones taller than the window.
    fn scroll_window(&mut self, delta: isize, height: usize) {
        let height = height.max(1);
        let max = self.max_scroll(height);
        let rows = delta.unsigned_abs();
        let top = self.scroll;
        let skip = self.wrap_skip();
        if delta > 0 {
            if self.is_tall(top, height) && top >= max {
                self.set_wrap_skip((skip + rows).min(self.rows(top) - height));
            } else if self.is_tall(top, height) && skip + rows < self.rows(top) {
                self.set_wrap_skip(skip + rows);
            } else if self.is_tall(top, height) {
                self.scroll = top + 1;
            } else {
                let target = top.saturating_add(rows).min(max);
                self.scroll = (top + 1..target)
                    .find(|&line| self.is_tall(line, height))
                    .unwrap_or(target);
            }
        } else if skip > 0 {
            self.set_wrap_skip(skip.saturating_sub(rows));
        } else {
            let target = top.saturating_sub(rows);
            let tall = (target..top).rev().find(|&line| self.is_tall(line, height));
            self.scroll = tall.unwrap_or(target);
            if let Some(tall) = tall {
                let shown = rows - (top - 1 - tall);
                self.set_wrap_skip(self.rows(tall).saturating_sub(shown));
            }
        }
        // The margin does not apply at the two ends of the file.
        let margin = SCROLL_MARGIN.min(height.saturating_sub(1) / 2);
        let bottom = self.last_shown(height);
        let low = if self.scroll == 0 {
            0
        } else {
            (self.scroll + margin).min(bottom)
        };
        let high = if self.scroll >= max {
            self.last_line()
        } else {
            bottom.saturating_sub(margin).max(self.scroll)
        };
        self.cursor = self.cursor.clamp(low.min(high), high.max(low));
    }

    /// The line drawn `offset` rows below the top of the window.
    fn line_at_row(&self, offset: usize) -> usize {
        let mut left = offset + self.wrap_skip();
        let mut line = self.scroll;
        while line < self.last_line() && left >= self.rows(line) {
            left -= self.rows(line);
            line += 1;
        }
        line
    }
}

/// Whether the characters of `needle` occur in `hay` in that order.
fn has_letters_in_order(hay: &str, needle: &str) -> bool {
    let mut rest = hay.chars();
    needle.chars().all(|c| rest.any(|h| h == c))
}

/// One row of the folder tree as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub depth: usize,
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub expanded: bool,
}

#[derive(Default)]
struct DirNode {
    name: String,
    path: PathBuf,
    dirs: Vec<DirNode>,
    files: Vec<PathBuf>,
}

impl DirNode {
    fn build(files: &[PathBuf]) -> Self {
        let mut root = DirNode::default();
        for file in files {
            let mut node = &mut root;
            let mut prefix = PathBuf::new();
            if let Some(parent) = file.parent() {
                for component in parent.components() {
                    let name = component.as_os_str().to_string_lossy().into_owned();
                    prefix.push(component.as_os_str());
                    // The list is sorted, so the directory is nearly always
                    // the one added last.
                    let found = if node.dirs.last().is_some_and(|d| d.name == name) {
                        Some(node.dirs.len() - 1)
                    } else {
                        node.dirs.iter().position(|d| d.name == name)
                    };
                    let idx = found.unwrap_or_else(|| {
                        node.dirs.push(DirNode {
                            name,
                            path: prefix.clone(),
                            ..DirNode::default()
                        });
                        node.dirs.len() - 1
                    });
                    node = &mut node.dirs[idx];
                }
            }
            node.files.push(file.clone());
        }
        root.sort();
        root
    }

    fn sort(&mut self) {
        self.dirs.sort_by_cached_key(|d| d.name.to_lowercase());
        self.files.sort_by_cached_key(|f| {
            f.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        for dir in &mut self.dirs {
            dir.sort();
        }
    }

    fn rows(&self, depth: usize, expanded: &HashSet<PathBuf>, out: &mut Vec<TreeRow>) {
        for dir in &self.dirs {
            let open = expanded.contains(&dir.path);
            out.push(TreeRow {
                depth,
                name: dir.name.clone(),
                path: dir.path.clone(),
                is_dir: true,
                expanded: open,
            });
            if open {
                dir.rows(depth + 1, expanded, out);
            }
        }
        for file in &self.files {
            out.push(TreeRow {
                depth,
                name: file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: file.clone(),
                is_dir: false,
                expanded: false,
            });
        }
    }
}

/// The folder tree of the revision under review.
pub struct ProjectTree {
    files: Vec<PathBuf>,
    root: DirNode,
    expanded: HashSet<PathBuf>,
    pub rows: Vec<TreeRow>,
    pub selected: usize,
    pub scroll: usize,
    /// Rows the pane showed when it was last drawn.
    pub height: usize,
    /// Go-to-file filter (`/`): while it has text the rows are the matching
    /// files as a flat list.
    pub filter: String,
    pub filter_editing: bool,
    /// The pane the filter was started from, to hand the keys back to
    /// when it ends without opening a file.
    filter_from: Option<CodeFocus>,
}

impl ProjectTree {
    fn new(files: Vec<PathBuf>) -> Self {
        let root = DirNode::build(&files);
        let mut tree = Self {
            files,
            root,
            expanded: HashSet::new(),
            rows: Vec::new(),
            selected: 0,
            scroll: 0,
            height: 20,
            filter: String::new(),
            filter_editing: false,
            filter_from: None,
        };
        tree.rebuild();
        tree
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.files
            .binary_search_by(|f| f.as_path().cmp(path))
            .is_ok()
            || self.files.iter().any(|f| f == path)
    }

    fn rebuild(&mut self) {
        let keep = self.rows.get(self.selected).map(|r| r.path.clone());
        self.rows.clear();
        if self.filter.trim().is_empty() {
            self.root.rows(0, &self.expanded, &mut self.rows);
        } else {
            self.rows = self.filtered();
        }
        self.selected = keep
            .and_then(|path| self.rows.iter().position(|r| r.path == path))
            .unwrap_or(0);
        self.settle();
    }

    fn filtered(&self) -> Vec<TreeRow> {
        let terms: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut hits: Vec<(u8, usize, &PathBuf)> = Vec::new();
        for file in &self.files {
            let text = file.to_string_lossy().to_lowercase();
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let all = |hay: &str, test: fn(&str, &str) -> bool| {
                terms.iter().all(|t| test(hay, t.as_str()))
            };
            // The words as typed beat the letters in order (`cdvw` for
            // `code_view`), and the file's own name beats a folder's.
            let rank = if all(&name, |h, t| h.contains(t)) {
                u8::from(!terms.first().is_some_and(|t| name.starts_with(t.as_str())))
            } else if all(&text, |h, t| h.contains(t)) {
                2
            } else if all(&name, has_letters_in_order) {
                3
            } else if all(&text, has_letters_in_order) {
                4
            } else {
                continue;
            };
            hits.push((rank, text.len(), file));
        }
        hits.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| a.2.cmp(b.2)));
        hits.truncate(FILTER_ROW_LIMIT);
        hits.into_iter()
            .map(|(_, _, file)| TreeRow {
                depth: 0,
                name: file.to_string_lossy().into_owned(),
                path: file.clone(),
                is_dir: false,
                expanded: false,
            })
            .collect()
    }

    fn settle(&mut self) {
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        let height = self.height.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
        if self.selected >= self.scroll + height {
            self.scroll = self.selected + 1 - height;
        }
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(height));
    }

    fn move_by(&mut self, delta: isize) {
        let last = self.rows.len().saturating_sub(1) as isize;
        self.selected = (self.selected as isize + delta).clamp(0, last.max(0)) as usize;
        self.settle();
    }

    /// Open every folder above `path` and select it.
    fn reveal(&mut self, path: &Path) {
        let mut dir = path.parent();
        while let Some(d) = dir {
            if d.as_os_str().is_empty() {
                break;
            }
            self.expanded.insert(d.to_path_buf());
            dir = d.parent();
        }
        self.filter.clear();
        self.filter_editing = false;
        self.rebuild();
        if let Some(idx) = self.rows.iter().position(|r| r.path == path) {
            self.selected = idx;
            // Put it mid-pane when it was off screen.
            let height = self.height.max(1);
            if idx < self.scroll || idx >= self.scroll + height {
                self.scroll = idx.saturating_sub(height / 2);
            }
        }
        self.settle();
    }

    pub fn selected_row(&self) -> Option<&TreeRow> {
        self.rows.get(self.selected)
    }

    fn set_expanded(&mut self, path: &Path, open: bool) {
        if open {
            self.expanded.insert(path.to_path_buf());
        } else {
            self.expanded.remove(path);
        }
        self.rebuild();
    }
}

/// The file-history panel under the editor.
#[derive(Default)]
pub struct HistoryPanel {
    pub open: bool,
    /// The file whose history `rows` is, or is being loaded for.
    pub of: Option<PathBuf>,
    pub rows: Vec<FileRevision>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected: usize,
    pub scroll: usize,
    pub height: usize,
    preview_at: Option<Instant>,
    /// Where the editor was before the history cursor started showing
    /// other revisions. It becomes a jump-list entry once a preview is
    /// kept, so `Ctrl-o` returns there.
    preview_origin: Option<Location>,
}

impl HistoryPanel {
    fn settle(&mut self) {
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        let height = self.height.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
        if self.selected >= self.scroll + height {
            self.scroll = self.selected + 1 - height;
        }
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(height));
    }
}

/// A place the jump list (`Ctrl-o` / `Ctrl-i`) can return to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Location {
    current: PathBuf,
    path: PathBuf,
    revision: Option<String>,
    line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum JobTag {
    Blame(DocKey),
    Marks(DocKey),
    History(PathBuf),
}

enum CodeJob {
    Blame(DocKey, Result<Vec<Option<BlameLine>>, String>),
    Marks(DocKey, String, LineMarks),
    History(PathBuf, Result<Vec<FileRevision>, String>),
}

/// What [`App::code_view_show`] is asked to put in the middle pane.
struct Show {
    /// The file, as the review's revision names it, that this is a view of.
    current: PathBuf,
    /// Its path at `revision`, which differs across a rename.
    path: PathBuf,
    revision: Option<String>,
    line: Option<usize>,
    /// The path `revision` renamed the file from, when it is known.
    renamed_from: Option<PathBuf>,
    first_mark: bool,
}

/// State of the code view while it is open.
pub struct CodeView {
    /// Where git runs and working-tree files are read from.
    pub root: PathBuf,
    /// The review's revision: the newest commit of a commit review, `None`
    /// for anything that shows the working tree.
    pub base: Option<String>,
    pub base_label: String,
    pub focus: CodeFocus,
    pub show_tree: bool,
    pub show_blame: bool,
    pub tree: ProjectTree,
    /// The file the view is about, by its path at `base`. The middle pane
    /// may be showing an older revision of it under an older name.
    pub current: Option<PathBuf>,
    pub doc: Option<CodeDoc>,
    pub history: HistoryPanel,
    blame: HashMap<DocKey, Result<FileBlame, String>>,
    pub(crate) search: Option<SearchPattern>,
    jumps: Vec<Location>,
    jump_idx: usize,
    tx: mpsc::Sender<(JobTag, CodeJob)>,
    rx: mpsc::Receiver<(JobTag, CodeJob)>,
    pending: HashSet<JobTag>,
    /// Files the review changes and what it did to each, and the folders
    /// that hold them.
    pub changed: HashMap<PathBuf, char>,
    pub changed_dirs: HashSet<PathBuf>,
    review_order: Vec<PathBuf>,
    review_stamp: (usize, u64),
    /// Where the panes were last drawn, for the mouse, and how many text
    /// rows the editor had.
    pub tree_area: Rect,
    pub code_area: Rect,
    pub history_area: Rect,
    pub code_height: usize,
    /// Columns of code the editor shows beside its gutter.
    pub text_width: usize,
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn review_stamp(files: &[DiffFile]) -> (usize, u64) {
    (
        files.len(),
        files
            .iter()
            .fold(0_u64, |acc, f| acc.rotate_left(1) ^ f.content_hash),
    )
}

/// The new-side lines a review file changes, read off its hunks.
fn marks_from_diff_file(file: &DiffFile) -> LineMarks {
    let mut marks = LineMarks::default();
    for hunk in &file.hunks {
        let mut last_new = hunk.new_start.saturating_sub(1);
        let mut i = 0;
        while i < hunk.lines.len() {
            if hunk.lines[i].origin == LineOrigin::Context {
                if let Some(n) = hunk.lines[i].new_lineno {
                    last_new = n;
                }
                i += 1;
                continue;
            }
            // One block of changed lines: removals, additions, or both.
            let mut removed = 0_usize;
            let mut added: Vec<u32> = Vec::new();
            while i < hunk.lines.len() && hunk.lines[i].origin != LineOrigin::Context {
                match hunk.lines[i].origin {
                    LineOrigin::Deletion => removed += 1,
                    LineOrigin::Addition => added.extend(hunk.lines[i].new_lineno),
                    LineOrigin::Context => {}
                }
                i += 1;
            }
            if added.is_empty() {
                marks.removed_after.insert(last_new);
            } else {
                for (k, line) in added.iter().enumerate() {
                    let mark = if k < removed {
                        LineMark::Modified
                    } else {
                        LineMark::Added
                    };
                    marks.changed.insert(*line, mark);
                }
                last_new = added[added.len() - 1];
            }
        }
    }
    marks
}

impl CodeView {
    fn new(root: PathBuf, base: Option<String>, files: Vec<PathBuf>) -> Self {
        let base_label = match base.as_deref() {
            None => "working tree".to_string(),
            Some(rev) => file_view::describe_revision(&root, rev)
                .map(|(short, _, _)| short)
                .unwrap_or_else(|_| short_sha(rev)),
        };
        let (tx, rx) = mpsc::channel();
        Self {
            root,
            base,
            base_label,
            focus: CodeFocus::Code,
            show_tree: true,
            show_blame: true,
            tree: ProjectTree::new(files),
            current: None,
            doc: None,
            history: HistoryPanel::default(),
            blame: HashMap::new(),
            search: None,
            jumps: Vec::new(),
            jump_idx: 0,
            tx,
            rx,
            pending: HashSet::new(),
            changed: HashMap::new(),
            changed_dirs: HashSet::new(),
            review_order: Vec::new(),
            review_stamp: (0, 0),
            tree_area: Rect::default(),
            code_area: Rect::default(),
            history_area: Rect::default(),
            code_height: 20,
            text_width: 0,
        }
    }

    /// The rows each pane has in the frame being drawn. Scroll positions
    /// are fitted to them here, so a resize never leaves a cursor off
    /// screen.
    pub(crate) fn set_viewports(
        &mut self,
        tree: usize,
        (code, text_width): (usize, usize),
        history: usize,
        wrap: bool,
    ) {
        self.tree.height = tree.max(1);
        self.tree.settle();
        self.code_height = code.max(1);
        self.text_width = text_width;
        if let Some(doc) = self.doc.as_mut() {
            doc.wrap_width = if wrap { text_width } else { 0 };
            if wrap {
                doc.h_scroll = 0;
            }
            doc.keep_cursor_on_screen(self.code_height);
        }
        self.history.height = history.max(1);
        self.history.settle();
    }

    /// Take the review's file list: which files it changes, in its order.
    fn sync_review(&mut self, files: &[DiffFile]) {
        self.review_stamp = review_stamp(files);
        self.changed.clear();
        self.changed_dirs.clear();
        self.review_order.clear();
        // A file listed only for the comments on it is not a change.
        for file in files
            .iter()
            .filter(|f| !f.is_commit_message && !f.is_comment_context())
        {
            let path = file.display_path().clone();
            if path.as_os_str().is_empty() {
                continue;
            }
            let mut dir = path.parent();
            while let Some(d) = dir {
                if d.as_os_str().is_empty() || !self.changed_dirs.insert(d.to_path_buf()) {
                    break;
                }
                dir = d.parent();
            }
            self.changed.insert(path.clone(), file.status.as_char());
            self.review_order.push(path);
        }
    }

    /// The blame of the file in the middle pane, once it has arrived.
    pub fn doc_blame(&self) -> Option<&FileBlame> {
        let doc = self.doc.as_ref()?;
        self.blame.get(&doc.key())?.as_ref().ok()
    }

    /// Why the middle pane has no blame: still loading, or the error.
    pub fn doc_blame_status(&self) -> Option<String> {
        let doc = self.doc.as_ref()?;
        match self.blame.get(&doc.key()) {
            Some(Ok(_)) => None,
            Some(Err(e)) => Some(e.clone()),
            None if self.pending.contains(&JobTag::Blame(doc.key())) => {
                Some("loading\u{2026}".to_string())
            }
            None => None,
        }
    }

    /// The blame of the line under the cursor.
    pub fn cursor_blame(&self) -> Option<&BlameLine> {
        let doc = self.doc.as_ref()?;
        self.doc_blame()?.line(doc.cursor)
    }

    /// Whether the middle pane shows the review's own revision of the file.
    pub fn at_base(&self) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|doc| doc.revision == self.base)
    }

    pub fn has_pending_jobs(&self) -> bool {
        !self.pending.is_empty()
    }

    fn spawn(&mut self, tag: JobTag, work: impl FnOnce() -> CodeJob + Send + 'static) {
        if !self.pending.insert(tag.clone()) {
            return;
        }
        let tx = self.tx.clone();
        let sent = tag.clone();
        let spawned = std::thread::Builder::new()
            .name("tuicr-code-view".to_string())
            .spawn(move || {
                // The view may have closed meanwhile; nobody is listening.
                let _ = tx.send((sent, work()));
            });
        if spawned.is_err() {
            self.pending.remove(&tag);
        }
    }

    fn request_blame(&mut self) {
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        if doc.body != DocBody::Text || doc.lines.is_empty() {
            return;
        }
        let key = doc.key();
        if self.blame.contains_key(&key) {
            return;
        }
        let root = self.root.clone();
        let job_key = key.clone();
        self.spawn(JobTag::Blame(key), move || {
            let result = file_view::blame(&root, &job_key.0, job_key.1.as_deref())
                .map_err(|e| e.to_string().trim().to_string());
            CodeJob::Blame(job_key, result)
        });
    }

    fn request_history(&mut self) {
        let Some(current) = self.current.clone() else {
            return;
        };
        if self.history.of.as_ref() == Some(&current) {
            return;
        }
        self.history.of = Some(current.clone());
        self.history.rows.clear();
        self.history.error = None;
        self.history.loading = true;
        self.history.selected = 0;
        self.history.scroll = 0;
        self.history.preview_at = None;
        let root = self.root.clone();
        let base = self.base.clone();
        self.spawn(JobTag::History(current.clone()), move || {
            let result =
                file_view::file_history(&root, &current, base.as_deref(), file_view::HISTORY_LIMIT)
                    .map_err(|e| e.to_string().trim().to_string());
            CodeJob::History(current, result)
        });
    }

    fn apply(&mut self, job: CodeJob) {
        match job {
            CodeJob::Blame(key, result) => {
                self.blame.insert(key, result.map(FileBlame::new));
            }
            CodeJob::Marks(key, label, marks) => {
                let height = self.code_height;
                if let Some(doc) = self.doc.as_mut()
                    && doc.key() == key
                {
                    doc.set_marks(marks, &label);
                    if std::mem::take(&mut doc.first_mark_pending)
                        && let Some(first) = doc.mark_stops.first().copied()
                    {
                        doc.cursor = (first.max(1) - 1) as usize;
                        doc.cursor = doc.cursor.min(doc.last_line());
                        doc.recenter(height, Recenter::Center);
                    }
                }
            }
            CodeJob::History(path, result) => {
                if self.history.of.as_ref() != Some(&path) {
                    return;
                }
                self.history.loading = false;
                match result {
                    Ok(rows) => self.history.rows = rows,
                    Err(e) => self.history.error = Some(e),
                }
                self.select_history_row_of_doc();
            }
        }
    }

    /// Put the history cursor on the revision the middle pane shows.
    fn select_history_row_of_doc(&mut self) {
        let Some(revision) = self.doc.as_ref().and_then(|d| d.revision.as_deref()) else {
            return;
        };
        if let Some(idx) = self
            .history
            .rows
            .iter()
            .position(|row| row.id == revision || row.id.starts_with(revision))
        {
            self.history.selected = idx;
            self.history.settle();
        }
    }

    fn location(&self) -> Option<Location> {
        let doc = self.doc.as_ref()?;
        Some(Location {
            current: self.current.clone()?,
            path: doc.path.clone(),
            revision: doc.revision.clone(),
            line: doc.cursor,
        })
    }

    /// Remember where the cursor is before it jumps somewhere else.
    fn record_jump(&mut self) {
        self.keep_preview();
        let Some(location) = self.location() else {
            return;
        };
        self.push_jump(location);
    }

    /// A revision previewed from the history panel is being kept (pinned,
    /// or the keys went elsewhere): the place the previews started from
    /// goes on the jump list.
    fn keep_preview(&mut self) {
        let Some(origin) = self.history.preview_origin.take() else {
            return;
        };
        let moved = self
            .doc
            .as_ref()
            .is_some_and(|doc| doc.path != origin.path || doc.revision != origin.revision);
        if moved {
            self.push_jump(origin);
        }
    }

    /// Give the keys to `focus`.
    fn set_focus(&mut self, focus: CodeFocus) {
        if self.focus == CodeFocus::History && focus != CodeFocus::History {
            self.keep_preview();
        }
        self.focus = focus;
    }

    fn push_jump(&mut self, location: Location) {
        self.jumps.truncate(self.jump_idx);
        if self.jumps.last() != Some(&location) {
            self.jumps.push(location);
        }
        if self.jumps.len() > JUMP_LIMIT {
            let extra = self.jumps.len() - JUMP_LIMIT;
            self.jumps.drain(..extra);
        }
        self.jump_idx = self.jumps.len();
    }

    /// Find the next line matching the search, from the cursor, wrapping.
    /// Returns the line and whether the search wrapped.
    fn find_match(&self, forward: bool, include_cursor: bool) -> Option<(usize, bool)> {
        let pattern = self.search.as_ref()?;
        let doc = self.doc.as_ref()?;
        let count = doc.lines.len();
        if count == 0 {
            return None;
        }
        let start = doc.cursor.min(count - 1);
        let first = usize::from(!include_cursor);
        for step in first..=count {
            let idx = if forward {
                (start + step) % count
            } else {
                (start + count - (step % count)) % count
            };
            if pattern.is_match(&doc.lines[idx]) {
                let wrapped = if forward { idx < start } else { idx > start };
                return Some((idx, wrapped || (step == count && !include_cursor)));
            }
        }
        None
    }
}

impl App {
    /// Whether the code view is what the main area shows: it has the keys,
    /// or a prompt or popup opened from it is in front of it.
    pub fn code_view_active(&self) -> bool {
        if self.code_view.is_none() {
            return false;
        }
        let code = InputMode::CodeView;
        match self.input_mode {
            InputMode::CodeView => true,
            InputMode::Command => self.command_return_mode == code,
            InputMode::Search => {
                self.search_return_mode == code
                    || (self.search_return_mode == InputMode::Help
                        && self.overlay_return_mode == code)
            }
            InputMode::Help => self.overlay_return_mode == code,
            // A comment being written on a line of the open file.
            InputMode::Comment => self.comment_return_mode == code,
            InputMode::FindResults => self.find.from_code_view,
            // A choice asked from the code view (`<leader>*`'s word).
            InputMode::Confirm => self
                .pending_choice
                .as_ref()
                .is_some_and(|choice| choice.return_mode == code),
            InputMode::Palette => self.palette.as_ref().is_some_and(|p| p.return_mode == code),
            InputMode::Console => self.console.as_ref().is_some_and(|c| c.return_mode == code),
            InputMode::BranchPicker => self
                .branch_picker
                .as_ref()
                .is_some_and(|p| p.return_mode == code),
            InputMode::RepoPicker => self
                .repo_picker
                .as_ref()
                .is_some_and(|p| p.return_mode == code),
            _ => false,
        }
    }

    /// Whether the tree's go-to-file prompt is taking the keys.
    pub fn code_view_filter_editing(&self) -> bool {
        self.input_mode == InputMode::CodeView
            && self
                .code_view
                .as_ref()
                .is_some_and(|cv| cv.tree.filter_editing)
    }

    /// Where the code view reads from and which revision it shows: the
    /// newest commit of a commit review, the working tree otherwise.
    fn code_view_basis(&self) -> (PathBuf, Option<String>) {
        match &self.diff_source {
            DiffSource::CommitRange(ids) => (self.vcs_info.root_path.clone(), ids.last().cloned()),
            DiffSource::Submodule(sub) => (self.vcs_info.root_path.join(&sub.path), None),
            _ => (self.vcs_info.root_path.clone(), None),
        }
    }

    fn code_view_unavailable(&self) -> Option<&'static str> {
        if matches!(self.diff_source, DiffSource::PullRequest(_)) {
            Some("The code view needs a local review (working tree, staged, or commits)")
        } else if self.vcs_info.vcs_type != VcsType::Git {
            Some("The code view needs a Git repository")
        } else {
            None
        }
    }

    /// The file and line the review's cursor is on.
    fn code_view_target(&self) -> (Option<PathBuf>, Option<u32>) {
        if self.focused_panel == FocusedPanel::FileList {
            let path = match self.get_selected_tree_item() {
                Some(FileTreeItem::File { file_idx, .. }) => self
                    .diff_files
                    .get(file_idx)
                    .filter(|f| !f.is_commit_message)
                    .map(|f| f.display_path().clone()),
                _ => None,
            };
            if path.is_some() {
                return (path, None);
            }
        }
        let on_file = self
            .diff_files
            .get(self.diff_state.current_file_idx)
            .is_some_and(|f| !f.is_commit_message);
        let path = self.current_file_path().filter(|_| on_file).cloned();
        if path.is_none() {
            // The overview or the commit message: start on the review's
            // first file.
            let first = self
                .diff_files
                .iter()
                .find(|f| !f.is_commit_message)
                .map(|f| f.display_path().clone());
            return (first, None);
        }
        // Expanded context is unchanged code with a new-side line number.
        let expanded = match self.line_annotations.get(self.diff_state.cursor_line) {
            Some(super::AnnotatedLine::ExpandedContext { gap_id, line_idx }) => self
                .get_expanded_line(gap_id, *line_idx)
                .and_then(|l| l.new_lineno),
            _ => None,
        };
        let line = expanded.or_else(|| self.get_line_at_cursor().map(|(line, _)| line));
        (path, line)
    }

    /// `<leader>v` / `:code`: open the code view on the file and line under
    /// the review's cursor. `with_history` also opens the history panel and
    /// puts the keys there.
    pub fn open_code_view(&mut self, with_history: bool) {
        if let Some(why) = self.code_view_unavailable() {
            self.set_error(why);
            return;
        }
        let (root, base) = self.code_view_basis();
        let (path, line) = self.code_view_target();
        let files = match file_view::list_files(&root, base.as_deref()) {
            Ok(files) => files,
            Err(e) => {
                self.set_error(format!("Can't list the files: {}", e.to_string().trim()));
                return;
            }
        };
        let mut view = Box::new(CodeView::new(root, base, files));
        view.sync_review(&self.diff_files);
        // The pane heights are known only once drawn; a guess from the last
        // diff viewport keeps the first frame's scroll sensible.
        view.code_height = self.diff_state.viewport_height.max(5);
        view.tree.height = view.code_height;
        self.code_view = Some(view);
        self.pending_count = None;
        self.input_mode = InputMode::CodeView;
        match path {
            Some(path) => {
                let line = line.map(|n| n.saturating_sub(1) as usize);
                self.code_view_show(Show {
                    current: path.clone(),
                    path,
                    revision: self.code_view.as_ref().and_then(|cv| cv.base.clone()),
                    line,
                    renamed_from: None,
                    first_mark: false,
                });
                if let Some(cv) = self.code_view.as_mut()
                    && let Some(doc) = cv.doc.as_mut()
                {
                    doc.recenter(cv.code_height, Recenter::Center);
                }
            }
            None => {
                if let Some(cv) = self.code_view.as_mut() {
                    cv.set_focus(CodeFocus::Tree);
                }
            }
        }
        if with_history {
            self.code_view_show_history();
        }
        self.set_message(
            "Code view \u{00b7} c: comment \u{00b7} f: find in files \u{00b7} *: find the word \u{00b7} enter: the line's commit \u{00b7} esc: back to the review",
        );
    }

    /// Leave the code view. The review is as it was left; with `jump` its
    /// cursor is moved to the code view's file and line when the review
    /// has that file.
    pub fn close_code_view(&mut self, jump: bool) {
        let Some(cv) = self.code_view.take() else {
            return;
        };
        if self.input_mode == InputMode::CodeView {
            self.input_mode = InputMode::Normal;
        }
        if !jump {
            return;
        }
        let Some(current) = cv.current.as_ref() else {
            return;
        };
        let Some(idx) = self
            .diff_files
            .iter()
            .position(|f| !f.is_commit_message && f.display_path() == current)
        else {
            self.set_message(format!("{} is not part of this review", current.display()));
            return;
        };
        self.jump_to_file(idx);
        self.focused_panel = FocusedPanel::Diff;
        if cv.at_base()
            && let Some(doc) = cv.doc.as_ref()
            && !doc.lines.is_empty()
        {
            self.go_to_source_line(doc.cursor as u32 + 1, LineSide::New);
        }
    }

    /// `<leader>v`: into the code view from the review, and from the code
    /// view back to the review at the same file and line.
    pub fn toggle_code_view(&mut self) {
        if self.input_mode == InputMode::CodeView {
            self.close_code_view(true);
        } else {
            self.open_code_view(false);
        }
    }

    /// `<leader>H` / `:history`: the history of the file under the cursor.
    pub fn show_code_view_history(&mut self) {
        if self.input_mode == InputMode::CodeView {
            self.code_view_show_history();
        } else {
            self.open_code_view(true);
        }
    }

    /// Recompute the change marks the review gives `path`, when the
    /// review's new side is the revision the code view shows.
    fn code_view_review_marks(&self, path: &Path) -> Option<LineMarks> {
        let new_side_is_base = match &self.diff_source {
            DiffSource::CommitRange(_)
            | DiffSource::WorkingTree
            | DiffSource::Unstaged
            | DiffSource::StagedAndUnstaged
            | DiffSource::StagedUnstagedAndCommits(_) => true,
            DiffSource::Submodule(sub) => !sub.staged,
            DiffSource::Staged | DiffSource::PullRequest(_) => false,
        };
        if !new_side_is_base {
            return None;
        }
        self.diff_files
            .iter()
            .find(|f| {
                !f.is_commit_message
                    && !f.is_comment_context()
                    && f.new_path.as_deref() == Some(path)
            })
            .map(marks_from_diff_file)
    }

    /// Load a file at a revision into the middle pane and start whatever
    /// it still needs: marks, blame, history.
    fn code_view_show(&mut self, show: Show) {
        let Some(base) = self.code_view.as_ref().map(|cv| cv.base.clone()) else {
            return;
        };
        let at_base = show.revision == base;
        let review_marks = if at_base {
            self.code_view_review_marks(&show.path)
        } else {
            None
        };
        let review_side = self.code_view.as_ref().is_some_and(|cv| {
            self.code_doc_matches_review(&cv.root, &show.path, show.revision.as_deref())
        });
        let highlighter = self.theme.syntax_highlighter();
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let mut doc = CodeDoc::load(&cv.root, highlighter, show.path.clone(), show.revision);
        doc.review_side = review_side && doc.body == DocBody::Text;
        let height = cv.code_height;
        doc.wrap_width = cv.doc.as_ref().map_or(0, |doc| doc.wrap_width);
        if let Some(line) = show.line {
            doc.go_to(line, height);
        }
        let key = doc.key();
        let root = cv.root.clone();
        let is_text = doc.body == DocBody::Text;
        let mut marks_job: Option<Box<dyn FnOnce() -> CodeJob + Send>> = None;
        if let Some(marks) = review_marks {
            doc.set_marks(marks, "this review");
        } else if !is_text {
            // Nothing to mark.
        } else if at_base && key.1.is_none() {
            let job_key = key.clone();
            marks_job = Some(Box::new(move || {
                let marks =
                    file_view::working_tree_line_marks(&root, &job_key.0).unwrap_or_default();
                CodeJob::Marks(job_key, "uncommitted".to_string(), marks)
            }));
        } else if let (false, Some(revision)) = (at_base, key.1.clone()) {
            doc.first_mark_pending = show.first_mark;
            let job_key = key.clone();
            let renamed_from = show.renamed_from;
            let label = doc.rev_label.clone();
            marks_job = Some(Box::new(move || {
                let marks = file_view::commit_line_marks(
                    &root,
                    &job_key.0,
                    &revision,
                    renamed_from.as_deref(),
                )
                .unwrap_or_default();
                CodeJob::Marks(job_key, label, marks)
            }));
        }
        if cv.current.as_ref() != Some(&show.current) {
            cv.current = Some(show.current.clone());
            if cv.tree.contains(&show.current) {
                cv.tree.reveal(&show.current);
            }
        }
        cv.doc = Some(doc);
        if let Some(job) = marks_job {
            cv.spawn(JobTag::Marks(key), job);
        }
        if cv.show_blame {
            cv.request_blame();
        }
        if cv.history.open {
            cv.request_history();
            cv.select_history_row_of_doc();
        }
    }

    /// Open `path` at the review's revision, remembering where the cursor
    /// was for `Ctrl-o`.
    pub fn code_view_open_file(&mut self, path: PathBuf, line: Option<usize>) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.record_jump();
        let revision = cv.base.clone();
        self.code_view_show(Show {
            current: path.clone(),
            path,
            revision,
            line,
            renamed_from: None,
            first_mark: false,
        });
        if let Some(cv) = self.code_view.as_mut() {
            cv.set_focus(CodeFocus::Code);
        }
    }

    /// Open a find-in-files hit: `path` as the working tree has it (which
    /// is what was searched), at `line` (from 1), as a jump. With `query`
    /// the file's search becomes the text searched for, so `n` / `N` go
    /// through its matches in this file.
    pub fn code_view_open_hit(&mut self, path: &Path, line: u32, query: Option<&str>) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.record_jump();
        self.code_view_show(Show {
            current: path.to_path_buf(),
            path: path.to_path_buf(),
            revision: None,
            line: Some(line.saturating_sub(1) as usize),
            renamed_from: None,
            first_mark: false,
        });
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.set_focus(CodeFocus::Code);
        let height = cv.code_height;
        if let Some(doc) = cv.doc.as_mut() {
            doc.recenter(height, Recenter::Center);
        }
        if let Some(query) = query {
            cv.search = SearchPattern::new(&regex::escape(query)).ok();
        }
    }

    /// Drain the workers, show a history preview that has come due, and
    /// colour a few more lines. Returns whether the screen changed.
    pub fn poll_code_view(&mut self) -> bool {
        if self.code_view.is_none() {
            return false;
        }
        if self.input_mode == InputMode::Normal {
            // Something else took the screen and gave it to the review.
            self.code_view = None;
            return false;
        }
        let mut changed = self.code_view_follow_review();
        let Some(cv) = self.code_view.as_mut() else {
            return changed;
        };
        while let Ok((tag, job)) = cv.rx.try_recv() {
            cv.pending.remove(&tag);
            cv.apply(job);
            changed = true;
        }
        let preview_due = cv
            .history
            .preview_at
            .is_some_and(|due| Instant::now() >= due);
        if preview_due {
            cv.history.preview_at = None;
            self.code_view_show_history_row(false);
            changed = true;
        }
        let highlighter = self.theme.syntax_highlighter();
        if let Some(cv) = self.code_view.as_mut() {
            let wanted = cv
                .doc
                .as_ref()
                .map_or(0, |doc| doc.scroll + cv.code_height * 3);
            if let Some(doc) = cv.doc.as_mut() {
                changed |= doc.highlight_through(highlighter, wanted, HIGHLIGHT_TICK_LINES);
            }
        }
        changed && self.code_view_active()
    }

    /// Keep up with a review that changed while the code view was open: a
    /// reload refreshes the change colours, another review reopens the
    /// view on it.
    fn code_view_follow_review(&mut self) -> bool {
        if self.code_view_unavailable().is_some() {
            self.close_code_view(false);
            return true;
        }
        let basis = self.code_view_basis();
        let stamp = review_stamp(&self.diff_files);
        let Some(cv) = self.code_view.as_ref() else {
            return false;
        };
        if (cv.root.clone(), cv.base.clone()) != basis {
            let keep = cv.current.clone().zip(cv.doc.as_ref().map(|d| d.cursor));
            let focus = cv.focus;
            let history = cv.history.open;
            let files = file_view::list_files(&basis.0, basis.1.as_deref()).unwrap_or_default();
            let mut view = Box::new(CodeView::new(basis.0, basis.1, files));
            view.sync_review(&self.diff_files);
            view.code_height = cv.code_height;
            view.tree.height = cv.tree.height;
            view.show_tree = cv.show_tree;
            view.show_blame = cv.show_blame;
            view.focus = focus;
            view.history.open = history;
            let revision = view.base.clone();
            self.code_view = Some(view);
            if let Some((path, line)) = keep {
                self.code_view_show(Show {
                    current: path.clone(),
                    path,
                    revision,
                    line: Some(line),
                    renamed_from: None,
                    first_mark: false,
                });
            }
            return true;
        }
        if cv.review_stamp != stamp {
            let at_base = cv.at_base();
            let path = cv.doc.as_ref().map(|d| d.path.clone());
            let marks = path
                .as_deref()
                .filter(|_| at_base)
                .and_then(|p| self.code_view_review_marks(p));
            if let Some(cv) = self.code_view.as_mut() {
                cv.sync_review(&self.diff_files);
                if let (Some(marks), Some(doc)) = (marks, cv.doc.as_mut()) {
                    doc.set_marks(marks, "this review");
                }
            }
            return true;
        }
        false
    }

    /// The working tree changed under the view (an editor returned, the
    /// review was reloaded): read the file again and drop its blame.
    pub fn code_view_refresh_working_tree(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if cv.base.is_some() {
            return;
        }
        cv.blame.retain(|key, _| key.1.is_some());
        if let Ok(files) = file_view::list_files(&cv.root, None) {
            let expanded = std::mem::take(&mut cv.tree.expanded);
            let (selected, scroll, height) = (cv.tree.selected, cv.tree.scroll, cv.tree.height);
            cv.tree = ProjectTree::new(files);
            cv.tree.expanded = expanded;
            cv.tree.height = height;
            cv.tree.rebuild();
            cv.tree.selected = selected;
            cv.tree.scroll = scroll;
            cv.tree.settle();
        }
        let Some((current, doc)) = cv.current.clone().zip(cv.doc.as_ref()) else {
            return;
        };
        if doc.revision.is_some() {
            return;
        }
        let (line, scroll, h_scroll) = (doc.cursor, doc.scroll, doc.h_scroll);
        self.code_view_show(Show {
            current: current.clone(),
            path: current,
            revision: None,
            line: Some(line),
            renamed_from: None,
            first_mark: false,
        });
        if let Some(cv) = self.code_view.as_mut()
            && let Some(doc) = cv.doc.as_mut()
        {
            doc.scroll = scroll;
            doc.h_scroll = h_scroll;
            doc.settle(cv.code_height);
        }
    }

    // ----- movement -------------------------------------------------------

    /// `j` / `k` and the wheel: the cursor of whichever pane has the keys.
    pub fn code_view_move(&mut self, delta: isize) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        match cv.focus {
            CodeFocus::Tree => cv.tree.move_by(delta),
            CodeFocus::History => {
                let last = cv.history.rows.len().saturating_sub(1) as isize;
                let before = cv.history.selected;
                cv.history.selected =
                    (cv.history.selected as isize + delta).clamp(0, last.max(0)) as usize;
                cv.history.settle();
                if cv.history.selected != before {
                    cv.history.preview_at = Some(Instant::now() + PREVIEW_DELAY);
                }
            }
            CodeFocus::Code => {
                if let Some(doc) = cv.doc.as_mut() {
                    doc.move_cursor(delta, cv.code_height);
                }
            }
        }
    }

    fn code_view_page_rows(&self) -> usize {
        self.code_view.as_ref().map_or(1, |cv| match cv.focus {
            CodeFocus::Tree => cv.tree.height,
            CodeFocus::History => cv.history.height,
            CodeFocus::Code => cv.code_height,
        })
    }

    pub fn code_view_page(&mut self, down: bool, half: bool) {
        let rows = self.code_view_page_rows().max(2);
        let n = if half { rows / 2 } else { rows - 1 };
        if let Some(cv) = self.code_view.as_mut()
            && cv.focus == CodeFocus::Code
            && let Some(doc) = cv.doc.as_mut()
            && doc.wrap_width > 0
        {
            doc.move_rows(n, down, cv.code_height);
            return;
        }
        let n = n as isize;
        self.code_view_move(if down { n } else { -n });
    }

    /// `g` / `G`: the first or last row of the focused pane.
    pub fn code_view_edge(&mut self, bottom: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if cv.focus == CodeFocus::Code {
            cv.record_jump();
        }
        self.code_view_move(if bottom {
            isize::MAX / 2
        } else {
            isize::MIN / 2
        });
        if bottom
            && let Some(cv) = self.code_view.as_mut()
            && cv.focus == CodeFocus::Code
            && let Some(doc) = cv.doc.as_mut()
        {
            doc.show_tall_line_tail(cv.code_height);
        }
    }

    /// `{N}G` / `:N`: go to line `line` (1-based) of the file.
    pub fn code_view_goto_line(&mut self, line: usize) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.record_jump();
        let height = cv.code_height;
        if cv.doc.is_some() {
            cv.set_focus(CodeFocus::Code);
        }
        if let Some(doc) = cv.doc.as_mut() {
            doc.go_to(line.saturating_sub(1), height);
        }
    }

    /// `Ctrl-e` / `Ctrl-y`: move the window, dragging the cursor only when
    /// it would leave it.
    pub fn code_view_scroll(&mut self, delta: isize) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        match cv.focus {
            CodeFocus::Tree => {
                let max = cv.tree.rows.len().saturating_sub(cv.tree.height.max(1)) as isize;
                cv.tree.scroll = (cv.tree.scroll as isize + delta).clamp(0, max.max(0)) as usize;
                let (top, height) = (cv.tree.scroll, cv.tree.height.max(1));
                cv.tree.selected = cv.tree.selected.clamp(top, top + height - 1);
                cv.tree.settle();
            }
            CodeFocus::History => {
                let height = cv.history.height.max(1);
                let max = cv.history.rows.len().saturating_sub(height) as isize;
                cv.history.scroll =
                    (cv.history.scroll as isize + delta).clamp(0, max.max(0)) as usize;
                let top = cv.history.scroll;
                let clamped = cv.history.selected.clamp(top, top + height - 1);
                if clamped != cv.history.selected {
                    cv.history.selected = clamped;
                    cv.history.preview_at = Some(Instant::now() + PREVIEW_DELAY);
                }
                cv.history.settle();
            }
            CodeFocus::Code => {
                if let Some(doc) = cv.doc.as_mut() {
                    doc.scroll_window(delta, cv.code_height);
                }
            }
        }
    }

    /// `h` / `l` in the editor: pan sideways.
    pub fn code_view_pan(&mut self, delta: isize) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let room = cv.text_width;
        let Some(doc) = cv.doc.as_mut() else {
            return;
        };
        if doc.wrap_width > 0 {
            self.set_message("Wrap is on \u{00b7} zw to pan instead");
            return;
        }
        let max = doc.max_width.saturating_sub(room);
        doc.h_scroll = doc.h_scroll.saturating_add_signed(delta).min(max);
    }

    /// `zH` / `zL` in the editor: pan half its width.
    pub fn code_view_pan_half(&mut self, right: bool) {
        let half = self
            .code_view
            .as_ref()
            .map_or(1, |cv| (cv.text_width / 2).max(1)) as isize;
        self.code_view_pan(if right { half } else { -half });
    }

    /// `zs` / `ze` in the editor: pan to the start of the lines, or to the
    /// end of the longest one on screen.
    pub fn code_view_pan_edge(&mut self, end: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let (room, height) = (cv.text_width, cv.code_height);
        let Some(doc) = cv.doc.as_mut().filter(|doc| doc.wrap_width == 0) else {
            return;
        };
        doc.h_scroll = if end {
            let shown = doc.scroll..=doc.last_shown(height);
            let longest = doc.lines.get(shown).unwrap_or_default();
            let width = longest.iter().map(|line| line.width()).max().unwrap_or(0);
            width.saturating_sub(room)
        } else {
            0
        };
    }

    /// `zz` / `zt` / `zb`.
    pub fn code_view_recenter(&mut self, how: Recenter) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let height = cv.code_height;
        if let Some(doc) = cv.doc.as_mut() {
            doc.recenter(height, how);
        }
    }

    /// `]` / `[`: the next or previous changed block of the file.
    pub fn code_view_next_mark(&mut self, forward: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let height = cv.code_height;
        let Some(doc) = cv.doc.as_mut() else {
            return;
        };
        if doc.mark_stops.is_empty() {
            self.set_message("No changed lines are marked in this file");
            return;
        }
        let here = doc.cursor as u32 + 1;
        let target = if forward {
            doc.mark_stops.iter().copied().find(|stop| *stop > here)
        } else {
            doc.mark_stops
                .iter()
                .rev()
                .copied()
                .find(|stop| *stop < here)
        };
        match target {
            Some(line) => {
                doc.go_to((line.max(1) - 1) as usize, height);
                cv.set_focus(CodeFocus::Code);
            }
            None if forward => self.set_message("No more changes below"),
            None => self.set_message("No more changes above"),
        }
    }

    /// `}` / `{`: the next or previous file of the review.
    pub fn code_view_review_file(&mut self, forward: bool) {
        let Some(cv) = self.code_view.as_ref() else {
            return;
        };
        if cv.review_order.is_empty() {
            self.set_message("The review has no files");
            return;
        }
        let at = cv
            .current
            .as_ref()
            .and_then(|current| cv.review_order.iter().position(|p| p == current));
        let count = cv.review_order.len();
        let next = match (at, forward) {
            (Some(idx), true) if idx + 1 < count => idx + 1,
            (Some(_), true) => {
                self.set_message("Last file of the review");
                return;
            }
            (Some(idx), false) if idx > 0 => idx - 1,
            (Some(_), false) => {
                self.set_message("First file of the review");
                return;
            }
            (None, true) => 0,
            (None, false) => count - 1,
        };
        let path = cv.review_order[next].clone();
        self.code_view_open_file(path.clone(), None);
        // Start on the file's first change, where a reviewer wants to be.
        if let Some(cv) = self.code_view.as_mut()
            && let Some(doc) = cv.doc.as_mut()
            && let Some(first) = doc.mark_stops.first().copied()
        {
            doc.go_to((first.max(1) - 1) as usize, cv.code_height);
        }
        self.set_message(format!(
            "{} \u{00b7} file {} of {count} in the review",
            path.display(),
            next + 1
        ));
    }

    // ----- panes ----------------------------------------------------------

    /// `Tab` / `Shift-Tab`: the next pane that is on screen.
    pub fn code_view_cycle_focus(&mut self, forward: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let mut order = Vec::with_capacity(3);
        if cv.show_tree {
            order.push(CodeFocus::Tree);
        }
        order.push(CodeFocus::Code);
        if cv.history.open {
            order.push(CodeFocus::History);
        }
        let at = order.iter().position(|f| *f == cv.focus).unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        cv.set_focus(order[next]);
    }

    /// `<leader>h/j/k/l`: the pane in that direction.
    pub fn code_view_focus_dir(&mut self, key: char) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let next = match (key, cv.focus) {
            ('h', _) if cv.show_tree => CodeFocus::Tree,
            ('l', CodeFocus::Tree) => CodeFocus::Code,
            ('j', CodeFocus::Code) if cv.history.open => CodeFocus::History,
            ('k', CodeFocus::History) => CodeFocus::Code,
            (_, focus) => focus,
        };
        cv.set_focus(next);
    }

    /// `<leader>e`: show or hide the folder tree.
    pub fn code_view_toggle_tree(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.show_tree = !cv.show_tree;
        if cv.show_tree {
            cv.set_focus(CodeFocus::Tree);
            if let Some(current) = cv.current.clone() {
                cv.tree.reveal(&current);
            }
        } else if cv.focus == CodeFocus::Tree {
            cv.set_focus(CodeFocus::Code);
        }
    }

    /// `a`: show or hide the blame gutter.
    pub fn code_view_toggle_blame(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.show_blame = !cv.show_blame;
        if cv.show_blame {
            cv.request_blame();
        }
        let status = if cv.show_blame { "on" } else { "off" };
        self.set_message(format!("Annotations: {status}"));
    }

    /// `Esc`: step back one layer at a time: a filter, a search, a side
    /// pane's focus, and last the code view itself.
    pub fn code_view_escape(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if !cv.tree.filter.is_empty() {
            cv.tree.filter.clear();
            cv.tree.filter_editing = false;
            cv.tree.rebuild();
            if let Some(current) = cv.current.clone() {
                cv.tree.reveal(&current);
            }
        } else if cv.search.is_some() {
            cv.search = None;
        } else if cv.focus != CodeFocus::Code && cv.doc.is_some() {
            cv.set_focus(CodeFocus::Code);
        } else {
            self.close_code_view(false);
        }
    }

    // ----- folder tree ----------------------------------------------------

    /// `Enter` / `Space` in the tree: open the file, or open or close the
    /// folder.
    pub fn code_view_tree_activate(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(row) = cv.tree.selected_row().cloned() else {
            return;
        };
        if row.is_dir {
            cv.tree.set_expanded(&row.path, !row.expanded);
        } else {
            self.code_view_open_file(row.path, None);
        }
    }

    /// `l` in the tree: open a closed folder, step into an open one, open
    /// a file.
    pub fn code_view_tree_right(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(row) = cv.tree.selected_row().cloned() else {
            return;
        };
        if !row.is_dir {
            self.code_view_open_file(row.path, None);
        } else if row.expanded {
            cv.tree.move_by(1);
        } else {
            cv.tree.set_expanded(&row.path, true);
        }
    }

    /// `h` in the tree: close an open folder, else go to the parent.
    pub fn code_view_tree_left(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(row) = cv.tree.selected_row().cloned() else {
            return;
        };
        if row.is_dir && row.expanded {
            cv.tree.set_expanded(&row.path, false);
            return;
        }
        let Some(parent) = row.path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return;
        };
        if let Some(idx) = cv
            .tree
            .rows
            .iter()
            .position(|r| r.is_dir && r.path == parent)
        {
            cv.tree.selected = idx;
            cv.tree.settle();
        }
    }

    /// `/` in the tree, `f` anywhere: start the go-to-file filter.
    pub fn code_view_filter_start(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.show_tree = true;
        cv.tree.filter_from = Some(cv.focus);
        cv.set_focus(CodeFocus::Tree);
        cv.tree.filter.clear();
        cv.tree.filter_editing = true;
        cv.tree.rebuild();
    }

    /// Apply an edit to the go-to-file filter and list its matches.
    pub fn code_view_filter_edit(&mut self, edit: impl FnOnce(&mut String)) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        edit(&mut cv.tree.filter);
        cv.tree.selected = 0;
        cv.tree.scroll = 0;
        cv.tree.rows.clear();
        cv.tree.rebuild();
    }

    /// `Enter` in the filter: open the selected match.
    pub fn code_view_filter_submit(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.tree.filter_editing = false;
        if cv.tree.filter.trim().is_empty() {
            cv.tree.filter.clear();
            cv.tree.rebuild();
            if let Some(from) = cv.tree.filter_from.take() {
                cv.set_focus(from);
            }
            return;
        }
        match cv.tree.selected_row().cloned() {
            Some(row) => self.code_view_open_file(row.path, None),
            None => {
                let text = cv.tree.filter.clone();
                cv.tree.filter.clear();
                cv.tree.rebuild();
                if let Some(from) = cv.tree.filter_from.take() {
                    cv.set_focus(from);
                }
                self.set_warning(format!("No file matches \"{text}\""));
            }
        }
    }

    /// `Esc` in the filter: give the tree back.
    pub fn code_view_filter_cancel(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.tree.filter.clear();
        cv.tree.filter_editing = false;
        cv.tree.rebuild();
        if let Some(current) = cv.current.clone() {
            cv.tree.reveal(&current);
        }
        if let Some(from) = cv.tree.filter_from.take() {
            cv.set_focus(from);
        }
    }

    // ----- search ---------------------------------------------------------

    /// `Enter` in the `/` prompt opened from the code view.
    pub fn code_view_search_submit(&mut self) {
        let text = self.search_buffer.clone();
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if text.is_empty() {
            cv.search = None;
            return;
        }
        match SearchPattern::new(&text) {
            Ok(pattern) => {
                cv.search = Some(pattern);
                cv.record_jump();
                self.code_view_search_step(true, true);
            }
            Err(e) => self.set_error(format!("Bad search pattern: {e}")),
        }
    }

    /// `n` / `N`.
    pub fn code_view_search_next(&mut self, forward: bool) {
        if self
            .code_view
            .as_ref()
            .is_some_and(|cv| cv.search.is_none())
        {
            self.set_message("No search yet: / starts one");
            return;
        }
        self.code_view_search_step(forward, false);
    }

    fn code_view_search_step(&mut self, forward: bool, include_cursor: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let found = cv.find_match(forward, include_cursor);
        let height = cv.code_height;
        let pattern = cv
            .search
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        match (found, cv.doc.as_mut()) {
            (Some((line, wrapped)), Some(doc)) => {
                doc.go_to(line, height);
                cv.set_focus(CodeFocus::Code);
                if wrapped {
                    let edge = if forward { "top" } else { "bottom" };
                    self.set_message(format!("Search wrapped to the {edge}"));
                }
            }
            _ => self.set_warning(format!("Not found in this file: {pattern}")),
        }
    }

    // ----- jump list ------------------------------------------------------

    fn code_view_go_to_location(&mut self, location: Location) {
        self.code_view_show(Show {
            current: location.current,
            path: location.path,
            revision: location.revision,
            line: Some(location.line),
            renamed_from: None,
            first_mark: false,
        });
    }

    /// `Ctrl-o`: back to where the cursor was before the last jump.
    pub fn code_view_back(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if cv.jump_idx >= cv.jumps.len() {
            // At the head: it joins the list, so that Ctrl-i can come back
            // to where this started.
            if let Some(here) = cv.location()
                && cv.jumps.last() != Some(&here)
            {
                cv.jumps.push(here);
            }
            cv.jump_idx = cv.jumps.len().saturating_sub(1);
        }
        if cv.jump_idx == 0 {
            self.set_message("At the oldest place in the jump list");
            return;
        }
        cv.jump_idx -= 1;
        let target = cv.jumps[cv.jump_idx].clone();
        cv.set_focus(CodeFocus::Code);
        self.code_view_go_to_location(target);
    }

    /// `Ctrl-i`: forward again after `Ctrl-o`.
    pub fn code_view_forward(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if cv.jump_idx + 1 >= cv.jumps.len() {
            self.set_message("At the newest place in the jump list");
            return;
        }
        cv.jump_idx += 1;
        let target = cv.jumps[cv.jump_idx].clone();
        cv.set_focus(CodeFocus::Code);
        self.code_view_go_to_location(target);
    }

    // ----- blame ----------------------------------------------------------

    /// The blame of the line under the cursor, or a message saying why
    /// there is none.
    fn code_view_cursor_blame(&mut self) -> Option<BlameLine> {
        let cv = self.code_view.as_mut()?;
        let line = cv.doc.as_ref().map(|doc| doc.cursor + 1)?;
        if let Some(blame) = cv.cursor_blame() {
            return Some(blame.clone());
        }
        let message = match cv.doc_blame_status() {
            Some(status) if status.starts_with("loading") => {
                "Blame is still loading; try again in a moment".to_string()
            }
            Some(error) => format!("Blame failed: {error}"),
            None if cv.doc_blame().is_some() => format!("Line {line} is not committed yet"),
            None => {
                cv.request_blame();
                "Blame is loading; try again in a moment".to_string()
            }
        };
        self.set_message(message);
        None
    }

    /// `Enter` in the editor: go to the commit that last changed the line
    /// under the cursor. The file is shown as that commit left it, with
    /// the lines the commit changed marked.
    pub fn code_view_goto_line_commit(&mut self) {
        let Some(blame) = self.code_view_cursor_blame() else {
            return;
        };
        let short = short_sha(&blame.sha);
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(current) = cv.current.clone() else {
            return;
        };
        if cv
            .doc
            .as_ref()
            .is_some_and(|doc| doc.revision.as_deref() == Some(blame.sha.as_str()))
        {
            self.set_message(format!(
                "Already at {short}, which last changed this line \u{00b7} p: the file before it"
            ));
            return;
        }
        cv.record_jump();
        let renamed_from = blame
            .previous
            .as_ref()
            .filter(|(_, path)| *path != blame.orig_path)
            .map(|(_, path)| PathBuf::from(path));
        self.code_view_show(Show {
            current,
            path: PathBuf::from(&blame.orig_path),
            revision: Some(blame.sha.clone()),
            line: Some(blame.orig_line.saturating_sub(1) as usize),
            renamed_from,
            first_mark: false,
        });
        self.set_message(format!(
            "{short} \u{00b7} {} \u{00b7} {} \u{00b7} {} \u{00b7} ctrl-o: back",
            blame.author,
            blame.time.format("%Y-%m-%d"),
            blame.summary
        ));
    }

    /// `p`: the file as it was before the commit that last changed the
    /// line under the cursor.
    pub fn code_view_before_line_commit(&mut self) {
        let Some(blame) = self.code_view_cursor_blame() else {
            return;
        };
        let short = short_sha(&blame.sha);
        let Some((parent, parent_path)) = blame.previous.clone() else {
            self.set_message(format!("{short} is where this file begins"));
            return;
        };
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(current) = cv.current.clone() else {
            return;
        };
        cv.record_jump();
        self.code_view_show(Show {
            current,
            path: PathBuf::from(parent_path),
            revision: Some(parent),
            line: Some(blame.orig_line.saturating_sub(1) as usize),
            renamed_from: None,
            first_mark: false,
        });
        self.set_message(format!(
            "The file before {short} ({}) \u{00b7} ctrl-o: back",
            blame.summary
        ));
    }

    /// `w`: back to the review's own revision of the file.
    pub fn code_view_show_base(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let Some(current) = cv.current.clone() else {
            return;
        };
        if cv.at_base() {
            let label = cv.base_label.clone();
            self.set_message(format!("Already showing the {label} version"));
            return;
        }
        cv.record_jump();
        let line = cv.doc.as_ref().map(|doc| doc.cursor);
        let revision = cv.base.clone();
        self.code_view_show(Show {
            current: current.clone(),
            path: current,
            revision,
            line,
            renamed_from: None,
            first_mark: false,
        });
    }

    /// The commit the focused pane points at: the history row, or the
    /// blame of the cursor line.
    fn code_view_pointed_commit(&mut self) -> Option<String> {
        let cv = self.code_view.as_ref()?;
        if cv.focus == CodeFocus::History {
            return cv
                .history
                .rows
                .get(cv.history.selected)
                .map(|r| r.id.clone());
        }
        self.code_view_cursor_blame().map(|blame| blame.sha)
    }

    /// `o`: load the pointed-at commit as the review.
    pub fn code_view_open_commit_as_review(&mut self) {
        let Some(sha) = self.code_view_pointed_commit() else {
            return;
        };
        let short = short_sha(&sha);
        self.close_code_view(false);
        match self.open_revision_range(&sha) {
            Ok(_) => self.set_message(format!(
                "Reviewing {short} \u{00b7} <leader>g to pick another review"
            )),
            Err(e) => self.set_error(format!("Can't open {short}: {}", e.to_string().trim())),
        }
    }

    /// `y`: copy the pointed-at commit's id.
    pub fn code_view_copy_commit(&mut self) {
        let Some(sha) = self.code_view_pointed_commit() else {
            return;
        };
        match crate::output::copy_text_to_clipboard(&sha) {
            Ok(_) => self.set_message(format!("Copied {sha}")),
            Err(e) => self.set_error(format!("Copy failed: {e}")),
        }
    }

    /// `e`: open the file in the editor at the cursor line.
    pub fn code_view_edit(&mut self) {
        let Some(cv) = self.code_view.as_ref() else {
            return;
        };
        let (path, line) = match (cv.focus, cv.tree.selected_row()) {
            (CodeFocus::Tree, Some(row)) if !row.is_dir => (Some(row.path.clone()), None),
            (CodeFocus::Tree, _) => (None, None),
            _ => (
                cv.current.clone(),
                cv.doc.as_ref().map(|doc| doc.cursor as u32 + 1),
            ),
        };
        let Some(path) = path else {
            self.set_warning("Move onto a file to edit it");
            return;
        };
        let absolute = cv.root.join(&path);
        if !absolute.is_file() {
            self.set_warning(format!("{} is not in the working tree", path.display()));
            return;
        }
        self.pending_editor_target = Some(EditorTarget {
            path: absolute,
            line,
            column: None,
            label: path.display().to_string(),
        });
    }

    // ----- history --------------------------------------------------------

    /// `H`: open the history panel and put the keys there; from the panel,
    /// close it.
    pub fn code_view_show_history(&mut self) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        if cv.history.open && cv.focus == CodeFocus::History {
            cv.history.open = false;
            cv.history.preview_at = None;
            cv.set_focus(CodeFocus::Code);
            return;
        }
        if cv.current.is_none() {
            self.set_warning("Open a file to see its history");
            return;
        }
        cv.history.open = true;
        cv.set_focus(CodeFocus::History);
        cv.request_history();
        cv.select_history_row_of_doc();
    }

    /// Show the file as of the selected history row. `pin` is `Enter`: it
    /// is a jump, and the keys go back to the editor.
    pub fn code_view_show_history_row(&mut self, pin: bool) {
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        cv.history.preview_at = None;
        let Some(row) = cv.history.rows.get(cv.history.selected).cloned() else {
            return;
        };
        let Some(current) = cv.current.clone() else {
            return;
        };
        let shown = cv
            .doc
            .as_ref()
            .is_some_and(|doc| doc.revision.as_deref() == Some(row.id.as_str()));
        if pin {
            if cv.history.preview_origin.is_some() {
                // Keeps the preview: where it started is now a jump back.
                cv.keep_preview();
            } else if !shown {
                cv.record_jump();
            }
            cv.set_focus(CodeFocus::Code);
        } else if cv.history.preview_origin.is_none() {
            cv.history.preview_origin = cv.location();
        }
        if shown {
            return;
        }
        let line = cv.doc.as_ref().map(|doc| doc.cursor);
        self.code_view_show(Show {
            current,
            path: row.path.clone(),
            revision: Some(row.id.clone()),
            line,
            renamed_from: row.renamed_from.clone(),
            first_mark: true,
        });
    }

    /// `Enter`, by pane.
    pub fn code_view_enter(&mut self) {
        match self.code_view.as_ref().map(|cv| cv.focus) {
            Some(CodeFocus::Tree) => self.code_view_tree_activate(),
            Some(CodeFocus::History) => self.code_view_show_history_row(true),
            Some(CodeFocus::Code) => self.code_view_goto_line_commit(),
            None => {}
        }
    }

    // ----- mouse ----------------------------------------------------------

    fn code_view_pane_at(&self, column: u16, row: u16) -> Option<(CodeFocus, Rect)> {
        let cv = self.code_view.as_ref()?;
        let inside = |area: Rect| {
            area.width > 0
                && area.height > 0
                && column >= area.x
                && column < area.right()
                && row >= area.y
                && row < area.bottom()
        };
        if cv.show_tree && inside(cv.tree_area) {
            Some((CodeFocus::Tree, cv.tree_area))
        } else if cv.history.open && inside(cv.history_area) {
            Some((CodeFocus::History, cv.history_area))
        } else if inside(cv.code_area) {
            Some((CodeFocus::Code, cv.code_area))
        } else {
            None
        }
    }

    /// The wheel: scroll the pane under the pointer without moving focus.
    pub fn code_view_wheel(&mut self, column: u16, row: u16, delta: isize) {
        let Some((pane, _)) = self.code_view_pane_at(column, row) else {
            return;
        };
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        // Borrow the pane's scrolling without moving the keys there.
        let focus = cv.focus;
        cv.focus = pane;
        self.code_view_scroll(delta);
        if let Some(cv) = self.code_view.as_mut() {
            cv.focus = focus;
        }
    }

    /// A click: focus the pane and put its cursor on the row. A click on
    /// the row already selected in the tree or the history opens it.
    pub fn code_view_click(&mut self, column: u16, row: u16) {
        let Some((pane, area)) = self.code_view_pane_at(column, row) else {
            return;
        };
        let Some(cv) = self.code_view.as_mut() else {
            return;
        };
        let offset = (row - area.y) as usize;
        cv.set_focus(pane);
        match pane {
            CodeFocus::Tree => {
                let idx = cv.tree.scroll + offset;
                if idx >= cv.tree.rows.len() {
                    return;
                }
                // One click opens, as in the review's own file list.
                cv.tree.selected = idx;
                self.code_view_tree_activate();
            }
            CodeFocus::History => {
                let idx = cv.history.scroll + offset;
                if idx >= cv.history.rows.len() {
                    return;
                }
                let again = cv.history.selected == idx;
                cv.history.selected = idx;
                if again {
                    self.code_view_show_history_row(true);
                } else {
                    cv.history.preview_at = Some(Instant::now() + PREVIEW_DELAY);
                }
            }
            CodeFocus::Code => {
                if let Some(doc) = cv.doc.as_mut() {
                    doc.cursor = doc.line_at_row(offset);
                }
            }
        }
    }

    /// Wait for the workers and take their results. Tests only: the real
    /// loop picks them up a tick at a time.
    #[cfg(test)]
    pub(crate) fn code_view_settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(cv) = self.code_view.as_mut() {
                // A preview does not wait out its delay in a test.
                if cv.history.preview_at.is_some() {
                    cv.history.preview_at = Some(Instant::now());
                }
            }
            self.poll_code_view();
            let busy = self
                .code_view
                .as_ref()
                .is_some_and(|cv| cv.has_pending_jobs() || cv.history.preview_at.is_some());
            if !busy {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "code view workers never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// How many rows of the editor the frame is about to draw; the renderer
/// colours that far before it builds its lines.
pub(crate) fn highlight_for_frame(doc: &mut CodeDoc, highlighter: &SyntaxHighlighter, rows: usize) {
    let upto = doc.scroll + rows + 1;
    doc.highlight_through(highlighter, upto, HIGHLIGHT_FRAME_LINES);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn tree_lists_folders_first_and_opens_them_on_request() {
        let mut tree = ProjectTree::new(paths(&[
            "Cargo.toml",
            "README.md",
            "src/app/mod.rs",
            "src/app/tree.rs",
            "src/main.rs",
        ]));
        let names = |tree: &ProjectTree| -> Vec<String> {
            tree.rows
                .iter()
                .map(|r| format!("{}{}", "  ".repeat(r.depth), r.name))
                .collect()
        };
        assert_eq!(names(&tree), ["src", "Cargo.toml", "README.md"]);

        tree.reveal(Path::new("src/app/tree.rs"));
        assert_eq!(
            names(&tree),
            [
                "src",
                "  app",
                "    mod.rs",
                "    tree.rs",
                "  main.rs",
                "Cargo.toml",
                "README.md"
            ]
        );
        assert_eq!(
            tree.selected_row().map(|r| r.name.as_str()),
            Some("tree.rs")
        );

        tree.set_expanded(Path::new("src/app"), false);
        assert_eq!(
            names(&tree),
            ["src", "  app", "  main.rs", "Cargo.toml", "README.md"]
        );
    }

    #[test]
    fn filter_ranks_a_match_in_the_file_name_first() {
        let mut tree = ProjectTree::new(paths(&[
            "docs/tree/notes.md",
            "src/app/tree.rs",
            "src/ui/file_tree.rs",
        ]));
        tree.filter = "tree".to_string();
        tree.rebuild();
        let listed: Vec<&str> = tree.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            listed,
            [
                "src/app/tree.rs",
                "src/ui/file_tree.rs",
                "docs/tree/notes.md"
            ]
        );

        tree.filter = "ui tree".to_string();
        tree.rebuild();
        let listed: Vec<&str> = tree.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(listed, ["src/ui/file_tree.rs"]);
    }

    #[test]
    fn tabs_expand_to_the_next_stop_and_control_characters_go() {
        assert_eq!(clean_line("\tx"), "    x");
        assert_eq!(clean_line("ab\tx"), "ab  x");
        assert_eq!(clean_line("a\u{1b}[0mb\r"), "a[0mb");
        assert_eq!(clean_line("plain"), "plain");
    }

    #[test]
    fn recency_ranks_commits_by_time() {
        use chrono::TimeZone;
        let at = |sha: &str, secs: i64| {
            Some(BlameLine {
                sha: sha.to_string(),
                time: chrono::Utc.timestamp_opt(secs, 0).unwrap(),
                ..BlameLine::default()
            })
        };
        let blame = FileBlame::new(vec![at("a", 100), None, at("b", 300), at("c", 200)]);
        let recency = |idx: usize| blame.recency(blame.line(idx).unwrap());
        assert_eq!(recency(0), 0.0);
        assert_eq!(recency(2), 1.0);
        assert_eq!(recency(3), 0.5);
        assert!(blame.line(1).is_none());
    }
}
