//! Comments written in the code view, and the lines the review's diff shows
//! only because a comment sits on them.
//!
//! `c` in the code view writes a line comment on the review's version of
//! the file under the cursor: any file of the project, any line of it. It
//! is an ordinary line comment of the session (new side, no commit id), so
//! the export, the comment list and the session file treat it like one
//! written in the diff.
//!
//! The diff draws a line comment under the hunk line it belongs to, and a
//! comment from the code view is usually on no hunk line. For each such
//! comment [`App::install_comment_context`] adds a hunk of unchanged lines
//! around it to the file's hunks, and lists a file the review does not
//! change at all as a file of only such hunks. They are real `DiffHunk`s,
//! marked by their header ([`DiffHunk::is_comment_context`]), so the
//! renderers, the comment keys, navigation and gap expansion need to know
//! nothing about them; what must not treat them as changes (staging, the
//! reload fingerprint, the code view's change marks) asks the marker.

use std::collections::BTreeMap;

use super::*;
use crate::model::{COMMENT_CONTEXT_FILE_HASH, COMMENT_CONTEXT_TAG, CodeSnippet};
use crate::vcs::git::file_view;

/// Unchanged lines shown above and below a commented line.
const COMMENT_CONTEXT_LINES: u32 = 3;
/// Hidden lines this few, between a comment's lines and the hunk or file
/// start beside them, are shown as well.
const COMMENT_CONTEXT_JOIN: u32 = 2;

/// Per file, the new-side line ranges (first, last) the diff shows for
/// comments, in order.
type ContextRanges = BTreeMap<PathBuf, Vec<(u32, u32)>>;

/// What [`App::install_comment_context`] last worked out and put in the
/// diff, to tell when there is nothing to redo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CommentContext {
    wanted: ContextRanges,
    /// The hunks it added: file and first new-side line.
    installed: Vec<(PathBuf, u32)>,
}

/// Which version of the files a review's new-side line numbers count.
enum ReviewSide {
    WorkingTree,
    Index,
    Commit(String),
}

/// Where the diff's cursor is, to find again once rows were added or taken
/// away above it.
struct CursorAnchor {
    path: Option<PathBuf>,
    line: Option<(u32, LineSide)>,
    rows_above: usize,
}

impl App {
    /// The file a comment being written or edited belongs to.
    pub(in crate::app) fn comment_target_path(&self) -> Option<PathBuf> {
        self.comment_path
            .clone()
            .or_else(|| self.current_file_path().cloned())
    }

    /// Whether the comment editor was opened from the code view.
    pub fn commenting_in_code_view(&self) -> bool {
        self.input_mode == InputMode::Comment
            && self.comment_return_mode == InputMode::CodeView
            && self.code_view.is_some()
    }

    fn review_side(&self) -> Option<ReviewSide> {
        match &self.diff_source {
            DiffSource::CommitRange(ids) => ids.last().cloned().map(ReviewSide::Commit),
            DiffSource::WorkingTree
            | DiffSource::Unstaged
            | DiffSource::StagedAndUnstaged
            | DiffSource::StagedUnstagedAndCommits(_) => Some(ReviewSide::WorkingTree),
            DiffSource::Staged => Some(ReviewSide::Index),
            // A submodule's paths are not the session's, and a pull
            // request's comments go to the forge by diff position.
            DiffSource::Submodule(_) | DiffSource::PullRequest(_) => None,
        }
    }

    /// Whether `path` at `revision` (the working tree when `None`) reads
    /// the same as the review's version of it, so that a line number there
    /// is a line number of the review's new side.
    pub(in crate::app) fn code_doc_matches_review(
        &self,
        root: &Path,
        path: &Path,
        revision: Option<&str>,
    ) -> bool {
        if self.vcs_info.vcs_type != VcsType::Git {
            return false;
        }
        match (self.review_side(), revision) {
            (Some(ReviewSide::WorkingTree), None) => true,
            (Some(ReviewSide::Commit(tip)), Some(revision)) if tip == revision => true,
            // A search hit opens the working tree's copy, which is the
            // reviewed commit's unless the file was edited since.
            (Some(ReviewSide::Commit(tip)), None) => {
                file_view::working_tree_matches(root, path, Some(&tip))
            }
            (Some(ReviewSide::Index), None) => file_view::working_tree_matches(root, path, None),
            _ => false,
        }
    }

    /// Whether a line comment's number counts lines of the version the
    /// code view shows as the review's.
    fn comment_on_review_side(&self, comment: &Comment) -> bool {
        if comment.side == Some(LineSide::Old) {
            return false;
        }
        match (&comment.commit_id, self.review_side()) {
            (None, _) => true,
            (Some(id), Some(ReviewSide::Commit(tip))) => *id == tip,
            (Some(_), _) => false,
        }
    }

    /// The line comments the code view shows in its open file: 0-based
    /// line each one is drawn under, in file order.
    pub fn code_view_comments(&self) -> Vec<(usize, &Comment)> {
        let Some(doc) = self.code_view.as_ref().and_then(|cv| cv.doc.as_ref()) else {
            return Vec::new();
        };
        if !doc.review_side {
            return Vec::new();
        }
        let Some(review) = self.session.files.get(&doc.path) else {
            return Vec::new();
        };
        let mut found: Vec<(usize, &Comment)> = review
            .line_comments
            .iter()
            .flat_map(|(line, comments)| comments.iter().map(move |c| (*line, c)))
            .filter(|(_, comment)| self.comment_on_review_side(comment))
            .map(|(line, comment)| (line.saturating_sub(1) as usize, comment))
            .collect();
        found.sort_by_key(|(line, comment)| (*line, comment.created_at));
        found
    }

    /// The file and line (from 1) a code view comment would go on, or why
    /// there is none.
    fn code_view_comment_spot(&self) -> std::result::Result<(PathBuf, u32), String> {
        let Some(cv) = self.code_view.as_ref() else {
            return Err("No file open".to_string());
        };
        if cv.focus != CodeFocus::Code {
            return Err("Put the cursor on a line of the file to comment on it".to_string());
        }
        let Some(doc) = cv.doc.as_ref() else {
            return Err("No file open".to_string());
        };
        if doc.body != DocBody::Text || doc.lines.is_empty() {
            return Err("Nothing to comment on here".to_string());
        }
        if !doc.review_side {
            let why = if self.review_side().is_none() {
                "Comments can't be written in the code view for this kind of review".to_string()
            } else if doc.revision.is_none() {
                format!(
                    "{} was edited since the reviewed version, so its lines don't match: comment in the review",
                    doc.path.display()
                )
            } else {
                format!(
                    "This is {} as of {}: w goes back to the review's version, where comments go",
                    doc.path.display(),
                    doc.rev_label
                )
            };
            return Err(why);
        }
        Ok((doc.path.clone(), doc.cursor as u32 + 1))
    }

    /// The last of the user's own unsent comments under the code view's
    /// cursor line: the key its line comments are stored under, and its id.
    fn code_view_comment_under_cursor(&self) -> Option<(u32, String)> {
        let cursor = self
            .code_view
            .as_ref()
            .and_then(|cv| cv.doc.as_ref())
            .map(|doc| doc.cursor)?;
        self.code_view_comments()
            .into_iter()
            .rev()
            .find(|(line, comment)| *line == cursor && !comment.is_locked())
            .map(|(line, comment)| (line as u32 + 1, comment.id.clone()))
    }

    /// `c` in the code view: write a comment on the cursor line.
    pub fn code_view_add_comment(&mut self) {
        let (path, line) = match self.code_view_comment_spot() {
            Ok(spot) => spot,
            Err(why) => {
                self.set_message(why);
                return;
            }
        };
        self.input_mode = InputMode::Comment;
        self.comment_buffer.clear();
        self.comment_cursor = 0;
        self.comment_type = self.default_comment_type();
        self.comment_is_review_level = false;
        self.comment_is_file_level = false;
        self.comment_line = Some((line, LineSide::New));
        self.comment_line_range = None;
        self.editing_comment_id = None;
        self.comment_path = Some(path);
        self.comment_return_mode = InputMode::CodeView;
    }

    /// `i` in the code view: edit the comment under the cursor line.
    pub fn code_view_edit_comment(&mut self) {
        let Some((line, id)) = self.code_view_comment_under_cursor() else {
            self.set_message("No comment of yours on this line: c writes one");
            return;
        };
        let Some(path) = self
            .code_view
            .as_ref()
            .and_then(|cv| cv.doc.as_ref())
            .map(|doc| doc.path.clone())
        else {
            return;
        };
        let Some(comment) = self.session.comment_mut(&id).map(|c| c.clone()) else {
            return;
        };
        self.input_mode = InputMode::Comment;
        self.comment_buffer = comment.content.clone();
        // As in the review: vim's `i` starts at the text's start, the plain
        // editor at its end.
        self.comment_cursor = if self.comment_vim_enabled {
            0
        } else {
            self.comment_buffer.len()
        };
        self.comment_type = comment.comment_type.clone();
        self.comment_is_review_level = false;
        self.comment_is_file_level = false;
        self.comment_line = Some((line, LineSide::New));
        self.comment_line_range = None;
        self.editing_comment_id = Some(id);
        self.comment_path = Some(path);
        self.comment_return_mode = InputMode::CodeView;
    }

    /// `dd` in the code view: delete the comment under the cursor line.
    pub fn code_view_delete_comment(&mut self) {
        let Some((_, id)) = self.code_view_comment_under_cursor() else {
            self.set_message("No comment of yours on this line");
            return;
        };
        let Some(location) = self.session.find_comment_by_id(&id) else {
            return;
        };
        self.delete_comment(&location);
    }

    /// The code a new comment on `range` of `path` sits on: from the code
    /// view's open file when the comment is being written there, else
    /// from the loaded diff.
    pub(in crate::app) fn snippet_for_new_comment(
        &self,
        path: &Path,
        range: LineRange,
        side: LineSide,
    ) -> Option<CodeSnippet> {
        if self.comment_return_mode == InputMode::CodeView {
            let doc = self.code_view.as_ref().and_then(|cv| cv.doc.as_ref())?;
            if doc.path != path || !doc.review_side {
                return None;
            }
            let first = range.start.saturating_sub(CodeSnippet::CONTEXT).max(1);
            let numbered: Vec<(u32, &str)> = (first..=range.end + CodeSnippet::CONTEXT)
                .filter_map(|n| doc.lines.get(n as usize - 1).map(|text| (n, text.as_str())))
                .collect();
            return CodeSnippet::around(range, &numbered);
        }
        self.diff_snippet(path, range, side)
    }

    /// The code on `range` of `path` as the loaded diff has it on `side`.
    pub(in crate::app) fn diff_snippet(
        &self,
        path: &Path,
        range: LineRange,
        side: LineSide,
    ) -> Option<CodeSnippet> {
        let file = self
            .diff_files
            .iter()
            .find(|f| !f.is_commit_message && f.display_path() == path)?;
        file.hunks.iter().find_map(|hunk| {
            let numbered: Vec<(u32, &str)> = hunk
                .lines
                .iter()
                .filter_map(|line| {
                    let number = match side {
                        LineSide::New => line.new_lineno,
                        LineSide::Old => line.old_lineno,
                    }?;
                    // The other side's changed lines are not this side's
                    // neighbours.
                    let ours = !matches!(
                        (side, line.origin),
                        (LineSide::New, LineOrigin::Deletion)
                            | (LineSide::Old, LineOrigin::Addition)
                    );
                    ours.then_some((number, line.content.as_str()))
                })
                .collect();
            CodeSnippet::around(range, &numbered)
        })
    }

    /// Give every line comment that has none the code it sits on, where
    /// the loaded diff still shows the version the comment counted lines
    /// in. Run before an export, for comments that came from the command
    /// line or from a session saved before snippets were kept.
    pub fn fill_comment_snippets(&mut self) {
        let narrowed = Self::is_strict_commit_selection(
            self.commit_selection_range,
            self.review_commits.len(),
        );
        let shown_commit = self.commit_id_for_new_comment();
        let mut found: Vec<(String, CodeSnippet)> = Vec::new();
        for (path, review) in &self.session.files {
            for (line, comments) in &review.line_comments {
                for comment in comments.iter().filter(|c| c.snippet.is_none()) {
                    let same_version = match &comment.commit_id {
                        None => !narrowed,
                        Some(id) => shown_commit.as_ref() == Some(id),
                    };
                    if !same_version {
                        continue;
                    }
                    let range = comment.line_range.unwrap_or(LineRange::single(*line));
                    let side = comment.side.unwrap_or(LineSide::New);
                    if let Some(snippet) = self.diff_snippet(path, range, side) {
                        found.push((comment.id.clone(), snippet));
                    }
                }
            }
        }
        for (id, snippet) in found {
            if let Some(comment) = self.session.comment_mut(&id) {
                comment.snippet = Some(snippet);
            }
        }
    }

    /// Whether the loaded diff's new side is the version code view
    /// comments count lines in, so their lines can be shown in it.
    fn comment_context_applies(&self) -> bool {
        if self.vcs_info.vcs_type != VcsType::Git || self.is_pristine_mode {
            return false;
        }
        if self.review_side().is_none() {
            return false;
        }
        // The inline selector can narrow the diff to commits that end
        // before the review's newest one; its lines are then an older
        // version's.
        self.commit_selection_range
            .is_none_or(|(start, _)| start == 0)
    }

    /// The lines the diff must show beyond the review's own hunks.
    fn comment_context_wanted(&self) -> ContextRanges {
        let mut wanted = ContextRanges::new();
        if !self.comment_context_applies() {
            return wanted;
        }
        for (path, review) in &self.session.files {
            let mut ranges: Vec<(u32, u32)> = review
                .line_comments
                .iter()
                .flat_map(|(line, comments)| comments.iter().map(move |c| (*line, c)))
                .filter(|(_, comment)| self.comment_on_review_side(comment))
                .map(|(line, comment)| {
                    let range = comment.line_range.unwrap_or(LineRange::single(line));
                    (range.start.max(1), range.end.max(1))
                })
                .collect();
            if ranges.is_empty() {
                continue;
            }
            let file = self.diff_files.iter().find(|f| {
                !f.is_commit_message && !f.is_comment_context() && f.display_path() == path
            });
            // The review's own hunks of the file, as new-side line spans.
            let hunks: Vec<(u32, u32)> = match file {
                Some(file) if file.is_binary || file.is_too_large => continue,
                Some(file) if file.status == FileStatus::Deleted => continue,
                Some(file) => file
                    .hunks
                    .iter()
                    .filter(|h| !h.is_comment_context() && h.new_count > 0)
                    .map(|h| (h.new_start, h.new_start + h.new_count - 1))
                    .collect(),
                // A review narrowed to a path (`-p`) lists nothing outside it.
                None if self
                    .path_filter
                    .as_deref()
                    .is_some_and(|filter| !path.starts_with(filter)) =>
                {
                    continue;
                }
                None => Vec::new(),
            };
            ranges.sort_unstable();
            let mut windows: Vec<(u32, u32)> = Vec::new();
            for (start, end) in ranges {
                // The diff draws a comment under its last line.
                if hunks.iter().any(|(lo, hi)| (*lo..=*hi).contains(&end)) {
                    continue;
                }
                // Stay inside the gap between the hunks around the comment.
                let floor = hunks
                    .iter()
                    .filter(|(_, hi)| *hi < end)
                    .map(|(_, hi)| hi + 1)
                    .max()
                    .unwrap_or(1);
                let ceiling = hunks
                    .iter()
                    .filter(|(lo, _)| *lo > end)
                    .map(|(lo, _)| lo - 1)
                    .min()
                    .unwrap_or(u32::MAX);
                let mut first = start.saturating_sub(COMMENT_CONTEXT_LINES).max(floor);
                let mut last = end.saturating_add(COMMENT_CONTEXT_LINES).min(ceiling);
                // A line or two left hidden between this and its neighbour
                // is not worth an expander row: show them.
                if first - floor <= COMMENT_CONTEXT_JOIN {
                    first = floor;
                }
                if ceiling != u32::MAX && ceiling - last <= COMMENT_CONTEXT_JOIN {
                    last = ceiling;
                }
                match windows.last_mut() {
                    Some((_, prev_last)) if first <= prev_last.saturating_add(1) => {
                        *prev_last = (*prev_last).max(last);
                    }
                    _ => windows.push((first, last)),
                }
            }
            if !windows.is_empty() {
                wanted.insert(path.clone(), windows);
            }
        }
        wanted
    }

    /// The comment-context hunks in the diff right now.
    fn comment_context_present(&self) -> Vec<(PathBuf, u32)> {
        let mut present: Vec<(PathBuf, u32)> = self
            .diff_files
            .iter()
            .flat_map(|file| {
                file.hunks
                    .iter()
                    .filter(|hunk| hunk.is_comment_context())
                    .map(|hunk| (file.display_path().clone(), hunk.new_start))
            })
            .collect();
        present.sort();
        present
    }

    /// Make the diff show the lines comments sit on that the review's own
    /// hunks do not: see the module docs. Idempotent and cheap when there
    /// is nothing to change; returns whether `diff_files` changed, in
    /// which case the annotations are stale and no expanded gap is kept.
    ///
    /// Every loader calls this through `sort_files_by_directory`, before
    /// anything is laid out; comment edits go through
    /// [`App::resync_comment_context`].
    pub(in crate::app) fn install_comment_context(&mut self) -> bool {
        let wanted = self.comment_context_wanted();
        let present = self.comment_context_present();
        if wanted == self.comment_context.wanted && present == self.comment_context.installed {
            return false;
        }
        if wanted.is_empty() && present.is_empty() {
            self.comment_context = CommentContext::default();
            return false;
        }

        self.diff_files.retain(|file| !file.is_comment_context());
        for file in &mut self.diff_files {
            file.hunks.retain(|hunk| !hunk.is_comment_context());
        }

        let mut added: Vec<DiffFile> = Vec::new();
        for (path, windows) in &wanted {
            let at = self
                .diff_files
                .iter()
                .position(|f| !f.is_commit_message && f.display_path() == path);
            let (old_path, new_path, status) = match at {
                Some(at) => {
                    let file = &self.diff_files[at];
                    (file.old_path.clone(), file.new_path.clone(), file.status)
                }
                None => (Some(path.clone()), Some(path.clone()), FileStatus::Modified),
            };
            let mut hunks: Vec<DiffHunk> = Vec::new();
            for &(first, last) in windows {
                let Ok(mut lines) = self.context_provider().fetch_context_lines(
                    old_path.as_ref(),
                    new_path.as_ref(),
                    status,
                    first,
                    last,
                ) else {
                    continue;
                };
                let Some(new_start) = lines.first().and_then(|line| line.new_lineno) else {
                    // Past the end of the file, or the file is gone.
                    continue;
                };
                // Old-side numbers follow from the hunk before, as they do
                // for expanded context.
                let delta = at
                    .and_then(|at| {
                        self.diff_files[at]
                            .hunks
                            .iter()
                            .rfind(|h| h.new_start < new_start)
                    })
                    .map_or(0_i64, |h| {
                        (i64::from(h.new_start) + i64::from(h.new_count))
                            - (i64::from(h.old_start) + i64::from(h.old_count))
                    });
                for line in &mut lines {
                    line.origin = LineOrigin::Context;
                    if let Some(n) = line.new_lineno {
                        line.old_lineno = Some((i64::from(n) - delta).max(1) as u32);
                    }
                }
                let count = lines.len() as u32;
                let old_start = (i64::from(new_start) - delta).max(1) as u32;
                hunks.push(DiffHunk {
                    header: format!(
                        "@@ -{old_start},{count} +{new_start},{count} @@ {COMMENT_CONTEXT_TAG}"
                    ),
                    lines,
                    old_start,
                    old_count: count,
                    new_start,
                    new_count: count,
                });
            }
            if hunks.is_empty() {
                continue;
            }
            match at {
                Some(at) => {
                    let file = &mut self.diff_files[at];
                    file.hunks.extend(hunks);
                    file.hunks.sort_by_key(|hunk| hunk.new_start);
                }
                None => added.push(DiffFile {
                    old_path,
                    new_path,
                    status,
                    hunks,
                    is_binary: false,
                    is_too_large: false,
                    is_commit_message: false,
                    content_hash: COMMENT_CONTEXT_FILE_HASH,
                }),
            }
        }
        // The export says so of each: the review does not change the file.
        for file in &added {
            if let Some(review) = self.session.files.get_mut(file.display_path()) {
                review.outside_change = true;
            }
        }
        self.diff_files.extend(added);

        // Gap ids count hunks, which just moved.
        self.clear_expanded_gaps();
        self.comment_context = CommentContext {
            wanted,
            installed: self.comment_context_present(),
        };
        true
    }

    fn cursor_anchor(&self) -> CursorAnchor {
        let line = match self.line_annotations.get(self.diff_state.cursor_line) {
            Some(AnnotatedLine::LineComment { line, side, .. }) => Some((*line, *side)),
            _ => self.get_line_at_cursor(),
        };
        CursorAnchor {
            path: self.current_file_path().cloned(),
            line,
            rows_above: self
                .diff_state
                .cursor_line
                .saturating_sub(self.diff_state.scroll_offset),
        }
    }

    /// After a comment was added, moved or removed: bring the diff's extra
    /// hunks up to date and keep the review's cursor on the line it was on.
    pub(in crate::app) fn resync_comment_context(&mut self) {
        let anchor = self.cursor_anchor();
        if !self.install_comment_context() {
            return;
        }
        // Puts added files in tree order and the cursor back on its file.
        self.sort_files_by_directory(false);
        self.populate_file_line_count_cache();
        self.expand_all_dirs();
        self.rebuild_annotations();

        let on_file = anchor.path.is_some() && self.current_file_path() == anchor.path.as_ref();
        if !on_file {
            return;
        }
        if let Some((line, side)) = anchor.line
            && let FindSourceLineResult::Exact(row) | FindSourceLineResult::Nearest(row) =
                self.find_source_line_in_diff(line, side)
        {
            self.diff_state.cursor_line = row;
        }
        let max_scroll = self.max_scroll_offset();
        self.diff_state.scroll_offset = self
            .diff_state
            .cursor_line
            .saturating_sub(anchor.rows_above)
            .min(max_scroll);
        self.update_current_file_from_cursor();
    }
}
