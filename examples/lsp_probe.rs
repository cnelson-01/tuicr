//! Ask clangd about one symbol, through the same library code the TUI
//! uses, and print what comes back.
//!
//! ```text
//! cargo run --example lsp_probe -- <repo-root> <file> <line> <symbol>
//!     [--state-dir DIR] [--clangd PATH] [--jobs N] [--wait-index SECS] [--no-index]
//! ```
//!
//! `<file>` is relative to the repository root (or absolute) and `<line>`
//! counts from one. Prints the state directory, the compile database in
//! use and why, the server's state, then the definition, usages and hover
//! of `<symbol>` on that line, and shuts the server down. Exits non-zero
//! when the server cannot be started or a request fails.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tuicr::config::LspConfig;
use tuicr::lsp::{
    ClientConfig, DocumentPosition, Event, Hit, IndexState, LspClient, Query, QueryResult,
    RequestId, ServerState, state, symbol,
};

const USAGE: &str = "usage: lsp_probe <repo-root> <file> <line> <symbol> \
                     [--state-dir DIR] [--clangd PATH] [--jobs N] [--wait-index SECS] [--no-index]";

/// How long any one answer is waited for.
const PATIENCE: Duration = Duration::from_secs(90);

struct Args {
    root: PathBuf,
    file: PathBuf,
    line: u32,
    symbol: String,
    state_dir: Option<PathBuf>,
    clangd: Option<String>,
    jobs: Option<usize>,
    wait_index: Option<u64>,
    no_index: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut positional = Vec::new();
    let mut state_dir = None;
    let mut clangd = None;
    let mut jobs = None;
    let mut wait_index = None;
    let mut no_index = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--state-dir" => state_dir = Some(PathBuf::from(value("--state-dir")?)),
            "--clangd" => clangd = Some(value("--clangd")?),
            "--jobs" => {
                let text = value("--jobs")?;
                jobs = Some(
                    text.parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("--jobs: not a positive number: {text}"))?,
                );
            }
            "--wait-index" => {
                let text = value("--wait-index")?;
                wait_index = Some(
                    text.parse::<u64>()
                        .map_err(|_| format!("--wait-index: not a number of seconds: {text}"))?,
                );
            }
            "--no-index" => no_index = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other if other.starts_with("--") => {
                return Err(format!("unknown option {other}\n{USAGE}"));
            }
            _ => positional.push(arg),
        }
    }
    let [root, file, line, symbol] = <[String; 4]>::try_from(positional)
        .map_err(|_| format!("expected four arguments\n{USAGE}"))?;
    let line = line
        .parse::<u32>()
        .ok()
        .filter(|line| *line > 0)
        .ok_or_else(|| format!("<line> must be a line number from 1, got {line}"))?;
    Ok(Args {
        root: PathBuf::from(root),
        file: PathBuf::from(file),
        line,
        symbol,
        state_dir,
        clangd,
        jobs,
        wait_index,
        no_index,
    })
}

/// The client plus what its events have said so far.
struct Probe {
    client: LspClient,
    index: IndexState,
}

impl Probe {
    fn note(&mut self, event: &Event) {
        if let Event::Index(index) = event {
            self.index = *index;
        }
    }

    /// Start the server and wait until it answers.
    fn start(&mut self) -> Result<(), String> {
        self.client.start();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(event) = self.client.recv_timeout(left) else {
                return Err("the server did not become ready in time".to_string());
            };
            self.note(&event);
            match event {
                Event::State(ServerState::Ready) => {
                    self.index = self.client.status().index;
                    return Ok(());
                }
                Event::State(ServerState::Failed(why)) => return Err(why),
                _ => {}
            }
        }
    }

    /// Put one query and wait for its answer.
    fn ask(&mut self, query: Query) -> Result<(QueryResult, Option<String>), String> {
        let id: RequestId = self.client.request(query);
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(event) = self.client.recv_timeout(left) else {
                return Err("no answer in time".to_string());
            };
            self.note(&event);
            match event {
                Event::Reply {
                    id: got,
                    result,
                    caveat,
                    ..
                } if got == id => return Ok((result, caveat)),
                Event::Failed { id: got, error, .. } if got == id => return Err(error.to_string()),
                _ => {}
            }
        }
    }

    /// Wait for the background index to finish. Returns whether it did.
    fn wait_for_index(&mut self, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        while self.index.is_building() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.client.recv_timeout(left) {
                Some(event) => self.note(&event),
                None => return false,
            }
        }
        self.index == IndexState::Ready
    }
}

fn print_hits(hits: &[Hit]) {
    for hit in hits {
        let path = hit.rel_path.as_deref().unwrap_or(&hit.path);
        let container = hit
            .container
            .as_deref()
            .map(|name| format!("  [in {name}]"))
            .unwrap_or_default();
        println!(
            "  {}:{}:{}  {}{container}",
            path.display(),
            hit.line,
            hit.column,
            hit.text.trim()
        );
    }
}

fn locations(
    label: &str,
    answer: Result<(QueryResult, Option<String>), String>,
) -> Result<(), String> {
    match answer {
        Ok((QueryResult::Locations(hits), caveat)) => {
            let caveat = caveat.map(|c| format!(" ({c})")).unwrap_or_default();
            println!("{label}: {} found{caveat}", hits.len());
            print_hits(&hits);
            Ok(())
        }
        Ok((other, _)) => Err(format!("{label}: unexpected answer {other:?}")),
        Err(why) => Err(format!("{label}: {why}")),
    }
}

fn run(args: &Args) -> Result<(), String> {
    let config = LspConfig {
        clangd: args.clangd.clone().unwrap_or_else(|| "clangd".to_string()),
        jobs: args.jobs,
        background_index: !args.no_index,
        ..LspConfig::default()
    };
    let base = match &args.state_dir {
        Some(dir) => std::path::absolute(dir).map_err(|err| format!("--state-dir: {err}"))?,
        None => state::default_base_dir().ok_or("no cache directory; pass --state-dir")?,
    };
    let client_config = ClientConfig::clangd(&args.root, &base, &config);
    let root = client_config.root.clone();
    println!("state dir: {}", client_config.state.dir().display());

    let path = if args.file.is_absolute() {
        args.file.clone()
    } else {
        root.join(&args.file)
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let byte_offset = symbol::locate(&text, args.line, &args.symbol, 0).map_err(|_| {
        format!(
            "{} is not on line {} of {}",
            args.symbol,
            args.line,
            path.display()
        )
    })?;
    let position = DocumentPosition {
        path,
        text: Arc::from(text),
        line: args.line,
        byte_offset,
    };

    let mut probe = Probe {
        client: LspClient::new(client_config),
        index: IndexState::None,
    };
    let started = Instant::now();
    probe.start()?;
    for line in probe.client.status().lines() {
        println!("{line}");
    }
    println!("ready in {:.2}s", started.elapsed().as_secs_f32());
    let pid = probe.client.status().pid;

    let mut failures = Vec::new();
    if let Some(seconds) = args.wait_index {
        let waited = Instant::now();
        if probe.wait_for_index(Duration::from_secs(seconds)) {
            println!("index: ready after {:.2}s", waited.elapsed().as_secs_f32());
        } else {
            println!(
                "index: {} after {:.2}s",
                probe.index.describe(),
                waited.elapsed().as_secs_f32()
            );
        }
    }

    println!();
    if let Err(why) = locations(
        &format!("definition of {}", args.symbol),
        probe.ask(Query::Definition(position.clone())),
    ) {
        failures.push(why);
    }
    println!();
    if let Err(why) = locations(
        &format!("usages of {}", args.symbol),
        probe.ask(Query::References(position.clone())),
    ) {
        failures.push(why);
    }
    println!();
    match probe.ask(Query::Hover(position)) {
        Ok((QueryResult::Hover(Some(hover)), _)) => {
            println!("info: {}", hover.summary());
            for line in hover.plain_text().lines() {
                println!("  {line}");
            }
        }
        Ok((QueryResult::Hover(None), _)) => println!("info: nothing"),
        Ok((other, _)) => failures.push(format!("info: unexpected answer {other:?}")),
        Err(why) => failures.push(format!("info: {why}")),
    }

    println!();
    let stopping = Instant::now();
    drop(probe);
    println!(
        "server stopped in {:.0} ms{}",
        stopping.elapsed().as_secs_f32() * 1000.0,
        pid.map(|pid| format!(" (pid {pid}: {})", process_state(pid)))
            .unwrap_or_default()
    );

    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

#[cfg(unix)]
fn process_state(pid: u32) -> &'static str {
    let gone = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| !status.success());
    if gone { "gone" } else { "STILL RUNNING" }
}

#[cfg(not(unix))]
fn process_state(_pid: u32) -> &'static str {
    "not checked"
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if !Path::new(&args.root).is_dir() {
        eprintln!("{} is not a directory", args.root.display());
        return ExitCode::from(2);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("lsp_probe: {message}");
            ExitCode::FAILURE
        }
    }
}
