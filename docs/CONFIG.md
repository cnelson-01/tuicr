# Configuration

tuicr reads a TOML config file at startup.

| Platform      | Path                                                                          |
| ------------- | ----------------------------------------------------------------------------- |
| Linux / macOS | `$XDG_CONFIG_HOME/tuicr/config.toml` (default: `~/.config/tuicr/config.toml`) |
| Windows       | `%APPDATA%\tuicr\config.toml`                                                 |

Local themes live in the sibling `themes/` directory:

| Platform      | Theme directory                                                       |
| ------------- | --------------------------------------------------------------------- |
| Linux / macOS | `$XDG_CONFIG_HOME/tuicr/themes/` (default: `~/.config/tuicr/themes/`) |
| Windows       | `%APPDATA%\tuicr\themes\`                                             |

Unknown keys are ignored with a startup warning.

## Full example

```toml
theme = "catppuccin-mocha"
appearance = "system"
theme_dark = "gruvbox-dark"
theme_light = "gruvbox-light"

diff_view = "side-by-side"
ignore_whitespace = "auto" # or true / false; omitted defaults to false
commit_order = "descending"
initial_commit_selection = "all"
show_file_list = true
compact_folders = false
show_pr_checks = false
show_pr_comments = true
pr_comments_visibility = "unresolved"
show_commits = true
show_reviewed = true
mouse = true
mouse_scroll_lines = 3
leader = ","
editor = "nvim"
embedded_editor = true
comment_vim = false
q_quits = false
comment_tab_width = 4
wrap = false
split = 50
tree_width = 20
wrap_style = "gutter"
relative_line_numbers = false
ide_colors = true
find_index = true
cursor_line = true
search_highlight = true
transparent_background = true
scroll_offset = 5
no_update_check = false
review_watch_interval_ms = 1000
single_file_view = false
username = "user"
diff_watch_interval_ms = 0

backend = "libgit2"

comment_types = [
  { id = "note", label = "question", definition = "ask for clarification", color = "yellow" },
  { id = "suggestion", definition = "possible improvements" },
  { id = "issue", definition = "problems to fix" },
  { id = "praise", definition = "positive feedback" },
  { id = "nit", label = "nitpick", definition = "small optional tweaks", color = "#d19a66" },
]

[ignore_whitespace_overrides] # only used with ignore_whitespace = "auto"
rs = false                    # keep Rust whitespace changes
custom = true                 # ignore whitespace in *.custom files

[forge]
comment_type_prefix = true

[export]
intro = "I reviewed your code and have the following comments. Please address them."
scope_line = true
pr_metadata = true
comments_header = "## Local tuicr Comments"
remote_comments_header = "## Existing GitHub Comments"
legend = true
session_header = true
code_context = true

[lsp]
enabled = true
clangd = "clangd"
args = []
compile_commands = "build/compile_commands.json" # omitted: searched for
jobs = 2                                         # omitted: a quarter of the cores, 2 to 4
background_index = true
```

## Options

| Key                        | Default      | Description                                                                                                                                                |
| -------------------------- | ------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `theme`                    | (none)       | Explicit theme name. See [Themes](#themes) for bundled names and local theme lookup.                                                                       |
| `appearance`               | `system`     | `dark`, `light`, or `system`. Used when no explicit theme is set.                                                                                          |
| `theme_dark`               | (none)       | Theme name for dark appearance (paired with `theme_light`).                                                                                                |
| `theme_light`              | (none)       | Theme name for light appearance (paired with `theme_dark`).                                                                                                |
| `diff_view`                | `unified`    | `unified` or `side-by-side`. Toggle in-app with `:diff`.                                                                                                   |
| `commit_order`             | `descending` | Inline commit selector order: `descending` (newest on top, the default) or `ascending` (oldest on top).                                                    |
| `initial_commit_selection` | `all`        | Which commits are selected when a multi-commit review first opens: `all`, or `oldest` to start on just the oldest commit and walk forward with `(` / `)`.  |
| `ignore_whitespace`        | `false`      | Whitespace comparison for local Git, jj, and hg diffs: `false` compares normally, `true` ignores all whitespace, and `"auto"` chooses by file extension. PR diffs are unchanged. See [Whitespace comparison](#whitespace-comparison). |
| `ignore_whitespace_overrides` | (none)    | Table of extension-to-boolean overrides, used only with `ignore_whitespace = "auto"`. `true` ignores whitespace; `false` compares normally. |
| `show_file_list`           | `true`       | Whether the file list panel is visible on startup. Toggle with `<leader>e`.                                                                                |
| `compact_folders` | `false` | Join single-child directory chains into one file-tree row. Restart tuicr after changing this setting. |
| `show_pr_checks`           | `false`      | Whether PR CI checks are fetched and shown. Set to `true` to include GitHub check rollups.                                                           |
| `show_pr_comments`         | `true`       | Whether PR conversation comments are fetched and shown. Set to `false` to skip PR comments.                                                         |
| `pr_comments_visibility`   | `unresolved` | Default visibility for PR review comment threads: `unresolved` (default), `all` (resolved/outdated threads shown muted), or `hide`. Seeds each review that starts at the default; `:comments` still switches mid-session and a restored session keeps its saved visibility. |
| `show_commits`             | `true`       | Whether the inline commit selector pane is visible on startup for multi-commit reviews. Toggle with `<leader>s` or `:set commits!`.                        |
| `show_log`                 | `true`       | Whether the persistent log pane (commit graph above the diff) opens once a review is on screen. Toggle with `<leader>g` or `:log`.                          |
| `show_changes`             | `false`      | Whether the changes window (working tree status in the file tree's place) opens once a review is on screen. Toggle with `<leader>t` or `:changes`.         |
| `log_height`               | window / 3   | Log pane height in rows, borders included. Unset, it takes a third of the window, at most 12 rows. Adjust with `<leader>+` / `<leader>-` or `:set logheight N`. |
| `show_reviewed`            | `true`       | Whether files already marked reviewed appear in the file tree and the diff. Set `false` to start a session showing only what is left. Toggle with `:set reviewed!`. |
| `mouse`                    | `true`       | Wheel scrolling, clicks, and drag-to-select. `:set mouse!` toggles it for the running session; off leaves the mouse to the terminal, so a plain drag selects text. |
| `mouse_scroll_lines`       | `3`          | Lines scrolled per mouse wheel tick in the diff, file list, comment list, help, and summary views; the commit list moves its cursor this many rows. Must be between 1 and 100; other values are ignored with a startup warning. |
| `leader`                   | `;`          | Single-character prefix for panel focus, sidebar toggles, and review-comment shortcuts. Invalid multi-character values are ignored with a startup warning. |
| `editor`                   | `$EDITOR`    | Editor command for the `e` / `:edit` handoff, split with shell-like quoting rules (e.g. `"code -w"`). Falls back to `$EDITOR`, then `vi`. Used when the embedded editor is not: see `embedded_editor`. |
| `embedded_editor`          | `true`       | Whether `e` / `:edit` open the file in the embedded editor (Helix, inside tuicr; `Ctrl-g` returns) rather than in `editor` / `$EDITOR`. Set `false` to always hand files to `$EDITOR`. Toggle for the session with `:set embedded_editor!`. Has no effect in a tuicr built without the editor (`--no-default-features`). See [KEYBINDINGS.md](KEYBINDINGS.md#embedded-editor). |
| `comment_vim`              | `false`      | Vim modal editing in the comment box; toggle at runtime with `:vim`. When off, default emacs/readline bindings.                                            |
| `q_quits`                  | `false`      | Restore bare `q` as a quit key in review modes. `:q`, `ZZ`, and `ZQ` work regardless of this setting.                                                     |
| `comment_tab_width`        | `4`          | Spaces inserted by Tab while typing in the vim comment box (Insert mode).                                                                                  |
| `wrap`                     | `false`      | Line wrap in the diff and the code view. Toggle with `zw` or `:set wrap!`.                                                                                 |
| `split`                    | `50`         | Old side's share of the side-by-side width, in percent (15–85). Adjust with `<leader><` / `<leader>>`, `:set split N`, or by dragging the `│` divider. |
| `tree_width`               | `20`         | File tree width, in percent of the area beside it (8–60). Adjust with `<leader>[` / `<leader>]`, `:set treewidth N`, or by dragging its border.         |
| `wrap_style`               | `gutter`     | Where wrapped unified diff rows continue: `gutter` (default) keeps wrapped content after the line-number gutter, leaving continuation rows without a line number or change bar; `flow` wraps from the left edge. |
| `relative_line_numbers`    | `false`      | Show gutter numbers as rendered-row distances from the cursor; the cursor line keeps its own line number. Toggle with `:set relativenumber!`.              |
| `ide_colors`               | `true`       | Side-by-side change colours by kind of change, as an IDE diff shows them: a removed line and the line that replaced it share the theme's edit colour (blue in most themes) with the changed words brighter, a line that was only added is green, one that was only removed is neutral grey, and the colour runs through the line-number gutter. `false` colours by side: old red, new green, with a `▌` marker. Toggle with `:set idecolors!`. |
| `find_index`               | `true`       | Keep an index of each repository for find in files (`:find`, `f`, `*`), so that only the first search reads every file. The index is a cache under the user cache directory (`…/tuicr/find-index/`, one directory per checkout; about 140 MB for the Linux kernel, a few kilobytes for a small project), never inside the repository, and can be deleted at any time. `false` searches with `rg` / `git grep` every time. |
| `cursor_line`              | `true`       | Highlight the current cursor line and visual selection.                                                                                                    |
| `search_highlight`         | `true`       | Highlight `/` search matches in the diff view. Clear at runtime with `Esc`; a new `/` search shows them again.                                             |
| `transparent_background`   | `true`       | Let the terminal background show through panels. `false` paints the theme's `panel_bg`.                                                                    |
| `scroll_offset`            | `0`          | Minimum lines visible above and below the cursor when scrolling (like Vim's `scrolloff`).                                                                  |
| `no_update_check`          | `false`      | Skip startup update check when `true`.                                                                                                                     |
| `review_watch_interval_ms` | `1000`       | Poll interval for persisted review-session changes. Set to `0` to disable automatic local-session reloads.                                                 |
| `single_file_view`         | `false`      | Start in single-file view for supported review targets. Pristine `--all-files` mode always starts in single-file view.                                     |
| `username`                 | `"user"`     | Display name stamped on local comments and used as the viewer identity for local comment coloring.                                                         |
| `diff_watch_interval_ms`   | `0`          | Poll interval for re-reading the local diff so uncommitted changes show without `:e`. The same tick refreshes the commit pane, including the "Staged changes" and "Unstaged changes" rows. A commit-range review, from `-r` or picked in the commit selector, keeps its range in the pane. With `-w` it refreshes only those two rows. Without it the pane never gains them. `0` (default) disables it. Ignored for PR and `--all-files` reviews. |
| `backend`                  | `libgit2`    | Git backend: `libgit2` or `cli`. Sparse-checkout repos auto-route to `cli`.                                                                                |
| `comment_types`            | (none)       | Comment categories. Untyped by default. See [Comment types](#comment-types).                                                                               |
| `export_legend`            | `true`       | Include the `Comment types:` legend in the exported review. Superseded by `legend` under [Export](#export).                                                |

The `[forge]`, `[export]` and `[lsp]` sections have their own tables: see [Forge](#forge), [Export](#export) and [Code intelligence](#code-intelligence).

## Whitespace comparison

`ignore_whitespace = "auto"` ignores whitespace in files with extensions
`json`, `js`, `jsx`, `mjs`, `cjs`, `ts`, `tsx`, and `rs`. Unknown extensions,
extensionless files, Python, and YAML compare normally unless overridden.

Use `[ignore_whitespace_overrides]` to replace the decision for an extension.
For example, `rs = false` keeps Rust whitespace changes and `custom = true`
ignores whitespace in `*.custom` files. Values keep the same meaning regardless
of the built-in defaults. Keys are case-insensitive extensions without a leading
dot, path, or glob. The table is ignored with a warning outside auto mode.

Auto mode is a review heuristic, not a guarantee of equivalent behavior:
whitespace inside strings can still matter in the listed languages. These
settings affect only local VCS diffs; pull-request diffs are unchanged.

## Themes

Bundled themes:

`dark`, `light`, `ayu-light`, `ayu-mirage`, `onedark`, `github-light`, `github-dark`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `everforest-dark`, `everforest-light`, `gruvbox-dark`, `gruvbox-light`, `nord-dark`, `nord-light`, `nord-dark-high-contrast`, `nord-light-high-contrast`, `solarized-light`, `solarized-dark`, `tokyo-night-storm`, `tokyo-night-day`.

Local themes:

- `--theme <name>` and config `theme = "<name>"` first check bundled theme names, then try `<themes dir>/<name>.toml`.
- `theme_dark` and `theme_light` follow the same bundled-then-local lookup.
- Bundled names win if a local file uses the same name.
- TOML comments are supported, so local theme files can document where palette values came from.

### Local theme file format

Local theme files are flat TOML files with required palette keys matching tuicr's UI colors.
Use the checked-in example for a complete file, then adjust the palette values to taste.

```toml
# ~/.config/tuicr/themes/my-theme.toml
# Local theme file names are selected by theme name.
# `theme = "my-theme"` loads `my-theme.toml` from the local themes directory.

panel_bg = "#011627"
bg_highlight = "#1d3b53"
fg_primary = "#c3ccdc"
fg_secondary = "#a1aab8"
# Optional: color selection markers independently of focused pane borders.
selection_marker = "#242d38"
# `syntax_theme` points to a local `.tmTheme` file, relative to this file.
syntax_theme = "my-theme.tmTheme"

# Remaining keys are required. See `examples/tuicr-teal.toml` for the full list.
diff_add = "#21c7a8"
diff_del = "#ff5874"
status_bar_bg = "#252c3f"
mode_bg = "#82aaff"
```

Notes:

- Palette color keys are required, except for the optional `selection_marker`, `diff_edit`, and `diff_edit_bg`.
- `diff_edit` (gutter marker) and `diff_edit_bg` (row background) color the lines you changed in `$EDITOR` this session. When omitted, tuicr picks a blue pair suited to `panel_bg`.
- Color values accept named terminal colors or `#RRGGBB`.
- `syntax_theme` is optional. When present it must point to a local `.tmTheme` file.
- Relative `syntax_theme` paths resolve relative to the local theme TOML file. If the local theme TOML file is a symlink and the syntax theme is not beside the symlink, tuicr also looks beside the symlink target.
- If `syntax_theme` is omitted, tuicr falls back to a bundled dark or light syntax theme based on the local theme background.
- If the configured syntax theme is missing or invalid, tuicr warns and uses the bundled syntax theme while keeping the local UI theme.
- `theme`, `theme_dark`, and `theme_light` may name either a bundled theme or a local theme file without the `.toml` suffix.
- A ready-to-copy example lives at [`examples/tuicr-teal.toml`](../examples/tuicr-teal.toml) with its matching [`examples/tuicr-teal-syntax.tmTheme`](../examples/tuicr-teal-syntax.tmTheme) syntax theme.

To try the checked-in example locally:

```sh
mkdir -p ~/.config/tuicr/themes
cp examples/tuicr-teal.toml examples/tuicr-teal-syntax.tmTheme ~/.config/tuicr/themes/
tuicr --theme tuicr-teal
```

### Selection markers

Local themes can set the optional `selection_marker` color independently of
`border_focused`, which otherwise colors both diff cursor markers/range bars and
focused pane borders. Selector arrows also use `selection_marker` when set;
omitting it preserves each indicator's existing appearance.

For matching marker and highlight colors, set these in your **local theme file**:

```toml
selection_marker = "#242d38" # optional marker foreground
cursor_line_bg = "#242d38"   # existing diff cursor-row background
bg_highlight = "#242d38"     # existing list/visual-selection background
```

The marker setting does not change row backgrounds, focused pane borders, or
informational text. PR numbers and commit hashes continue to use `cursor_color`.
It does not add backgrounds to selected commit-range rows that previously had none.
Values accept the same named colors or `#RRGGBB` syntax as other theme colors;
an invalid value rejects the theme. Switching themes uses the new theme's marker
setting; cancelling a theme preview restores the original setting.

### Resolution precedence

When multiple sources are set, tuicr resolves the theme in this order:

1. `--theme <THEME>` flag
2. `theme` in the config file
3. `theme_dark` + `theme_light` in config (chosen by appearance)
4. `theme_dark` alone or `theme_light` alone in config (appearance ignored)
5. `--appearance <MODE>` flag (only when no explicit theme or variants are set)
6. `appearance` in config (only when no explicit theme or variants are set)
7. Bundled default (`system`)

Invalid `--theme` values cause an immediate non-zero exit. The same is true when a selected
local theme file exists but is invalid. Invalid config-selected local themes emit startup warnings
and fall back through normal precedence.

## Comment types

Comment categories control:

- The classification badge shown in the TUI (color + label)
- The `[TYPE]` tag in the exported markdown and in comments submitted to a forge
- The Tab cycle order in comment mode

### Fields

| Field        | Required | Description                                                                             |
| ------------ | -------- | --------------------------------------------------------------------------------------- |
| `id`         | yes      | Stable internal value. Saved in sessions and used for matching.                         |
| `label`      | no       | Visible tag in the UI, export, and submitted comments (`[QUESTION]`, `[NITPICK]`). Defaults to `id` uppercased. |
| `definition` | no       | Guidance text for LLMs, included in the exported `Comment types:` legend.               |
| `color`      | no       | Comment badge / border color. Terminal name (`yellow`, `light_red`) or hex (`#RRGGBB`). |

### Defaults

If `comment_types` is missing, comments are **untyped** (`None`): no `[TYPE]` tag is prepended on
submit or export, and no badge is shown in the TUI. Define `comment_types` to opt into
classifications.

### The `None` type

`None` is always available regardless of config — it is the default when no types are configured,
and it is appended to the end of the Tab cycle when they are, so you can always leave a comment
untyped. An untyped comment never renders a `[TYPE]` tag, a badge, or a legend entry (file-level
comments still keep their `File-level:` marker on submit).

### `tuicr review add --type`

When `comment_types` is configured, `tuicr review add --type <id>` warns on stderr if `<id>` is not
one of them, listing the ids that are. The comment is still stored and the command still exits `0`,
so scripted callers keep working. With `comment_types` unset there is nothing to check against and
no warning is emitted.

### Replacement semantics

`comment_types` is a full replacement of the _configured_ types. If you define 2 types, those 2 —
plus `None` — are available, and the first configured type becomes the default. Invalid entries are
ignored with startup warnings; if every entry is invalid, tuicr falls back to `None` only.

### Minimal example

```toml
comment_types = [
  { id = "question", definition = "ask for clarification" },
  { id = "blocker", color = "red", definition = "must be fixed before merge" },
]
```

## Forge

Settings under the `[forge]` section control how tuicr submits reviews to GitHub, GitLab, Gitea,
Bitbucket, Azure DevOps, and Gerrit.

```toml
[forge]
comment_type_prefix = false
```

| Key                   | Default | Description                                                                                                                                                                 |
| --------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `comment_type_prefix` | `true`  | Prepend `[TYPE] ` to comment bodies on submit (e.g. `[ISSUE] Magic number should be a constant`). The tag uses the type's `label`, uppercased — the same text the TUI badge and export show. Set to `false` to send the raw comment body without a classification tag. |

When enabled (the default), submitted comments look like:

```
[SUGGESTION] Consider adding unit tests
[ISSUE] Magic number should be a named constant
[NOTE] File-level: This module could use a doc comment
```

When disabled, the same comments are submitted without the prefix:

```
Consider adding unit tests
Magic number should be a named constant
This module could use a doc comment
```

This applies to inline line comments, file-level comments, and review-level comments pushed via
`:submit`. The prefix works the same way on GitLab, Gitea, Bitbucket, Azure DevOps, and Gerrit
submissions.

## Export

Settings under the `[export]` section control the Markdown that `y` and `:clip` copy to the clipboard, and that `--stdout` prints. They do not affect reviews you push to a forge with `:submit`; see [Forge](#forge) for those.

Setting a string key to `""` omits that line along with the blank line after it:

```toml
[export]
intro = ""
scope_line = false
comments_header = "## Comments"
```

| Key                      | Default                                                                      | Description                                                                                                                                 |
| ------------------------ | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `intro`                  | `I reviewed your code and have the following comments. Please address them.` | Opening line above the comment list. Set to `""` to omit it.                                                                                |
| `scope_line`             | `true`                                                                       | Emit the `Reviewing <scope>` line naming the staged, unstaged, commit, or pull request scope.                                               |
| `pr_metadata`            | `true`                                                                       | Emit the `URL:` and `Head:` lines in pull request mode. Independent of `scope_line`, because an agent needs both to fetch the pull request. |
| `comments_header`        | `## Local tuicr Comments`                                                    | Heading above comments you wrote in the TUI. Set to `""` to omit it.                                                                        |
| `remote_comments_header` | `## Existing GitHub Comments`                                                | Heading above unresolved forge threads. Appears only in pull request mode. Set to `""` to omit it.                                          |
| `legend`                 | `true`                                                                       | Emit the `Comment types:` legend. Takes precedence over the top-level `export_legend` key when set.                                         |
| `session_header`         | `true`                                                                       | Emit the `## Session: <slug>` header naming the session. Set to `false` for agents that treat it as noise.                                  |
| `code_context`           | `true`                                                                       | Quote, under each line comment, the code it was written on (the commented lines marked `>`, two lines around them), and say once which version of the files the line numbers count. Set to `false` for the bare `file:line - text` list. |

The example above produces an export that opens directly on the comment list:

```markdown
## Comments

1. **[ISSUE]** `src/auth.rs:42` - Magic number should be a named constant
```

### Relationship to `export_legend`

The top-level `export_legend` key predates this section and still works. When both are set, `legend` wins. When `[export]` omits `legend`, `export_legend` stays in force, so adding an `[export]` block to trim the intro will not switch the legend back on.

## Code intelligence

Settings under the `[lsp]` section control C, C++ and Objective-C code intelligence (go to definition, find usages, symbol info), which tuicr gets from [clangd](https://clangd.llvm.org). clangd is not bundled: install it yourself (it ships with Xcode's command line tools and with LLVM). Nothing is started until you first use one of these commands, and with `enabled = false` nothing ever is.

The keys (`<leader>d`, `<leader>u`, `<leader>i`) and commands (`:def`, `:usages`, `:info`, `:lsp`) are described in [KEYBINDINGS.md](KEYBINDINGS.md#code-intelligence-cc).

```toml
[lsp]
clangd = "/opt/homebrew/opt/llvm/bin/clangd"
compile_commands = "build-arm"
jobs = 2
```

| Key                | Default     | Description |
| ------------------ | ----------- | ----------- |
| `enabled`          | `true`      | Whether code intelligence is available. `false` turns the commands into a message and never starts clangd. |
| `clangd`           | `clangd`    | The clangd program: a name looked up on `PATH`, or a path (`~/` is your home directory). |
| `args`             | `[]`        | Extra clangd arguments, appended after tuicr's own. An argument that names one of tuicr's defaults replaces it (`"--log=verbose"`, `"-j=8"`). `--compile-commands-dir` and `--pch-storage` are tuicr's to set and are ignored here. |
| `compile_commands` | (searched)  | The compile database to use: a `compile_commands.json`, or the directory holding one. Relative paths are taken from the repository root; `~/` is your home directory. Set, it wins over anything the search finds; if it turns out unusable, the search runs as if it were unset. |
| `jobs`             | cores / 4   | clangd worker threads (`-j`), which is also how many files it indexes at once. Unset, a quarter of the cores, at least 2 and at most 4. Must be 1 or more. |
| `background_index` | `true`      | Let clangd index the whole project in the background, so definitions and usages in files you have not opened are found. `false` keeps answers to the files tuicr has shown clangd. |

A key of the wrong type is ignored with a startup warning and the rest of the section still applies.

### The compile database

clangd needs to know how each file is compiled, which it reads from a `compile_commands.json`. tuicr looks for one, in this order of preference:

1. `compile_commands` from the config, when set and usable.
2. The most recently modified of: `compile_commands.json` at the repository root, one directory down (`build/`), two directories down (`out/Debug/`), and the one `:lsp cmake` generated. Hidden directories, `node_modules` and `target` are not searched.

A database is usable when it parses and its first entry names a directory and a file that exist on this machine. That turns down databases written inside a container, whose paths are the container's.

With no database, clangd still answers for what it can see from one file: symbols defined in it and in headers beside it. `:lsp` says which database is in use, why, and which were turned down.

For a CMake project, `:lsp cmake [cmake arguments]` generates a database without touching the repository: it runs `cmake [your arguments] -S <repo> -B <state>/cmake-build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON` from the repository root, then restarts clangd. Your arguments come first so that nothing in them can move the build directory back into the repository; `-S`, `-B` and the arguments that make `cmake` do something other than configure (`--build`, `--install`, `-P`, `-E`, ...) are refused. Configuring executes the project's CMake code, so tuicr never does it unasked.

### Where it keeps its files

tuicr and the clangd it starts write nothing into the repository under review: no `.cache/clangd`, no `compile_commands.json`, no build directory. Everything goes to a state directory per repository:

| Platform | State directory                                    |
| -------- | -------------------------------------------------- |
| macOS    | `~/Library/Caches/tuicr/lsp/<repo>-<hash>/`        |
| Linux    | `$XDG_CACHE_HOME/tuicr/lsp/<repo>-<hash>/` (default: `~/.cache/tuicr/lsp/…`) |
| Windows  | `%LOCALAPPDATA%\tuicr\cache\lsp\<repo>-<hash>\` |

`<repo>` is the worktree's directory name and `<hash>` the first 12 hex digits of the SHA-256 of its full path, so two checkouts of one project keep separate state. Inside it:

| Path                        | Contents                                                           |
| --------------------------- | ------------------------------------------------------------------ |
| `cdb/compile_commands.json` | A link to the database in use (a copy where links are unavailable). |
| `cdb/.cache/clangd/index/`  | clangd's background index.                                         |
| `cmake-build/`              | The `:lsp cmake` build directory.                                  |
| `clangd.log`, `cmake.log`   | What clangd wrote to stderr this run, and the last `:lsp cmake` output. |

Set the environment variable `TUICR_LSP_STATE_DIR` to keep the per-repository directories somewhere else (it replaces the `…/tuicr/lsp` part). A location inside the repository is refused. The state is a cache: deleting it costs a re-index.

## .tuicrignore

tuicr reads `.tuicrignore` from the repository root and excludes matching files from all review diffs. Rules follow gitignore-style pattern matching, including `!` negation.

`.gitignore` files are also honored automatically, at every directory level the way git applies them: a nested `.gitignore` can re-include what a parent one ignores.

Example:

```gitignore
target/
dist/
*.lock
!Cargo.lock
```

## Compact folders

Set `compact_folders = true` to reduce nesting in the file tree. For example,
`app/src/main/kotlin/Editor.kt` appears as one `app/src/main/kotlin/` directory
row with `Editor.kt` one level below it.

A chain stops at a directory containing a review file directly or more than one
child directory. Chains follow the active file filters, so hiding a sibling can
join more directories. Opening or closing a joined row affects the whole chain;
expand-all, collapse-all, and full-path search continue to work. Long labels use
the existing horizontal scrolling. The default is `false`; there is no runtime
toggle.
