//! The code view (`<leader>v`) against a real repository: what git says
//! about a file (its lines, who changed them, its history across a rename)
//! is the behaviour under test, so nothing here is scripted.

use std::path::{Path, PathBuf};
use std::process::Command;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::*;
use crate::handler::{
    handle_code_view_action, handle_command_action, handle_find_results_action,
    handle_search_action,
};
use crate::input::keybindings::map_code_view_mode;
use crate::input::{Action, CodeKey};
use crate::model::LineSide;
use crate::model::review::SessionDiffSource;
use crate::vcs::DiffWhitespaceMode;
use crate::vcs::git::file_view::LineMark;
use crate::vcs::git::{GitBackend, GitBackendPreference};

const LIB: &str = "src/lib.rs";
const GUIDE: &str = "docs/guide.md";

/// Three commits by three people:
///
/// 1. Ada, 2024-01-10, "add the library": `src/lib.rs` (one..five),
///    `docs/old.md`, `README.md`
/// 2. Bob, 2024-03-05, "shout two": line 2 of `src/lib.rs` becomes `TWO`,
///    `docs/old.md` is renamed to `docs/guide.md`
/// 3. Cy, 2024-06-20, "add six": `six` appended to `src/lib.rs`, a line
///    appended to `docs/guide.md`
pub(super) struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let fx = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        fx.git(&["init", "-q", "-b", "main"]);
        fx.git(&["config", "user.name", "tester"]);
        fx.git(&["config", "user.email", "tester@example.com"]);
        fx.git(&["config", "commit.gpgsign", "false"]);

        fx.write(LIB, "one\ntwo\nthree\nfour\nfive\n");
        fx.write("docs/old.md", "guide\nsecond\nthird\nfourth\n");
        fx.write("README.md", "readme\n");
        fx.commit("Ada", "2024-01-10T10:00:00Z", "add the library");

        fx.write(LIB, "one\nTWO\nthree\nfour\nfive\n");
        fx.git(&["mv", "docs/old.md", GUIDE]);
        fx.commit("Bob", "2024-03-05T10:00:00Z", "shout two");

        fx.write(LIB, "one\nTWO\nthree\nfour\nfive\nsix\n");
        fx.write(GUIDE, "guide\nsecond\nthird\nfourth\nfifth\n");
        fx.commit("Cy", "2024-06-20T10:00:00Z", "add six");
        fx
    }

    pub(super) fn root(&self) -> &Path {
        self.dir.path()
    }

    pub(super) fn git(&self, args: &[&str]) -> String {
        self.git_as(args, &[])
    }

    fn git_as(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let output = Command::new("git")
            .current_dir(self.root())
            .args(args)
            .envs(env.iter().copied())
            .output()
            .expect("failed to run git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub(super) fn commit(&self, author: &str, date: &str, message: &str) {
        self.git(&["add", "-A"]);
        self.git_as(
            &["commit", "-q", "-m", message],
            &[
                ("GIT_AUTHOR_NAME", author),
                ("GIT_AUTHOR_EMAIL", "author@example.com"),
                ("GIT_AUTHOR_DATE", date),
                ("GIT_COMMITTER_NAME", author),
                ("GIT_COMMITTER_EMAIL", "author@example.com"),
                ("GIT_COMMITTER_DATE", date),
            ],
        );
    }

    pub(super) fn write(&self, name: &str, content: &str) {
        let path = self.root().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        std::fs::write(path, content).expect("write");
    }

    pub(super) fn id(&self, rev: &str) -> String {
        self.git(&["rev-parse", rev])
    }

    /// An app on this repository with no review loaded yet.
    pub(super) fn bare_app(&self) -> App {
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
            SessionDiffSource::WorkingTree,
        );
        let mut app = App::build(
            Box::new(backend),
            vcs_info,
            Theme::dark(),
            None,
            false,
            Vec::new(),
            session,
            DiffSource::WorkingTree,
            InputMode::Normal,
            Vec::new(),
            None,
            None,
        )
        .expect("failed to build test app");
        app.vcs_open_options.root = Some(PathBuf::from(self.root()));
        app
    }

    /// An app reviewing what the working tree changes.
    pub(super) fn app_on_the_working_tree(&self) -> App {
        let mut app = self.bare_app();
        app.reload_diff_files().expect("load the working tree");
        app
    }

    /// An app reviewing the newest commit ("add six"), with the review's
    /// cursor in `path`.
    fn app_on_the_newest_commit(&self, path: &str) -> App {
        let mut app = self.bare_app();
        app.open_revision_range("HEAD").expect("load HEAD");
        assert_eq!(
            app.diff_source,
            DiffSource::CommitRange(vec![self.id("HEAD")])
        );
        let idx = app
            .diff_files
            .iter()
            .position(|f| f.display_path() == Path::new(path))
            .expect("the commit changes the file");
        app.jump_to_file(idx);
        app
    }

    /// A working-tree review with line 4 of `src/lib.rs` edited and not
    /// committed, the review's cursor on that line.
    fn app_with_an_edit(&self) -> App {
        self.write(LIB, "one\nTWO\nthree\nFOUR\nfive\nsix\n");
        let mut app = self.app_on_the_working_tree();
        app.go_to_source_line(4, LineSide::New);
        app
    }
}

pub(super) fn message(app: &App) -> String {
    app.message
        .as_ref()
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

fn view(app: &App) -> &CodeView {
    app.code_view.as_deref().expect("the code view is open")
}

pub(super) fn doc(app: &App) -> &CodeDoc {
    view(app).doc.as_ref().expect("a file is shown")
}

/// The line the editor's cursor is on, 1-based, with its text.
fn cursor_line(app: &App) -> (usize, String) {
    let doc = doc(app);
    (doc.cursor + 1, doc.lines[doc.cursor].clone())
}

pub(super) fn open(app: &mut App) {
    app.open_code_view(false);
    app.code_view_settle();
}

pub(super) fn go_to(app: &mut App, line: usize) {
    app.code_view_goto_line(line);
    app.code_view_settle();
}

pub(super) fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| crate::ui::render(frame, app))
        .expect("draw frame");
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect()
}

fn row_with<'a>(rows: &'a [String], text: &str) -> &'a str {
    rows.iter()
        .find(|row| row.contains(text))
        .unwrap_or_else(|| panic!("no row shows {text:?} in:\n{}", rows.join("\n")))
}

// ── Opening ──────────────────────────────────────────────────────────────

#[test]
fn it_opens_on_the_file_and_line_under_the_reviews_cursor() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();

    open(&mut app);

    assert_eq!(app.input_mode, InputMode::CodeView);
    let cv = view(&app);
    assert_eq!(cv.current.as_deref(), Some(Path::new(LIB)));
    assert_eq!(cv.focus, CodeFocus::Code);
    assert_eq!(
        cv.base, None,
        "a working-tree review reads the working tree"
    );
    assert_eq!(
        doc(&app).lines,
        ["one", "TWO", "three", "FOUR", "five", "six"]
    );
    assert_eq!(cursor_line(&app), (4, "FOUR".to_string()));
}

#[test]
fn the_tree_holds_the_whole_project_and_marks_what_the_review_changes() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();

    open(&mut app);

    let cv = view(&app);
    assert_eq!(cv.tree.file_count(), 3);
    assert_eq!(cv.changed.get(Path::new(LIB)), Some(&'M'));
    assert!(!cv.changed.contains_key(Path::new(GUIDE)));
    let selected = cv.tree.selected_row().expect("a selected row");
    assert_eq!(selected.path, Path::new(LIB), "the open file is revealed");
    // Its folder was opened to reveal it; the other folder stays shut.
    let names: Vec<&str> = cv.tree.rows.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["docs", "src", "lib.rs", "README.md"]);
}

#[test]
fn lines_the_review_changes_carry_a_mark() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();

    open(&mut app);

    let marks = &doc(&app).marks;
    assert_eq!(marks.changed.get(&4), Some(&LineMark::Modified));
    assert_eq!(marks.changed.len(), 1);
}

#[test]
fn a_commit_review_reads_the_file_at_its_newest_commit() {
    let fx = Fixture::new();
    let head = fx.id("HEAD");
    // The working tree moves on; the review does not.
    fx.write(LIB, "changed later\n");
    let mut app = fx.app_on_the_newest_commit(LIB);

    open(&mut app);

    assert_eq!(view(&app).current.as_deref(), Some(Path::new(LIB)));
    assert_eq!(view(&app).base, Some(head.clone()));
    assert_eq!(doc(&app).revision, Some(head));
    assert_eq!(doc(&app).lines.len(), 6);
    assert_eq!(doc(&app).marks.changed.get(&6), Some(&LineMark::Added));
}

#[test]
fn a_repository_that_is_not_git_has_no_code_view() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    app.vcs_info.vcs_type = crate::vcs::traits::VcsType::Mercurial;

    app.open_code_view(false);

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.code_view.is_none());
    assert_eq!(message(&app), "The code view needs a Git repository");
}

// ── Blame ────────────────────────────────────────────────────────────────

#[test]
fn every_line_names_the_commit_that_last_changed_it() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();

    open(&mut app);

    let blame = view(&app).doc_blame().expect("blame is in");
    let who = |line: usize| {
        blame
            .line(line - 1)
            .map(|l| (l.author.as_str(), l.summary.as_str()))
    };
    assert_eq!(who(1), Some(("Ada", "add the library")));
    assert_eq!(who(2), Some(("Bob", "shout two")));
    assert_eq!(who(4), None, "an uncommitted line has no commit");
    assert_eq!(who(6), Some(("Cy", "add six")));
    // The newest commit is the most recent, the first the least.
    assert_eq!(blame.recency(blame.line(0).unwrap()), 0.0);
    assert_eq!(blame.recency(blame.line(5).unwrap()), 1.0);
}

#[test]
fn a_file_git_does_not_track_yet_is_all_uncommitted() {
    let fx = Fixture::new();
    fx.write("notes.txt", "a\nb\n");
    let mut app = fx.app_on_the_working_tree();
    open(&mut app);

    app.code_view_open_file(PathBuf::from("notes.txt"), None);
    app.code_view_settle();

    assert_eq!(doc(&app).lines, ["a", "b"]);
    assert_eq!(view(&app).doc_blame_status(), None, "not a failure");
    let blame = view(&app).doc_blame().expect("an answer");
    assert!(blame.line(0).is_none() && blame.line(1).is_none());
}

#[test]
fn enter_shows_the_file_as_the_lines_commit_left_it() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);

    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();

    let bob = fx.id("HEAD~1");
    assert_eq!(doc(&app).revision, Some(bob));
    assert_eq!(doc(&app).lines, ["one", "TWO", "three", "four", "five"]);
    assert_eq!(cursor_line(&app), (2, "TWO".to_string()));
    // What that commit did to the file is marked.
    assert_eq!(doc(&app).marks.changed.get(&2), Some(&LineMark::Modified));
    assert!(message(&app).contains("shout two"), "{}", message(&app));
    // The tree still names the file being read.
    assert_eq!(view(&app).current.as_deref(), Some(Path::new(LIB)));
}

#[test]
fn p_shows_the_file_before_the_lines_commit() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::BeforeChange));
    app.code_view_settle();

    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~2")));
    assert_eq!(cursor_line(&app), (2, "two".to_string()));

    // That line is as old as the file: there is nothing before it.
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::BeforeChange));
    app.code_view_settle();

    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~2")));
    assert!(
        message(&app).ends_with("is where this file begins"),
        "{}",
        message(&app)
    );
}

#[test]
fn an_uncommitted_line_has_no_commit_to_go_to() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    handle_code_view_action(&mut app, Action::SubmitInput);

    assert_eq!(doc(&app).revision, None);
    assert_eq!(message(&app), "Line 4 is not committed yet");
}

#[test]
fn a_toggles_the_blame_gutter() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    assert!(view(&app).show_blame);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::ToggleBlame));
    assert!(!view(&app).show_blame);
    let rows = screen(&mut app, 120, 30);
    assert!(!rows.iter().any(|row| row.contains("2024-03-05")));

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::ToggleBlame));
    let rows = screen(&mut app, 120, 30);
    assert!(row_with(&rows, "2024-03-05 Bob").contains("TWO"));
}

#[test]
fn o_loads_the_lines_commit_as_the_review() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::OpenCommit));

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.code_view.is_none());
    assert_eq!(
        app.diff_source,
        DiffSource::CommitRange(vec![fx.id("HEAD~1")])
    );
}

// ── Jumping back ─────────────────────────────────────────────────────────

#[test]
fn ctrl_o_returns_to_where_a_jump_started_and_ctrl_i_goes_forward_again() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);
    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();
    let bob = fx.id("HEAD~1");
    assert_eq!(doc(&app).revision, Some(bob.clone()));

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    app.code_view_settle();
    assert_eq!(doc(&app).revision, None);
    assert_eq!(cursor_line(&app), (2, "TWO".to_string()));

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Forward));
    app.code_view_settle();
    assert_eq!(doc(&app).revision, Some(bob));

    // Back twice: the line the view was opened on.
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    app.code_view_settle();
    assert_eq!(cursor_line(&app), (4, "FOUR".to_string()));

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    assert_eq!(message(&app), "At the oldest place in the jump list");
}

#[test]
fn a_new_jump_drops_the_places_ahead() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 1);
    go_to(&mut app, 6);
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    assert_eq!(cursor_line(&app).0, 1);

    go_to(&mut app, 3);
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Forward));

    assert_eq!(cursor_line(&app).0, 3, "line 6 is no longer ahead");
    assert_eq!(message(&app), "At the newest place in the jump list");
}

#[test]
fn opening_another_file_is_a_jump() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    app.code_view_open_file(PathBuf::from(GUIDE), Some(2));
    app.code_view_settle();
    assert_eq!(view(&app).current.as_deref(), Some(Path::new(GUIDE)));
    assert_eq!(cursor_line(&app), (3, "third".to_string()));

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    app.code_view_settle();

    assert_eq!(view(&app).current.as_deref(), Some(Path::new(LIB)));
    assert_eq!(cursor_line(&app), (4, "FOUR".to_string()));
}

#[test]
fn w_returns_to_the_reviews_revision() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);
    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();
    assert!(!view(&app).at_base());

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::ShowBase));
    app.code_view_settle();

    assert!(view(&app).at_base());
    assert_eq!(doc(&app).lines.len(), 6);
}

// ── Back to the review ───────────────────────────────────────────────────

#[test]
fn q_leaves_the_review_where_it_was() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    let before = app.diff_state.cursor_line;
    open(&mut app);
    go_to(&mut app, 6);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Close));

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.code_view.is_none());
    assert_eq!(app.diff_state.cursor_line, before);
}

#[test]
fn leader_v_takes_the_code_views_line_back_to_the_review() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 6);

    app.toggle_code_view();

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(app.focused_panel, FocusedPanel::Diff);
    // Opening again reads the review's cursor: it is on line 6 now.
    open(&mut app);
    assert_eq!(cursor_line(&app), (6, "six".to_string()));
}

#[test]
fn escape_steps_out_a_layer_at_a_time() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    handle_code_view_action(&mut app, Action::ToggleFocusReverse);
    assert_eq!(view(&app).focus, CodeFocus::Tree);

    handle_code_view_action(&mut app, Action::ExitMode);
    assert_eq!(view(&app).focus, CodeFocus::Code);
    assert_eq!(app.input_mode, InputMode::CodeView);

    handle_code_view_action(&mut app, Action::ExitMode);
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.code_view.is_none());
}

#[test]
fn the_view_does_not_outlive_its_mode() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    // Something else sent the keys back to the review.
    app.input_mode = InputMode::Normal;
    app.poll_code_view();

    assert!(app.code_view.is_none());
}

// ── History ──────────────────────────────────────────────────────────────

/// From a review of the newest commit with the cursor in the guide: the
/// code view with the guide's history, the keys in the history.
fn open_guide_history(app: &mut App) {
    open(app);
    assert_eq!(view(app).current.as_deref(), Some(Path::new(GUIDE)));
    handle_code_view_action(app, Action::CodeView(CodeKey::History));
    app.code_view_settle();
}

#[test]
fn history_follows_the_file_across_its_rename() {
    let fx = Fixture::new();
    let mut app = fx.app_on_the_newest_commit(GUIDE);

    open_guide_history(&mut app);

    let history = &view(&app).history;
    assert!(history.open);
    assert_eq!(view(&app).focus, CodeFocus::History);
    let rows: Vec<(&str, char, &Path)> = history
        .rows
        .iter()
        .map(|row| (row.summary.as_str(), row.status, row.path.as_path()))
        .collect();
    assert_eq!(
        rows,
        [
            ("add six", 'M', Path::new(GUIDE)),
            ("shout two", 'R', Path::new(GUIDE)),
            ("add the library", 'A', Path::new("docs/old.md")),
        ]
    );
    assert_eq!(
        history.rows[1].renamed_from.as_deref(),
        Some(Path::new("docs/old.md"))
    );
    assert_eq!(history.rows[0].author, "Cy");
}

#[test]
fn moving_in_the_history_shows_the_file_as_each_commit_left_it() {
    let fx = Fixture::new();
    let mut app = fx.app_on_the_newest_commit(GUIDE);
    open_guide_history(&mut app);

    handle_code_view_action(&mut app, Action::CursorDown(2));
    app.code_view_settle();

    // The first commit knew the file under its old name.
    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~2")));
    assert_eq!(doc(&app).path, Path::new("docs/old.md"));
    assert_eq!(doc(&app).lines, ["guide", "second", "third", "fourth"]);
    assert_eq!(doc(&app).marks.changed.len(), 4, "it added every line");
    // The tree and the history stay with the file as it is named now.
    assert_eq!(view(&app).current.as_deref(), Some(Path::new(GUIDE)));
    assert_eq!(view(&app).history.rows.len(), 3);
}

#[test]
fn a_rename_is_not_shown_as_a_whole_new_file() {
    let fx = Fixture::new();
    let mut app = fx.app_on_the_newest_commit(GUIDE);
    open_guide_history(&mut app);

    handle_code_view_action(&mut app, Action::CursorDown(1));
    app.code_view_settle();

    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~1")));
    assert_eq!(doc(&app).path, Path::new(GUIDE));
    assert!(doc(&app).marks.is_empty(), "the commit only moved it");
}

#[test]
fn enter_keeps_a_revision_and_ctrl_o_returns_to_before_the_history() {
    let fx = Fixture::new();
    let head = fx.id("HEAD");
    let mut app = fx.app_on_the_newest_commit(GUIDE);
    open_guide_history(&mut app);
    handle_code_view_action(&mut app, Action::CursorDown(1));
    app.code_view_settle();
    handle_code_view_action(&mut app, Action::CursorDown(1));
    app.code_view_settle();

    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();

    assert_eq!(view(&app).focus, CodeFocus::Code);
    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~2")));

    // One step back, however many revisions were looked at on the way.
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    app.code_view_settle();

    assert_eq!(doc(&app).revision, Some(head));
    assert_eq!(doc(&app).path, Path::new(GUIDE));
}

#[test]
fn the_history_marks_the_revision_on_screen() {
    let fx = Fixture::new();
    let mut app = fx.app_on_the_newest_commit(GUIDE);
    open_guide_history(&mut app);
    handle_code_view_action(&mut app, Action::CursorDown(1));
    app.code_view_settle();

    let rows = screen(&mut app, 120, 30);

    // The file's title names the revision too; the panel is below it.
    let top = rows
        .iter()
        .position(|row| row.contains("History"))
        .expect("the history panel");
    assert!(rows[top].contains("3 commits"), "{}", rows[top]);
    let panel = &rows[top + 1..];
    let shown = row_with(panel, "shout two");
    assert!(shown.contains('\u{25cf}'), "{shown}");
    assert!(
        shown.contains("2024-03-05") && shown.contains("Bob"),
        "{shown}"
    );
    assert!(!row_with(panel, "add the library").contains('\u{25cf}'));
}

#[test]
fn leader_h_opens_the_view_with_the_history() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();

    app.show_code_view_history();
    app.code_view_settle();

    assert_eq!(app.input_mode, InputMode::CodeView);
    let history = &view(&app).history;
    assert!(history.open);
    assert_eq!(history.of.as_deref(), Some(Path::new(LIB)));
    assert_eq!(history.rows.len(), 3);
}

// ── Finding things ───────────────────────────────────────────────────────

#[test]
fn a_number_on_the_command_line_is_a_line() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    app.enter_command_mode();
    app.command_buffer = "6".to_string();
    handle_command_action(&mut app, Action::SubmitInput);

    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(cursor_line(&app), (6, "six".to_string()));
}

#[test]
fn q_on_the_command_line_closes_the_view_not_tuicr() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    app.enter_command_mode();
    app.command_buffer = "q".to_string();
    handle_command_action(&mut app, Action::SubmitInput);

    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.code_view.is_none());
    assert!(!app.should_quit);
}

#[test]
fn search_finds_the_next_match_and_wraps() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 1);

    app.enter_search_mode();
    app.search_buffer = "t".to_string();
    handle_search_action(&mut app, Action::SubmitInput);

    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(cursor_line(&app), (2, "TWO".to_string()), "case is ignored");

    handle_code_view_action(&mut app, Action::NextChange);
    assert_eq!(cursor_line(&app).0, 3);
    handle_code_view_action(&mut app, Action::NextChange);
    assert_eq!(cursor_line(&app).0, 2);
    assert_eq!(message(&app), "Search wrapped to the top");

    handle_code_view_action(&mut app, Action::PrevChange);
    assert_eq!(cursor_line(&app).0, 3);

    // Esc drops the search before it leaves the view.
    handle_code_view_action(&mut app, Action::ExitMode);
    assert!(view(&app).search.is_none());
    assert_eq!(app.input_mode, InputMode::CodeView);
}

#[test]
fn go_to_file_opens_the_best_match() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::GoToFile));
    assert!(app.code_view_filter_editing());
    for c in "gde".chars() {
        handle_code_view_action(&mut app, Action::InsertChar(c));
    }
    let listed: Vec<&Path> = view(&app)
        .tree
        .rows
        .iter()
        .map(|r| r.path.as_path())
        .collect();
    assert_eq!(listed, [Path::new(GUIDE)], "letters in order are enough");
    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();

    assert!(!app.code_view_filter_editing());
    assert_eq!(view(&app).current.as_deref(), Some(Path::new(GUIDE)));
    assert_eq!(view(&app).focus, CodeFocus::Code);
    assert!(view(&app).tree.filter.is_empty());
}

#[test]
fn a_cancelled_go_to_file_gives_the_keys_back() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    handle_code_view_action(&mut app, Action::CodeView(CodeKey::GoToFile));
    handle_code_view_action(&mut app, Action::InsertChar('z'));
    handle_code_view_action(&mut app, Action::ExitMode);

    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(view(&app).focus, CodeFocus::Code);
    assert_eq!(view(&app).current.as_deref(), Some(Path::new(LIB)));
    assert_eq!(view(&app).tree.file_count(), 3);
}

#[test]
fn the_tree_opens_files_and_folds_folders() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    handle_code_view_action(&mut app, Action::ToggleFocusReverse);
    assert_eq!(view(&app).focus, CodeFocus::Tree);

    // Up from src/lib.rs to src, and close it.
    handle_code_view_action(&mut app, Action::CursorUp(1));
    handle_code_view_action(&mut app, Action::SubmitInput);
    let names: Vec<&str> = view(&app)
        .tree
        .rows
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(names, ["docs", "src", "README.md"]);

    // Down to README.md and open it.
    handle_code_view_action(&mut app, Action::CursorDown(1));
    handle_code_view_action(&mut app, Action::SubmitInput);
    app.code_view_settle();

    assert_eq!(view(&app).current.as_deref(), Some(Path::new("README.md")));
    assert_eq!(doc(&app).lines, ["readme"]);
    assert_eq!(view(&app).focus, CodeFocus::Code);
}

#[test]
fn brackets_step_through_the_changed_blocks() {
    let fx = Fixture::new();
    fx.write(LIB, "ONE\nTWO\nthree\nFOUR\nfive\nsix\n");
    let mut app = fx.app_on_the_working_tree();
    open(&mut app);
    go_to(&mut app, 2);

    handle_code_view_action(&mut app, Action::NextHunk);
    assert_eq!(cursor_line(&app).0, 4);
    handle_code_view_action(&mut app, Action::NextHunk);
    assert_eq!(message(&app), "No more changes below");
    handle_code_view_action(&mut app, Action::PrevHunk);
    assert_eq!(cursor_line(&app).0, 1);
}

// ── What is drawn ────────────────────────────────────────────────────────

#[test]
fn the_view_draws_the_tree_the_blame_and_the_file() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    let rows = screen(&mut app, 120, 30);

    assert!(
        row_with(&rows, "Project").contains("3 files"),
        "{}",
        rows[1]
    );
    assert!(row_with(&rows, "src/lib.rs").contains("working tree"));
    // The tree's row and the file's row share a screen line.
    assert!(row_with(&rows, "lib.rs M").contains('\u{2502}'));
    assert!(row_with(&rows, "2024-01-10 Ada").contains("1 one"));
    assert!(row_with(&rows, "2024-03-05 Bob").contains("2 TWO"));
    let edited = row_with(&rows, "4 FOUR");
    assert!(edited.contains("not committed"), "{edited}");
    assert!(edited.contains('\u{258e}'), "the change bar: {edited}");
    assert!(row_with(&rows, "2024-06-20 Cy").contains("6 six"));
    assert!(
        rows.iter().any(|row| row.contains(" CODE ")),
        "the mode label"
    );
    assert!(row_with(&rows, "Ln 4/6").contains("This line is not committed yet"));
}

/// The background of the first cell of `text` on screen.
fn bg_of(app: &mut App, text: &str) -> ratatui::style::Color {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    terminal
        .draw(|frame| crate::ui::render(frame, app))
        .expect("draw frame");
    let buffer = terminal.backend().buffer().clone();
    for y in 0..buffer.area.height {
        let row: Vec<String> = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect();
        let line = row.concat();
        if let Some(byte) = line.find(text) {
            // Cells hold one symbol each, so count symbols up to the match.
            let mut x = 0;
            let mut seen = 0;
            while seen < byte {
                seen += row[x].len();
                x += 1;
            }
            return buffer[(x as u16, y)].bg;
        }
    }
    panic!("{text:?} is not on screen");
}

#[test]
fn lines_the_review_changes_are_tinted() {
    let fx = Fixture::new();
    // `three` goes, `FOUR` is modified, `seven` is added.
    fx.write(LIB, "one\nTWO\nFOUR\nfive\nsix\nseven\n");
    let mut app = fx.app_on_the_working_tree();
    open(&mut app);
    go_to(&mut app, 1);
    let theme = app.theme.clone();

    assert_eq!(bg_of(&mut app, "FOUR"), theme.diff_mod_bg(), "modified");
    assert_eq!(bg_of(&mut app, "seven"), theme.diff_add_bg, "added");
    assert_ne!(bg_of(&mut app, "five"), theme.diff_add_bg, "unchanged");
    assert_ne!(bg_of(&mut app, "five"), theme.diff_mod_bg(), "unchanged");
    // The tint runs out to the edge, past the end of the text.
    assert_eq!(bg_of(&mut app, "seven     "), theme.diff_add_bg);
    // The blame column is left alone.
    assert_ne!(bg_of(&mut app, "not committed"), theme.diff_add_bg);

    // The cursor line keeps the cursor's colour.
    go_to(&mut app, 3);
    assert_eq!(bg_of(&mut app, "FOUR"), theme.cursor_line_bg);
}

#[test]
fn the_details_line_names_the_commit_under_the_cursor() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    go_to(&mut app, 2);

    let rows = screen(&mut app, 120, 30);

    let details = row_with(&rows, "Ln 2/6");
    assert!(details.contains("Bob"), "{details}");
    assert!(details.contains("2024-03-05"), "{details}");
    assert!(details.contains("shout two"), "{details}");
}

#[test]
fn a_narrow_window_still_draws() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    app.show_code_view_history();
    app.code_view_settle();

    for (width, height) in [(40, 10), (20, 6), (8, 3)] {
        let rows = screen(&mut app, width, height);
        assert_eq!(rows.len(), height as usize);
    }
}

// ── Mouse ────────────────────────────────────────────────────────────────

/// Where `text` is on screen: (column, row).
fn find_on_screen(rows: &[String], text: &str) -> (u16, u16) {
    let (y, row) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains(text))
        .unwrap_or_else(|| panic!("no row shows {text:?}"));
    let x = row[..row.find(text).unwrap()].chars().count();
    (x as u16, y as u16)
}

#[test]
fn a_click_in_the_tree_opens_the_file() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    let rows = screen(&mut app, 120, 30);
    let (x, y) = find_on_screen(&rows, "README.md");

    app.code_view_click(x, y);
    app.code_view_settle();

    assert_eq!(view(&app).current.as_deref(), Some(Path::new("README.md")));
    assert_eq!(doc(&app).lines, ["readme"]);
}

#[test]
fn a_click_in_the_file_places_the_cursor_without_scrolling() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    let rows = screen(&mut app, 120, 30);
    let (x, y) = find_on_screen(&rows, "6 six");

    app.code_view_click(x, y);
    let rows = screen(&mut app, 120, 30);

    assert_eq!(cursor_line(&app), (6, "six".to_string()));
    assert_eq!(doc(&app).scroll, 0);
    assert_eq!(find_on_screen(&rows, "6 six").1, y);
}

#[test]
fn a_click_in_the_history_shows_that_revision() {
    let fx = Fixture::new();
    let mut app = fx.app_on_the_newest_commit(GUIDE);
    open_guide_history(&mut app);
    let rows = screen(&mut app, 120, 30);
    // The details line names that commit too (it wrote line 1): look
    // below the panel's title.
    let top = find_on_screen(&rows, "History").1;
    let (x, below) = find_on_screen(&rows[usize::from(top) + 1..], "add the library");
    let y = top + 1 + below;

    app.code_view_click(x, y);
    app.code_view_settle();

    assert_eq!(doc(&app).revision, Some(fx.id("HEAD~2")));
    assert_eq!(view(&app).focus, CodeFocus::History);
}

// ── Keys ─────────────────────────────────────────────────────────────────

#[test]
fn the_jump_keys_have_spellings_every_terminal_can_send() {
    let key = |code, modifiers| map_code_view_mode(KeyEvent::new(code, modifiers), ';');
    let back = Action::CodeView(CodeKey::Back);
    let forward = Action::CodeView(CodeKey::Forward);

    assert_eq!(key(KeyCode::Char('o'), KeyModifiers::CONTROL), back);
    assert_eq!(key(KeyCode::Left, KeyModifiers::ALT), back);
    assert_eq!(key(KeyCode::Backspace, KeyModifiers::NONE), back);
    // A multiplexer may keep Ctrl-o and the Alt arrows for itself.
    assert_eq!(key(KeyCode::Char('<'), KeyModifiers::NONE), back);
    assert_eq!(key(KeyCode::Char('<'), KeyModifiers::SHIFT), back);
    assert_eq!(key(KeyCode::Char('>'), KeyModifiers::SHIFT), forward);
    assert_eq!(key(KeyCode::Char('i'), KeyModifiers::CONTROL), forward);
    assert_eq!(key(KeyCode::Right, KeyModifiers::ALT), forward);
    // Without the kitty protocol Ctrl-i arrives as Tab, which moves focus.
    assert_eq!(key(KeyCode::Tab, KeyModifiers::NONE), Action::ToggleFocus);
    assert_eq!(
        key(KeyCode::Char('q'), KeyModifiers::NONE),
        Action::CodeView(CodeKey::Close)
    );
    assert_eq!(key(KeyCode::Esc, KeyModifiers::NONE), Action::ExitMode);
    assert_eq!(
        key(KeyCode::Char(';'), KeyModifiers::NONE),
        Action::PendingLeaderCommand
    );
}

// ── Find in files ────────────────────────────────────────────────────────

/// Let the search worker finish and its hits land.
fn wait_for_find(app: &mut App) {
    let started = std::time::Instant::now();
    while app.find_job.is_some() {
        app.poll_find();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the search did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `:find <query>` typed in whatever mode the app is in.
fn find(app: &mut App, query: &str) {
    app.enter_command_mode();
    app.command_buffer = format!("find {query}");
    handle_command_action(app, Action::SubmitInput);
}

fn hits(app: &App) -> Vec<(String, u32)> {
    app.find
        .hits
        .iter()
        .map(|hit| (hit.path.display().to_string(), hit.line))
        .collect()
}

#[test]
fn find_from_the_code_view_opens_hits_there_and_steps_across_files() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);

    // when a search starts from the code view
    find(&mut app, "th");
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert!(
        app.code_view_active(),
        "the code view stays behind the list"
    );
    wait_for_find(&mut app);

    // then the hits are sorted by file and line, and drawn over the view
    assert_eq!(
        hits(&app),
        vec![
            (GUIDE.to_string(), 3),
            (GUIDE.to_string(), 4),
            (GUIDE.to_string(), 5),
            (LIB.to_string(), 3),
        ]
    );
    let rows = screen(&mut app, 120, 30);
    row_with(&rows, "Find \u{00b7} \"th\" \u{00b7} 4 hits");

    // Enter opens the hit in the code view, with the text as its search
    handle_find_results_action(&mut app, Action::SubmitInput);
    app.code_view_settle();
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(doc(&app).path, PathBuf::from(GUIDE));
    assert_eq!(cursor_line(&app), (3, "third".to_string()));
    handle_code_view_action(&mut app, Action::NextChange);
    assert_eq!(
        cursor_line(&app),
        (4, "fourth".to_string()),
        "n goes to the next match"
    );

    // and stepping moves through the hits, into the next file
    app.find_step(true);
    app.find_step(true);
    assert_eq!(cursor_line(&app).0, 5);
    app.find_step(true);
    app.code_view_settle();
    assert_eq!(doc(&app).path, PathBuf::from(LIB));
    assert_eq!(cursor_line(&app), (3, "three".to_string()));
    assert_eq!(message(&app), "Match 4/4 \u{00b7} src/lib.rs:3");
    app.find_step(true);
    assert_eq!(doc(&app).path, PathBuf::from(GUIDE));
    assert!(message(&app).contains("wrapped to the first"));

    // Ctrl-o goes back through the hits visited
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Back));
    assert_eq!(doc(&app).path, PathBuf::from(LIB));

    // <leader>F brings the list back on the hit last opened, and Esc
    // returns to the code view
    app.reopen_find_results();
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.selected, 0);
    handle_find_results_action(&mut app, Action::ExitMode);
    assert_eq!(app.input_mode, InputMode::CodeView);
}

#[test]
fn stepping_from_the_review_opens_files_it_does_not_have_in_the_code_view() {
    // given a review of src/lib.rs only, and hits in two files
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    find(&mut app, "fi");
    wait_for_find(&mut app);
    assert_eq!(
        hits(&app),
        vec![(GUIDE.to_string(), 5), (LIB.to_string(), 5)]
    );
    handle_find_results_action(&mut app, Action::ExitMode);
    assert_eq!(app.input_mode, InputMode::Normal);

    // when stepping: the guide is not in the review, so the code view opens
    app.find_step(true);
    assert_eq!(app.input_mode, InputMode::CodeView);
    app.code_view_settle();
    assert_eq!(doc(&app).path, PathBuf::from(GUIDE));
    assert_eq!(cursor_line(&app), (5, "fifth".to_string()));
    assert_eq!(app.take_pending_editor_target(), None, "no editor per step");

    // and the next step stays in it
    app.find_step(true);
    app.code_view_settle();
    assert_eq!(doc(&app).path, PathBuf::from(LIB));
    assert_eq!(cursor_line(&app), (5, "five".to_string()));
}

#[test]
fn a_repeated_search_shows_the_last_results_at_once_and_updates_them() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    find(&mut app, "five");
    wait_for_find(&mut app);
    assert_eq!(hits(&app), vec![(LIB.to_string(), 5)]);
    handle_find_results_action(&mut app, Action::ExitMode);

    // when a file changes and the same search runs again
    fx.write(GUIDE, "guide\nfive here\n");
    find(&mut app, "five");

    // then the kept results are on screen before the search has read
    // anything, and the search is still running behind them
    assert_eq!(hits(&app), vec![(LIB.to_string(), 5)]);
    assert!(app.find.searching);

    // and they are replaced once it finishes
    wait_for_find(&mut app);
    assert_eq!(
        hits(&app),
        vec![(GUIDE.to_string(), 2), (LIB.to_string(), 5)]
    );
    assert!(!app.find.searching);
    assert!(message(&app).starts_with("Results updated"));
}

#[test]
fn a_search_with_no_hits_goes_back_and_says_so() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    open(&mut app);
    find(&mut app, "nothing-matches-this");
    assert_eq!(app.input_mode, InputMode::FindResults);
    wait_for_find(&mut app);
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(message(&app), "No matches for \"nothing-matches-this\"");
}

#[test]
fn the_results_show_the_selected_hit_in_its_file_beside_the_list() {
    let fx = Fixture::new();
    let mut app = fx.app_with_an_edit();
    find(&mut app, "th");
    wait_for_find(&mut app);

    // a wide window: the list, and the first hit's file around its line
    let rows = screen(&mut app, 140, 20);
    row_with(&rows, "docs/guide.md:3 ");
    row_with(&rows, " 3 third");
    row_with(&rows, "\u{25b8} docs/guide.md:3:");
    row_with(&rows, " 2 second");
    row_with(&rows, " 5 fifth");

    // moving the selection moves the preview, into the next file too
    app.find_select_last();
    let rows = screen(&mut app, 140, 20);
    row_with(&rows, "src/lib.rs:3 ");
    row_with(&rows, " 2 TWO");
    row_with(&rows, " 4 FOUR");

    // too narrow for both: the list alone
    let rows = screen(&mut app, 100, 20);
    assert!(
        !rows.iter().any(|row| row.contains(" 2 TWO")),
        "no preview in:\n{}",
        rows.join("\n")
    );
}

#[test]
fn the_preview_has_a_cursor_and_star_finds_the_word_under_it_everywhere() {
    let fx = Fixture::new();
    fx.write(
        "src/calc.rs",
        "fn area(w: u32) -> u32 {\n    scale(w) + 1\n}\nfn scale(x: u32) -> u32 { x * 2 }\n",
    );
    fx.write(
        "docs/notes.md",
        "scale but not scaled\nscale_factor\nScale\n",
    );
    let mut app = fx.app_with_an_edit();
    find(&mut app, "area");
    wait_for_find(&mut app);
    assert_eq!(hits(&app), [("src/calc.rs".to_string(), 1)]);

    // Tab puts the cursor in the preview, on the hit
    handle_find_results_action(&mut app, Action::ToggleFocus);
    assert!(app.find.preview_focus);
    screen(&mut app, 140, 20);
    // down a line, then the word there
    handle_find_results_action(&mut app, Action::CursorDown(1));
    let rows = screen(&mut app, 140, 20);
    row_with(&rows, "  2     scale(w) + 1");
    handle_find_results_action(&mut app, Action::FindWord);
    wait_for_find(&mut app);
    assert!(app.find.word);
    assert_eq!(
        hits(&app),
        [
            ("docs/notes.md".to_string(), 1),
            ("src/calc.rs".to_string(), 2),
            ("src/calc.rs".to_string(), 4),
        ],
        "whole words, case and all"
    );
    assert!(!app.find.preview_focus, "a new search starts in the list");

    // Ctrl-o goes back to the search before, on the hit it was on
    handle_find_results_action(&mut app, Action::FindBack);
    assert_eq!(app.find.query, "area");
    assert!(!app.find.word);
    wait_for_find(&mut app);
    assert_eq!(hits(&app), [("src/calc.rs".to_string(), 1)]);

    // `*` in the list takes the word at the hit
    handle_find_results_action(&mut app, Action::FindWord);
    assert_eq!(app.find.query, "area");
    assert!(app.find.word);
    wait_for_find(&mut app);

    // w / b in the preview move word by word, across lines
    handle_find_results_action(&mut app, Action::ToggleFocus);
    // area → w → u32 → u32 → scale on the next line
    for _ in 0..4 {
        handle_find_results_action(&mut app, Action::ScrollRight(1));
    }
    let cursor = app.find.cursor.expect("a cursor");
    assert_eq!((cursor.line, cursor.col), (1, 4), "on `scale` of line 2");
    handle_find_results_action(&mut app, Action::ScrollLeft(1));
    let cursor = app.find.cursor.expect("a cursor");
    assert_eq!((cursor.line, cursor.col), (0, 19), "back on the last `u32`");

    // Esc in the preview is back to the list
    handle_find_results_action(&mut app, Action::ExitMode);
    assert!(!app.find.preview_focus);
    assert_eq!(app.input_mode, InputMode::FindResults);

    // Enter in the preview opens the cursor's line, not the hit's
    handle_find_results_action(&mut app, Action::ToggleFocus);
    handle_find_results_action(&mut app, Action::CursorDown(3));
    handle_find_results_action(&mut app, Action::SubmitInput);
    // the untracked file is part of the review: the diff, at that line
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(message(&app), "src/calc.rs:4");
}

#[test]
fn leader_star_finds_a_word_of_the_diff_line_and_asks_which_when_there_are_several() {
    let fx = Fixture::new();
    fx.write(LIB, "one\nTWO\nthree\nFOUR five\nfive\nsix\n");
    let mut app = fx.app_on_the_working_tree();
    app.go_to_source_line(2, LineSide::New);
    app.find_word_under_cursor();
    assert_eq!(
        app.input_mode,
        InputMode::FindResults,
        "one word: no question"
    );
    assert_eq!(app.find.query, "TWO");
    wait_for_find(&mut app);
    app.exit_find_results();

    app.go_to_source_line(4, LineSide::New);
    app.find_word_under_cursor();
    assert_eq!(app.input_mode, InputMode::Confirm, "two words: which?");
    app.choose('2');
    assert_eq!(app.find.query, "five");
    wait_for_find(&mut app);
    assert_eq!(hits(&app), [(LIB.to_string(), 4), (LIB.to_string(), 5)]);
}

#[test]
fn leader_star_in_the_code_view_asks_over_it_and_opens_the_hits_there() {
    let fx = Fixture::new();
    fx.write(LIB, "one\nTWO\nthree\nFOUR five\nfive\nsix\n");
    let mut app = fx.app_on_the_working_tree();
    app.go_to_source_line(4, LineSide::New);
    app.open_code_view(false);
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(cursor_line(&app), (4, "FOUR five".to_string()));
    app.find_word_under_cursor();
    assert_eq!(app.input_mode, InputMode::Confirm);
    assert!(
        app.code_view_active(),
        "the code view stays behind the question"
    );
    app.choose('2');
    wait_for_find(&mut app);
    assert!(app.find.from_code_view);
    handle_find_results_action(&mut app, Action::CursorDown(1));
    handle_find_results_action(&mut app, Action::SubmitInput);
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(cursor_line(&app), (5, "five".to_string()));
}
