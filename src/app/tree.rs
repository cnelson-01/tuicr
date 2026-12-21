use super::*;

impl App {
    pub fn set_compact_folders(&mut self, enabled: bool) {
        self.compact_folders = enabled;
        self.ensure_valid_tree_selection();
    }

    pub fn file_list_down(&mut self, n: usize) {
        let visible_items = self.build_visible_items();
        let max_idx = visible_items.len().saturating_sub(1);
        let new_idx = (self.file_list_state.selected() + n).min(max_idx);
        self.file_list_state.select(new_idx);
        self.follow_file_list_in_single_file_view();
    }

    pub fn file_list_up(&mut self, n: usize) {
        let new_idx = self.file_list_state.selected().saturating_sub(n);
        self.file_list_state.select(new_idx);
        self.follow_file_list_in_single_file_view();
    }

    /// In single-file view the diff panel always shows one file at a time,
    /// so navigating the file list with j/k should reveal the highlighted
    /// file immediately instead of waiting for Enter. Skips directories
    /// (jumping there has no diff target) and no-ops outside single-file
    /// view to keep multi-file scrolling exactly as before.
    fn follow_file_list_in_single_file_view(&mut self) {
        if !self.is_single_file_view {
            return;
        }
        if let Some(FileTreeItem::File { file_idx, .. }) = self.get_selected_tree_item() {
            self.jump_to_file(file_idx);
        }
    }

    /// Scroll the file-list viewport down by `lines` without moving the
    /// selection unless it would fall off the top of the viewport.
    pub fn file_list_viewport_scroll_down(&mut self, lines: usize) {
        let total = self.build_visible_items().len();
        let viewport = self.file_list_state.viewport_height.max(1);
        let max_offset = total.saturating_sub(viewport);
        let new_offset = (self.file_list_state.list_state.offset() + lines).min(max_offset);
        *self.file_list_state.list_state.offset_mut() = new_offset;
        if self.file_list_state.selected() < new_offset {
            self.file_list_state.select(new_offset);
        }
    }

    /// Scroll the file-list viewport up by `lines` without moving the
    /// selection unless it would fall off the bottom of the viewport.
    pub fn file_list_viewport_scroll_up(&mut self, lines: usize) {
        let viewport = self.file_list_state.viewport_height.max(1);
        let new_offset = self
            .file_list_state
            .list_state
            .offset()
            .saturating_sub(lines);
        *self.file_list_state.list_state.offset_mut() = new_offset;
        let max_visible = (new_offset + viewport).saturating_sub(1);
        if self.file_list_state.selected() > max_visible {
            self.file_list_state.select(max_visible);
        }
    }

    pub fn file_list_idx_at_screen_row(&self, screen_row: u16) -> Option<usize> {
        let inner = self.file_list_inner_area?;
        if screen_row < inner.y || screen_row >= inner.y + inner.height {
            return None;
        }
        let rel = (screen_row - inner.y) as usize;
        let idx = self.file_list_state.list_state.offset() + rel;
        let total = self.build_visible_items().len();
        (idx < total).then_some(idx)
    }

    pub fn toggle_diff_view_mode(&mut self) {
        if self.is_pristine_mode {
            // Side-by-side has nothing to show in pristine mode: there is no
            // diff, so the two panes would render identical content. Keep
            // the view unified and tell the user why the toggle did nothing.
            self.set_message("side-by-side not available in pristine mode");
            return;
        }
        self.diff_view_mode = match self.diff_view_mode {
            DiffViewMode::Unified => DiffViewMode::SideBySide,
            DiffViewMode::SideBySide => DiffViewMode::Unified,
        };
        let mode_name = match self.diff_view_mode {
            DiffViewMode::Unified => "unified",
            DiffViewMode::SideBySide => "side-by-side",
        };
        self.set_message(format!("Diff view mode: {mode_name}"));
        self.rebuild_annotations();
    }

    pub fn toggle_file_list(&mut self) {
        // With the changes window in the tree's place, `<leader>e` brings
        // the tree back rather than hiding the column.
        if self.changes_pane.is_some() {
            self.disable_changes_pane();
            self.show_file_list = true;
            self.set_message("File list: visible \u{00b7} changes window closed");
            return;
        }
        self.show_file_list = !self.show_file_list;
        if !self.show_file_list
            && matches!(
                self.focused_panel,
                FocusedPanel::FileList | FocusedPanel::Comments
            )
        {
            self.focused_panel = FocusedPanel::Diff;
        }
        let status = if self.show_file_list {
            "visible"
        } else {
            "hidden"
        };
        self.set_message(format!("File list: {status}"));
    }

    /// Toggle single-file view. When on, the diff panel renders only the
    /// currently focused file instead of the full continuous-scroll
    /// concatenation. Annotations, navigation, and export work the same
    /// way on the rendered subset.
    pub fn toggle_single_file_view(&mut self) {
        self.is_single_file_view = !self.is_single_file_view;
        self.revealed_reviewed_file = None;
        if !self.is_single_file_view {
            self.revealed_reviewed_hunk = None;
        }
        // `calculate_file_scroll_offset` changes meaning across modes
        // (single-file stops at review-comments header, all-files
        // accumulates), so re-snap the viewport to the current file.
        let start = self.calculate_file_scroll_offset(self.diff_state.current_file_idx);
        self.diff_state.scroll_offset = start;
        self.diff_state.cursor_line = start;
        let status = if self.is_single_file_view {
            "single file"
        } else {
            "all files"
        };
        self.set_message(format!("View: {status}"));
        self.rebuild_annotations();
    }

    pub(in crate::app) fn sort_files_by_directory(&mut self, reset_position: bool) {
        use std::collections::BTreeMap;

        // Every loader passes through here with its new `diff_files`, before
        // anything is laid out: the place to add the lines that comments
        // outside the review's hunks sit on (`code_comments.rs`).
        self.install_comment_context();
        self.file_line_count_cache.clear();

        let current_path = if !reset_position {
            self.current_file_path().cloned()
        } else {
            None
        };

        let mut dir_map: BTreeMap<Vec<String>, Vec<DiffFile>> = BTreeMap::new();
        let mut commit_msg_files: Vec<DiffFile> = Vec::new();

        for file in self.diff_files.drain(..) {
            if file.is_commit_message {
                commit_msg_files.push(file);
                continue;
            }
            // Key on the parent's components, not on the joined parent
            // string. `build_visible_items` emits a directory header only the
            // first time it sees a directory, so every subtree has to come out
            // of here contiguous. A flat string sort breaks that whenever a
            // sibling shares a prefix, because '.' and '-' sort before '/':
            // "ChronoStream.BuildTests" lands between "ChronoStream" and
            // "ChronoStream/Subdir", and the orphaned half then renders
            // indented under the sibling.
            let dir: Vec<String> = file
                .display_path()
                .parent()
                .map(|parent| {
                    parent
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().to_string())
                        .collect()
                })
                .unwrap_or_default();

            dir_map.entry(dir).or_default().push(file);
        }

        self.diff_files.extend(commit_msg_files);
        for (_dir, files) in dir_map {
            self.diff_files.extend(files);
        }

        if let Some(path) = current_path
            && let Some(idx) = self
                .diff_files
                .iter()
                .position(|f| f.display_path() == &path)
        {
            self.jump_to_file(idx);
            return;
        }

        // Start at the overview position (review comments header)
        // so the diff title shows total stats on launch.
        self.diff_state.cursor_line = 0;
        self.diff_state.scroll_offset = 0;
        self.diff_state.current_file_idx = 0;
    }

    pub fn expand_all_dirs(&mut self) {
        use std::path::Path;

        self.expanded_dirs.clear();
        for file in &self.diff_files {
            let path = file.display_path();
            let mut current = path.parent();
            while let Some(parent) = current {
                if parent != Path::new("") {
                    self.expanded_dirs
                        .insert(parent.to_string_lossy().to_string());
                }
                current = parent.parent();
            }
        }
        self.ensure_valid_tree_selection();
    }

    pub fn collapse_all_dirs(&mut self) {
        self.expanded_dirs.clear();
        self.ensure_valid_tree_selection();
    }

    pub fn toggle_directory(&mut self, dir_path: &str) {
        let expanded = self
            .build_visible_items()
            .iter()
            .find_map(|item| match item {
                FileTreeItem::Directory { path, expanded, .. } if path == dir_path => {
                    Some(*expanded)
                }
                _ => None,
            })
            .unwrap_or_else(|| self.expanded_dirs.contains(dir_path));
        if expanded {
            self.expanded_dirs.remove(dir_path);
            if let Some(tree_idx) = self
                .build_visible_items()
                .iter()
                .position(|item| match item {
                    FileTreeItem::Directory { path, .. } => path == dir_path,
                    FileTreeItem::File { .. } => false,
                })
            {
                self.file_list_state.select(tree_idx);
            } else {
                self.ensure_valid_tree_selection();
            }
        } else {
            if self.compact_folders {
                // A compact row can contain closed intermediate directories,
                // notably after collapse-all. Open the whole represented chain.
                for ancestor in std::path::Path::new(dir_path).ancestors() {
                    if !ancestor.as_os_str().is_empty() {
                        self.expanded_dirs
                            .insert(ancestor.to_string_lossy().into_owned());
                    }
                }
            } else {
                self.expanded_dirs.insert(dir_path.to_string());
            }
        }
    }

    fn ensure_valid_tree_selection(&mut self) {
        let row = self
            .tree_row_for_file(self.diff_state.current_file_idx)
            .unwrap_or(0);
        self.file_list_state.select(row);
    }

    /// Put the file-list highlight on diff file `file_idx`: its row, or the
    /// row of the collapsed folder hiding it. Left where it is when the file
    /// is not listed at all. Use this wherever the diff decides which file is
    /// current, so the list never shows a different one.
    pub(in crate::app) fn follow_file_in_tree(&mut self, file_idx: usize) {
        if let Some(row) = self.tree_row_for_file(file_idx) {
            self.file_list_state.select(row);
        }
    }

    /// The file-list row that stands for diff file `file_idx`. See
    /// [`App::tree_row_for_file_in`].
    pub(in crate::app) fn tree_row_for_file(&self, file_idx: usize) -> Option<usize> {
        self.tree_row_for_file_in(&self.build_visible_items(), file_idx)
    }

    /// The row of `items` (from `build_visible_items`) that stands for diff
    /// file `file_idx`: the file's own row, or, while a collapsed folder
    /// hides it, the nearest folder row above it. `None` when neither is
    /// listed, as when a filter hides the file.
    ///
    /// A file's index in `diff_files` is not its row: the list has folder
    /// rows, and it lists a folder's own files before its subfolders.
    pub(crate) fn tree_row_for_file_in(
        &self,
        items: &[FileTreeItem],
        file_idx: usize,
    ) -> Option<usize> {
        if let Some(row) = items.iter().position(
            |item| matches!(item, FileTreeItem::File { file_idx: f, .. } if *f == file_idx),
        ) {
            return Some(row);
        }
        let path = self.diff_files.get(file_idx)?.display_path();
        path.ancestors()
            .skip(1)
            .filter(|dir| !dir.as_os_str().is_empty())
            .find_map(|dir| {
                let dir = dir.to_string_lossy();
                items.iter().position(|item| {
                    matches!(item, FileTreeItem::Directory { path, .. } if path.as_str() == dir.as_ref())
                })
            })
    }

    pub fn build_visible_items(&self) -> Vec<FileTreeItem> {
        use std::path::Path;

        let single_children = if self.compact_folders {
            self.single_child_directories()
        } else {
            HashMap::new()
        };
        let mut items = Vec::new();
        let mut seen_dirs: HashSet<String> = HashSet::new();

        for (file_idx, file) in self.diff_files.iter().enumerate() {
            // Filtered-out files contribute no row and no ancestor
            // directories, so a directory whose children are all hidden
            // disappears with them.
            if !self.file_passes_filter(file) {
                continue;
            }
            let path = file.display_path();

            let mut ancestors: Vec<String> = Vec::new();
            let mut current = path.parent();
            while let Some(parent) = current {
                if parent != Path::new("") {
                    ancestors.push(parent.to_string_lossy().to_string());
                }
                current = parent.parent();
            }
            ancestors.reverse();

            let mut visible = true;
            let mut start = 0;
            let mut depth = 0;
            while start < ancestors.len() && visible {
                let mut end = start;
                while end + 1 < ancestors.len()
                    && single_children
                        .get(&ancestors[end])
                        .and_then(Option::as_ref)
                        == Some(&ancestors[end + 1])
                {
                    end += 1;
                }
                let dir = &ancestors[end];
                let expanded = ancestors[start..=end]
                    .iter()
                    .all(|path| self.expanded_dirs.contains(path));
                if seen_dirs.insert(dir.clone()) {
                    let parent = Path::new(&ancestors[start])
                        .parent()
                        .unwrap_or(Path::new(""));
                    let label = Path::new(dir)
                        .strip_prefix(parent)
                        .unwrap_or(Path::new(dir))
                        .to_string_lossy()
                        .into_owned();
                    items.push(FileTreeItem::Directory {
                        path: dir.clone(),
                        label,
                        depth,
                        expanded,
                    });
                }
                visible = expanded;
                depth += 1;
                start = end + 1;
            }

            if visible {
                items.push(FileTreeItem::File { file_idx, depth });
            }
        }

        items
    }

    /// `Some(child)` identifies a mergeable directory; `None` marks a
    /// branch point or a directory containing a direct file. Expansion state
    /// does not affect chain shape, so collapsed rows keep their full label.
    fn single_child_directories(&self) -> HashMap<String, Option<String>> {
        let mut children: HashMap<String, Option<String>> = HashMap::new();
        for file in self
            .diff_files
            .iter()
            .filter(|file| self.file_passes_filter(file))
        {
            let Some(directory) = file.display_path().parent() else {
                continue;
            };
            children.insert(directory.to_string_lossy().into_owned(), None);
            let mut child = directory;
            while let Some(parent) = child.parent() {
                if parent.as_os_str().is_empty() {
                    break;
                }
                let child_path = child.to_string_lossy().into_owned();
                children
                    .entry(parent.to_string_lossy().into_owned())
                    .and_modify(|existing| {
                        if existing.as_ref() != Some(&child_path) {
                            *existing = None;
                        }
                    })
                    .or_insert(Some(child_path));
                child = parent;
            }
        }
        children
    }

    pub fn get_selected_tree_item(&self) -> Option<FileTreeItem> {
        let visible_items = self.build_visible_items();
        let selected_idx = self.file_list_state.selected();
        visible_items.get(selected_idx).cloned()
    }
}
