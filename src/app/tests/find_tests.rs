//! Find-in-files results view: opening, navigation, and where Enter goes.

use crate::app::*;
use crate::model::FileStatus;
use crate::vcs::traits::VcsType;

struct DummyVcs {
    info: VcsInfo,
}

impl VcsBackend for DummyVcs {
    fn info(&self) -> &VcsInfo {
        &self.info
    }

    fn get_working_tree_diff(&self, _highlighter: &SyntaxHighlighter) -> Result<Vec<DiffFile>> {
        Err(TuicrError::NoChanges)
    }

    fn fetch_context_lines(
        &self,
        _file_path: &Path,
        _file_status: FileStatus,
        _ref_commit: Option<&str>,
        _start_line: u32,
        _end_line: u32,
    ) -> Result<Vec<DiffLine>> {
        Ok(Vec::new())
    }

    fn file_line_count(
        &self,
        _file_path: &Path,
        _file_status: FileStatus,
        _ref_commit: Option<&str>,
    ) -> Result<u32> {
        Ok(0)
    }
}

fn build_app() -> App {
    let vcs_info = VcsInfo {
        root_path: PathBuf::from("/repo"),
        head_commit: "head".to_string(),
        branch_name: Some("main".to_string()),
        vcs_type: VcsType::Git,
    };
    let session = ReviewSession::new(
        vcs_info.root_path.clone(),
        vcs_info.head_commit.clone(),
        vcs_info.branch_name.clone(),
        SessionDiffSource::WorkingTree,
    );
    App::build(
        Box::new(DummyVcs {
            info: vcs_info.clone(),
        }),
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
    .expect("failed to build test app")
}

fn hit(path: &str, line: u32) -> FindHit {
    FindHit {
        path: PathBuf::from(path),
        line,
        column: 1,
        text: format!("match on {line}"),
    }
}

#[test]
fn opening_results_enters_the_view_and_no_hits_stay_put() {
    let mut app = build_app();

    app.open_find_results("needle", Vec::new(), "rg");
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.message.is_some(), "an empty result says so");

    app.open_find_results("needle", vec![hit("a.rs", 3), hit("b.rs", 9)], "rg");
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.query, "needle");
    assert_eq!(app.find.hits.len(), 2);
    assert_eq!(app.find.selected, 0);
    assert!(!app.find.truncated);
}

#[test]
fn results_beyond_the_cap_are_dropped_and_flagged() {
    let mut app = build_app();
    let hits: Vec<FindHit> = (0..FIND_MAX_HITS as u32 + 5)
        .map(|i| hit("big.rs", i + 1))
        .collect();
    app.open_find_results("x", hits, "git grep");
    assert_eq!(app.find.hits.len(), FIND_MAX_HITS);
    assert!(app.find.truncated);
}

#[test]
fn navigation_clamps_to_the_hit_list() {
    let mut app = build_app();
    app.open_find_results(
        "n",
        vec![hit("a.rs", 1), hit("a.rs", 2), hit("a.rs", 3)],
        "rg",
    );
    app.find_select_down(10);
    assert_eq!(app.find.selected, 2);
    app.find_select_up(1);
    assert_eq!(app.find.selected, 1);
    app.find_select_first();
    assert_eq!(app.find.selected, 0);
    app.find_select_up(5);
    assert_eq!(app.find.selected, 0);
    app.find_select_last();
    assert_eq!(app.find.selected, 2);
}

#[test]
fn enter_opens_the_editor_when_the_file_is_not_in_the_diff() {
    // given no diff on screen, so no hit can be jumped to
    let mut app = build_app();
    app.open_find_results("n", vec![hit("src/lib.rs", 42)], "rg");

    // when
    app.find_open_selected(false);

    // then the results view closes and an editor launch is queued at the line
    assert_eq!(app.input_mode, InputMode::Normal);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(target.path, PathBuf::from("/repo/src/lib.rs"));
    assert_eq!(target.line, Some(42));

    // and the results are still there for `:find` to bring back
    app.reopen_find_results();
    assert_eq!(app.input_mode, InputMode::FindResults);
}

#[test]
fn reopen_without_results_prompts_instead() {
    let mut app = build_app();
    app.reopen_find_results();
    assert_eq!(app.input_mode, InputMode::Command);
    assert_eq!(app.command_buffer, "find ");
}

#[test]
fn stepping_opens_the_selected_hit_first_then_moves_and_wraps() {
    // given results and no code view to open (the repository is not real)
    let mut app = build_app();
    app.open_find_results("n", vec![hit("a.rs", 1), hit("b.rs", 2)], "rg");
    app.exit_find_results();

    // the first step opens the hit the list is on
    app.find_step(true);
    assert_eq!(
        app.take_pending_editor_target().map(|t| t.line),
        Some(Some(1))
    );
    app.find_step(true);
    assert_eq!(app.find.selected, 1);
    assert_eq!(
        app.take_pending_editor_target().map(|t| t.path),
        Some(PathBuf::from("/repo/b.rs"))
    );
    app.find_step(true);
    assert_eq!(app.find.selected, 0);
    assert!(
        app.message
            .as_ref()
            .is_some_and(|m| m.content.contains("wrapped to the first"))
    );
    app.find_step(false);
    assert_eq!(app.find.selected, 1);
}

#[test]
fn stepping_with_no_results_says_how_to_search() {
    let mut app = build_app();
    app.find_step(true);
    assert!(
        app.message
            .as_ref()
            .is_some_and(|m| m.content.contains(":find"))
    );
    assert_eq!(app.take_pending_editor_target(), None);
}

#[test]
fn reopening_keeps_the_selection() {
    let mut app = build_app();
    app.open_find_results("n", vec![hit("a.rs", 1), hit("b.rs", 2)], "rg");
    app.find_select_down(1);
    app.exit_find_results();
    app.reopen_find_results();
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.selected, 1);
}

#[test]
fn find_with_no_text_on_the_command_line_prompts_from_where_it_was_typed() {
    let mut app = build_app();
    app.enter_command_mode();
    app.command_buffer = "find".to_string();
    crate::handler::handle_command_action(&mut app, crate::input::Action::SubmitInput);
    assert_eq!(app.input_mode, InputMode::Command);
    assert_eq!(app.command_buffer, "find ");
    app.exit_command_mode();
    assert_eq!(app.input_mode, InputMode::Normal);
}
