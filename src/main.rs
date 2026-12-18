use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use crossterm::{
    event::{self, Event, KeyEventKind},
    execute, queue,
    terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate},
};

use ratatui::layout::Size;

use tuicr::app::{
    self, App, AppStartupOptions, EditorRoute, FocusedPanel, InputMode, LaunchSettings,
};
use tuicr::busy::BusyIndicator;
use tuicr::cli::parse_cli_args;
use tuicr::config::IgnoreWhitespaceConfig;
use tuicr::editor::{EditorCommand, EditorError, EditorLaunch, EditorSurface};
use tuicr::handler::{
    handle_branch_picker_action, handle_changes_pane_action, handle_code_view_action,
    handle_command_action, handle_comment_action, handle_comment_navigator_action,
    handle_commit_select_action, handle_commit_selector_action, handle_confirm_action,
    handle_console_action, handle_diff_action, handle_file_list_action, handle_find_results_action,
    handle_help_action, handle_merge_conflict_action, handle_mouse_event, handle_palette_action,
    handle_rebase_editor_action, handle_repo_picker_action, handle_search_action,
    handle_stash_picker_action, handle_submit_action_picker_action, handle_submit_confirm_action,
    handle_submit_resolver_action, handle_summary_action, handle_theme_picker_action,
    handle_visual_action,
};
use tuicr::input::catalog::Prefix;
use tuicr::input::{
    Action, map_changes_pane_mode, map_code_view_filter_mode, map_file_tree_mode_with_q_quits,
    map_file_tree_prompt_mode, map_key_to_action_with_q_quits, map_log_pane_mode,
    map_target_filter_mode, map_theme_picker_filter_mode,
};
use tuicr::terminal_state::{TerminalFeatures, TerminalSession};
use tuicr::theme::{is_syntax_theme_fallback_warning, resolve_theme_with_config};
use tuicr::vcs::{DiffWhitespaceMode, GitBackendPreference, WhitespaceAutoPolicy};
use tuicr::{config, handler, profile, ui, update};

/// Timeout for the "press Ctrl+C again to exit" feature
const CTRL_C_EXIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Upper bound on events consumed between two repaints. High enough that a whole
/// trackpad gesture collapses into one frame, low enough that held-key
/// auto-repeat still shows progress instead of sitting on a stale frame.
const EVENT_DRAIN_LIMIT: usize = 32;

fn preferred_startup_warning(warnings: &[String]) -> Option<&str> {
    warnings
        .iter()
        .find(|warning| is_syntax_theme_fallback_warning(warning))
        .or_else(|| warnings.first())
        .map(String::as_str)
}

/// First-poll timeout while the embedded editor has focus: its background
/// work (language servers, timers) is pumped once per pass of the loop, so a
/// shorter wait is what keeps completions and diagnostics prompt.
const EDITOR_FIRST_POLL: Duration = Duration::from_millis(10);

/// How long the loop may wait for the next event after already consuming
/// `drained` of them: the first blocks so an idle TUI costs nothing, later ones
/// are only taken if already queued. `None` ends the burst. `editor_focused`
/// shortens the first wait only (see [`EDITOR_FIRST_POLL`]).
fn event_drain_timeout(drained: usize, editor_focused: bool) -> Option<Duration> {
    match drained {
        0 if editor_focused => Some(EDITOR_FIRST_POLL),
        0 => Some(Duration::from_millis(50)),
        n if n < EVENT_DRAIN_LIMIT => Some(Duration::ZERO),
        _ => None,
    }
}

/// Where panics are persisted: the tuicr data dir (`~/.local/share/tuicr`
/// on Unix), since the on-screen message is often unreadable.
fn panic_log_path() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "tuicr").map(|dirs| dirs.data_dir().join("panic.log"))
}

/// Whether a panic on the current thread takes tuicr down, so the terminal
/// has to be given back: only one on the thread that runs the event loop.
fn panic_ends_the_tui(main_thread: std::thread::ThreadId) -> bool {
    std::thread::current().id() == main_thread
}

/// What the panic hook does with a panic besides logging it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanicCourse {
    /// Inside a call into the embedded editor, which the pane slot
    /// catches: the editor is closed and the review goes on, so the
    /// terminal stays the TUI's and nothing is printed. The slot keeps the
    /// account of it for the status line.
    Contained,
    /// On the thread that runs the event loop: tuicr is going down. The
    /// terminal is given back and the panic is printed.
    EndsTheTui,
    /// On a worker thread while a TUI session has the terminal: the loop
    /// goes on drawing, so nothing may be printed over its frame. The loop
    /// reports the panic in the status line.
    ToldToTheLoop,
    /// On a worker thread with no TUI on the terminal (`tuicr review`,
    /// `tuicr update`, startup, the way out): printed like any panic.
    Printed,
}

fn panic_course(contained: bool, ends_the_tui: bool, tui_open: bool) -> PanicCourse {
    match (contained, ends_the_tui, tui_open) {
        (true, _, _) => PanicCourse::Contained,
        (false, true, _) => PanicCourse::EndsTheTui,
        (false, false, true) => PanicCourse::ToldToTheLoop,
        (false, false, false) => PanicCourse::Printed,
    }
}

/// A panic on one line, as the status line shows it.
fn panic_on_one_line(panic: &str) -> String {
    panic.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The last panic on a worker thread that the event loop has not reported
/// yet, as one line.
static BACKGROUND_PANIC: Mutex<Option<String>> = Mutex::new(None);

/// Called from the panic hook on a worker thread, so it must not block or
/// panic itself: a summary that cannot be stored is only in the log.
fn note_background_panic(panic: &str) {
    if let Ok(mut slot) = BACKGROUND_PANIC.try_lock() {
        *slot = Some(panic_on_one_line(panic));
    }
}

/// The status-line text for a worker-thread panic, once per panic.
fn take_background_panic() -> Option<String> {
    let panic = BACKGROUND_PANIC.try_lock().ok()?.take()?;
    Some(match panic_log_path() {
        Some(path) => format!(
            "A background task {panic}; details logged to {}",
            path.display()
        ),
        None => format!("A background task {panic}"),
    })
}

fn should_probe_keyboard_enhancement(output_to_stdout: bool, stdin_is_terminal: bool) -> bool {
    !output_to_stdout && stdin_is_terminal
}

/// The terminal's width in columns, when it can be told.
fn terminal_width() -> Option<u16> {
    crossterm::terminal::size().ok().map(|(width, _)| width)
}

fn main() -> anyhow::Result<()> {
    profile::init_from_env();

    // Setup panic hook to restore terminal on panic. Also persist the
    // panic to a log file: a panic mid-draw can be invisible in the
    // terminal (alternate screen teardown races the message), and the log
    // is then the only evidence of what happened.
    //
    // Only a panic on this thread ends tuicr. One on a worker thread (the
    // embedded editor's runtime, which catches it and carries on; a fetch)
    // leaves the event loop drawing, so the terminal stays the TUI's: it is
    // logged, and the loop reports it in the status line. With no TUI on
    // the terminal there is no frame to keep clean and no loop to report
    // it, so a worker's panic is printed as it always was.
    //
    // A panic on this thread inside a call into the embedded editor does
    // not end tuicr either: the pane slot catches it and closes the
    // editor. The hook runs before the unwinding gets there, so it asks.
    let original_hook = std::panic::take_hook();
    let main_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |panic_info| {
        let contained =
            tuicr::helix::note_contained_panic(|| panic_on_one_line(&panic_info.to_string()));
        let course = panic_course(
            contained,
            panic_ends_the_tui(main_thread),
            tuicr::terminal_state::session_open(),
        );
        if course == PanicCourse::EndsTheTui {
            tuicr::terminal_state::restore_stdio_best_effort();
        }
        let backtrace = std::backtrace::Backtrace::force_capture();
        if let Some(path) = panic_log_path() {
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
            if let Ok(mut log) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write as _;
                let _ = writeln!(
                    log,
                    "==== tuicr v{} panic ====\n{panic_info}\n{backtrace}\n",
                    env!("CARGO_PKG_VERSION")
                );
            }
            if matches!(course, PanicCourse::EndsTheTui | PanicCourse::Printed) {
                eprintln!("tuicr panicked; details logged to {}", path.display());
            }
        }
        match course {
            // The pane slot has the account of it.
            PanicCourse::Contained => {}
            // The default hook would print over the frame on screen.
            PanicCourse::ToldToTheLoop => note_background_panic(&panic_info.to_string()),
            PanicCourse::EndsTheTui | PanicCourse::Printed => original_hook(panic_info),
        }
    }));

    // Parse CLI arguments and resolve theme
    // This also configures syntax highlighting colors before diff parsing
    let mut cli_args = profile::time("startup.parse_cli_args", parse_cli_args);
    if cli_args.update_command {
        let outcome = match cli_args.update_version.as_ref() {
            Some(version) => update::update_to_version(version)?,
            None => update::update_installed()?,
        };
        println!("{outcome}");
        return Ok(());
    }
    if let Some(review_command) = cli_args.review_command.take() {
        tuicr::review_cli::run(review_command)?;
        return Ok(());
    }
    #[cfg(feature = "helix")]
    if cli_args.helix_setup {
        return helix_setup();
    }

    // Check keyboard enhancement support before enabling raw mode.
    // Skip when --stdout is used because the probe writes escape sequences to stdout,
    // which would leak into the captured export output.
    let keyboard_enhancement_supported = if should_probe_keyboard_enhancement(
        cli_args.output_to_stdout,
        io::stdin().is_terminal(),
    ) {
        tuicr::terminal_state::supports_keyboard_enhancement()
    } else {
        false
    };

    let bare_launch = cli_args.is_bare_launch();

    // --path implies --working-tree unless -r is explicitly provided
    if cli_args.path_filter.is_some() && !cli_args.working_tree && cli_args.revisions.is_none() {
        cli_args.working_tree = true;
    }
    let mut startup_warnings = Vec::new();
    let config_outcome = profile::time("startup.load_config", || match config::load_config() {
        Ok(outcome) => outcome,
        Err(e) => {
            startup_warnings.push(format!("Failed to load config: {e}"));
            config::ConfigLoadOutcome::default()
        }
    });
    startup_warnings.extend(config_outcome.warnings);
    let (mut theme, theme_warnings) = profile::time("startup.resolve_theme", || {
        resolve_theme_with_config(
            cli_args.theme,
            cli_args.appearance,
            config_outcome
                .config
                .as_ref()
                .and_then(|cfg| cfg.theme.as_deref()),
            config_outcome
                .config
                .as_ref()
                .and_then(|cfg| cfg.theme_dark.as_deref()),
            config_outcome
                .config
                .as_ref()
                .and_then(|cfg| cfg.theme_light.as_deref()),
            config_outcome
                .config
                .as_ref()
                .and_then(|cfg| cfg.appearance.as_deref()),
        )
    })
    .unwrap_or_else(|err| {
        eprintln!("Error: {err}");
        std::process::exit(2);
    });
    startup_warnings.extend(theme_warnings);

    // What the embedded editor is told about the terminal is what tuicr's
    // own theme says about it: whether its background is dark (read here,
    // before a transparent background takes the colour away), and whether
    // the frame is painted in 24-bit colour.
    #[cfg(feature = "helix")]
    let editor_terminal = (theme.paints_true_color(), theme.dark_background());

    let transparent = config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.transparent_background)
        .unwrap_or(true);
    if transparent {
        theme.panel_bg = ratatui::style::Color::Reset;
    }

    let no_update_check = cli_args.no_update_check
        || config_outcome
            .config
            .as_ref()
            .and_then(|cfg| cfg.no_update_check)
            .unwrap_or(false);

    // Start update check in background (non-blocking)
    let update_rx = if !no_update_check {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = update::check_for_updates();
            let _ = tx.send(result); // Ignore send error if receiver dropped
        });
        Some(rx)
    } else {
        None
    };

    // Initialize app
    let git_backend_preference = GitBackendPreference::from_config(
        config_outcome
            .config
            .as_ref()
            .and_then(|cfg| cfg.backend.as_deref()),
    );
    let diff_whitespace_mode = match config_outcome.config.as_ref() {
        Some(cfg) => match cfg.ignore_whitespace {
            Some(IgnoreWhitespaceConfig::Auto) => DiffWhitespaceMode::Auto(
                WhitespaceAutoPolicy::with_overrides(cfg.ignore_whitespace_overrides.clone()),
            ),
            Some(IgnoreWhitespaceConfig::Bool(true)) => DiffWhitespaceMode::IgnoreAll,
            Some(IgnoreWhitespaceConfig::Bool(false)) | None => DiffWhitespaceMode::Normal,
        },
        None => DiffWhitespaceMode::Normal,
    };

    let repo_url_override = match cli_args.remote.as_deref() {
        Some(name) => {
            let vcs = tuicr::vcs::GitBackend::discover(
                git_backend_preference,
                diff_whitespace_mode.clone(),
            )?;
            Some(tuicr::forge::resolve_remote_repository(&vcs, name)?)
        }
        None => cli_args
            .repo_url
            .as_deref()
            .and_then(tuicr::forge::parse_any_remote_url),
    };

    let commit_order = match config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.commit_order.as_deref())
    {
        Some("ascending") => app::CommitOrder::Ascending,
        _ => app::CommitOrder::Descending,
    };
    let commit_selection = match config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.initial_commit_selection.as_deref())
    {
        Some("oldest") => app::CommitSelectionStart::Oldest,
        _ => app::CommitSelectionStart::All,
    };
    let pr_comments_visibility = match config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.pr_comments_visibility.as_deref())
    {
        Some("all") => Some(tuicr::forge::remote_comments::PrCommentsVisibility::All),
        Some("hide") => Some(tuicr::forge::remote_comments::PrCommentsVisibility::Hide),
        _ => None,
    };

    let mouse_enabled = config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.mouse)
        .unwrap_or(true);
    // Find in files keeps an index per repository unless the config says
    // not to (`find_index = false`).
    let find_index_dir = config_outcome
        .config
        .as_ref()
        .and_then(|cfg| cfg.find_index)
        .unwrap_or(true)
        .then(tuicr::app::find_index::default_base_dir)
        .flatten();
    // Everything a fresh `App` is given that does not depend on the
    // repository: the repo switcher builds its apps from the same settings.
    let settings = LaunchSettings {
        config: config_outcome.config,
        output_to_stdout: cli_args.output_to_stdout,
        keyboard_enhancement_supported,
        mouse_enabled,
        git_backend_preference,
        diff_whitespace_mode,
        commit_order,
        commit_selection,
        pr_comments_visibility,
        recent_repos_path: tuicr::persistence::recent_repos::default_path(),
        // The loop below polls the worker, so the selector need not wait
        // on `git status` to open.
        background_status_probe: true,
        find_index_dir,
    };

    // Set when the app is on another repository than the one around the
    // working directory, because there is none there.
    let mut opened_last_repo = false;
    let launched = profile::time("startup.app_init", || {
        App::new(
            theme.clone_sharing_highlighter(),
            settings.comment_types(),
            settings.output_to_stdout,
            AppStartupOptions {
                revisions: cli_args.revisions.as_deref(),
                working_tree: cli_args.working_tree,
                path_filter: cli_args.path_filter.as_deref(),
                file_path: cli_args.file_path.as_deref(),
                all_files: cli_args.all_files,
                pr_target: cli_args.pr_target.as_deref(),
                repo_url_override,
                ..settings.startup_options(None)
            },
        )
    })
    .or_else(|e| {
        // A bare `tuicr` outside any repository opens the last one used:
        // the repo switcher leads anywhere else from there. A repository
        // that is here but does not open is still an error, or the user
        // would be looking at another one without knowing why.
        let no_repository_here = matches!(e, tuicr::error::TuicrError::NotARepository)
            && !std::env::current_dir().is_ok_and(|cwd| tuicr::vcs::has_repository_marker(&cwd));
        if !no_repository_here || !bare_launch {
            return Err(e);
        }
        let app = App::open_last_repo(&theme, &settings).ok_or(e)?;
        opened_last_repo = true;
        // As after a switch: what runs in the working directory (`$EDITOR`,
        // the forge CLIs) runs in the repository on screen.
        if let Some(root) = app.current_repo_root() {
            let _ = std::env::set_current_dir(root);
        }
        Ok(app)
    });
    let mut app = match launched {
        Ok(mut app) => {
            startup_warnings.extend(app.finish_launch(&settings, terminal_width()));
            app
        }
        Err(e) => {
            eprintln!("Error: {e}");
            // The "you need to be in a git repo" hint is only meaningful
            // when the failure was the absence of a repo. For other
            // startup errors — `tuicr pr <bad-url>`, forge auth issues,
            // missing PR, `--file <missing-path>` — the hint is wrong.
            if matches!(e, tuicr::error::TuicrError::NotARepository) {
                if cli_args.all_files {
                    eprintln!(
                        "\ntuicr --all-files requires a git repository with tracked files. Run `git init && git add -A` to bootstrap one."
                    );
                } else {
                    eprintln!(
                        "\nMake sure you're in a git, jujutsu, or mercurial repository with commits or staged/unstaged changes."
                    );
                }
            }
            std::process::exit(1);
        }
    };

    // The embedded editor: `e` opens files in a Helix pane inside tuicr.
    // Only how to build it is said here; Helix itself starts when a file is
    // first opened, and `route_editor_target` still sends a file to
    // `$EDITOR` where the pane does not fit (`--stdout`, a read-only PR
    // copy, a windowed `$EDITOR`, `embedded_editor = false`). The repo
    // switcher hands the pane on to the app it opens
    // (`carry_process_state_from`), so this is said once.
    #[cfg(feature = "helix")]
    if let Some(options) =
        tuicr::helix::HelixPaneOptions::for_user(editor_terminal.0, editor_terminal.1)
    {
        app.install_editor_pane_factory(tuicr::helix::pane_factory(options));
    }

    app.pending_start_line = cli_args.start_line;

    // Announce the slug for the active session so agents and wrapper scripts
    // can discover it without parsing the markdown export. This is emitted to
    // stderr before the alt-screen swap so the line stays on the user's
    // scrollback after tuicr exits.
    if let Some(slug) = app.session_slug() {
        eprintln!("tuicr-session: {slug}");
    }

    // When --stdout is used, render TUI to /dev/tty so stdout is free for export output
    let tty_output: Box<dyn Write> = if cli_args.output_to_stdout {
        Box::new(File::options().write(true).open("/dev/tty")?)
    } else {
        Box::new(io::stdout())
    };
    let mut terminal = TerminalFeatures::new()
        .mouse_enabled(settings.mouse_enabled)
        .keyboard_enhancements_supported(settings.keyboard_enhancement_supported)
        .enter(tty_output)?;
    // Paints "working" over the bottom row when a handler blocks the loop.
    // It needs its own handle on the terminal the TUI is on.
    let busy = busy_indicator_writer(cli_args.output_to_stdout).map(BusyIndicator::start);

    if opened_last_repo {
        app.set_warning(app.last_repo_warning());
    } else if let Some(message) = preferred_startup_warning(&startup_warnings) {
        app.set_warning(message);
    }

    // This launch goes to the front of the repo switcher's list.
    app.record_current_repo();

    // Prefix keys (`z`, `Z`, `d`, `<leader>`) waiting for their second key
    // live in `app.pending_prefix` so the which-key popup can list what
    // may follow.
    // Track pending Ctrl+C for "press twice to exit" (with timestamp for 2s timeout)
    let mut pending_ctrl_c: Option<Instant> = None;
    // Only re-render when state actually changed; the diff renderer rebuilds
    // every line on each draw, so idle redraws are expensive on large diffs.
    let mut needs_redraw = true;

    // Main loop
    loop {
        // Check for update result (non-blocking)
        if let Some(ref rx) = update_rx
            && let Ok(
                update::UpdateCheckResult::UpdateAvailable(info)
                | update::UpdateCheckResult::AheadOfRelease(info),
            ) = rx.try_recv()
        {
            app.update_info = Some(info);
            needs_redraw = true;
        }

        // Auto-clear expired pending Ctrl+C state and message
        if let Some(first_press) = pending_ctrl_c
            && first_press.elapsed() >= CTRL_C_EXIT_TIMEOUT
        {
            pending_ctrl_c = None;
            app.message = None;
            needs_redraw = true;
        }

        needs_redraw |= app.clear_expired_message();

        // A worker thread panicked and the hook left the screen alone: say
        // so, and repaint in case anything was printed over the frame. It
        // waits while the editor pane covers the status line, and is then
        // said after the pane's "Opened ..." line, not under it.
        if !app.editor_pane_focused()
            && let Some(message) = take_background_panic()
        {
            app.set_error(message);
            app.request_full_redraw();
            needs_redraw = true;
        }

        // Installing what a worker sent back (a fetch, a reload) can take a
        // while too, so the polls count as work.
        if let Some(busy) = &busy {
            let theme = &app.theme;
            busy.set_colors(theme.message_warning_fg, theme.message_warning_bg);
            busy.begin();
        }

        // Snapshot before polling so the tick that drains a channel (clearing
        // its rx) still triggers a redraw with the applied result. While work
        // is pending we redraw every tick anyway so spinners animate.
        let pr_pending = app.has_pending_pr_work();
        app.poll_pr_load_events();
        app.poll_pr_open_events();
        app.poll_pr_reload_events();
        app.poll_pr_range_reload_events();
        app.poll_pr_threads_events();
        app.poll_pr_submit_events();
        needs_redraw |= app.poll_editor_launches();
        needs_redraw |= app.poll_persisted_session_changes();
        needs_redraw |= app.poll_diff_watch_changes();
        needs_redraw |= app.poll_log_preview();
        needs_redraw |= app.poll_commit_filter();
        needs_redraw |= app.poll_log_pane_autoshow();
        needs_redraw |= app.poll_changes_preview();
        needs_redraw |= app.poll_changes_pane_autoshow();
        needs_redraw |= app.poll_blame();
        needs_redraw |= app.poll_code_view();
        needs_redraw |= app.poll_remote_op();
        needs_redraw |= app.poll_fetch_all();
        needs_redraw |= app.poll_status_probe();
        needs_redraw |= app.poll_lsp();
        needs_redraw |= app.poll_find();
        needs_redraw |= pr_pending;

        // The screen is this thread's again. Anything the indicator
        // painted has to be drawn over cell by cell.
        if busy.as_ref().is_some_and(BusyIndicator::end) {
            app.request_full_redraw();
            needs_redraw = true;
        }

        // The embedded editor's background work. Pumped with the indicator
        // down, like its input below, so the watchdog never paints over it.
        needs_redraw |= app.poll_editor_pane();
        // If that closed the editor, or finished a save the editor started
        // before it was left, the review catches up with the disk.
        needs_redraw |= app.finish_editor_pane_return();

        // `:set mouse!` flipped capture: tell the terminal.
        if app.mouse_enabled != terminal.mouse_enabled() {
            terminal.set_mouse_enabled(app.mouse_enabled)?;
        }
        // Alternate keys are reported only while the editor pane has the
        // keyboard: its keymap is written in them, tuicr's own is not. The
        // call does nothing when there is nothing to change.
        terminal.set_alternate_keys(app.editor_pane_focused())?;

        if needs_redraw {
            // Bracket the frame in a synchronized-output pair (CSI ?2026h/l)
            // so terminals (and zellij) buffer the whole repaint and present
            // it atomically. Without this, scrolling over a slow link visibly
            // tears as escape sequences arrive in chunks. Terminals that do
            // not support DEC 2026 ignore it.
            queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
            // `Ctrl-l` or a resize asked for every cell to be rewritten. The
            // clear lands inside the synchronized update, so it never flashes.
            if app.take_full_redraw() {
                terminal.repaint_from_scratch()?;
            }
            profile::time("render.frame", || {
                terminal.draw(|frame| {
                    ui::render(frame, &mut app);
                })
            })?;
            // `--line` needs the viewport measured by the render above. When
            // it moves the cursor, repaint inside the same synchronized
            // update so the unpositioned frame is never presented.
            if app.apply_pending_start_line() {
                terminal.draw(|frame| {
                    ui::render(frame, &mut app);
                })?;
            }
            // ratatui places the cursor; its shape (the editor pane's
            // block / bar / underline) is ours to write.
            if let Some(style) = app.take_cursor_style_change() {
                terminal.set_cursor_style(style)?;
            }
            execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
            needs_redraw = false;
        }

        // Handle events. Every already-queued event is consumed before the next
        // repaint: a trackpad gesture or held key delivers events faster than a
        // terminal presents frames, and the intermediate frames are never seen.
        // `drained` caps a burst so continuous input still repaints.
        let mut drained = 0;
        // A repository switch waits for the end of the burst: the keys
        // typed behind it are meant for the repository being opened.
        while !app.should_quit
            && !app.repo_switch_pending()
            && let Some(timeout) = event_drain_timeout(drained, app.editor_pane_focused())
        {
            // Waiting for input is not work: stand the indicator down
            // before the poll, and start the clock once an event is in hand.
            if busy.as_ref().is_some_and(BusyIndicator::end) {
                app.request_full_redraw();
            }
            // Keys queued by the command palette run first, exactly as if
            // they had been typed.
            let event = if let Some(key) = app.injected_keys.pop_front() {
                Event::Key(key)
            } else if event::poll(timeout)? {
                event::read()?
            } else {
                break;
            };
            // The embedded editor takes its input here, ahead of everything
            // tuicr does with a key (Ctrl-C, Ctrl-l, the pending prefixes):
            // only Ctrl-g stays tuicr's, and it leads back to the review.
            // The indicator was stood down above and is not started for
            // these, so the watchdog never paints over the editor.
            if app.editor_pane_takes(&event) {
                drained += 1;
                needs_redraw |= app.editor_pane_event(event);
                // Ctrl-g, or a key that closed the editor's last view: the
                // review is refreshed from disk before it sees a key.
                needs_redraw |= app.finish_editor_pane_return();
                continue;
            }
            if let Some(busy) = &busy {
                busy.begin();
            }
            drained += 1;
            // A quit that is waiting for the embedded editor to finish
            // writing is off once the user does anything else.
            if matches!(&event, Event::Key(key) if key.kind != KeyEventKind::Release)
                || matches!(event, Event::Paste(_))
            {
                app.cancel_deferred_quit();
            }
            // Set before reading so the many `continue` paths below (leader
            // keys, zz/ZZ, dd, {count}G, …) still schedule a redraw on the
            // next iteration even though they short-circuit past the match.
            needs_redraw = true;
            // Down/Up Release flips the `*_released_since_arm` flag so the
            // primed two-press file walk in single-file view requires a
            // deliberate release + press; held-key auto-repeat (Repeat
            // events) never satisfies the gate. Terminals without kitty
            // REPORT_EVENT_TYPES support never emit Release, in which case
            // `supports_keyboard_enhancement` is false and `cursor_down` /
            // `cursor_up` never walk: j/k stop at the file's edges.
            if let Event::Key(key) = &event
                && key.kind == KeyEventKind::Release
            {
                if matches!(
                    key.code,
                    crossterm::event::KeyCode::Down | crossterm::event::KeyCode::Char('j')
                ) {
                    app.down_released_since_arm = true;
                }
                if matches!(
                    key.code,
                    crossterm::event::KeyCode::Up | crossterm::event::KeyCode::Char('k')
                ) {
                    app.up_released_since_arm = true;
                }
            }
            match event {
                Event::Key(key)
                    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                {
                    // Handle Ctrl+C twice to exit (works across all input modes)
                    // In Comment mode, first Ctrl+C also cancels the comment
                    if key.code == crossterm::event::KeyCode::Char('c')
                        && key
                            .modifiers
                            .contains(crossterm::event::KeyModifiers::CONTROL)
                    {
                        // If in comment mode, cancel the comment first
                        if app.input_mode == InputMode::Comment {
                            app.exit_comment_mode();
                        }

                        if let Some(first_press) = pending_ctrl_c
                            && first_press.elapsed() < CTRL_C_EXIT_TIMEOUT
                        {
                            // Second Ctrl+C within timeout - exit immediately
                            app.should_quit = true;
                            continue;
                        }
                        // First Ctrl+C (or timeout expired) - show warning and start timer
                        pending_ctrl_c = Some(Instant::now());
                        app.set_message("Press Ctrl+C again to exit");
                        continue;
                    }

                    // Any other key clears the pending Ctrl+C state and message
                    if pending_ctrl_c.is_some() {
                        pending_ctrl_c = None;
                        app.message = None;
                    }

                    // Keys that work the same in every mode (`Ctrl-l` redraw).
                    // Checked before the pending-prefix and vim-editor routing
                    // so they never reach a text buffer.
                    if handler::handle_global_key(&mut app, key) {
                        continue;
                    }

                    // Handle pending z command for zz/zt/zb viewport positioning
                    if app.pending_prefix == Some(Prefix::Z) {
                        app.pending_prefix = None;
                        if app.input_mode == InputMode::CodeView {
                            // The code view has its own window to place.
                            match key.code {
                                crossterm::event::KeyCode::Char('z') => {
                                    app.code_view_recenter(app::Recenter::Center)
                                }
                                crossterm::event::KeyCode::Char('t') => {
                                    app.code_view_recenter(app::Recenter::Top)
                                }
                                crossterm::event::KeyCode::Char('b') => {
                                    app.code_view_recenter(app::Recenter::Bottom)
                                }
                                crossterm::event::KeyCode::Char('H') => {
                                    app.code_view_pan_half(false)
                                }
                                crossterm::event::KeyCode::Char('L') => {
                                    app.code_view_pan_half(true)
                                }
                                crossterm::event::KeyCode::Char('s') => {
                                    app.code_view_pan_edge(false)
                                }
                                crossterm::event::KeyCode::Char('e') => {
                                    app.code_view_pan_edge(true)
                                }
                                crossterm::event::KeyCode::Char('w') => app.toggle_diff_wrap(),
                                _ => {}
                            }
                            continue;
                        }
                        match key.code {
                            crossterm::event::KeyCode::Char('z') => {
                                app.center_cursor();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('t') => {
                                app.cursor_to_top();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('b') => {
                                app.cursor_to_bottom();
                                continue;
                            }
                            // Horizontal pans: half a column, line start,
                            // end of the longest line on screen.
                            crossterm::event::KeyCode::Char('H') => {
                                app.pan_half_screen(false);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('L') => {
                                app.pan_half_screen(true);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('s') => {
                                app.pan_home();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('e') => {
                                app.pan_end();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('w') => {
                                app.toggle_diff_wrap();
                                continue;
                            }
                            _ => {} // Fall through to normal handling
                        }
                    }

                    // Handle pending Z command for ZZ (export+quit) / ZQ (quit)
                    if app.pending_prefix == Some(Prefix::ShiftZ) {
                        app.pending_prefix = None;
                        match key.code {
                            crossterm::event::KeyCode::Char('Z') => {
                                // ZZ: save session, export, and quit (same as :wq)
                                let _ = app.save_current_session_merging_external();
                                if app.session.has_comments() {
                                    handler::handle_export_and_quit(&mut app);
                                } else {
                                    app.should_quit = true;
                                }
                                continue;
                            }
                            crossterm::event::KeyCode::Char('Q') => {
                                // ZQ: quit without exporting (same as q)
                                app.should_quit = true;
                                continue;
                            }
                            _ => {} // Fall through to normal handling
                        }
                    }

                    // Handle pending d command for dd delete comment
                    if app.pending_prefix == Some(Prefix::D) {
                        app.pending_prefix = None;
                        if key.code == crossterm::event::KeyCode::Char('d')
                            && key.modifiers == crossterm::event::KeyModifiers::NONE
                        {
                            // In the target selector `dd` deletes the saved
                            // review under the cursor, not a comment.
                            if app.input_mode == InputMode::CommitSelect {
                                handler::handle_commit_select_action(
                                    &mut app,
                                    Action::SessionsTabDelete,
                                );
                                continue;
                            }
                            if app.input_mode == InputMode::CodeView {
                                // The comment under the code view's cursor.
                                app.code_view_delete_comment();
                                continue;
                            }
                            if app.input_mode == InputMode::Summary {
                                if !app.delete_selected_summary_comment() {
                                    app.set_warning(
                                        "Selected comment is no longer editable or available",
                                    );
                                }
                                // Refresh IDs and clamp selection before another queued dd.
                                break;
                            }
                            if app.cursor_on_locked_comment() {
                                let forge = app.forge_display_name();
                                app.set_message(format!(
                                    "Comment already pushed to {forge} — read only in tuicr"
                                ));
                            } else if !app.delete_comment_at_cursor() {
                                if app.cursor_on_remote_thread() {
                                    let forge = app.forge_display_name();
                                    app.set_message(format!(
                                        "{forge} comment — read only in tuicr"
                                    ));
                                } else {
                                    app.set_message("No comment at cursor");
                                }
                            }
                            continue;
                        }
                        // Otherwise fall through to normal handling
                    }

                    // Handle pending leader command for panel focus, file list toggle, and review comments.
                    if app.pending_prefix == Some(Prefix::Leader) {
                        app.pending_prefix = None;
                        // The fullscreen selector takes the leader for the
                        // pickers that work over it and nothing else: its
                        // single keys mean other things there, so any other
                        // second key is dropped rather than run as one.
                        if app.input_mode == InputMode::CommitSelect {
                            match key.code {
                                crossterm::event::KeyCode::Char('r') => app.open_repo_picker(),
                                crossterm::event::KeyCode::Char('b') => app.open_branch_picker(),
                                crossterm::event::KeyCode::Char('p') => app.open_palette(),
                                _ => {}
                            }
                            continue;
                        }
                        // The results list: a new search, stepping, the
                        // palette. Its panes are not the review's, so the
                        // rest are dropped.
                        if app.input_mode == InputMode::FindResults {
                            match key.code {
                                crossterm::event::KeyCode::Char('F') => app.start_find_prompt(),
                                crossterm::event::KeyCode::Char('m') => app.find_step(true),
                                crossterm::event::KeyCode::Char('M') => app.find_step(false),
                                crossterm::event::KeyCode::Char('p') => app.open_palette(),
                                _ => {}
                            }
                            continue;
                        }
                        // The code view keeps the leader keys that move
                        // between panes and the one that leaves it; the
                        // review's other leader keys act on panes that are
                        // not on screen, so they are dropped.
                        if app.input_mode == InputMode::CodeView {
                            match key.code {
                                crossterm::event::KeyCode::Char('v') => app.toggle_code_view(),
                                crossterm::event::KeyCode::Char('H') => {
                                    app.code_view_show_history()
                                }
                                crossterm::event::KeyCode::Char('e') => app.code_view_toggle_tree(),
                                crossterm::event::KeyCode::Char(c @ ('h' | 'j' | 'k' | 'l')) => {
                                    app.code_view_focus_dir(c)
                                }
                                crossterm::event::KeyCode::Char('p') => app.open_palette(),
                                crossterm::event::KeyCode::Char('*') => {
                                    app.find_word_under_cursor()
                                }
                                crossterm::event::KeyCode::Char('F') => app.reopen_find_results(),
                                crossterm::event::KeyCode::Char('m') => app.find_step(true),
                                crossterm::event::KeyCode::Char('M') => app.find_step(false),
                                _ => {}
                            }
                            continue;
                        }
                        match key.code {
                            crossterm::event::KeyCode::Char('v') => {
                                app.toggle_code_view();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('H') => {
                                app.show_code_view_history();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('e') => {
                                app.toggle_file_list();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('h') => {
                                app.focus_pane_left();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('l') => {
                                app.focus_pane_right();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('k') => {
                                if app.focused_panel == app::FocusedPanel::Comments {
                                    app.focused_panel = app::FocusedPanel::FileList;
                                } else if app.has_commit_pane() {
                                    app.focused_panel = app::FocusedPanel::CommitSelector;
                                }
                                continue;
                            }
                            crossterm::event::KeyCode::Char('j') => {
                                if app.focused_panel == app::FocusedPanel::FileList
                                    && app.has_comment_navigator_items()
                                {
                                    app.focused_panel = app::FocusedPanel::Comments;
                                } else {
                                    app.focused_panel = app::FocusedPanel::Diff;
                                }
                                continue;
                            }
                            crossterm::event::KeyCode::Char('c') => {
                                app.enter_review_comment_mode();
                                continue;
                            }
                            // `<leader>s` toggles the commit selector pane.
                            crossterm::event::KeyCode::Char('s') => {
                                app.toggle_commit_selector();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('f') => {
                                app.toggle_single_file_view();
                                continue;
                            }
                            // `<leader>g` toggles the persistent log pane;
                            // `<leader>+` / `<leader>-` resize it.
                            crossterm::event::KeyCode::Char('g') => {
                                app.toggle_log_pane();
                                continue;
                            }
                            // `<leader>t` opens, focuses, or hides the
                            // changes window (working tree status).
                            crossterm::event::KeyCode::Char('t') => {
                                app.toggle_changes_pane();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('+' | '=') => {
                                app.adjust_log_pane_height(1);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('-') => {
                                app.adjust_log_pane_height(-1);
                                continue;
                            }
                            // `<leader>b` opens the branch picker.
                            crossterm::event::KeyCode::Char('b') => {
                                app.open_branch_picker();
                                continue;
                            }
                            // `<leader>r` opens the repo switcher.
                            crossterm::event::KeyCode::Char('r') => {
                                app.open_repo_picker();
                                continue;
                            }
                            // `<leader>F` brings the last find-in-files
                            // results back, or prompts for a search.
                            crossterm::event::KeyCode::Char('F') => {
                                app.reopen_find_results();
                                continue;
                            }
                            // `<leader>*` finds a word of the cursor line
                            // in every file.
                            crossterm::event::KeyCode::Char('*') => {
                                app.find_word_under_cursor();
                                continue;
                            }
                            // `<leader>m` / `<leader>M` step through them.
                            crossterm::event::KeyCode::Char('m') => {
                                app.find_step(true);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('M') => {
                                app.find_step(false);
                                continue;
                            }
                            // `<leader>a` toggles the blame (annotate) gutter;
                            // `<leader>A` opens the commit behind the line.
                            crossterm::event::KeyCode::Char('a') => {
                                app.toggle_blame();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('A') => {
                                app.show_blame_commit();
                                continue;
                            }
                            // `<leader>R` rewords HEAD (amend, message
                            // only) from whatever is on screen. (`r` is
                            // the repo switcher.)
                            crossterm::event::KeyCode::Char('R') => {
                                app.start_head_reword_composer();
                                continue;
                            }
                            // Layout: move the side-by-side divider, resize
                            // the file tree, reset both, hide every panel.
                            crossterm::event::KeyCode::Char('<' | ',') => {
                                app.adjust_sbs_split(-app::SPLIT_STEP_PCT);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('>' | '.') => {
                                app.adjust_sbs_split(app::SPLIT_STEP_PCT);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('[') => {
                                app.adjust_file_list_pct(-app::SPLIT_STEP_PCT);
                                continue;
                            }
                            crossterm::event::KeyCode::Char(']') => {
                                app.adjust_file_list_pct(app::SPLIT_STEP_PCT);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('0') => {
                                app.reset_layout();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('z') => {
                                app.toggle_zen();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('w') => {
                                let ignore = !app.ignores_whitespace();
                                app.set_ignore_whitespace(ignore);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('p') => {
                                app.open_palette();
                                continue;
                            }
                            crossterm::event::KeyCode::Char('n') => {
                                app.relative_line_numbers = !app.relative_line_numbers;
                                continue;
                            }
                            // Code intelligence (C/C++, through clangd) for
                            // a symbol on the diff cursor line: definition,
                            // usages, info.
                            crossterm::event::KeyCode::Char('d') => {
                                app.lsp_definition(None);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('u') => {
                                app.lsp_usages(None);
                                continue;
                            }
                            crossterm::event::KeyCode::Char('i') => {
                                app.lsp_info(None, false);
                                continue;
                            }
                            _ => {}
                        }
                        // Otherwise fall through to normal handling
                    }

                    // Vim modal editing: route comment-box keys to the edtui
                    // overlay (app-level keys handled inside).
                    if app.input_mode == InputMode::Comment && app.comment_vim_enabled {
                        app.ensure_comment_vim_editor();
                        if handle_comment_vim_key(&mut app, key) {
                            continue;
                        }
                    }

                    // Editing the PR-tab filter is a sub-state of CommitSelect;
                    // route through the filter-specific key map so typed
                    // characters update the filter buffer rather than driving
                    // commit-list navigation.
                    let mut action = if (app.input_mode == InputMode::CommitSelect
                        && app.pr_filter_editing())
                        || app.commit_filter_editing()
                    {
                        map_target_filter_mode(key)
                    } else if app.code_view_filter_editing() {
                        // The code view's go-to-file filter, likewise.
                        map_code_view_filter_mode(key)
                    } else if app.input_mode == InputMode::Normal && app.file_tree_prompt_editing()
                    {
                        // An open file-tree prompt (`i`/`e`/`/`) captures all
                        // input until Enter/Esc, like the PR filter above.
                        map_file_tree_prompt_mode(key)
                    } else if app.input_mode == InputMode::Normal && app.log_pane_focused() {
                        // The log pane claims the selector keys (space,
                        // enter, p/b/s); the rest stay normal-mode bindings.
                        map_log_pane_mode(key, app.leader_key, app.q_quits)
                    } else if app.input_mode == InputMode::Normal && app.changes_pane_focused() {
                        // The changes window claims the staging keys; the
                        // rest stay normal-mode bindings.
                        map_changes_pane_mode(key, app.leader_key, app.q_quits)
                    } else if app.input_mode == InputMode::ThemePicker
                        && app.theme_picker_filtering()
                    {
                        // The theme picker's `/` filter draft captures all
                        // input until Enter/Esc, same shape as the two above.
                        map_theme_picker_filter_mode(key)
                    } else if app.input_mode == InputMode::Normal
                        && app.focused_panel == FocusedPanel::FileList
                    {
                        // The tree claims i/e/I/E and `/` for filtering; the
                        // diff keeps its own meanings for those keys.
                        map_file_tree_mode_with_q_quits(key, app.leader_key, app.q_quits)
                    } else {
                        map_key_to_action_with_q_quits(
                            key,
                            app.input_mode,
                            app.leader_key,
                            app.q_quits,
                        )
                    };

                    // Handle pending command setters (these work in any mode)
                    match action {
                        Action::PendingZCommand => {
                            app.pending_prefix = Some(Prefix::Z);
                            app.pending_count = None;
                            continue;
                        }
                        Action::PendingShiftZCommand => {
                            app.pending_prefix = Some(Prefix::ShiftZ);
                            app.pending_count = None;
                            continue;
                        }
                        Action::PendingDCommand => {
                            app.pending_prefix = Some(Prefix::D);
                            app.pending_count = None;
                            continue;
                        }
                        Action::PendingLeaderCommand => {
                            app.pending_prefix = Some(Prefix::Leader);
                            app.pending_count = None;
                            continue;
                        }
                        Action::OpenPalette => {
                            app.pending_count = None;
                            app.open_palette();
                            continue;
                        }
                        _ => {}
                    }

                    // Vim-style {count}{motion} (Normal mode only): digits accumulate
                    // into `pending_count`, then a following motion either scales its
                    // inner count parameter or is dispatched repeatedly. `{count}G`
                    // jumps to source line `count` (already existing behaviour).
                    let code_view_keys =
                        app.input_mode == InputMode::CodeView && !app.code_view_filter_editing();
                    if app.input_mode == InputMode::Normal || code_view_keys {
                        match action {
                            Action::Digit(d) => {
                                let n = app.pending_count.unwrap_or(0);
                                app.pending_count = Some(
                                    (n.saturating_mul(10).saturating_add(d as usize)).min(999_999),
                                );
                                continue;
                            }
                            Action::GoToBottom if app.pending_count.is_some() => {
                                let count = app.pending_count.unwrap().max(1);
                                app.pending_count = None;
                                if code_view_keys {
                                    app.code_view_goto_line(count);
                                } else {
                                    app.go_to_source_line(
                                        count as u32,
                                        tuicr::model::LineSide::New,
                                    );
                                }
                                continue;
                            }
                            _ => {
                                if let Some(count) = app.pending_count.take() {
                                    let count = count.max(1);
                                    match &mut action {
                                        Action::CursorDown(n)
                                        | Action::CursorUp(n)
                                        | Action::ScrollLeft(n)
                                        | Action::ScrollRight(n)
                                        | Action::ScrollViewDown(n)
                                        | Action::ScrollViewUp(n) => {
                                            *n = n.saturating_mul(count);
                                        }
                                        Action::NextFile
                                        | Action::PrevFile
                                        | Action::NextHunk
                                        | Action::PrevHunk
                                        | Action::NextChange
                                        | Action::PrevChange => {
                                            // Dispatch `count - 1` extra times; the
                                            // last one runs through normal dispatch
                                            // below.
                                            for _ in 1..count {
                                                dispatch_action(&mut app, action.clone());
                                            }
                                        }
                                        _ => {
                                            // Count silently discarded for non-motion
                                            // actions (mode changes, edits, etc.).
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let previous_mode = app.input_mode;
                    dispatch_action(&mut app, action);
                    if previous_mode != InputMode::Summary && app.input_mode == InputMode::Summary {
                        // Summary identities are populated by rendering before queued input.
                        break;
                    }
                    if let Some(target) = app.take_pending_editor_target() {
                        // An editor has the screen from here: the embedded
                        // one, or `$EDITOR` with the terminal handed over.
                        let painted = busy.as_ref().is_some_and(BusyIndicator::end);
                        app.snapshot_local_edit_baseline(&target);
                        let command =
                            EditorCommand::from_env(app.editor_override.as_deref(), &target);
                        match app.route_editor_target(&target, &command, editor_pane_screen()) {
                            // The pane draws from the next frame on, and the
                            // review is refreshed when it gives the screen
                            // back (`finish_editor_pane_return`).
                            EditorRoute::Embedded => {
                                if painted {
                                    app.request_full_redraw();
                                }
                            }
                            EditorRoute::External { reason } => {
                                // The full repaint on resume covers anything
                                // the indicator painted. The pane's cursor
                                // shape is not `$EDITOR`'s to inherit.
                                if let Some(style) = app.restore_cursor_style() {
                                    terminal.set_cursor_style(style)?;
                                }
                                match run_editor_from_tui(
                                    &mut terminal,
                                    &command,
                                    app.output_to_stdout,
                                ) {
                                    // The editor is still open, so there is
                                    // nothing to pick up yet; the user
                                    // reloads once they are done.
                                    Ok(Ok(EditorOutcome::Detached(launch))) => {
                                        app.track_editor_launch(launch);
                                        let hint = if app.diff_source.includes_worktree_changes() {
                                            " (:e to reload)"
                                        } else {
                                            ""
                                        };
                                        app.set_message(format!("Opened {}{hint}", target.label));
                                    }
                                    Ok(Ok(EditorOutcome::Finished)) => {
                                        app.after_editor_returned(&target);
                                    }
                                    Ok(Err(err)) => app.set_error(err.to_string()),
                                    Err(err) => {
                                        app.set_error(format!("Failed to restore terminal: {err}"));
                                    }
                                }
                                if let Some(reason) = reason {
                                    app.note_editor_fallback(&reason);
                                }
                            }
                        }
                    }
                }
                Event::Mouse(mouse_event) => handle_mouse_event(&mut app, mouse_event),
                Event::Resize(_, rows) => {
                    // Growing the window (e.g. full-screening the terminal)
                    // should reveal more history, not dead space.
                    app.fill_commit_viewport(rows as usize);
                    // ratatui clears on its own only when the size changed. A
                    // font change, or a resize that lands back on the same
                    // size, can leave stale cells it would never rewrite.
                    app.request_full_redraw();
                }
                Event::Paste(text) => {
                    // Bracketed-paste payload — route to whichever handler is
                    // currently accepting text input. Other modes ignore.
                    // Vim comment box: feed the overlay so the buffer stays synced.
                    if app.input_mode == InputMode::Comment && app.comment_vim_enabled {
                        app.ensure_comment_vim_editor();
                        app.comment_vim_feed_paste(text);
                        continue;
                    }
                    // Every open prompt takes it (log filter, tree filters,
                    // branch picker, palette, ...), through the same routing
                    // as its typed characters.
                    if handler::paste_target_open(&app) {
                        dispatch_action(&mut app, Action::Paste(text));
                    }
                }
                _ => {}
            }
        }

        // The repo switcher asked for another repository. Done here, between
        // events, so no handler goes on running against a replaced `App`.
        // The indicator is still running from the event that asked, so a
        // slow open shows the spinner; `switch_repo` itself never draws.
        if let Some(target) = app.take_pending_repo_switch() {
            if app.switch_repo(&target, &settings, terminal_width()) {
                pending_ctrl_c = None;
                // The one place a running tuicr changes its working directory:
                // `$EDITOR`, the forge CLIs and relative `:repo` paths then
                // behave as they would after a relaunch in the new repository.
                if let Some(root) = app.current_repo_root().map(|root| root.to_path_buf()) {
                    let _ = std::env::set_current_dir(&root);
                    // The embedded editor keeps its own record of the
                    // working directory, and came along with its buffers.
                    app.editor_pane_working_dir_changed(&root);
                }
            }
            needs_redraw = true;
        }

        if app.should_quit {
            // Unsaved buffers in the embedded editor hold a quit back, and
            // the status line says how many; `:q!` is not asked. A refusal
            // also stops the Ctrl-C timer, which would clear it from the
            // status line two seconds later.
            if app.quit_goes_ahead(&mut pending_ctrl_c) {
                break;
            }
            needs_redraw = true;
        }
    }

    // Flush the embedded editor's pending writes and stop its language
    // servers before anything else on the way out can fail. A no-op when it
    // was never opened. The indicator may show while this runs, and is
    // stood down before the screen is given back.
    let editor_errors = app.shutdown_editor_pane();
    if let Some(busy) = &busy {
        busy.end();
    }
    // The editor pane's cursor shape must not outlive the TUI. The session
    // takes it back on any way out; this keeps the app's record in step.
    if let Some(style) = app.restore_cursor_style() {
        let _ = terminal.set_cursor_style(style);
    }
    // Reported once the screen is back, and even if giving it back failed.
    let restored = terminal.restore();
    // With the terminal given back, see a language server (or a CMake
    // run) out: `shutdown`, `exit`, a short deadline, a kill. The same
    // happens when `app` is dropped, so an early return or a panic
    // leaves nothing running either; and clangd exits by itself when its
    // stdin closes, which covers a tuicr that is killed outright.
    app.shutdown_lsp();
    for err in editor_errors {
        eprintln!("Warning: embedded editor: {err:#}");
    }
    restored?;

    if let Err(e) = app.cleanup_empty_ephemeral_sessions() {
        eprintln!("Warning: failed to clean up empty review session: {e}");
    }
    if let Err(e) = app.clear_active_session_marker() {
        eprintln!("Warning: failed to clear active review session marker: {e}");
    }

    // Always report how the review ended, even with zero comments, so a
    // human or agent watching the pane can tell "reviewed everything, had
    // nothing to flag" apart from "quit without looking".
    let reviewed = app.session.reviewed_count();
    let total = app.session.files.len();
    let comments = app.session.comment_count();
    let comment_word = if comments == 1 { "comment" } else { "comments" };
    eprintln!("tuicr-summary: reviewed {reviewed}/{total} files, {comments} {comment_word} added");

    // Print pending stdout output if --stdout was used
    if let Some(output) = app.pending_stdout_output {
        print!("{output}");
    }

    Ok(())
}

/// `tuicr --helix-setup`: install the embedded editor's runtime files and
/// build its grammars, then exit. Runs before any TUI; progress goes to
/// stdout.
#[cfg(feature = "helix")]
fn helix_setup() -> anyhow::Result<()> {
    use anyhow::Context as _;

    let dirs = tuicr::helix::setup::RuntimeDirs::for_user()
        .context("no data directory to install into: the home directory is not known")?;
    let started = Instant::now();
    tuicr::helix::setup::run_setup(&dirs, &mut io::stdout())?;
    println!(
        "Done in {:.1}s. `e` in a review now opens files in the embedded editor.",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// A second handle on the terminal the TUI draws on, for the busy
/// indicator: the controlling terminal where there is one, else stdout
/// unless stdout is carrying the export (`--stdout`).
fn busy_indicator_writer(output_to_stdout: bool) -> Option<Box<dyn Write + Send>> {
    if let Ok(tty) = File::options().write(true).open("/dev/tty") {
        return Some(Box::new(tty));
    }
    (!output_to_stdout).then(|| Box::new(io::stdout()) as Box<dyn Write + Send>)
}

fn dispatch_action(app: &mut App, action: Action) {
    match app.input_mode {
        InputMode::Help | InputMode::MessageDetails => handle_help_action(app, action),
        InputMode::Summary => handle_summary_action(app, action),
        InputMode::Command => handle_command_action(app, action),
        InputMode::Search => handle_search_action(app, action),
        InputMode::Comment => handle_comment_action(app, action),
        InputMode::Confirm => handle_confirm_action(app, action),
        InputMode::CommitSelect => handle_commit_select_action(app, action),
        InputMode::VisualSelect => handle_visual_action(app, action),
        InputMode::MergeConflict => handle_merge_conflict_action(app, action),
        InputMode::SubmitResolver => handle_submit_resolver_action(app, action),
        InputMode::SubmitConfirm => handle_submit_confirm_action(app, action),
        InputMode::SubmitActionPicker => handle_submit_action_picker_action(app, action),
        InputMode::BranchPicker => handle_branch_picker_action(app, action),
        InputMode::RepoPicker => handle_repo_picker_action(app, action),
        InputMode::StashPicker => handle_stash_picker_action(app, action),
        InputMode::FindResults => handle_find_results_action(app, action),
        InputMode::Palette => handle_palette_action(app, action),
        InputMode::Console => handle_console_action(app, action),
        InputMode::RebaseEditor => handle_rebase_editor_action(app, action),
        InputMode::ThemePicker => handle_theme_picker_action(app, action),
        // The editor pane takes its input before any action is mapped.
        InputMode::Editor => {}
        InputMode::CodeView => handle_code_view_action(app, action),
        InputMode::Normal => match app.focused_panel {
            FocusedPanel::FileList => handle_file_list_action(app, action),
            FocusedPanel::Comments => handle_comment_navigator_action(app, action),
            FocusedPanel::Diff => handle_diff_action(app, action),
            FocusedPanel::CommitSelector => handle_commit_selector_action(app, action),
            FocusedPanel::Changes => handle_changes_pane_action(app, action),
        },
    }
}

/// Handle a comment-mode key while vim is active: app-level keys keep their
/// semantics, everything else feeds the overlay. Always returns `true`.
fn handle_comment_vim_key(app: &mut App, key: crossterm::event::KeyEvent) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    // An open `:` command-line captures all input until Enter/Esc.
    if app.comment_vim_command_active() {
        match key.code {
            KeyCode::Enter => app.run_comment_vim_command(),
            KeyCode::Esc => app.comment_vim_command_cancel(),
            KeyCode::Backspace => app.comment_vim_command_backspace(),
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                app.comment_vim_command_push(c)
            }
            _ => {}
        }
        return true;
    }

    // Alt+Enter (Option+Enter) accepts (save) and Alt+Esc discards (cancel)
    // directly, in any mode — no double-press. Alt is the one modified Enter/Esc
    // that reaches the app across terminals, including browser/web terminals
    // like zellij web (where Shift/Cmd+Enter get stripped or grabbed). Plain
    // Enter still inserts a newline in Insert mode, so Alt+Enter is free here.
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Enter => {
                app.save_comment();
                return true;
            }
            KeyCode::Esc => {
                app.exit_comment_mode();
                return true;
            }
            _ => {}
        }
    }

    let normal = app.comment_vim_in_normal_mode();

    // In Normal mode a first plain Enter/Esc arms a confirm (header shows the
    // hint); a second consecutive press saves (`:w`) / cancels (`:q`).
    if normal && key.modifiers.is_empty() {
        match key.code {
            KeyCode::Enter => {
                app.comment_vim_enter_normal();
                return true;
            }
            // `q` behaves exactly like Esc here (arm/confirm cancel).
            KeyCode::Esc | KeyCode::Char('q') => {
                app.comment_vim_esc_normal();
                return true;
            }
            _ => {}
        }
    }
    // Any other key breaks a pending double-press sequence.
    app.comment_vim_reset_pending();

    match key.code {
        // Save shortcut in any mode (Ctrl-C cancel is handled earlier).
        KeyCode::Char('s') if ctrl => app.save_comment(),
        KeyCode::Enter if ctrl => app.save_comment(),
        // Tab cycles the comment type in Normal mode; in Insert it inserts a
        // soft tab (`comment_tab_width` spaces).
        KeyCode::Tab | KeyCode::Char('\t') if normal => app.cycle_comment_type(),
        KeyCode::Tab | KeyCode::Char('\t') => app.comment_vim_insert_soft_tab(),
        KeyCode::BackTab if normal => app.cycle_comment_type_reverse(),
        // `:` opens the command-line in Normal mode (`:w` saves, `:q` cancels).
        // Esc/Enter in Normal fall through to edtui (Esc is a no-op there).
        KeyCode::Char(':') if normal => app.start_comment_vim_command(),
        _ => app.comment_vim_feed_key(key),
    }
    true
}

/// How the editor handoff ended, so the caller knows whether the file could
/// already have been edited.
enum EditorOutcome {
    /// A terminal editor ran to completion.
    Finished,
    /// A windowed editor was launched and is still open.
    Detached(EditorLaunch),
}

/// The terminal's size, for building the editor pane before it has been
/// drawn. The pane fits itself to whatever it is drawn in, so a wrong guess
/// costs one relayout.
fn editor_pane_screen() -> Size {
    let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
    Size::new(width, height)
}

fn run_editor_from_tui<W: Write>(
    terminal: &mut TerminalSession<W>,
    command: &EditorCommand,
    output_to_stdout: bool,
) -> anyhow::Result<Result<EditorOutcome, EditorError>> {
    // Windowed editors never draw on our terminal, so suspending would only
    // blank the TUI for as long as the editor takes to come up.
    if command.surface() == EditorSurface::Gui {
        return Ok(tuicr::editor::launch_editor(command).map(EditorOutcome::Detached));
    }
    let suspension = terminal.suspend()?;
    // When tuicr was launched with `--stdout`, its own stdout is a file or
    // pipe. A terminal editor spawned via `.status()` would inherit that
    // non-TTY stdout and refuse to render (e.g. `vim: Output is not to a
    // terminal`). Re-attach the editor's stdio to `/dev/tty` — the same
    // device tuicr already renders the TUI on in this mode.
    let editor_result = if output_to_stdout {
        tuicr::editor::run_editor_on_tty(command)
    } else {
        tuicr::editor::run_editor(command)
    };
    suspension.resume()?;
    Ok(editor_result.map(|()| EditorOutcome::Finished))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_warning_prefers_syntax_theme_fallback() {
        let warnings = vec![
            "Warning: Unknown local theme key 'extra'".to_string(),
            "Warning: Failed to load syntax theme; using bundled syntax theme".to_string(),
        ];

        assert_eq!(
            preferred_startup_warning(&warnings),
            Some(warnings[1].as_str())
        );
    }

    #[test]
    fn drain_blocks_once_then_takes_only_queued_events() {
        assert_eq!(
            event_drain_timeout(0, false),
            Some(Duration::from_millis(50)),
            "the first poll must block, or an idle TUI spins"
        );
        assert_eq!(event_drain_timeout(1, false), Some(Duration::ZERO));
        assert_eq!(
            event_drain_timeout(EVENT_DRAIN_LIMIT - 1, false),
            Some(Duration::ZERO)
        );
        assert_eq!(
            event_drain_timeout(EVENT_DRAIN_LIMIT, false),
            None,
            "a capped burst must repaint instead of draining forever"
        );
    }

    #[test]
    fn drain_waits_less_only_for_the_first_event_while_the_editor_has_focus() {
        assert_eq!(
            event_drain_timeout(0, true),
            Some(Duration::from_millis(10)),
            "the editor's background work is pumped once per pass"
        );
        assert_eq!(
            event_drain_timeout(1, true),
            event_drain_timeout(1, false),
            "queued events drain the same way in every mode"
        );
        assert_eq!(event_drain_timeout(EVENT_DRAIN_LIMIT, true), None);
    }

    #[test]
    fn only_a_panic_on_the_event_loop_thread_gives_the_terminal_back() {
        // The embedded editor runs worker threads whose panics its runtime
        // catches: restoring the terminal for one would leave tuicr drawing
        // on the shell's screen with raw mode off.
        let main_thread = std::thread::current().id();

        assert!(panic_ends_the_tui(main_thread));
        let on_worker = std::thread::spawn(move || panic_ends_the_tui(main_thread))
            .join()
            .expect("worker");
        assert!(!on_worker);
    }

    #[test]
    fn a_worker_panic_is_kept_off_the_screen_only_while_a_tui_has_it() {
        assert_eq!(panic_course(false, false, true), PanicCourse::ToldToTheLoop);
        // `tuicr review`, `tuicr update`, startup, the way out: there is no
        // frame to keep clean and no loop to report it, so it is printed.
        assert_eq!(panic_course(false, false, false), PanicCourse::Printed);
        // The loop's own thread takes tuicr down, with or without a TUI.
        assert_eq!(panic_course(false, true, true), PanicCourse::EndsTheTui);
        assert_eq!(panic_course(false, true, false), PanicCourse::EndsTheTui);
    }

    #[test]
    fn a_panic_the_editor_pane_contains_leaves_the_terminal_to_the_tui() {
        // The pane slot catches it and the loop goes on drawing: nothing
        // is printed and the terminal is not given back, whichever thread
        // it is on (it is the loop's own) and whether or not a TUI is up.
        for ends_the_tui in [true, false] {
            for tui_open in [true, false] {
                assert_eq!(
                    panic_course(true, ends_the_tui, tui_open),
                    PanicCourse::Contained
                );
            }
        }
        assert_eq!(
            panic_on_one_line("panicked at src/pane.rs:1:1:\nattempt to add\n  with overflow"),
            "panicked at src/pane.rs:1:1: attempt to add with overflow"
        );
    }

    #[test]
    fn a_worker_panic_is_reported_once_on_one_line() {
        assert_eq!(take_background_panic(), None);

        note_background_panic("panicked at src/lsp.rs:12:5:\nindex out of bounds");

        let message = take_background_panic().expect("reported");
        assert!(
            message
                .starts_with("A background task panicked at src/lsp.rs:12:5: index out of bounds"),
            "{message}"
        );
        assert_eq!(take_background_panic(), None, "once");
    }

    #[test]
    fn keyboard_enhancement_probe_requires_interactive_stdin() {
        assert!(should_probe_keyboard_enhancement(false, true));
        assert!(!should_probe_keyboard_enhancement(false, false));
        assert!(!should_probe_keyboard_enhancement(true, true));
    }
}
