//! Code intelligence against a real clangd, and the two promises that
//! matter most about it:
//!
//! - nothing is written to the repository under review, by tuicr or by
//!   the server it starts (not a file, not a `.cache` directory, not a
//!   byte of `.git`), and
//! - no process is left behind when the client goes away.
//!
//! The repository is given the two things that could make a server write
//! into it: a `.clangd` file whose flags name an output file, and (in the
//! last session) a compile database whose commands do.
//!
//! One test, on purpose: it runs clangd four times, one after the other,
//! and never two at once. It skips when clangd, cmake, git or a C++
//! compiler is not installed.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use tuicr::config::LspConfig;
use tuicr::lsp::compile_db::DbSource;
use tuicr::lsp::{
    ClientConfig, DocumentPosition, Event, Hit, IndexState, LspClient, Query, QueryResult,
    ServerState, cmake, symbol,
};

const PATIENCE: Duration = Duration::from_secs(120);

const CMAKELISTS: &str = "cmake_minimum_required(VERSION 3.16)
project(probe LANGUAGES C CXX)
set(CMAKE_CXX_STANDARD 17)
add_library(shapes lib/shape.cpp lib/util.c)
target_include_directories(shapes PUBLIC lib)
add_executable(app app/main.cpp)
target_link_libraries(app PRIVATE shapes)
";
const SHAPE_H: &str = "#pragma once

namespace probe {
double total_area(double a, double b);
}
";
const SHAPE_CPP: &str = "#include \"shape.h\"

namespace probe {
double total_area(double a, double b) { return a + b; }
double twice(double a) { return total_area(a, a); }
}
";
const UTIL_C: &str =
    "int util_clamp(int v, int lo, int hi) { return v < lo ? lo : v > hi ? hi : v; }\n";
/// Committed with the fixture. Honoured, it makes the compiler driver
/// write a file named by a relative path for every file clangd parses.
const DOT_CLANGD: &str = "CompileFlags:
  Add: [-MJ, planted-MJ.json]
";
const PLANTED_BY_DOT_CLANGD: &str = "planted-MJ.json";
const MAIN_CPP: &str = "#include \"shape.h\"

static int local_helper(int v) { return v + 1; }

int main() {
\tdouble t = probe::total_area(1.0, 2.0);
\treturn local_helper(static_cast<int>(t));
}
";

fn installed(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// git, deaf to the user's configuration and unable to take a lock it
/// does not need: the checks must not be what changes `.git`.
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every file and directory under `dir` with its size (directories as 0),
/// by path relative to `dir`.
fn listing(dir: &Path) -> BTreeMap<PathBuf, u64> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).expect("read_dir").flatten() {
            let meta = entry
                .path()
                .symlink_metadata()
                .expect("metadata of a listed entry");
            let relative = entry
                .path()
                .strip_prefix(dir)
                .expect("under dir")
                .to_path_buf();
            if meta.is_dir() {
                stack.push(entry.path());
                out.insert(relative, 0);
            } else {
                out.insert(relative, meta.len());
            }
        }
    }
    out
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 checks for existence and sends nothing.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Processes whose command line mentions `needle`.
fn processes_mentioning(needle: &str) -> Vec<String> {
    let output = Command::new("pgrep")
        .args(["-fl", needle])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.contains("pgrep"))
            .map(str::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Kills every server this test started if the test ends, by any route,
/// while one is still running. Declared before the clients, so it drops
/// after them: a client's own shutdown gets its chance first.
struct Reaper {
    pids: Vec<u32>,
    /// The state directory is in every server's command line and in no
    /// other process's.
    marker: String,
}

impl Drop for Reaper {
    fn drop(&mut self) {
        for pid in &self.pids {
            if alive(*pid) {
                // SAFETY: a signal to a process this test started.
                unsafe {
                    libc::kill(*pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
        let _ = Command::new("pkill")
            .args(["-9", "-f", &self.marker])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// A client and what its events have said so far.
struct Session {
    client: LspClient,
    index: IndexState,
}

impl Session {
    fn start(config: ClientConfig, reaper: &mut Reaper) -> Self {
        let mut session = Session {
            client: LspClient::new(config),
            index: IndexState::None,
        };
        session.client.start();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let event = session
                .client
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("the server to become ready");
            session.note(&event);
            match event {
                Event::State(ServerState::Ready) => break,
                Event::State(ServerState::Failed(why)) => panic!("clangd did not start: {why}"),
                _ => {}
            }
        }
        let status = session.client.status();
        session.index = status.index;
        let pid = status.pid.expect("a server pid");
        reaper.pids.push(pid);
        assert!(alive(pid));
        session
    }

    fn note(&mut self, event: &Event) {
        if let Event::Index(index) = event {
            self.index = *index;
        }
    }

    fn ask(&mut self, query: Query) -> (QueryResult, Option<String>) {
        let id = self.client.request(query);
        let deadline = Instant::now() + PATIENCE;
        loop {
            let event = self
                .client
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("an answer");
            self.note(&event);
            match event {
                Event::Reply {
                    id: got,
                    result,
                    caveat,
                    ..
                } if got == id => return (result, caveat),
                Event::Failed { id: got, error, .. } if got == id => {
                    panic!("the request failed: {error}")
                }
                _ => {}
            }
        }
    }

    fn hits(&mut self, query: Query) -> (Vec<Hit>, Option<String>) {
        match self.ask(query) {
            (QueryResult::Locations(hits), caveat) => (hits, caveat),
            (other, _) => panic!("expected locations, got {other:?}"),
        }
    }

    fn wait_for_index(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        while self.index != IndexState::Ready {
            let event = self
                .client
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|| panic!("the index to finish; it is {:?}", self.index));
            self.note(&event);
        }
    }
}

fn places(hits: &[Hit]) -> Vec<(String, u32)> {
    let mut places: Vec<(String, u32)> = hits
        .iter()
        .map(|hit| {
            let path = hit.rel_path.as_deref().unwrap_or(&hit.path);
            (path.to_string_lossy().into_owned(), hit.line)
        })
        .collect();
    places.sort();
    places
}

#[test]
fn clangd_leaves_the_repository_untouched_and_no_process_behind() {
    for program in ["clangd", "cmake", "git", "c++"] {
        if !installed(program) {
            eprintln!("skipping: {program} is not installed");
            return;
        }
    }

    // A repository whose path needs escaping in a URI.
    let dir = tempfile::tempdir().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    let repo = base.join("probe repo é");
    for (path, contents) in [
        ("CMakeLists.txt", CMAKELISTS),
        (".clangd", DOT_CLANGD),
        ("lib/shape.h", SHAPE_H),
        ("lib/shape.cpp", SHAPE_CPP),
        ("lib/util.c", UTIL_C),
        ("app/main.cpp", MAIN_CPP),
    ] {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, contents).expect("write");
    }
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    );
    assert_eq!(git(&repo, &["status", "--porcelain", "--ignored"]), "");
    let git_before = listing(&repo.join(".git"));
    let tree_before = listing(&repo);
    let head_before = git(&repo, &["rev-parse", "HEAD"]);

    // The checks below are only worth something if they notice what they
    // are for. Plant what clangd would leave, see it noticed, remove it.
    let planted = repo.join(".cache/clangd/index/main.cpp.0123.idx");
    std::fs::create_dir_all(planted.parent().expect("parent")).expect("mkdir");
    std::fs::write(&planted, "shard").expect("write");
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--ignored"]),
        "?? .cache/\n"
    );
    assert_ne!(listing(&repo), tree_before);
    std::fs::remove_dir_all(repo.join(".cache")).expect("remove");
    assert_eq!(listing(&repo), tree_before);
    assert_eq!(listing(&repo.join(".git")), git_before);

    let assert_untouched = |when: &str| {
        assert_eq!(
            git(&repo, &["status", "--porcelain", "--ignored"]),
            "",
            "git status is not clean {when}"
        );
        assert!(
            !repo.join(".cache").exists(),
            "a .cache directory appeared in the repository {when}"
        );
        assert_eq!(listing(&repo), tree_before, "the tree changed {when}");
        assert_eq!(
            listing(&repo.join(".git")),
            git_before,
            ".git changed {when}"
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head_before);
    };

    let state_base = base.join("lsp state");
    let settings = LspConfig {
        jobs: Some(2),
        ..LspConfig::default()
    };
    let config = ClientConfig::clangd(&repo, &state_base, &settings);
    let state = config.state.clone();
    assert!(!state.is_inside(&repo));
    let mut reaper = Reaper {
        pids: Vec::new(),
        marker: state.dir().to_string_lossy().into_owned(),
    };
    let main_cpp = repo.join("app/main.cpp");
    let position = |line: u32, name: &str| DocumentPosition {
        path: main_cpp.clone(),
        text: Arc::from(MAIN_CPP),
        line,
        byte_offset: symbol::locate(MAIN_CPP, line, name, 0).expect("symbol on the line"),
    };

    // -- 1. No compile database: navigation inside one file ---------------
    {
        let mut session = Session::start(config.clone(), &mut reaper);
        let status = session.client.status();
        assert_eq!(
            status.database.as_ref().map(|d| d.chosen.is_some()),
            Some(false)
        );
        assert!(std::fs::symlink_metadata(state.cdb_link()).is_err());

        let (definition, caveat) = session.hits(Query::Definition(position(7, "local_helper")));
        assert_eq!(places(&definition), vec![("app/main.cpp".to_string(), 3)]);
        assert_eq!(
            definition[0].text,
            "static int local_helper(int v) { return v + 1; }"
        );
        assert_eq!(definition[0].column, 12);
        assert!(
            caveat
                .as_deref()
                .is_some_and(|c| c.contains("no compile database")),
            "{caveat:?}"
        );
        let (usages, _) = session.hits(Query::References(position(7, "local_helper")));
        assert_eq!(
            places(&usages),
            vec![
                ("app/main.cpp".to_string(), 3),
                ("app/main.cpp".to_string(), 7)
            ]
        );

        let pid = status.pid.expect("pid");
        drop(session);
        assert!(!alive(pid), "clangd {pid} outlived its client");
    }
    assert_untouched("after a session without a compile database");
    assert!(
        !state.index_dir().exists(),
        "an index was written without a compile database"
    );
    // The repository's `.clangd` was not read at all: what it asks for is
    // not in the server's working directory either.
    let run_dir_names = || -> Vec<std::ffi::OsString> {
        std::fs::read_dir(state.run_dir())
            .expect("the server's working directory")
            .flatten()
            .map(|entry| entry.file_name())
            .collect()
    };
    assert!(run_dir_names().is_empty(), "{:?}", run_dir_names());

    // -- 2. `:lsp cmake`: a database, generated out of tree ----------------
    let outcome = cmake::configure(&repo, &state, &[], &AtomicBool::new(false));
    assert!(
        outcome.success,
        "{}\n{}",
        outcome.summary,
        std::fs::read_to_string(&outcome.log_path).unwrap_or_default()
    );
    let database = state.cmake_build_dir().join("compile_commands.json");
    assert_eq!(outcome.database.as_deref(), Some(database.as_path()));
    assert_untouched("after cmake configured");

    // -- 3. With the database: the whole project ---------------------------
    {
        let mut session = Session::start(config.clone(), &mut reaper);
        let status = session.client.status();
        let chosen = status
            .database
            .as_ref()
            .and_then(|d| d.chosen.clone())
            .expect("the generated database");
        assert_eq!(chosen.path, database);
        assert_eq!(chosen.source, DbSource::CmakeBuild);
        assert_eq!(chosen.entries, 3);
        assert_eq!(
            std::fs::read_link(state.cdb_link()).expect("the link"),
            database
        );
        let pid = status.pid.expect("pid");

        // The index builds without any file having been shown, so a
        // search by name works as the very first question.
        session.wait_for_index();
        let (symbols, caveat) = session.hits(Query::WorkspaceSymbol {
            name: "total_area".to_string(),
            exact: true,
        });
        assert_eq!(caveat, None);
        assert!(
            places(&symbols).contains(&("lib/shape.cpp".to_string(), 4)),
            "{symbols:?}"
        );
        assert!(
            symbols.iter().all(|hit| hit
                .symbol
                .as_ref()
                .is_some_and(|label| label.name == "total_area" && label.kind == "function")),
            "{symbols:?}"
        );

        let (hover, _) = session.ask(Query::Hover(position(6, "total_area")));
        let QueryResult::Hover(Some(hover)) = hover else {
            panic!("expected hover text for total_area, got {hover:?}");
        };
        assert!(
            hover.summary().contains("total_area"),
            "{}",
            hover.summary()
        );

        let (definition, caveat) = session.hits(Query::Definition(position(6, "total_area")));
        assert_eq!(caveat, None);
        assert_eq!(definition.len(), 1, "{definition:?}");
        assert!(
            matches!(
                places(&definition)[0],
                (ref path, 4) if path == "lib/shape.cpp" || path == "lib/shape.h"
            ),
            "{definition:?}"
        );

        let (usages, caveat) = session.hits(Query::References(position(6, "total_area")));
        assert_eq!(caveat, None);
        assert_eq!(
            places(&usages),
            vec![
                ("app/main.cpp".to_string(), 6),
                ("lib/shape.cpp".to_string(), 4),
                ("lib/shape.cpp".to_string(), 5),
                ("lib/shape.h".to_string(), 4),
            ]
        );
        let in_main = usages
            .iter()
            .find(|hit| hit.rel_path.as_deref() == Some(Path::new("app/main.cpp")))
            .expect("the use in main.cpp");
        assert_eq!(in_main.text, "\tdouble t = probe::total_area(1.0, 2.0);");
        assert_eq!(
            in_main.column as usize,
            MAIN_CPP
                .lines()
                .nth(5)
                .expect("line")
                .find("total_area")
                .expect("col")
                + 1
        );
        assert_eq!(in_main.path, main_cpp);

        // The index is where it was sent, and the server said nothing to
        // the terminal: its stderr is the log.
        let shards = std::fs::read_dir(state.index_dir())
            .expect("the index directory under the state directory")
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "idx"))
            .count();
        assert!(
            shards > 0,
            "no index shards under {}",
            state.index_dir().display()
        );
        assert!(state.server_log().is_file());
        assert!(alive(pid));

        drop(session);
        assert!(!alive(pid), "clangd {pid} outlived its client");
    }
    assert_untouched("after a session with a compile database");
    assert!(run_dir_names().is_empty(), "{:?}", run_dir_names());

    // -- 4. A database whose commands write files --------------------------
    // Every command names output files inside the repository, the way an
    // Xcode-derived database does. The database itself lives outside the
    // repository so that the repository can be compared with what it was.
    let noisy_dir = base.join("noisy build");
    let noisy_database = noisy_dir.join("compile_commands.json");
    let planted_fragment = repo.join("planted-by-database.json");
    let planted_diagnostics = repo.join("planted-by-database.dia");
    {
        let generated: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(&database).expect("read")).expect("json");
        let quote = |path: &Path| shlex::try_quote(&path.to_string_lossy()).map(String::from);
        let noisy: Vec<serde_json::Value> = generated
            .into_iter()
            .map(|mut entry| {
                let command = entry["command"].as_str().expect("a command").to_string();
                entry["command"] = serde_json::Value::from(format!(
                    "{command} -MJ {} --serialize-diagnostics {}",
                    quote(&planted_fragment).expect("quote"),
                    quote(&planted_diagnostics).expect("quote"),
                ));
                entry
            })
            .collect();
        std::fs::create_dir_all(&noisy_dir).expect("mkdir");
        std::fs::write(
            &noisy_database,
            serde_json::to_vec_pretty(&noisy).expect("json"),
        )
        .expect("write");
    }
    {
        let settings = LspConfig {
            jobs: Some(2),
            compile_commands: Some(noisy_database.to_string_lossy().into_owned()),
            ..LspConfig::default()
        };
        let config = ClientConfig::clangd(&repo, &state_base, &settings);
        assert_eq!(config.state, state);
        let mut session = Session::start(config, &mut reaper);
        let status = session.client.status();
        let chosen = status
            .database
            .as_ref()
            .and_then(|d| d.chosen.clone())
            .expect("the configured database");
        assert_eq!(chosen.path, noisy_database);
        assert_eq!(chosen.source, DbSource::Override);
        assert_eq!((chosen.entries, chosen.filtered), (3, 3));
        // The server reads a copy with the output options taken out, not
        // a link to the database.
        assert!(std::fs::read_link(state.cdb_link()).is_err());
        let copy = std::fs::read_to_string(state.cdb_link()).expect("the filtered copy");
        assert!(!copy.contains("planted-by-database"), "{copy}");
        assert!(
            status.lines().iter().any(|l| l.contains("filtered copy")),
            "{:?}",
            status.lines()
        );

        // The filtered commands still compile: the answer needs the
        // include path the database gives.
        let (definition, _) = session.hits(Query::Definition(position(6, "total_area")));
        assert_eq!(definition.len(), 1, "{definition:?}");
        assert!(
            matches!(
                places(&definition)[0],
                (ref path, 4) if path == "lib/shape.cpp" || path == "lib/shape.h"
            ),
            "{definition:?}"
        );
        let (usages, _) = session.hits(Query::References(position(7, "local_helper")));
        assert!(
            places(&usages).contains(&("app/main.cpp".to_string(), 3)),
            "{usages:?}"
        );

        let pid = status.pid.expect("pid");
        drop(session);
        assert!(!alive(pid), "clangd {pid} outlived its client");
    }
    assert_untouched("after a session with a database whose commands write files");
    assert!(!planted_fragment.exists() && !planted_diagnostics.exists());
    assert!(run_dir_names().is_empty(), "{:?}", run_dir_names());

    // -- 5. The repository's `.clangd`, honoured because the user said so --
    {
        let settings = LspConfig {
            jobs: Some(2),
            project_config: true,
            ..LspConfig::default()
        };
        let config = ClientConfig::clangd(&repo, &state_base, &settings);
        assert_eq!(config.state, state);
        let mut session = Session::start(config, &mut reaper);
        let (definition, _) = session.hits(Query::Definition(position(7, "local_helper")));
        assert_eq!(places(&definition), vec![("app/main.cpp".to_string(), 3)]);
        let pid = session.client.status().pid.expect("pid");
        drop(session);
        assert!(!alive(pid), "clangd {pid} outlived its client");
    }
    assert_untouched("after a session that honoured the repository's .clangd");
    assert!(!repo.join(PLANTED_BY_DOT_CLANGD).exists());
    // What `.clangd` asked for by a relative path went to the server's
    // working directory, which is not the repository. A clangd that does
    // not act on `-MJ` writes nothing anywhere, which is fine too.
    if !state.run_dir().join(PLANTED_BY_DOT_CLANGD).is_file() {
        eprintln!(
            "note: this clangd wrote no {PLANTED_BY_DOT_CLANGD}; the working directory was \
             not put to the test"
        );
    }

    // Nothing this test started is still running.
    for pid in &reaper.pids {
        assert!(!alive(*pid));
    }
    let leftovers = processes_mentioning(&reaper.marker);
    assert!(leftovers.is_empty(), "left running: {leftovers:?}");
    assert_eq!(reaper.pids.len(), 4);
}
