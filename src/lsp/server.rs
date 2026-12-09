//! What the client needs to know about one language server: how to start
//! it and which files are its business. clangd is the only one today; a
//! second server is another function returning a [`ServerSpec`].

use std::path::{Path, PathBuf};

use super::compile_db::expand_tilde;
use super::state::StateDir;
use crate::config::LspConfig;

/// A language server, ready to start.
#[derive(Debug, Clone)]
pub struct ServerSpec {
    /// Short name for messages (`clangd`).
    pub name: String,
    /// Program to run: a name looked up on `PATH`, or a path.
    pub command: String,
    pub args: Vec<String>,
    /// Environment variables removed from the server's environment.
    pub env_remove: Vec<String>,
    /// The protocol's `languageId` for a file, or `None` when the file is
    /// not this server's.
    pub language_id: fn(&Path) -> Option<&'static str>,
    /// Whether the server builds an index in the background and reports
    /// it under [`super::protocol::BACKGROUND_INDEX_TOKEN`].
    pub background_index: bool,
    /// A file name, relative to the worktree root, that is opened empty
    /// and closed again as soon as the server is ready. The file need not
    /// exist and is never created. clangd loads the compile database, and
    /// with it starts the background index, only when a first document is
    /// opened; without this a project-wide symbol search asked before any
    /// file was shown would find nothing, and keep finding nothing.
    pub index_primer: Option<&'static str>,
    /// Arguments from the user's config that were not passed on, with the
    /// reason, for the status view.
    pub warnings: Vec<String>,
}

/// The `languageId` clangd is told for a file, by extension: C, C++,
/// Objective-C or Objective-C++. `None` for anything else.
///
/// `.h` is announced as C++: clangd decides a header's language from the
/// compile commands of the sources around it, and C++ is the reading
/// under which every kind of header still parses.
pub fn clangd_language_id(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    // `.C` and `.H` are C++ by an old Unix convention; `.c` and `.h` are not.
    match extension {
        "c" => return Some("c"),
        "C" | "H" => return Some("cpp"),
        _ => {}
    }
    match extension.to_ascii_lowercase().as_str() {
        "cc" | "cpp" | "cxx" | "c++" | "h" | "hh" | "hpp" | "hxx" | "h++" | "ipp" | "tpp"
        | "txx" | "inl" | "ixx" | "cppm" | "ccm" | "cxxm" | "c++m" => Some("cpp"),
        "m" => Some("objective-c"),
        "mm" => Some("objective-cpp"),
        _ => None,
    }
}

/// Whether `path` is a C, C++, Objective-C or Objective-C++ file.
pub fn is_c_family(path: &Path) -> bool {
    clangd_language_id(path).is_some()
}

/// Background index jobs when the config names none: a quarter of the
/// cores, at least 2 and at most 4. Indexing competes with the review
/// for the machine, and each job holds a translation unit in memory.
pub fn default_jobs() -> usize {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    (cores / 4).clamp(2, 4)
}

/// clangd as tuicr runs it.
///
/// The command line is fixed where it protects the reviewed repository:
/// `--compile-commands-dir` always names the state directory (clangd
/// writes its index beside the database it finds, so letting it find one
/// in the worktree would put `.cache/` there), and `--pch-storage=memory`
/// keeps preambles out of the temp directory. Everything else is a default
/// that `[lsp] args` may replace.
///
/// `--enable-config=false` is one of those defaults, left out only with
/// `[lsp] project_config = true`: a `.clangd` file is part of the
/// repository under review, and its `CompileFlags: Add` can hand the
/// compiler an option that writes a file (`-MJ`) anywhere the user can.
pub fn clangd_spec(config: &LspConfig, state: &StateDir) -> ServerSpec {
    let jobs = config
        .jobs
        .filter(|jobs| *jobs > 0)
        .unwrap_or_else(default_jobs);
    let mut warnings = Vec::new();

    // Options of ours that the user may not replace.
    const PINNED: &[&str] = &["compile-commands-dir", "pch-storage"];
    let mut user_args = Vec::new();
    let mut skip_value = false;
    for arg in &config.args {
        if skip_value {
            skip_value = false;
            continue;
        }
        match option_name(arg) {
            Some(name) if PINNED.contains(&name) => {
                // `--opt value` spends two arguments, `--opt=value` one.
                skip_value = !arg.contains('=');
                warnings.push(format!(
                    "[lsp] args: {arg} is ignored, tuicr sets --{name} itself"
                ));
            }
            _ => user_args.push(arg.clone()),
        }
    }

    let mut defaults = vec![
        format!("--compile-commands-dir={}", state.cdb_dir().display()),
        if config.background_index {
            "--background-index".to_string()
        } else {
            "--background-index=false".to_string()
        },
        "--background-index-priority=low".to_string(),
        format!("-j={jobs}"),
        "--pch-storage=memory".to_string(),
        "--header-insertion=never".to_string(),
        "--clang-tidy=false".to_string(),
        "--limit-references=1000".to_string(),
        "--limit-results=100".to_string(),
        "--log=error".to_string(),
    ];
    if !config.project_config {
        defaults.push("--enable-config=false".to_string());
    }
    // A default the user also gives is dropped: theirs is the one meant,
    // and older clangd releases refuse an option given twice.
    let user_names: Vec<&str> = user_args
        .iter()
        .filter_map(|arg| option_name(arg))
        .collect();
    defaults.retain(|arg| option_name(arg).is_none_or(|name| !user_names.contains(&name)));

    // The last word on the index is the user's argument, when there is one.
    let background_index = user_args
        .iter()
        .rev()
        .find(|arg| option_name(arg) == Some("background-index"))
        .map(|arg| {
            !arg.split_once('=')
                .is_some_and(|(_, value)| matches!(value, "false" | "False" | "FALSE" | "0"))
        })
        .unwrap_or(config.background_index);

    let mut args = defaults;
    args.extend(user_args);
    ServerSpec {
        name: "clangd".to_string(),
        command: expand_tilde(config.clangd.trim())
            .to_string_lossy()
            .into_owned(),
        args,
        // clangd appends this variable to its command line, which would
        // let the environment move the compile database.
        env_remove: vec!["CLANGD_FLAGS".to_string()],
        language_id: clangd_language_id,
        background_index,
        index_primer: Some("tuicr-index-primer.c"),
        warnings,
    }
}

/// `compile-commands-dir` for `--compile-commands-dir=x`, `-j` → `j`.
/// `None` for an argument that is not an option.
fn option_name(arg: &str) -> Option<&str> {
    let body = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?;
    let name = body.split('=').next().unwrap_or(body);
    (!name.is_empty()).then_some(name)
}

/// Where `command` would run from: itself when it names a path, else the
/// first match on `PATH`. For the status view; starting the server does
/// its own lookup.
pub fn resolve_command(command: &str) -> Option<PathBuf> {
    let as_path = Path::new(command);
    if as_path.components().count() > 1 || as_path.is_absolute() {
        return as_path.is_file().then(|| as_path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(command))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file() || path.with_extension("exe").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> StateDir {
        StateDir::new(Path::new("/cache/tuicr/lsp"), Path::new("/work/repo"))
    }

    #[test]
    fn language_ids_follow_the_extension() {
        let id = |name: &str| clangd_language_id(Path::new(name));
        assert_eq!(id("a.c"), Some("c"));
        assert_eq!(id("dir/a.cpp"), Some("cpp"));
        assert_eq!(id("a.cc"), Some("cpp"));
        assert_eq!(id("a.cxx"), Some("cpp"));
        assert_eq!(id("a.C"), Some("cpp"));
        assert_eq!(id("a.h"), Some("cpp"));
        assert_eq!(id("a.H"), Some("cpp"));
        assert_eq!(id("a.hpp"), Some("cpp"));
        assert_eq!(id("a.HPP"), Some("cpp"));
        assert_eq!(id("a.inl"), Some("cpp"));
        assert_eq!(id("a.cppm"), Some("cpp"));
        assert_eq!(id("a.m"), Some("objective-c"));
        assert_eq!(id("a.mm"), Some("objective-cpp"));
        assert_eq!(id("a.rs"), None);
        assert_eq!(id("Makefile"), None);
        assert_eq!(id("a.c.orig"), None);
        assert_eq!(id(".c"), None);
        assert!(is_c_family(Path::new("src/x.hh")));
        assert!(!is_c_family(Path::new("CMakeLists.txt")));
    }

    #[test]
    fn default_jobs_stay_between_two_and_four() {
        assert!((2..=4).contains(&default_jobs()));
    }

    #[test]
    fn the_default_command_line_is_the_designed_one() {
        let config = LspConfig {
            jobs: Some(3),
            ..LspConfig::default()
        };
        let spec = clangd_spec(&config, &state());
        assert_eq!(spec.command, "clangd");
        assert_eq!(
            spec.args,
            vec![
                format!("--compile-commands-dir={}", state().cdb_dir().display()),
                "--background-index".to_string(),
                "--background-index-priority=low".to_string(),
                "-j=3".to_string(),
                "--pch-storage=memory".to_string(),
                "--header-insertion=never".to_string(),
                "--clang-tidy=false".to_string(),
                "--limit-references=1000".to_string(),
                "--limit-results=100".to_string(),
                "--log=error".to_string(),
                "--enable-config=false".to_string(),
            ]
        );
        assert!(spec.background_index);
        assert!(spec.warnings.is_empty());
        assert_eq!(spec.env_remove, vec!["CLANGD_FLAGS".to_string()]);
    }

    #[test]
    fn the_repository_does_not_configure_the_server_unless_asked_to() {
        let reads_config = |config: &LspConfig| {
            !clangd_spec(config, &state())
                .args
                .iter()
                .any(|arg| arg == "--enable-config=false")
        };
        assert!(!reads_config(&LspConfig::default()));
        assert!(reads_config(&LspConfig {
            project_config: true,
            ..LspConfig::default()
        }));
        // Asked for through `args`, the user's word replaces the default.
        let spec = clangd_spec(
            &LspConfig {
                args: vec!["--enable-config".to_string()],
                ..LspConfig::default()
            },
            &state(),
        );
        let config_args: Vec<&String> = spec
            .args
            .iter()
            .filter(|arg| arg.contains("enable-config"))
            .collect();
        assert_eq!(config_args, vec!["--enable-config"]);
    }

    #[test]
    fn jobs_default_when_unset_or_zero() {
        for jobs in [None, Some(0)] {
            let config = LspConfig {
                jobs,
                ..LspConfig::default()
            };
            let spec = clangd_spec(&config, &state());
            assert!(spec.args.contains(&format!("-j={}", default_jobs())));
        }
    }

    #[test]
    fn background_index_can_be_turned_off() {
        let config = LspConfig {
            background_index: false,
            ..LspConfig::default()
        };
        let spec = clangd_spec(&config, &state());
        assert!(spec.args.contains(&"--background-index=false".to_string()));
        assert!(!spec.args.contains(&"--background-index".to_string()));
        assert!(!spec.background_index);
    }

    #[test]
    fn user_args_come_last_and_replace_the_defaults_they_name() {
        let config = LspConfig {
            args: vec![
                "--log=verbose".to_string(),
                "-j=8".to_string(),
                "--query-driver=/usr/bin/arm-*".to_string(),
                "--background-index=false".to_string(),
            ],
            ..LspConfig::default()
        };
        let spec = clangd_spec(&config, &state());
        assert!(!spec.args.contains(&"--log=error".to_string()));
        assert!(
            !spec
                .args
                .iter()
                .any(|a| a.starts_with("-j=") && a != "-j=8")
        );
        assert!(!spec.args.contains(&"--background-index".to_string()));
        assert!(!spec.background_index);
        let tail = &spec.args[spec.args.len() - 4..];
        assert_eq!(tail, config.args.as_slice());
        // Defaults the user did not name are still there.
        assert!(spec.args.contains(&"--header-insertion=never".to_string()));
        assert!(spec.args.contains(&"--clang-tidy=false".to_string()));
    }

    #[test]
    fn the_compile_commands_dir_and_pch_storage_cannot_be_overridden() {
        let config = LspConfig {
            args: vec![
                "--compile-commands-dir=/work/repo/build".to_string(),
                "-compile-commands-dir".to_string(),
                "/work/repo".to_string(),
                "--pch-storage=disk".to_string(),
                "--enable-config".to_string(),
            ],
            ..LspConfig::default()
        };
        let spec = clangd_spec(&config, &state());
        let cdb: Vec<_> = spec
            .args
            .iter()
            .filter(|a| a.contains("compile-commands-dir"))
            .collect();
        assert_eq!(
            cdb,
            vec![&format!(
                "--compile-commands-dir={}",
                state().cdb_dir().display()
            )]
        );
        assert!(!spec.args.contains(&"/work/repo".to_string()));
        assert!(spec.args.contains(&"--pch-storage=memory".to_string()));
        assert!(!spec.args.contains(&"--pch-storage=disk".to_string()));
        assert!(spec.args.contains(&"--enable-config".to_string()));
        assert_eq!(spec.warnings.len(), 3);
        assert!(spec.warnings[0].contains("compile-commands-dir"));
    }

    #[test]
    fn option_names_are_read_with_one_or_two_dashes() {
        assert_eq!(option_name("--log=error"), Some("log"));
        assert_eq!(option_name("-log=error"), Some("log"));
        assert_eq!(option_name("-j=4"), Some("j"));
        assert_eq!(option_name("--background-index"), Some("background-index"));
        assert_eq!(option_name("value"), None);
        assert_eq!(option_name("--"), None);
    }

    #[test]
    fn a_configured_path_is_used_as_the_command() {
        let config = LspConfig {
            clangd: " /opt/llvm/bin/clangd ".to_string(),
            ..LspConfig::default()
        };
        assert_eq!(
            clangd_spec(&config, &state()).command,
            "/opt/llvm/bin/clangd"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_command_finds_programs_on_path_and_by_path() {
        // `sh` is on every Unix PATH.
        let sh = resolve_command("sh").expect("sh on PATH");
        assert!(sh.is_absolute());
        assert_eq!(
            resolve_command(&sh.to_string_lossy()).as_deref(),
            Some(sh.as_path())
        );
        assert_eq!(resolve_command("tuicr-no-such-program-xyz"), None);
        assert_eq!(resolve_command("/no/such/dir/clangd"), None);
    }
}
