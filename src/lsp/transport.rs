//! The connection to a language server.
//!
//! [`Transport`] is the seam: the client talks to it and never to a
//! process, so tests script a server in memory. [`ChildTransport`] is the
//! real thing, a child process spoken to over its standard streams.
//!
//! Nothing here blocks on the server. Writes are queued to a writer
//! thread and messages arrive through a sink called from a reader thread,
//! so a server that stops reading, or stops writing, costs a thread a
//! wait and nobody else anything. Both threads end when the child does.

use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::protocol::{FrameReader, encode_frame};

/// How long a dropped [`ChildTransport`] waits for its server to exit on
/// its own before killing it.
pub const DROP_GRACE: Duration = Duration::from_millis(300);

/// What a transport reports from the server's side.
#[derive(Debug, Clone, PartialEq)]
pub enum TransportEvent {
    /// One decoded JSON-RPC message.
    Message(Value),
    /// Something arrived that is not a message. It was skipped; the
    /// connection goes on.
    Malformed(String),
    /// The server's output ended. Nothing more will arrive.
    Closed(String),
}

/// Where a transport delivers what the server sends. Called from the
/// transport's own thread. Returning `false` says nobody is listening any
/// more, and the transport stops reading.
pub type EventSink = Box<dyn Fn(TransportEvent) -> bool + Send>;

/// Everything needed to start a server process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// The server's working directory. For a language server this is a
    /// directory in the state directory, never the worktree.
    pub cwd: PathBuf,
    /// The server's standard error goes here, truncated at start. It never
    /// reaches the terminal.
    pub log_path: PathBuf,
    /// Environment variables the server must not inherit.
    pub env_remove: Vec<String>,
}

/// A live connection to a server.
pub trait Transport: Send {
    /// Hand one JSON-RPC message to the server. Returns at once; an error
    /// means the connection is gone.
    fn send(&mut self, message: &Value) -> io::Result<()>;

    /// The server's process id, when it is a process.
    fn pid(&self) -> Option<u32>;

    /// End the connection: close the server's input, give it `grace` to
    /// exit, then kill it. Returns how it ended. Calling it again returns
    /// the same answer.
    fn close(&mut self, grace: Duration) -> String;
}

/// Starts servers. The production one spawns a process.
pub trait Connector: Send {
    fn connect(&mut self, launch: &Launch, sink: EventSink) -> Result<Box<dyn Transport>, String>;
}

/// Starts the server as a child process.
#[derive(Debug, Default)]
pub struct ProcessConnector;

impl Connector for ProcessConnector {
    fn connect(&mut self, launch: &Launch, sink: EventSink) -> Result<Box<dyn Transport>, String> {
        match ChildTransport::spawn(launch, sink) {
            Ok(transport) => Ok(Box::new(transport)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(format!(
                "{} was not found. Install it, or set [lsp] clangd to its path",
                launch.program
            )),
            Err(err) => Err(format!("could not start {}: {err}", launch.program)),
        }
    }
}

/// A server running as a child process, spoken to over its stdin and
/// stdout.
pub struct ChildTransport {
    child: Child,
    pid: u32,
    /// Frames for the writer thread. Dropping it closes the child's stdin
    /// once the queue has drained.
    outgoing: Option<Sender<Vec<u8>>>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    ended: Option<String>,
}

impl ChildTransport {
    /// Start the server. Its stderr is redirected to `launch.log_path`
    /// before it runs, so not one byte of it can reach the terminal.
    pub fn spawn(launch: &Launch, sink: EventSink) -> io::Result<Self> {
        if let Some(parent) = launch.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log = File::create(&launch.log_path)?;

        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log));
        for name in &launch.env_remove {
            command.env_remove(name);
        }
        // Its own process group: a kill reaches whatever the server
        // started, and terminal job control leaves it alone.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }

        let mut child = command.spawn()?;
        let pid = child.id();
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            kill_child(&mut child, pid);
            let _ = child.wait();
            return Err(io::Error::other("server started without pipes"));
        };

        let (outgoing, frames) = mpsc::channel::<Vec<u8>>();
        let spawned = thread::Builder::new()
            .name("tuicr-lsp-write".to_string())
            .spawn(move || {
                for frame in frames {
                    if stdin
                        .write_all(&frame)
                        .and_then(|()| stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                }
                // `stdin` drops here: the server reads end of input.
            })
            .and_then(|writer| {
                thread::Builder::new()
                    .name("tuicr-lsp-read".to_string())
                    .spawn(move || read_messages(stdout, sink))
                    .map(|reader| (writer, reader))
            });
        let (writer, reader) = match spawned {
            Ok(threads) => threads,
            Err(err) => {
                kill_child(&mut child, pid);
                let _ = child.wait();
                return Err(err);
            }
        };

        Ok(Self {
            child,
            pid,
            outgoing: Some(outgoing),
            writer: Some(writer),
            reader: Some(reader),
            ended: None,
        })
    }
}

/// The reader thread: decode frames until the stream ends or nobody
/// listens. A frame that is not a message is reported and skipped.
fn read_messages<R: io::Read>(stdout: R, sink: EventSink) {
    let mut frames = FrameReader::new(stdout);
    loop {
        let event = match frames.read_frame() {
            Ok(Some(body)) => match serde_json::from_slice::<Value>(&body) {
                Ok(message) => TransportEvent::Message(message),
                Err(err) => TransportEvent::Malformed(format!("message is not JSON: {err}")),
            },
            Ok(None) => {
                sink(TransportEvent::Closed(
                    "the server closed its output".into(),
                ));
                return;
            }
            Err(err) if err.is_recoverable() => TransportEvent::Malformed(err.to_string()),
            Err(err) => {
                sink(TransportEvent::Closed(err.to_string()));
                return;
            }
        };
        if !sink(event) {
            return;
        }
    }
}

impl Transport for ChildTransport {
    fn send(&mut self, message: &Value) -> io::Result<()> {
        let body = serde_json::to_vec(message).map_err(io::Error::other)?;
        let gone = || io::Error::new(io::ErrorKind::BrokenPipe, "the server is gone");
        self.outgoing
            .as_ref()
            .ok_or_else(gone)?
            .send(encode_frame(&body))
            .map_err(|_| gone())
    }

    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    fn close(&mut self, grace: Duration) -> String {
        if let Some(ended) = &self.ended {
            return ended.clone();
        }
        // No more writes. The writer drains its queue and closes stdin,
        // and a server that is still listening exits on end of input.
        self.outgoing = None;

        let deadline = Instant::now() + grace;
        let mut exited: Option<ExitStatus> = None;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    exited = Some(status);
                    break;
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                _ => break,
            }
        }
        let ended = match exited {
            Some(status) => describe_exit(status),
            None => {
                kill_child(&mut self.child, self.pid);
                match self.child.wait() {
                    Ok(_) => "did not exit when asked and was killed".to_string(),
                    Err(err) => format!("could not be reaped: {err}"),
                }
            }
        };

        // With the child gone both pipes are closed, so both threads are
        // on their way out. Wait for them, but not for ever: a process the
        // server left behind could still hold a pipe open.
        for handle in [self.writer.take(), self.reader.take()]
            .into_iter()
            .flatten()
        {
            let patience = Instant::now() + Duration::from_millis(500);
            while !handle.is_finished() && Instant::now() < patience {
                thread::sleep(Duration::from_millis(2));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }

        self.ended = Some(ended.clone());
        ended
    }
}

impl Drop for ChildTransport {
    fn drop(&mut self) {
        self.close(DROP_GRACE);
    }
}

fn describe_exit(status: ExitStatus) -> String {
    if status.success() {
        "exited".to_string()
    } else {
        format!("exited ({status})")
    }
}

/// Kill the server and everything in its process group.
fn kill_child(child: &mut Child, pid: u32) {
    #[cfg(unix)]
    {
        if let Ok(group) = libc::pid_t::try_from(pid) {
            // SAFETY: `killpg` only sends a signal. The group id is the pid
            // of a child we started as a group leader and have not reaped
            // yet, so it cannot have been reused for anything else.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
    let _ = child.kill();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::Receiver;

    fn launch(dir: &tempfile::TempDir, program: &str, args: &[&str]) -> Launch {
        Launch {
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: dir.path().to_path_buf(),
            log_path: dir.path().join("logs").join("server.log"),
            env_remove: Vec::new(),
        }
    }

    fn sink() -> (EventSink, Receiver<TransportEvent>) {
        let (tx, rx) = mpsc::channel();
        (Box::new(move |event| tx.send(event).is_ok()), rx)
    }

    fn next(rx: &Receiver<TransportEvent>) -> TransportEvent {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("an event from the transport")
    }

    fn alive(pid: u32) -> bool {
        // SAFETY: signal 0 checks for existence and sends nothing.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[test]
    fn messages_go_out_and_come_back_through_a_real_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, events) = sink();
        // `cat` plays a server that answers every message with itself.
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "cat", &[]), sink).expect("spawn cat");
        let pid = transport.pid().expect("pid");
        assert!(alive(pid));

        let first = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"x":"é😀"}});
        let second = json!({"jsonrpc":"2.0","method":"initialized","params":{}});
        transport.send(&first).expect("send");
        transport.send(&second).expect("send");
        assert_eq!(next(&events), TransportEvent::Message(first));
        assert_eq!(next(&events), TransportEvent::Message(second));

        // End of input is all `cat` needs to exit.
        assert_eq!(transport.close(Duration::from_secs(5)), "exited");
        assert!(matches!(next(&events), TransportEvent::Closed(_)));
        assert!(!alive(pid));
        // Closed for good.
        assert!(transport.send(&json!({})).is_err());
        assert_eq!(transport.close(Duration::ZERO), "exited");
    }

    #[test]
    fn a_server_that_ignores_end_of_input_is_killed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, events) = sink();
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "sleep", &["30"]), sink).expect("spawn sleep");
        let pid = transport.pid().expect("pid");

        let started = Instant::now();
        let ended = transport.close(Duration::from_millis(100));
        assert!(ended.contains("killed"), "{ended}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!alive(pid));
        assert!(matches!(next(&events), TransportEvent::Closed(_)));
    }

    #[test]
    fn dropping_the_transport_takes_the_server_down() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, _events) = sink();
        let transport =
            ChildTransport::spawn(&launch(&dir, "sleep", &["30"]), sink).expect("spawn sleep");
        let pid = transport.pid().expect("pid");
        assert!(alive(pid));
        drop(transport);
        assert!(!alive(pid));
    }

    #[test]
    fn a_kill_reaches_what_the_server_started() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, events) = sink();
        // The shell stays as the child; `sleep` is its child and prints
        // nothing, so the only way to learn its pid is to have it told.
        let script = "sleep 30 & p=$!; printf 'Content-Length: %d\\r\\n\\r\\n%s' ${#p} $p; wait";
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "sh", &["-c", script]), sink).expect("spawn sh");
        let TransportEvent::Message(grandchild) = next(&events) else {
            panic!("expected the grandchild's pid");
        };
        let grandchild = u32::try_from(grandchild.as_u64().expect("a pid")).expect("pid fits");
        assert!(alive(grandchild));

        transport.close(Duration::from_millis(50));
        // The grandchild is not ours to reap; give init a moment.
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(grandchild) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(grandchild));
    }

    #[test]
    fn sending_never_blocks_on_a_server_that_does_not_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, _events) = sink();
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "sleep", &["30"]), sink).expect("spawn sleep");
        // Far more than a pipe holds.
        let big = json!({"text": "x".repeat(4 * 1024 * 1024)});
        let started = Instant::now();
        transport.send(&big).expect("queued");
        transport.send(&big).expect("queued");
        assert!(started.elapsed() < Duration::from_secs(2));
        let ended = transport.close(Duration::from_millis(50));
        assert!(ended.contains("killed"), "{ended}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn output_that_is_not_a_message_is_reported_and_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, events) = sink();
        let script = r#"printf 'hello there\r\n\r\nContent-Length: 5\r\n\r\n{oops'; printf 'Content-Length: 8\r\n\r\n{"ok":1}'"#;
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "sh", &["-c", script]), sink).expect("spawn sh");
        assert!(matches!(next(&events), TransportEvent::Malformed(why) if why.contains("header")));
        assert!(matches!(next(&events), TransportEvent::Malformed(why) if why.contains("JSON")));
        assert_eq!(next(&events), TransportEvent::Message(json!({"ok":1})));
        assert!(matches!(next(&events), TransportEvent::Closed(_)));
        assert_eq!(transport.close(Duration::from_secs(5)), "exited");
    }

    #[test]
    fn a_banner_printed_in_front_of_the_first_message_does_not_end_the_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, events) = sink();
        // What a wrapper script that echoes before `exec clangd` puts on
        // the wire: one line, then the first header with nothing between.
        let script = r#"echo 'Starting the language server...'; printf 'Content-Length: 8\r\n\r\n{"ok":1}'; printf 'Content-Length: 8\r\n\r\n{"ok":2}'"#;
        let mut transport =
            ChildTransport::spawn(&launch(&dir, "sh", &["-c", script]), sink).expect("spawn sh");
        assert!(
            matches!(next(&events), TransportEvent::Malformed(why) if why.contains("Starting"))
        );
        assert_eq!(next(&events), TransportEvent::Message(json!({"ok":1})));
        assert_eq!(next(&events), TransportEvent::Message(json!({"ok":2})));
        assert!(matches!(next(&events), TransportEvent::Closed(_)));
        assert_eq!(transport.close(Duration::from_secs(5)), "exited");
    }

    #[test]
    fn stderr_goes_to_the_log_which_starts_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let launch = launch(&dir, "sh", &["-c", "echo 'E: something broke' >&2; exit 3"]);
        std::fs::create_dir_all(launch.log_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&launch.log_path, "left over from the last run\n").expect("write");

        let (sink, events) = sink();
        let mut transport = ChildTransport::spawn(&launch, sink).expect("spawn sh");
        assert!(matches!(next(&events), TransportEvent::Closed(_)));
        let ended = transport.close(Duration::from_secs(5));
        assert!(ended.contains('3'), "{ended}");
        assert_eq!(
            std::fs::read_to_string(&launch.log_path).expect("log"),
            "E: something broke\n"
        );
    }

    #[test]
    fn the_server_runs_in_the_directory_given_without_removed_variables() {
        let dir = tempfile::tempdir().expect("tempdir");
        // HOME is set wherever tests run; the server must not see it here.
        let script = r#"body="$(pwd -P)|${HOME-unset}"; printf 'Content-Length: %d\r\n\r\n"%s"' $((${#body} + 2)) "$body""#;
        let mut launch = launch(&dir, "sh", &["-c", script]);
        launch.env_remove = vec!["HOME".to_string()];
        let (sink, events) = sink();
        let transport = ChildTransport::spawn(&launch, sink).expect("spawn sh");
        let TransportEvent::Message(Value::String(body)) = next(&events) else {
            panic!("expected one string message");
        };
        let (cwd, secret) = body.split_once('|').expect("cwd|secret");
        assert_eq!(
            std::fs::canonicalize(cwd).expect("cwd"),
            std::fs::canonicalize(dir.path()).expect("dir")
        );
        assert_eq!(secret, "unset");
        drop(transport);
    }

    #[test]
    fn a_missing_program_is_an_error_that_says_what_to_do() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sink, _events) = sink();
        let launch = launch(&dir, "tuicr-no-such-language-server", &[]);
        let Err(message) = ProcessConnector.connect(&launch, sink) else {
            panic!("a missing program must not connect");
        };
        assert!(message.contains("tuicr-no-such-language-server"));
        assert!(message.contains("[lsp] clangd"));
    }

    #[test]
    fn the_reader_stops_when_nobody_listens() {
        let wire = [encode_frame(b"1"), encode_frame(b"2"), encode_frame(b"3")].concat();
        let (tx, rx) = mpsc::channel();
        let taken = std::sync::atomic::AtomicUsize::new(0);
        read_messages(
            wire.as_slice(),
            Box::new(move |event| {
                let _ = tx.send(event);
                taken.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            }),
        );
        let seen: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            seen,
            vec![
                TransportEvent::Message(json!(1)),
                TransportEvent::Message(json!(2))
            ]
        );
    }
}
