//! A commit review follows its commits through a history rewrite.
//!
//! Amending, rewording, dropping, folding and rebasing give every commit
//! from the rewritten one up new ids. A review of those commits used to keep
//! the old ids: the header, the commit message section and the diff stayed
//! on the replaced commit while the log showed the new one. After a move of
//! the current branch, each reviewed commit that left the branch is matched
//! to the commit that replaced it, and the review is reloaded on those, with
//! its comments, reviewed marks and cursor.
//!
//! The match is by author and author date, which an amend, a reword, a
//! fixup's target and a rebase all keep. Commits that share both (several
//! made in the same second) pair up in order when both sides have as many,
//! else by subject. A reviewed commit with no match was dropped or folded
//! into another: it leaves the review. When none matches (the commit was
//! dropped, or the branch was reset past it) the review stays as it was.

use std::collections::{HashMap, HashSet};

use super::*;

/// The most commits read on either side of a move. A rebase onto a busy
/// upstream brings in its new commits too; the rewritten ones are near the
/// tip, so the newest are the ones that matter.
const MAX_COMMITS_READ: &str = "5000";

/// A commit as the matching sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::app) struct RewrittenCandidate {
    pub id: String,
    /// Author email and author time: what a rewrite keeps.
    pub key: String,
    pub subject: String,
}

/// Which commit of `fresh` replaced each commit of `gone`, by id. Both
/// lists are oldest first.
pub(in crate::app) fn match_rewritten(
    gone: &[RewrittenCandidate],
    fresh: &[RewrittenCandidate],
) -> HashMap<String, String> {
    fn groups(commits: &[RewrittenCandidate]) -> HashMap<&str, Vec<&RewrittenCandidate>> {
        let mut groups: HashMap<&str, Vec<&RewrittenCandidate>> = HashMap::new();
        for commit in commits {
            groups.entry(commit.key.as_str()).or_default().push(commit);
        }
        groups
    }
    let fresh_groups = groups(fresh);
    let mut matched = HashMap::new();
    for (key, old) in groups(gone) {
        let Some(new) = fresh_groups.get(key) else {
            continue;
        };
        if old.len() == new.len() {
            // A rewrite keeps the order of what it keeps.
            for (old, new) in old.iter().zip(new) {
                matched.insert(old.id.clone(), new.id.clone());
            }
            continue;
        }
        let mut taken = HashSet::new();
        for commit in &old {
            let mut same = new
                .iter()
                .filter(|n| n.subject == commit.subject && !taken.contains(&n.id));
            if let (Some(only), None) = (same.next(), same.next()) {
                taken.insert(only.id.clone());
                matched.insert(commit.id.clone(), only.id.clone());
            }
        }
    }
    matched
}

/// The ids a review of `ids` should show once the branch moved from `from`
/// to `to`, oldest first, or `None` when it should stay as it is.
/// `rewritten` maps each replaced id to its replacement.
pub(in crate::app) fn follow_ids(
    ids: &[String],
    gone: &[RewrittenCandidate],
    fresh: &[RewrittenCandidate],
) -> Option<(Vec<String>, HashMap<String, String>)> {
    let gone_ids: HashSet<&str> = gone.iter().map(|c| c.id.as_str()).collect();
    if !ids.iter().any(|id| gone_ids.contains(id.as_str())) {
        return None;
    }
    let matched = match_rewritten(gone, fresh);
    let rewritten: HashMap<String, String> = ids
        .iter()
        .filter_map(|id| matched.get(id).map(|new| (id.clone(), new.clone())))
        .collect();
    if rewritten.is_empty() {
        return None;
    }
    // Commits still on the branch keep their place. None of them can
    // descend from a new commit (that one would then be on the old branch
    // too), so they come first, then the replacements in the new order.
    let replacements: HashSet<&str> = rewritten.values().map(String::as_str).collect();
    let followed = ids
        .iter()
        .filter(|id| !gone_ids.contains(id.as_str()))
        .cloned()
        .chain(
            fresh
                .iter()
                .filter(|c| replacements.contains(c.id.as_str()))
                .map(|c| c.id.clone()),
        )
        .collect();
    Some((followed, rewritten))
}

impl App {
    /// The branch moved from `from` to `to`: a review of commits that the
    /// move rewrote is reloaded on the commits that replaced them.
    pub(in crate::app) fn follow_rewritten_review(&mut self, from: &str, to: &str) {
        let ids = match &self.diff_source {
            DiffSource::CommitRange(ids) | DiffSource::StagedUnstagedAndCommits(ids) => ids.clone(),
            _ => return,
        };
        if from == to || ids.is_empty() {
            return;
        }
        let Some(gone) = self.rewritten_candidates(from, to) else {
            return;
        };
        let Some(fresh) = self.rewritten_candidates(to, from) else {
            return;
        };
        let Some((followed, rewritten)) = follow_ids(&ids, &gone, &fresh) else {
            return;
        };
        if let Err(e) = self.retarget_review(followed, &rewritten) {
            self.set_warning(format!(
                "The review still shows the commits from before: {e}"
            ));
        }
    }

    /// Commits reachable from `tip` and not from `not`, oldest first.
    fn rewritten_candidates(&self, tip: &str, not: &str) -> Option<Vec<RewrittenCandidate>> {
        let not = format!("^{not}");
        let out = self
            .vcs
            .run_git(
                &[
                    "log",
                    "--topo-order",
                    "--reverse",
                    "-n",
                    MAX_COMMITS_READ,
                    "--format=%H%x00%ae%x00%at%x00%s",
                    tip,
                    &not,
                    "--",
                ],
                false,
            )
            .ok()?;
        Some(
            out.lines()
                .filter_map(|line| {
                    let mut parts = line.splitn(4, '\0');
                    let id = parts.next()?.to_string();
                    let email = parts.next()?;
                    let time = parts.next()?;
                    let subject = parts.next().unwrap_or_default().to_string();
                    Some(RewrittenCandidate {
                        id,
                        key: format!("{email} {time}"),
                        subject,
                    })
                })
                .collect(),
        )
    }

    /// Show `ids` (oldest first) in place of the commits under review,
    /// keeping the review's comments, reviewed marks and cursor.
    fn retarget_review(
        &mut self,
        ids: Vec<String>,
        rewritten: &HashMap<String, String>,
    ) -> Result<()> {
        // The log's rows carry branch and tag labels, which a lookup by id
        // leaves out; the log was refreshed when HEAD moved.
        let commits: Vec<CommitInfo> = self
            .vcs
            .get_commits_info(&ids)?
            .into_iter()
            .map(|commit| {
                self.log_pane
                    .as_ref()
                    .and_then(|pane| pane.list.commits.iter().find(|row| row.id == commit.id))
                    .cloned()
                    .unwrap_or(commit)
            })
            .collect();
        // The commit message section is named after the commit's short id.
        let short_of = |list: &[CommitInfo], id: &str| {
            list.iter().find(|c| c.id == id).map(|c| c.short_id.clone())
        };
        let renamed: Vec<(PathBuf, PathBuf)> = rewritten
            .iter()
            .filter_map(|(old, new)| {
                Some((
                    commit_message_path(&short_of(&self.review_commits, old)?),
                    commit_message_path(&short_of(&commits, new)?),
                ))
            })
            .collect();
        self.move_session_to_commits(&ids, rewritten, &renamed)?;

        self.diff_source = match &self.diff_source {
            DiffSource::StagedUnstagedAndCommits(_) => {
                DiffSource::StagedUnstagedAndCommits(ids.clone())
            }
            _ => DiffSource::CommitRange(ids.clone()),
        };
        let selector_was_review = self.commit_list.len() == self.review_commits.len()
            && self
                .commit_list
                .iter()
                .zip(&self.review_commits)
                .all(|(a, b)| a.id == b.id);
        let old_count = self.review_commits.len();
        // Newest first, as the inline selector lists them.
        self.review_commits = commits.into_iter().rev().collect();
        if selector_was_review {
            self.commit_list = self.review_commits.clone();
            self.visible_commit_count = self.review_commits.len();
        }
        if self.review_commits.len() != old_count {
            self.commit_selection_range =
                Self::initial_commit_range(self.commit_selection_start, self.review_commits.len());
            self.commit_list_cursor = self
                .commit_selection_range
                .map(|(start, _)| start)
                .unwrap_or(0);
            self.commit_list_scroll_offset = 0;
        }
        self.show_commit_selector = self.review_commits.len() > 1;
        // Cached diffs belong to the old commits.
        self.range_diff_files = None;
        self.commit_diff_cache.clear();
        self.saved_inline_selection = None;
        self.commit_picks.clear();
        self.reload_diff_files()?;
        Ok(())
    }

    /// Give the session the new commits' identity: on disk the last saved
    /// copy moves to the file named for them, and in memory the session
    /// keeps what is not saved yet. Comments made on a replaced commit name
    /// its replacement. When a session for the new commits already exists
    /// the session keeps its identity, so neither file is overwritten.
    fn move_session_to_commits(
        &mut self,
        ids: &[String],
        rewritten: &HashMap<String, String>,
        renamed: &[(PathBuf, PathBuf)],
    ) -> Result<()> {
        let Some(newest) = ids.last() else {
            return Ok(());
        };
        let follow = |session: &mut ReviewSession| {
            session.base_commit = newest.clone();
            session.commit_range = Some(ids.to_vec());
            for (old, new) in renamed {
                if let Some(mut file) = session.files.remove(old) {
                    file.path = new.clone();
                    session.files.insert(new.clone(), file);
                }
            }
            let retag = |comment: &mut Comment| {
                if let Some(new) = comment.commit_id.as_ref().and_then(|id| rewritten.get(id)) {
                    comment.commit_id = Some(new.clone());
                }
            };
            session.review_comments.iter_mut().for_each(retag);
            for file in session.files.values_mut() {
                file.file_comments.iter_mut().for_each(retag);
                file.line_comments
                    .values_mut()
                    .flat_map(|comments| comments.iter_mut())
                    .for_each(retag);
            }
        };

        let mut moved = self.session.clone();
        follow(&mut moved);
        let old_path = self
            .session_path
            .clone()
            .or_else(|| crate::persistence::storage::session_path(&self.session).ok());
        let new_path = crate::persistence::storage::session_path(&moved)?;
        if old_path.as_ref() == Some(&new_path) {
            self.session = moved;
            return Ok(());
        }
        if new_path.exists() {
            // Keep both reviews: this one stays filed under the old commits.
            return Ok(());
        }

        let mut on_disk = self.persisted_session_snapshot.clone();
        follow(&mut on_disk);
        let saved_path = crate::persistence::storage::save_session(&on_disk)?;
        if let Some(old_path) = old_path.filter(|path| *path != saved_path) {
            if old_path.exists() {
                crate::persistence::storage::delete_session(&old_path)?;
            }
            if self.ephemeral_session_paths.remove(&old_path) {
                self.ephemeral_session_paths.insert(saved_path.clone());
            }
        }
        self.session = moved;
        self.session_path = Some(saved_path.clone());
        self.session_file_state = SessionFileState::from_path(&saved_path).ok();
        self.persisted_session_snapshot = on_disk;
        if let Err(e) = crate::persistence::storage::mark_session_active(&self.session, &saved_path)
        {
            self.set_warning(format!("Failed to mark active review session: {e}"));
        }
        Ok(())
    }
}

/// The diff entry the commit message is shown under.
fn commit_message_path(short_id: &str) -> PathBuf {
    PathBuf::from(format!("Commit Message ({short_id})"))
}
