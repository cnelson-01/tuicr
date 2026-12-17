//! Commit context actions on the log pane and the fullscreen selector:
//! revert, reset and undo-last-commit, reword, drop, fixup into the parent,
//! tag, and copy hash. History rewrites run through git's own interactive
//! rebase with a prepared todo list, so a conflict stop lands in the merge
//! view exactly like a cherry-pick's would and `a` / `:abort` backs out.
//! They start with `--autostash`, so uncommitted changes do not block them,
//! and `:undo` puts the branch back (see `branch_moves.rs`, which also has
//! the reset chooser).

use super::branch_moves::short;
use super::*;
use crate::output::copy_text_to_clipboard;
use crate::vcs::ResetMode;

/// A history rewrite waiting on the y/n prompt, with the mode to return to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryAction {
    Drop { id: String, summary: String },
}

impl HistoryAction {
    /// The confirmation question.
    pub fn prompt(&self) -> String {
        match self {
            Self::Drop { id, summary } => format!(
                "Drop commit {} \"{summary}\"? Later commits are replayed without it.",
                short(id)
            ),
        }
    }
}

/// What `:tag ...` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::app) struct TagRequest {
    pub name: String,
    /// The commit named on the command line, if one was.
    pub target: Option<String>,
    pub annotated: bool,
    /// The message given with `-m`.
    pub message: Option<String>,
}

const TAG_USAGE: &str = "Usage: :tag [-a] <name> [commit] [-m <message>]";

/// Parse the arguments of `:tag`. `-a` asks for an annotated tag; `-m`
/// takes the rest of the line as its message and implies `-a`, as it does
/// for git. A message wrapped in quotes out of shell habit loses them.
pub(in crate::app) fn parse_tag_args(args: &str) -> std::result::Result<TagRequest, String> {
    let mut annotated = false;
    let mut message = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut rest = args.trim();
    while !rest.is_empty() {
        let (word, tail) = match rest.split_once(char::is_whitespace) {
            Some((word, tail)) => (word, tail.trim_start()),
            None => (rest, ""),
        };
        match word {
            "-a" | "--annotate" => annotated = true,
            "-m" | "--message" => {
                annotated = true;
                let text = unquote(tail.trim());
                if !text.is_empty() {
                    message = Some(text.to_string());
                }
                break;
            }
            flag if flag.starts_with('-') => {
                return Err(format!("Unknown tag option {flag} \u{00b7} {TAG_USAGE}"));
            }
            other => positional.push(other),
        }
        rest = tail;
    }
    let (name, target) = match positional.as_slice() {
        [name] => (*name, None),
        [name, target] => (*name, Some(target.to_string())),
        _ => return Err(TAG_USAGE.to_string()),
    };
    Ok(TagRequest {
        name: name.to_string(),
        target,
        annotated,
        message,
    })
}

/// `text` without one pair of matching quotes around it.
fn unquote(text: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            return inner.trim();
        }
    }
    text
}

/// How a message names a tag's target: a hash shortened, anything else (a
/// branch, `HEAD`, `v1~2`) as it was typed.
fn target_label(target: &str) -> &str {
    if target.len() >= 7 && target.bytes().all(|b| b.is_ascii_hexdigit()) {
        short(target)
    } else {
        target
    }
}

impl App {
    /// The commit an action applies to: the row under the cursor in the
    /// fullscreen selector, or in the log pane. Pseudo rows and the overflow
    /// row do not count.
    pub(in crate::app) fn action_commit(&mut self) -> Option<(String, String)> {
        let pick = |app: &App| {
            app.commit_list
                .get(app.commit_list_cursor)
                .filter(|c| !Self::is_special_commit(c))
                .map(|c| (c.id.clone(), c.summary.clone()))
        };
        if self.input_mode == InputMode::CommitSelect
            || (self.input_mode == InputMode::Command
                && self.command_return_mode == InputMode::CommitSelect)
        {
            pick(self)
        } else if self.log_pane.is_some() {
            self.with_log_state(|app| pick(app))
        } else {
            None
        }
    }

    fn require_commit(&mut self, what: &str) -> Option<(String, String)> {
        let found = self.action_commit();
        if found.is_none() {
            self.set_warning(format!(
                "Move the log cursor onto a commit to {what} (<leader>g opens the log)"
            ));
        }
        found
    }

    /// The mode a prompt or composer should hand back to.
    pub(in crate::app) fn history_return_mode(&self) -> InputMode {
        match self.input_mode {
            InputMode::CommitSelect => InputMode::CommitSelect,
            InputMode::Command => self.command_return_mode,
            _ => InputMode::Normal,
        }
    }

    /// Whether the cursor commit is HEAD on the current branch.
    fn is_head_commit(&self, id: &str) -> bool {
        self.vcs_info.head_commit == id
    }

    /// `v` / `:revert`: a new commit undoing the cursor commit.
    pub fn revert_cursor_commit(&mut self) {
        let Some((id, summary)) = self.require_commit("revert") else {
            return;
        };
        match self.vcs.revert_commit(&id) {
            Ok(()) => {
                self.after_head_moved();
                self.set_message(format!("Reverted {} \"{summary}\"", short(&id)));
            }
            Err(err) => self.handle_history_op_failure("revert", err),
        }
    }

    /// `R`: the comment composer opens with the cursor commit's message;
    /// saving rewrites it (amend for HEAD, a todo-driven rebase otherwise).
    pub fn start_reword_composer(&mut self) {
        let Some((id, _)) = self.require_commit("reword") else {
            return;
        };
        self.open_reword_composer(id, false);
    }

    /// `:reword`: the log cursor's commit, or HEAD when no log is open to
    /// point at one.
    pub fn reword_command(&mut self) {
        match self.action_commit() {
            Some((id, _)) => self.open_reword_composer(id, false),
            None => self.start_head_reword_composer(),
        }
    }

    /// `<leader>R`, and `:amend` away from a working-tree review: edit
    /// HEAD's message from whatever is on screen. Only the message changes;
    /// staged changes stay staged.
    pub fn start_head_reword_composer(&mut self) {
        let head = self
            .vcs
            .run_git(&["rev-parse", "--verify", "--quiet", "HEAD"], false)
            .map(|out| out.trim().to_string());
        match head {
            Ok(id) if !id.is_empty() => self.open_reword_composer(id, true),
            Ok(_) => self.set_error("There is no commit to amend yet"),
            Err(e) => {
                let err = e.to_string();
                self.set_error(format!("Amend failed: {}", err.trim()));
            }
        }
    }

    /// Open the composer on `id`'s message. `amending` only changes how the
    /// hint reads: HEAD's message asked for by name, not by log cursor.
    fn open_reword_composer(&mut self, id: String, amending: bool) {
        let message = match self.vcs.commit_message(&id) {
            Ok(message) => message,
            Err(e) => {
                self.set_error(format!("Failed to read the commit message: {e}"));
                return;
            }
        };
        let return_mode = self.history_return_mode();
        self.enter_review_comment_mode();
        self.comment_buffer = message.trim_end().to_string();
        // Start on the subject line: rewording usually edits the summary.
        self.comment_cursor = 0;
        self.commit_composer = Some(CommitComposer {
            amend: false,
            reword: Some(id.clone()),
            tag: None,
            return_mode,
            repo: std::path::PathBuf::new(),
        });
        if amending {
            self.set_message(format!(
                "Amend {}: edit the message, Enter / Ctrl-s rewrites it, Esc cancels \u{00b7} message only, staged changes stay staged",
                short(&id)
            ));
            return;
        }
        let how = if self.is_head_commit(&id) {
            "amends HEAD"
        } else {
            "rebases the later commits"
        };
        self.set_message(format!(
            "Reword {}: edit the message, Enter / Ctrl-s rewrites ({how}), Esc cancels",
            short(&id)
        ));
    }

    pub(in crate::app) fn reword_commit(&mut self, id: &str, message: &str) {
        if message.trim().is_empty() {
            self.set_error("Commit message cannot be empty");
            return;
        }
        self.tracking_branch_move("reword", |app| match app.vcs.reword_commit(id, message) {
            Ok(()) => {
                app.after_head_moved();
                let summary = message.lines().next().unwrap_or_default();
                app.set_message(format!("Reworded {}: {summary}", short(id)));
            }
            Err(err) => app.handle_history_op_failure("reword", err),
        });
    }

    /// `D` / `:drop`: ask, then replay history without the cursor commit.
    pub fn request_drop_commit(&mut self) {
        let Some((id, summary)) = self.require_commit("drop") else {
            return;
        };
        let return_mode = self.history_return_mode();
        self.pending_history = Some((HistoryAction::Drop { id, summary }, return_mode));
        self.enter_confirm_mode(ConfirmAction::HistoryRewrite);
    }

    /// `f` / `:fixup`: squash the cursor commit into its parent, keeping
    /// the parent's message.
    pub fn fixup_cursor_commit(&mut self) {
        let Some((id, summary)) = self.require_commit("fix up") else {
            return;
        };
        self.tracking_branch_move("fixup", |app| match app.vcs.fixup_commit(&id) {
            Ok(()) => {
                app.after_head_moved();
                app.set_message(format!(
                    "Squashed {} \"{summary}\" into its parent",
                    short(&id)
                ));
            }
            Err(err) => app.handle_history_op_failure("fixup", err),
        });
    }

    /// `x`: ask how to reset the branch to the cursor commit.
    pub fn start_reset_prompt(&mut self) {
        let Some((id, _)) = self.require_commit("reset to") else {
            return;
        };
        self.open_reset_chooser(id);
    }

    /// `:reset [keep|hard|mixed|soft] [commit]`. Without a commit it targets
    /// the log cursor; without a mode it asks, saying what each one does.
    pub fn reset_command(&mut self, args: &str) {
        let mut mode: Option<ResetMode> = None;
        let mut target: Option<String> = None;
        for word in args.split_whitespace() {
            match word {
                "keep" | "--keep" => mode = Some(ResetMode::Keep),
                "soft" | "--soft" => mode = Some(ResetMode::Soft),
                "mixed" | "--mixed" => mode = Some(ResetMode::Mixed),
                "hard" | "--hard" => mode = Some(ResetMode::Hard),
                other => target = Some(other.to_string()),
            }
        }
        let id = match target {
            // A branch or tag name is as good as a hash here.
            Some(rev) => match self
                .vcs
                .run_git(
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{rev}^{{commit}}"),
                    ],
                    false,
                )
                .map(|out| out.trim().to_string())
            {
                Ok(id) if !id.is_empty() => id,
                _ => {
                    self.set_error(format!("{rev} does not name a commit"));
                    return;
                }
            },
            None => match self.action_commit() {
                Some((id, _)) => id,
                None => {
                    self.set_error(
                        "Usage: :reset [keep|hard|mixed|soft] <commit>  (or press x on a log row)",
                    );
                    return;
                }
            },
        };
        match mode {
            Some(mode) => {
                let summary = self
                    .vcs
                    .commit_message(&id)
                    .ok()
                    .and_then(|m| m.lines().next().map(str::to_string))
                    .unwrap_or_default();
                self.reset_to_commit(&id, &summary, mode);
            }
            None => self.open_reset_chooser(id),
        }
    }

    /// `:undo` with no branch move to put back: take the last commit back,
    /// keeping its changes staged.
    pub(in crate::app) fn undo_last_commit(&mut self) {
        match self.vcs.reset_to("HEAD~1", ResetMode::Soft) {
            Ok(()) => {
                self.after_head_moved();
                self.set_message("Undid the last commit; its changes are staged");
            }
            Err(e) => {
                let err = e.to_string();
                self.set_error(format!("Undo failed: {}", err.trim()));
            }
        }
    }

    /// `y` on the confirmation.
    pub fn confirm_history_action(&mut self) {
        let Some((action, return_mode)) = self.pending_history.take() else {
            self.exit_confirm_mode();
            return;
        };
        self.pending_confirm = None;
        self.input_mode = return_mode;
        match action {
            HistoryAction::Drop { id, summary } => {
                self.tracking_branch_move("drop", |app| match app.vcs.drop_commit(&id) {
                    Ok(()) => {
                        app.after_head_moved();
                        app.set_message(format!("Dropped {} \"{summary}\"", short(&id)));
                    }
                    Err(err) => app.handle_history_op_failure("drop", err),
                });
            }
        }
    }

    pub fn cancel_history_action(&mut self) {
        if let Some((_, return_mode)) = self.pending_history.take() {
            self.input_mode = return_mode;
        } else {
            self.input_mode = InputMode::Normal;
        }
        self.pending_confirm = None;
    }

    /// `t` / `T`: the command line opens with `tag ` (lightweight) or
    /// `tag -a ` (annotated) for the name; the cursor commit is remembered
    /// as the target.
    pub fn start_tag_prompt(&mut self, annotated: bool) {
        let Some((id, _)) = self.require_commit("tag") else {
            return;
        };
        self.enter_command_mode();
        self.pending_branch_start = Some(id);
        self.command_buffer = if annotated { "tag -a " } else { "tag " }.to_string();
    }

    /// `:tag [-a] <name> [commit] [-m <message>]`: a tag at the commit `t` /
    /// `T` was pressed on, the given commit, or HEAD. Plain, it is a
    /// lightweight tag (a name for the commit and nothing more). `-a` makes
    /// an annotated one, with a tagger, a date and a message: `-m` gives the
    /// message inline, and without it the composer opens for one.
    pub fn create_tag(&mut self, args: &str) {
        let pending = self.pending_branch_start.take();
        let request = match parse_tag_args(args) {
            Ok(request) => request,
            Err(problem) => {
                self.set_error(problem);
                return;
            }
        };
        let target = request
            .target
            .or(pending)
            .unwrap_or_else(|| "HEAD".to_string());
        if !request.annotated {
            match self.vcs.create_tag(&request.name, &target) {
                Ok(()) => {
                    self.after_head_moved();
                    self.set_message(format!(
                        "Tagged {} as {} (lightweight)",
                        target_label(&target),
                        request.name
                    ));
                }
                Err(e) => {
                    let err = e.to_string();
                    self.set_error(format!("Tag failed: {}", err.trim()));
                }
            }
            return;
        }
        match request.message {
            Some(message) => self.create_annotated_tag(&request.name, &target, &message),
            None => self.start_tag_composer(request.name, target),
        }
    }

    /// Open the composer for an annotated tag's message. What would make
    /// git refuse the tag is checked first, so a typed message is not lost
    /// to a name that is already taken.
    fn start_tag_composer(&mut self, name: String, target: String) {
        if let Err(problem) = self.check_new_tag(&name, &target) {
            self.set_error(problem);
            return;
        }
        let return_mode = self.history_return_mode();
        self.enter_review_comment_mode();
        self.set_message(format!(
            "Annotated tag {name} at {}: type the message, Enter / Ctrl-s tags, Esc cancels",
            target_label(&target)
        ));
        self.commit_composer = Some(CommitComposer {
            amend: false,
            reword: None,
            tag: Some(TagDraft { name, target }),
            return_mode,
            repo: std::path::PathBuf::new(),
        });
    }

    /// Why git would refuse a new tag `name` at `target`, if it would.
    fn check_new_tag(&self, name: &str, target: &str) -> std::result::Result<(), String> {
        let full = format!("refs/tags/{name}");
        if self
            .vcs
            .run_git(&["check-ref-format", &full], false)
            .is_err()
        {
            return Err(format!("{name} is not a valid tag name"));
        }
        let exists = self
            .vcs
            .run_git(&["rev-parse", "--verify", "--quiet", &full], false)
            .is_ok_and(|out| !out.trim().is_empty());
        if exists {
            return Err(format!(
                "Tag {name} already exists \u{00b7} :tag -d {name} deletes it"
            ));
        }
        let commit = format!("{target}^{{commit}}");
        let resolves = self
            .vcs
            .run_git(&["rev-parse", "--verify", "--quiet", &commit], false)
            .is_ok_and(|out| !out.trim().is_empty());
        if !resolves {
            return Err(format!("{target} does not name a commit"));
        }
        Ok(())
    }

    /// The composer's save for an annotated tag, and `:tag -a NAME -m ...`.
    pub(in crate::app) fn create_annotated_tag(&mut self, name: &str, target: &str, message: &str) {
        if message.trim().is_empty() {
            self.set_error(
                "An annotated tag needs a message \u{00b7} :tag NAME makes a lightweight one without",
            );
            return;
        }
        match self.vcs.create_annotated_tag(name, target, message) {
            Ok(()) => {
                self.after_head_moved();
                self.set_message(format!(
                    "Tagged {} as {name} (annotated)",
                    target_label(target)
                ));
            }
            Err(e) => {
                let err = e.to_string();
                self.set_error(format!("Tag failed: {}", err.trim()));
            }
        }
    }

    /// `y`: the full hash of the cursor commit to the clipboard.
    pub fn copy_cursor_commit_hash(&mut self) {
        let Some((id, _)) = self.require_commit("copy") else {
            return;
        };
        match copy_text_to_clipboard(&id) {
            Ok(_) => self.set_message(format!("Copied {id}")),
            Err(e) => self.set_error(format!("Copy failed: {e}")),
        }
    }
}
