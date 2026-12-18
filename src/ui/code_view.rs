//! The code view (`<leader>v`), drawn in place of the diff: the project's
//! folder tree, one whole file with its blame gutter and change marks, and
//! the file's history underneath when it is open. State and behaviour are
//! in `app/code_view.rs`.

use std::collections::BTreeMap;

use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{
    App, CodeDoc, CodeFocus, CodeView, DocBody, FileBlame, TreeRow, compact_age,
    highlight_for_frame,
};
use crate::model::LineRange;
use crate::theme::Theme;
use crate::ui::comment_panel;
use crate::ui::diff_view::comment_type_presentation;
use crate::ui::styles;
use crate::ui::text_utils::{apply_search_highlight_pairs, wrap_spans};
use crate::vcs::BlameLine;
use crate::vcs::git::file_view::LineMark;

/// `2024-05-01 author......`: the date, a space, and twelve author columns.
const BLAME_AUTHOR_WIDTH: usize = 12;
const BLAME_WIDTH: usize = 10 + 1 + BLAME_AUTHOR_WIDTH;
/// Below this many columns the editor drops the blame gutter to keep room
/// for the code.
const BLAME_MIN_PANE_WIDTH: usize = 64;

/// Cut styled text to the columns `[skip, skip + width)`.
pub(super) fn clip(
    pairs: &[(Style, String)],
    skip: usize,
    width: usize,
) -> (Vec<Span<'static>>, usize) {
    let end = skip + width;
    let mut out = Vec::new();
    let mut col = 0_usize;
    let mut used = 0_usize;
    for (style, text) in pairs {
        if col >= end {
            break;
        }
        let mut piece = String::new();
        for ch in text.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if col >= end {
                break;
            }
            if col >= skip && col + w <= end {
                piece.push(ch);
                used += w;
            } else if col < skip && col + w > skip {
                // A wide character cut by the left edge keeps its column.
                piece.push(' ');
                used += 1;
            }
            col += w;
        }
        if !piece.is_empty() {
            out.push(Span::styled(piece, *style));
        }
    }
    (out, used)
}

/// `text` in exactly `width` columns: cut with an ellipsis, or padded.
fn fit(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let total = text.width();
    for ch in text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        let room = if total > width {
            width.saturating_sub(1)
        } else {
            width
        };
        if used + w > room {
            break;
        }
        out.push(ch);
        used += w;
    }
    if total > width && width > 0 {
        out.push('\u{2026}');
        used += 1;
    }
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(used)));
    out
}

/// Pad a row of spans to `width` columns in `style`, so a row's background
/// reaches the pane's edge.
pub(super) fn pad_row(
    mut spans: Vec<Span<'static>>,
    used: usize,
    width: usize,
    style: Style,
) -> Line<'static> {
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), style));
    }
    Line::from(spans)
}

/// Narrower than this the code column has no room for a comment box.
const NOTE_MIN_WIDTH: usize = 24;

/// What is drawn under lines of the open file: the review's comments on
/// them, and the comment being written.
#[derive(Default)]
struct DocNotes {
    /// By 0-based line, the rows under it, as wide as the code column.
    rows: BTreeMap<usize, Vec<Line<'static>>>,
    /// The text cursor of the comment being written: its line, the row
    /// among that line's notes, and the column in that row.
    cursor: Option<(usize, usize, u16)>,
}

/// Build the comment boxes of the open file, `width` columns wide: the
/// same boxes the diff draws, and the same editor for the one being
/// written (`c`) or edited (`i`).
fn doc_notes(app: &App, width: usize) -> DocNotes {
    let mut notes = DocNotes::default();
    if width < NOTE_MIN_WIDTH {
        return notes;
    }
    let Some(doc) = app.code_view.as_ref().and_then(|view| view.doc.as_ref()) else {
        return notes;
    };
    let composing = app.commenting_in_code_view() && app.comment_path.as_ref() == Some(&doc.path);
    let editing = if composing {
        app.editing_comment_id.as_deref()
    } else {
        None
    };
    let editor = |range: LineRange| {
        comment_panel::format_comment_input_lines(
            &app.theme,
            comment_type_presentation(app, &app.comment_type),
            &app.comment_buffer,
            app.comment_cursor,
            Some(range),
            editing.is_some(),
            width,
            app.comment_vim_mode_label()
                .as_ref()
                .map(|(text, wide)| (text.as_str(), *wide)),
            app.supports_keyboard_enhancement,
        )
    };
    let mut editor_placed = false;
    for (line, comment) in app.code_view_comments() {
        let range = comment
            .line_range
            .unwrap_or(LineRange::single(line as u32 + 1));
        let rows = notes.rows.entry(line).or_default();
        if editing == Some(comment.id.as_str()) {
            let (lines, cursor) = editor(range);
            notes.cursor = Some((line, rows.len() + cursor.line_offset, cursor.column));
            rows.extend(lines);
            editor_placed = true;
        } else {
            rows.extend(comment_panel::format_comment_lines(
                &app.theme,
                comment_type_presentation(app, &comment.comment_type),
                &comment.content,
                Some(range),
                width,
                (comment.author != app.username).then_some(comment.author.as_str()),
            ));
        }
    }
    if composing
        && !editor_placed
        && let Some((line, _)) = app.comment_line
    {
        let at = line.saturating_sub(1) as usize;
        let rows = notes.rows.entry(at).or_default();
        let (lines, cursor) = editor(LineRange::single(line));
        notes.cursor = Some((at, rows.len() + cursor.line_offset, cursor.column));
        rows.extend(lines);
    }
    notes
}

pub(super) fn render_code_view(frame: &mut Frame, app: &mut App, area: Rect) {
    let highlighter = app.theme.syntax_highlighter();
    let tree_pct = app.file_list_pct;
    let wrap = app.diff_state.wrap_lines;
    let Some(view) = app.code_view.as_mut() else {
        return;
    };

    // The tree takes the review's tree width, within what leaves the
    // editor usable.
    let tree_width = if view.show_tree && area.width >= 50 {
        let wanted = (u32::from(area.width) * u32::from(tree_pct.max(18)) / 100) as u16;
        wanted.clamp(24, area.width.saturating_sub(40).max(24))
    } else {
        0
    };
    let tree_rect = Rect::new(area.x, area.y, tree_width, area.height);
    let right = Rect::new(
        area.x + tree_width,
        area.y,
        area.width - tree_width,
        area.height,
    );
    let history_height = if view.history.open && right.height >= 14 {
        (right.height * 35 / 100).clamp(6, right.height - 8)
    } else {
        0
    };
    let code_rect = Rect::new(right.x, right.y, right.width, right.height - history_height);
    let history_rect = Rect::new(
        right.x,
        right.y + code_rect.height,
        right.width,
        history_height,
    );

    // Inner areas, for the scroll bookkeeping and the mouse. The tree
    // gives its first row to the go-to-file prompt while there is one, and
    // the editor its last row to the details line.
    let inner = |rect: Rect| {
        Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        )
    };
    let prompt_rows = u16::from(view.tree.filter_editing || !view.tree.filter.is_empty());
    let tree_inner = inner(tree_rect);
    let tree_list = Rect::new(
        tree_inner.x,
        tree_inner.y + prompt_rows.min(tree_inner.height),
        tree_inner.width,
        tree_inner.height.saturating_sub(prompt_rows),
    );
    let code_inner = inner(code_rect);
    let code_text = Rect::new(
        code_inner.x,
        code_inner.y,
        code_inner.width,
        code_inner.height.saturating_sub(1),
    );
    let history_inner = inner(history_rect);
    view.tree_area = if tree_width > 0 {
        tree_list
    } else {
        Rect::default()
    };
    view.code_area = code_text;
    view.history_area = if history_height > 0 {
        history_inner
    } else {
        Rect::default()
    };
    let text_width = view.doc.as_ref().map_or(0, |doc| {
        let width = usize::from(code_text.width);
        width.saturating_sub(DocGutter::new(view, doc, width).width())
    });
    // The comments under the file's lines take rows of the window, so they
    // are laid out before the scroll position is settled.
    let notes = doc_notes(app, text_width);
    let Some(view) = app.code_view.as_mut() else {
        return;
    };
    if let Some(doc) = view.doc.as_mut() {
        doc.set_note_rows(
            notes
                .rows
                .iter()
                .map(|(line, rows)| (*line, rows.len()))
                .collect(),
        );
    }
    view.set_viewports(
        usize::from(tree_list.height),
        (usize::from(code_text.height), text_width),
        usize::from(history_inner.height),
        wrap,
    );
    if let Some(doc) = view.doc.as_mut() {
        highlight_for_frame(doc, highlighter, usize::from(code_text.height));
    }

    let theme = &app.theme;
    let Some(view) = app.code_view.as_deref() else {
        return;
    };
    if tree_width > 0 {
        render_tree(frame, theme, view, tree_rect, tree_inner, tree_list);
    }
    let text_cursor = render_doc(frame, theme, view, code_rect, code_text, &notes);
    if history_height > 0 {
        render_history(frame, theme, view, history_rect, history_inner);
    }
    // Where the terminal's cursor goes while a comment is being written.
    app.comment_cursor_screen_pos = text_cursor;
}

fn pane_block<'a>(theme: &Theme, title: Line<'a>, focused: bool) -> Block<'a> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .style(styles::panel_style(theme))
        .border_style(styles::border_style(theme, focused))
}

fn render_tree(
    frame: &mut Frame,
    theme: &Theme,
    view: &CodeView,
    rect: Rect,
    inner: Rect,
    list: Rect,
) {
    let focused = view.focus == CodeFocus::Tree;
    // The revision is also in the file's title, so it is the first thing
    // a narrow tree gives up.
    let room = usize::from(rect.width.saturating_sub(2));
    let count = view.tree.file_count();
    let title = [
        format!(
            " Project \u{00b7} {} \u{00b7} {count} files ",
            view.base_label
        ),
        format!(" Project \u{00b7} {count} files "),
        " Project ".to_string(),
    ]
    .into_iter()
    .find(|title| title.width() <= room)
    .unwrap_or_default();
    frame.render_widget(pane_block(theme, Line::from(title), focused), rect);

    let width = usize::from(list.width);
    if list.y > inner.y {
        // The go-to-file prompt.
        let caret = if view.tree.filter_editing {
            "\u{2581}"
        } else {
            ""
        };
        let text = format!("/{}{caret}", view.tree.filter);
        let style = Style::default()
            .fg(theme.fg_primary)
            .add_modifier(Modifier::BOLD);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(fit(&text, width), style))),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
    }
    if view.tree.rows.is_empty() {
        let text = if view.tree.filter.is_empty() {
            "No files"
        } else {
            "No file matches"
        };
        frame.render_widget(
            Paragraph::new(Span::styled(text, styles::dim_style(theme))),
            list,
        );
        return;
    }
    let filtering = !view.tree.filter.is_empty();
    let lines: Vec<Line> = view
        .tree
        .rows
        .iter()
        .enumerate()
        .skip(view.tree.scroll)
        .take(usize::from(list.height))
        .map(|(idx, row)| tree_line(theme, view, row, idx, width, focused, filtering))
        .collect();
    frame.render_widget(Paragraph::new(lines), list);
}

fn tree_line(
    theme: &Theme,
    view: &CodeView,
    row: &TreeRow,
    idx: usize,
    width: usize,
    focused: bool,
    filtering: bool,
) -> Line<'static> {
    let selected = idx == view.tree.selected;
    let current = !row.is_dir && view.current.as_ref() == Some(&row.path);
    let row_style = if selected && focused {
        styles::selected_style(theme)
    } else if selected || current {
        Style::default().bg(theme.cursor_line_bg)
    } else {
        Style::default()
    };
    let status = view.changed.get(&row.path).copied();
    let mut name_style = match status {
        Some(status) => styles::file_status_style(theme, status),
        None => Style::default().fg(theme.fg_primary),
    };
    if current {
        name_style = name_style.add_modifier(Modifier::BOLD);
    }
    let mut pairs: Vec<(Style, String)> = Vec::new();
    if filtering {
        // A flat list of matches: the folder recedes, the name stands out.
        let name = row
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = row.name.strip_suffix(name.as_str()).unwrap_or("");
        pairs.push((Style::default(), " ".to_string()));
        pairs.push((name_style, name.clone()));
        if !dir.is_empty() {
            let dir = dir.trim_end_matches('/');
            pairs.push((styles::dim_style(theme), format!("  {dir}")));
        }
    } else {
        pairs.push((Style::default(), "  ".repeat(row.depth)));
        if row.is_dir {
            let glyph = if row.expanded {
                "\u{25be} "
            } else {
                "\u{25b8} "
            };
            pairs.push((styles::dir_icon_style(theme), glyph.to_string()));
        } else {
            pairs.push((Style::default(), "  ".to_string()));
        }
        pairs.push((name_style, row.name.clone()));
        if row.is_dir && view.changed_dirs.contains(&row.path) {
            pairs.push((
                Style::default().fg(theme.file_modified),
                " \u{2022}".to_string(),
            ));
        }
    }
    if let Some(status) = status {
        pairs.push((
            styles::file_status_style(theme, status),
            format!(" {status}"),
        ));
    }
    let (spans, used) = clip(&pairs, 0, width);
    let spans = spans
        .into_iter()
        .map(|span| {
            let style = span.style.patch(row_style);
            // The row's background, the piece's own colour.
            let style = match span.style.fg {
                Some(fg) if !(selected && focused) => style.fg(fg),
                _ => style,
            };
            Span::styled(span.content, style)
        })
        .collect();
    pad_row(spans, used, width, row_style)
}

fn doc_title(theme: &Theme, view: &CodeView, doc: &CodeDoc, width: usize) -> Line<'static> {
    let path = doc.path.to_string_lossy().into_owned();
    let (dir, name) = match path.rfind('/') {
        Some(at) => (path[..=at].to_string(), path[at + 1..].to_string()),
        None => (String::new(), path.clone()),
    };
    let historic = !view.at_base();
    let rev_style = if historic {
        Style::default()
            .fg(theme.pending)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_secondary)
    };
    let mut pairs = vec![
        (Style::default(), " ".to_string()),
        (styles::dim_style(theme), dir),
        (
            Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
            name,
        ),
        (styles::dim_style(theme), " @ ".to_string()),
        (rev_style, doc.rev_label.clone()),
    ];
    if !doc.rev_note.is_empty() {
        pairs.push((
            Style::default().fg(theme.fg_secondary),
            format!("  {}", doc.rev_note),
        ));
    }
    if historic
        && let Some(current) = view.current.as_ref()
        && current != &doc.path
    {
        pairs.push((
            styles::dim_style(theme),
            format!("  (now {})", current.display()),
        ));
    }
    pairs.push((Style::default(), " ".to_string()));
    Line::from(clip(&pairs, 0, width).0)
}

/// What stands left of the code: the blame cell, the change bar and the
/// line number, each with the space that follows it.
struct DocGutter {
    blame: bool,
    number: usize,
}

impl DocGutter {
    fn new(view: &CodeView, doc: &CodeDoc, pane_width: usize) -> Self {
        Self {
            blame: view.show_blame && pane_width >= BLAME_MIN_PANE_WIDTH,
            number: doc.lines.len().max(100).to_string().len(),
        }
    }

    fn width(&self) -> usize {
        let blame = if self.blame { BLAME_WIDTH + 1 } else { 0 };
        blame + 1 + self.number + 1
    }
}

/// Draw the open file. Returns the screen position of the text cursor of a
/// comment being written, when its row is on screen.
fn render_doc(
    frame: &mut Frame,
    theme: &Theme,
    view: &CodeView,
    rect: Rect,
    text: Rect,
    notes: &DocNotes,
) -> Option<(u16, u16)> {
    let focused = view.focus == CodeFocus::Code;
    let title_room = usize::from(rect.width.saturating_sub(2));
    let Some(doc) = view.doc.as_ref() else {
        frame.render_widget(
            pane_block(theme, Line::from(" No file open "), focused),
            rect,
        );
        frame.render_widget(
            Paragraph::new(vec![
                Line::default(),
                Line::from(Span::styled(
                    "Pick a file in the tree, or press F to go to one by name",
                    styles::dim_style(theme),
                )),
            ])
            .alignment(Alignment::Center),
            text,
        );
        return None;
    };
    frame.render_widget(
        pane_block(theme, doc_title(theme, view, doc, title_room), focused),
        rect,
    );
    let details = Rect::new(text.x, text.y + text.height, text.width, 1);
    let width = usize::from(text.width);

    let notice: Option<Vec<String>> = match &doc.body {
        DocBody::Text if doc.lines.is_empty() => Some(vec!["(empty file)".to_string()]),
        DocBody::Text => None,
        DocBody::Binary => Some(vec!["Binary file: nothing to show".to_string()]),
        DocBody::TooLarge(bytes) => Some(vec![format!(
            "The file is too large to show ({:.1} MB)",
            *bytes as f64 / (1024.0 * 1024.0)
        )]),
        DocBody::Missing(why) => Some(vec![
            format!("{} is not in {}", doc.path.display(), doc.rev_label),
            String::new(),
            why.clone(),
            String::new(),
            "H lists the commits that touched it \u{00b7} ctrl-o goes back".to_string(),
        ]),
    };
    if let Some(notice) = notice {
        let mut lines = vec![Line::default()];
        lines.extend(
            notice
                .into_iter()
                .map(|l| Line::from(Span::styled(l, styles::dim_style(theme)))),
        );
        frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), text);
        render_details(frame, theme, view, doc, details);
        return None;
    }

    let blame = view.doc_blame();
    let gutter = DocGutter::new(view, doc, width);
    let cursor_sha = blame
        .and_then(|b| b.line(doc.cursor))
        .map(|line| line.sha.as_str());
    let number_width = gutter.number;
    let text_width = width.saturating_sub(gutter.width());
    let wrap = doc.wrap_width > 0;
    let cut_style = Style::default().fg(theme.diff_hunk_header);
    let search_style = styles::search_match_style(theme);

    let top = doc.scroll;
    let height = usize::from(text.height);
    let mut rows: Vec<Line> = Vec::with_capacity(height);
    let mut text_cursor: Option<(u16, u16)> = None;
    // The comments on line `idx`, under its text and clear of the gutter.
    let gutter_width = gutter.width();
    let mut push_notes = |rows: &mut Vec<Line>, idx: usize| {
        let Some(boxes) = notes.rows.get(&idx) else {
            return;
        };
        for (at, line) in boxes.iter().enumerate() {
            if rows.len() >= height {
                break;
            }
            if let Some((cursor_line, cursor_row, column)) = notes.cursor
                && (cursor_line, cursor_row) == (idx, at)
            {
                text_cursor = Some((
                    text.x + gutter_width as u16 + column,
                    text.y + rows.len() as u16,
                ));
            }
            let mut spans = vec![Span::raw(" ".repeat(gutter_width))];
            spans.extend(line.spans.iter().cloned());
            rows.push(Line::from(spans));
        }
    };
    for idx in top..doc.lines.len() {
        if rows.len() >= height {
            break;
        }
        let on_cursor = idx == doc.cursor;
        let row_style = if on_cursor {
            Style::default().bg(theme.cursor_line_bg)
        } else {
            Style::default()
        };
        // A line the review changes is tinted from its change bar to the
        // right edge, so the proposed changes stand out without a diff; the
        // blame column and the cursor line keep their own colours.
        let line_style = change_tint(theme, doc, idx).map_or(row_style, |bg| {
            if on_cursor {
                row_style
            } else {
                row_style.bg(bg)
            }
        });
        let mut spans: Vec<Span<'static>> = Vec::new();
        if gutter.blame {
            spans.push(blame_cell(
                theme,
                blame,
                idx,
                idx == top,
                cursor_sha,
                row_style,
            ));
            spans.push(Span::styled(" ", row_style));
        }
        spans.push(mark_cell(theme, doc, idx, line_style));
        let number_style = if on_cursor {
            line_style.fg(theme.fg_primary).add_modifier(Modifier::BOLD)
        } else if removed_below(doc, idx) {
            // Lines were taken out here: the number carries the mark too.
            line_style.fg(theme.diff_del)
        } else {
            line_style.fg(theme.fg_dim)
        };
        spans.push(Span::styled(
            format!("{:>number_width$}", idx + 1),
            number_style,
        ));
        // `‹` / `›`: the line goes on past that edge, as in the diff.
        let skip = if idx == top { doc.wrap_skip() } else { 0 };
        let cut_left = skip > 0 || (doc.h_scroll > 0 && !doc.lines[idx].is_empty());
        spans.push(if cut_left {
            Span::styled("\u{2039}", cut_style.patch(line_style))
        } else {
            Span::styled(" ", line_style)
        });

        let plain;
        let pairs: &[(Style, String)] = match doc.highlighted.get(idx) {
            Some(Some(spans)) => spans,
            _ => {
                plain = vec![(
                    Style::default().fg(theme.fg_primary),
                    doc.lines[idx].clone(),
                )];
                &plain
            }
        };
        let matched;
        let pairs = match view
            .search
            .as_ref()
            .and_then(|pattern| apply_search_highlight_pairs(pairs, pattern, search_style))
        {
            Some(with_matches) => {
                matched = with_matches;
                &matched[..]
            }
            None => pairs,
        };
        let on_row = |span: Span<'static>| {
            // A search match keeps its own background on the cursor row.
            let style = match span.style.bg {
                Some(_) => span.style,
                None => span.style.patch(line_style),
            };
            Span::styled(span.content, style)
        };
        if wrap {
            let code: Vec<Span<'static>> = pairs
                .iter()
                .map(|(style, text)| Span::styled(text.clone(), *style))
                .collect();
            // The rows below the line's first one leave the gutter blank
            // but for the bar of a changed line.
            let mut below = vec![Span::styled(
                " ".repeat(if gutter.blame { BLAME_WIDTH + 1 } else { 0 }),
                row_style,
            )];
            below.push(match doc.marks.changed.contains_key(&(idx as u32 + 1)) {
                true => mark_cell(theme, doc, idx, line_style),
                false => Span::styled(" ", line_style),
            });
            below.push(Span::styled(" ".repeat(number_width + 1), line_style));
            let room = height - rows.len();
            for code in wrap_spans(&code, text_width)
                .into_iter()
                .skip(skip)
                .take(room)
            {
                let mut row = std::mem::replace(&mut spans, below.clone());
                let used: usize = code.iter().map(|span| span.content.width()).sum();
                row.extend(code.into_iter().map(on_row));
                rows.push(pad_row(row, gutter.width() + used, width, line_style));
            }
            push_notes(&mut rows, idx);
            continue;
        }
        let cut_right = doc.lines[idx].width() > doc.h_scroll + text_width;
        let shown = text_width.saturating_sub(usize::from(cut_right));
        let (code, mut used) = clip(pairs, doc.h_scroll, shown);
        spans.extend(code.into_iter().map(on_row));
        if cut_right && text_width > 0 {
            spans.push(Span::styled(" ".repeat(shown - used), line_style));
            spans.push(Span::styled("\u{203a}", cut_style.patch(line_style)));
            used = text_width;
        }
        rows.push(pad_row(spans, gutter.width() + used, width, line_style));
        push_notes(&mut rows, idx);
    }
    frame.render_widget(Paragraph::new(rows), text);
    render_details(frame, theme, view, doc, details);
    text_cursor
}

/// The blame gutter's cell for line `idx`: `date author` on the first line
/// of each run of lines from one commit, blank on the rest of the run.
fn blame_cell(
    theme: &Theme,
    blame: Option<&FileBlame>,
    idx: usize,
    top_row: bool,
    cursor_sha: Option<&str>,
    row_style: Style,
) -> Span<'static> {
    let blank = || Span::styled(" ".repeat(BLAME_WIDTH), row_style);
    let Some(blame) = blame else {
        return blank();
    };
    let line = blame.line(idx);
    let above = idx.checked_sub(1).and_then(|prev| blame.line(prev));
    let starts_run =
        top_row || idx == 0 || line.map(|l| l.sha.as_str()) != above.map(|l| l.sha.as_str());
    let Some(line) = line else {
        return if starts_run {
            Span::styled(
                fit("not committed", BLAME_WIDTH),
                row_style.fg(theme.fg_dim).add_modifier(Modifier::ITALIC),
            )
        } else {
            blank()
        };
    };
    let of_cursor = cursor_sha == Some(line.sha.as_str());
    let mut style = row_style.fg(theme.blame_age_color(blame.recency(line)));
    if of_cursor {
        style = style.fg(theme.fg_primary).add_modifier(Modifier::BOLD);
    }
    if !starts_run {
        // A thin rail ties the run to its label.
        return Span::styled(
            fit("\u{2502}", BLAME_WIDTH),
            style.add_modifier(Modifier::DIM),
        );
    }
    let label = format!(
        "{} {}",
        line.time.format("%Y-%m-%d"),
        fit(&line.author, BLAME_AUTHOR_WIDTH)
    );
    Span::styled(fit(&label, BLAME_WIDTH), style)
}

/// The background a line the review adds or modifies is drawn on: the
/// diff's own colours, so the code view and the diff read alike.
fn change_tint(theme: &Theme, doc: &CodeDoc, idx: usize) -> Option<Color> {
    match doc.marks.changed.get(&(idx as u32 + 1))? {
        LineMark::Added => Some(theme.diff_add_bg),
        LineMark::Modified => Some(theme.diff_mod_bg()),
    }
}

/// Whether the review removed lines right below line `idx` (or above the
/// first line).
fn removed_below(doc: &CodeDoc, idx: usize) -> bool {
    let line = idx as u32 + 1;
    !doc.marks.changed.contains_key(&line)
        && (doc.marks.removed_after.contains(&line)
            || (line == 1 && doc.marks.removed_after.contains(&0)))
}

/// The one-column change bar: what the marked change did to the line.
fn mark_cell(theme: &Theme, doc: &CodeDoc, idx: usize, row_style: Style) -> Span<'static> {
    let line = idx as u32 + 1;
    match doc.marks.changed.get(&line) {
        Some(LineMark::Added) => Span::styled("\u{258e}", row_style.fg(theme.diff_add)),
        Some(LineMark::Modified) => Span::styled("\u{258e}", row_style.fg(theme.diff_edit)),
        None if doc.marks.removed_after.contains(&line) => {
            Span::styled("\u{2581}", row_style.fg(theme.diff_del))
        }
        None if line == 1 && doc.marks.removed_after.contains(&0) => {
            Span::styled("\u{2594}", row_style.fg(theme.diff_del))
        }
        None => Span::styled(" ", row_style),
    }
}

fn blame_details(theme: &Theme, line: &BlameLine) -> Vec<(Style, String)> {
    let short: String = line.sha.chars().take(7).collect();
    let sep = || (styles::dim_style(theme), " \u{00b7} ".to_string());
    vec![
        (styles::hash_style(theme), short),
        sep(),
        (Style::default().fg(theme.fg_primary), line.author.clone()),
        sep(),
        (
            Style::default().fg(theme.fg_secondary),
            format!(
                "{} ({})",
                line.time.format("%Y-%m-%d %H:%M"),
                compact_age(&line.time)
            ),
        ),
        sep(),
        (Style::default().fg(theme.fg_primary), line.summary.clone()),
    ]
}

/// The line under the editor: the commit behind the cursor line on the
/// left, the position and what the change bars show on the right.
fn render_details(frame: &mut Frame, theme: &Theme, view: &CodeView, doc: &CodeDoc, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let width = usize::from(area.width);
    let mut right = if doc.lines.is_empty() {
        String::new()
    } else {
        format!("Ln {}/{}", doc.cursor + 1, doc.lines.len())
    };
    if !doc.marks_label.is_empty() {
        right = format!("\u{258e}{} \u{00b7} {right}", doc.marks_label);
    }
    let right = format!(" {right} ");
    let left_room = width.saturating_sub(right.width());

    let dim = styles::dim_style(theme);
    let mut left: Vec<(Style, String)> = vec![(Style::default(), " ".to_string())];
    if doc.body != DocBody::Text || doc.lines.is_empty() {
        // Nothing to annotate.
    } else if !view.show_blame {
        left.push((dim, "a shows who last changed each line".to_string()));
    } else if let Some(line) = view.cursor_blame() {
        left.extend(blame_details(theme, line));
    } else if let Some(status) = view.doc_blame_status() {
        left.push((dim, format!("Blame: {status}")));
    } else if view.doc_blame().is_some() {
        left.push((dim, "This line is not committed yet".to_string()));
    }
    let (mut spans, used) = clip(&left, 0, left_room);
    spans.push(Span::raw(" ".repeat(left_room.saturating_sub(used))));
    spans.push(Span::styled(right, Style::default().fg(theme.fg_secondary)));
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.cursor_line_bg)),
        area,
    );
}

fn render_history(frame: &mut Frame, theme: &Theme, view: &CodeView, rect: Rect, inner: Rect) {
    let focused = view.focus == CodeFocus::History;
    let history = &view.history;
    let of = history
        .of
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let count = match (history.loading, history.rows.len()) {
        (true, _) => "loading\u{2026}".to_string(),
        (false, 1) => "1 commit".to_string(),
        (false, n) => format!("{n} commits"),
    };
    let title = format!(" History \u{00b7} {of} \u{00b7} {count} ");
    let title = fit(
        &title,
        title.width().min(usize::from(rect.width.saturating_sub(2))),
    );
    frame.render_widget(pane_block(theme, Line::from(title), focused), rect);

    let width = usize::from(inner.width);
    let message = if let Some(error) = history.error.as_ref() {
        Some(format!("History failed: {error}"))
    } else if history.loading {
        Some("Reading the file's history\u{2026}".to_string())
    } else if history.rows.is_empty() {
        Some("No commit has touched this file yet".to_string())
    } else {
        None
    };
    if let Some(message) = message {
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" {message}"),
                styles::dim_style(theme),
            )),
            inner,
        );
        return;
    }
    let shown = view.doc.as_ref().and_then(|doc| doc.revision.as_deref());
    let lines: Vec<Line> = history
        .rows
        .iter()
        .enumerate()
        .skip(history.scroll)
        .take(usize::from(inner.height))
        .map(|(idx, row)| {
            let selected = idx == history.selected;
            let is_shown = shown == Some(row.id.as_str());
            let row_style = if selected && focused {
                styles::selected_style(theme)
            } else if selected {
                Style::default().bg(theme.cursor_line_bg)
            } else {
                Style::default()
            };
            let on = |style: Style| {
                if selected && focused {
                    row_style
                } else {
                    style.patch(row_style)
                }
            };
            let marker = if is_shown { "\u{25cf}" } else { " " };
            let mut pairs = vec![
                (
                    on(Style::default().fg(theme.pending)),
                    format!(" {marker} "),
                ),
                (on(styles::hash_style(theme)), fit(&row.short_id, 8)),
                (
                    on(Style::default().fg(theme.fg_secondary)),
                    format!(" {} ", row.time.format("%Y-%m-%d")),
                ),
                (
                    on(Style::default().fg(theme.fg_secondary)),
                    fit(&row.author, 16),
                ),
                (
                    on(styles::file_status_style(theme, row.status)),
                    format!(" {} ", row.status),
                ),
                (
                    on(Style::default().fg(theme.fg_primary)),
                    row.summary.clone(),
                ),
            ];
            if let Some(from) = row.renamed_from.as_ref() {
                pairs.push((
                    on(styles::dim_style(theme)),
                    format!("  (renamed from {})", from.display()),
                ));
            }
            let (spans, used) = clip(&pairs, 0, width);
            pad_row(spans, used, width, row_style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_cuts_at_both_edges_by_display_width() {
        let pairs = vec![
            (Style::default(), "abc".to_string()),
            (Style::default(), "\u{6f22}\u{5b57}de".to_string()),
        ];
        let text = |skip, width| -> (String, usize) {
            let (spans, used) = clip(&pairs, skip, width);
            (
                spans.iter().map(|s| s.content.as_ref()).collect::<String>(),
                used,
            )
        };
        assert_eq!(text(0, 3), ("abc".to_string(), 3));
        assert_eq!(text(0, 5), ("abc\u{6f22}".to_string(), 5));
        // A wide character that would cross the right edge is left out.
        assert_eq!(text(0, 4), ("abc".to_string(), 3));
        // One cut by the left edge leaves a blank in its place.
        assert_eq!(text(4, 4), (" \u{5b57}d".to_string(), 4));
    }

    #[test]
    fn fit_pads_and_cuts_to_the_width() {
        assert_eq!(fit("ab", 4), "ab  ");
        assert_eq!(fit("abcdef", 4), "abc\u{2026}");
        assert_eq!(fit("abcd", 4), "abcd");
        assert_eq!(fit("", 2), "  ");
    }
}
