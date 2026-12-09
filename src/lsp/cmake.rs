//! `:lsp cmake`: get a compile database by configuring the project with
//! CMake, out of tree.
//!
//! Configuring runs the project's own CMake code, which can do anything,
//! so it happens only when the user asks for it by name. The build
//! directory is `<state>/cmake-build`; the source tree is passed with `-S`
//! and nothing is written to it by tuicr or, for a well-behaved project,
//! by CMake.
//!
//! The user's arguments go first and tuicr's `-S` / `-B` last, because
//! CMake lets a later argument replace the directories an earlier one
//! chose: a bare `build` after `-B` would make an already configured
//! `<repo>/build` the build directory.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::compile_db::DATABASE_FILE;
use super::state::{StateDir, canonical_root};

/// A command line, ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmakeCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

impl CmakeCommand {
    /// The command as a person would type it, for the log and messages.
    pub fn display(&self) -> String {
        let mut words = vec![self.program.clone()];
        words.extend(self.args.iter().cloned());
        shlex::try_join(words.iter().map(String::as_str)).unwrap_or_else(|_| words.join(" "))
    }
}

/// How a configure run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmakeOutcome {
    /// CMake exited with success and the compile database is there.
    pub success: bool,
    /// The run was stopped through the cancel flag.
    pub cancelled: bool,
    /// The database CMake wrote, when it wrote one.
    pub database: Option<PathBuf>,
    /// Everything CMake printed.
    pub log_path: PathBuf,
    pub elapsed: Duration,
    /// One line for the message bar.
    pub summary: String,
}

/// Split the text after `:lsp cmake` into arguments, shell style. `Err`
/// when a quote is left open, when an argument would move the source or
/// build directory, or when one would make `cmake` do something other
/// than configure.
pub fn parse_extra_args(text: &str) -> Result<Vec<String>, String> {
    let args = shlex::split(text).ok_or_else(|| "unbalanced quotes".to_string())?;
    check_extra_args(&args)?;
    Ok(args)
}

/// Arguments that turn `cmake` from configuring a project into something
/// else: building or installing a tree, running a script or a command.
/// They act on directories of their own choosing, so they are refused.
const OTHER_MODES: &[&str] = &[
    "--build",
    "--install",
    "--open",
    "--workflow",
    "--find-package",
    "-E",
    "-P",
];

/// `-S` and `-B` are tuicr's: the first names the repository, the second
/// keeps the build out of it.
fn check_extra_args(args: &[String]) -> Result<(), String> {
    for arg in args {
        if arg.starts_with("-B") || arg.starts_with("-S") {
            return Err(format!(
                "{arg} is not allowed: tuicr sets the source and build directories itself"
            ));
        }
        if OTHER_MODES.contains(&arg.as_str()) {
            return Err(format!(
                "{arg} is not allowed: :lsp cmake only configures the project"
            ));
        }
    }
    Ok(())
}

/// `cmake [extra args] -S <root> -B <state>/cmake-build
/// -DCMAKE_EXPORT_COMPILE_COMMANDS=ON`, run from the worktree root (so a
/// relative path in an argument, such as `-C caches/dev.cmake`, means what
/// the user sees).
///
/// tuicr's own arguments are last on purpose. CMake takes a bare path
/// that holds a `CMakeCache.txt` as the build directory, and the last
/// word on a directory wins: with the user's arguments last,
/// `:lsp cmake build` reconfigured `<repo>/build` in place.
pub fn configure_command(root: &Path, state: &StateDir, extra_args: &[String]) -> CmakeCommand {
    let root = canonical_root(root);
    let mut args: Vec<String> = extra_args.to_vec();
    args.extend([
        "-S".to_string(),
        root.to_string_lossy().into_owned(),
        "-B".to_string(),
        state.cmake_build_dir().to_string_lossy().into_owned(),
        "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_string(),
    ]);
    CmakeCommand {
        program: "cmake".to_string(),
        args,
        cwd: root,
    }
}

/// Configure the project at `root` into the state directory and report.
///
/// Blocks until CMake exits: call it on a worker thread. Setting `cancel`
/// kills CMake (and what it started) within a moment; set it on quit so no
/// process is left behind. Output goes to `<state>/cmake.log`.
pub fn configure(
    root: &Path,
    state: &StateDir,
    extra_args: &[String],
    cancel: &AtomicBool,
) -> CmakeOutcome {
    let command = configure_command(root, state, extra_args);
    if let Err(why) = check_extra_args(extra_args) {
        return refused(state, why);
    }
    if state.is_inside(root) {
        return refused(
            state,
            format!(
                "the state directory {} is inside the repository",
                state.dir().display()
            ),
        );
    }
    run(&command, state, cancel)
}

fn refused(state: &StateDir, why: String) -> CmakeOutcome {
    CmakeOutcome {
        success: false,
        cancelled: false,
        database: None,
        log_path: state.cmake_log(),
        elapsed: Duration::ZERO,
        summary: format!("cmake was not run: {why}"),
    }
}

/// Run `command`, sending its output to `<state>/cmake.log` (started
/// afresh, with the command line on top). See [`configure`].
pub fn run(command: &CmakeCommand, state: &StateDir, cancel: &AtomicBool) -> CmakeOutcome {
    let started = Instant::now();
    let log_path = state.cmake_log();
    let database_path = state.cmake_build_dir().join(DATABASE_FILE);
    let outcome = |success: bool, cancelled: bool, summary: String| CmakeOutcome {
        success,
        cancelled,
        database: database_path.is_file().then(|| database_path.clone()),
        log_path: log_path.clone(),
        elapsed: started.elapsed(),
        summary,
    };

    let log = state
        .ensure()
        .and_then(|()| File::create(&log_path))
        .and_then(|mut log| {
            writeln!(log, "$ {}", command.display())?;
            let for_stderr = log.try_clone()?;
            Ok((log, for_stderr))
        });
    let (log_out, log_err) = match log {
        Ok(pair) => pair,
        Err(err) => {
            return outcome(
                false,
                false,
                format!(
                    "cmake was not run: cannot write {}: {err}",
                    log_path.display()
                ),
            );
        }
    };

    let mut process = Command::new(&command.program);
    process
        .args(&command.args)
        .current_dir(&command.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return outcome(
                false,
                false,
                format!("{} was not found on PATH", command.program),
            );
        }
        Err(err) => {
            return outcome(
                false,
                false,
                format!("could not start {}: {err}", command.program),
            );
        }
    };

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => break Err(err),
        }
        if cancel.load(Ordering::SeqCst) {
            kill(&mut child);
            let _ = child.wait();
            return outcome(false, true, "cmake was stopped".to_string());
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let seconds = started.elapsed().as_secs_f32();
    match status {
        Ok(status) if status.success() && database_path.is_file() => outcome(
            true,
            false,
            format!("cmake configured in {seconds:.1}s, compile database ready"),
        ),
        Ok(status) if status.success() => outcome(
            false,
            false,
            "cmake configured but wrote no compile_commands.json: only the Makefile and Ninja \
             generators export one (try -G Ninja)"
                .to_string(),
        ),
        Ok(status) => {
            let detail = last_line(&log_path)
                .map(|line| format!(": {line}"))
                .unwrap_or_default();
            outcome(
                false,
                false,
                format!(
                    "cmake failed ({status}){detail}; see {}",
                    log_path.display()
                ),
            )
        }
        Err(err) => outcome(
            false,
            false,
            format!("cmake could not be waited for: {err}"),
        ),
    }
}

fn kill(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        if let Ok(group) = libc::pid_t::try_from(child.id()) {
            // SAFETY: `killpg` only sends a signal, to the group of a child
            // started as its leader and not yet reaped.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
}

/// The last thing in the log that says something, clipped.
fn last_line(path: &Path) -> Option<String> {
    let text = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&text);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('$'))?;
    Some(line.chars().take(160).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        state: StateDir,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).expect("mkdir");
        let state = StateDir::new(&dir.path().join("state"), &root);
        Fixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn sh(fx: &Fixture, script: &str) -> CmakeCommand {
        CmakeCommand {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
            cwd: fx.root.clone(),
        }
    }

    #[test]
    fn the_command_line_is_the_designed_one() {
        let fx = fixture();
        let command = configure_command(
            &fx.root,
            &fx.state,
            &["-G".to_string(), "Ninja".to_string()],
        );
        let root = canonical_root(&fx.root);
        assert_eq!(command.program, "cmake");
        assert_eq!(command.cwd, root);
        // The user's arguments first, tuicr's directories last: the last
        // word on the build directory must be the state directory's.
        assert_eq!(
            command.args,
            vec![
                "-G".to_string(),
                "Ninja".to_string(),
                "-S".to_string(),
                root.to_string_lossy().into_owned(),
                "-B".to_string(),
                fx.state.cmake_build_dir().to_string_lossy().into_owned(),
                "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_string(),
            ]
        );
        assert!(command.display().starts_with("cmake -G Ninja -S "));
        // Building the command line created nothing.
        assert!(!fx.state.dir().exists());
    }

    #[test]
    fn a_bare_path_cannot_take_the_build_directory_back_into_the_repository() {
        let fx = fixture();
        let command = configure_command(&fx.root, &fx.state, &["build".to_string()]);
        let position = |wanted: &str| {
            command
                .args
                .iter()
                .position(|arg| arg == wanted)
                .unwrap_or_else(|| panic!("{wanted} in {:?}", command.args))
        };
        assert!(position("build") < position("-S"));
        assert!(position("build") < position("-B"));
        assert_eq!(
            command.args[position("-B") + 1],
            fx.state.cmake_build_dir().to_string_lossy()
        );
    }

    #[test]
    fn arguments_that_do_something_other_than_configure_are_refused() {
        for text in [
            "--build build",
            "--install build",
            "-P script.cmake",
            "-DX=1 -P script.cmake",
            "-E rm -rf build",
            "--open build",
            "--workflow --preset dev",
            "--find-package",
        ] {
            let refused = parse_extra_args(text).expect_err(text);
            assert!(refused.contains("only configures"), "{text}: {refused}");
        }
        // Values that merely look like one are fine.
        assert!(parse_extra_args("--preset build -DMODE=-E").is_ok());
        let fx = fixture();
        let outcome = configure(
            &fx.root,
            &fx.state,
            &["--build".to_string(), "build".to_string()],
            &AtomicBool::new(false),
        );
        assert!(!outcome.success);
        assert!(outcome.summary.contains("not run"), "{}", outcome.summary);
        assert!(!fx.state.dir().exists());
    }

    #[test]
    fn display_quotes_what_a_shell_would_split() {
        let command = CmakeCommand {
            program: "cmake".to_string(),
            args: vec!["-DNAME=two words".to_string(), "-GNinja".to_string()],
            cwd: PathBuf::from("/"),
        };
        assert_eq!(command.display(), "cmake '-DNAME=two words' -GNinja");
    }

    #[test]
    fn extra_args_are_split_like_a_shell_and_checked() {
        assert_eq!(parse_extra_args(""), Ok(Vec::new()));
        assert_eq!(
            parse_extra_args("-G Ninja -DCMAKE_BUILD_TYPE=Debug '-DNAME=a b'"),
            Ok(vec![
                "-G".to_string(),
                "Ninja".to_string(),
                "-DCMAKE_BUILD_TYPE=Debug".to_string(),
                "-DNAME=a b".to_string(),
            ])
        );
        assert!(parse_extra_args("-DX='unterminated").is_err());
        assert!(parse_extra_args("-B build").is_err());
        assert!(parse_extra_args("-Bbuild").is_err());
        assert!(parse_extra_args("-S .").is_err());
        // A value that merely contains the letters is fine.
        assert!(parse_extra_args("-DFLAGS=-Bstatic --preset dev").is_ok());
    }

    #[test]
    fn configure_refuses_to_move_the_build_directory() {
        let fx = fixture();
        let cancel = AtomicBool::new(false);
        let outcome = configure(
            &fx.root,
            &fx.state,
            &["-B".to_string(), "build".to_string()],
            &cancel,
        );
        assert!(!outcome.success);
        assert!(outcome.summary.contains("not run"), "{}", outcome.summary);
        assert!(!fx.state.dir().exists());
    }

    #[test]
    fn configure_refuses_a_state_directory_inside_the_repository() {
        let fx = fixture();
        let state = StateDir::new(&fx.root.join(".state"), &fx.root);
        let outcome = configure(&fx.root, &state, &[], &AtomicBool::new(false));
        assert!(!outcome.success);
        assert!(outcome.summary.contains("inside the repository"));
        assert_eq!(std::fs::read_dir(&fx.root).expect("read_dir").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn output_goes_to_the_log_under_the_command_line() {
        let fx = fixture();
        std::fs::create_dir_all(fx.state.dir()).expect("mkdir");
        std::fs::write(fx.state.cmake_log(), "from an earlier run\n").expect("write");
        let script = format!(
            "echo configuring; echo 'a warning' >&2; mkdir -p '{dir}' && echo '[]' > '{dir}/{DATABASE_FILE}'",
            dir = fx.state.cmake_build_dir().display()
        );
        let outcome = run(&sh(&fx, &script), &fx.state, &AtomicBool::new(false));
        assert!(outcome.success, "{}", outcome.summary);
        assert!(!outcome.cancelled);
        assert_eq!(
            outcome.database,
            Some(fx.state.cmake_build_dir().join(DATABASE_FILE))
        );
        assert!(outcome.summary.contains("compile database ready"));

        let log = std::fs::read_to_string(&outcome.log_path).expect("log");
        let mut lines = log.lines();
        assert!(
            lines
                .next()
                .is_some_and(|line| line.starts_with("$ sh -c "))
        );
        assert!(log.contains("configuring\n"));
        assert!(log.contains("a warning\n"));
        assert!(!log.contains("earlier run"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_reports_the_last_line_of_the_log() {
        let fx = fixture();
        let outcome = run(
            &sh(
                &fx,
                "echo 'CMake Error: no CMakeLists.txt' >&2; echo; exit 1",
            ),
            &fx.state,
            &AtomicBool::new(false),
        );
        assert!(!outcome.success);
        assert_eq!(outcome.database, None);
        assert!(
            outcome.summary.contains("CMake Error: no CMakeLists.txt"),
            "{}",
            outcome.summary
        );
        assert!(outcome.summary.contains("cmake.log"));
    }

    #[cfg(unix)]
    #[test]
    fn success_without_a_database_is_not_success() {
        let fx = fixture();
        let outcome = run(&sh(&fx, "true"), &fx.state, &AtomicBool::new(false));
        assert!(!outcome.success);
        assert!(outcome.summary.contains("no compile_commands.json"));
    }

    #[test]
    fn a_missing_program_is_reported() {
        let fx = fixture();
        let command = CmakeCommand {
            program: "tuicr-no-such-cmake".to_string(),
            args: Vec::new(),
            cwd: fx.root.clone(),
        };
        let outcome = run(&command, &fx.state, &AtomicBool::new(false));
        assert!(!outcome.success);
        assert!(outcome.summary.contains("not found"), "{}", outcome.summary);
    }

    #[cfg(unix)]
    #[test]
    fn the_cancel_flag_kills_the_run_and_what_it_started() {
        let fx = fixture();
        let pid_file = fx.state.dir().join("child.pid");
        std::fs::create_dir_all(fx.state.dir()).expect("mkdir");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
        let command = sh(&fx, &script);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));

        let started = Instant::now();
        let outcome = std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(&command, &fx.state, &cancel));
            // Let the script get as far as writing the pid.
            let deadline = Instant::now() + Duration::from_secs(10);
            while std::fs::read_to_string(&pid_file).is_ok_and(|text| text.trim().is_empty())
                || !pid_file.exists()
            {
                assert!(Instant::now() < deadline, "the script never started");
                std::thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, Ordering::SeqCst);
            worker.join().expect("join")
        });
        assert!(outcome.cancelled);
        assert!(!outcome.success);
        assert!(started.elapsed() < Duration::from_secs(10));

        let grandchild: libc::pid_t = std::fs::read_to_string(&pid_file)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        let deadline = Instant::now() + Duration::from_secs(5);
        // SAFETY: signal 0 checks for existence and sends nothing.
        while unsafe { libc::kill(grandchild, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: as above.
        assert_ne!(unsafe { libc::kill(grandchild, 0) }, 0);
    }
}
