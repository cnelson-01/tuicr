//! Amending HEAD's message from a commit review, and lightweight and
//! annotated tags, against a real repository: what ends up in git is the
//! behaviour under test.

use std::path::{Path, PathBuf};
use std::process::Command;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::history::parse_tag_args;
use crate::app::*;
use crate::config::DEFAULT_LEADER_KEY;
use crate::handler::handle_command_action;
use crate::input::Action;
use crate::input::keybindings::{map_key_to_action, map_log_pane_mode};
use crate::model::review::SessionDiffSource;
use crate::vcs::DiffWhitespaceMode;
use crate::vcs::git::{GitBackend, GitBackendPreference};

/// Two commits on `main`: "first", then "second" with a body.
struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fx = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        fx.git(&["init", "-q", "-b", "main"]);
        fx.git(&["config", "user.name", "tester"]);
        fx.git(&["config", "user.email", "tester@example.com"]);
        fx.git(&["config", "commit.gpgsign", "false"]);
        fx.git(&["config", "tag.gpgsign", "false"]);
        fx.write("a.txt", "a\n");
        fx.git(&["add", "-A"]);
        fx.git(&["commit", "-q", "-m", "first"]);
        fx.write("b.txt", "b\n");
        fx.git(&["add", "-A"]);
        fx.git(&["commit", "-q", "-m", "second", "-m", "The body."]);
        fx
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.root())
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

    fn head_message(&self) -> String {
        self.git(&["log", "-1", "--format=%B"])
    }

    /// `commit` for a lightweight tag, `tag` for an annotated one, empty
    /// when there is no such tag.
    fn tag_kind(&self, name: &str) -> String {
        let full = format!("refs/tags/{name}");
        self.git(&["for-each-ref", "--format=%(objecttype)", &full])
    }

    fn tag_message(&self, name: &str) -> String {
        let full = format!("refs/tags/{name}");
        self.git(&["for-each-ref", "--format=%(contents)", &full])
    }

    /// An app reviewing HEAD as a commit: not a working-tree review.
    fn app(&self) -> App {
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
        app
    }
}

fn message(app: &App) -> String {
    app.message
        .as_ref()
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

/// Type `cmd` on the `:` line and press Enter.
fn run(app: &mut App, cmd: &str) {
    app.enter_command_mode();
    app.command_buffer = cmd.to_string();
    handle_command_action(app, Action::SubmitInput);
}

/// Replace the composer's text and save it.
fn save(app: &mut App, text: &str) {
    assert_eq!(app.input_mode, InputMode::Comment, "{}", message(app));
    app.comment_buffer = text.to_string();
    app.comment_cursor = app.comment_buffer.len();
    app.save_comment();
}

// ── Amend ────────────────────────────────────────────────────────────────

#[test]
fn amend_from_a_commit_review_rewords_head_and_leaves_the_index_alone() {
    let fx = Fixture::new();
    fx.write("a.txt", "a staged\n");
    fx.git(&["add", "a.txt"]);
    let tree = fx.id("HEAD^{tree}");
    let parent = fx.id("HEAD~1");
    let mut app = fx.app();

    run(&mut app, "amend");

    assert_eq!(app.input_mode, InputMode::Comment, "{}", message(&app));
    assert_eq!(app.comment_buffer, "second\n\nThe body.");
    assert_eq!(app.comment_cursor, 0, "the cursor starts on the subject");
    let composer = app.commit_composer.clone().expect("composer open");
    assert_eq!(composer.reword, Some(fx.id("HEAD")));
    assert!(message(&app).contains("message only"), "{}", message(&app));

    save(&mut app, "second\n\nThe body.\n\nReviewed-by: someone");

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(
        fx.head_message(),
        "second\n\nThe body.\n\nReviewed-by: someone"
    );
    assert_eq!(fx.id("HEAD^{tree}"), tree, "the commit's content");
    assert_eq!(fx.id("HEAD~1"), parent);
    assert_eq!(
        fx.git(&["status", "--porcelain"]),
        "M  a.txt",
        "still staged"
    );
}

#[test]
fn the_leader_key_and_reword_without_a_log_take_head() {
    let fx = Fixture::new();
    let head = fx.id("HEAD");

    let mut app = fx.app();
    app.start_head_reword_composer();
    assert_eq!(app.comment_cursor, 0, "the cursor starts on the subject");
    let composer = app.commit_composer.clone().expect("composer open");
    assert_eq!(composer.reword, Some(head.clone()));
    assert_eq!(composer.return_mode, InputMode::Normal);

    let mut app = fx.app();
    run(&mut app, "reword");
    let composer = app.commit_composer.clone().expect("composer open");
    assert_eq!(composer.reword, Some(head));
}

#[test]
fn cancelling_an_amend_changes_nothing() {
    let fx = Fixture::new();
    let head = fx.id("HEAD");
    let mut app = fx.app();

    run(&mut app, "amend");
    app.comment_buffer = "something else".to_string();
    app.exit_comment_mode();

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.commit_composer.is_none());
    assert_eq!(fx.id("HEAD"), head);
}

#[test]
fn a_new_commit_still_needs_a_working_tree_review() {
    let fx = Fixture::new();
    let mut app = fx.app();

    run(&mut app, "commit");

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.commit_composer.is_none());
    assert!(
        message(&app).contains("needs a working-tree review"),
        "{}",
        message(&app)
    );
}

// ── Tags ─────────────────────────────────────────────────────────────────

#[test]
fn tag_makes_a_lightweight_tag() {
    let fx = Fixture::new();
    let mut app = fx.app();

    run(&mut app, "tag v1");

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(fx.tag_kind("v1"), "commit");
    assert_eq!(fx.id("v1"), fx.id("HEAD"));
    assert_eq!(message(&app), "Tagged HEAD as v1 (lightweight)");
}

#[test]
fn tag_a_asks_for_the_message_then_makes_an_annotated_tag() {
    let fx = Fixture::new();
    let mut app = fx.app();

    run(&mut app, "tag -a v2 HEAD~1");

    assert_eq!(app.input_mode, InputMode::Comment, "{}", message(&app));
    assert_eq!(app.comment_buffer, "");
    let composer = app.commit_composer.clone().expect("composer open");
    assert_eq!(
        composer.tag,
        Some(TagDraft {
            name: "v2".to_string(),
            target: "HEAD~1".to_string(),
        })
    );
    assert_eq!(fx.tag_kind("v2"), "", "nothing yet");

    save(&mut app, "Release two\n\nWith notes.");

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(fx.tag_kind("v2"), "tag");
    assert_eq!(fx.tag_message("v2"), "Release two\n\nWith notes.");
    assert_eq!(fx.id("v2^{commit}"), fx.id("HEAD~1"));
    assert_eq!(message(&app), "Tagged HEAD~1 as v2 (annotated)");
}

#[test]
fn tag_m_makes_an_annotated_tag_without_the_composer() {
    let fx = Fixture::new();
    let mut app = fx.app();

    run(&mut app, "tag v3 -m \"Release three\"");

    assert_eq!(app.input_mode, InputMode::Normal, "{}", message(&app));
    assert!(app.commit_composer.is_none());
    assert_eq!(fx.tag_kind("v3"), "tag");
    assert_eq!(fx.tag_message("v3"), "Release three");
    assert_eq!(fx.id("v3^{commit}"), fx.id("HEAD"));
}

#[test]
fn the_commit_the_key_was_pressed_on_is_the_target() {
    let fx = Fixture::new();
    let first = fx.id("HEAD~1");
    let mut app = fx.app();

    // What `T` on a log row leaves behind: the command line, pre-filled,
    // and the row's commit.
    app.enter_command_mode();
    app.pending_branch_start = Some(first.clone());
    app.command_buffer = "tag -a v4".to_string();
    handle_command_action(&mut app, Action::SubmitInput);
    save(&mut app, "Four");

    assert_eq!(fx.tag_kind("v4"), "tag");
    assert_eq!(fx.id("v4^{commit}"), first);
    assert_eq!(
        message(&app),
        format!("Tagged {} as v4 (annotated)", &first[..7])
    );
}

#[test]
fn a_cancelled_tag_prompt_does_not_aim_the_next_tag() {
    let fx = Fixture::new();
    let mut app = fx.app();

    app.enter_command_mode();
    app.pending_branch_start = Some(fx.id("HEAD~1"));
    app.command_buffer = "tag ".to_string();
    handle_command_action(&mut app, Action::ExitMode);
    run(&mut app, "tag later");

    assert_eq!(fx.id("later"), fx.id("HEAD"));
}

#[test]
fn an_annotated_tag_git_would_refuse_is_refused_before_the_message() {
    let fx = Fixture::new();
    fx.git(&["tag", "taken"]);
    let mut app = fx.app();

    for (cmd, problem) in [
        ("tag -a taken", "already exists"),
        ("tag -a v5 nosuchrev", "does not name a commit"),
        ("tag -a bad..name", "not a valid tag name"),
    ] {
        run(&mut app, cmd);
        assert_eq!(app.input_mode, InputMode::Normal, "{cmd}");
        assert!(app.commit_composer.is_none(), "{cmd}");
        assert!(message(&app).contains(problem), "{cmd}: {}", message(&app));
    }
    assert_eq!(fx.tag_kind("taken"), "commit", "left as it was");
    assert_eq!(fx.tag_kind("v5"), "");
}

#[test]
fn an_empty_message_makes_no_tag() {
    let fx = Fixture::new();
    let mut app = fx.app();

    run(&mut app, "tag -a v6");
    save(&mut app, "   ");

    assert_eq!(fx.tag_kind("v6"), "");
    assert!(
        message(&app).contains("needs a message"),
        "{}",
        message(&app)
    );
}

#[test]
fn tag_arguments_parse_like_gits() {
    let request = parse_tag_args("v1").expect("name only");
    assert_eq!(request.name, "v1");
    assert_eq!(request.target, None);
    assert!(!request.annotated);
    assert_eq!(request.message, None);

    let request = parse_tag_args("  -a v1  abc1234 ").expect("annotated at a commit");
    assert!(request.annotated);
    assert_eq!(request.target.as_deref(), Some("abc1234"));
    assert_eq!(request.message, None);

    // `-m` takes the rest of the line, implies `-a`, and may come first.
    let request = parse_tag_args("v1 main -m Release one, at last").expect("inline message");
    assert!(request.annotated);
    assert_eq!(request.target.as_deref(), Some("main"));
    assert_eq!(request.message.as_deref(), Some("Release one, at last"));

    let request = parse_tag_args("--annotate v1 --message 'quoted'").expect("long options");
    assert_eq!(request.message.as_deref(), Some("quoted"));

    // A bare `-m` still asks for the message in the composer.
    let request = parse_tag_args("v1 -m").expect("bare -m");
    assert!(request.annotated);
    assert_eq!(request.message, None);

    assert!(parse_tag_args("").is_err());
    assert!(parse_tag_args("-a").is_err());
    assert!(parse_tag_args("v1 main extra").is_err());
    assert!(parse_tag_args("-f v1").unwrap_err().contains("-f"));
}

#[test]
fn shift_t_is_the_annotated_tag_in_the_log_and_the_selector() {
    let shift_t = KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT);
    let t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);

    assert_eq!(
        map_log_pane_mode(shift_t, DEFAULT_LEADER_KEY, false),
        Action::SelectorTagAnnotated
    );
    assert_eq!(
        map_key_to_action(shift_t, InputMode::CommitSelect, DEFAULT_LEADER_KEY),
        Action::SelectorTagAnnotated
    );
    assert_eq!(
        map_log_pane_mode(t, DEFAULT_LEADER_KEY, false),
        Action::SelectorTag
    );
}
