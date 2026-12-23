//! Remote operations: `:fetch`, `:pull` / `:pull!`, `:push`. They talk to
//! the network, so each runs on a worker thread with its own VCS handle
//! while the status bar shows what is in flight; the main loop installs
//! the result, reopens the VCS so branch state is current, and refreshes
//! whatever is on screen. A push first sends the submodule commits the
//! branch records, and stops there if one of them does not arrive.

use std::sync::mpsc::Receiver;

use super::{App, InputMode};
use crate::error::{Result, TuicrError};
use crate::vcs::{SubmodulePush, VcsBackend};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOp {
    Fetch,
    /// `git pull --ff-only`.
    Pull,
    /// `git pull --rebase`.
    PullRebase,
    Push,
    /// `git push --force-with-lease`.
    ForcePush,
    /// `git push --tags` to the default remote.
    PushTags,
    /// Only the submodule commits HEAD records; the branch itself has
    /// nothing to push.
    PushSubmodules,
}

impl RemoteOp {
    pub(in crate::app) fn verb(self) -> &'static str {
        match self {
            Self::Fetch => "Fetching",
            Self::Pull | Self::PullRebase => "Pulling",
            Self::Push => "Pushing",
            Self::ForcePush => "Force-pushing",
            Self::PushTags => "Pushing tags",
            Self::PushSubmodules => "Pushing submodules",
        }
    }

    pub(in crate::app) fn name(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Pull => "pull",
            Self::PullRebase => "pull --rebase",
            Self::Push => "push",
            Self::ForcePush => "push --force-with-lease",
            Self::PushTags => "push --tags",
            Self::PushSubmodules => "push",
        }
    }
}

/// What the worker sends back: the operation and its summary or error.
pub struct RemoteOpAnswer {
    pub op: RemoteOp,
    pub result: Result<String>,
}

pub struct RemoteOpInFlight {
    pub op: RemoteOp,
    pub rx: Receiver<RemoteOpAnswer>,
}

/// Push `submodules`, then do `op`. Returns the summary of both.
pub(in crate::app) fn run_remote_op(
    vcs: &dyn VcsBackend,
    op: RemoteOp,
    submodules: &[SubmodulePush],
) -> Result<String> {
    let pushed = push_submodules(vcs, submodules, op)?.join(", ");
    let done = match op {
        RemoteOp::Fetch => vcs.fetch(),
        RemoteOp::Pull => vcs.pull(false),
        RemoteOp::PullRebase => vcs.pull(true),
        RemoteOp::Push => vcs.push(),
        RemoteOp::ForcePush => vcs
            .run_git(
                &["push", "--force-with-lease", "--recurse-submodules=no"],
                true,
            )
            .map(|_| {
                let branch = vcs.info().branch_name.clone().unwrap_or_default();
                format!("Force-pushed {branch} (with lease)")
            }),
        RemoteOp::PushTags => vcs
            .run_git(&["push", "--tags", "--recurse-submodules=no"], true)
            .map(|_| "Pushed tags".to_string()),
        RemoteOp::PushSubmodules => return Ok(format!("Pushed {pushed}")),
    };
    if pushed.is_empty() {
        return done;
    }
    match done {
        Ok(summary) => Ok(format!("Pushed {pushed} \u{00b7} {summary}")),
        Err(e) => Err(TuicrError::VcsCommand(format!(
            "{pushed} went out, but not {}: {}",
            branch_name(vcs),
            reason(e)
        ))),
    }
}

fn branch_name(vcs: &dyn VcsBackend) -> String {
    let branch = vcs.info().branch_name.clone();
    branch.unwrap_or_else(|| "the branch".to_string())
}

/// What git said, without the words [`TuicrError`] puts before it.
fn reason(error: TuicrError) -> String {
    match error {
        TuicrError::VcsCommand(text) => text.trim().to_string(),
        other => other.to_string(),
    }
}

/// `lib/sub (2 commits to origin/main)`.
fn describe_submodule_push(push: &SubmodulePush) -> String {
    format!(
        "{} ({} commit{} to {}/{})",
        push.path.display(),
        push.count,
        if push.count == 1 { "" } else { "s" },
        push.remote,
        push.branch
    )
}

/// Push `submodules` in order. The first one that fails ends it, with an
/// error that says which already went and that `op` was not started: the
/// superproject must not reach its remote ahead of what it points at.
fn push_submodules(
    vcs: &dyn VcsBackend,
    submodules: &[SubmodulePush],
    op: RemoteOp,
) -> Result<Vec<String>> {
    let mut pushed: Vec<String> = Vec::new();
    for submodule in submodules {
        if let Err(e) = vcs.push_submodule(submodule) {
            // Git's own words can run to several lines, so what they mean
            // for the rest of the push comes first.
            let mut text = submodule.path.display().to_string();
            if op != RemoteOp::PushSubmodules {
                text.push_str(&format!(" (so {} was not pushed)", branch_name(vcs)));
            }
            if !pushed.is_empty() {
                text.push_str(&format!(" after {} went out", pushed.join(", ")));
            }
            return Err(TuicrError::VcsCommand(format!("{text}: {}", reason(e))));
        }
        pushed.push(describe_submodule_push(submodule));
    }
    Ok(pushed)
}

impl App {
    /// Whether a remote operation is running (the status bar shows it).
    pub fn remote_op_running(&self) -> Option<RemoteOp> {
        self.remote_op.as_ref().map(|r| r.op)
    }

    /// Start `op` on a worker thread. One at a time: a second request while
    /// one is running is refused with a message, and so is one made while
    /// fetch-all has yet to finish with this repository.
    pub fn start_remote_op(&mut self, op: RemoteOp) {
        self.start_remote_op_after_submodules(op, Vec::new());
    }

    /// Start `op` once each of `submodules` is pushed, all on the one worker.
    pub(in crate::app) fn start_remote_op_after_submodules(
        &mut self,
        op: RemoteOp,
        submodules: Vec<SubmodulePush>,
    ) {
        if let Some(running) = self.remote_op_running() {
            self.set_warning(format!(
                "{} already \u{2014} wait for it to finish",
                running.verb()
            ));
            return;
        }
        // Fetch-all fetches into this repository's refs too, and two
        // writers collide over the ref locks.
        if self.fetch_all_busy_here() {
            self.set_warning("Fetch-all is still working on this repository");
            return;
        }
        // `pull --rebase` runs with `--autostash` and moves the branch:
        // note where things are, to settle it when the worker answers.
        self.remote_move_watch = (op == RemoteOp::PullRebase).then(|| self.watch_branch_move());
        let options = self.vcs_open_options.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.remote_op = Some(RemoteOpInFlight { op, rx });
        self.set_sticky_warning(format!("{}\u{2026}", op.verb()));
        std::thread::spawn(move || {
            let result = options
                .open()
                .and_then(|vcs| run_remote_op(vcs.as_ref(), op, &submodules));
            let _ = tx.send(RemoteOpAnswer { op, result });
        });
    }

    /// Main-loop tick: install a finished remote operation. Returns whether
    /// the screen changed.
    pub fn poll_remote_op(&mut self) -> bool {
        let answer = match self.remote_op.as_ref() {
            Some(running) => running.rx.try_recv().ok(),
            None => None,
        };
        let Some(answer) = answer else {
            return false;
        };
        self.remote_op = None;
        self.message = None;
        match answer.result {
            Ok(summary) => {
                // Pull and push move HEAD or the upstream; a fetch changes the
                // remote-tracking refs the log chips and picker show. Reopen
                // the VCS either way so nothing on screen is stale.
                self.after_head_moved();
                if self.input_mode == InputMode::BranchPicker {
                    self.reopen_branch_picker_in_place();
                }
                self.set_message(summary);
            }
            Err(e) => {
                let err = e.to_string();
                self.set_error(format!("{} failed: {}", answer.op.name(), err.trim()));
            }
        }
        if let Some(watch) = self.remote_move_watch.take() {
            self.settle_branch_move("pull", watch);
        }
        true
    }

    /// Refresh the branch picker's rows after a fetch without losing the
    /// filter or cursor.
    pub(in crate::app) fn reopen_branch_picker_in_place(&mut self) {
        let Ok(branches) = self.vcs.list_branches() else {
            return;
        };
        if let Some(picker) = self.branch_picker.as_mut() {
            picker.branches = branches;
            picker.picked.clear();
            let n = picker.visible().len();
            picker.cursor = picker.cursor.min(n.saturating_sub(1));
        }
    }
}
