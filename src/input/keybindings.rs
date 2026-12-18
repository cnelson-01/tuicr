use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::InputMode;

/// Keys of the code view (`<leader>v`) that no other mode has an action
/// for. What each one does depends on the pane that has the keys; see
/// `handler::handle_code_view_action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeKey {
    /// `q`: back to the review, where it was left.
    Close,
    /// `h` / `l`: pan the editor; close and open folders in the tree.
    Left,
    Right,
    /// `Space`: open the tree or history row; a page down in the editor.
    Activate,
    /// `a`: the blame gutter on or off.
    ToggleBlame,
    /// `p`: the file before the commit that last changed the line.
    BeforeChange,
    /// `o`: load the line's (or the history row's) commit as the review.
    OpenCommit,
    /// `w`: back to the review's own revision of the file.
    ShowBase,
    /// `y`: copy the commit's id.
    CopyCommit,
    /// `H`: the file-history panel.
    History,
    /// `f`: the go-to-file filter.
    GoToFile,
    /// `Ctrl-o` / `Ctrl-i`: back and forward through the jump list.
    Back,
    Forward,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    // Navigation
    CursorDown(usize),
    CursorUp(usize),
    HalfPageDown,
    HalfPageUp,
    PageDown,
    PageUp,
    GoToTop,
    GoToBottom,
    Digit(u8),
    NextFile,
    PrevFile,
    NextHunk,
    PrevHunk,
    /// Next / previous run of added or deleted lines (`n` / `N` in the diff;
    /// they step search matches instead while a search is highlighted).
    NextChange,
    PrevChange,
    NextComment,
    PrevComment,
    PendingZCommand,
    PendingShiftZCommand,
    PendingLeaderCommand,
    ScrollLeft(usize),
    ScrollRight(usize),
    ScrollViewDown(usize),
    ScrollViewUp(usize),
    MouseScrollUp(usize),
    MouseScrollDown(usize),

    // Panel focus
    ToggleFocus,
    ToggleFocusReverse,
    /// `*` in the find results: the word at the hit, or under the
    /// preview's cursor, found everywhere.
    FindWord,
    /// `Ctrl-o` in the find results: the search before this one.
    FindBack,
    SelectFile,

    // Review actions
    ToggleReviewed,
    ToggleHunkReviewed,
    AddLineComment,
    AddFileComment,
    EditComment,
    /// Edit the comment at cursor with the text cursor at end (vim `A`).
    EditCommentAtEnd,
    PendingDCommand,
    EditFile,
    SearchNext,
    SearchPrev,
    ClearSearchHighlight,

    // Visual selection mode
    EnterVisualMode,
    AddRangeComment,
    AddRangeSuggestion,

    // Session
    Quit,
    /// Transitional hint for the removed `q`-quits binding: shows a message
    /// pointing at `:q` instead of quitting. Drop this a few releases after
    /// the `q` removal has had time to land.
    QuitHint,
    ExportToClipboard,
    /// Copy just the comment under the cursor (`Y`), not the whole review.
    CopyCommentAtCursor,

    // Mode changes
    EnterCommandMode,
    EnterSearchMode,
    /// Open the command line pre-filled with `find ` (`f`, `<leader>F`).
    FindInFiles,
    ExitMode,
    ToggleHelp,

    // Screen
    /// Clear the terminal and repaint every cell on the next frame (`Ctrl-l`).
    Redraw,

    // Text input
    InsertChar(char),
    /// Bracketed-paste payload from the terminal. Carries the full pasted
    /// string so multi-line / shifted input doesn't get re-interpreted as
    /// keystrokes (Enter submitting, ':' opening command mode, etc.).
    Paste(String),
    DeleteChar,
    DeleteWord,
    ClearLine,
    SubmitInput,
    CompleteCommand,
    CompleteCommandReverse,
    TextCursorLeft,
    TextCursorRight,
    TextCursorUp,
    TextCursorDown,
    TextCursorLineStart,
    TextCursorLineEnd,
    TextCursorWordLeft,
    TextCursorWordRight,

    // Comment type
    CycleCommentType,
    CycleCommentTypeReverse,

    // Confirm dialog
    ConfirmYes,
    ConfirmNo,
    /// Any other key on a prompt: one of the answers of a choice prompt.
    ConfirmKey(char),

    // Commit selection
    CommitSelectUp,
    CommitSelectDown,
    ToggleCommitSelect,
    ConfirmCommitSelect,
    /// Cycle inline commit selector to next individual commit (`)`)
    CycleCommitNext,
    /// Cycle inline commit selector to previous individual commit (`(`)
    CycleCommitPrev,

    // Review target selector
    /// Switch to the next selector tab (Tab key).
    TargetSelectorTabNext,
    /// Switch to the previous selector tab (Shift-Tab).
    TargetSelectorTabPrev,
    /// Begin editing the local filter inside the PR tab (`/`).
    BeginTargetFilter,
    /// Toggle PR tab between all open PRs and PRs awaiting your review (`r`).
    TogglePrReviewRequestedFilter,
    /// Sessions tab: show or hide sessions holding no review progress.
    SessionsTabToggleShowEmpty,
    /// Sessions tab: delete the session under the cursor, after a confirm.
    SessionsTabDelete,

    // Submit resolver
    /// Move resolver cursor down (`j` / Down).
    SubmitResolverDown,
    /// Move resolver cursor up (`k` / Up).
    SubmitResolverUp,
    /// Toggle the action for the row under the resolver cursor (Enter).
    SubmitResolverToggle,
    /// Advance from resolver to final confirmation (`s`).
    SubmitResolverAdvance,
    /// Reload the PR in submit confirm (`r`, only when stale-head warning is
    /// active). Currently triggers the same path as `:e`.
    SubmitReloadPr,

    // Submit action picker (bare `:submit`)
    /// Move action-picker cursor down (`j` / Down).
    SubmitPickerDown,
    /// Move action-picker cursor up (`k` / Up).
    SubmitPickerUp,
    /// Confirm the picker selection (Enter).
    SubmitPickerConfirm,

    ToggleExpand,
    ExpandAll,
    CollapseAll,
    SelectFileFull,

    // File tree filters (only produced while the file tree is focused, see
    // `map_file_tree_mode`)
    /// `i` — open the include-regex prompt.
    FileTreeFilterInclude,
    /// `e` — open the exclude-regex prompt.
    FileTreeFilterExclude,
    /// `I` — drop the include filter.
    FileTreeClearInclude,
    /// `E` — drop the exclude filter.
    FileTreeClearExclude,
    /// `/` — open the file-tree search prompt.
    FileTreeSearch,

    // Merge conflict view
    /// Accept the "ours" side of the focused conflict (`o`).
    MergeTakeOurs,
    /// Accept the "theirs" side of the focused conflict (`t`).
    MergeTakeTheirs,
    /// Keep both sides, ours first (`b`).
    MergeTakeBoth,
    /// Reset the focused conflict to unresolved (`u`).
    MergeUnresolve,
    /// Jump to the next conflict in the file (`n` / `]`).
    MergeNextConflict,
    /// Jump to the previous conflict in the file (`N` / `[`).
    MergePrevConflict,
    /// Switch to the next conflicted file (`}` / Tab).
    MergeNextFile,
    /// Switch to the previous conflicted file (`{` / Shift-Tab).
    MergePrevFile,
    /// Write the current file's resolutions; stages when fully resolved (`w`).
    MergeSaveFile,
    /// Write current picks and open the file in `$EDITOR` (`e`).
    MergeEditFile,

    // Commit selector history operations
    /// Cherry-pick the selected commits onto the current branch (`p`).
    SelectorCherryPick,
    /// Rebase the current branch onto the cursor commit (`b`).
    SelectorRebase,
    /// Squash the selected commits into one (`s`).
    SelectorSquash,
    /// Check out the cursor row's branch, or the commit detached (`c`).
    SelectorCheckout,
    /// Prompt for a new branch name starting at the cursor commit (`n`).
    SelectorNewBranch,
    /// Abort the in-progress merge / cherry-pick / rebase / revert (`a`).
    AbortOperation,
    /// Open the branch picker (`B` in a selector, `<leader>b`, `:branches`).
    OpenBranchPicker,
    /// Revert the cursor commit with a new commit (`v`).
    SelectorRevert,
    /// Reword the cursor commit in the composer (`R`).
    SelectorReword,
    /// Drop the cursor commit after confirmation (`D`).
    SelectorDrop,
    /// Squash the cursor commit into its parent (`f`).
    SelectorFixup,
    /// Prompt `:reset <mode>` targeting the cursor commit (`x`).
    SelectorReset,
    /// Prompt `:tag <name>` at the cursor commit (`t`): a lightweight tag.
    SelectorTag,
    /// Prompt `:tag -a <name>` at the cursor commit (`T`): an annotated
    /// tag, whose message the composer then asks for.
    SelectorTagAnnotated,
    /// Copy the cursor commit's full hash (`y`).
    SelectorCopyHash,
    /// Fetch every remote and refresh the log (`F`).
    SelectorFetch,
    /// Pick a branch and show only it in the log (`S`).
    SelectorShowBranch,
    /// Interactive rebase from the cursor commit (`i`).
    SelectorInteractiveRebase,

    // Local changes (working-tree reviews)
    /// Stage the focused file (`s`).
    StageFile,
    /// Unstage the focused file (`u`).
    UnstageFile,
    /// Stage the hunk under the cursor (`S`).
    StageHunk,
    /// Unstage the hunk under the cursor (`U`, staged view).
    UnstageHunk,
    /// Discard the hunk under the cursor after confirmation (`X`).
    DiscardHunk,

    // Changes window
    /// Space: stage an unstaged entry, unstage a staged one; fold a heading.
    ChangesToggleStage,
    /// Stage everything in the cursor's worktree (`a`).
    ChangesStageAll,
    /// Unstage everything in the cursor's worktree (`A`).
    ChangesUnstageAll,
    /// Discard the entry under the cursor after confirmation (`X`).
    ChangesDiscard,
    /// Commit the cursor's worktree through the message composer (`c`).
    ChangesCommit,
    /// Amend the cursor's worktree's HEAD (`C`).
    ChangesAmend,
    /// Re-read the status (`r`).
    ChangesRefresh,
    /// Fold the heading / submodule under the cursor, or jump to it (`h`).
    ChangesCollapse,
    /// Unfold the heading / submodule under the cursor (`l`).
    ChangesExpand,

    // Stash picker
    StashPickerDown,
    StashPickerUp,
    /// Pop the highlighted stash (Enter).
    StashPickerPop,
    /// Apply the highlighted stash, keeping it (`a`).
    StashPickerApply,
    /// Drop the highlighted stash after confirmation (`d`).
    StashPickerDrop,
    /// Show the highlighted stash's diff as the review (`v`).
    StashPickerView,

    // Branch picker
    BranchPickerDown,
    BranchPickerUp,
    /// Check out the highlighted branch (Enter).
    BranchPickerConfirm,
    /// Check out, stashing what is in the way without asking (Ctrl-s).
    BranchPickerConfirmSmart,
    /// Pick / unpick the highlighted branch for a compare or log (Tab).
    BranchPickerPick,
    /// Compare the picked pair, or the current branch with the pick (Ctrl-d).
    BranchPickerCompare,
    /// Show the picked branches in the log pane (Ctrl-o; Ctrl-l is the
    /// global redraw).
    BranchPickerLog,
    /// Fetch all remotes and refresh the picker (Ctrl-f).
    BranchPickerFetch,
    /// Delete the highlighted branch, asking when unmerged (Ctrl-x).
    BranchPickerDelete,
    /// Rename the highlighted branch via a pre-filled `:branch -m` (Ctrl-r).
    BranchPickerRename,
    /// Merge the highlighted branch into the current one (Ctrl-g).
    BranchPickerMerge,
    /// Rebase the current branch onto the highlighted one (Ctrl-b).
    BranchPickerRebase,
    /// Make the current branch track the highlighted remote branch (Ctrl-t).
    BranchPickerTrack,

    // Repo switcher
    RepoPickerDown,
    RepoPickerUp,
    /// Switch to the highlighted repository (Enter).
    RepoPickerConfirm,
    /// Take the highlighted repository off the list (Ctrl-x).
    RepoPickerRemove,
    /// Fetch every recent repository in the background (Ctrl-f).
    RepoPickerFetchAll,

    /// Open the command palette (`Ctrl-p`).
    OpenPalette,

    /// `/` inside the theme picker — open its filter prompt.
    ThemePickerFilter,

    /// A key only the code view has.
    CodeView(CodeKey),

    // No-op
    None,
}

/// Keys that mean the same thing in every input mode.
///
/// `main.rs` checks this before any per-mode map, so a binding here also
/// works while typing a comment, a `:` command, a search, or a filter, and in
/// the vim comment editor. Anything else maps to `Action::None`.
pub fn map_global_key(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        // Like vim and less. Raw 0x0C reaches crossterm as Char('l') + CONTROL.
        (KeyCode::Char('l'), KeyModifiers::CONTROL) => Action::Redraw,
        _ => Action::None,
    }
}

pub fn map_key_to_action(key: KeyEvent, mode: InputMode, leader_key: char) -> Action {
    map_key_to_action_with_q_quits(key, mode, leader_key, false)
}

pub fn map_key_to_action_with_q_quits(
    key: KeyEvent,
    mode: InputMode,
    leader_key: char,
    q_quits: bool,
) -> Action {
    match mode {
        InputMode::Normal => map_normal_mode_with_q_quits(key, leader_key, q_quits),
        InputMode::Command => map_command_mode(key),
        InputMode::Search => map_search_mode(key),
        InputMode::Comment => map_comment_mode(key),
        InputMode::Help => map_help_mode(key),
        InputMode::MessageDetails => match map_help_mode(key) {
            Action::EnterSearchMode | Action::SearchNext | Action::SearchPrev => Action::None,
            action => action,
        },
        InputMode::Summary => map_summary_mode(key),
        InputMode::Confirm => map_confirm_mode(key),
        InputMode::CommitSelect => map_commit_select_mode_with_q_quits(key, leader_key, q_quits),
        InputMode::VisualSelect => map_visual_mode_with_q_quits(key, q_quits),
        InputMode::MergeConflict => map_merge_conflict_mode(key),
        InputMode::SubmitResolver => map_submit_resolver_mode(key),
        InputMode::SubmitConfirm => map_submit_confirm_mode(key),
        InputMode::SubmitActionPicker => map_submit_action_picker_mode_with_q_quits(key, q_quits),
        InputMode::BranchPicker => map_branch_picker_mode(key),
        InputMode::RepoPicker => map_repo_picker_mode(key),
        InputMode::StashPicker => map_stash_picker_mode(key),
        InputMode::FindResults => map_find_results_mode(key, leader_key),
        InputMode::Palette => map_palette_mode(key),
        InputMode::Console => map_console_mode(key),
        InputMode::RebaseEditor => map_rebase_editor_mode(key),
        InputMode::ThemePicker => map_theme_picker_mode(key),
        // The editor pane takes its keys raw, before any map is consulted.
        InputMode::Editor => Action::None,
        InputMode::CodeView => map_code_view_mode(key, leader_key),
    }
}

#[cfg(test)]
fn map_normal_mode(key: KeyEvent, leader_key: char) -> Action {
    map_normal_mode_with_q_quits(key, leader_key, false)
}

fn q_action(q_quits: bool) -> Action {
    if q_quits {
        Action::Quit
    } else {
        Action::QuitHint
    }
}

/// Whether `key` is the leader. Shift is allowed: under the kitty keyboard
/// protocol a key typed with Shift (`;` on many non-US layouts) arrives
/// with the modifier attached, and the character already says which key it
/// was. Without this the leader is dropped and the key after it runs on
/// its own (`;v` turned into `v`, visual selection).
pub fn is_leader_key(key: KeyEvent, leader_key: char) -> bool {
    key.code == KeyCode::Char(leader_key)
        && (key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT)
}

fn map_normal_mode_with_q_quits(key: KeyEvent, leader_key: char, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        _ if is_leader_key(key, leader_key) => Action::PendingLeaderCommand,

        // Cursor movement (vim-like: cursor moves, scroll follows when needed)
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('e'), KeyModifiers::CONTROL) => Action::ScrollViewDown(1),
        (KeyCode::Char('y'), KeyModifiers::CONTROL) => Action::ScrollViewUp(1),
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::PageUp,
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => Action::OpenPalette,
        (KeyCode::PageDown, KeyModifiers::NONE) => Action::PageDown,
        (KeyCode::PageUp, KeyModifiers::NONE) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        (KeyCode::Char('z'), KeyModifiers::NONE) => Action::PendingZCommand,
        (KeyCode::Char('Z'), _) => Action::PendingShiftZCommand,

        // File navigation (use _ for modifiers since shift is implicit in the character)
        (KeyCode::Char('}'), _) => Action::NextFile,
        (KeyCode::Char('{'), _) => Action::PrevFile,
        (KeyCode::Char(']'), _) => Action::NextHunk,
        (KeyCode::Char('['), _) => Action::PrevHunk,
        (KeyCode::Char('m'), KeyModifiers::NONE) => Action::NextComment,
        (KeyCode::Char('M'), _) => Action::PrevComment,
        (KeyCode::Char(')'), _) => Action::CycleCommitNext,
        (KeyCode::Char('('), _) => Action::CycleCommitPrev,

        // Panel focus
        (KeyCode::Tab, KeyModifiers::NONE) => Action::ToggleFocus,
        (KeyCode::BackTab, _) => Action::ToggleFocusReverse,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SelectFile,
        (KeyCode::Enter, KeyModifiers::SHIFT) => Action::SelectFileFull,

        // Horizontal scrolling
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE) => Action::ScrollLeft(4),
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE) => Action::ScrollRight(4),

        // Review actions
        (KeyCode::Char('r'), KeyModifiers::NONE) => Action::ToggleReviewed,
        (KeyCode::Char('R'), _) => Action::ToggleHunkReviewed,
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::AddLineComment,
        (KeyCode::Char('C'), _) => Action::AddFileComment,
        (KeyCode::Char('i'), KeyModifiers::NONE) => Action::EditComment,
        (KeyCode::Char('A'), _) => Action::EditCommentAtEnd,
        (KeyCode::Char('d'), KeyModifiers::NONE) => Action::PendingDCommand,
        // Plain or shifted only: `Ctrl-v` / `Ctrl-Shift-v` is a paste
        // reflex, and starting a selection on it moves the cursor around.
        (KeyCode::Char('v') | KeyCode::Char('V'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            Action::EnterVisualMode
        }
        (KeyCode::Char('y'), KeyModifiers::NONE) => Action::ExportToClipboard,

        // Local changes (working-tree reviews)
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::StageFile,
        (KeyCode::Char('u'), KeyModifiers::NONE) => Action::UnstageFile,
        (KeyCode::Char('S'), _) => Action::StageHunk,
        (KeyCode::Char('U'), _) => Action::UnstageHunk,
        (KeyCode::Char('X'), _) => Action::DiscardHunk,
        (KeyCode::Char('Y'), _) => Action::CopyCommentAtCursor,
        (KeyCode::Char('e'), KeyModifiers::NONE) => Action::EditFile,
        (KeyCode::Char('n'), KeyModifiers::NONE) => Action::NextChange,
        (KeyCode::Char('N'), _) => Action::PrevChange,

        // Mode changes (use _ for shifted characters like : and ?)
        (KeyCode::Char(':'), _) => Action::EnterCommandMode,
        (KeyCode::Char('/'), _) => Action::EnterSearchMode,
        (KeyCode::Char('f'), KeyModifiers::NONE) => Action::FindInFiles,
        (KeyCode::Char('?'), _) => Action::ToggleHelp,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ClearSearchHighlight,

        // Transitional hint: q used to quit; now it just points at :q.
        (KeyCode::Char('q'), KeyModifiers::NONE) => q_action(q_quits),

        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::ToggleExpand,
        (KeyCode::Char('o'), KeyModifiers::NONE) => Action::ExpandAll,
        (KeyCode::Char('O'), _) => Action::CollapseAll,

        (KeyCode::Char(c @ '0'..='9'), KeyModifiers::NONE) => Action::Digit(c as u8 - b'0'),

        _ => Action::None,
    }
}

/// True when a `KeyCode::Char` event carries the modifier pair Windows uses to
/// report AltGr.
///
/// The Windows console sets `RIGHT_ALT_PRESSED` together with
/// `LEFT_CTRL_PRESSED` while AltGr is held, so crossterm reports
/// `CONTROL | ALT` and hands back the already-composed character. On German,
/// Nordic, Polish and Portuguese layouts AltGr is the only way to reach `@`,
/// `\`, `|`, `[`, `]`, `{`, `}`, `~` and several accented letters, which the
/// `:` command line, the `/` searches and the `i`/`e` regex filters all need.
/// Every Ctrl-only chord is matched ahead of this, so `Ctrl-w` and `Ctrl-u`
/// keep their meaning.
fn is_altgr_text(modifiers: KeyModifiers) -> bool {
    modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn map_command_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Tab, KeyModifiers::NONE) => Action::CompleteCommand,
        (KeyCode::BackTab, _) => Action::CompleteCommandReverse,
        (KeyCode::Down, _) | (KeyCode::Char('n'), KeyModifiers::CONTROL) => Action::CompleteCommand,
        (KeyCode::Up, _) | (KeyCode::Char('p'), KeyModifiers::CONTROL) => {
            Action::CompleteCommandReverse
        }
        (KeyCode::Backspace, mods) if mods.contains(KeyModifiers::ALT) => Action::DeleteWord,
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => Action::DeleteWord,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

fn map_search_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Backspace, mods) if mods.contains(KeyModifiers::ALT) => Action::DeleteWord,
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => Action::DeleteWord,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

fn map_comment_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        // Cancel: Esc, Ctrl+C
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => Action::ExitMode,
        // Submit: Enter without shift (Ctrl+Enter and Ctrl+S also work)
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Enter, KeyModifiers::CONTROL) => Action::SubmitInput,
        (KeyCode::Char('s'), KeyModifiers::CONTROL) => Action::SubmitInput,
        // Newline insertion: multiple aliases to survive different terminal/tmux environments.
        // - Shift+Enter: works when Kitty keyboard protocol is active (modern terminals)
        // - Alt+Enter:   works in tmux even with vim-tmux-navigator (ESC CR, not intercepted)
        // - Ctrl+J:      works in terminals without tmux (0x0A → Char('j')+CONTROL)
        // - Ctrl+K:      works without vim-tmux-navigator, intercepted when navigator is active
        // vim-tmux-navigator binds C-j (down) and C-k (up), so Alt-Enter is the reliable tmux key.
        (KeyCode::Enter, mods) if mods.contains(KeyModifiers::SHIFT) => Action::InsertChar('\n'),
        (KeyCode::Enter, mods) if mods.contains(KeyModifiers::ALT) => Action::InsertChar('\n'),
        (KeyCode::Char('j'), KeyModifiers::CONTROL) => Action::InsertChar('\n'),
        (KeyCode::Char('k'), KeyModifiers::CONTROL) => Action::InsertChar('\n'),
        // Comment type: Tab to cycle (match any modifier so terminals that
        // report Tab with unexpected flags still work; Shift+Tab comes in as
        // BackTab via the second arm).
        // Also match Char('\t'): some terminal multiplexers (e.g. tmux without
        // extended-keys) send Tab as the raw byte 0x09 which crossterm maps to
        // Char('\t') instead of KeyCode::Tab.
        (KeyCode::Tab, _) | (KeyCode::Char('\t'), _) => Action::CycleCommentType,
        (KeyCode::BackTab, _) => Action::CycleCommentTypeReverse,
        // Cursor movement
        (KeyCode::Char('a'), KeyModifiers::CONTROL) => Action::TextCursorLineStart,
        (KeyCode::Char('e'), KeyModifiers::CONTROL) => Action::TextCursorLineEnd,
        (KeyCode::Left, mods)
            if mods.contains(KeyModifiers::ALT) || mods.contains(KeyModifiers::CONTROL) =>
        {
            Action::TextCursorWordLeft
        }
        (KeyCode::Right, mods)
            if mods.contains(KeyModifiers::ALT) || mods.contains(KeyModifiers::CONTROL) =>
        {
            Action::TextCursorWordRight
        }
        (KeyCode::Home, _) => Action::TextCursorLineStart,
        (KeyCode::End, _) => Action::TextCursorLineEnd,
        (KeyCode::Left, mods)
            if mods.contains(KeyModifiers::SUPER) || mods.contains(KeyModifiers::META) =>
        {
            Action::TextCursorLineStart
        }
        (KeyCode::Right, mods)
            if mods.contains(KeyModifiers::SUPER) || mods.contains(KeyModifiers::META) =>
        {
            Action::TextCursorLineEnd
        }
        (KeyCode::Up, KeyModifiers::NONE) => Action::TextCursorUp,
        (KeyCode::Down, KeyModifiers::NONE) => Action::TextCursorDown,
        (KeyCode::Left, KeyModifiers::NONE) => Action::TextCursorLeft,
        (KeyCode::Right, KeyModifiers::NONE) => Action::TextCursorRight,
        // Editing
        (KeyCode::Backspace, mods)
            if mods.contains(KeyModifiers::ALT)
                || mods.contains(KeyModifiers::SUPER)
                || mods.contains(KeyModifiers::META) =>
        {
            Action::DeleteWord
        }
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => Action::DeleteWord,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char('b'), KeyModifiers::ALT) => Action::TextCursorWordLeft,
        (KeyCode::Char('f'), KeyModifiers::ALT) => Action::TextCursorWordRight,
        (KeyCode::Char(c), _) => Action::InsertChar(c),
        _ => Action::None,
    }
}

fn map_help_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        // Close help
        (KeyCode::Esc, KeyModifiers::NONE)
        | (KeyCode::Char('q'), KeyModifiers::NONE)
        | (KeyCode::Char('?'), _) => Action::ToggleHelp,
        // Scroll navigation
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE) => Action::ScrollLeft(4),
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE) => Action::ScrollRight(4),
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::PageUp,
        (KeyCode::PageDown, KeyModifiers::NONE) => Action::PageDown,
        (KeyCode::PageUp, KeyModifiers::NONE) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        (KeyCode::Char('/'), _) => Action::EnterSearchMode,
        (KeyCode::Char('n'), KeyModifiers::NONE) => Action::SearchNext,
        (KeyCode::Char('N'), _) => Action::SearchPrev,
        _ => Action::None,
    }
}

fn map_summary_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            Action::ExitMode
        }
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Char('d'), KeyModifiers::NONE) => Action::PendingDCommand,
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::PageUp,
        (KeyCode::PageDown, KeyModifiers::NONE) => Action::PageDown,
        (KeyCode::PageUp, KeyModifiers::NONE) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        _ => Action::None,
    }
}

fn map_confirm_mode(key: KeyEvent) -> Action {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Action::ConfirmYes,
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::ConfirmNo,
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => Action::ConfirmKey(c),
        _ => Action::None,
    }
}

fn map_submit_resolver_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::SubmitResolverDown,
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::SubmitResolverUp,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitResolverToggle,
        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::SubmitResolverToggle,
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::SubmitResolverAdvance,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        _ => Action::None,
    }
}

fn map_submit_confirm_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter, _) => Action::ConfirmYes,
        (KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc, _) => Action::ConfirmNo,
        (KeyCode::Char('r') | KeyCode::Char('R'), _) => Action::SubmitReloadPr,
        _ => Action::None,
    }
}

/// Find-in-files results: `j` / `k` move, Enter opens (diff or editor),
/// `e` forces the editor, `/` starts a new search.
fn map_find_results_mode(key: KeyEvent, leader_key: char) -> Action {
    match (key.code, key.modifiers) {
        // `<leader>F` starts a new search, `<leader>m` / `M` step.
        _ if is_leader_key(key, leader_key) => Action::PendingLeaderCommand,
        (KeyCode::Esc, KeyModifiers::NONE) | (KeyCode::Char('q'), KeyModifiers::NONE) => {
            Action::ExitMode
        }
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Char('e'), KeyModifiers::NONE) => Action::EditFile,
        (KeyCode::Char('/'), _) => Action::BeginTargetFilter,
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::PageUp,
        (KeyCode::PageDown, KeyModifiers::NONE) => Action::PageDown,
        (KeyCode::PageUp, KeyModifiers::NONE) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        (KeyCode::Char(':'), _) => Action::EnterCommandMode,
        // The preview beside the list: Tab / l go in, h / Tab come out;
        // inside, h / l and b / w move by word.
        (KeyCode::Tab, KeyModifiers::NONE) => Action::ToggleFocus,
        (KeyCode::BackTab, _) => Action::ToggleFocusReverse,
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE)
        | (KeyCode::Char('w'), KeyModifiers::NONE) => Action::ScrollRight(1),
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE)
        | (KeyCode::Char('b'), KeyModifiers::NONE) => Action::ScrollLeft(1),
        (KeyCode::Char('*'), _) => Action::FindWord,
        (KeyCode::Char('o'), KeyModifiers::CONTROL) => Action::FindBack,
        _ => Action::None,
    }
}

/// Command palette: typing filters, arrows / Ctrl-n / Ctrl-p (and Ctrl-j /
/// Ctrl-k) move, Enter runs, Esc closes.
fn map_palette_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Down, _) => Action::CursorDown(1),
        (KeyCode::Up, _) => Action::CursorUp(1),
        (KeyCode::Char('n' | 'j'), KeyModifiers::CONTROL) => Action::CursorDown(1),
        (KeyCode::Char('p' | 'k'), KeyModifiers::CONTROL) => Action::CursorUp(1),
        (KeyCode::PageDown, _) => Action::PageDown,
        (KeyCode::PageUp, _) => Action::PageUp,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Enter, _) => Action::SubmitInput,
        (KeyCode::Esc, _) => Action::ExitMode,
        (KeyCode::Backspace, _) => Action::DeleteChar,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

/// Rebase editor: printable keys arrive as `InsertChar` so the handler can
/// treat them as commands (`p`, `r`, `J`, ...) or as text while a reword
/// subject is being typed.
fn map_rebase_editor_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Down, KeyModifiers::ALT) => Action::InsertChar('J'),
        (KeyCode::Up, KeyModifiers::ALT) => Action::InsertChar('K'),
        (KeyCode::Enter, _) => Action::SubmitInput,
        (KeyCode::Esc, _) => Action::ExitMode,
        (KeyCode::Backspace, _) => Action::DeleteChar,
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        _ => Action::None,
    }
}

/// Git console: `j` / `k` scroll, `m` toggles reads, `c` clears.
fn map_console_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('d'), KeyModifiers::CONTROL) | (KeyCode::PageDown, _) => Action::PageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) | (KeyCode::PageUp, _) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        (KeyCode::Char('m'), KeyModifiers::NONE) => Action::ToggleExpand,
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::ClearLine,
        (KeyCode::Esc | KeyCode::Char('q'), KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char(':'), _) => Action::EnterCommandMode,
        _ => Action::None,
    }
}

/// Stash picker: `j` / `k` move, Enter pops, `a` applies, `d` drops.
fn map_stash_picker_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::StashPickerDown,
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::StashPickerUp,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::StashPickerPop,
        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::StashPickerApply,
        (KeyCode::Char('v'), KeyModifiers::NONE) => Action::StashPickerView,
        (KeyCode::Char('d'), KeyModifiers::NONE) => Action::StashPickerDrop,
        (KeyCode::Esc | KeyCode::Char('q'), KeyModifiers::NONE) => Action::ExitMode,
        _ => Action::None,
    }
}

/// Branch picker: printable keys filter, arrows (or Ctrl-n / Ctrl-p) move,
/// Enter checks out, Ctrl-s does so without asking about changes in the way.
fn map_branch_picker_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Down, _) => Action::BranchPickerDown,
        (KeyCode::Up, _) => Action::BranchPickerUp,
        (KeyCode::Char('n'), KeyModifiers::CONTROL) => Action::BranchPickerDown,
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => Action::BranchPickerUp,
        (KeyCode::Char('s'), KeyModifiers::CONTROL) => Action::BranchPickerConfirmSmart,
        (KeyCode::Tab, _) => Action::BranchPickerPick,
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::BranchPickerCompare,
        (KeyCode::Char('o'), KeyModifiers::CONTROL) => Action::BranchPickerLog,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::BranchPickerFetch,
        (KeyCode::Char('x'), KeyModifiers::CONTROL) => Action::BranchPickerDelete,
        (KeyCode::Char('r'), KeyModifiers::CONTROL) => Action::BranchPickerRename,
        (KeyCode::Char('g'), KeyModifiers::CONTROL) => Action::BranchPickerMerge,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::BranchPickerRebase,
        (KeyCode::Char('t'), KeyModifiers::CONTROL) => Action::BranchPickerTrack,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Enter, _) => Action::BranchPickerConfirm,
        (KeyCode::Esc, _) => Action::ExitMode,
        (KeyCode::Backspace, _) => Action::DeleteChar,
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

/// Repo switcher: printable keys filter, arrows (or Ctrl-n / Ctrl-p) move,
/// Enter switches, Ctrl-x takes the repository off the list, Ctrl-f fetches
/// every repository on it.
fn map_repo_picker_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Down, _) => Action::RepoPickerDown,
        (KeyCode::Up, _) => Action::RepoPickerUp,
        (KeyCode::Char('n'), KeyModifiers::CONTROL) => Action::RepoPickerDown,
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => Action::RepoPickerUp,
        (KeyCode::PageDown, _) => Action::PageDown,
        (KeyCode::PageUp, _) => Action::PageUp,
        (KeyCode::Char('x'), KeyModifiers::CONTROL) => Action::RepoPickerRemove,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::RepoPickerFetchAll,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Enter, _) => Action::RepoPickerConfirm,
        (KeyCode::Esc, _) => Action::ExitMode,
        (KeyCode::Backspace, _) => Action::DeleteChar,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

#[cfg(test)]
fn map_submit_action_picker_mode(key: KeyEvent) -> Action {
    map_submit_action_picker_mode_with_q_quits(key, false)
}

fn map_submit_action_picker_mode_with_q_quits(key: KeyEvent, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::SubmitPickerDown,
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::SubmitPickerUp,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitPickerConfirm,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('q'), KeyModifiers::NONE) => q_action(q_quits),
        _ => Action::None,
    }
}

#[cfg(test)]
fn map_commit_select_mode(key: KeyEvent) -> Action {
    map_commit_select_mode_with_q_quits(key, crate::config::DEFAULT_LEADER_KEY, false)
}

fn map_commit_select_mode_with_q_quits(key: KeyEvent, leader_key: char, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CommitSelectDown,
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CommitSelectUp,
        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::ToggleCommitSelect,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::ConfirmCommitSelect,
        (KeyCode::Char('p'), KeyModifiers::NONE) => Action::SelectorCherryPick,
        (KeyCode::Char('b'), KeyModifiers::NONE) => Action::SelectorRebase,
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::SelectorSquash,
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::SelectorCheckout,
        (KeyCode::Char('n'), KeyModifiers::NONE) => Action::SelectorNewBranch,
        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::AbortOperation,
        (KeyCode::Char('B'), _) => Action::OpenBranchPicker,
        (KeyCode::Char('v'), KeyModifiers::NONE) => Action::SelectorRevert,
        (KeyCode::Char('R'), _) => Action::SelectorReword,
        (KeyCode::Char('D'), _) => Action::SelectorDrop,
        (KeyCode::Char('f'), KeyModifiers::NONE) => Action::SelectorFixup,
        (KeyCode::Char('x'), KeyModifiers::NONE) => Action::SelectorReset,
        (KeyCode::Char('t'), KeyModifiers::NONE) => Action::SelectorTag,
        (KeyCode::Char('T'), _) => Action::SelectorTagAnnotated,
        (KeyCode::Char('y'), KeyModifiers::NONE) => Action::SelectorCopyHash,
        (KeyCode::Char('F'), _) => Action::SelectorFetch,
        (KeyCode::Char('S'), _) => Action::SelectorShowBranch,
        (KeyCode::Char('i'), KeyModifiers::NONE) => Action::SelectorInteractiveRebase,
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => Action::OpenPalette,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('q'), KeyModifiers::NONE) => q_action(q_quits),
        (KeyCode::Char(':'), _) => Action::EnterCommandMode,
        (KeyCode::Tab, KeyModifiers::NONE) => Action::TargetSelectorTabNext,
        (KeyCode::BackTab, _) => Action::TargetSelectorTabPrev,
        (KeyCode::Char('/'), _) => Action::BeginTargetFilter,
        (KeyCode::Char('r'), KeyModifiers::NONE) => Action::TogglePrReviewRequestedFilter,
        // Sessions-tab only (`dd` deletes the saved review); the other tabs
        // ignore it in their dispatch. That tab reads `a` (abort above) as
        // "show empty reviews".
        (KeyCode::Char('d'), KeyModifiers::NONE) => Action::PendingDCommand,
        // The leader works here for the pickers that open over the selector
        // (`main.rs` decides which second keys act). Last, so a leader that
        // is also one of the selector's own keys (Space) keeps that meaning.
        _ if is_leader_key(key, leader_key) => Action::PendingLeaderCommand,
        _ => Action::None,
    }
}

/// Key map while the persistent log pane holds focus in `InputMode::Normal`.
///
/// The pane claims the selector keys (Space, Enter, `p` / `b` / `s`);
/// everything else falls through to `map_normal_mode` so `j` / `k`, paging,
/// `:` commands, `?`, and `y` keep their meanings.
pub fn map_log_pane_mode(key: KeyEvent, leader_key: char, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::ToggleCommitSelect,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::ConfirmCommitSelect,
        (KeyCode::Char('p'), KeyModifiers::NONE) => Action::SelectorCherryPick,
        (KeyCode::Char('b'), KeyModifiers::NONE) => Action::SelectorRebase,
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::SelectorSquash,
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::SelectorCheckout,
        (KeyCode::Char('n'), KeyModifiers::NONE) => Action::SelectorNewBranch,
        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::AbortOperation,
        (KeyCode::Char('B'), _) => Action::OpenBranchPicker,
        (KeyCode::Char('v'), KeyModifiers::NONE) => Action::SelectorRevert,
        (KeyCode::Char('R'), _) => Action::SelectorReword,
        (KeyCode::Char('D'), _) => Action::SelectorDrop,
        (KeyCode::Char('f'), KeyModifiers::NONE) => Action::SelectorFixup,
        (KeyCode::Char('x'), KeyModifiers::NONE) => Action::SelectorReset,
        (KeyCode::Char('t'), KeyModifiers::NONE) => Action::SelectorTag,
        (KeyCode::Char('T'), _) => Action::SelectorTagAnnotated,
        (KeyCode::Char('y'), KeyModifiers::NONE) => Action::SelectorCopyHash,
        (KeyCode::Char('F'), _) => Action::SelectorFetch,
        (KeyCode::Char('S'), _) => Action::SelectorShowBranch,
        (KeyCode::Char('i'), KeyModifiers::NONE) => Action::SelectorInteractiveRebase,
        (KeyCode::Char('/'), _) => Action::BeginTargetFilter,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        _ => map_normal_mode_with_q_quits(key, leader_key, q_quits),
    }
}

/// Key map while the changes window holds focus in `InputMode::Normal`.
///
/// The window claims the staging keys (Space, `s` / `u`, `a` / `A`, `X`,
/// `c` / `C`), folding (`h` / `l`, `o` / `O`) and `r`; everything else falls
/// through to `map_normal_mode` so `j` / `k`, paging, `:`, `?`, Tab and the
/// leader keep their meanings.
pub fn map_changes_pane_mode(key: KeyEvent, leader_key: char, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::ChangesToggleStage,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SelectFile,
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::StageFile,
        (KeyCode::Char('u'), KeyModifiers::NONE) => Action::UnstageFile,
        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::ChangesStageAll,
        (KeyCode::Char('A'), _) => Action::ChangesUnstageAll,
        (KeyCode::Char('X'), _) => Action::ChangesDiscard,
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::ChangesCommit,
        (KeyCode::Char('C'), _) => Action::ChangesAmend,
        (KeyCode::Char('r'), KeyModifiers::NONE) => Action::ChangesRefresh,
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE) => Action::ChangesCollapse,
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE) => Action::ChangesExpand,
        (KeyCode::Char('o'), KeyModifiers::NONE) => Action::ExpandAll,
        (KeyCode::Char('O'), _) => Action::CollapseAll,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        _ => map_normal_mode_with_q_quits(key, leader_key, q_quits),
    }
}

/// Key map used when the file tree holds focus in `InputMode::Normal`.
///
/// Only the keys the tree claims for itself are listed; everything else
/// delegates to `map_normal_mode` so shared bindings keep working. `i` is the
/// notable override — in the diff it edits the comment at the cursor, in the
/// tree it opens the include filter.
pub fn map_file_tree_mode(key: KeyEvent, leader_key: char) -> Action {
    map_file_tree_mode_with_q_quits(key, leader_key, false)
}

pub fn map_file_tree_mode_with_q_quits(key: KeyEvent, leader_key: char, q_quits: bool) -> Action {
    // The leader key wins: `;e` (toggle file list) must not be swallowed by
    // the exclude-filter binding.
    if is_leader_key(key, leader_key) {
        return map_normal_mode_with_q_quits(key, leader_key, q_quits);
    }
    match (key.code, key.modifiers) {
        (KeyCode::Char('i'), KeyModifiers::NONE) => Action::FileTreeFilterInclude,
        (KeyCode::Char('e'), KeyModifiers::NONE) => Action::FileTreeFilterExclude,
        (KeyCode::Char('I'), _) => Action::FileTreeClearInclude,
        (KeyCode::Char('E'), _) => Action::FileTreeClearExclude,
        (KeyCode::Char('/'), _) => Action::FileTreeSearch,
        _ => map_normal_mode_with_q_quits(key, leader_key, q_quits),
    }
}

/// Key map used while a file-tree prompt (`i`/`e`/`/`) is collecting input.
/// A sub-state of `InputMode::Normal`; the dispatcher in `main.rs` routes here
/// when `App::file_tree_prompt_editing()` is true.
pub fn map_file_tree_prompt_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Backspace, mods) if mods.contains(KeyModifiers::ALT) => Action::DeleteWord,
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => Action::DeleteWord,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

/// Code view (`<leader>v`): the movement keys of the diff, plus the blame
/// and history keys. `Esc` steps back a layer at a time and `q` leaves.
pub fn map_code_view_mode(key: KeyEvent, leader_key: char) -> Action {
    use CodeKey::*;
    match (key.code, key.modifiers) {
        _ if is_leader_key(key, leader_key) => Action::PendingLeaderCommand,

        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('e'), KeyModifiers::CONTROL) => Action::ScrollViewDown(1),
        (KeyCode::Char('y'), KeyModifiers::CONTROL) => Action::ScrollViewUp(1),
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) | (KeyCode::PageDown, _) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) | (KeyCode::PageUp, _) => Action::PageUp,
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => Action::OpenPalette,
        (KeyCode::Char('g'), KeyModifiers::NONE) | (KeyCode::Home, _) => Action::GoToTop,
        (KeyCode::Char('G'), _) | (KeyCode::End, _) => Action::GoToBottom,
        (KeyCode::Char('z'), KeyModifiers::NONE) => Action::PendingZCommand,

        // The jump list. `Ctrl-i` is `Tab` on a terminal that cannot tell
        // them apart, so `Alt-Right` goes forward as well; `<` and `>` are
        // for inside a multiplexer that keeps the `Ctrl` and `Alt` chords.
        (KeyCode::Char('o'), KeyModifiers::CONTROL)
        | (KeyCode::Left | KeyCode::Char('b'), KeyModifiers::ALT)
        | (KeyCode::Backspace | KeyCode::Char('<'), KeyModifiers::NONE)
        | (KeyCode::Char('<'), KeyModifiers::SHIFT) => Action::CodeView(Back),
        (KeyCode::Char('i'), KeyModifiers::CONTROL)
        | (KeyCode::Right | KeyCode::Char('f'), KeyModifiers::ALT)
        | (KeyCode::Char('>'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            Action::CodeView(Forward)
        }

        (KeyCode::Char('}'), _) => Action::NextFile,
        (KeyCode::Char('{'), _) => Action::PrevFile,
        (KeyCode::Char(']'), _) => Action::NextHunk,
        (KeyCode::Char('['), _) => Action::PrevHunk,
        (KeyCode::Char('n'), KeyModifiers::NONE) => Action::NextChange,
        (KeyCode::Char('N'), _) => Action::PrevChange,

        (KeyCode::Tab, KeyModifiers::NONE) => Action::ToggleFocus,
        (KeyCode::BackTab, _) => Action::ToggleFocusReverse,
        (KeyCode::Enter, _) => Action::SubmitInput,
        (KeyCode::Char(' '), KeyModifiers::NONE) => Action::CodeView(Activate),
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE) => Action::CodeView(Left),
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE) => Action::CodeView(Right),

        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::CodeView(ToggleBlame),
        (KeyCode::Char('p'), KeyModifiers::NONE) => Action::CodeView(BeforeChange),
        (KeyCode::Char('o'), KeyModifiers::NONE) => Action::CodeView(OpenCommit),
        (KeyCode::Char('w'), KeyModifiers::NONE) => Action::CodeView(ShowBase),
        (KeyCode::Char('Y'), _) => Action::CodeView(CopyCommit),
        (KeyCode::Char('H'), _) => Action::CodeView(History),
        // As in the review: `f` finds in every file, `*` the word here.
        // Going to a file by name is `F`.
        (KeyCode::Char('f'), KeyModifiers::NONE) => Action::FindInFiles,
        (KeyCode::Char('F'), _) => Action::CodeView(GoToFile),
        (KeyCode::Char('*'), _) => Action::FindWord,
        (KeyCode::Char('e'), KeyModifiers::NONE) => Action::EditFile,

        // Comments, with the review's keys: write, edit, `dd` deletes,
        // `y` copies the whole review (the line's commit id is `Y`).
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::AddLineComment,
        (KeyCode::Char('i'), KeyModifiers::NONE) => Action::EditComment,
        (KeyCode::Char('d'), KeyModifiers::NONE) => Action::PendingDCommand,
        (KeyCode::Char('y'), KeyModifiers::NONE) => Action::ExportToClipboard,

        (KeyCode::Char(':'), _) => Action::EnterCommandMode,
        (KeyCode::Char('/'), _) => Action::EnterSearchMode,
        (KeyCode::Char('?'), _) => Action::ToggleHelp,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('q'), KeyModifiers::NONE) => Action::CodeView(Close),

        (KeyCode::Char(c @ '0'..='9'), KeyModifiers::NONE) => Action::Digit(c as u8 - b'0'),
        _ => Action::None,
    }
}

/// Key map of the code view's go-to-file filter. A sub-state of
/// `InputMode::CodeView`; `main.rs` routes here while
/// `App::code_view_filter_editing()` is true. The arrows move through the
/// matches while the text is being typed.
pub fn map_code_view_filter_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Down, _) | (KeyCode::Char('n' | 'j'), KeyModifiers::CONTROL) => {
            Action::CursorDown(1)
        }
        (KeyCode::Up, _) | (KeyCode::Char('p' | 'k'), KeyModifiers::CONTROL) => Action::CursorUp(1),
        _ => map_file_tree_prompt_mode(key),
    }
}

/// Key map used while the user is editing the PR-tab local filter.
/// This is a sub-state of `InputMode::CommitSelect`; the dispatcher in
/// `main.rs` routes here when `App::pr_filter_editing()` is true.
pub fn map_target_filter_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => Action::DeleteWord,
        (KeyCode::Backspace, mods) if mods.contains(KeyModifiers::ALT) => Action::DeleteWord,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

fn map_merge_conflict_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('a'), KeyModifiers::NONE) => Action::AbortOperation,
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('h') | KeyCode::Left, KeyModifiers::NONE) => Action::ScrollLeft(4),
        (KeyCode::Char('l') | KeyCode::Right, KeyModifiers::NONE) => Action::ScrollRight(4),
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => Action::HalfPageDown,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::HalfPageUp,
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => Action::PageDown,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => Action::PageUp,
        (KeyCode::PageDown, KeyModifiers::NONE) => Action::PageDown,
        (KeyCode::PageUp, KeyModifiers::NONE) => Action::PageUp,
        (KeyCode::Char('g'), KeyModifiers::NONE) => Action::GoToTop,
        (KeyCode::Char('G'), _) => Action::GoToBottom,
        (KeyCode::Char('n') | KeyCode::Char(']'), KeyModifiers::NONE) => Action::MergeNextConflict,
        (KeyCode::Char('N'), _) | (KeyCode::Char('['), KeyModifiers::NONE) => {
            Action::MergePrevConflict
        }
        (KeyCode::Char('}'), _) | (KeyCode::Tab, KeyModifiers::NONE) => Action::MergeNextFile,
        (KeyCode::Char('{'), _) | (KeyCode::BackTab, _) => Action::MergePrevFile,
        (KeyCode::Char('o'), KeyModifiers::NONE) => Action::MergeTakeOurs,
        (KeyCode::Char('t'), KeyModifiers::NONE) => Action::MergeTakeTheirs,
        (KeyCode::Char('b'), KeyModifiers::NONE) => Action::MergeTakeBoth,
        (KeyCode::Char('u'), KeyModifiers::NONE) => Action::MergeUnresolve,
        (KeyCode::Char('w'), KeyModifiers::NONE) => Action::MergeSaveFile,
        (KeyCode::Char('e'), KeyModifiers::NONE) => Action::MergeEditFile,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('q'), KeyModifiers::NONE) => Action::Quit,
        _ => Action::None,
    }
}

/// Navigation key map for `InputMode::ThemePicker` while no `/` filter draft
/// is open. `main.rs` routes to `map_theme_picker_filter_mode` instead when
/// `App::theme_picker_filtering()` is true.
fn map_theme_picker_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('/'), KeyModifiers::NONE) => Action::ThemePickerFilter,
        _ => Action::None,
    }
}

/// Key map used while the theme picker's `/` filter draft is open. This is a
/// sub-state of `InputMode::ThemePicker`; `main.rs` routes here when
/// `App::theme_picker_filtering()` is true, mirroring
/// `map_file_tree_prompt_mode`.
pub fn map_theme_picker_filter_mode(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::SubmitInput,
        (KeyCode::Backspace, KeyModifiers::NONE) => Action::DeleteChar,
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => Action::ClearLine,
        (KeyCode::Char(c), mods) if is_altgr_text(mods) => Action::InsertChar(c),
        (KeyCode::Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => Action::InsertChar(c),
        _ => Action::None,
    }
}

#[cfg(test)]
fn map_visual_mode(key: KeyEvent) -> Action {
    map_visual_mode_with_q_quits(key, false)
}

fn map_visual_mode_with_q_quits(key: KeyEvent, q_quits: bool) -> Action {
    match (key.code, key.modifiers) {
        // Extend selection
        (KeyCode::Char('j') | KeyCode::Down, KeyModifiers::NONE) => Action::CursorDown(1),
        (KeyCode::Char('k') | KeyCode::Up, KeyModifiers::NONE) => Action::CursorUp(1),
        (KeyCode::Char('c'), KeyModifiers::NONE) => Action::AddRangeComment,
        (KeyCode::Char('s'), KeyModifiers::NONE) => Action::AddRangeSuggestion,
        (KeyCode::Enter, KeyModifiers::NONE) => Action::AddRangeComment,
        (KeyCode::Char('y'), KeyModifiers::NONE) => Action::ExportToClipboard,
        (KeyCode::Char('S'), _) => Action::StageHunk,
        (KeyCode::Char('U'), _) => Action::UnstageHunk,
        (KeyCode::Esc, KeyModifiers::NONE) => Action::ExitMode,
        (KeyCode::Char('v') | KeyCode::Char('V'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            Action::ExitMode
        }
        (KeyCode::Char('q'), KeyModifiers::NONE) => q_action(q_quits),
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_LEADER_KEY;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn key_shift(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
    }

    #[test]
    fn should_map_filter_keys_when_the_file_tree_is_focused() {
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('i')), DEFAULT_LEADER_KEY),
            Action::FileTreeFilterInclude
        );
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('e')), DEFAULT_LEADER_KEY),
            Action::FileTreeFilterExclude
        );
        assert_eq!(
            map_file_tree_mode(key_shift('I'), DEFAULT_LEADER_KEY),
            Action::FileTreeClearInclude
        );
        assert_eq!(
            map_file_tree_mode(key_shift('E'), DEFAULT_LEADER_KEY),
            Action::FileTreeClearExclude
        );
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('/')), DEFAULT_LEADER_KEY),
            Action::FileTreeSearch
        );
    }

    #[test]
    fn should_leave_shift_h_unbound_for_vim_motions() {
        // Reviewed-file visibility is command-only (`:set reviewed!`). `H` is a
        // vim motion, and this project deliberately does not spend new
        // single-stroke keys, so nothing may claim it.
        assert_eq!(
            map_file_tree_mode(key_shift('H'), DEFAULT_LEADER_KEY),
            Action::None
        );
        assert_eq!(
            map_normal_mode(key_shift('H'), DEFAULT_LEADER_KEY),
            Action::None
        );
    }

    #[test]
    fn should_keep_lowercase_h_panning_when_the_file_tree_is_focused() {
        // `h`/`l` pan the tree horizontally; the tree must not claim them.
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('h')), DEFAULT_LEADER_KEY),
            Action::ScrollLeft(4)
        );
    }

    #[test]
    fn should_pan_the_help_popup_with_h_and_l() {
        // Long descriptions are cut off on narrow terminals; `h`/`l` pan the
        // popup the same way they pan the diff and the file tree.
        assert_eq!(
            map_help_mode(key(KeyCode::Char('h'))),
            Action::ScrollLeft(4)
        );
        assert_eq!(
            map_help_mode(key(KeyCode::Char('l'))),
            Action::ScrollRight(4)
        );
        assert_eq!(map_help_mode(key(KeyCode::Left)), Action::ScrollLeft(4));
        assert_eq!(map_help_mode(key(KeyCode::Right)), Action::ScrollRight(4));
    }

    #[test]
    fn should_leave_diff_bindings_alone_when_the_tree_is_not_focused() {
        // `i` edits the comment at the cursor in the diff; only the tree
        // reinterprets it as the include filter.
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('i')), DEFAULT_LEADER_KEY),
            Action::EditComment
        );
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('/')), DEFAULT_LEADER_KEY),
            Action::EnterSearchMode
        );
    }

    #[test]
    fn f_opens_find_in_files_outside_the_log_pane() {
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('f')), DEFAULT_LEADER_KEY),
            Action::FindInFiles
        );
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('f')), DEFAULT_LEADER_KEY),
            Action::FindInFiles
        );
        assert_eq!(
            map_changes_pane_mode(key(KeyCode::Char('f')), DEFAULT_LEADER_KEY, false),
            Action::FindInFiles
        );
        // `F` fetches from the log pane and the selector.
        let shift_f = KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT);
        assert_eq!(
            map_log_pane_mode(shift_f, DEFAULT_LEADER_KEY, false),
            Action::SelectorFetch
        );
        assert_eq!(map_commit_select_mode(shift_f), Action::SelectorFetch);
        // `S` picks the branch to show there; elsewhere it still stages.
        let shift_s = KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT);
        assert_eq!(
            map_log_pane_mode(shift_s, DEFAULT_LEADER_KEY, false),
            Action::SelectorShowBranch
        );
        assert_eq!(map_commit_select_mode(shift_s), Action::SelectorShowBranch);
        assert_eq!(
            map_normal_mode(shift_s, DEFAULT_LEADER_KEY),
            Action::StageHunk
        );
        // Ctrl-v is a paste reflex, not visual mode; v and V still are.
        let ctrl_v = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL);
        let ctrl_shift_v = KeyEvent::new(
            KeyCode::Char('V'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert_ne!(
            map_normal_mode(ctrl_v, DEFAULT_LEADER_KEY),
            Action::EnterVisualMode
        );
        assert_ne!(
            map_normal_mode(ctrl_shift_v, DEFAULT_LEADER_KEY),
            Action::EnterVisualMode
        );
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('v')), DEFAULT_LEADER_KEY),
            Action::EnterVisualMode
        );
        assert_eq!(
            map_normal_mode(
                KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT),
                DEFAULT_LEADER_KEY
            ),
            Action::EnterVisualMode
        );
        // The log pane keeps `f` for fixup.
        assert_eq!(
            map_log_pane_mode(key(KeyCode::Char('f')), DEFAULT_LEADER_KEY, false),
            Action::SelectorFixup
        );
    }

    #[test]
    fn should_delegate_unclaimed_keys_to_normal_mode_in_file_tree_mode() {
        for code in [
            KeyCode::Char('j'),
            KeyCode::Char('r'),
            KeyCode::Char('c'),
            KeyCode::Char(' '),
            KeyCode::Enter,
        ] {
            assert_eq!(
                map_file_tree_mode(key(code), DEFAULT_LEADER_KEY),
                map_normal_mode(key(code), DEFAULT_LEADER_KEY),
                "{code:?} should keep its normal-mode meaning in the tree"
            );
        }
    }

    #[test]
    fn should_let_the_leader_key_win_over_a_filter_binding() {
        // `leader = "e"` would otherwise be swallowed by the exclude filter.
        assert_eq!(
            map_file_tree_mode(key(KeyCode::Char('e')), 'e'),
            Action::PendingLeaderCommand
        );
    }

    #[test]
    fn should_route_typed_chars_to_insert_in_file_tree_prompt_mode() {
        assert_eq!(
            map_file_tree_prompt_mode(key(KeyCode::Char('a'))),
            Action::InsertChar('a')
        );
        // Keys that would otherwise act (/ filters) are just text
        // while the prompt is open.
        assert_eq!(
            map_file_tree_prompt_mode(key(KeyCode::Char('q'))),
            Action::InsertChar('q')
        );
        assert_eq!(
            map_file_tree_prompt_mode(key(KeyCode::Enter)),
            Action::SubmitInput
        );
        assert_eq!(
            map_file_tree_prompt_mode(key(KeyCode::Esc)),
            Action::ExitMode
        );
    }

    #[test]
    fn should_map_digit_keys_to_digit_action_in_normal_mode() {
        for d in 0..=9u8 {
            let c = (b'0' + d) as char;
            let action = map_normal_mode(key(KeyCode::Char(c)), DEFAULT_LEADER_KEY);
            assert_eq!(
                action,
                Action::Digit(d),
                "digit key '{c}' should map to Digit({d})"
            );
        }
    }

    #[test]
    fn should_map_i_and_shift_a_to_edit_comment_actions() {
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('i')), DEFAULT_LEADER_KEY),
            Action::EditComment
        );
        assert_eq!(
            map_normal_mode(key_shift('A'), DEFAULT_LEADER_KEY),
            Action::EditCommentAtEnd
        );
    }

    #[test]
    fn should_map_lowercase_and_uppercase_y_to_separate_yank_actions() {
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('y')), DEFAULT_LEADER_KEY),
            Action::ExportToClipboard
        );
        assert_eq!(
            map_normal_mode(key_shift('Y'), DEFAULT_LEADER_KEY),
            Action::CopyCommentAtCursor
        );
    }

    #[test]
    fn should_map_uppercase_g_to_go_to_bottom_in_normal_mode() {
        let action = map_normal_mode(key_shift('G'), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::GoToBottom);
    }

    #[test]
    fn should_map_slash_and_match_navigation_in_help_mode() {
        assert_eq!(
            map_help_mode(key(KeyCode::Char('/'))),
            Action::EnterSearchMode
        );
        assert_eq!(map_help_mode(key(KeyCode::Char('n'))), Action::SearchNext);
        assert_eq!(map_help_mode(key_shift('N')), Action::SearchPrev);
    }

    #[test]
    fn should_reuse_help_navigation_without_search_for_message_details() {
        assert_eq!(
            map_key_to_action(
                key(KeyCode::Char('j')),
                InputMode::MessageDetails,
                DEFAULT_LEADER_KEY,
            ),
            Action::CursorDown(1)
        );
        for key in [
            key(KeyCode::Char('/')),
            key(KeyCode::Char('n')),
            key_shift('N'),
        ] {
            assert_eq!(
                map_key_to_action(key, InputMode::MessageDetails, DEFAULT_LEADER_KEY),
                Action::None
            );
        }
    }

    #[test]
    fn should_map_summary_navigation_and_escape() {
        assert_eq!(map_summary_mode(key(KeyCode::Esc)), Action::ExitMode);
        assert_eq!(map_summary_mode(key(KeyCode::Char('q'))), Action::ExitMode);
        assert_eq!(
            map_summary_mode(key(KeyCode::Char('j'))),
            Action::CursorDown(1)
        );
        assert_eq!(
            map_summary_mode(key(KeyCode::Char('k'))),
            Action::CursorUp(1)
        );
        assert_eq!(map_summary_mode(key(KeyCode::Enter)), Action::SubmitInput);
        assert_eq!(map_summary_mode(key_shift('G')), Action::GoToBottom);
    }

    #[test]
    fn should_map_lowercase_g_to_go_to_top_in_normal_mode() {
        let action = map_normal_mode(key(KeyCode::Char('g')), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::GoToTop);
    }

    #[test]
    fn should_map_lowercase_e_to_edit_file_in_normal_mode() {
        let action = map_normal_mode(key(KeyCode::Char('e')), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::EditFile);
    }

    #[test]
    fn should_map_escape_to_clear_search_highlight_in_normal_mode() {
        let action = map_normal_mode(key(KeyCode::Esc), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::ClearSearchHighlight);
    }

    #[test]
    fn should_keep_ctrl_e_as_scroll_down_in_normal_mode() {
        let action = map_normal_mode(
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
            DEFAULT_LEADER_KEY,
        );
        assert_eq!(action, Action::ScrollViewDown(1));
    }

    #[test]
    fn should_map_uppercase_r_to_toggle_hunk_reviewed_in_normal_mode() {
        let action = map_normal_mode(key_shift('R'), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::ToggleHunkReviewed);
    }

    #[test]
    fn should_map_m_to_comment_navigation_in_normal_mode() {
        let action = map_normal_mode(key(KeyCode::Char('m')), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::NextComment);

        let action = map_normal_mode(key_shift('M'), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::PrevComment);
    }

    #[test]
    fn should_map_n_to_change_navigation_in_normal_mode() {
        let action = map_normal_mode(key(KeyCode::Char('n')), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::NextChange);

        let action = map_normal_mode(key_shift('N'), DEFAULT_LEADER_KEY);
        assert_eq!(action, Action::PrevChange);
    }

    #[test]
    fn should_type_altgr_composed_characters_in_every_text_prompt() {
        // Windows reports AltGr as CONTROL | ALT and hands back the composed
        // character, so on German, Nordic, Polish and Portuguese layouts these
        // are the only way to type `@`, `\`, `[`, `|` and the accented
        // letters. Every prompt has to take them as text.
        let altgr =
            |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT);
        for c in ['@', '\\', '[', ']', '{', '}', '|', '~', 'ą'] {
            assert_eq!(map_command_mode(altgr(c)), Action::InsertChar(c), "`:` {c}");
            assert_eq!(map_search_mode(altgr(c)), Action::InsertChar(c), "`/` {c}");
            assert_eq!(
                map_file_tree_prompt_mode(altgr(c)),
                Action::InsertChar(c),
                "file tree prompt {c}"
            );
            assert_eq!(
                map_target_filter_mode(altgr(c)),
                Action::InsertChar(c),
                "PR filter {c}"
            );
        }
    }

    #[test]
    fn should_map_ctrl_l_to_redraw() {
        let ctrl_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);
        assert_eq!(map_global_key(ctrl_l), Action::Redraw);
    }

    #[test]
    fn should_leave_other_l_chords_to_the_mode_maps() {
        // Plain `l` scrolls right, and AltGr text (CONTROL | ALT) must still
        // reach the text inputs.
        assert_eq!(map_global_key(key(KeyCode::Char('l'))), Action::None);
        assert_eq!(map_global_key(key_shift('L')), Action::None);
        assert_eq!(
            map_global_key(KeyEvent::new(
                KeyCode::Char('l'),
                KeyModifiers::CONTROL | KeyModifiers::ALT
            )),
            Action::None
        );
        assert_eq!(
            map_global_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::None
        );
    }

    #[test]
    fn summary_delete_prefix_preserves_scroll_and_navigation() {
        assert_eq!(
            map_summary_mode(key(KeyCode::Char('d'))),
            Action::PendingDCommand
        );
        assert_eq!(
            map_summary_mode(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Action::HalfPageDown
        );
        assert_eq!(map_summary_mode(key(KeyCode::Esc)), Action::ExitMode);
        assert_eq!(
            map_summary_mode(key(KeyCode::Char('j'))),
            Action::CursorDown(1)
        );
        assert_eq!(map_summary_mode(key(KeyCode::Enter)), Action::SubmitInput);
    }
    #[test]
    fn should_not_bind_ctrl_l_in_any_mode_map() {
        // `map_global_key` runs first, so a per-mode Ctrl-l binding would be
        // dead code. Comment mode is left out: its catch-all arm inserts any
        // modified char, which the global check preempts.
        let ctrl_l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL);
        assert_eq!(map_normal_mode(ctrl_l, DEFAULT_LEADER_KEY), Action::None);
        assert_eq!(map_file_tree_mode(ctrl_l, DEFAULT_LEADER_KEY), Action::None);
        assert_eq!(map_command_mode(ctrl_l), Action::None);
        assert_eq!(map_search_mode(ctrl_l), Action::None);
        assert_eq!(map_help_mode(ctrl_l), Action::None);
        assert_eq!(map_summary_mode(ctrl_l), Action::None);
        assert_eq!(map_visual_mode(ctrl_l), Action::None);
        assert_eq!(map_commit_select_mode(ctrl_l), Action::None);
        assert_eq!(map_file_tree_prompt_mode(ctrl_l), Action::None);
        assert_eq!(map_target_filter_mode(ctrl_l), Action::None);
        assert_eq!(map_theme_picker_mode(ctrl_l), Action::None);
        assert_eq!(map_theme_picker_filter_mode(ctrl_l), Action::None);
        assert_eq!(
            map_log_pane_mode(ctrl_l, DEFAULT_LEADER_KEY, false),
            Action::None
        );
        assert_eq!(map_branch_picker_mode(ctrl_l), Action::None);
        assert_eq!(map_repo_picker_mode(ctrl_l), Action::None);
        assert_eq!(map_stash_picker_mode(ctrl_l), Action::None);
        assert_eq!(map_find_results_mode(ctrl_l, ';'), Action::None);
        assert_eq!(map_merge_conflict_mode(ctrl_l), Action::None);
        assert_eq!(map_palette_mode(ctrl_l), Action::None);
        assert_eq!(map_console_mode(ctrl_l), Action::None);
        assert_eq!(map_rebase_editor_mode(ctrl_l), Action::None);
    }

    #[test]
    fn should_keep_ctrl_editing_chords_out_of_the_altgr_arm() {
        // The AltGr arm must not swallow the Ctrl-only editing chords, which
        // arrive without ALT set.
        let ctrl = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(map_command_mode(ctrl('w')), Action::DeleteWord);
        assert_eq!(map_command_mode(ctrl('u')), Action::ClearLine);
        assert_eq!(map_search_mode(ctrl('w')), Action::DeleteWord);
        assert_eq!(map_search_mode(ctrl('u')), Action::ClearLine);
        assert_eq!(map_file_tree_prompt_mode(ctrl('w')), Action::DeleteWord);
        assert_eq!(map_file_tree_prompt_mode(ctrl('u')), Action::ClearLine);
        assert_eq!(map_target_filter_mode(ctrl('w')), Action::DeleteWord);
        assert_eq!(map_target_filter_mode(ctrl('u')), Action::ClearLine);
    }

    #[test]
    fn should_not_map_digits_in_command_mode() {
        for d in 0..=9u8 {
            let c = (b'0' + d) as char;
            let action = map_command_mode(key(KeyCode::Char(c)));
            assert_eq!(
                action,
                Action::InsertChar(c),
                "digit '{c}' in command mode should be InsertChar"
            );
        }
    }

    #[test]
    fn should_not_map_digits_in_search_mode() {
        for d in 0..=9u8 {
            let c = (b'0' + d) as char;
            let action = map_search_mode(key(KeyCode::Char(c)));
            assert_eq!(
                action,
                Action::InsertChar(c),
                "digit '{c}' in search mode should be InsertChar"
            );
        }
    }

    #[test]
    fn should_not_map_shifted_digits_to_digit_action() {
        // Shift+digit produces characters like !, @, #, etc. on most layouts,
        // but if a terminal sends the raw digit with SHIFT modifier it must not
        // be treated as Action::Digit.
        for d in 0..=9u8 {
            let c = (b'0' + d) as char;
            let action = map_normal_mode(key_shift(c), DEFAULT_LEADER_KEY);
            assert_ne!(
                action,
                Action::Digit(d),
                "Shift+'{c}' in normal mode must not produce Digit({d})"
            );
        }
    }

    #[test]
    fn should_map_backtab_to_reverse_focus_in_normal_mode() {
        let action = map_normal_mode(
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            DEFAULT_LEADER_KEY,
        );
        assert_eq!(action, Action::ToggleFocusReverse);
    }

    #[test]
    fn should_map_backtab_to_reverse_comment_type_in_comment_mode() {
        let action = map_comment_mode(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(action, Action::CycleCommentTypeReverse);
    }

    #[test]
    fn should_map_tab_to_cycle_comment_type_in_comment_mode() {
        let action = map_comment_mode(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(action, Action::CycleCommentType);
    }

    #[test]
    fn should_map_configured_leader_to_pending_leader_action() {
        let action = map_key_to_action(key(KeyCode::Char(',')), InputMode::Normal, ',');
        assert_eq!(action, Action::PendingLeaderCommand);
    }

    #[test]
    fn should_leave_semicolon_unbound_when_another_leader_is_configured() {
        let action = map_key_to_action(key(KeyCode::Char(';')), InputMode::Normal, ',');
        assert_eq!(action, Action::None);
    }

    #[test]
    fn should_preserve_modified_shortcuts_when_character_is_leader() {
        let action = map_key_to_action(
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
            InputMode::Normal,
            'e',
        );
        assert_eq!(action, Action::ScrollViewDown(1));
    }

    #[test]
    fn should_keep_semicolon_as_default_leader() {
        let action = map_key_to_action(
            key(KeyCode::Char(DEFAULT_LEADER_KEY)),
            InputMode::Normal,
            DEFAULT_LEADER_KEY,
        );
        assert_eq!(action, Action::PendingLeaderCommand);
    }

    #[test]
    fn should_open_the_leader_in_the_find_results() {
        assert_eq!(
            map_key_to_action(key(KeyCode::Char(';')), InputMode::FindResults, ';'),
            Action::PendingLeaderCommand
        );
        assert_eq!(
            map_key_to_action(key(KeyCode::Char('/')), InputMode::FindResults, ';'),
            Action::BeginTargetFilter
        );
    }

    #[test]
    fn should_take_a_shifted_leader_as_the_leader_in_every_pane() {
        // given `;` as the kitty keyboard protocol reports it on a layout
        // where it is typed with Shift
        let shifted = KeyEvent::new(KeyCode::Char(';'), KeyModifiers::SHIFT);

        // then every pane's map opens the leader, so `;v` is not `v`
        assert_eq!(
            map_key_to_action(shifted, InputMode::Normal, ';'),
            Action::PendingLeaderCommand
        );
        assert_eq!(
            map_file_tree_mode(shifted, ';'),
            Action::PendingLeaderCommand
        );
        assert_eq!(
            map_log_pane_mode(shifted, ';', false),
            Action::PendingLeaderCommand
        );
        assert_eq!(
            map_changes_pane_mode(shifted, ';', false),
            Action::PendingLeaderCommand
        );
        assert_eq!(
            map_code_view_mode(shifted, ';'),
            Action::PendingLeaderCommand
        );
        // and a leader with another modifier stays that shortcut
        assert_ne!(
            map_key_to_action(
                KeyEvent::new(KeyCode::Char(';'), KeyModifiers::CONTROL),
                InputMode::Normal,
                ';'
            ),
            Action::PendingLeaderCommand
        );
    }

    #[test]
    fn should_map_alt_backspace_to_delete_word_in_text_input_modes() {
        let alt_backspace = KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT);
        assert_eq!(map_comment_mode(alt_backspace), Action::DeleteWord);
        assert_eq!(map_command_mode(alt_backspace), Action::DeleteWord);
        assert_eq!(map_search_mode(alt_backspace), Action::DeleteWord);
    }

    #[test]
    fn should_map_tab_to_command_completion_in_command_mode() {
        let action = map_command_mode(key(KeyCode::Tab));
        assert_eq!(action, Action::CompleteCommand);
    }

    #[test]
    fn should_map_backtab_to_reverse_command_completion_in_command_mode() {
        let action = map_command_mode(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(action, Action::CompleteCommandReverse);
    }

    #[test]
    fn should_map_tab_to_target_selector_tab_next_in_commit_select_mode() {
        // given / when
        let action = map_commit_select_mode(key(KeyCode::Tab));
        // then
        assert_eq!(action, Action::TargetSelectorTabNext);
    }

    #[test]
    fn should_map_back_tab_to_target_selector_tab_prev_in_commit_select_mode() {
        // given / when
        let action = map_commit_select_mode(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        // then
        assert_eq!(action, Action::TargetSelectorTabPrev);
    }

    #[test]
    fn should_map_slash_to_begin_target_filter_in_commit_select_mode() {
        // given / when
        let action = map_commit_select_mode(key(KeyCode::Char('/')));
        // then
        assert_eq!(action, Action::BeginTargetFilter);
    }

    #[test]
    fn should_map_colon_to_command_mode_in_commit_select_mode() {
        let action = map_commit_select_mode(key(KeyCode::Char(':')));
        assert_eq!(action, Action::EnterCommandMode);
    }

    #[test]
    fn should_map_the_repo_picker_keys() {
        let ctrl = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        // moving
        assert_eq!(
            map_repo_picker_mode(key(KeyCode::Down)),
            Action::RepoPickerDown
        );
        assert_eq!(map_repo_picker_mode(key(KeyCode::Up)), Action::RepoPickerUp);
        assert_eq!(map_repo_picker_mode(ctrl('n')), Action::RepoPickerDown);
        assert_eq!(map_repo_picker_mode(ctrl('p')), Action::RepoPickerUp);
        assert_eq!(
            map_repo_picker_mode(key(KeyCode::PageDown)),
            Action::PageDown
        );
        assert_eq!(map_repo_picker_mode(key(KeyCode::PageUp)), Action::PageUp);
        // acting on the row
        assert_eq!(
            map_repo_picker_mode(key(KeyCode::Enter)),
            Action::RepoPickerConfirm
        );
        assert_eq!(map_repo_picker_mode(ctrl('x')), Action::RepoPickerRemove);
        assert_eq!(map_repo_picker_mode(ctrl('f')), Action::RepoPickerFetchAll);
        // the filter
        assert_eq!(
            map_repo_picker_mode(key(KeyCode::Char('t'))),
            Action::InsertChar('t')
        );
        assert_eq!(
            map_repo_picker_mode(key_shift('T')),
            Action::InsertChar('T')
        );
        assert_eq!(
            map_repo_picker_mode(key(KeyCode::Backspace)),
            Action::DeleteChar
        );
        assert_eq!(map_repo_picker_mode(ctrl('u')), Action::ClearLine);
        assert_eq!(map_repo_picker_mode(key(KeyCode::Esc)), Action::ExitMode);
        // through the mode table too
        assert_eq!(
            map_key_to_action(
                key(KeyCode::Enter),
                InputMode::RepoPicker,
                DEFAULT_LEADER_KEY
            ),
            Action::RepoPickerConfirm
        );
    }

    #[test]
    fn should_type_every_plain_character_into_the_repo_picker_filter() {
        // The selector's and the diff's single keys must not act here: `j`,
        // `k`, `q`, `:` and the leader are all text for the filter.
        for c in ['j', 'k', 'q', ':', '/', ' ', DEFAULT_LEADER_KEY] {
            assert_eq!(
                map_repo_picker_mode(key(KeyCode::Char(c))),
                Action::InsertChar(c),
                "{c:?}"
            );
        }
    }

    #[test]
    fn should_leave_other_ctrl_chords_unbound_in_the_repo_picker() {
        // A chord the picker does not know must not type its letter into
        // the filter.
        for c in ['d', 's', 'r', 'g', 'b', 't', 'o'] {
            assert_eq!(
                map_repo_picker_mode(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
                Action::None,
                "ctrl-{c}"
            );
        }
    }

    #[test]
    fn should_take_the_leader_in_commit_select_mode() {
        // given / when
        let action = map_commit_select_mode(key(KeyCode::Char(DEFAULT_LEADER_KEY)));
        // then
        assert_eq!(action, Action::PendingLeaderCommand);
        assert_eq!(
            map_key_to_action(key(KeyCode::Char(',')), InputMode::CommitSelect, ','),
            Action::PendingLeaderCommand,
            "a configured leader works the same"
        );
        assert_eq!(
            map_key_to_action(
                key(KeyCode::Char(DEFAULT_LEADER_KEY)),
                InputMode::CommitSelect,
                ','
            ),
            Action::None,
            "the default leader means nothing once another is configured"
        );
    }

    #[test]
    fn should_keep_the_selector_keys_when_the_leader_is_one_of_them() {
        // A Space leader still toggles the selection, and a leader on any
        // other selector key keeps that key's own meaning.
        assert_eq!(
            map_key_to_action(key(KeyCode::Char(' ')), InputMode::CommitSelect, ' '),
            Action::ToggleCommitSelect
        );
        assert_eq!(
            map_key_to_action(key(KeyCode::Char('r')), InputMode::CommitSelect, 'r'),
            Action::TogglePrReviewRequestedFilter
        );
    }

    #[test]
    fn should_map_r_to_review_requested_filter_in_commit_select_mode() {
        // given / when
        let action = map_commit_select_mode(key(KeyCode::Char('r')));
        // then
        assert_eq!(action, Action::TogglePrReviewRequestedFilter);
    }

    #[test]
    fn should_route_typed_chars_to_insert_in_target_filter_mode() {
        // given / when
        let action = map_target_filter_mode(key(KeyCode::Char('a')));
        // then
        assert_eq!(action, Action::InsertChar('a'));
    }

    #[test]
    fn should_map_enter_to_submit_in_target_filter_mode() {
        // given / when
        let action = map_target_filter_mode(key(KeyCode::Enter));
        // then
        assert_eq!(action, Action::SubmitInput);
    }

    #[test]
    fn should_map_esc_to_exit_in_target_filter_mode() {
        // given / when
        let action = map_target_filter_mode(key(KeyCode::Esc));
        // then
        assert_eq!(action, Action::ExitMode);
    }

    #[test]
    fn no_key_should_produce_mouse_scroll_actions() {
        let codes = [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::PageDown,
            KeyCode::PageUp,
            KeyCode::Char('j'),
            KeyCode::Char('k'),
            KeyCode::Char('e'),
            KeyCode::Char('y'),
        ];
        let mod_sets = [
            KeyModifiers::NONE,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        ];
        for code in codes {
            for mods in mod_sets {
                let ev = KeyEvent::new(code, mods);
                for action in [
                    map_normal_mode(ev, DEFAULT_LEADER_KEY),
                    map_command_mode(ev),
                    map_search_mode(ev),
                    map_comment_mode(ev),
                    map_help_mode(ev),
                ] {
                    assert!(
                        !matches!(
                            action,
                            Action::MouseScrollUp(_) | Action::MouseScrollDown(_)
                        ),
                        "key {code:?} + {mods:?} produced a mouse-scroll action"
                    );
                }
            }
        }
    }

    #[test]
    fn should_map_q_to_quit_hint_instead_of_quitting() {
        // `q` only quits via `:q` now; the modes that used to bind it to
        // Action::Quit now show a transitional hint instead.
        assert_eq!(
            map_normal_mode(key(KeyCode::Char('q')), DEFAULT_LEADER_KEY),
            Action::QuitHint
        );
        assert_eq!(map_visual_mode(key(KeyCode::Char('q'))), Action::QuitHint);
        assert_eq!(
            map_commit_select_mode(key(KeyCode::Char('q'))),
            Action::QuitHint
        );
        assert_eq!(
            map_submit_action_picker_mode(key(KeyCode::Char('q'))),
            Action::QuitHint
        );
        // The overlays keep their own `q`, which closes them rather than tuicr.
        assert_eq!(map_help_mode(key(KeyCode::Char('q'))), Action::ToggleHelp);
        assert_eq!(map_summary_mode(key(KeyCode::Char('q'))), Action::ExitMode);
    }

    #[test]
    fn should_map_q_to_quit_when_q_quits_is_enabled() {
        assert_eq!(
            map_normal_mode_with_q_quits(key(KeyCode::Char('q')), DEFAULT_LEADER_KEY, true),
            Action::Quit
        );
        assert_eq!(
            map_file_tree_mode_with_q_quits(key(KeyCode::Char('q')), DEFAULT_LEADER_KEY, true),
            Action::Quit
        );
        assert_eq!(
            map_visual_mode_with_q_quits(key(KeyCode::Char('q')), true),
            Action::Quit
        );
        assert_eq!(
            map_commit_select_mode_with_q_quits(
                key(KeyCode::Char('q')),
                crate::config::DEFAULT_LEADER_KEY,
                true
            ),
            Action::Quit
        );
        assert_eq!(
            map_submit_action_picker_mode_with_q_quits(key(KeyCode::Char('q')), true),
            Action::Quit
        );
    }
}
