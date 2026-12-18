# tuicr

**A code review TUI with vim keybindings. Export to GitHub, GitLab, Gitea, Bitbucket, Azure DevOps, Gerrit, or clipboard.**

[![Crates.io](https://img.shields.io/crates/v/tuicr)](https://crates.io/crates/tuicr)
[![License](https://img.shields.io/crates/l/tuicr)](./LICENSE)
[![Website](https://img.shields.io/badge/website-tuicr.dev-green)](https://tuicr.dev)

![demo](./public/tuicr-demo.gif)

> [!TIP]
> Pronounced "tweaker".

## What it does

- GitHub-style continuous diff in the terminal. Scroll through every changed file in one stream.
- PR-style comments at the line, range, file, and review level. 
- Review tracking at file or hunk granularity, persisted across sessions.
- Three export targets: push a real review to GitHub, GitLab, Gitea, Bitbucket, Azure DevOps, or Gerrit, copy
  structured markdown to your clipboard, or pipe to stdout.
- Commit selector with an IDE-style branch graph: colored tracks across local and
  remote-tracking branches, with branch chips on tips and `main` / `master` always on the
  leftmost track.
- Three-pane merge conflict resolution (ours | result | theirs), with each pane attributed
  to its branch and commit: pick ours/theirs/both per conflict, preview the result live,
  write, and stage — straight from the commit selector or `:merge`. A conflicted submodule,
  a path one side deleted and a binary file take one side whole.
- Cherry-pick or rebase from the commit selector (`p` / `b`); conflicts drop you straight
  into the resolution view.
- Repo switcher (`;r`): fuzzy-jump to any repository you opened before without leaving
  tuicr, and `:fetchall` fetches every one of them in the background. Started outside a
  repository, tuicr opens the one you used last.
- An editor inside the review: `e` opens the file at the cursor in an embedded
  [Helix](https://helix-editor.com), with your own Helix config and language servers.
  `Ctrl-g` goes back to the review, which reloads the diff and tints what you changed.
- A code view for reading around the change (`;v`): the whole file with an annotate gutter,
  the project's folder tree beside it and the file's history underneath. `Enter` on a line
  shows the file as of the commit that last changed it, `Ctrl-o` jumps back, `q` returns to
  the review. `f` finds in every file and `*` follows the word on the line, and `c` comments
  on any line of any file: the diff then shows that line too, with the code around it.
- C/C++ code intelligence in the diff through clangd: go to definition, find usages and
  symbol info for a symbol on the cursor line (`;d` / `;u` / `;i`). clangd starts on first
  use and writes nothing into the repository: its index, and the compile database
  `:lsp cmake` can generate, live in tuicr's cache directory.
- Works with git, jj, and mercurial. Reviews uncommitted changes, commit ranges, or any GitHub PR,
  GitLab MR, Gitea PR, Bitbucket PR, Azure DevOps PR, or Gerrit change.

## Install

```bash
curl -fsSL tuicr.dev/install.sh | sh
# or
brew install tuicr
# or
sudo pacman -S tuicr
```

<details>
<summary>Other install methods (cargo, mise, nix, binaries, source)</summary>

```bash
# Cargo
cargo install tuicr

# Mise
mise use github:agavra/tuicr

# Nix
nix run github:agavra/tuicr
```

Pre-built binaries: [GitHub Releases](https://github.com/agavra/tuicr/releases). Linux releases
include dynamically linked GNU and static musl variants.

From source:

```bash
git clone https://github.com/agavra/tuicr.git
cd tuicr
scripts/check-deps.sh   # what this machine has and lacks, to build and to run
cargo install --path .
```

</details>

Update the active installation with one command:

```bash
tuicr update
tuicr update 0.18.0 # Install a known-good version
```

`tuicr update` uses Homebrew, Cargo, Mise, or a Nix profile when that manager owns the
executable. Install-script and manually downloaded binaries update in place from the matching
GitHub release asset after SHA-256 verification. Exact-version installs support Cargo and direct
binaries; use the package manager's pinning workflow for Homebrew, Mise, or Nix. A `nix run`
invocation is temporary rather than installed; rerun it to use the current flake, or use
`nix profile install github:agavra/tuicr` for an installation that `tuicr update` can upgrade.

## Quick start

```bash
tuicr                       # Pick from a commit selector
tuicr tui                   # Same TUI, explicit subcommand
tuicr -w                    # Uncommitted changes (skip selector)
tuicr -r main..HEAD         # Commit range
tuicr --file f.md --line 42 # Annotate a file, starting at line 42
tuicr pr 125                # GitHub, Gitea, Bitbucket, or Azure DevOps PR, or Gerrit change
tuicr pr 125 --remote up    # Use a named Git remote's fetch URL
tuicr mr 125                # GitLab MR
tuicr tui pr 125            # GitHub PR via explicit TUI subcommand
tuicr tui mr 125            # GitLab MR via explicit TUI subcommand
tuicr --stdout              # Pipe the review to stdout
tuicr review list           # List saved local review sessions
tuicr update                # Update the active installation
tuicr update 0.18.0         # Install a known-good version
```

Every flag, environment variable, and exit code in [docs/CLI.md](docs/CLI.md).

Inside tuicr, navigate with `j`/`k`, press `c` to comment, then `y` to copy the review or
`:submit` to push it to GitHub, GitLab, Gitea, Bitbucket, Azure DevOps, or Gerrit. When reopening a
pull request you've reviewed before, tuicr preselects commits newer than your latest submitted
review when that metadata is available; commits already covered by that review are marked with
`✓` in the inline selector.
(Bitbucket does not record which commit an approval covered, so that preselection does not apply
there.)
Use `:summary` during a review to show every pending local-draft comment. The summary replaces the
diff while leaving the file sidebar visible when it is open. The first
comment is selected when the view opens; use `j`/`k` to select the next or previous comment, and
the view scrolls automatically to keep it visible. Press `Enter` to jump to the selected comment
in the continuous diff, leaving single-file view if necessary, or `Esc` to return to the diff. If
its file or hunk is already marked reviewed, tuicr reveals the target without clearing that
reviewed state.
Press `dd` to delete the selected local draft, even if its original line or file is absent from
this diff. Return with `Esc` and use `:w` to save the deletion, as with diff-view deletion.
Auto-detects git, jj, or mercurial. SHA-256 Git repositories automatically use the Git CLI backend,
including when reviewing root commits; ordinary SHA-1 repositories still default to libgit2.

## How it compares

| | tuicr | [hunk](https://github.com/modem-dev/hunk) | [lumen](https://github.com/jnsahaj/lumen) | `gh pr review` | `git diff` |
|---|:---:|:---:|:---:|:---:|:---:|
| TUI diff viewer | ✅ | ✅ | ✅ | ❌ | ❌ |
| Write comments in the TUI | ✅ | ✅ | ✅ | ❌ | ❌ |
| Vim keybindings | ✅ | ❌ | partial¹ | ❌ | ❌ |
| Push inline review to GitHub | ✅ | ❌ | ❌ | partial² | ❌ |
| Push inline review to GitLab | ✅ | ❌ | ❌ | ❌ | ❌ |
| Push inline review to Gitea | ✅ | ❌ | ❌ | ❌ | ❌ |
| Push inline review to Bitbucket | ✅ | ❌ | ❌ | ❌ | ❌ |
| Push inline review to Azure DevOps | ✅ | ❌ | ❌ | ❌ | ❌ |
| Push inline review to Gerrit | ✅ | ❌ | ❌ | ❌ | ❌ |
| Agent-ready markdown export | ✅ | via CLI skill | ❌ | ❌ | ❌ |
| git | ✅ | ✅ | ✅ | ❌ | ✅ |
| jj | ✅ | ✅ | ✅ | ❌ | ❌ |
| Mercurial (hg) | ✅ | ❌ | ❌ | ❌ | ❌ |
| Single static binary | ✅ | ✅ | ✅ | ✅ | ✅ |

¹ Lumen has `j`/`k` navigation but no broader vim model (visual mode, `{N}G`, `Ctrl-d`/`Ctrl-u`,
etc.).

² `gh pr review` posts approve/comment/request-changes at the review level only. No inline line
comments.

## Export your review

When you're done reviewing, send your comments wherever the work continues.

### To GitHub

`:submit` opens a picker for Comment, Approve, Request changes, or Draft. Inline comments land
on the right lines as a real PR review. Review-level comments become the review summary.
Requires `gh` authenticated to the repo.

### To GitLab

`:submit` offers Comment, Approve, Request changes, or Draft on a GitLab MR. Inline comments post
as discussion notes, or as draft notes for Draft. Review-level comments become the summary.
Requires `glab` authenticated to the host. Request changes needs your account to be an assigned
reviewer. See [docs/GITLAB.md](docs/GITLAB.md) for setup, self-hosted instances, and
troubleshooting.

### To Gitea

`:submit` offers Comment, Approve, Request changes, or Draft on a Gitea pull request. Inline
comments post as review comments and review-level comments become the summary, all in one request.
Requires [`tea`](https://gitea.com/gitea/tea) with a login for the instance (`tea logins add`).
Multi-line comments collapse to their last line — Gitea has no range form. See
[docs/GITEA.md](docs/GITEA.md) for setup, self-hosted detection, and limitations.

### To Bitbucket

`:submit` offers Comment or Approve on a Bitbucket Cloud PR. Inline comments post as inline PR
comments, multi-line ranges included; review-level comments become general PR comments. Requires
`bkt` authenticated to `bitbucket.org`. Request changes and Draft are not supported yet, and
Bitbucket Data Center is out of scope. See [docs/BITBUCKET.md](docs/BITBUCKET.md) for setup,
required token scopes, and troubleshooting.

### To Azure DevOps

`:submit` offers Comment, Approve, or Request changes on an Azure DevOps PR. Inline comments post
as PR comment threads; Approve/Request changes also cast a reviewer vote. Auth is a Personal
Access Token in `AZURE_DEVOPS_EXT_PAT` (preferred — works with enterprise tenants), falling back
to `az login` via the Azure CLI. Run tuicr from a local clone of the repo — Azure exposes no
unified-diff API, so the diff is built with `git diff base...head`. See
[docs/AZURE.md](docs/AZURE.md) for setup, supported URL forms, and MVP limitations.

### To Gerrit

`:submit` offers Comment, Approve, Request changes, or Draft on a Gerrit change. Inline comments
post as Gerrit comments (multi-line ranges included) and the review-level comment becomes the
change message; Approve votes `Code-Review +2` and Request changes votes `-1`. Draft keeps
everything as Gerrit draft comments so you can publish from the web UI; tuicr keeps showing them,
marked `draft`. Auth is your Gerrit HTTP
password in `GERRIT_USERNAME` / `GERRIT_PASSWORD`. Run tuicr from a local clone — the diff is
built with `git diff base..head` after fetching the change's patch-set ref. See
[docs/GERRIT.md](docs/GERRIT.md) for setup, detection of self-hosted hosts, and limitations.

### To your coding agent

`y` or `:clip` copies a structured markdown block to your clipboard. Each comment has a number
and a file/line anchor, and a line comment quotes the code it was written on:

````markdown
I reviewed your code and have the following comments. Please address them.

Line numbers are for the working tree as it was when the comments were written. Each comment
quotes the code it was written on, `>` marking the commented lines; if that code has since
moved, find it by its text.

1. `src/auth.rs` - Consider adding unit tests
2. `src/auth.rs:42` - Magic number should be a named constant
   ```
     40: fn session_ttl() -> Duration {
     41:     // one day
   > 42:     Duration::from_secs(86400)
     43: }
   ```
````

Paste it back to any coding agent (Claude, Codex, Cursor, etc). The quoted code is what keeps
a terse comment ("should be >=") pointing at the right line once the agent, or you, have
edited the file and the line numbers have moved. `[export] code_context = false` gives the
bare list ([docs/CONFIG.md](docs/CONFIG.md#export)).

For an agent-driven workflow where your agent opens tuicr in a cmux, Rex, tmux, Zellij, or
Herdr split pane, see [skills/tuicr/SKILL.md](skills/tuicr/SKILL.md).

### To stdout

Run with `--stdout` to pipe the markdown to another process:

```bash
tuicr --stdout > review.md
tuicr --stdout | pbcopy
```

## Review session CLI

`tuicr review` exposes saved sessions without opening the TUI. It can list
sessions, add, delete, and clear comments, and print stored comments for
agent and script
integrations. See [docs/REVIEW_CLI.md](docs/REVIEW_CLI.md).

The TUI creates a persisted session file when a review target becomes active,
so collaborative tools can add comments immediately. Empty auto-created session
files are removed when the TUI exits. `tuicr review list` marks currently open
TUI sessions with `"active": true`.

Inside the TUI, the review target selector's **Sessions** tab lists the saved
reviews for the current checkout, so you can resume one by picking it instead of
retyping the commit range it was opened with. Open it with `:sessions` or cycle
to it with `Tab`. Press `dd` to delete the review under the cursor after a
confirmation prompt, and `a` to reveal reviews holding no comments and no
reviewed files, which are hidden by default.

## Library API

tuicr also exposes a Rust library API for tools that want to build on top of its
persisted review sessions. `ReviewStore` can list sessions for a checkout, load a
session, and add review, file, line, or range comments using the same insertion
primitive as the TUI.

```rust
use tuicr::{AddCommentRequest, CommentTarget, CommentType, LineSide, ReviewStore};

let store = ReviewStore::new();
let sessions = store.list_sessions_for_repo("/path/to/repo")?;
let session = &sessions[0].session_ref;

store.add_comment(
    session,
    AddCommentRequest {
        target: CommentTarget::Line {
            path: "src/main.rs".into(),
            line: 42,
            side: LineSide::New,
        },
        content: "Handle the empty case here.".into(),
        comment_type: CommentType::from_id("issue"),
    },
)?;
```

## Embedded editor

`e` and `:edit` open the file in [Helix](https://helix-editor.com), running inside tuicr and
drawn in its window. It is Helix itself: your `~/.config/helix` config and theme, tree-sitter
highlighting, language servers, pickers, splits. Only Helix's own git gutter is left out; the
review is where changes show. It stays loaded while you review, so going back and forth is
instant.

- `Ctrl-g` returns to the review. So does closing the editor's last view (`:q`, `:wq`).
- Run `tuicr --helix-setup` once. It copies Helix's queries and themes into tuicr's data
  directory and fetches and builds the tree-sitter grammars there (needs `git` and a C
  compiler). The grammars are what gives the editor syntax highlighting.
- Building tuicr with the editor needs rustc 1.90 or newer.
- To keep `$EDITOR` instead: `:set noembedded_editor` for the session, `embedded_editor = false`
  in `config.toml`, or build without it (`cargo build --no-default-features`).

Details and limits: [docs/KEYBINDINGS.md](docs/KEYBINDINGS.md#embedded-editor).

## Configuration

Path: `~/.config/tuicr/config.toml` on Linux/macOS, `%APPDATA%\tuicr\config.toml` on Windows.

```toml
theme = "catppuccin-mocha"
diff_view = "side-by-side"   # or "unified"
ignore_whitespace = false    # ignore all whitespace in local VCS diffs
appearance = "system"        # or "dark" / "light"
mouse = true
leader = ";"                  # configurable prefix for leader shortcuts
editor = "nvim"               # editor for `e` / `:edit`; overrides $EDITOR
embedded_editor = true        # `e` opens the file in Helix inside tuicr; false: always $EDITOR
comment_vim = false           # vim modal editing in the review comment box
relative_line_numbers = false # show rendered-row distances in the diff gutter

[[comment_types]]
id = "issue"
color = "red"
definition = "must fix before merge"
```

Bundled themes: `dark`, `light`, `ayu-light`, `ayu-mirage`, `onedark`, `github-light`,
`github-dark`, `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`,
`catppuccin-mocha`, `everforest-dark`, `everforest-light`, `gruvbox-dark`,
`gruvbox-light`, `nord-dark`, `nord-light`, `nord-dark-high-contrast`,
`nord-light-high-contrast`, `solarized-light`, `solarized-dark`, `tokyo-night-storm`,
`tokyo-night-day`.

Local themes: set `theme = "my-theme"` or run `tuicr --theme my-theme`, then create
`~/.config/tuicr/themes/my-theme.toml` on Linux/macOS or `%APPDATA%\tuicr\themes\my-theme.toml`
on Windows. Local themes may reference a local `syntax_theme = "my-syntax.tmTheme"` file for
syntax highlighting. A ready-to-copy example lives at [`examples/tuicr-teal.toml`](examples/tuicr-teal.toml)
with its matching [`examples/tuicr-teal-syntax.tmTheme`](examples/tuicr-teal-syntax.tmTheme) syntax theme.

Full options, theme resolution precedence, `comment_types` semantics, the `[lsp]` section
(clangd for C/C++ code intelligence) and `.tuicrignore` rules in [docs/CONFIG.md](docs/CONFIG.md).

## Keybindings

A first-session cheatsheet. Press `Ctrl-p` inside tuicr to search every action
and its keys, or `?` for the full reference.

| Key | Action |
|---|---|
| `Ctrl-p` | Command palette: find any action by name, see its keys, run it |
| `;` (leader) | Pause after it to see every leader key |
| `j` / `k` | Down / up |
| `Ctrl-d` / `Ctrl-u` | Half-page down / up |
| `g` / `G` | Top / bottom |
| `{` / `}` | Previous / next file |
| `[` / `]` | Previous / next hunk |
| `h` / `l` | Pan long lines (`zH` / `zL` by half a column, `zs` / `ze` to the start / end) |
| `zw` | Wrap long lines, or go back to panning them (also in the code view) |
| `m` / `M` | Next / previous comment |
| `/` | Search the diff by case-insensitive regex, or search the file tree/help by text — whichever is focused/open |
| `f` | Find in files: the command line opens with `find `; results fill in as the search reads. After the first search of a repository an index answers, so later ones are near-instant. `;F` brings the last results back from any pane (the code view included), and `;m` / `;M` step to the next / previous match in any file |
| `n` / `N` | Next / previous change; while a search is highlighted, next / previous match (wraps) — `Esc` clears |
| `i` / `e` (file tree) | Filter files in / out by regex; narrows the tree **and** the diff |
| `I` / `E` (file tree) | Clear the include / exclude filter |
| `c` / `C` | Add line / file comment |
| `v` / `V` | Visual mode (range comment) |
| `s` (visual mode) | Suggest changes to the selected code lines |
| `r` | Toggle file reviewed |
| `R` | Toggle hunk reviewed |
| `e` | Open focused file in the embedded editor, or in `$EDITOR` when that is off (in PR review: the PR's revision, in `$EDITOR` as a read-only copy when the checkout differs) |
| `Ctrl-g` (embedded editor) | Back to the review; the editor keeps its buffers |
| `;v` | Code view: the whole file with blame, the folder tree and (`;H`) the file's history; `;v` or `q` comes back. [Keys](docs/KEYBINDINGS.md#code-view) |
| `Enter` / `p` (code view) | Show the file as of the commit that last changed the line / as it was before that commit |
| `Ctrl-o` / `Ctrl-i` (code view) | Back / forward through the places visited (`<` / `>` too, for terminals and multiplexers that keep the `Ctrl` keys) |
| `y` | Copy all comments (the review) to clipboard |
| `:edit` | Open focused file in the embedded editor or `$EDITOR` |
| `:set embedded_editor!` | Switch `e` between the embedded editor and `$EDITOR` for the session |
| `:q!` | Quit even with unsaved buffers in the embedded editor |
| `:local` | Compare a commit-range review with your working tree (again goes back); lines edited in the editor are tinted blue |
| `:clearedits` | Forget the lines edited in the editor (drops the tint) |
| `:submit` | Push review to GitHub, GitLab, Gitea, Bitbucket, Azure DevOps, or Gerrit |
| `:theme` | Open a live-preview theme picker (`/` to filter); `:theme <name>` applies directly. Session-only; set `theme` in `config.toml` to keep it |
| `Tab` in `:` prompt | Complete or cycle commands |
| `;<` / `;>`, `;[` / `;]` | Move the side-by-side divider, resize the file tree (or drag them) |
| `:set idecolors!` | Side-by-side colours by change (modified blue, added green, removed grey) or by side (old red, new green) |
| `;z` | Zen mode: diff only |
| `;g` / `;b` | Log pane (commit graph) / branch picker |
| `;r` | Repo switcher: type to fuzzy-filter the repositories you opened before, `Enter` switches (`;r` `Enter` flips between the last two); `:repo <path>` opens a new one |
| `:fetchall` | Fetch every remote of every repository on the switcher's list in the background (`Ctrl-f` in the switcher) |
| `F` / `S` in the log | Fetch every remote / show one branch, picked from the branch list |
| `:set mouse!` | Hand the mouse to the terminal (a plain drag selects text) or take it back |
| `;t` | Changes window: working tree status with staging, discard and commit (submodules nested) |
| `;R` / `:amend` | Reword the last commit from any view (HEAD's message only; staged changes stay staged) |
| `t` / `T` in the log | Tag the cursor commit: lightweight / annotated (asks for the message); `:tag [-a] NAME [COMMIT] [-m MSG]` |
| `;d` / `;u` / `;i` | C/C++: definition, usages, info for a symbol on the cursor line (`:def`, `:usages`, `:info [name]`); several symbols on the line open a one-key picker |
| `:lsp` | Code intelligence status (clangd, compile database); `:lsp restart`, `:lsp stop`, `:lsp cmake [args]` generates a compile database outside the repository |
| `Ctrl-l` | Redraw the whole screen |
| `?` | Toggle full help |

While composing a comment in the default editor, `↑` / `↓` move one displayed row,
including wrapped rows, preserving the column where possible.

Full reference in [docs/KEYBINDINGS.md](docs/KEYBINDINGS.md).

## Sponsors

Thanks to the folks below for keeping tuicr development going, it means a lot to have the
work I'm doing here appreciated!

<p>
  <a href="https://www.coderabbit.ai/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="./public/sponsors/coderabbit-dark.svg">
      <img src="./public/sponsors/coderabbit-light.svg" alt="CodeRabbit" height="40">
    </picture>
  </a>
</p>

## License

MIT licensed. Contribution notes in [CONTRIBUTING.md](CONTRIBUTING.md).
