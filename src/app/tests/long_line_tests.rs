//! Lines far longer than the window can be read to their end: wrapped, by
//! every motion and both ways, and panned.

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::code_view_tests::{Fixture, open, screen};
use crate::app::*;
use crate::handler::{handle_code_view_action, handle_diff_action, handle_merge_conflict_action};
use crate::input::{Action, CodeKey};
use crate::vcs::ConflictResolution;

const WORDS: usize = 500;
const WIDTH: u16 = 110;
const HEIGHT: u16 = 26;

fn long_line() -> String {
    let words: Vec<String> = (0..WORDS).map(|i| format!("w{i:04}")).collect();
    words.join(" ")
}

/// A working-tree review of a file with one line of [`WORDS`] words, which
/// wraps to more rows than the window has, between short ones.
fn review_with_a_long_line() -> (Fixture, App) {
    let fx = Fixture::new();
    let mut lines: Vec<String> = (1..=12).map(|i| format!("before{i}")).collect();
    lines.push(long_line());
    lines.extend((1..=30).map(|i| format!("after{i}")));
    fx.write("src/lib.rs", &(lines.join("\n") + "\n"));
    let mut app = fx.app_on_the_working_tree();
    app.jump_to_file(0);
    (fx, app)
}

/// The words of the long line on screen.
fn words_on(rows: &[String]) -> BTreeSet<usize> {
    rows.iter()
        .flat_map(|row| row.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter_map(|word| word.strip_prefix('w'))
        .filter(|digits| digits.len() == 4)
        .filter_map(|digits| digits.parse().ok())
        .collect()
}

/// Draw, move, and draw again until `last` is on screen; every word of the
/// long line must have been drawn on the way.
fn assert_reads_all(app: &mut App, what: &str, last: &str, step: &mut dyn FnMut(&mut App)) {
    let mut seen = BTreeSet::new();
    for _ in 0..2000 {
        let rows = screen(app, WIDTH, HEIGHT);
        seen.extend(words_on(&rows));
        // The row's end, so `after1` is not found in `after10`.
        if rows
            .iter()
            .any(|row| row.split([' ', '│']).any(|word| word == last))
        {
            let missing: Vec<usize> = (0..WORDS).filter(|i| !seen.contains(i)).collect();
            assert!(missing.is_empty(), "{what}: never showed words {missing:?}");
            return;
        }
        step(app);
    }
    panic!(
        "{what}: never reached {last:?}:\n{}",
        screen(app, WIDTH, HEIGHT).join("\n")
    );
}

fn motions() -> Vec<(&'static str, Action, Action)> {
    vec![
        ("j / k", Action::CursorDown(1), Action::CursorUp(1)),
        (
            "Ctrl-e / Ctrl-y",
            Action::ScrollViewDown(1),
            Action::ScrollViewUp(1),
        ),
        ("wheel", Action::ScrollViewDown(3), Action::ScrollViewUp(3)),
        ("Ctrl-d / Ctrl-u", Action::HalfPageDown, Action::HalfPageUp),
        ("Ctrl-f / Ctrl-b", Action::PageDown, Action::PageUp),
    ]
}

#[test]
fn every_motion_reads_a_wrapped_line_taller_than_the_diff_window() {
    for mode in [DiffViewMode::Unified, DiffViewMode::SideBySide] {
        for style in [WrapStyle::Gutter, WrapStyle::Flow] {
            for (name, down, up) in motions() {
                let (_fx, mut app) = review_with_a_long_line();
                app.diff_view_mode = mode;
                app.wrap_style = style;
                app.rebuild_annotations();
                screen(&mut app, WIDTH, HEIGHT);
                app.set_diff_wrap(true);

                let what = format!("{mode:?} {style:?} {name}");
                assert_reads_all(&mut app, &format!("{what} down"), "after30", &mut |app| {
                    handle_diff_action(app, down.clone());
                });
                assert_reads_all(&mut app, &format!("{what} up"), "before1", &mut |app| {
                    handle_diff_action(app, up.clone());
                });
            }
        }
    }
}

#[test]
fn every_motion_reads_a_wrapped_line_taller_than_the_code_view() {
    for (name, down, up) in motions() {
        let (_fx, mut app) = review_with_a_long_line();
        open(&mut app);
        app.code_view_goto_line(1);
        app.set_diff_wrap(true);

        assert_reads_all(&mut app, &format!("{name} down"), "after30", &mut |app| {
            handle_code_view_action(app, down.clone());
        });
        assert_reads_all(&mut app, &format!("{name} up"), "before1", &mut |app| {
            handle_code_view_action(app, up.clone());
        });
    }
}

#[test]
fn the_line_number_and_cursor_stay_while_a_tall_line_scrolls_under_them() {
    for mode in [DiffViewMode::Unified, DiffViewMode::SideBySide] {
        let (_fx, mut app) = review_with_a_long_line();
        app.diff_view_mode = mode;
        app.rebuild_annotations();
        app.set_diff_wrap(true);
        for _ in 0..200 {
            let rows = screen(&mut app, WIDTH, HEIGHT);
            if app.diff_state.wrap_skip() >= 3 {
                let top = rows
                    .iter()
                    .find(|row| !words_on(std::slice::from_ref(*row)).is_empty())
                    .expect("the long line is on screen");
                assert!(!top.contains("w0000"), "{mode:?}: {top}");
                assert!(top.contains("13 "), "{mode:?} line number: {top}");
                assert!(top.contains('▶'), "{mode:?} cursor: {top}");
                assert!(top.contains('‹'), "{mode:?} more above: {top}");
                return_to_unwrapped(&mut app);
                break;
            }
            handle_diff_action(&mut app, Action::CursorDown(1));
        }
        assert!(
            !app.diff_state.wrap_lines,
            "{mode:?}: never scrolled into it"
        );
    }
}

fn return_to_unwrapped(app: &mut App) {
    app.toggle_diff_wrap();
    assert_eq!(app.diff_state.wrap_skip(), 0);
    let rows = screen(app, WIDTH, HEIGHT);
    assert!(
        rows.iter().any(|row| row.contains('▶')),
        "the cursor left the screen:\n{}",
        rows.join("\n")
    );
}

#[test]
fn the_mouse_finds_the_text_drawn_in_a_scrolled_wrapped_line() {
    for mode in [DiffViewMode::Unified, DiffViewMode::SideBySide] {
        let (_fx, mut app) = review_with_a_long_line();
        app.diff_view_mode = mode;
        app.rebuild_annotations();
        screen(&mut app, WIDTH, HEIGHT);
        app.set_diff_wrap(true);
        for _ in 0..200 {
            if app.diff_state.wrap_skip() >= 4 {
                break;
            }
            handle_diff_action(&mut app, Action::CursorDown(1));
            screen(&mut app, WIDTH, HEIGHT);
        }
        assert!(app.diff_state.wrap_skip() >= 4, "{mode:?}: never scrolled");
        let rows = screen(&mut app, WIDTH, HEIGHT);
        let mut checked = 0;
        for (y, row) in rows.iter().enumerate() {
            let chars: Vec<char> = row.chars().collect();
            let Some(x) = chars.iter().rposition(|c| *c == 'w') else {
                continue;
            };
            let word: String = chars[x..].iter().take(5).collect();
            let Ok(number) = word[1..].parse::<usize>() else {
                continue;
            };
            let point = app
                .cell_to_sel_point(x as u16, y as u16)
                .expect("the cell is in the diff");
            assert_eq!(point.char_offset, number * 6, "{mode:?} {word} at row {y}");
            checked += 1;
        }
        assert!(checked > 5, "{mode:?}: only {checked} rows checked");
    }
}

#[test]
fn toggling_wrap_keeps_the_cursor_line_on_screen() {
    let fx = Fixture::new();
    let lines: Vec<String> = (1..=40)
        .map(|i| format!("row{i} {}", "word ".repeat(60)))
        .collect();
    fx.write("src/lib.rs", &(lines.join("\n") + "\n"));
    let mut app = fx.app_on_the_working_tree();
    app.jump_to_file(0);
    screen(&mut app, WIDTH, HEIGHT);
    app.go_to_source_line(18, crate::model::LineSide::New);
    for _ in 0..4 {
        app.toggle_diff_wrap();
        let rows = screen(&mut app, WIDTH, HEIGHT);
        let cursor = rows.iter().find(|row| row.contains('▶'));
        assert!(
            cursor.is_some_and(|row| row.contains("row18 ")),
            "wrap={}:\n{}",
            app.diff_state.wrap_lines,
            rows.join("\n")
        );
    }
}

#[test]
fn the_code_view_pans_to_the_end_of_a_line_and_marks_the_cut_edges() {
    let (_fx, mut app) = review_with_a_long_line();
    open(&mut app);
    app.code_view_goto_line(13);
    let row = |app: &mut App| {
        screen(app, WIDTH, HEIGHT)
            .into_iter()
            .find(|row| row.contains(" 13"))
            .expect("the long line is on screen")
    };
    let start = row(&mut app);
    assert!(start.contains("w0000") && start.contains('›'), "{start}");
    assert!(!start.contains('‹'), "{start}");

    app.code_view_pan_half(true);
    let middle = row(&mut app);
    assert!(middle.contains('‹') && middle.contains('›'), "{middle}");

    app.code_view_pan_edge(true);
    let end = row(&mut app);
    assert!(end.contains("w0499") && end.contains('‹'), "{end}");
    assert!(!end.contains('›'), "{end}");
    handle_code_view_action(&mut app, Action::CodeView(CodeKey::Right));
    assert_eq!(row(&mut app), end, "there is nothing past the end");

    app.code_view_pan_edge(false);
    assert_eq!(row(&mut app), start);
}

#[test]
fn a_click_in_the_wrapped_code_view_takes_the_line_it_lands_on() {
    let fx = Fixture::new();
    let words = "word ".repeat(40);
    fx.write("src/lib.rs", &format!("one\n{words}\nthree\nfour\n"));
    let mut app = fx.app_on_the_working_tree();
    app.jump_to_file(0);
    open(&mut app);
    app.set_diff_wrap(true);
    let rows = screen(&mut app, WIDTH, HEIGHT);
    let y = rows.iter().position(|row| row.contains("four")).unwrap();
    let x = app.code_view.as_ref().unwrap().code_area.x + 2;

    app.code_view_click(x, y as u16);
    let cursor = |app: &App| app.code_view.as_ref().unwrap().doc.as_ref().unwrap().cursor;
    assert_eq!(cursor(&app), 3);
    app.code_view_click(x, y as u16 - 2);
    assert_eq!(cursor(&app), 1, "the rows above `three` are line 2's");
}

#[test]
fn the_merge_panes_pan_together_to_the_end_of_the_longest_line() {
    let long = long_line();
    let file = crate::vcs::parse_conflict_file(&format!(
        "short\n<<<<<<< HEAD\n{long} OURS\n=======\n{long} THEIRS\n>>>>>>> x\n"
    ));
    let (_fx, mut app) = review_with_a_long_line();
    app.merge_view = Some(MergeView {
        files: vec![MergeFileState {
            path: PathBuf::from("a.txt"),
            resolutions: vec![ConflictResolution::Unresolved; file.conflict_count()],
            file,
            dirty: false,
            staged: false,
            load_error: None,
            whole: None,
        }],
        current_file: 0,
        current_conflict: 0,
        scroll_offset: 0,
        scroll_x: 0,
        viewport_height: 20,
        text_width: 0,
        return_mode: InputMode::Normal,
        discard_armed: false,
        ours_label: "main".to_string(),
        theirs_label: "feature".to_string(),
        ours_commit: None,
        theirs_commit: None,
    });
    app.input_mode = InputMode::MergeConflict;

    let rows = screen(&mut app, WIDTH, HEIGHT).join("\n");
    assert!(rows.contains("w0000") && rows.contains('›'), "{rows}");
    handle_merge_conflict_action(&mut app, Action::ScrollRight(usize::MAX));
    let rows = screen(&mut app, WIDTH, HEIGHT).join("\n");
    assert!(rows.contains("OURS") && rows.contains("THEIRS"), "{rows}");
    assert!(rows.contains("o/t/b to pick"), "{rows}");
    handle_merge_conflict_action(&mut app, Action::ScrollLeft(usize::MAX));
    let rows = screen(&mut app, WIDTH, HEIGHT).join("\n");
    assert!(rows.contains("w0000"), "{rows}");
}
