# Keybindings

Full reference. Press `?` inside tuicr for an in-app version of this list.

## Discovering keys

| Key | Action |
|-----|--------|
| `Ctrl-p` | Command palette (also `<leader>p`, `:palette`, `:actions`). Type words from an action's name, group, or keys (`stage hunk`, `push`, `zen`); every word must match. The focused pane's actions rank first. `↑` / `↓` (or `Ctrl-n` / `Ctrl-p`, `Ctrl-j` / `Ctrl-k`) move, `Enter` runs, `Esc` clears the query, then closes |
| `<leader>`, `z`, `Z`, `d` | Prefix keys. Press one and a popup lists every key that can follow it and what each does |

The palette runs an action by focusing the pane it belongs to (log, file tree,
diff) and replaying its keys, so a palette run behaves exactly like typing them.
Actions that take an argument (`:tag NAME`, `:set split N`) open the command
line pre-filled. `:` completions show each command's description. The status
bar lists the focused pane's keys, dropping the least important to fit the
width, and always ends with `^p actions`.

`<leader>` defaults to `;`. Override it with `leader = ","` in `~/.config/tuicr/config.toml`.

## Navigation

| Key | Action |
|-----|--------|
| `j` / `↓` | Scroll down |
| `k` / `↑` | Scroll up |
| `h` / `←` | Scroll left |
| `l` / `→` | Scroll right |
| `zH` / `zL` | Pan half a column left / right |
| `zs` / `ze` | Pan to the line start / to the end of the longest line on screen |
| `zw` | Wrap long lines, or go back to panning them (also `:wrap`) |
| `Ctrl-d` / `Ctrl-u` | Half page down / up |
| `Ctrl-f` / `Ctrl-b` | Full page down / up |
| `g` / `G` | Go to first / last file |
| `{N}G` | Go to source line N in current file |
| `{N}{motion}` | Vim-style count prefix — repeats `j` / `k` / `h` / `l` / `{` / `}` / `[` / `]` / `n` / `N` `N` times |
| `{` / `}` | Jump to previous / next file |
| `[` / `]` | Jump to previous / next hunk |
| `n` / `N` | Jump to next / previous change (a run of added or deleted lines; context between two edits splits a hunk into two changes). In single-file view it crosses into the next / previous file. While a search is highlighted, `n` / `N` step search matches instead |
| `m` / `M` | Jump to next / previous comment |
| `/` | Search within diff (case-insensitive regex); matches on diff content are highlighted and the status bar shows the `[current/total]` position (headers, comments, and PR info are searchable but not highlighted) |
| `n` / `N` (search highlighted) | Next / previous search match (wraps around) |
| `Esc` | Clear search-match highlighting; `n` / `N` go back to stepping changes |
| `f` | Find in files: opens the command line with `find ` (also in the file tree and changes window; the log pane keeps `f` for fixup) |
| `Enter` | Expand or collapse hidden context between hunks |
| `zt` | Scroll cursor to top of screen |
| `zz` | Center cursor on screen |
| `zb` | Scroll cursor to bottom of screen |
| `Ctrl-l` | Clear and redraw the whole screen |

`Ctrl-l` works in every mode, including while typing a comment, a `:` command or
a search. Use it when the terminal leaves stale text on screen, for example after
a font size change in a window that wasn't visible. tuicr also redraws in full
whenever the terminal reports a resize.

## Diff search

Diff `/` search uses the Rust `regex` syntax, case-insensitively by default,
like the file-tree include/exclude filters. For example, `foo|bar` matches either
word, `^fn\s+` finds function declarations, and `foo\.bar` matches a literal dot.
Plain-text searches keep their existing Unicode case folding. The same compiled
pattern drives navigation and highlighting in both diff layouts; side-by-side
columns are matched independently. Zero-width matches (such as `^`) are navigable
but have no characters to highlight. An invalid expression reports an error
without moving the cursor or replacing the previous valid search; it clears the
highlighting, so `n` / `N` step changes until the next search. File-tree and
help `/` searches remain text searches.

## Reading a diff comfortably

Long lines don't wrap by default. Both side-by-side columns pan together
(`h` / `l`, `zH` / `zL`, `zs` / `ze`, or a horizontal trackpad swipe). A `›` at
a column's right edge means the line continues past it, and a `‹` in the
gutter means text has scrolled off the left. File and hunk headers stay put.

`zw` wraps them instead, and `zw` again goes back to panning; the cursor line
stays where it is on the screen. `wrap = true` in the config starts that way.
A wrapped line can be taller than the window (a minified file, a long JSON
row). `j` / `k`, `Ctrl-e` / `Ctrl-y`, the paging keys and the wheel then move
through it row by row before they go on to the next line. While its start is
above the window, its line number stays on the top row with a `‹` beside it.

In side-by-side view a change is coloured by what happened to the line. A
removed line and the line that replaced it share one colour on both sides
(blue in most themes), with the words that differ brighter. A line that was
only added is green, and one that was only removed is grey. The colour runs
through the line-number gutters, so a change is one band from edge to edge.
On the cursor line the code takes the cursor-line tint and the gutters keep
the change colour.
`:set noidecolors` (config `ide_colors = false`) colours by side instead: the
old column red, the new one green, each with a `▌` marker.

Inside a change, each line sits beside the line most like it. When one edited
line comes with ten new ones, the old line is shown against its edit, not
against whatever was inserted first. Lines with no likely counterpart pair
from the top, and order is always kept.

The divider joins each change across the two columns. A removed line and the
line that replaced it share a band. When one side of a change has more lines
than the other, the shorter side is padded with blank rows. The first blank
row of a run is where the change folds: the longer side's band steps across
the divider and runs on as a thin rule over the blank row. The rule sits
between the two lines on that side where the extra lines were removed or will
be added. On the rows below it the band stays on its own side.

To give the code more room:

- Drag the `│` divider, or use `<leader><` / `<leader>>`, to give the side
  you're reading more width (`:set split 65`; `split = 65` in config)
- Drag the file tree's right border, or use `<leader>[` / `<leader>]`
  (`:set treewidth 12`)
- `<leader>z` hides every panel but the diff; press it again to restore them
- `<leader>w` ignores whitespace-only changes

A terminal app can't change its own font size; use your terminal's zoom
instead (`Cmd =` / `Cmd -` in Ghostty, iTerm2, and Terminal.app; `Ctrl =` /
`Ctrl -` on most Linux terminals). tuicr reflows on every resize.

## Help

Press `?` to open help.

| Key | Action |
|-----|--------|
| `/` | Search within help (case-insensitive) |
| `n` / `N` | Next / previous help search match |
| `j` / `k` | Scroll down / up |
| `q` / `?` / `Esc` | Close help |

## File tree

| Key | Action |
|-----|--------|
| `Space` | Toggle expand directory |
| `Enter` | Expand directory / jump to file in diff |
| `o` | Expand all directories |
| `O` | Collapse all directories |
| `i` | Filter to files matching a regex (include) |
| `e` | Filter out files matching a regex (exclude) |
| `I` | Clear the include filter |
| `E` | Clear the exclude filter |
| `/` | Search file paths (substring) |
| `n` / `N` | Next / previous file-path match |

These keys are only active while the file tree is focused — in the diff, `i` still
edits the comment at the cursor and `/` still searches the diff.

### Filtering

`i` and `e` take case-insensitive regexes matched against each file's **full
relative path** (`^src/`, `\.rs$`, `test|spec`). Both can be active at once:
include runs first, then exclude removes from what's left.

A filter is not just a tree view — hidden files also disappear from the diff
pane, from `{`/`}` file navigation, `[`/`]` hunk navigation, and from the file
and `+/-` counts in the header. The tree title reports how much is hidden
(`Files · 2/12 · 12 of 58`), and the active patterns show in its bottom border.

Enter applies, `Esc` cancels, `Ctrl-u` clears the line. Reopening a prompt
pre-fills the pattern already applied, so submitting an emptied buffer is the
same as `I` / `E`. An invalid regex reports the error and leaves the prompt open
so it can be fixed. Comments on hidden files are not deleted and still export —
filters are a view, not an edit.

Filters are session-local: they are not written to the review session and reset
when tuicr restarts, but they survive a `:e` reload.

### Hiding reviewed files

`:set noreviewed` / `:set reviewed` / `:set reviewed!` (or the bare `:reviewed`)
hide or show files already marked reviewed with `r`. There is deliberately no
single-key binding: `H` is a vim motion, and this is a command-only feature. Like
`i` / `e`, hidden files leave the tree, the diff pane, `{`/`}` and `[`/`]`
navigation, `/` search, and the `+/-` counts in the header — so the header reports
the diff still left to review.

Two things stay deliberately unaffected. The tree title keeps counting reviewed
files in its `reviewed/total` fraction, since scoping it to the visible rows would
collapse it to `0/n` exactly when progress matters most; the bottom border carries
a `reviewed hidden` cue instead. And a file whose hunks are individually marked
with `R` is not hidden — only the file-level `r` flag counts.

While hiding, `r` becomes a burn-down loop: marking the file you are reading moves
you to the next unreviewed file, wrapping at the end. A hidden file cannot be
un-reviewed, because `r` can no longer reach it — `:set reviewed` brings it back.
Start a session with them hidden via `show_reviewed = false` in `config.toml`.

### Search

`/` moves only the tree selection to the next matching path, expanding collapsed
parents as needed, and leaves the diff viewport where it was — press `Enter` to
jump the diff there. `n` / `N` step matches and wrap around. Search only ever
considers files that pass the active filters.

## Panel focus

| Key | Action |
|-----|--------|
| `Tab` / `Shift-Tab` | Cycle focus forward / backward between file list (or the changes window in its place), comment navigator, diff, and commit selector |
| `<leader>h` | Move focus one panel left (side-by-side: new side → old side → file list) |
| `<leader>l` | Move focus one panel right (side-by-side: file list → diff → old side → new side) |
| `<leader>k` | Move focus up (comments to files, or diff/files to commit selector when visible) |
| `<leader>j` | Move focus down (files to comments when visible, otherwise diff) |
| `<leader>e` | Toggle file list visibility |
| `<leader>s` | Toggle commit selector visibility (also `:set commits!`) |
| `<leader>g` | Go to the log pane: opens it (focused) when hidden, focuses it when open, hides it when it already has focus. `:log` / `:set log!` toggle visibility only |
| `<leader>t` | Go to the changes window (working tree status, in the file tree's place): opens it focused, focuses it, or hides it when it already has focus. `:changes` / `:status` do the same; `:set changes` / `:set nochanges` set visibility |
| `<leader>+` / `<leader>-` | Grow / shrink the log pane (also `:set logheight N`) |
| `<leader>b` | Open the branch picker (also `:branches`) |
| `<leader>r` | Open the [repo switcher](#repo-switcher): jump to a repository tuicr was opened in before (also `:repos`). `<leader>r` `Enter` flips between the last two |
| `<leader>F` | Find in files: brings the last results back, on the hit last opened; with none, opens the command line with `find ` (`f` always prompts in the diff, file tree and changes window) |
| `<leader>m` / `<leader>M` | Next / previous match of the last find in files, in whichever file (also `:cnext` / `:cprev`). See [Find in files](#find-in-files) |
| `<leader>*` | Find a word of the cursor line in every file, as a whole word: the word clicked on, the line's only one, or one picked from a prompt |
| `<leader>a` | Toggle the blame gutter (also `:blame`, `:set blame!`) |
| `<leader>A` | Load the commit that last changed the cursor line as the review (also `:blame-commit`); works with the gutter off |
| `<leader>v` | Open the file under the cursor in the [code view](#code-view): the whole file with its blame, and the project's folder tree beside it (also `:code`). The same key comes back to the review |
| `<leader>H` | The code view with the file's history open underneath (also `:history`) |
| `<leader>d` | Go to the definition of a symbol on the diff cursor line (C/C++; also `:def`). See [Code intelligence](#code-intelligence-cc) |
| `<leader>u` | List the usages of a symbol on the diff cursor line (C/C++; also `:usages`, `:refs`) |
| `<leader>i` | Show the type or signature of a symbol on the diff cursor line (C/C++; also `:info`, `:hover`) |
| `<leader><` / `<leader>>` | Move the side-by-side divider left / right (also `<leader>,` / `<leader>.`, `:set split N`, or drag the `│`) |
| `<leader>[` / `<leader>]` | Narrow / widen the file tree (also `:set treewidth N`, or drag its border) |
| `<leader>0` | Reset the divider to 50/50 and the file tree to 20% |
| `<leader>z` | Zen mode: hide the file tree and the log pane; again restores them (also `:zen`) |
| `<leader>w` | Toggle ignore-whitespace and reload the diff (also `:ignorews`, `:set ignorews` / `:set noignorews`) |
| `<leader>n` | Toggle relative line numbers (also `:set relativenumber!`) |
| `Enter` | Select file (when file list is focused) |

## Comment navigator

Shown below the file tree when local comments or visible remote PR threads exist.

| Key | Action |
|-----|--------|
| `j` / `k` | Move selection |
| `h` / `l` | Scroll rows left / right |
| `Enter` | Jump to selected comment |

## Review actions

| Key | Action |
|-----|--------|
| `r` | Toggle file reviewed |
| `R` | Toggle hunk reviewed |
| `c` | Add line comment (or file comment if not on a diff line) |
| `C` | Add file comment |
| `<leader>c` | Add review comment |
| `v` / `V` | Enter visual mode for range comments |
| `dd` | Delete comment at cursor |
| `i` | Edit comment at cursor (vim: text cursor at start) |
| `A` | Edit comment at cursor with text cursor at end (vim mode only) |
| `e` | Open focused file in the embedded editor, or in `$EDITOR` when that is off |
| `y` | Copy all comments (the review) to clipboard. The hint line shows `y copy review (N)` once the review has a comment |
| `Y` | Copy the comment at cursor to clipboard |

`e` opens the file at the cursor's line, in the [embedded editor](#embedded-editor)
unless that is turned off or does not apply. `$EDITOR` gets the file then: terminal
editors (`vim`, `nvim`, `nano`, …)
take over the screen and tuicr reloads the diff once they exit. Windowed editors
(`code`, `cursor`, `zed`, `subl`, …) open in their own window while tuicr stays on
screen; reload with `:e` after editing. Adding `--wait` to the editor command opts a
windowed editor back into the blocking behaviour. Set the `editor` config key to
override `$EDITOR`.

Lines you change in the editor are highlighted in the diff, like an IDE's local
changes: a blue (violet in themes whose additions are already blue) row tint and a
`▌` in the sign column, with `▴` on the line that follows deleted lines. They are
measured against the file as it was just before tuicr first opened it in the
editor this session, so they keep accumulating across edits until `:clearedits`.
The status bar counts them, e.g. `Opened src/x.rs and reloaded 3 files · 4 lines
edited`. They show wherever the diff's new side is the working tree; a
commit-range review shows the commit instead, so `:local` switches it to the same
commits plus your working tree (and back). Theme keys `diff_edit` and
`diff_edit_bg` set the colours.

In PR review `e` opens the revision under review, not whatever the checkout
happens to hold. When the local file *is* that revision you get the real file and
your edits land in it; otherwise — wrong branch checked out, file added or deleted
by the PR, no checkout at all — tuicr writes a read-only copy of the PR's content
to a temp directory and opens that, so the text and the line the cursor sits on
match the diff. The status bar names which one you got, e.g.
`Opened src/main.rs @ 1a2b3c4 (read-only PR copy)`. Binary files are only opened
from the checkout, never copied.

### Embedded editor

`e` and `:edit` open the file in [Helix](https://helix-editor.com), running inside
tuicr and drawn over the whole window. It is Helix itself, not a look-alike:
it reads your own Helix `config.toml`, `languages.toml` and themes from
`~/.config/helix`, highlights with tree-sitter, starts language servers, and has its
pickers, splits and `:` commands. One part of `hx` is left out of the build: its git
integration. The change markers in the gutter, `]g` / `[g`, the changed-file picker
and the branch name in Helix's status line are not there; the review around it is
where changes show. Everything you type goes to the editor, `Ctrl-C` and `Ctrl-l`
included. Two things lead back to the review:

| Key | Action |
|-----|--------|
| `Ctrl-g` | Back to the review. The editor keeps its buffers, views and language servers |
| `:q`, `:wq`, `Ctrl-w q` on the last view | Back to the review, as closing the last view of `hx` ends it. `:q` refuses while a buffer is unsaved; `:q!` discards the unsaved buffers |

On the way back tuicr waits for saves still being written, then reloads the diff and
tints the lines you changed, exactly as after `$EDITOR`. A save that lands later (a
language server formatting on save can take a moment) refreshes the review when it
arrives; the status line then starts with `Saved`. The editor stays loaded for the
rest of the session, so the next `e` is instant and finds the buffers, cursor
positions and undo history where you left them.

What to know:

- **Set it up once**: `tuicr --helix-setup` installs Helix's queries and themes and
  builds the tree-sitter grammars into tuicr's data directory (see
  [CLI.md](CLI.md#embedded-editor-setup)). The grammars are what gives the editor
  syntax highlighting. While none is built, the editor's status line says which
  command to run every time a file is opened, and tuicr's says it again when you
  come back to the review.
- **Files that change under it.** The review, git or an agent can rewrite a file while
  the editor is hidden. Each `e` first reads every such file again, as long as its
  buffer has no unsaved changes. A buffer that does is kept as it is, the editor's
  status line says the file changed on disk, and Helix refuses a plain `:w` over it:
  `:reload` takes the file's text, `:w!` overwrites the file. (A file put back with
  an older modification time, as `mv backup file` or `cp -p` do, counts as changed
  too, but there Helix lets a plain `:w` through.)
- **Quitting tuicr** with unsaved buffers is refused, every time, with their names
  in the status line, until they are saved or the quit is forced. `e` goes back to
  them; `:q!` quits and discards them. A buffer whose `:w` is still being written
  (a formatter can take a second or two) is not unsaved: the quit waits for the
  write and is carried out when it has landed. Any key cancels that wait.
- **`:cd` in the editor** moves Helix (its file picker, relative paths, the
  language servers it starts from then on) and with it the working directory of the
  whole tuicr process. The review does not follow: it stays with the repository
  it is showing, and every git command it runs names that repository.
- **Switching repositories** (`<leader>r`, `:repo`) keeps the editor: its buffers
  stay open, unsaved ones included, and those still hold a quit back. The editor
  follows to the new repository, as if `:cd` had been typed in it, so its file
  picker and the language servers it starts from then on look there. Buffers from
  the repository that was left stay in the buffer list (`Space b`).
- **If the editor crashes** (a panic inside Helix), tuicr closes it, goes back to
  the review and says so in the status line. What the editor had not saved is lost,
  as when `hx` crashes; the review and its comments are not. Files open in
  `$EDITOR` from then on, until tuicr is restarted. The panic is logged to
  `panic.log` in tuicr's data directory.
- **`$EDITOR` still gets the file** when tuicr runs with `--stdout`, for a read-only
  PR copy, when `$EDITOR` is a windowed editor (tuicr stays on screen beside it
  anyway), and when the embedded editor cannot start; the status line says why in the
  last case. A Helix `config.toml` that does not parse is such a case: fix it and
  press `e` again.
- **Language servers** are started from tuicr's working directory, as `hx` does:
  the repository tuicr was started in or last switched to, so run tuicr inside the
  project. Where Helix asks whether to trust a
  workspace (by default one with its own `.helix/` config), the prompt is a menu:
  `Enter`, `Tab` and the arrows act on it, and any other key closes it without a
  decision.
- **Under zellij**, `Ctrl-g` is zellij's own lock key by default and never reaches
  tuicr. Rebind or unbind it in zellij, or leave the editor by closing its last view
  (`:q`).
- **Non-Latin keyboard layouts**: in a terminal with kitty key reporting, `Ctrl-g` is
  seen only while a layout that has `g` on that key is active. `:q` works either way.
- **Small windows**: below 20 columns by 6 rows the editor is not drawn; a notice
  says so until the window grows. Splits need more: two rows for each view stacked
  on another plus the command line, and four columns, a column apart, for each view
  beside another. In a window too small for the splits the notice says what they
  need; the editor still takes keys behind it, so `Ctrl-w o` (keep one view) brings
  it back, as does a larger window.
- **Symbolic links**: the editor names files by their resolved paths, as git names
  the repository, also when tuicr was started in a directory reached through a
  link.
- **Mouse** clicks, drags and the wheel go to the editor while it is on screen. A
  bracketed paste is inserted as one edit.

Turn it off with `:set noembedded_editor` for the session or `embedded_editor = false`
in `config.toml`; `e` then always uses `$EDITOR`. A tuicr built with
`cargo build --no-default-features` has no embedded editor at all, and does not need
rustc 1.90, which building Helix does.

## Visual mode

| Key | Action |
|-----|--------|
| `j` / `k` | Extend selection down / up |
| `c` / `Enter` | Create comment for selected range |
| `S` | Stage only the selected changed lines (working-tree and unstaged views); side-by-side rows stage both their deletion and addition |
| `U` | Unstage only the selected lines (staged view) |
| `s` | Start an editable suggestion prefilled with the selected code lines |
| `Esc` / `v` / `V` | Cancel selection |

Suggestions replace whole lines on the new side of a single diff hunk. Selections
across gaps (including deleted-only rows) or expanded context are rejected.
Unchanged context between added code blocks is included in the suggestion.
GitLab suggestions can include at most 100 lines above the final selected line.

## Comment mode

| Key | Action |
|-----|--------|
| `Tab` / `Shift-Tab` | Cycle comment type forward / backward (per `comment_types` order) |
| `Enter` / `Ctrl-Enter` / `Ctrl-s` | Save comment |
| `Shift-Enter` / `Ctrl-j` | Insert newline |
| `←` / `→` | Move cursor left / right |
| `↑` / `↓` | Move cursor up / down one displayed row (default editor) |
| `Ctrl-w` / `Alt-Backspace` / `Cmd-Backspace` | Delete word |
| `Ctrl-u` | Clear line |
| `Esc` / `Ctrl-c` | Cancel |

In the default editor, Up/Down move through wrapped rows and explicit newlines.
The cursor keeps its column where possible and restores it after crossing a
shorter row. Horizontal movement or editing sets the column for subsequent
vertical movement. Up/Down stop at the first or last row.

With `comment_vim = true` the box uses [`edtui`](https://github.com/preiter93/edtui)
modal editing (Normal/Insert/Visual: `hjkl`, `w`/`b`/`e`, `dd`/`D`/`ciw`/`x`,
`u`/`Ctrl-r`, visual `v`+`y`/`d`/`p`). From Normal mode `:w` (or `Enter` twice)
saves and `:q` (or `Esc`/`q` twice) cancels — the first press arms the action
and the header shows a confirm hint. `Alt-Enter` (Option+Enter) accepts and
`Alt-Esc` discards directly (no double-press) — Alt is the one modified
`Enter`/`Esc` that reaches the app across terminals, including browser/web
terminals like zellij web. `Tab` cycles the comment type in Normal
mode and inserts `comment_tab_width` spaces (default 4) in Insert mode; `Ctrl-s`
also saves.

## Commands

In command mode, `Tab` and `Shift-Tab` complete or cycle command names. After `:compare`,
`:checkout`, or `:checkout!`, they (and `↓` / `↑`, `Ctrl-n` / `Ctrl-p`) complete the branch name
being typed: prefix matches first, then names containing the text, local branches before
remote-tracking ones. `:compare ma`, `↓`, `↓`, `Enter` picks the second match. After
`:repo ` they complete directories instead: `:repo ~/So`, `Tab` offers `~/Software/`,
`~/Sources/`, and a further `Tab` descends. Hidden directories are offered once the name
being typed starts with a dot.

| Command | Action |
|---------|--------|
| `:{N}` | Jump to new-side line N in current file |
| `:o{N}` | Jump to old-side line N in current file (matches deletions) |
| `:w` (`:write`) | Save session |
| `:e` (`:reload`) | Reload diff files |
| `:edit` | Open focused file in the [embedded editor](#embedded-editor), or in `$EDITOR` when that is off |
| `:set embedded_editor` / `:set noembedded_editor` | Open files in the embedded editor / in `$EDITOR`, for this session. Config `embedded_editor` sets the start-up value |
| `:set embedded_editor!` | Toggle between the two |
| `:local` | Compare the commit-range review with local: the same commits plus the working tree, so edits made in the editor show; again goes back |
| `:clearedits` | Forget the lines edited in the editor this session (drops their highlight) |
| `:clip` (`:export`) | Copy all comments (the review) to clipboard |
| `:copy-url` | Copy the open PR URL to clipboard (PR mode) |
| `:summary` | Show all pending local-draft comments; `j`/`k` select, `dd` deletes, and `Enter` jumps |
| `:diff` | Toggle diff view (unified / side-by-side) |
| `:theme` | Open the runtime theme picker (live preview; `/` filters, `Enter` applies and saves, `Esc` reverts) |
| `:theme <name>` | Apply and save `<name>` directly, without opening the picker |
| `:focus` (`:f`) | Toggle single-file view |
| `:stage` | Stage reviewed files (unstaged diffs only) |
| `:vim` (`:set vim!`) / `:novim` (`:set novim`) / `:set vim` | Toggle / disable / enable vim modal editing in the comment box (overrides `comment_vim`) |
| `:commits` (`:targets`) | Select commits to review |
| `:prs` | Open the review target selector on Pull Requests |
| `:sessions` (`:reviews`) | Resume a saved review for this checkout |
| `:merge` (`:conflicts`) | Open the side-by-side merge conflict view |
| `:submit` | Open submit picker (Comment / Approve / Request changes / Draft) |
| `:submit comment` | Submit a Comment review |
| `:submit approve` | Submit an Approve review |
| `:submit request-changes` | Submit a Request-changes review |
| `:submit draft` | Submit a Draft (pending) review |
| `:comments unresolved` | Show unresolved remote comments (PR mode, default) |
| `:comments all` | Show all remote comments including resolved and outdated |
| `:comments hide` | Hide remote comments in PR mode |
| `:set wrap` | Enable line wrap in the diff and the [code view](#code-view) (off by default: long lines pan, and `‹` / `›` mark the clipped edges) |
| `:set wrap!` (`:wrap`) | Toggle line wrap (also `zw`) |
| `:set split N` | Old side's share of the side-by-side width (15–85%); bare `:set split` resets to 50 |
| `:set treewidth N` | File tree width (8–60%) |
| `:zen` | Toggle zen mode (diff only) |
| `:set mouse!` | Toggle mouse capture for this session: off hands the mouse to the terminal, so a plain drag selects text; `:set mouse` / `:set nomouse` set it. Config `mouse` sets the start-up value |
| `:ignorews` / `:set ignorews!` | Toggle ignoring whitespace in the diff; `:set ignorews` / `:set noignorews` set it |
| `:set idecolors` / `:set noidecolors` | Colour side-by-side changes by kind of change (modified, added, removed) / by side (old red, new green) |
| `:set idecolors!` | Toggle between the two |
| `:set relativenumber` / `:set norelativenumber` | Enable / disable relative rendered-row numbers |
| `:set relativenumber!` | Toggle relative rendered-row numbers |
| `:set commits` | Show inline commit selector |
| `:set nocommits` | Hide inline commit selector |
| `:set commits!` | Toggle inline commit selector |
| `:log` / `:set log!` | Toggle the persistent log pane |
| `:set log` / `:set nolog` | Show / hide the persistent log pane |
| `:set logheight N` | Set the log pane height to N rows (borders included) |
| `:branches` / `:branch` | Open the branch picker |
| `:branch <name>` | Create `<name>` and switch to it (at the commit `n` was pressed on, else HEAD) |
| `:repos` / `:repo` | Open the [repo switcher](#repo-switcher) |
| `:repo <path>` | Switch to the repository containing `<path>` (`~` is expanded, a relative path is taken from tuicr's working directory, which follows each switch). This is how a repository that was never opened gets onto the switcher's list without leaving tuicr |
| `:checkout <target>` | Check out a branch or commit. Uncommitted changes come along; if some are in the way it asks what to do with those files (see [Local changes](#local-changes-on-a-switch-reset-or-rebase)) |
| `:checkout! <target>` | The same, stashing whatever is in the way and putting it back without asking |
| `:abort` | Abort the in-progress merge / cherry-pick / rebase / revert |
| `:revert`, `:reword`, `:drop`, `:fixup` | The log-cursor commit actions above, from the command line. With no log open to point at a commit, `:reword` rewords HEAD |
| `:reset [keep\|hard\|mixed\|soft] [commit]` | Reset the branch. Without a mode it asks, as `x` does. The commit defaults to the log cursor and can be a branch or tag name |
| `:undo` | Right after a reset or a history rewrite (rebase, drop, fixup, reword, squash): put the branch back where it was; `:undo` again reverses that. Otherwise undo the last commit, keeping its changes staged (`reset --soft HEAD~1`) |
| `:tag <name> [commit]` | Lightweight tag (a name for the commit and nothing more) at the commit: the one `t` was pressed on, else HEAD |
| `:tag -a <name> [commit]` | Annotated tag (its own object, with tagger, date and message): the message box opens for the message, `Enter` or `Ctrl-s` tags, `Esc` cancels. A name already taken or a commit that does not resolve is refused before the box opens |
| `:tag -a <name> [commit] -m <message>` | Annotated tag with the message inline: `-m` takes the rest of the line (quotes around it are dropped) and implies `-a` |
| `:fetch` | Fetch every remote one by one (pruning, no submodules, never prompting) in the background; the status bar sums up what moved (`origin/main +3`) and names any remote that failed, such as one that wants credentials |
| `:fetchall` | Fetch every remote of every repository on the repo switcher's list, in the background, four repositories at a time. The status bar counts (`Fetching 3/12`), then sums up; see [Fetch all](#fetch-all) |
| `:pull` / `:pull!` | Pull the upstream: fast-forward only, or rebase onto it with `!` (uncommitted changes are autostashed around the rebase) |
| `:push` | Show the commits that would be pushed and where, then push on `y` (the upstream, set on `origin` when missing). Refuses when the branch is behind its upstream. Never prompts for credentials. Submodule commits the branch records that are on no remote are listed too and go first; see [Pushing submodules](#pushing-submodules) |
| `:push!` | Force-push with `--force-with-lease` after the same preview, for history you rewrote (reword, drop, fixup); the lease refuses if the remote moved since your last fetch |
| `:merge <branch>` | Merge `<branch>` into the current branch (`--no-edit`). On conflicts, `:merge` opens the resolver, `:continue` finishes, `:abort` backs out |
| `:rebase <branch>` | Rebase the current branch onto `<branch>` |
| `:rebase -i [rev]` | Interactive rebase editor from `rev` (default: the log cursor) up to HEAD; `i` in the log pane does the same. See below |
| `:continue` / `:skip` | Finish the merge / rebase / cherry-pick / revert in progress once conflicts are staged; skip the commit a rebase stopped on |
| `:branch -d <name>` | Delete a branch; an unmerged one asks before `-D` |
| `:branch -m [old] <new>` | Rename a branch (the current one when `old` is left out) |
| `:upstream <remote/branch>` | Make the current branch track a remote branch |
| `:tag -d <name>` | Delete a local tag (asks first) |
| `:push --tags` / `:push-tags` | Push every tag to the default remote |
| `:console` | Git console: every git command tuicr ran, with exit status, time, and output. `m` toggles reads, `c` clears |
| `:commit` / `:commit <message>` | Commit the index; without a message the comment box opens as the message editor |
| `:commit!` / `:amend` / `:commit! <message>` | Amend HEAD (the box is pre-filled with its message). In a working-tree review or the changes window what is staged goes in; from any other view (a commit, a range) `:amend` rewrites HEAD's message only and staged changes stay staged |
| `<leader>R` | Reword the last commit from any view: HEAD's message in the box, message only |
| `:unstage` | Unstage the file under the cursor |
| `:discard` | Discard every change to the file under the cursor (asks first) |
| `:stash` / `:stash <message>` | Stash the working tree, untracked files included |
| `:stash pop` | Restore the newest stash |
| `:stashes` / `:stash list` | Open the stash picker (`Enter` pops, `a` applies, `v` shows the stash's diff as the review, `d` drops) |
| `:find <text>` / `:grep <text>` | Search the working tree and show the hits in place of the diff |
| `:find` | Bring the last results back (or prompt when there are none). After a `:def` / `:usages` list, that list is the last one |
| `:cnext` / `:cn`, `:cprev` / `:cp` | Next / previous find-in-files hit, in whichever file (same as `<leader>m` / `<leader>M`) |
| `:def` / `:def <name>` | Go to the definition of a symbol on the cursor line (C/C++, through clangd). With a name, that symbol: on the line when it is there, otherwise looked up by name across the project |
| `:usages` / `:usages <name>` (`:refs`) | List every use of a symbol on the cursor line, its declaration included |
| `:info` / `:info <name>` (`:hover`) | Show the symbol's type or signature in the status bar |
| `:info!` / `:info! <name>` (`:hover!`) | Show everything clangd says about the symbol (documentation, parameters, size) in a scrollable view |
| `:lsp` (`:lsp status`) | Code intelligence status: whether clangd runs, which binary, the compile database in use and how it was found, where the state lives. Stays current while open |
| `:lsp restart` | Stop clangd if it runs and start it again; the compile database is looked for afresh |
| `:lsp stop` | Stop clangd. The next lookup starts it again |
| `:lsp cmake [args]` | Configure the project with CMake into tuicr's state directory to get a compile database, then restart clangd to use it. Extra arguments go to CMake (`:lsp cmake -G Ninja -DCMAKE_BUILD_TYPE=Debug`) |
| `:compare <base> <other>` (`:select`) | Load `base...other` as the review (what `other` has since the merge base) and narrow the log pane to those two refs. When `other` has nothing beyond `base` the reverse is loaded and the status bar says so. `:compare <other>` compares the current branch; `:compare A..B` is used as typed; bare `:compare` opens the branch picker |
| `:blame` / `:annotate` / `:set blame!` | Toggle the blame gutter; `:set blame` / `:set noblame` set it |
| `:code` / `:source` | Open the file under the cursor in the [code view](#code-view); typed there, go back to the review at the same file and line |
| `:history` | The code view with the file's history: every commit that touched the file, and the file as each one left it |
| `:history-log` | Show the commits touching the file under the cursor in the log pane |
| `:set reviewed` | Show files already marked reviewed |
| `:set noreviewed` | Hide files already marked reviewed |
| `:set reviewed!` / `:reviewed` | Toggle files already marked reviewed |
| `:clear` | Clear all comments |
| `:clearc` | Clear comments without clearing reviewed marks |
| `:help` (`:h`) | Open the help screen |
| `:messages` | Open full details for the current error |
| `:version` | Show tuicr version |
| `:update` | Check for updates |
| `:q` (`:quit`) | Quit (warns on unsaved comments; discards review-only state). Refused while the embedded editor holds unsaved buffers |
| `:q!` (`:quit!`) | Force quit, discarding unsaved buffers in the embedded editor |
| `:x` / `:wq` | Save and quit (prompts to copy if comments exist) |
| `ZZ` | Save and quit |
| `ZQ` | Quit without saving |
| `?` | Toggle help |

Pressing bare `q` no longer quits by default; it prints a reminder to use `:q` instead. Set
`q_quits = true` to restore `q` as a quit key in review modes.

The summary replaces the diff while leaving the file sidebar visible when it is open. The first
pending comment is selected when the summary opens. Use `j`/`k` to select the next
or previous comment; the view scrolls automatically to keep the selection visible. `Enter` returns
to the continuous diff and jumps to the selected comment, leaving single-file view if necessary,
while `Esc` returns without jumping. Reviewed files and hunks are revealed for the jump without
losing their reviewed state.
Press `dd` to delete the selected local draft, including comments whose original file or line
is absent from the current diff. Other comments are kept. Return with `Esc` and use `:w` to
save the deletion, following the existing diff-view deletion workflow.

The theme picker lists every bundled theme plus any local `*.toml` themes in the theme directory.
`j`/`k` move the selection and immediately repaint the UI with that theme (live preview) without
saving anything. `/` opens a filter prompt — type to narrow the list by substring, `Enter` applies
the filter and returns to navigation, `Esc` discards the filter edit without changing the list.
`Enter` on the picker itself keeps the currently previewed theme for the rest of the session. Like
other `:` toggles, the choice is not written to `config.toml`; set `theme = "<name>"` there to keep
it. `Esc` on the picker reverts the preview to whatever theme was active before it opened.

Not every forge supports every event:

| Event | GitHub | GitLab | Gitea | Bitbucket | Azure DevOps | Gerrit |
|---|---|---|---|---|---|---|
| `comment` | yes | yes | yes | yes | yes | yes |
| `approve` | yes | yes | yes | yes | yes (vote +10) | yes (vote +2) |
| `request-changes` | yes | yes | yes | no | yes (vote -10) | yes (vote -1) |
| `draft` | yes | yes | yes | no | yes (plain comment) | yes |

Bitbucket rejects `request-changes` and `draft` up front rather than silently downgrading them.
Azure DevOps has no pending-review primitive, so `draft` posts as a plain comment with no vote.
Gitea requires a review summary for `request-changes` and `draft`, and for `comment` when there
are no inline comments; inline comments alone do not satisfy it. GitLab `draft` creates draft
notes that the author publishes from GitLab's own "Submit review" UI. Gerrit `draft` stores draft
comments that the author publishes from Gerrit's Reply UI.

## Blame and history

`:blame` (or `<leader>a`) widens the line-number gutter and prefixes every new-side line
with `sha author age` for the commit that last touched it, like Annotate in an IDE. Blame
is read one file at a time starting with the file under the cursor, so a big diff fills in
over a moment; lines that are not committed yet stay blank. Commit-range reviews blame at the
range's newest commit, working-tree reviews at the working tree. Not available for PR reviews.

`:history` opens the [code view](#code-view) with the file's history panel: the commits
that touched the file under the cursor, and the file as each of them left it.

`:history-log` opens the log pane filtered to the commits that touched the file under the
cursor (`path:` filter); resting the cursor on one previews it, and `Esc` in the pane clears
the filter again. This is what `:history` did before the code view had a history of its own.

## Code view

`<leader>v` (or `:code`) leaves the diff for a view of the file itself, laid out like an IDE:
the project's folder tree on the left, the whole file in the middle with an annotate gutter
(date and author of the commit behind every line), and the file's history underneath when
asked for. The review is untouched while you look around, and one key goes back to it.

The file opens at the line the review's cursor was on, and at the revision the review
shows: the working tree for staged and unstaged changes, the newest commit of a commit
range. Lines the review changes are highlighted, green where it adds them and blue where
it modifies them, with a bar between the gutter and the line numbers; where it removes
lines, a red `▁` and a red line number mark the spot. The tree colours the files the
review touches.

**Getting back**

| Key | Action |
|-----|--------|
| `q` / `Esc` | Back to the review, exactly as you left it. `Esc` steps out one layer at a time first: a go-to-file prompt, a search, the tree or history pane |
| `<leader>v` / `:code` | Back to the review at the code view's file and line (when the review has that file) |
| `Ctrl-o` or `<` | Back to the last place in the code view: the file, revision and line you were at before the last jump. Also `Alt-←`, `Alt-b` and `Backspace` |
| `Ctrl-i` or `>` | Forward again. Also `Alt-→` and `Alt-f`. A terminal without the kitty keyboard protocol sends `Ctrl-i` as `Tab`, and a multiplexer such as zellij keeps `Ctrl-o` and the `Alt` arrows for itself: `<` and `>` work everywhere |
| `w` | Back to the review's revision of the file, from any older revision |

A jump is anything that moves you somewhere else: opening a file, showing another revision,
`gg` / `G` / `:N`, a search. The list holds the last 100.

**The file (middle pane)**

| Key | Action |
|-----|--------|
| `j` / `k`, arrows, `Ctrl-d` / `Ctrl-u`, `Ctrl-f` / `Ctrl-b`, `Space` | Move the cursor; page |
| `gg` / `G`, `{N}G`, `:N` | Top / bottom / line N |
| `Ctrl-e` / `Ctrl-y`, `zz` / `zt` / `zb` | Scroll without moving the cursor; put the cursor line at the centre / top / bottom |
| `h` / `l`, `←` / `→` | Pan long lines; `zH` / `zL` by half the width, `zs` / `ze` to the start / to the end of the longest line. `‹` and `›` mark the clipped edges |
| `zw` | Wrap long lines, or go back to panning them (the same setting as in the diff) |
| `Enter` | Show the file as of the commit that last changed the cursor line, with that commit's lines marked. The cursor stays on the same line of code |
| `p` | Show the file as it was before that commit: one step further back in the line's story. Press it again to keep going |
| `o` | Load the line's commit as the review (leaves the code view) |
| `Y` | Copy the line's commit id |
| `c` | Comment on the cursor line: the same editor as in the review, opened under the line. See [Comments in the code view](#comments-in-the-code-view) |
| `i` / `dd` | Edit / delete your comment under the cursor line |
| `y` | Copy the whole review to the clipboard, as in the diff |
| `a` | Blame gutter on / off (also `:blame`) |
| `]` / `[` (or `n` / `N`) | Next / previous changed block in the file |
| `}` / `{` | Next / previous file of the review |
| `/` then `n` / `N` | Search the file (same pattern rules as the diff search); `Esc` clears |
| `f`, `:find <text>` | [Find in files](#find-in-files), the same key as in the diff: the results replace the code view, and `Enter` opens the hit here, with the text as the file's search so `n` / `N` go through the matches in it |
| `*` (or `<leader>*`) | Find a word of the cursor line in every file (whole word): how to follow a function to its callers. With several words on the line it asks which |
| `<leader>F` | The last find results again, on the hit last opened (a new search when there are none) |
| `<leader>m` / `<leader>M` | Next / previous find-in-files match, opening its file here (also `:cnext` / `:cprev`) |
| `F` | Go to a file by name: type part of it, `↑` / `↓` to choose, `Enter` to open |
| `H` | File history panel on / off |
| `e` | Edit the file at the cursor line in the [embedded editor](#embedded-editor) (or `$EDITOR`); leaving the editor comes back to the code view, re-read |
| `Tab` / `Shift-Tab` | Move the keys between the tree, the file and the history; `<leader>h/j/k/l` go by direction |
| `<leader>e` | Hide / show the folder tree |

The line under the pane says who last changed the cursor line, when, and the commit's
subject. The annotate gutter prints a commit once per run of lines and shades it by age:
the file's newest commits stand out, old code recedes. Lines not committed yet say so.

**The folder tree (left pane)**

It lists every file git tracks at the shown revision, plus untracked files in the working
tree. Files the review changes are coloured and carry their status letter; a folder holding
one carries a dot.

| Key | Action |
|-----|--------|
| `j` / `k` | Move |
| `Enter` / `Space` / `o` | Open the file; open or close the folder |
| `l` / `h` | Open the folder, or step into it / close it, or step out to its parent |
| `/` or `F` | Filter by name. The words you type must all match; failing that, the letters in order (`cdvw` finds `code_view.rs`) |

**The history (bottom pane)**

`H`, `<leader>H` or `:history` list every commit that touched the file, newest first,
following the file across renames (up to 2000 commits).

| Key | Action |
|-----|--------|
| `j` / `k` | Move; the file above is shown as the commit under the cursor left it, with the lines that commit changed marked |
| `Enter` | Keep that revision and give the keys to the file. `Ctrl-o` then returns to where you were before the history |
| `o` | Load the commit as the review (leaves the code view) |
| `Y` | Copy the commit id |
| `H` / `Esc` | Close the panel / give the keys back to the file |

**Commands** typed in the code view: `:N` goes to line N, `:q` closes the code view (not
tuicr), `:code` returns to the review at this file and line, `:blame` toggles the gutter,
`:e` re-reads the file. Everything else runs as it does from the review.

### Comments in the code view

`c` writes a comment on the cursor line of any file of the project, whether the review
changes that file or not: follow a function to a caller with `*`, and leave the comment
there. It is an ordinary line comment of the review. It is drawn under its line in the
code view, it is in the comment list and in what `y` copies, and the diff shows it too:

- on a line of one of the review's hunks, it sits under that line as any comment does;
- on a line the diff does not show, the diff gains a hunk of the unchanged lines around
  it, headed `lines around a comment`. The gaps beside it expand like any other;
- in a file the review does not change, the file is added to the diff and to the file
  list (marked `·` there, `[not changed]` in its header) with only such hunks.

Those lines are not changes: `n` / `N` pass them, there is nothing in them to stage or
discard, and they go when their last comment is deleted.

A comment needs the review's version of the file, because its line number is one of that
version's. On an older revision (after `Enter`, `p` or the history) `c` says so, and `w`
goes back. A find-in-files hit opens the working tree's copy of the file; in a commit
review that is the reviewed version unless the file was edited since, and then `c` says so.
The code view shows the comments whose lines are the review's version's: not ones on the
old side of the diff, and not ones made on a single older commit picked in the commit
selector.

**Limits.** Comments in the code view are line comments, one line each: file comments
(`C`) and ranges (`V`) are written in the review. The code view needs a Git repository and
is not offered for PR reviews, where the checkout may not be the PR's revision. Files over
4 MB and binary files are named, not shown. The mouse wheel scrolls the pane under the
pointer, and a click places the cursor, opens a file or picks a revision.

## Find in files

`:find <text>` (or `f`, which pre-fills the command line) searches the working tree with
`rg`, falling back to `git grep` when ripgrep is not installed. The text is matched
literally, case-insensitively unless it contains an uppercase letter; `:find -w <word>`
matches the whole word, case and all. The results open at
once and fill in as the search reads; it runs in the background, and a new search stops the
one before. Once it finishes, the hits are sorted by file and line.

Only the first search of a repository reads every file. It also starts building an index of
the repository in the background (about two seconds for the Linux kernel's 96,000 files),
and from then on a search reads just the files that can hold the text, plus any that are new
or have changed since: the title names `index` in place of `rg`, and the first hits are on
screen within milliseconds. Every search checks each file's modification time and size
against the index, so edits, checkouts and new files are always seen; when many files have
changed the index is rebuilt behind the search. The index is a cache outside the repository
(`~/Library/Caches/tuicr/find-index/` on macOS, `~/.cache/tuicr/find-index/` on Linux;
`TUICR_FIND_INDEX_DIR` overrides it), safe to delete, and `find_index = false` in the config
turns it off. It covers what `rg` searches (`.gitignore`, `.ignore` and `.rgignore` are
honoured, hidden and binary files left out), also on a machine without ripgrep. The results take the
whole main area: the list on the left and, in a window at least 110 columns wide, the
selected hit's file on the right, centred on its line with the match highlighted. The
preview follows the selection as you move. `:def` / `:usages` lists show the same preview.

| Key | Action |
|-----|--------|
| `j` / `k`, `g` / `G`, `Ctrl-d` / `Ctrl-u` | Move the selection |
| `Enter` | From the code view: open the hit there. From the review: jump to the hit when its file is in the loaded diff, otherwise open the editor there (embedded, or `$EDITOR`) |
| `e` | Open the editor at the hit regardless |
| `/` or `<leader>F` | Start a new search |
| `Tab` / `l` | Move into the preview: a cursor on the hit, in its file |
| `*` | Find the word at the hit (or under the preview's cursor) in every file, as a whole word |
| `Ctrl-o` | Back to the search before, on the hit you were on |
| `<leader>m` / `<leader>M` | Open the next / previous hit, as from anywhere else |
| `Esc` / `q` | Back to the diff or the code view; `<leader>F` or `:find` brings the results back, on the hit last opened |

**The preview's cursor.** `Tab` or `l` moves the keys into the preview: `j` / `k`,
`Ctrl-d` / `Ctrl-u` and `g` / `G` move by line, `w` / `b` (or `l` / `h`) by word, and the
word under the cursor is marked. `Enter` / `e` open that line, `*` finds that word, `Tab` or
`Esc` go back to the list. Moving the list's selection puts the cursor back on the hit.

**Hopping between usages.** `*` and `<leader>*` search for a whole word, case and all, so
`scale` does not match `scaled` or `Scale`. From the diff or the code view, `<leader>*`
takes the word you last clicked on the cursor line, the line's only word, or asks which.
In the results, `*` takes the word at the selected hit, or under the preview's cursor: from
a call, move onto the function's name and press `*` to list its uses, and again from there.
`Ctrl-o` goes back one search at a time.

**Stepping through the hits.** `<leader>m` and `<leader>M` (or `:cnext` / `:cprev`) go to the
next and previous hit without the list, crossing into the next file; the first step opens
the hit the list is on, and the status line says which hit it is (`Match 3/42 · path:line`).
From the code view each hit opens there. From the review a hit in a file the review has is
jumped to in the diff, and any other opens the code view (no editor is started per step).
In the code view the searched text becomes the file's search, so `n` / `N` move between the
matches in that file while `<leader>m` moves on to the next file's.

**Repeating a search.** The last 16 searches of each repository are kept. Searching for the
same text again shows the kept results at once while the search runs again behind them; the
list is replaced (and the status line says so) only if the files changed since.

Results are capped at 2000 hits and the title says when that cap was reached. Hits are
working-tree lines, so in the code view they open at the working tree, also while it shows
a commit.

## Code intelligence (C/C++)

On a C, C++ or Objective-C file, tuicr can ask [clangd](https://clangd.llvm.org) about a
symbol on the diff cursor line. clangd is not bundled; install it yourself (Xcode's command
line tools and LLVM both ship it). Nothing is started until the first lookup.

| Key | Command | Action |
|-----|---------|--------|
| `<leader>d` | `:def [name]` | Go to the definition |
| `<leader>u` | `:usages [name]` (`:refs`) | List the usages, the declaration included |
| `<leader>i` | `:info [name]` (`:hover`) | Show the type or signature in the status bar; `:info!` opens the full text |

**Which symbol.** The diff cursor is on a line, not on a column, so the symbol is chosen
like this:

1. If the last mouse click was on the cursor line, the identifier under the click.
2. Otherwise, if the line has one identifier (keywords, numbers, strings and comments do
   not count), that one.
3. Otherwise a picker lists the line's identifiers: press the key next to one (`1`-`9`,
   then letters), `Enter` for the first, `Esc` to cancel.

`:def scale`, `:usages scale` and `:info scale` name the symbol outright. A name that is
not on the cursor line is looked up by name across the project instead.

**What is asked.** The position is the cursor line in the revision under review: the
working tree for a working-tree review, the index for a staged one, the commit for a
commit review and a pull request's head (read with `git show`, so an edited working tree
does not shift the answer; when the local repository does not have the commit, the file
on disk stands in). If that text does not have the symbol on that line, tuicr says so
instead of asking about the wrong place; `:e` reloads the diff. A removed line (and the old pane of a changed row in
side-by-side view) has no place in the reviewed revision, so its symbol is looked up by
name and every symbol with exactly that name is listed.

**Where the answer goes.**

- One definition in a file the diff shows: the cursor jumps there.
- Anything else (a definition outside the diff, several candidates, usages): a list in
  place of the diff, headed `Definition of x` or `Usages of x (N)`. It is the
  [find-in-files](#find-in-files) view with the same keys: `Enter` jumps to a hit in the
  diff or opens `$EDITOR` at it, `e` always opens the editor, `Esc` goes back, and
  `:find` brings the list back. Helix (`hx`, `helix`) is opened at the symbol's line and
  column (`hx path:line:col`); other editors at the line.
- Symbol info: one line in the status bar, the full text with `:info!`.

While a request is running the status bar shows a spinner with what was asked. A newer
lookup replaces an older one that has not been answered. While clangd is still building
its index, the result says so (`index building 3/6, results may be incomplete`).

**Compile database.** clangd needs a `compile_commands.json` to see beyond the open
file. tuicr looks for one at the repository root and up to two directories below it
(`build/`, `out/Debug/`, ...), takes the newest that is valid for this checkout, and
tells you what it found under `:lsp`. Without one, lookups still work inside a single
file. `:lsp cmake` makes one by configuring the project with CMake **outside the
repository**. Configuring runs the project's CMake code, which is why tuicr never does
it on its own. The `[lsp]` config section (see [CONFIG.md](CONFIG.md#code-intelligence))
names a database explicitly, changes the clangd binary or its arguments, or switches the
feature off.

**Nothing is written to the repository.** clangd's index, its log, the CMake build
directory and the link to the compile database all live in a per-repository directory
under the user cache directory (`~/Library/Caches/tuicr/lsp/` on macOS,
`~/.cache/tuicr/lsp/` on Linux; `TUICR_LSP_STATE_DIR` overrides it). `:lsp` shows the
exact path. clangd is stopped when tuicr quits, and when a checkout, reset or rebase
moves HEAD (the next lookup starts it again).

Not available in pull request reviews that have no local checkout of the repository.

## Local changes

In a working-tree review (the `Staged changes` / `Unstaged changes` rows, `-w`, or both), the
file tree and the diff act like a commit tool window:

| Key | Action |
|-----|--------|
| `s` / `u` | Stage / unstage the file under the cursor (the tree's selection when the tree is focused) |
| `S` | Stage the hunk under the cursor |
| `U` | Unstage the hunk under the cursor (from the staged view, where its line numbers are meaningful) |
| `X` | Discard the hunk under the cursor, after a `y`/`n` prompt |
| `:discard` | Discard every change to the file under the cursor, after a prompt (a new file is deleted) |
| `:commit`, `:commit!` | Commit / amend: the comment box becomes the message editor (`Enter` or `Ctrl-s` commits, `Esc` cancels). `:amend` and `<leader>R` also work while reviewing commits, where they reword HEAD's message only |
| `:stash`, `:stash pop`, `:stashes` | Stash, restore the newest stash, or open the stash picker (`Enter` pop, `a` apply, `d` drop) |

Hunk operations hand git the hunk's `@@` coordinates and the diff it came from, so they apply
exactly what is on screen. Untracked files can only be staged or discarded whole. The diff
reloads after every operation; when the review empties out (everything staged away from the
unstaged view) the pane goes blank until `:e` or the next change.

## Changes window

`<leader>t` (or `:changes`, `:status`) docks the working tree's status where the file tree
sits, like an IDE's Commit tool window: **Conflicts**, **Staged**, **Unstaged** and
**Untracked** groups, each entry with a checkbox (`▣` staged, `▢` not), git's status letter
and its path. Resting the cursor on an entry loads the review it belongs to (staged or
unstaged) and puts the diff cursor on the file, so the hunk and line keys (`S`, `U`, `V`
then `S`) keep working from the diff. `show_changes = true` in `config.toml` opens it at
startup; `<leader>e` closes it and brings the tree back.

Submodules are rows of their own, marked `S`, with their state after the name: `↑N` commits
the submodule has beyond the recorded one (`↓N` the other way), `modified` for changed
tracked files inside it, `untracked` for new files inside it. A dirty submodule's own
entries hang under its row, indented, with the same checkbox meaning inside that repo, and
every key on one of those rows runs git inside the submodule. Three levels of nesting are
walked.

| Key | Action |
|-----|--------|
| `j` / `k`, `g` / `G`, `Ctrl-d` / `Ctrl-u` | Move; the diff follows the entry after a short pause |
| `Enter` | Open the entry's diff and focus it; on a heading or a submodule with nested rows, fold / unfold; on a conflict, open the merge view |
| `Space` | The checkbox: stage an unstaged or untracked entry, unstage a staged one; fold a heading |
| `s` / `u` | Stage / unstage the entry (in its own worktree) |
| `a` / `A` | Stage everything (untracked included) / unstage everything in the cursor's worktree: the root from a root row or heading, a submodule from its rows |
| `X` | Discard the entry after a `y`/`n` prompt: a tracked file goes back to HEAD, a new or untracked file is deleted, a submodule row checks the submodule out on the commit the superproject records (its new commits stay in its reflog) |
| `c` / `C` | Commit / amend the cursor's worktree through the message box; from a submodule's rows the commit lands inside the submodule, after which the superproject shows the moved pointer to stage |
| `h` / `l` | Fold / unfold the heading or submodule under the cursor; `h` on a plain entry jumps to its heading or submodule row |
| `o` / `O` | Unfold / fold every group |
| `r` | Re-read the status (it also refreshes after every operation, history change and diff-watch tick) |
| `e` | Open the entry's file in the editor (embedded, or `$EDITOR`) |
| `Esc` | Return focus to the diff; `<leader>t` again hides the window |
| Click / wheel | Move the cursor (and open the entry) / scroll |

A nested file's diff is read through a backend opened on the submodule (the header names
it: `lib/sub · unstaged`); `s` / `u` in that diff stage whole files inside the submodule, and
hunk staging is not available there.

### Pushing submodules

A superproject commit only names a submodule commit; if that commit is on no remote, nobody
who pulls can check it out. `:push` and `:push!` therefore look up every submodule commit the
branch records, nested submodules included, and list the ones no remote has, with the branch
each goes to:

```
Push 1 submodule, then 1 commit from main to origin/main?

lib/sub → origin/main
  70f1b0e sub three
  f0a1578 sub two
main → origin/main
  1c0ffee bump lib/sub
```

`y` pushes the submodules in the order shown, then the branch. If one of them fails, everything
after it stays unpushed. When the branch itself is up to date but a submodule commit it records
is still missing from its remote, `:push` offers the submodules alone.

- Only what a commit records is pushed. Commits a submodule has beyond the recorded one, and a
  moved pointer that is not committed yet, stay local.
- A commit goes where `git push` would send its branch in the submodule. One made on a detached
  HEAD, which is how `git submodule update` leaves a submodule, goes to the branch `.gitmodules`
  names, else the remote's default branch, and the list says `(detached HEAD there)`.
- A submodule is never force-pushed, not even by `:push!`.
- A recorded commit that can't be pushed from here (its branch has diverged, it is on no branch,
  the submodule has no remote) is a warning above the list. `y` pushes the rest anyway; to sort
  the submodule out first, answer `n` and open it with `:repo <path>`.
- What is on a remote is judged by the last fetch.

## Log pane

The log pane docks the commit graph above the diff and keeps it there while you review,
like an IDE's Git tool window. It opens on its own once a review is on screen (not for PR reviews,
plain-file reviews or `--all-files`), with the diff keeping focus; `<leader>g` (or `:log`)
focuses it, hides it, or brings it back. It replaces the inline commit selector while
open. Resting the cursor on a commit for a moment loads that commit's diff below; rows
whose diff is on screen carry the `▌` bar. Set `show_log = false` in `config.toml` to
start with it closed. It takes a third of the window (at most 12 rows) until you size it
with `<leader>+` / `<leader>-`, `:set logheight N`, or `log_height = N`.

| Key | Action |
|-----|--------|
| `j` / `k`, `g` / `G`, `Ctrl-d` / `Ctrl-u` | Move the cursor; the highlighted commit is previewed after a short pause |
| `Space` | Toggle the cursor commit in the pick set (non-contiguous picks allowed); on the overflow row, load more history |
| `Enter` | Load the picks (or the cursor commit) as the review; the picks must be one unbroken run of history, though rows of other branches may sit between them. Opens the merge view from the conflicts row |
| `p` | Cherry-pick the picks (or cursor commit) onto the current branch |
| `b` | Rebase the current branch onto the cursor commit |
| `s` | Squash the picks into one commit |
| `c` | Check out the cursor commit's branch (a remote-only tip `origin/fix` becomes a new local `fix` tracking it), or the commit itself (detached) |
| `n` | New branch at the cursor commit: opens `:branch ` for the name |
| `a` | Abort the in-progress merge / cherry-pick / rebase / revert |
| `B` | Open the branch picker |
| `v` | Revert the cursor commit (a new commit; conflicts open the merge view) |
| `R` | Reword the cursor commit: the message box opens pre-filled (amends HEAD, otherwise replays the later commits) |
| `D` | Drop the cursor commit, after a prompt |
| `f` | Fix up: squash the cursor commit into its parent, keeping the parent's message |
| `x` | Reset the branch to the cursor commit. A prompt says how many commits leave the branch and how many files have uncommitted changes, then takes one key: `k` keep (`Enter`), `h` hard, `m` mixed, `s` soft (see [Local changes](#local-changes-on-a-switch-reset-or-rebase)) |
| `t` | Lightweight tag on the cursor commit: opens `:tag ` for the name |
| `T` | Annotated tag on the cursor commit: opens `:tag -a ` for the name, then the message box for the message |
| `y` | Copy the cursor commit's full hash |
| `F` | Fetch every remote (as `:fetch`), then refresh the log so the new remote-tracking commits show |
| `S` | Show one branch: opens the branch picker, and `Enter` narrows the log to the highlighted branch (a `ref:` filter; `Tab` first picks a second branch to show both). `Esc` in the log clears it |
| `/` | Filter the log (see below); `Esc` clears an active filter |
| `Tab` / `Shift-Tab`, `<leader>k` / `<leader>j` | Move focus between the pane and the other panels |
| `Esc` | Return focus to the diff |
| Click / wheel | Move the cursor (previews) / scroll |

### Filtering the log

`/` opens a one-line prompt in the log pane and on the selector's Local tab. Free words
match the commit message (all of them, case-insensitively), `author:NAME` matches the
author, `path:PATH` keeps commits that touch that path, `branch:NAME` walks only the
branches (local and remote-tracking) whose name contains NAME (repeatable), and `ref:NAME`
walks exactly that ref (repeatable; what the branch picker's `Ctrl-o` produces):

```
/fix retry author:kim path:src/net branch:release
```

The rows follow the prompt as you type: each pause of about 200ms searches in the
background and the title shows `…` while a search is running. `Enter` keeps the filter,
`Esc` while typing puts the rows back to the last kept filter, and `Esc` afterwards clears
it before its usual meaning. The title (or the selector footer) shows the filter and a
match count, and the overflow row keeps paging through the filtered history. Free words do
not match branch names; use `branch:` for that, and read the label chips on the rows.
Staged, unstaged, and conflicts rows stay visible while filtering.

## Branch picker

`<leader>b`, `B` in a selector, or `:branches` lists local branches (current marked `*`) and
remote-tracking branches, with each local branch's upstream and ahead/behind counts. Log rows
carry every ref as a chip: `[HEAD → main]` for the checked-out branch (`[HEAD]` when detached),
`[main]` local, `[origin/main]` remote in its own color (purple in most themes, also in the
picker), and `<v1.0>` tag. The header shows the current
branch's outgoing / incoming counts against its upstream (`git:main ↑2 ↓1`) and any merge,
rebase, cherry-pick, or revert in progress.

| Key | Action |
|-----|--------|
| any printable key | Filter branches by substring (case-insensitive) |
| `↑` / `↓`, `Ctrl-p` / `Ctrl-n` | Move the cursor |
| `Tab` | Pick / unpick the highlighted branch (`◆1`, `◆2`); a third pick replaces the oldest |
| `Ctrl-d` | Compare: two picks load `first...second` (what the second has that the first does not, or the reverse when that is empty) and narrow the log to the pair; one pick or none compares the current branch with it (or the cursor row) |
| `Ctrl-o` | Show the picked branches (or the cursor row) in the log pane, as a `ref:` filter |
| `Ctrl-f` | Fetch all remotes and refresh the list (ahead/behind counts update) |
| `Enter` | Check out the highlighted branch (a remote branch creates its local tracking branch) |
| `Ctrl-s` | Check out, stashing whatever is in the way and putting it back without asking |
| `Ctrl-g` | Merge the highlighted branch into the current one |
| `Ctrl-b` | Rebase the current branch onto the highlighted one |
| `Ctrl-x` | Delete the highlighted local branch (an unmerged one asks first) |
| `Ctrl-r` | Rename the highlighted local branch (opens `:branch -m <name> `) |
| `Ctrl-t` | Make the current branch track the highlighted remote branch |
| `Backspace` / `Ctrl-u` | Edit / clear the filter |
| `Esc` | Clear the filter, then close |

## Repo switcher

`<leader>r` or `:repos` lists the repositories tuicr has been opened in, most recently
opened first: name, path (`~` for home), and how long ago. It works from the review and
from the fullscreen selector. The current repository is marked `*`, and the cursor starts
on the most recent *other* one, so `<leader>r` `Enter` flips between the last two.

| Key | Action |
|-----|--------|
| any printable key | Filter by name or path. Words may come in any order and each must match; a word matches as a substring or, failing that, as letters in order (`tcr` finds `tuicr`). Name matches rank above path matches, and equal matches keep most-recent-first order |
| `↑` / `↓`, `Ctrl-p` / `Ctrl-n` | Move the cursor (wraps) |
| `PageUp` / `PageDown` | Move ten rows |
| `Enter` | Switch to the highlighted repository |
| `Ctrl-x` | Remove the highlighted repository from the list. The repository itself is not touched, and opening it again puts it back |
| `Ctrl-f` | [Fetch all](#fetch-all): every remote of every listed repository, in the background |
| `Backspace` / `Ctrl-u` | Edit / clear the filter |
| `Esc` | Clear the filter, then close |

Switching behaves like quitting tuicr and starting it in the other repository with no
arguments: you land in its review target selector, with your config, theme and terminal
as they were. A review with unsaved changes is saved first (if that fails, the switch is
called off), and nothing of the old repository comes along: not its pull request, its
log filter, its selections, nor the result of a fetch, pull or push still running there
(the message after the switch says when one was left running). If the other repository
cannot be opened (not a repository any more, nothing to review in it), tuicr stays where
it was with a warning.

A linked worktree is a repository of its own on the list. A path that no longer exists
is shown dimmed with `(missing)`, and choosing it drops it from the list. Jujutsu and
Mercurial repositories are listed and switched to like Git ones.

The list holds up to 200 repositories and lives in `recent_repos.json` in tuicr's data
directory, beside the `reviews` folder (`~/.local/share/tuicr/` on Linux,
`~/Library/Application Support/tuicr/` on macOS). A repository
goes onto it when tuicr is started in it (not by `--file`, `--all-files` or `tuicr pr`
launches), when you switch to it, and when you open it with `:repo <path>`.

Started outside any repository, a bare `tuicr` opens the most recent one on this list
that still opens, with a warning naming it, so `<leader>r` can take you anywhere from
there. See [CLI.md](CLI.md#commands) for when it stops with an error instead.

Under `--stdout` the switcher opens but will not switch: the caller is waiting for the
review of the repository tuicr was started in.

### Fetch all

`:fetchall`, or `Ctrl-f` in the repo switcher, fetches every remote of every repository on
the list, as `:fetch` does for the current one: pruning, without submodules, and never
prompting for credentials. Four repositories are fetched at a time and tuicr stays usable
meanwhile, including switching repositories. The status bar counts them off
(`Fetching 3/12`), and one line sums up at the end:

- `Fetched 12 repositories: 3 updated · 2 skipped` when all went well.
- `Fetched 12 repositories: 3 updated, 2 failed (api, web). Reasons: :console` when some
  did not. This one stays on screen. Each failed fetch is in the git console (`:console`)
  as `git -C <repository> fetch …` with git's own error under it.

While the run is going, each row of the switcher also says how its repository is
faring. The results stay on the rows after the run until the switcher is closed (a
switcher first opened more than ten minutes after the run no longer shows them):

| State | Meaning |
|-------|---------|
| `queued` / `fetching…` | Waiting for a free slot / in progress |
| `updated` | A remote-tracking branch moved, appeared, or was pruned |
| `up to date` | Nothing new |
| `skipped: …` | Not fetched, and not a failure: `missing` (the path is gone), `no remotes`, `jj repository` / `hg repository` (only Git repositories are fetched), `not a Git repository` |
| `failed: …` | A remote could not be reached or refused, with the first line of git's error |

When the repository on screen is among those updated, its log, branch picker and header
refresh as they do after `:fetch`. A repository and its linked worktrees share one set of
remote-tracking branches, so they are fetched once and all show the one result. A remote
that does not answer is given up on: an ssh connection not made within 15 seconds (unless
you have your own `GIT_SSH_COMMAND` or `core.sshCommand`, which is used as it is), an
https transfer that carries next to nothing for 30 seconds.

One run at a time: a second `:fetchall` is refused while one is going, and so is a
`:fetchall` while a `:fetch` / `:pull` / `:push` is in flight. Those three are in turn
refused in the current repository until fetch-all is done with it.

## Local changes on a switch, reset or rebase

Uncommitted changes never stop these, and none of them throws work away.

**Switch** (`c` in the log, `Enter` in the branch picker, `:checkout`). Git carries your
changes to the new branch and untracked files are left alone. Only when a changed file
differs between the two branches does tuicr ask, naming the files:

| Key | Answer |
|-----|--------|
| `s` / `Enter` | Stash just those files, switch, and put them back |
| `d` | Switch without them; they stay in the stash list (`:stashes`) |
| `Esc` | Cancel; nothing moves |

`Ctrl-s` in the picker and `:checkout! <target>` take the `s` answer without asking.

**Reset** (`x` on a log commit, or `:reset`). The prompt says what will happen (`2 commits
leave the branch · 1 file has uncommitted changes`) and takes one key:

| Key | Mode | What it does |
|-----|------|--------------|
| `k` / `Enter` | keep | Move the branch and the files with it; uncommitted changes stay. If one is in a file that differs in the target, the same `s` / `d` question as a switch |
| `h` | hard | Move the branch and discard uncommitted changes. They are saved as a stash entry first (`tuicr: before reset --hard to …`), as is an untracked file the target would overwrite |
| `m` | mixed | Move the branch; the commits' changes become unstaged changes |
| `s` | soft | Move the branch; the commits' changes become staged changes |

**Rebase** (`b`, `i`, `:rebase`, `Ctrl-b` in the picker, and the rewrites that replay
commits: reword, drop, fixup, `:pull!`). Each starts with `--autostash`, so uncommitted
changes are set aside and put back when it finishes, including after `:continue` or `:abort`.

**Undo.** After a reset or a history rewrite the status bar says where the branch was;
`:undo` puts it back there, and brings back what a hard reset discarded. `:undo` again
reverses that. It only acts while HEAD is still where the move left it; otherwise `:undo`
takes the last commit back as before.

When stashed changes do not fit the code they are put back onto, git leaves conflict
markers and keeps the stash entry. The status bar says so; `:merge` resolves the files, and
the stash entry can then be dropped from `:stashes`.

A file that cannot be put back at all stays in the stash list untouched, and the status bar
says that instead: an untracked file of yours, say, where the branch you moved to has a file
of its own by that name.

## Interactive rebase

`i` on a log commit (or `:rebase -i <rev>`) lists that commit and everything
above it on the current branch, oldest first, the order git applies them.

| Key | Action |
|-----|--------|
| `j` / `k` | Move the cursor |
| `J` / `K` (`Alt-↓` / `Alt-↑`) | Move the commit later / earlier |
| `p` | Pick |
| `r` | Reword: edit the subject in place (`Enter` keeps it, `Esc` cancels, `Ctrl-u` clears); the body is kept |
| `s` / `f` | Squash / fix up into the commit above it |
| `d` | Drop |
| `u` | Back to all picks in the original order |
| `Enter` | Run the rebase |
| `Esc` | Close without changing anything |

The footer says what a run would do (`reordered, 1 reworded, 1 dropped`) and
refuses a plan whose first kept commit squashes into nothing. Ranges containing
merges are refused. A conflict stops the rebase with `REBASE IN PROGRESS` in the
header: resolve with `:merge`, then `:continue`, `:skip`, or `:abort`.

## Commit selection / review target selector

The Local tab draws a commit graph across all local and remote-tracking branches, so commits
that so far exist only on `origin/…` show up too: each branch gets a colored track, with branch
chips on tips. `main` (or `master`) always takes the leftmost track, in the same colour, and
every other branch hangs off its right side; commits ahead of it sit one track over until
they meet it. The track follows first parents from the branch tip, and starts at
`origin/main` instead when that is ahead of the local branch, so freshly fetched commits
stay on it. When the two have diverged (commits not pushed yet and commits not pulled
yet), the local branch is drawn on top of `origin/main` in that same track: its own
commits are listed above the remote ones whatever their dates, and a side line from the
oldest of them runs down to the commit they were made on, so the gap you would rebase or
merge across is visible. A repository with neither branch lays its tracks out left to
right as they appear. The log pane draws the same graph. History loads as you move down past the last row, so older branches are a scroll
away rather than behind repeated "show more" presses. When the repository has unresolved
merge conflicts, a `· conflicts ·` row appears at the top — `Enter` on it opens
the merge conflict view.

History operations run on the current branch: `p` cherry-picks the selected
commits (or the cursor commit) onto it, `b` rebases it onto the cursor commit,
and `s` squashes a space-selected range into one commit (the range must be a
contiguous run ending at HEAD; messages are combined oldest-first). If an
operation stops on conflicts the merge conflict view opens automatically;
resolve and write, then run `git cherry-pick --continue` /
`git rebase --continue` from your shell.

The Local tab lists commits in date order (`git log --date-order`): newest
first, with children always above their parents so the graph stays coherent.

| Key | Action |
|-----|--------|
| `Tab` / `Shift-Tab` | Switch between Local, Pull Requests, and Sessions tabs |
| `j` / `k` | Move selection |
| `Space` | Toggle the commit under the cursor in the pick set (non-contiguous picks allowed — pull in single commits from other branches; consecutive presses still sweep a run) |
| `Enter` | Review the picked commits (must be one unbroken run of history: each pick the first parent of the one above it; rows of other branches listed in between are not gaps), open PR, load more PRs, resume a saved review, or open merge conflicts |
| `p` | Cherry-pick the picked (or cursor) commits onto the current branch — works with non-contiguous picks |
| `b` | Rebase the current branch onto the cursor commit |
| `s` | Squash the selected range (must end at HEAD) into one commit |
| `c` | Check out the cursor commit's branch (a remote-only tip `origin/fix` becomes a new local `fix` tracking it), or the commit itself (detached) |
| `n` | New branch at the cursor commit: opens `:branch ` for the name |
| `a` | Abort the in-progress merge / cherry-pick / rebase / revert |
| `B` | Open the branch picker |
| `<leader>r` / `<leader>b` / `<leader>p` | Open the [repo switcher](#repo-switcher) / branch picker / command palette over the selector. These are the only leader chords the selector takes: its single keys mean other things here, so any other key after the leader is ignored |
| `v` / `R` / `D` / `f` / `x` / `t` / `T` / `y` | Revert / reword / drop / fixup / reset to / tag / annotated tag / copy hash of the cursor commit (as in the log pane) |
| `F` | Local tab: fetch every remote (as `:fetch`) and refresh the list |
| `S` | Local tab: show one branch, picked from the branch list (as in the log pane) |
| `/` | Local tab: filter the log by message / `author:` / `path:` (see the log pane section); Pull Requests tab: filter the loaded PR rows |
| `r` | In Pull Requests tab, toggle all open PRs / PRs requesting your review |
| `a` | In Sessions tab, show or hide saved reviews holding no progress |
| `dd` | In Sessions tab, delete the saved review under the cursor (asks to confirm) |
| `Esc` | Return to the diff |
| `:q` | Quit |

The Sessions tab lists saved reviews for the current checkout, so you can pick one
instead of retyping the commit range it was opened with. Rows show the review target,
comment count, reviewed files, and age. Reviews with no comments and no reviewed files
are omitted; press `a` to show them. Selecting a saved PR review re-fetches it from the
forge, the same as opening it from the Pull Requests tab.

Press `dd` to delete the saved review under the cursor. tuicr asks to confirm first, and
refuses to delete a review that is open in another tuicr, since that process would write
it straight back. Combine `a` with `dd` to clear out empty sessions left behind by a
crash, or by `tuicr review delete`/`clear` emptying a review another tuicr had open.

## Merge conflict view

Three-pane resolution for an in-progress merge (also cherry-pick/rebase
stops): **ours | result | theirs**. The outer panes are titled with the
branch and commit their content comes from (e.g. `ours · main · c713b11
Tune retry count`); the middle pane previews the resolved file as you pick.
Open it from the conflicts row in the selector or with `:merge`. Writing a
fully resolved file also stages it (the VCS “mark resolved” gesture);
unresolved conflicts are written back with their original markers.

Some conflicts have no text to merge: a submodule that each side moved to a
different commit, a path one side deleted and the other changed, a binary
file. For those the panes show what each side holds (for a submodule: each
side's commit, whether one contains the other, and where the submodule is
checked out now), and one side is taken whole: `o` or `t` picks it, `w`
applies the pick and marks the path resolved. A file follows the pick on
disk (taking the side that deleted it removes it). A submodule only gets the
picked commit recorded; its checkout stays where it is, as after any change
of a recorded commit (`git submodule update` moves it).

| Key | Action |
|-----|--------|
| `j` / `k` | Scroll |
| `h` / `l`, `←` / `→` | Pan long lines, all three panes together; `‹` and `›` mark the clipped edges |
| `Ctrl-d` / `Ctrl-u`, `Ctrl-f` / `Ctrl-b` | Half-page / full-page scroll |
| `g` / `G` | Top / bottom |
| `n` / `N` (or `]` / `[`) | Next / previous conflict |
| `}` / `{` (or `Tab` / `Shift-Tab`) | Next / previous conflicted file |
| `o` | Take ours for the focused conflict (the whole path, when there is no text to merge) |
| `t` | Take theirs |
| `b` | Take both (ours first); text conflicts only |
| `u` | Reset the focused conflict to unresolved |
| `e` | Write current picks, then open the file in the editor (embedded, or `$EDITOR`) at the focused conflict; on return the view re-parses the file. The embedded editor shows the file as just written, also when it had it open before |
| `w` | Write the file; stages it once fully resolved. For a submodule, a deleted path or a binary file: apply the picked side and mark the path resolved |
| `a` | Abort the operation and restore the pre-merge state |
| `Esc` | Back (press twice to discard unsaved picks) |
| `q` | Quit |

Once the last conflict is written and staged, a **commit now?** prompt
appears: `y` commits the merge (or runs `cherry-pick/rebase/revert
--continue` with the prepared message), `n`/`Esc` returns to the view.

## Inline commit selector

Shown at the top of the diff when reviewing multiple commits. Focus it with `<leader>k` or `Tab`.
When opening a GitHub PR or GitLab MR you have reviewed before, tuicr may preselect only commits
newer than your latest submitted review; commits already covered by that review are marked with
`✓`. Use `Space` / `Enter` here to expand or adjust the range. Bitbucket does not record which
commit an approval covered, so no commits are preselected there.

| Key | Action |
|-----|--------|
| `j` / `k` | Navigate commits |
| `Space` / `Enter` | Toggle commit selection (updates diff) |
| `(` / `)` | Cycle through individual commits |
| `Esc` | Return focus to diff |

## Confirm dialogs

| Key | Action |
|-----|--------|
| `y` / `Enter` | Yes |
| `n` / `Esc` | No |

## Paste

A paste from the terminal (bracketed paste, e.g. `Ctrl-Shift-v` or `Cmd-v`) goes into
whichever text input is open: a comment, the `:` command line, `/` search, the log
filter, the file-tree prompts, the branch, repo and theme pickers, the command palette, or
a reword in the rebase editor. With no input open it is dropped, so pasted text never runs
as keys. While the embedded editor is on screen the paste goes to it, as one edit.
`Ctrl-v` itself is not bound: it used to start a visual selection, which is on
`v` / `V` only.

While git or a large reload keeps tuicr busy for more than a quarter of a second, the
bottom row shows a spinner with the git command that is running and how long it has
taken. It clears when the operation returns.

## Mouse

Mouse support is on by default. Disable with `mouse = false` in config, or for the
running session with `:set nomouse` (`:set mouse!` toggles). With it off the terminal
keeps the mouse: a drag selects text across the whole screen, and none of the actions
below apply. While the [embedded editor](#embedded-editor) is on screen, clicks, drags
and the wheel are the editor's.

| Action | Effect |
|--------|--------|
| Wheel up / down | Scroll the panel under the cursor (file list, comment navigator, diff, commit list, or help popup) without moving the cursor line |
| Click on a file | Jump to that file (lazygit-style) |
| Click on a directory | Expand or collapse it |
| Click on a diff line | Position the cursor on that line. On a C/C++ file the click also says which symbol `<leader>d` / `<leader>u` / `<leader>i` mean: the identifier under it (see [Code intelligence](#code-intelligence-cc)) |
| Click on a commit | Toggle selection (or expand the row to load more) |
| Drag in diff | Highlight a range; press `y` to copy the selected source lines |

For full native terminal selection across the UI, hold your terminal's bypass modifier while dragging (usually **Shift** or **Option/Alt**, depending on the terminal), or switch capture off with `:set mouse!`.
