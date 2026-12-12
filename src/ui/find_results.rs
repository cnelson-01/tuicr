//! Find-in-files results, rendered in place of the diff: one row per hit
//! (`path:line:col  text`), the selected row highlighted, and beside the
//! list, when there is room, the selected hit's file around its line.

use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use unicode_width::UnicodeWidthStr;

use crate::app::{App, FIND_MAX_HITS, hit_char_column, word_at};
use crate::ui::code_view::{clip, pad_row};
use crate::ui::styles;
use crate::ui::text_utils::{SearchPattern, apply_search_highlight_pairs, truncate_str};

/// Narrower than this, the list has the whole width and there is no preview.
const PREVIEW_MIN_WIDTH: u16 = 110;

pub(super) fn render_find_results(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.width < PREVIEW_MIN_WIDTH {
        render_list(frame, app, area);
        return;
    }
    // Two fifths, or up to three when the list's title needs it.
    let title = u16::try_from(list_title(app).chars().count() + 2).unwrap_or(u16::MAX);
    let list_width = (area.width * 2 / 5)
        .max(48)
        .max(title.min(area.width * 3 / 5));
    let list = Rect::new(area.x, area.y, list_width, area.height);
    let preview = Rect::new(
        area.x + list_width,
        area.y,
        area.width - list_width,
        area.height,
    );
    render_list(frame, app, list);
    render_preview(frame, app, preview);
}

/// The selected hit's file around its line: the hit's line marked, the
/// searched text highlighted, scrolled sideways when the hit is past the
/// right edge.
fn render_preview(frame: &mut Frame, app: &mut App, area: Rect) {
    let rows = usize::from(area.height.saturating_sub(2));
    let prepared = app.prepare_find_preview(rows);
    let theme = &app.theme;
    let find = &app.find;
    let title = match &prepared {
        Some((hit, _)) => format!(" {}:{} ", hit.path.display(), hit.line),
        None => " Preview ".to_string(),
    };
    let block = Block::default()
        .title(truncate_str(
            &title,
            usize::from(area.width.saturating_sub(2)),
        ))
        .borders(Borders::ALL)
        .style(styles::panel_style(theme))
        .border_style(styles::border_style(theme, find.preview_focus));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (Some((hit, top)), Some(preview)) = (prepared, find.preview.as_ref()) else {
        return;
    };
    if let Some(problem) = &preview.problem {
        frame.render_widget(
            Paragraph::new(vec![
                Line::default(),
                Line::from(Span::styled(problem.clone(), styles::dim_style(theme))),
            ])
            .alignment(Alignment::Center),
            inner,
        );
        return;
    }

    let width = usize::from(inner.width);
    let number_width = preview.lines.len().max(100).to_string().len();
    let gutter = number_width + 2;
    let text_width = width.saturating_sub(gutter);
    let hit_idx = hit.line.saturating_sub(1) as usize;
    let cursor = find.cursor;
    // The word under the cursor, as a byte range of the cursor's line.
    let cursor_word = cursor.and_then(|cursor| {
        let line = preview.lines.get(cursor.line)?;
        word_at(line, cursor.col).map(|ident| (cursor.line, ident.range))
    });
    // Keep the hit, or the cursor's word, in view: pan when it starts past
    // two thirds of the width.
    let hit_col = match &cursor_word {
        Some((line, range)) => preview.lines[*line][..range.start].width(),
        None => hit_char_column(&hit).saturating_sub(1) as usize,
    };
    let skip = if hit_col > text_width * 2 / 3 {
        hit_col.saturating_sub(text_width / 3)
    } else {
        0
    };
    let pattern = (find.title.is_none() && !find.query.is_empty())
        .then(|| SearchPattern::new(&regex::escape(&find.query)).ok())
        .flatten();
    let search_style = styles::search_match_style(theme);

    let end = (top + rows).min(preview.lines.len());
    let lines: Vec<Line> = (top..end)
        .map(|idx| {
            let on_hit = idx == hit_idx;
            let on_cursor = cursor.is_some_and(|cursor| cursor.line == idx);
            let row_style = if on_cursor || (on_hit && cursor.is_none()) {
                Style::default().bg(theme.cursor_line_bg)
            } else {
                Style::default()
            };
            let number_style = if on_hit {
                row_style.fg(theme.fg_primary).add_modifier(Modifier::BOLD)
            } else {
                row_style.fg(theme.fg_dim)
            };
            let mut spans = vec![
                Span::styled(
                    if on_hit { "\u{258e}" } else { " " },
                    row_style.fg(theme.cursor_color),
                ),
                Span::styled(format!("{:>number_width$} ", idx + 1), number_style),
            ];
            let plain;
            let pairs: &[(Style, String)] = match idx
                .checked_sub(preview.colored_from)
                .and_then(|at| preview.colored.get(at))
            {
                Some(Some(spans)) => spans,
                _ => {
                    plain = vec![(
                        Style::default().fg(theme.fg_primary),
                        preview.lines[idx].clone(),
                    )];
                    &plain
                }
            };
            let matched;
            let pairs = match pattern
                .as_ref()
                .and_then(|pattern| apply_search_highlight_pairs(pairs, pattern, search_style))
            {
                Some(with_matches) => {
                    matched = with_matches;
                    &matched[..]
                }
                None => pairs,
            };
            let marked;
            let pairs = match &cursor_word {
                Some((line, range)) if *line == idx => {
                    let word_style = Style::default()
                        .fg(theme.cursor_color)
                        .add_modifier(Modifier::REVERSED | Modifier::BOLD);
                    marked = restyle_range(pairs, range.clone(), word_style);
                    &marked[..]
                }
                _ => pairs,
            };
            let (code, used) = clip(pairs, skip, text_width);
            spans.extend(code.into_iter().map(|span| {
                let style = match span.style.bg {
                    Some(_) => span.style,
                    None => span.style.patch(row_style),
                };
                Span::styled(span.content, style)
            }));
            pad_row(spans, gutter + used, width, row_style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The list's header: what was searched for, or what the list is.
fn list_title(app: &App) -> String {
    let find = &app.find;
    let count = find.hits.len();
    let cap = if find.truncated {
        format!(" (first {FIND_MAX_HITS})")
    } else {
        String::new()
    };
    match &find.title {
        // Not a search: the list names itself.
        Some(title) => {
            let note = find
                .note
                .as_ref()
                .map(|note| format!(" \u{00b7} {note}"))
                .unwrap_or_default();
            format!(" {title}{cap}{note} ")
        }
        None if find.searching => format!(
            " Find \u{00b7} \"{}\" \u{00b7} {count} hit{} so far \u{00b7} searching\u{2026} ",
            find.query,
            if count == 1 { "" } else { "s" },
        ),
        None => format!(
            " Find \u{00b7} \"{}\" \u{00b7} {count} hit{}{cap} \u{00b7} {} ",
            find.query,
            if count == 1 { "" } else { "s" },
            find.tool
        ),
    }
}

/// `pairs` with the bytes in `range` (of their joined text) drawn in
/// `style`.
fn restyle_range(
    pairs: &[(Style, String)],
    range: std::ops::Range<usize>,
    style: Style,
) -> Vec<(Style, String)> {
    let mut out = Vec::with_capacity(pairs.len() + 2);
    let mut at = 0;
    for (own, text) in pairs {
        let (start, end) = (at, at + text.len());
        at = end;
        let cut_from = range.start.clamp(start, end) - start;
        let cut_to = range.end.clamp(start, end) - start;
        let pieces = [
            (*own, &text[..cut_from]),
            (style, &text[cut_from..cut_to]),
            (*own, &text[cut_to..]),
        ];
        for (style, piece) in pieces {
            if !piece.is_empty() {
                out.push((style, piece.to_string()));
            }
        }
    }
    out
}

fn render_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let title = list_title(app);
    let theme = &app.theme;
    let find = &app.find;
    let count = find.hits.len();
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .style(styles::panel_style(theme))
        .border_style(styles::border_style(theme, true));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let height = usize::from(inner.height);
    let width = usize::from(inner.width);
    let selected = find.selected.min(count.saturating_sub(1));

    // Keep the selection inside the viewport.
    let mut offset = find.scroll_offset;
    if height > 0 {
        if selected < offset {
            offset = selected;
        } else if selected >= offset + height {
            offset = selected + 1 - height;
        }
    }
    let offset = offset.min(count.saturating_sub(1));

    let lines: Vec<Line> = find
        .hits
        .iter()
        .enumerate()
        .skip(offset)
        .take(height)
        .map(|(i, hit)| {
            let is_selected = i == selected;
            let location = format!("{}:{}:{}", hit.path.display(), hit.line, hit.column);
            let text_room = width.saturating_sub(location.chars().count() + 4);
            let text = truncate_str(hit.text.trim(), text_room);
            let row_style = if is_selected {
                styles::selected_style(theme).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_primary)
            };
            let location_style = if is_selected {
                row_style
            } else {
                styles::hash_style(theme)
            };
            Line::from(vec![
                Span::styled(if is_selected { "\u{25b8} " } else { "  " }, row_style),
                Span::styled(location, location_style),
                Span::styled(format!("  {text}"), row_style),
            ])
        })
        .collect();

    let lines = if lines.is_empty() && find.searching {
        vec![Line::from(Span::styled(
            "  Searching\u{2026}",
            Style::default().fg(theme.fg_secondary),
        ))]
    } else {
        lines
    };
    app.find.scroll_offset = offset;
    app.find.viewport_height = height;
    frame.render_widget(
        Paragraph::new(lines).style(styles::panel_style(&app.theme)),
        inner,
    );
}
