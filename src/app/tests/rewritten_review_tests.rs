//! A commit review follows its commits through a history rewrite: amend,
//! reword, fixup, drop and `:undo`, against a real repository.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::app::rewritten_review::{RewrittenCandidate, follow_ids, match_rewritten};
use crate::app::*;
use crate::handler::handle_command_action;
use crate::input::Action;
use crate::model::review::SessionDiffSource;
use crate::persistence::storage;
use crate::vcs::DiffWhitespaceMode;
use crate::vcs::git::{GitBackend, GitBackendPreference};

/// Session files go to a temp dir for this thread.
struct ReviewsDir {
    _dir: tempfile::TempDir,
}

impl ReviewsDir {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("reviews dir");
        storage::set_test_reviews_dir(Some(dir.path().to_path_buf()));
        Self { _dir: dir }
    }
}

impl Drop for ReviewsDir {
    fn drop(&mut self) {
        storage::set_test_reviews_dir(None);
    }
}

/// Commits on `main`, one file each, all made in the same second by the
/// same author, as a script makes them.
struct Fixture {
    dir: tempfile::TempDir,
    _reviews: ReviewsDir,
}

impl Fixture {
    fn new(subjects: &[&str]) -> Self {
        let fx = Self {
            dir: tempfile::tempdir().expect("tempdir"),
            _reviews: ReviewsDir::new(),
        };
        fx.git(&["init", "-q", "-b", "main"]);
        fx.git(&["config", "user.name", "tester"]);
        fx.git(&["config", "user.email", "tester@example.com"]);
        fx.git(&["config", "commit.gpgsign", "false"]);
        for (n, subject) in subjects.iter().enumerate() {
            fx.write(&format!("f{n}.txt"), &format!("{subject}\n"));
            fx.git(&["add", "-A"]);
            fx.git(&["commit", "-q", "-m", subject]);
        }
        fx
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.root())
            .env("GIT_AUTHOR_DATE", "2026-12-17T10:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-12-17T10:00:00Z")
            .env("GIT_EDITOR", "true")
            .args(args)
            .output()
            .expect("failed to run git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.root().join(name), content).expect("write");
    }

    fn id(&self, rev: &str) -> String {
        self.git(&["rev-parse", rev])
    }

    /// An app reviewing `revs` (oldest first), loaded as Enter on a log row
    /// loads it.
    fn app_reviewing(&self, revs: &[&str]) -> App {
        let backend = GitBackend::discover_from(
            self.root(),
            GitBackendPreference::Libgit2,
            DiffWhitespaceMode::Normal,
        )
        .expect("open the fixture");
        let vcs_info = crate::vcs::VcsBackend::info(&backend).clone();
        let session = ReviewSession::new(
            vcs_info.root_path.clone(),
            vcs_info.head_commit.clone(),
            vcs_info.branch_name.clone(),
            SessionDiffSource::CommitRange,
        );
        let head = vcs_info.head_commit.clone();
        let mut app = App::build(
            Box::new(backend),
            vcs_info,
            Theme::dark(),
            None,
            false,
            Vec::new(),
            session,
            DiffSource::CommitRange(vec![head]),
            InputMode::Normal,
            Vec::new(),
            None,
            None,
        )
        .expect("failed to build test app");
        app.vcs_open_options.root = Some(PathBuf::from(self.root()));
        let ids: Vec<String> = revs.iter().map(|rev| self.id(rev)).collect();
        let commits = app.vcs.get_commits_info(&ids).expect("commit info");
        app.load_commit_range_selection(ids, commits)
            .expect("load the review");
        app
    }
}

fn reviewed_ids(app: &App) -> Vec<String> {
    match &app.diff_source {
        DiffSource::CommitRange(ids) => ids.clone(),
        other => panic!("not a commit review: {other:?}"),
    }
}

fn commit_message_section(app: &App) -> (String, String) {
    let file = app
        .diff_files
        .iter()
        .find(|f| f.is_commit_message)
        .expect("a commit message section");
    let text = file.hunks[0]
        .lines
        .iter()
        .map(|l| l.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (file.new_path.as_ref().unwrap().display().to_string(), text)
}

fn message(app: &App) -> String {
    app.message
        .as_ref()
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

/// A comment on the review and one on the file under the cursor (the
/// commit message section, first in a one-commit review).
fn add_comments(app: &mut App, text: &str) {
    app.enter_review_comment_mode();
    app.comment_buffer = format!("{text} (review)");
    app.comment_cursor = app.comment_buffer.len();
    app.save_comment();
    assert_eq!(app.input_mode, InputMode::Normal, "{}", message(app));
    app.jump_to_file(0);
    assert!(
        app.current_file_path()
            .is_some_and(|p| p.display().to_string().starts_with("Commit Message")),
        "{:?}",
        app.current_file_path()
    );
    app.enter_comment_mode(true, None);
    app.comment_buffer = text.to_string();
    app.comment_cursor = app.comment_buffer.len();
    app.save_comment();
    assert_eq!(app.input_mode, InputMode::Normal, "{}", message(app));
}

/// The file comments on the commit message section, with their commits.
fn message_comments(session: &ReviewSession, short: &str) -> Vec<(String, Option<String>)> {
    let path = PathBuf::from(format!("Commit Message ({short})"));
    session
        .files
        .get(&path)
        .map(|file| {
            file.file_comments
                .iter()
                .map(|c| (c.content.clone(), c.commit_id.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// `:amend` from the review and save `text` as the new message.
fn amend(app: &mut App, text: &str) {
    app.enter_command_mode();
    app.command_buffer = "amend".to_string();
    handle_command_action(app, Action::SubmitInput);
    assert_eq!(app.input_mode, InputMode::Comment, "{}", message(app));
    app.comment_buffer = text.to_string();
    app.comment_cursor = app.comment_buffer.len();
    app.save_comment();
}

#[test]
fn amending_the_reviewed_commit_moves_the_review_and_its_comments() {
    let fx = Fixture::new(&["first", "second"]);
    let mut app = fx.app_reviewing(&["HEAD"]);
    // The log is open, as it is by default: its rows carry the labels.
    app.set_log_pane_visible(true);
    assert!(app.log_pane.is_some());
    let old = fx.id("HEAD");
    add_comments(&mut app, "looks fine");
    assert_eq!(
        message_comments(&app.session, &old[..7]),
        vec![("looks fine".to_string(), Some(old.clone()))]
    );
    let old_path = storage::session_path(&app.session).expect("session path");
    assert!(old_path.exists(), "the comment was saved");

    amend(&mut app, "second, reworded");

    let new = fx.id("HEAD");
    assert_ne!(new, old, "{}", message(&app));
    assert_eq!(reviewed_ids(&app), vec![new.clone()]);
    let (section, text) = commit_message_section(&app);
    assert_eq!(section, format!("Commit Message ({})", &new[..7]));
    assert_eq!(text, "second, reworded");
    assert_eq!(app.review_commits.len(), 1);
    assert_eq!(app.review_commits[0].id, new);
    let details = app.single_commit_details().unwrap_or_default();
    assert!(details.contains("main"), "the branch label came along: {details}");
    // The comment came along, tagged with the new commit, so the
    // one-commit selection still shows it.
    assert_eq!(app.session.base_commit, new);
    assert_eq!(app.session.commit_range, Some(vec![new.clone()]));
    assert_eq!(app.session.review_comments.len(), 1);
    assert_eq!(
        app.session.review_comments[0].content,
        "looks fine (review)"
    );
    let moved = vec![("looks fine".to_string(), Some(new.clone()))];
    assert_eq!(message_comments(&app.session, &new[..7]), moved);
    assert!(message_comments(&app.session, &old[..7]).is_empty());
    // And on disk: filed under the new commit, the old file gone.
    let new_path = storage::session_path(&app.session).expect("session path");
    assert_ne!(new_path, old_path);
    assert!(!old_path.exists(), "the old session file is gone");
    let saved = storage::load_session(&new_path).expect("load the moved session");
    assert_eq!(saved.base_commit, new);
    assert_eq!(saved.review_comments.len(), 1);
    assert_eq!(message_comments(&saved, &new[..7]), moved);
    assert!(message(&app).starts_with("Amend") || message(&app).starts_with("Reworded"));
}

#[test]
fn rewording_an_older_commit_carries_a_review_of_a_later_one() {
    let fx = Fixture::new(&["first", "second", "third"]);
    let mut app = fx.app_reviewing(&["HEAD"]);
    let second = fx.id("HEAD~1");

    app.reword_commit(&second, "second, reworded");

    assert_eq!(
        fx.git(&["log", "-1", "--format=%s", "HEAD~1"]),
        "second, reworded"
    );
    assert_eq!(reviewed_ids(&app), vec![fx.id("HEAD")]);
    let (section, text) = commit_message_section(&app);
    assert_eq!(section, format!("Commit Message ({})", &fx.id("HEAD")[..7]));
    assert_eq!(text, "third");
}

#[test]
fn a_reviewed_range_follows_a_reword_inside_it_in_order() {
    let fx = Fixture::new(&["first", "second", "third", "fourth"]);
    let mut app = fx.app_reviewing(&["HEAD~2", "HEAD~1", "HEAD"]);
    let first_reviewed = fx.id("HEAD~2");

    app.reword_commit(&fx.id("HEAD~1"), "third, reworded");

    assert_eq!(fx.id("HEAD~2"), first_reviewed, "older commits are kept");
    assert_eq!(
        reviewed_ids(&app),
        vec![fx.id("HEAD~2"), fx.id("HEAD~1"), fx.id("HEAD")]
    );
    let shown: Vec<String> = app.review_commits.iter().map(|c| c.id.clone()).collect();
    assert_eq!(shown, vec![fx.id("HEAD"), fx.id("HEAD~1"), fx.id("HEAD~2")]);
    assert_eq!(app.review_commits[1].summary, "third, reworded");
}

#[test]
fn folding_a_reviewed_commit_into_its_parent_leaves_the_parent() {
    let fx = Fixture::new(&["first", "second", "third"]);
    let mut app = fx.app_reviewing(&["HEAD~1", "HEAD"]);
    let third = fx.id("HEAD");

    app.tracking_branch_move("fixup", |app| {
        app.vcs.fixup_commit(&third).expect("fixup");
        app.after_head_moved();
    });

    // "third" is folded into "second": the review is that one commit, and
    // its diff has both files.
    assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "second");
    assert_eq!(reviewed_ids(&app), vec![fx.id("HEAD")]);
    assert_eq!(app.review_commits.len(), 1);
    let files: Vec<String> = app
        .diff_files
        .iter()
        .filter(|f| !f.is_commit_message)
        .map(|f| f.new_path.as_ref().unwrap().display().to_string())
        .collect();
    assert_eq!(files, vec!["f1.txt", "f2.txt"]);
}

#[test]
fn dropping_the_reviewed_commit_leaves_the_review_as_it_was() {
    let fx = Fixture::new(&["first", "second", "third"]);
    let mut app = fx.app_reviewing(&["HEAD~1"]);
    let second = fx.id("HEAD~1");

    app.tracking_branch_move("drop", |app| {
        app.vcs.drop_commit(&second).expect("drop");
        app.after_head_moved();
    });

    assert_eq!(fx.git(&["log", "-1", "--format=%s", "HEAD~1"]), "first");
    assert_eq!(reviewed_ids(&app), vec![second]);
}

#[test]
fn undoing_an_amend_takes_the_review_back() {
    let fx = Fixture::new(&["first", "second"]);
    let mut app = fx.app_reviewing(&["HEAD"]);
    let old = fx.id("HEAD");
    add_comments(&mut app, "keep me");
    amend(&mut app, "second, reworded");
    assert_ne!(reviewed_ids(&app), vec![old.clone()]);

    app.undo();

    assert_eq!(fx.id("HEAD"), old, "{}", message(&app));
    assert_eq!(reviewed_ids(&app), vec![old.clone()]);
    assert_eq!(app.session.review_comments.len(), 1);
    assert_eq!(
        message_comments(&app.session, &old[..7]),
        vec![("keep me".to_string(), Some(old.clone()))]
    );
    assert_eq!(commit_message_section(&app).1, "second");
}

#[test]
fn a_review_of_other_commits_is_left_alone() {
    let fx = Fixture::new(&["first", "second", "third"]);
    let mut app = fx.app_reviewing(&["HEAD~2"]);
    let first = fx.id("HEAD~2");

    amend(&mut app, "third, reworded");

    assert_eq!(reviewed_ids(&app), vec![first]);
}

fn candidate(id: &str, key: &str, subject: &str) -> RewrittenCandidate {
    RewrittenCandidate {
        id: id.to_string(),
        key: key.to_string(),
        subject: subject.to_string(),
    }
}

#[test]
fn commits_pair_by_author_date_then_order_then_subject() {
    // Distinct keys: matched whatever the subjects say.
    let gone = [candidate("a", "k1", "one"), candidate("b", "k2", "two")];
    let fresh = [candidate("A", "k1", "one!"), candidate("B", "k2", "two")];
    let matched = match_rewritten(&gone, &fresh);
    assert_eq!(matched.get("a").map(String::as_str), Some("A"));
    assert_eq!(matched.get("b").map(String::as_str), Some("B"));

    // One key, as many on each side: in order.
    let gone = [candidate("a", "k", "one"), candidate("b", "k", "two")];
    let fresh = [candidate("A", "k", "one"), candidate("B", "k", "TWO")];
    let matched = match_rewritten(&gone, &fresh);
    assert_eq!(matched.get("b").map(String::as_str), Some("B"));

    // One key, one dropped: by subject, and the dropped one has no match.
    let gone = [
        candidate("a", "k", "one"),
        candidate("b", "k", "two"),
        candidate("c", "k", "three"),
    ];
    let fresh = [candidate("A", "k", "one"), candidate("C", "k", "three")];
    let matched = match_rewritten(&gone, &fresh);
    assert_eq!(matched.get("a").map(String::as_str), Some("A"));
    assert_eq!(matched.get("b"), None);
    assert_eq!(matched.get("c").map(String::as_str), Some("C"));

    // Nothing with the author date: no match.
    assert!(match_rewritten(&gone, &[candidate("X", "other", "one")]).is_empty());
}

#[test]
fn followed_ids_keep_what_stayed_and_drop_what_has_no_match() {
    let ids: Vec<String> = ["k", "a", "b"].iter().map(|s| s.to_string()).collect();
    let gone = [candidate("a", "k1", "one"), candidate("b", "k2", "two")];
    // `b` was dropped, `a` reworded.
    let fresh = [candidate("A", "k1", "one!")];
    let (followed, rewritten) = follow_ids(&ids, &gone, &fresh).expect("follows");
    assert_eq!(followed, vec!["k".to_string(), "A".to_string()]);
    assert_eq!(rewritten.get("a").map(String::as_str), Some("A"));
    // Nothing reviewed was rewritten, or nothing has a match: stays.
    assert!(follow_ids(&["k".to_string()], &gone, &fresh).is_none());
    assert!(follow_ids(&["b".to_string()], &gone, &fresh).is_none());
}
