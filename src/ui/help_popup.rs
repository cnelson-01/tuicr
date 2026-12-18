use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::ui::styles;

pub fn render_message_details(frame: &mut Frame, app: &mut App) {
    // The view's own content (`:lsp`, a symbol's info) when it has some,
    // else the current error.
    let (title, content, is_error) = match app.details_content() {
        Some((title, text)) => (title, text, false),
        None => match app.message.as_ref() {
            Some(message) => ("Messages".to_string(), message.content.clone(), true),
            None => return,
        },
    };
    let theme = &app.theme;
    let area = frame.area();

    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .style(styles::panel_style(theme))
        .border_style(styles::border_style(theme, true));
    let inner = block.inner(area);

    let fg = if is_error {
        theme.message_error_fg
    } else {
        theme.fg_primary
    };
    let paragraph = Paragraph::new(content.as_str())
        .style(Style::default().fg(fg).bg(theme.panel_bg))
        .wrap(Wrap { trim: false });
    app.help_state.total_lines = paragraph.line_count(inner.width);
    app.help_state.viewport_height = inner.height as usize;
    let max_offset = app
        .help_state
        .total_lines
        .saturating_sub(app.help_state.viewport_height);
    app.help_state.scroll_offset = app.help_state.scroll_offset.min(max_offset);
    let scroll_indicator = match (
        app.help_state.scroll_offset > 0,
        app.help_state.scroll_offset < max_offset,
    ) {
        (true, true) => " ↑↓",
        (true, false) => " ↑",
        (false, true) => " ↓",
        (false, false) => "",
    };
    frame.render_widget(
        block.title(format!(
            " {title} (j/k scroll, q/Esc close){scroll_indicator} "
        )),
        area,
    );
    frame.render_widget(
        paragraph.scroll((
            app.help_state.scroll_offset.min(u16::MAX as usize) as u16,
            0,
        )),
        inner,
    );
}

/// Printable stand-in for the configured leader key.
///
/// A whitespace leader (`leader = " "`) is a valid config value but renders as a
/// blank in the help text, so substitute a visible glyph. The substitute must be
/// exactly one display column wide: the help lines pad each chord to a fixed width.
fn leader_display(leader: char) -> char {
    if leader.is_whitespace() {
        '\u{2423}'
    } else {
        leader
    }
}

/// Single-file view help for `j`/`k` at a file's edge. The release-gated walk
/// to the next file only runs where the terminal reports key releases, so the
/// help mentions it only there.
fn single_file_edge_help(supports_keyboard_enhancement: bool) -> &'static str {
    if supports_keyboard_enhancement {
        "  j/k stop at the file's edges. Release and press again to walk on."
    } else {
        "  j/k stop at the file's edges."
    }
}

const COMMENT_MODE_KEY_WIDTH: usize = "Shift-Enter/Alt-Enter/Ctrl-J".len();

fn comment_mode_row(key: &str, description: &str) -> Line<'static> {
    let padding = COMMENT_MODE_KEY_WIDTH.saturating_sub(key.width());
    Line::from(vec![
        Span::styled(
            format!("  {key}{}", " ".repeat(padding + 1)),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(description.to_string()),
    ])
}

/// The keys that lead to every other key: the palette, which-key, and the
/// layout controls for reading a diff. Shown first in `?`.
fn start_here_lines(leader: char) -> Vec<Line<'static>> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let section = Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let row = |keys: String, desc: &'static str| {
        Line::from(vec![
            Span::styled(format!("  {keys:<10}"), bold),
            Span::raw(desc),
        ])
    };
    vec![
        Line::from(Span::styled("Start Here", section)),
        Line::from(""),
        row(
            "Ctrl-p".to_string(),
            "Search every action by name, see its keys, and run it (also `:palette`)",
        ),
        row(
            format!("{leader} z Z d"),
            "Prefix keys: pause after one to see what can follow",
        ),
        Line::from(""),
        Line::from(Span::styled("Layout", section)),
        Line::from(""),
        row(
            format!("{leader}< {leader}>"),
            "Move the side-by-side divider (or drag it; `:set split N`)",
        ),
        row(
            format!("{leader}[ {leader}]"),
            "Narrow / widen the file tree (or drag its border; `:set treewidth N`)",
        ),
        row(format!("{leader}0"), "Reset the divider and the tree width"),
        row(
            format!("{leader}z"),
            "Zen mode: hide every panel but the diff; again restores them",
        ),
        row(
            format!("{leader}w"),
            "Ignore whitespace changes (also `:ignorews`)",
        ),
        row(
            "zH zL".to_string(),
            "Pan half a column left / right (also in the code view)",
        ),
        row(
            "zs ze".to_string(),
            "Pan to the line start / to the end of the longest line",
        ),
        row(
            "zw".to_string(),
            "Wrap long lines, or go back to panning them (also `:wrap`, and in the code view)",
        ),
        Line::from(""),
    ]
}

/// The embedded editor's own keys and commands, listed under `:edit` in a
/// tuicr that has an embedded editor. In one without they would describe
/// an editor the binary lacks, as the palette's rows would
/// (`App::palette_offers`).
fn embedded_editor_lines() -> Vec<Line<'static>> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let row = |keys: &'static str, desc: &'static str| {
        Line::from(vec![Span::styled(keys, bold), Span::raw(desc)])
    };
    vec![
        Line::from(Span::raw(
            "  e and :edit open the file inside tuicr, in the embedded editor (Helix):",
        )),
        row(
            "  Ctrl-g    ",
            "Leave the editor for the review; it keeps its buffers (so does :q there)",
        ),
        row(
            "  tuicr --helix-setup",
            "  In a shell, once: install its themes and syntax grammars",
        ),
        row(
            "  :set embedded_editor[!]",
            "  Open files in the embedded editor / toggle",
        ),
        row("  :set noembedded_editor", "  Open files in $EDITOR"),
        row(
            "  :q!       ",
            "Quit even with unsaved buffers in the embedded editor",
        ),
    ]
}

pub fn render_help(frame: &mut Frame, app: &mut App) {
    let theme = &app.theme;
    let leader = leader_display(app.leader_key);
    // Center over the diff pane (matches the submit-modal anchoring) so the
    // file list doesn't tug the popup's visual centre off to one side. Fall
    // back to the full frame when no diff area is laid out yet.
    let anchor = app.diff_area.unwrap_or(frame.area());
    let area = centered_rect(80, 90, anchor);

    // Clear the area behind the popup
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" Help (j/k scroll, h/l pan, / search) - Press ? or Esc to close ")
        .borders(Borders::ALL)
        .style(styles::popup_style(theme))
        .border_style(styles::border_style(theme, true));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut help_text = start_here_lines(leader);
    help_text.extend(vec![
        Line::from(Span::styled(
            "Navigation",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Scroll down/up"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-e/y  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Scroll view down/up"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-d/u  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Half page down/up"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-f/b  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Full page down/up"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-l    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Redraw the whole screen (works in every mode)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  g/G       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Go to first/last file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  {N}G      ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Go to source line N in current file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  {/}       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to prev/next file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  [/]       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to prev/next hunk"),
        ]),
        Line::from(vec![
            Span::styled(
                "  n/N       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Next/previous change (next/previous match while a search is highlighted)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  m/M       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to next/previous comment"),
        ]),
        Line::from(vec![
            Span::styled(
                "  /         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Search within diff (case-insensitive regex)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear search highlighting"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Expand/collapse context (20 lines)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  S-Enter   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Expand/collapse all hidden context"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Tab/S-Tab ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle focus next/previous panel"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}h/{leader}l     "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move focus left/right (side-by-side: between the two sides)"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}k/{leader}j     "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move focus up/down between panes"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}e        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle file list visibility"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}s        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle commit selector visibility (also `:set commits!`)"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}f        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle single-file view (also `:focus` / `:f`)"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}n        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle relative line numbers (also `:set relativenumber!`)"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}r        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Repo switcher: jump to a recently opened repository (also `:repos`; Enter flips to the previous one)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  h/l       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Scroll diff left/right (or ←/→)"),
        ]),
        Line::from(vec![
            Span::styled("  h/← at 0 ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw("Reveal + focus file list"),
        ]),
        Line::from(vec![
            Span::styled(
                "  l/→ in list",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Hide list + focus diff"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            format!("Single-file view (`:focus`, `:f`, {leader}f)"),
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(Span::raw(
            "  One file at a time. }/{ switch files, ]/[ walk across hunks. Default in `--all-files`.",
        )),
        Line::from(Span::raw(single_file_edge_help(
            app.supports_keyboard_enhancement,
        ))),
        Line::from(""),
        Line::from(Span::styled(
            "Commit Selector (multi-commit reviews)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(Span::raw(
            "  ✓ marks commits covered by your latest submitted review.",
        )),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Navigate commits"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Space/Enter",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Toggle commit selection (updates diff)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  (/)       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cycle through individual commits"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Return focus to diff"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Blame and History",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  <leader>a ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Toggle the blame gutter: `sha author age` on every line (also `:blame`, `:set blame!`)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :history-log",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                " Commits touching the file under the cursor, in the log pane (Esc there clears)",
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Code View (the whole file, with blame, the folder tree and history)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  <leader>v ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Open the file under the cursor in the code view, and come back to the review (also `:code`)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>H ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "The same, with the file's history open underneath (also `:history`)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  \u{21b5} / p     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Show the file as of the commit that last changed the line / as it was before that commit",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-o  < ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Back to the last place (also Alt-\u{2190}, Backspace); Ctrl-i, > or Alt-\u{2192} goes forward again",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  H         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "File history: j/k shows each revision, \u{21b5} keeps it, o reviews that commit",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  a  w  Y   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Blame gutter on/off / back to the review's revision / copy the line's commit id",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  c  i  dd  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Comment on the cursor line (any file; the diff shows it too) / edit / delete it",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  f  *  y   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Find in files / find a word of the line everywhere (follow a function) / copy the review",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  ] [  } {  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Next / previous changed block in the file / changed file of the review",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  F  /  :N  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Go to a file by name / search the file (n, N) / go to line N",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Tab  h l  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Move between the tree, the file and the history; in the tree \u{21b5} opens, h/l fold",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  e         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Edit the file at the cursor line; leaving the editor comes back here",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  q  Esc    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Back to the review, where it was / step out (prompt, history, tree, then the review)",
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Find in Files",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  :find <text>",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Search the working tree (rg, or git grep), in the background; f prompts"),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>F ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("The last results again, on the hit last opened (or prompt)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>m M",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Next / previous match in any file (:cnext / :cprev)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>*  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Find a word of the cursor line in every file (whole word)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Tab / l    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cursor in the preview: j/k lines, w/b or h/l words, \u{21b5} opens that line"),
        ]),
        Line::from(vec![
            Span::styled(
                "  * / ^o     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Find the word at the hit or cursor everywhere / back to the search before"),
        ]),
        Line::from(vec![
            Span::styled(
                "  \u{21b5} / e     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Open the hit in the code view, or the diff (else $EDITOR) / always the editor",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  /  Esc    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("New search / back to the diff or code view (<leader>F brings them back)"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Code Intelligence (C/C++)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  <leader>d ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Go to the definition of a symbol on the cursor line (also `:def [name]`); clangd starts on first use",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>u ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("List its usages (also `:usages [name]`, `:refs`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>i ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Show its type or signature (also `:info [name]`, `:hover`); `:info!` shows everything",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  1-9 a-z   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Pick the symbol when the line has several (Enter = first, Esc cancels); a click on the line picks the one under it",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  \u{21b5} / e     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "In a result list: jump in the diff (or open $EDITOR at line and column) / always the editor",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :lsp      ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Status: clangd, the compile database in use, where the state lives; `:lsp restart`, `:lsp stop`",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :lsp cmake",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                " Configure with CMake outside the repository to get a compile database (`:lsp cmake -G Ninja ...`)",
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Local Changes (staged / unstaged reviews)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  s / u     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Stage / unstage the file under the cursor (diff or file tree)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  S / U     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Stage the hunk under the cursor / unstage it (from the staged view)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  X         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Discard the hunk under the cursor (asks first); `:discard` drops the whole file",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :commit   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Commit the index: opens the message box (`:commit <msg>` inline; `:commit!` amends)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :amend    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Amend HEAD. Away from a working-tree review it rewords HEAD's message only, as `<leader>R` does from anywhere",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :stash    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Stash the tree (`:stash <msg>`); `:stash pop` restores; `:stashes` lists (pop / apply / drop)",
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Changes Window (working tree status)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(Span::raw(
            "  Conflicts, staged, unstaged and untracked paths in the file tree's place. Submodules show",
        )),
        Line::from(Span::raw(
            "  their state (\u{2191}N new commits, modified, untracked) with their own changes nested under them.",
        )),
        Line::from(vec![
            Span::styled(
                "  <leader>t ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the window, focus it, or hide it when focused (`:changes` / `:status`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  j / k     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move; the diff follows the file after a short pause. Enter opens it and focuses the diff"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Space     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Stage an unstaged / untracked entry, unstage a staged one (`s` / `u` do one or the other)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  a / A     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Stage / unstage everything in the cursor's worktree (a submodule from its rows)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  X         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Discard the entry (asks first); a submodule row goes back to its recorded commit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  c / C     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Commit / amend the cursor's worktree; on a submodule's rows the commit lands inside it"),
        ]),
        Line::from(vec![
            Span::styled(
                "  h / l o/O ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Fold / unfold a group or a submodule's rows; every group. `r` re-reads the status"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Log Pane (persistent commit graph)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(Span::raw(
            "  The commit graph docked above the diff. Resting the cursor on a commit previews its diff.",
        )),
        Line::from(vec![
            Span::styled(
                "  <leader>g ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Go to the log pane: open it, focus it, or hide it when focused (`:log` toggles)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  <leader>+/-",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Grow / shrink the pane (also `:set logheight N`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  j/k g/G   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move the cursor (previews the commit)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Space     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle the commit in the pick set"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Load the picks (or the cursor commit) as the review"),
        ]),
        Line::from(vec![
            Span::styled(
                "  p / b / s ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cherry-pick picks / rebase onto cursor / squash picks"),
        ]),
        Line::from(vec![
            Span::styled(
                "  c         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Check out the cursor commit's branch (or the commit, detached); v revert, R reword, D drop, f fixup, x reset, y copy hash",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  t / T     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Tag the cursor commit: t lightweight (a name only), T annotated (asks for a message; `:tag -a NAME -m MSG` inline)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  x         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Reset the branch to the cursor commit: k keep (uncommitted changes stay), h hard (discards them, saved as a stash), m mixed, s soft",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :undo     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Put the branch back after a reset or rebase (again reverses it); otherwise undo the last commit",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "            ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Uncommitted changes come along on a switch, reset or rebase; files in the way are stashed and put back (it asks first)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  n         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("New branch at the cursor commit (prompts `:branch <name>`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  F         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Fetch every remote (as `:fetch`) and refresh the log"),
        ]),
        Line::from(vec![
            Span::styled(
                "  S         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Show one branch: pick it from the list (Esc clears the filter)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  a         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Abort the in-progress merge / cherry-pick / rebase / revert (also `:abort`; `:continue` / `:skip` finish it); `:fetch`, `:pull`, `:pull!`, `:push` (previews), `:push!` (force with lease) run remotes in the background",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  B         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Branch picker (also `<leader>b`, `:branches`): tab picks, ctrl-d compares, ctrl-o logs; `:compare A B` loads A...B",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  /         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Filter the log as you type: words match the message, `author:`, `path:`, `branch:`; Esc clears",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Return focus to diff"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Review Target Selector",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  Tab/S-Tab ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Switch tabs"),
        ]),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move row"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Space     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle pick \u{00b7} non-contiguous picks OK (no-op on PR tab)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open selected target or load more"),
        ]),
        Line::from(vec![
            Span::styled(
                "  p         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cherry-pick selected/cursor commits onto current branch"),
        ]),
        Line::from(vec![
            Span::styled(
                "  b         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Rebase current branch onto the cursor commit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  s         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Squash selected range (ending at HEAD) into one commit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  /         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Local filter for current tab"),
        ]),
        Line::from(vec![
            Span::styled(
                "  r         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle PRs requesting your review"),
        ]),
        Line::from(vec![
            Span::styled(
                "  a         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Show/hide empty saved reviews (Sessions tab)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  dd        ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Delete saved review, with confirm (Sessions tab)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Return to the diff"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}r {leader}b {leader}p  "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Repo switcher / branch picker / command palette, over the selector"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            format!("Repo Switcher ({leader}r, `:repos`)"),
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  type      ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Filter by name or path: words in any order, letters in order (`tcr` finds tuicr)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Up/Down   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Move (also Ctrl-p / Ctrl-n; PageUp / PageDown move ten)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Switch to the repository, as if tuicr were quit and started there (the review is saved first)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-x    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Remove the repository from the list (the repository is not touched)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-f    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Fetch all: every remote of every listed repository, in the background (also `:fetchall`)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  Ctrl-u    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear the filter (Backspace deletes a character)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear the filter, then close"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Merge Conflicts (`:merge`, or Enter on the conflicts row)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  n/N or ]/[",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Next/previous conflict"),
        ]),
        Line::from(vec![
            Span::styled(
                "  }/{       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Next/previous conflicted file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  o / t / b ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Take ours / theirs / both for the focused conflict"),
        ]),
        Line::from(vec![
            Span::styled(
                "            ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("A submodule, a deleted path or a binary file takes o / t whole"),
        ]),
        Line::from(vec![
            Span::styled(
                "  h / l     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Pan long lines, all three panes together"),
        ]),
        Line::from(vec![
            Span::styled(
                "  u         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Reset the focused conflict to unresolved"),
        ]),
        Line::from(vec![
            Span::styled(
                "  e         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Hand-edit in $EDITOR (writes picks, reloads on exit)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  w         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Write file; stages when resolved, then prompts to commit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Back (press twice to discard unsaved picks)"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Submit Action Picker (PR mode)",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Navigate review events"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Submit the selected event"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cancel"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "File Tree",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  Space     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle expand directory"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Expand dir / Jump to file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  o         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Expand all directories"),
        ]),
        Line::from(vec![
            Span::styled(
                "  O         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Collapse all directories"),
        ]),
        Line::from(vec![
            Span::styled(
                "  i         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Filter to files matching a regex (hides others from tree + diff)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  e         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Filter out files matching a regex"),
        ]),
        Line::from(vec![
            Span::styled(
                "  I/E       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear the include/exclude filter"),
        ]),
        Line::from(vec![
            Span::styled(
                "  /         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Search file paths; n/N step matches (selection only)"),
        ]),
        Line::from(Span::raw(
            "  Patterns are case-insensitive and match the whole relative path.",
        )),
        Line::from(Span::raw(
            "  :set noreviewed hides files already marked reviewed.",
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Comment Navigator",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Navigate comments"),
        ]),
        Line::from(vec![
            Span::styled(
                "  h/l       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Scroll comment rows left/right"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to selected comment"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Review Actions",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  r         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle file reviewed"),
        ]),
        Line::from(vec![
            Span::styled(
                "  R         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle hunk reviewed"),
        ]),
        Line::from(vec![
            Span::styled(
                "  c         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Add line comment"),
        ]),
        Line::from(vec![
            Span::styled(
                "  C         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Add file comment"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("  {leader}c        "),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Add review comment"),
        ]),
        Line::from(vec![
            Span::styled(
                "  i         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Edit comment at cursor"),
        ]),
        Line::from(vec![
            Span::styled(
                "  dd        ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Delete comment at cursor"),
        ]),
        Line::from(vec![
            Span::styled(
                "  y         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Copy all comments (the review) to clipboard; a mouse selection if there is one"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Y         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Copy comment at cursor to clipboard"),
        ]),
        Line::from(vec![
            Span::styled(
                "  e         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open focused file in editor config / $EDITOR"),
        ]),
        Line::from(Span::raw(
            "  Lines you change there get the edit tint (blue) and \u{258c}; \u{25b4} marks deletions.",
        )),
        Line::from(vec![
            Span::styled(
                "  v/V       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Enter visual mode for range comments"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Visual Mode",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  j/k       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Extend selection down/up"),
        ]),
        Line::from(vec![
            Span::styled(
                "  c/Enter   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Create comment for selected range"),
        ]),
        Line::from(vec![
            Span::styled(
                "  s         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Suggest changes to selected code"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Esc/v/V   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cancel visual selection"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Comment Mode",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        comment_mode_row("Tab/S-Tab", "Cycle comment type next/previous"),
        comment_mode_row("Enter", "Save comment"),
        comment_mode_row("Ctrl-S", "Save comment"),
        comment_mode_row("Shift-Enter/Alt-Enter/Ctrl-J", "Insert newline"),
        comment_mode_row("Up/Down", "Previous/next displayed row (default editor)"),
        comment_mode_row("Ctrl-A/E", "Line start/end"),
        comment_mode_row("Ctrl/Alt-Left/Right", "Word left/right"),
        comment_mode_row("Cmd-Left/Right", "Line start/end (macOS)"),
        comment_mode_row("Esc/Ctrl-C", "Cancel"),
        comment_mode_row(
            "comment_vim",
            if app.comment_vim_enabled {
                "Vim ON (i/a:insert Esc:normal hjkl dd/ciw/x u; S-Enter:save S-Esc:discard :w/:q)"
            } else {
                "Set comment_vim=true (or :vim) for vim modal editing"
            },
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Commands",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  :{N}      ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to new-side line N in current file"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :o{N}     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Jump to old-side line N in current file (matches deletions)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Tab       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Complete or cycle command names in the : prompt"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :w        ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Save review session"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :e        ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Reload diff files and comments (in PR mode: refetch PR; may switch session)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :edit     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open focused file in editor config / $EDITOR"),
        ]),
    ]);
    if app.editor_pane_installed() {
        help_text.extend(embedded_editor_lines());
    }
    help_text.extend(vec![
        Line::from(vec![
            Span::styled(
                "  :local    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Compare a commit range with your working tree; again goes back"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :clearedits",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Forget lines edited in $EDITOR (drops the edit tint)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :clip     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Copy all comments (the review) to clipboard"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :copy-url ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Copy the open PR URL to clipboard (PR mode)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :wrap     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle line wrap in the diff and the code view (also `zw`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set mouse!",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Hand the mouse to the terminal (drag selects text) or back"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :help     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open this help screen"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :messages ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open full details for the current error"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :summary  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Pending comments; j/k select, dd delete, Enter jumps"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :stage    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Stage reviewed files"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :diff     ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle unified/side-by-side diff view"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :theme    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the theme picker; :theme <name> applies directly"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :focus    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("Toggle single-file view (alias `:f`, {leader}f)")),
        ]),
        Line::from(vec![
            Span::styled(
                "  :targets  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the review target selector"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :commits  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the selector on Local (commits, staged/unstaged)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :prs      ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the selector on Pull Requests"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :repos    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(
                "Repo switcher: jump to a recently opened repository (alias `:repo`, {leader}r)"
            )),
        ]),
        Line::from(vec![
            Span::styled(
                "  :repo <path>",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" Open the repository at a path (`~` works, Tab completes directories)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :fetchall ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Fetch every remote of every recent repository in the background; failures are in `:console`",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :merge    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open the merge conflict view (alias `:conflicts`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :comments unresolved",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Show unresolved remote comments (PR mode, default)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :comments all",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Show all remote comments incl. resolved/outdated"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :comments hide",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Hide remote comments in PR mode"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :submit       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(
                "Pick a review event from a menu (Comment / Approve / Request changes / Draft)",
            ),
        ]),
        Line::from(vec![
            Span::styled(
                "  :submit comment",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Submit a COMMENT review (skips the picker, shows confirm modal)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :submit approve",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Submit an APPROVE review to the forge"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :submit request-changes",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Submit a REQUEST_CHANGES review to the forge"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :submit draft",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Push a pending (draft) review to the forge"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set idecolors[!]",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Side-by-side colours by change: modified, added, removed"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set noidecolors",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Side-by-side colours by side: old red, new green"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set relativenumber[!]",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Enable/toggle relative rendered-row numbers"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set norelativenumber",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Disable relative rendered-row numbers"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set commits",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Show inline commit selector"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set nocommits",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Hide inline commit selector"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set commits!",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Toggle inline commit selector"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :set reviewed",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  Show files marked reviewed (noreviewed hides, reviewed! toggles)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :clear    ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear all comments and reviewed marks"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :clearc   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Clear comments only"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :q        ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Quit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :wq       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Save and quit"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :version  ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Show tuicr version"),
        ]),
        Line::from(vec![
            Span::styled(
                "  :update   ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Check for updates"),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "  /         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Search within this help (case-insensitive)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  n/N       ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Next/previous help search match"),
        ]),
        Line::from(vec![
            Span::styled(
                "  ?         ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle this help"),
        ]),
    ]);

    // Update help state with total lines and viewport height
    let total_lines = help_text.len();
    let viewport_height = inner.height as usize;
    app.help_state.total_lines = total_lines;
    app.help_state.viewport_height = viewport_height;
    app.help_state.viewport_width = inner.width as usize;
    app.help_state.max_line_width = help_text.iter().map(Line::width).max().unwrap_or(0);
    let max_horizontal_offset = app.help_state.max_horizontal_offset();
    app.help_state.horizontal_offset = app.help_state.horizontal_offset.min(max_horizontal_offset);
    app.help_state.searchable_lines = help_text
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

    // Calculate if we can scroll
    let can_scroll_up = app.help_state.scroll_offset > 0;
    let can_scroll_down = app.help_state.scroll_offset + viewport_height < total_lines;

    // Apply scroll offset
    let visible_lines: Vec<Line> = help_text
        .into_iter()
        .enumerate()
        .skip(app.help_state.scroll_offset)
        .take(viewport_height)
        .map(|(line_idx, line)| {
            if app.help_state.current_match_line == Some(line_idx) {
                line.style(styles::selected_style(theme))
            } else {
                line
            }
        })
        .collect();

    let paragraph = Paragraph::new(visible_lines)
        .style(styles::popup_style(theme))
        .scroll((
            0,
            app.help_state.horizontal_offset.min(u16::MAX as usize) as u16,
        ));
    frame.render_widget(paragraph, inner);

    // Render scroll indicators
    let indicator_style = styles::help_indicator_style(theme);

    if can_scroll_up {
        let up_indicator = Paragraph::new(Line::from(Span::styled("▲ more", indicator_style)));
        let up_area = Rect {
            x: inner.x + inner.width.saturating_sub(8),
            y: inner.y,
            width: 7,
            height: 1,
        };
        frame.render_widget(up_indicator, up_area);
    }

    if can_scroll_down {
        let down_indicator = Paragraph::new(Line::from(Span::styled("▼ more", indicator_style)));
        let down_area = Rect {
            x: inner.x + inner.width.saturating_sub(8),
            y: inner.y + inner.height.saturating_sub(1),
            width: 7,
            height: 1,
        };
        frame.render_widget(down_indicator, down_area);
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::vertical([Constraint::Percentage(percent_y)]).flex(Flex::Center);
    let horizontal = Layout::horizontal([Constraint::Percentage(percent_x)]).flex(Flex::Center);
    let [area] = vertical.areas(area);
    let [area] = horizontal.areas(area);
    area
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthChar;

    #[test]
    fn should_substitute_a_visible_glyph_for_a_whitespace_leader() {
        // given
        let leader = ' ';
        // when
        let displayed = leader_display(leader);
        // then
        assert_eq!(displayed, '\u{2423}');
    }

    #[test]
    fn should_leave_an_ordinary_leader_unchanged() {
        // given
        let leader = ',';
        // when
        let displayed = leader_display(leader);
        // then
        assert_eq!(displayed, ',');
    }

    #[test]
    fn should_keep_the_substitute_one_display_column_wide() {
        // given
        let leader = '\t';
        // when
        let displayed = leader_display(leader);
        // then
        assert_eq!(displayed.width(), Some(1));
    }

    #[test]
    fn should_mention_the_walk_to_the_next_file_when_key_releases_are_reported() {
        // given
        let supports_keyboard_enhancement = true;
        // when
        let help = single_file_edge_help(supports_keyboard_enhancement);
        // then
        assert_eq!(
            help,
            "  j/k stop at the file's edges. Release and press again to walk on."
        );
    }

    #[test]
    fn should_not_mention_the_walk_when_key_releases_are_not_reported() {
        // given
        let supports_keyboard_enhancement = false;
        // when
        let help = single_file_edge_help(supports_keyboard_enhancement);
        // then
        assert_eq!(help, "  j/k stop at the file's edges.");
    }

    #[test]
    fn should_align_comment_mode_descriptions_after_the_key_column() {
        let keys = [
            "Tab/S-Tab",
            "Enter",
            "Ctrl-S",
            "Shift-Enter/Alt-Enter/Ctrl-J",
            "Ctrl-A/E",
            "Ctrl/Alt-Left/Right",
            "Cmd-Left/Right",
            "Esc/Ctrl-C",
            "comment_vim",
        ];

        let description_columns: Vec<usize> = keys
            .iter()
            .map(|key| {
                comment_mode_row(key, "description").spans[0]
                    .content
                    .width()
            })
            .collect();

        assert!(description_columns.iter().all(|&column| column == 31));
    }
}
