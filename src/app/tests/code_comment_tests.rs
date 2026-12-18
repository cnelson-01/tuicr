//! Comments written in the code view (`c` there), and the hunks the diff
//! gains to show them, against a real repository.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::code_view_tests::{Fixture, doc, go_to, message, open, screen};
use crate::app::*;
use crate::input::keybindings::map_code_view_mode;
use crate::input::{Action, CodeKey};
use crate::model::LineSide;

const BIG: &str = "src/big.rs";
const OTHER: &str = "src/other.rs";

fn numbered(prefix: &str, count: usize) -> String {
    (1..=count).map(|n| format!("{prefix} {n}\n")).collect()
}

/// The shared fixture plus one more commit: `src/big.rs` (40 lines,
/// `big 1` ..) and `src/other.rs` (12 lines, `other 1` ..).
fn fixture() -> Fixture {
    let fx = Fixture::new();
    fx.write(BIG, &numbered("big", 40));
    fx.write(OTHER, &numbered("other", 12));
    fx.commit("Dee", "2024-08-01T10:00:00Z", "add big and other");
    fx
}

/// A working-tree review whose only change is line 30 of `src/big.rs`,
/// the review's cursor on that line.
fn app_with_line_30_edited(fx: &Fixture) -> App {
    fx.write(
        BIG,
        &numbered("big", 40).replace("big 30\n", "big thirty\n"),
    );
    let mut app = fx.app_on_the_working_tree();
    app.go_to_source_line(30, LineSide::New);
    app
}

/// The same change committed, and reviewed as the newest commit.
fn app_on_the_commit_of_line_30(fx: &Fixture) -> App {
    fx.write(
        BIG,
        &numbered("big", 40).replace("big 30\n", "big thirty\n"),
    );
    fx.commit("Eve", "2024-09-01T10:00:00Z", "spell thirty");
    let mut app = fx.bare_app();
    app.open_revision_range("HEAD").expect("load HEAD");
    let idx = app
        .diff_files
        .iter()
        .position(|f| f.display_path() == Path::new(BIG))
        .expect("the commit changes big.rs");
    app.jump_to_file(idx);
    app
}

/// Write `text` as a comment on `line` of the code view's open file.
fn comment_on(app: &mut App, line: usize, text: &str) {
    go_to(app, line);
    app.code_view_add_comment();
    assert_eq!(app.input_mode, InputMode::Comment, "{}", message(app));
    app.comment_buffer = text.to_string();
    app.comment_cursor = text.len();
    app.save_comment();
    assert_eq!(app.input_mode, InputMode::CodeView, "{}", message(app));
}

fn open_file(app: &mut App, path: &str) {
    app.code_view_open_file(PathBuf::from(path), None);
    app.code_view_settle();
}

fn diff_file<'a>(app: &'a App, path: &str) -> &'a DiffFile {
    app.diff_files
        .iter()
        .find(|f| f.display_path() == Path::new(path))
        .unwrap_or_else(|| panic!("{path} is not in the diff"))
}

/// The new-side line spans of a file's hunks, with whether each is one of
/// lines around a comment.
fn hunks(app: &App, path: &str) -> Vec<(u32, u32, bool)> {
    diff_file(app, path)
        .hunks
        .iter()
        .map(|h| {
            (
                h.new_start,
                h.new_start + h.new_count - 1,
                h.is_comment_context(),
            )
        })
        .collect()
}

/// The lines the diff draws a comment under: (path, line).
fn commented_rows(app: &App) -> Vec<(String, u32)> {
    let mut rows: Vec<(String, u32)> = app
        .line_annotations
        .iter()
        .filter_map(|annotation| match annotation {
            AnnotatedLine::LineComment { file_idx, line, .. } => Some((
                app.diff_files[*file_idx]
                    .display_path()
                    .display()
                    .to_string(),
                *line,
            )),
            _ => None,
        })
        .collect();
    rows.dedup();
    rows
}

fn line_comments(app: &App, path: &str) -> Vec<(u32, String)> {
    let mut found: Vec<(u32, String)> = app
        .session
        .files
        .get(Path::new(path))
        .map(|review| {
            review
                .line_comments
                .iter()
                .flat_map(|(line, comments)| comments.iter().map(|c| (*line, c.content.clone())))
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

// ── Writing ──────────────────────────────────────────────────────────────

#[test]
fn c_writes_a_line_comment_and_gives_the_keys_back_to_the_code_view() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);

    comment_on(&mut app, 5, "why five?");

    assert_eq!(line_comments(&app, BIG), [(5, "why five?".to_string())]);
    let comment = &app.session.files[Path::new(BIG)].line_comments[&5][0];
    assert_eq!(comment.side, Some(LineSide::New));
    assert_eq!(comment.commit_id, None);
    let snippet = comment.snippet.as_ref().expect("the code is kept");
    assert_eq!(snippet.start, 3);
    assert_eq!(snippet.lines, ["big 3", "big 4", "big 5", "big 6", "big 7"]);
    assert!(message(&app).contains("Comment added to line 5"));
    assert!(
        message(&app).contains("y copies the review"),
        "{}",
        message(&app)
    );
    assert!(app.comment_path.is_none(), "the editor's state is cleared");
}

#[test]
fn the_comment_is_drawn_under_its_line_in_the_code_view() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    comment_on(&mut app, 5, "why five?");

    let rows = screen(&mut app, 120, 40);

    let line = rows
        .iter()
        .position(|row| row.contains(" 5 big 5"))
        .unwrap_or_else(|| panic!("line 5 is not on screen:\n{}", rows.join("\n")));
    assert!(rows[line + 1].contains("L5"), "{}", rows[line + 1]);
    assert!(rows[line + 2].contains("why five?"), "{}", rows[line + 2]);
    assert!(rows[line + 4].contains(" 6 big 6"), "{}", rows[line + 4]);
}

#[test]
fn the_editor_opens_under_the_cursor_line_while_the_comment_is_written() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    go_to(&mut app, 12);

    app.code_view_add_comment();
    app.comment_buffer = "half written".to_string();
    app.comment_cursor = app.comment_buffer.len();
    let rows = screen(&mut app, 120, 40);

    assert!(app.code_view_active(), "the file stays on screen");
    let line = rows
        .iter()
        .position(|row| row.contains("12 big 12"))
        .expect("line 12 is on screen");
    assert!(rows[line + 1].contains("Add L12"), "{}", rows[line + 1]);
    assert!(
        rows[line + 2].contains("half written"),
        "{}",
        rows[line + 2]
    );
    let (_, y) = app
        .comment_cursor_screen_pos
        .expect("the terminal cursor is in the editor");
    assert_eq!(usize::from(y), line + 2);

    app.exit_comment_mode();
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert!(line_comments(&app, BIG).is_empty(), "escape writes nothing");
}

#[test]
fn i_edits_and_dd_deletes_the_comment_under_the_cursor_line() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    comment_on(&mut app, 5, "why five?");

    app.code_view_edit_comment();
    assert_eq!(app.input_mode, InputMode::Comment);
    assert_eq!(app.comment_buffer, "why five?");
    app.comment_buffer = "why not six?".to_string();
    app.save_comment();
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert_eq!(line_comments(&app, BIG), [(5, "why not six?".to_string())]);

    go_to(&mut app, 6);
    app.code_view_delete_comment();
    assert!(
        message(&app).contains("No comment of yours"),
        "{}",
        message(&app)
    );
    assert_eq!(line_comments(&app, BIG).len(), 1);

    go_to(&mut app, 5);
    app.code_view_delete_comment();
    assert!(line_comments(&app, BIG).is_empty());
    assert_eq!(app.input_mode, InputMode::CodeView);
}

#[test]
fn an_older_revision_of_the_file_takes_no_comment() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    go_to(&mut app, 5);
    app.code_view_goto_line_commit();
    app.code_view_settle();
    assert!(doc(&app).revision.is_some(), "the line's commit is shown");

    app.code_view_add_comment();

    assert_eq!(app.input_mode, InputMode::CodeView);
    assert!(
        message(&app).contains("w goes back to the review's version"),
        "{}",
        message(&app)
    );
}

// ── In the diff ──────────────────────────────────────────────────────────

#[test]
fn a_comment_outside_the_reviews_hunks_gets_a_hunk_of_the_lines_around_it() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    assert_eq!(hunks(&app, BIG), [(27, 33, false)]);
    open(&mut app);

    comment_on(&mut app, 10, "ten");
    app.close_code_view(false);

    assert_eq!(hunks(&app, BIG), [(7, 13, true), (27, 33, false)]);
    let hunk = &diff_file(&app, BIG).hunks[0];
    assert!(
        hunk.header.ends_with("lines around a comment"),
        "{}",
        hunk.header
    );
    assert!(hunk.lines.iter().all(|l| l.origin == LineOrigin::Context));
    assert_eq!(hunk.lines[3].content, "big 10");
    assert_eq!(hunk.lines[3].old_lineno, Some(10));
    assert_eq!(commented_rows(&app), [(BIG.to_string(), 10)]);
    assert_eq!(app.input_mode, InputMode::Normal);
}

#[test]
fn a_comment_on_a_line_the_diff_already_shows_adds_nothing() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);

    comment_on(&mut app, 28, "context line of the hunk");
    comment_on(&mut app, 30, "the changed line");
    app.close_code_view(false);

    assert_eq!(hunks(&app, BIG), [(27, 33, false)]);
    assert_eq!(
        commented_rows(&app),
        [(BIG.to_string(), 28), (BIG.to_string(), 30)]
    );
}

#[test]
fn comments_close_together_share_a_hunk_and_small_gaps_are_shown() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);

    // 3 and 8: their lines overlap, and lines 1..2 are too few to hide.
    comment_on(&mut app, 3, "three");
    comment_on(&mut app, 8, "eight");
    // 23: two lines short of the review's hunk at 27, so it joins up.
    comment_on(&mut app, 23, "twenty-three");
    app.close_code_view(false);

    assert_eq!(
        hunks(&app, BIG),
        [(1, 11, true), (20, 26, true), (27, 33, false)]
    );
    // Old-side numbers below the change follow the hunk before them.
    comment_and_reopen_keeps_numbering(&app);
}

fn comment_and_reopen_keeps_numbering(app: &App) {
    for hunk in &diff_file(app, BIG).hunks {
        for line in &hunk.lines {
            if line.origin == LineOrigin::Context {
                assert_eq!(line.old_lineno, line.new_lineno, "{}", line.content);
            }
        }
    }
}

#[test]
fn a_comment_on_a_file_the_review_does_not_change_brings_the_file_into_the_diff() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    assert_eq!(app.diff_files.len(), 1);
    open(&mut app);
    open_file(&mut app, OTHER);

    comment_on(&mut app, 4, "this caller too");
    app.close_code_view(false);

    assert_eq!(app.diff_files.len(), 2);
    let file = diff_file(&app, OTHER);
    assert!(file.is_comment_context());
    assert_eq!(hunks(&app, OTHER), [(1, 7, true)]);
    assert!(app.session.files[Path::new(OTHER)].outside_change);
    assert_eq!(commented_rows(&app), [(OTHER.to_string(), 4)]);
    // The watcher compares what git reports with what is on screen: the
    // listed file must not read as a change to reload for.
    assert!(
        app.fetch_changed_diff_files().expect("probe").is_none(),
        "nothing changed on disk"
    );
    let rows = screen(&mut app, 140, 50);
    assert!(
        rows.iter()
            .any(|row| row.contains("src/other.rs [not changed]")),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn the_code_view_does_not_count_a_listed_file_as_a_change() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    open_file(&mut app, OTHER);
    comment_on(&mut app, 4, "this caller too");
    app.poll_code_view();

    let view = app.code_view.as_deref().expect("open");

    assert!(view.changed.contains_key(Path::new(BIG)));
    assert!(!view.changed.contains_key(Path::new(OTHER)));
}

#[test]
fn deleting_the_comment_takes_its_lines_out_of_the_diff_again() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    comment_on(&mut app, 10, "ten");
    open_file(&mut app, OTHER);
    comment_on(&mut app, 4, "this caller too");
    app.close_code_view(false);
    assert_eq!(app.diff_files.len(), 2);

    // From the review: `dd` on the comment's row.
    let row = app
        .line_annotations
        .iter()
        .position(|a| matches!(a, AnnotatedLine::LineComment { line: 10, .. }))
        .expect("the comment is in the diff");
    app.diff_state.cursor_line = row;
    assert!(app.delete_comment_at_cursor());
    assert_eq!(hunks(&app, BIG), [(27, 33, false)]);

    // From the code view: `dd` on the line.
    open(&mut app);
    open_file(&mut app, OTHER);
    go_to(&mut app, 4);
    app.code_view_delete_comment();
    app.close_code_view(false);
    assert_eq!(app.diff_files.len(), 1);
    assert!(commented_rows(&app).is_empty());
}

#[test]
fn a_reload_keeps_the_comments_lines() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    comment_on(&mut app, 10, "ten");
    open_file(&mut app, OTHER);
    comment_on(&mut app, 4, "this caller too");
    app.close_code_view(false);

    app.reload_diff_files().expect("reload");

    assert_eq!(hunks(&app, BIG), [(7, 13, true), (27, 33, false)]);
    assert_eq!(hunks(&app, OTHER), [(1, 7, true)]);
    assert_eq!(
        commented_rows(&app),
        [(BIG.to_string(), 10), (OTHER.to_string(), 4)]
    );
}

#[test]
fn the_reviews_cursor_stays_on_its_line_when_lines_are_added_above_it() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    assert_eq!(app.get_line_at_cursor(), Some((30, LineSide::New)));
    open(&mut app);

    comment_on(&mut app, 10, "ten");
    app.close_code_view(false);

    assert_eq!(app.get_line_at_cursor(), Some((30, LineSide::New)));
}

#[test]
fn the_lines_around_a_comment_are_not_a_hunk_to_stage() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    comment_on(&mut app, 10, "ten");
    app.close_code_view(false);
    app.go_to_source_line(10, LineSide::New);

    app.stage_hunk_at_cursor();

    assert!(
        message(&app).contains("Move the cursor into a hunk"),
        "{}",
        message(&app)
    );
    assert!(fx.git(&["diff", "--cached", "--name-only"]).is_empty());
}

// ── Commit reviews ───────────────────────────────────────────────────────

#[test]
fn a_commit_review_shows_a_code_view_comment_at_the_commits_lines() {
    let fx = fixture();
    let mut app = app_on_the_commit_of_line_30(&fx);
    open(&mut app);
    assert!(doc(&app).review_side);

    comment_on(&mut app, 10, "ten");
    app.close_code_view(false);

    let big = hunks(&app, BIG);
    assert!(big.contains(&(7, 13, true)), "{big:?}");
    let comment = &app.session.files[Path::new(BIG)].line_comments[&10][0];
    assert_eq!(
        comment.commit_id, None,
        "it counts the newest version's lines"
    );
}

#[test]
fn a_search_hit_in_a_commit_review_takes_a_comment_while_the_file_is_unedited() {
    let fx = fixture();
    let mut app = app_on_the_commit_of_line_30(&fx);
    open(&mut app);

    // A hit opens the working tree's copy, which is the commit's.
    app.code_view_open_hit(Path::new(OTHER), 4, None);
    app.code_view_settle();
    assert_eq!(doc(&app).revision, None);
    assert!(doc(&app).review_side);
    comment_on(&mut app, 4, "this caller too");
    assert_eq!(
        line_comments(&app, OTHER),
        [(4, "this caller too".to_string())]
    );

    // Edited since: its lines are no longer the commit's.
    fx.write(OTHER, &format!("new first line\n{}", numbered("other", 12)));
    app.code_view_open_hit(Path::new(OTHER), 5, None);
    app.code_view_settle();
    assert!(!doc(&app).review_side);
    app.code_view_add_comment();
    assert_eq!(app.input_mode, InputMode::CodeView);
    assert!(
        message(&app).contains("was edited since the reviewed version"),
        "{}",
        message(&app)
    );
}

// ── Keys ─────────────────────────────────────────────────────────────────

#[test]
fn the_code_view_has_the_reviews_keys_for_comments_and_for_finding() {
    let key = |c: char| {
        let modifiers = if c.is_ascii_uppercase() || c == '*' {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        map_code_view_mode(KeyEvent::new(KeyCode::Char(c), modifiers), ';')
    };

    assert_eq!(key('c'), Action::AddLineComment);
    assert_eq!(key('i'), Action::EditComment);
    assert_eq!(key('d'), Action::PendingDCommand);
    assert_eq!(key('y'), Action::ExportToClipboard);
    assert_eq!(key('Y'), Action::CodeView(CodeKey::CopyCommit));
    assert_eq!(key('f'), Action::FindInFiles);
    assert_eq!(key('*'), Action::FindWord);
    assert_eq!(key('F'), Action::CodeView(CodeKey::GoToFile));
}

#[test]
fn f_in_the_code_view_prompts_for_a_search_of_every_file() {
    let fx = fixture();
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);

    crate::handler::handle_code_view_action(&mut app, Action::FindInFiles);

    assert_eq!(app.input_mode, InputMode::Command);
    assert_eq!(app.command_buffer, "find ");
    assert!(
        app.code_view_active(),
        "the code view stays behind the prompt"
    );
}

#[test]
fn star_in_the_code_view_finds_the_cursor_lines_word_everywhere() {
    let fx = fixture();
    fx.write("src/call.rs", "fn caller() {\n    helper_fn();\n}\n");
    fx.write("src/def.rs", "fn helper_fn() {}\n");
    fx.commit("Fay", "2024-10-01T10:00:00Z", "add a helper and its caller");
    let mut app = app_with_line_30_edited(&fx);
    open(&mut app);
    open_file(&mut app, "src/call.rs");
    go_to(&mut app, 2);

    crate::handler::handle_code_view_action(&mut app, Action::FindWord);

    // The line's only word: searched at once, with no prompt.
    assert_eq!(app.input_mode, InputMode::FindResults, "{}", message(&app));
    assert_eq!(app.find.query, "helper_fn");
    assert!(app.find.word, "a whole-word search");
    assert!(app.find.from_code_view);
}
