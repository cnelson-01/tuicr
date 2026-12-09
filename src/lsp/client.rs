//! The language client: one server, owned by a worker thread, driven from
//! the main thread without ever waiting on it.
//!
//! [`LspClient::request`] hands a query to the worker and returns an id at
//! once. Answers come back as [`Event`]s, taken with
//! [`LspClient::try_recv`] from the main loop. The worker starts the
//! server on the first request (finding the compile database first),
//! keeps the server's open documents in step with the text each request
//! carries, answers what the server asks, and times requests out.
//!
//! Building a client starts nothing: no thread, no process, no file. That
//! happens on the first request, [`LspClient::start`] or
//! [`LspClient::restart`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::compile_db::{self, Discovery};
use super::protocol::{
    self, BACKGROUND_INDEX_TOKEN, Hover, Incoming, PositionEncoding, ProgressKind, Range, RpcError,
};
use super::server::{ServerSpec, clangd_spec, resolve_command};
use super::state::{StateDir, canonical_root, default_base_dir};
use super::symbol;
use super::transport::{Connector, EventSink, Launch, ProcessConnector, Transport, TransportEvent};
use super::uri::{path_to_uri, uri_to_path};
use crate::config::LspConfig;

/// How long a request may go unanswered before it fails.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

/// How long a stopping server gets to answer `shutdown`.
const SHUTDOWN_REPLY_WAIT: Duration = Duration::from_millis(500);

/// How long a server gets to exit after `exit` before it is killed.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// Documents kept open on the server. Each holds a parsed preamble in the
/// server's memory, so the least recently used one is closed past this.
pub const MAX_OPEN_DOCUMENTS: usize = 8;

/// Result files larger than this are listed without their line text.
const MAX_RESULT_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Bytes of a source line kept in a [`Hit`].
const MAX_HIT_TEXT: usize = 400;

/// Problems remembered for the status view.
const MAX_NOTES: usize = 12;

/// Identifies one request made through [`LspClient::request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

/// A place in a document, as the diff knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPosition {
    /// Absolute path of the file.
    pub path: PathBuf,
    /// The whole text of the revision under review. The server is given
    /// exactly this, so the position is in its terms.
    pub text: Arc<str>,
    /// Line, counted from one.
    pub line: u32,
    /// Byte offset of the symbol within that line of `text` (see
    /// [`symbol::locate`]).
    pub byte_offset: usize,
}

/// What to ask the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Definition(DocumentPosition),
    /// Every use of the symbol, its declaration included.
    References(DocumentPosition),
    Hover(DocumentPosition),
    /// Symbols by name across the project. With `exact`, only those named
    /// exactly `name` are returned.
    WorkspaceSymbol {
        name: String,
        exact: bool,
    },
}

impl Query {
    pub fn kind(&self) -> QueryKind {
        match self {
            Query::Definition(_) => QueryKind::Definition,
            Query::References(_) => QueryKind::References,
            Query::Hover(_) => QueryKind::Hover,
            Query::WorkspaceSymbol { .. } => QueryKind::WorkspaceSymbol,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    Definition,
    References,
    Hover,
    WorkspaceSymbol,
}

/// The name and kind of a symbol a [`Hit`] stands for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SymbolLabel {
    pub name: String,
    /// The protocol's `SymbolKind` in words (`function`, `class`).
    pub kind: &'static str,
}

/// One location in an answer, ready to list: where it is and what the
/// line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Absolute path.
    pub path: PathBuf,
    /// The path from the worktree root, when the file is inside it.
    pub rel_path: Option<PathBuf>,
    /// Line, counted from one.
    pub line: u32,
    /// Column, counted from one, in bytes (as `rg --column` counts).
    pub column: u32,
    /// The source line, or empty when the file could not be read.
    pub text: String,
    /// The enclosing function of a reference or scope of a symbol, when
    /// the server names it.
    pub container: Option<String>,
    /// Set on workspace symbol results.
    pub symbol: Option<SymbolLabel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryResult {
    /// Definition, references and workspace symbols.
    Locations(Vec<Hit>),
    /// `None` when the server has nothing to say about the position.
    Hover(Option<Hover>),
}

/// Why a request produced no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The server did not answer in time.
    Timeout,
    /// The server could not be started.
    Unavailable(String),
    /// The server exited before answering.
    ServerGone(String),
    /// The server answered with an error.
    Server { code: i64, message: String },
    /// The request could not be put to the server.
    Invalid(String),
    /// The client stopped or restarted the server, or the request was
    /// cancelled.
    Cancelled,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequestError::Timeout => f.write_str("the language server did not answer in time"),
            RequestError::Unavailable(why) | RequestError::ServerGone(why) => f.write_str(why),
            RequestError::Server { message, .. } => write!(f, "language server: {message}"),
            RequestError::Invalid(why) => f.write_str(why),
            RequestError::Cancelled => f.write_str("cancelled"),
        }
    }
}

/// Whether the server is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    /// Not running. It starts on the next request.
    Off,
    /// Started, not yet answering.
    Starting,
    Ready,
    /// It could not be started, or it died. The next request tries again.
    Failed(String),
}

/// How far the server's background index has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IndexState {
    /// No index: the server is off, or it has no compile database.
    #[default]
    None,
    /// Background indexing is switched off.
    Disabled,
    /// There is a compile database and the server has not reported on its
    /// index yet.
    Pending,
    /// `total` is zero until the server says how many files there are.
    Building {
        done: u32,
        total: u32,
    },
    Ready,
}

impl IndexState {
    pub fn is_building(self) -> bool {
        matches!(self, IndexState::Pending | IndexState::Building { .. })
    }

    pub fn describe(self) -> String {
        match self {
            IndexState::None => "no index".to_string(),
            IndexState::Disabled => "index off".to_string(),
            IndexState::Pending => "index not built yet".to_string(),
            IndexState::Building { total: 0, .. } => "index building".to_string(),
            IndexState::Building { done, total } => format!("index building {done}/{total}"),
            IndexState::Ready => "index ready".to_string(),
        }
    }
}

/// What the worker tells the main thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The server changed state. [`LspClient::status`] has the details.
    State(ServerState),
    /// The background index moved.
    Index(IndexState),
    /// A request was answered.
    Reply {
        id: RequestId,
        kind: QueryKind,
        result: QueryResult,
        /// The index as it was when the answer arrived.
        index: IndexState,
        /// Why the answer may be short of complete, in words for the
        /// message bar (`index building 3/6, results may be incomplete`).
        caveat: Option<String>,
    },
    /// A request failed.
    Failed {
        id: RequestId,
        kind: QueryKind,
        error: RequestError,
    },
}

/// Everything the status view shows, as of the last change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The server's short name (`clangd`).
    pub server: String,
    pub state: ServerState,
    pub index: IndexState,
    /// The configured command.
    pub command: String,
    /// Where the command was found, once the server has been started.
    pub resolved_command: Option<PathBuf>,
    /// The server's own name and version, once it has answered.
    pub version: Option<String>,
    pub pid: Option<u32>,
    pub encoding: Option<PositionEncoding>,
    pub state_dir: PathBuf,
    pub log_path: PathBuf,
    /// The compile database search, once it has run.
    pub database: Option<Discovery>,
    /// Recent problems: skipped messages, ignored arguments.
    pub notes: Vec<String>,
}

impl Status {
    /// One line: `clangd: ready, index building 3/6`.
    pub fn headline(&self) -> String {
        let state = match &self.state {
            ServerState::Off => "off (starts on first use)".to_string(),
            ServerState::Starting => "starting".to_string(),
            ServerState::Ready => match self.index {
                IndexState::None => "ready".to_string(),
                index => format!("ready, {}", index.describe()),
            },
            ServerState::Failed(why) => format!("failed: {why}"),
        };
        format!("{}: {state}", self.server)
    }

    /// The full status, a line per fact: state, the server binary, the
    /// compile database and how it was found (or how to get one), and
    /// where the state lives.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![self.headline()];

        let mut server = match &self.resolved_command {
            Some(path) => path.display().to_string(),
            None => self.command.clone(),
        };
        if let Some(version) = &self.version {
            server.push_str(&format!(" ({version})"));
        }
        if let Some(pid) = self.pid {
            server.push_str(&format!(", pid {pid}"));
        }
        lines.push(format!("server: {server}"));

        match &self.database {
            None => lines.push("compile database: not looked for yet".to_string()),
            Some(discovery) => {
                lines.push(format!("compile database: {}", discovery.describe()));
                for rejected in &discovery.rejected {
                    lines.push(format!(
                        "  skipped {}: {}",
                        rejected.path.display(),
                        rejected.reason
                    ));
                }
                if discovery.truncated {
                    lines.push("  the search stopped early: too many directories".to_string());
                }
            }
        }
        lines.push(format!("state: {}", self.state_dir.display()));
        lines.push(format!("log: {}", self.log_path.display()));
        for note in &self.notes {
            lines.push(format!("note: {note}"));
        }
        lines
    }
}

/// What a client needs to run one server for one worktree.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The worktree root with symlinks resolved: the root of every path
    /// the server is told. Not its working directory, which is
    /// [`StateDir::run_dir`].
    pub root: PathBuf,
    /// The root as the caller spelled it. Paths under either spelling are
    /// understood.
    pub given_root: PathBuf,
    pub state: StateDir,
    pub spec: ServerSpec,
    /// `[lsp] compile_commands`.
    pub compile_commands: Option<String>,
    pub request_timeout: Duration,
}

impl ClientConfig {
    /// clangd for the worktree at `root`, keeping its state under
    /// `state_base`. Reads nothing but the root's real path.
    pub fn clangd(root: &Path, state_base: &Path, config: &LspConfig) -> Self {
        let canonical = canonical_root(root);
        let state = StateDir::new(state_base, &canonical);
        Self {
            spec: clangd_spec(config, &state),
            root: canonical,
            given_root: root.to_path_buf(),
            state,
            compile_commands: config.compile_commands.clone(),
            request_timeout: REQUEST_TIMEOUT,
        }
    }

    /// [`ClientConfig::clangd`] under the default state directory
    /// (`TUICR_LSP_STATE_DIR`, else the user's cache directory). `None`
    /// when the platform offers no cache directory.
    pub fn clangd_default(root: &Path, config: &LspConfig) -> Option<Self> {
        default_base_dir().map(|base| Self::clangd(root, &base, config))
    }
}

enum Command {
    Request(Queued),
    Cancel(RequestId),
    Start,
    Restart,
    Stop,
    Quit,
}

enum Input {
    Command(Command),
    Transport {
        generation: u64,
        event: TransportEvent,
    },
}

struct WorkerHandle {
    inputs: Sender<Input>,
    thread: JoinHandle<()>,
}

/// A language server for one worktree. See the module documentation.
pub struct LspClient {
    config: ClientConfig,
    connector: Option<Box<dyn Connector>>,
    status: Arc<Mutex<Status>>,
    events_tx: Sender<Event>,
    events_rx: Receiver<Event>,
    worker: Option<WorkerHandle>,
    next_id: u64,
    /// Requests whose answer the caller still wants.
    in_flight: HashMap<RequestId, QueryKind>,
}

impl LspClient {
    /// A client that will run the configured server as a child process.
    /// Nothing is started.
    pub fn new(config: ClientConfig) -> Self {
        Self::with_connector(config, Box::new(ProcessConnector))
    }

    /// A client over another way of reaching a server. Tests pass a
    /// scripted one.
    pub fn with_connector(config: ClientConfig, connector: Box<dyn Connector>) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let status = Status {
            server: config.spec.name.clone(),
            state: ServerState::Off,
            index: IndexState::None,
            command: config.spec.command.clone(),
            resolved_command: None,
            version: None,
            pid: None,
            encoding: None,
            state_dir: config.state.dir().to_path_buf(),
            log_path: config.state.server_log(),
            database: None,
            notes: config.spec.warnings.clone(),
        };
        Self {
            config,
            connector: Some(connector),
            status: Arc::new(Mutex::new(status)),
            events_tx,
            events_rx,
            worker: None,
            next_id: 0,
            in_flight: HashMap::new(),
        }
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// Whether anything has been started yet.
    pub fn has_started(&self) -> bool {
        self.worker.is_some()
    }

    /// Ask the server something. Returns at once; the answer arrives as an
    /// [`Event::Reply`] or [`Event::Failed`] carrying the returned id. The
    /// server is started first when it is not running.
    pub fn request(&mut self, query: Query) -> RequestId {
        self.next_id += 1;
        let id = RequestId(self.next_id);
        let kind = query.kind();
        let queued = Queued {
            id,
            query,
            deadline: Instant::now() + self.config.request_timeout,
        };
        self.in_flight.insert(id, kind);
        if let Err(error) = self.send(Command::Request(queued)) {
            let _ = self.events_tx.send(Event::Failed {
                id,
                kind,
                error: RequestError::Unavailable(error),
            });
        }
        id
    }

    /// [`LspClient::request`], after cancelling every request still in
    /// flight: the newest question is the only one whose answer is wanted.
    pub fn supersede(&mut self, query: Query) -> RequestId {
        self.cancel_all();
        self.request(query)
    }

    /// Forget a request. No event will arrive for it.
    pub fn cancel(&mut self, id: RequestId) {
        if self.in_flight.remove(&id).is_some() && self.worker.is_some() {
            let _ = self.send(Command::Cancel(id));
        }
    }

    pub fn cancel_all(&mut self) {
        let ids: Vec<RequestId> = self.in_flight.keys().copied().collect();
        for id in ids {
            self.cancel(id);
        }
    }

    /// Start the server now instead of on the first request.
    pub fn start(&mut self) {
        if let Err(error) = self.send(Command::Start) {
            self.report_worker_failure(error);
        }
    }

    /// Stop the server if it runs, and start it again. The compile
    /// database is looked for afresh.
    pub fn restart(&mut self) {
        self.in_flight.clear();
        if let Err(error) = self.send(Command::Restart) {
            self.report_worker_failure(error);
        }
    }

    /// Stop the server. The next request starts a fresh one. Returns at
    /// once; the worker does the stopping.
    pub fn stop(&mut self) {
        self.in_flight.clear();
        if self.worker.is_some() {
            let _ = self.send(Command::Stop);
        }
    }

    /// The next event, if one is waiting. Call it from the main loop until
    /// it returns `None`.
    pub fn try_recv(&mut self) -> Option<Event> {
        loop {
            let event = match self.events_rx.try_recv() {
                Ok(event) => event,
                Err(_) => {
                    // Nothing waiting. If that is because the worker died,
                    // say so once instead of leaving requests open for ever.
                    self.notice_dead_worker();
                    self.events_rx.try_recv().ok()?
                }
            };
            if let Some(event) = self.filter(event) {
                return Some(event);
            }
        }
    }

    /// The next event, waiting up to `timeout` for one. For tools and
    /// tests; the TUI polls with [`LspClient::try_recv`].
    pub fn recv_timeout(&mut self, timeout: Duration) -> Option<Event> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.try_recv() {
                return Some(event);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            // Wake now and then to notice a worker that died.
            match self
                .events_rx
                .recv_timeout(left.min(Duration::from_millis(100)))
            {
                Ok(event) => {
                    if let Some(event) = self.filter(event) {
                        return Some(event);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// The worker only ends when the client says so. If its thread is gone
    /// anyway (it panicked), fail what is open and report the state, so
    /// nothing waits on an answer that cannot come. The server went down
    /// with the thread: the transport closes when it is dropped.
    fn notice_dead_worker(&mut self) {
        if !self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            return;
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.thread.join();
        }
        let why = "the language client stopped unexpectedly".to_string();
        {
            let mut status = lock(&self.status);
            status.state = ServerState::Failed(why.clone());
            status.index = IndexState::None;
            status.pid = None;
        }
        let _ = self
            .events_tx
            .send(Event::State(ServerState::Failed(why.clone())));
        let mut open: Vec<(RequestId, QueryKind)> = self
            .in_flight
            .iter()
            .map(|(id, kind)| (*id, *kind))
            .collect();
        open.sort_by_key(|(id, _)| *id);
        for (id, kind) in open {
            let _ = self.events_tx.send(Event::Failed {
                id,
                kind,
                error: RequestError::ServerGone(why.clone()),
            });
        }
    }

    /// Events for requests the caller cancelled are dropped here, so a
    /// cancelled request is never heard from again.
    fn filter(&mut self, event: Event) -> Option<Event> {
        match &event {
            Event::Reply { id, .. } | Event::Failed { id, .. } => {
                self.in_flight.remove(id).map(|_| event)
            }
            _ => Some(event),
        }
    }

    /// Whether an answer is still being waited for, or the server is
    /// starting. The UI keeps redrawing its spinner while this holds.
    pub fn is_busy(&self) -> bool {
        !self.in_flight.is_empty() || lock(&self.status).state == ServerState::Starting
    }

    /// A snapshot of the server's state. Never blocks on the server.
    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    fn report_worker_failure(&mut self, error: String) {
        lock(&self.status).state = ServerState::Failed(error.clone());
        let _ = self
            .events_tx
            .send(Event::State(ServerState::Failed(error)));
    }

    /// Hand a command to the worker, starting the worker first.
    fn send(&mut self, command: Command) -> Result<(), String> {
        if self.worker.is_none() {
            let Some(connector) = self.connector.take() else {
                return Err("the language client has shut down".to_string());
            };
            let (inputs, receiver) = mpsc::channel();
            let worker = Worker {
                config: self.config.clone(),
                connector,
                inputs: receiver,
                loopback: inputs.clone(),
                events: self.events_tx.clone(),
                status: Arc::clone(&self.status),
                server: None,
                waiting: Vec::new(),
                deferred: VecDeque::new(),
                generation: 0,
                next_rpc_id: 0,
            };
            let thread = std::thread::Builder::new()
                .name("tuicr-lsp".to_string())
                .spawn(move || worker.run())
                .map_err(|err| format!("could not start the language client thread: {err}"))?;
            self.worker = Some(WorkerHandle { inputs, thread });
        }
        match &self.worker {
            Some(worker) => worker
                .inputs
                .send(Input::Command(command))
                .map_err(|_| "the language client has stopped".to_string()),
            None => Err("the language client has stopped".to_string()),
        }
    }
}

impl LspClient {
    /// Shut the server down without waiting for it to be gone. The worker
    /// finishes the job on its own: `shutdown`, `exit`, then a kill.
    ///
    /// For replacing a client mid-session, where the main thread must not
    /// wait. On quit, drop the client instead: that waits, so the process
    /// does not exit ahead of the server.
    pub fn discard(mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.inputs.send(Input::Command(Command::Quit));
        }
    }
}

impl Drop for LspClient {
    /// Shut the server down and wait for it to be gone: `shutdown` and
    /// `exit` with a short deadline each, then a kill. The wait is bounded
    /// by those deadlines.
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.inputs.send(Input::Command(Command::Quit));
            let _ = worker.thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------

struct Queued {
    id: RequestId,
    query: Query,
    deadline: Instant,
}

struct Pending {
    id: RequestId,
    kind: QueryKind,
    deadline: Instant,
    /// For an exact workspace symbol search: the name to keep.
    exact_name: Option<String>,
}

#[derive(Clone, Copy)]
enum Phase {
    Initializing { rpc_id: u64, deadline: Instant },
    Ready,
}

struct OpenDocument {
    uri: String,
    version: i64,
    text: Arc<str>,
    last_used: u64,
}

struct Server {
    transport: Box<dyn Transport>,
    generation: u64,
    phase: Phase,
    encoding: PositionEncoding,
    pending: HashMap<u64, Pending>,
    open: HashMap<PathBuf, OpenDocument>,
    clock: u64,
    index: IndexState,
    has_database: bool,
}

enum Next {
    Input(Input),
    Deadline,
    Gone,
}

/// A location as the server gave it, before the file is read.
struct RawHit {
    uri: String,
    range: Option<Range>,
    container: Option<String>,
    symbol: Option<SymbolLabel>,
}

struct Worker {
    config: ClientConfig,
    connector: Box<dyn Connector>,
    inputs: Receiver<Input>,
    /// Given to each transport's sink, so server messages arrive on the
    /// same channel as commands.
    loopback: Sender<Input>,
    events: Sender<Event>,
    status: Arc<Mutex<Status>>,
    server: Option<Server>,
    /// Requests made while the server is still initializing.
    waiting: Vec<Queued>,
    /// Commands that arrived while the worker was waiting on a shutdown.
    deferred: VecDeque<Input>,
    generation: u64,
    next_rpc_id: u64,
}

impl Worker {
    fn run(mut self) {
        loop {
            match self.next_input() {
                Next::Gone | Next::Input(Input::Command(Command::Quit)) => break,
                Next::Deadline => self.expire(Instant::now()),
                Next::Input(Input::Command(command)) => self.handle_command(command),
                Next::Input(Input::Transport { generation, event }) => {
                    self.handle_transport(generation, event);
                }
            }
        }
        self.stop_server();
    }

    fn next_input(&mut self) -> Next {
        if let Some(input) = self.deferred.pop_front() {
            return Next::Input(input);
        }
        let Some(deadline) = self.earliest_deadline() else {
            return self.inputs.recv().map_or(Next::Gone, Next::Input);
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return Next::Deadline;
        }
        match self.inputs.recv_timeout(wait) {
            Ok(input) => Next::Input(input),
            Err(RecvTimeoutError::Timeout) => Next::Deadline,
            Err(RecvTimeoutError::Disconnected) => Next::Gone,
        }
    }

    fn earliest_deadline(&self) -> Option<Instant> {
        let server = self.server.as_ref()?;
        let init = match server.phase {
            Phase::Initializing { deadline, .. } => Some(deadline),
            Phase::Ready => None,
        };
        server
            .pending
            .values()
            .map(|pending| pending.deadline)
            .chain(self.waiting.iter().map(|queued| queued.deadline))
            .chain(init)
            .min()
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn fail(&self, id: RequestId, kind: QueryKind, error: RequestError) {
        self.emit(Event::Failed { id, kind, error });
    }

    fn update_status(&self, change: impl FnOnce(&mut Status)) {
        change(&mut lock(&self.status));
    }

    fn note(&self, text: String) {
        self.update_status(|status| {
            status.notes.push(text);
            if status.notes.len() > MAX_NOTES {
                let extra = status.notes.len() - MAX_NOTES;
                status.notes.drain(..extra);
            }
        });
    }

    fn set_state(&self, state: ServerState) {
        self.update_status(|status| status.state = state.clone());
        self.emit(Event::State(state));
    }

    fn set_index(&mut self, index: IndexState) {
        let Some(server) = self.server.as_mut() else {
            return;
        };
        if server.index == index {
            return;
        }
        server.index = index;
        self.update_status(|status| status.index = index);
        self.emit(Event::Index(index));
    }

    fn rpc_id(&mut self) -> u64 {
        self.next_rpc_id += 1;
        self.next_rpc_id
    }

    // -- commands ----------------------------------------------------------

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Request(queued) => self.submit(queued),
            Command::Cancel(id) => self.cancel(id),
            Command::Start => {
                if self.server.is_none() {
                    self.start_server();
                }
            }
            Command::Restart => {
                self.stop_server();
                self.start_server();
            }
            Command::Stop => self.stop_server(),
            Command::Quit => {}
        }
    }

    fn submit(&mut self, queued: Queued) {
        if self.server.is_none() {
            self.start_server();
        }
        match self.server.as_ref().map(|server| server.phase) {
            Some(Phase::Ready) => self.dispatch(queued),
            Some(Phase::Initializing { .. }) => self.waiting.push(queued),
            None => {
                let why = match &lock(&self.status).state {
                    ServerState::Failed(why) => why.clone(),
                    _ => "the language server is not running".to_string(),
                };
                self.fail(
                    queued.id,
                    queued.query.kind(),
                    RequestError::Unavailable(why),
                );
            }
        }
    }

    fn cancel(&mut self, id: RequestId) {
        self.waiting.retain(|queued| queued.id != id);
        let Some(server) = self.server.as_mut() else {
            return;
        };
        let rpc_ids: Vec<u64> = server
            .pending
            .iter()
            .filter(|(_, pending)| pending.id == id)
            .map(|(rpc_id, _)| *rpc_id)
            .collect();
        for rpc_id in rpc_ids {
            server.pending.remove(&rpc_id);
            let _ = server.transport.send(&protocol::notification(
                "$/cancelRequest",
                json!({ "id": rpc_id }),
            ));
        }
    }

    // -- starting and stopping ---------------------------------------------

    /// Find the compile database, link it into the state directory, start
    /// the server and send `initialize`. On failure the state is `Failed`
    /// and there is no server.
    fn start_server(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        self.update_status(|status| {
            status.index = IndexState::None;
            status.pid = None;
            status.version = None;
            status.encoding = None;
        });
        self.set_state(ServerState::Starting);

        let state = self.config.state.clone();
        if state.is_inside(&self.config.root) {
            return self.fail_start(format!(
                "the state directory {} is inside the repository; point TUICR_LSP_STATE_DIR \
                 somewhere else",
                state.dir().display()
            ));
        }
        if let Err(err) = state.ensure() {
            return self.fail_start(format!(
                "cannot create the state directory {}: {err}",
                state.dir().display()
            ));
        }

        let discovery = compile_db::discover(
            &self.config.root,
            &state,
            self.config.compile_commands.as_deref(),
        );
        let mut has_database = discovery.chosen.is_some();
        if let Err(err) = compile_db::install_database(&state, discovery.chosen.as_ref()) {
            self.note(format!("could not link the compile database: {err}"));
            has_database = false;
        }
        let resolved = resolve_command(&self.config.spec.command);
        self.update_status(|status| {
            status.database = Some(discovery);
            status.resolved_command = resolved;
        });

        let launch = Launch {
            program: self.config.spec.command.clone(),
            args: self.config.spec.args.clone(),
            // Not the worktree: a relative output path in a compiler
            // option the server is handed must not land in the repository.
            cwd: state.run_dir(),
            log_path: state.server_log(),
            env_remove: self.config.spec.env_remove.clone(),
        };
        let loopback = self.loopback.clone();
        let sink: EventSink = Box::new(move |event| {
            loopback
                .send(Input::Transport { generation, event })
                .is_ok()
        });
        let mut transport = match self.connector.connect(&launch, sink) {
            Ok(transport) => transport,
            Err(why) => return self.fail_start(why),
        };

        let rpc_id = self.rpc_id();
        let root_uri = path_to_uri(&self.config.root);
        let initialize = protocol::request(
            rpc_id,
            "initialize",
            protocol::initialize_params(root_uri.as_deref(), std::process::id()),
        );
        if let Err(err) = transport.send(&initialize) {
            let how = transport.close(Duration::ZERO);
            return self.fail_start(format!(
                "{} {how} before it could be spoken to: {err}",
                self.config.spec.name
            ));
        }
        let pid = transport.pid();
        self.update_status(|status| status.pid = pid);
        self.server = Some(Server {
            transport,
            generation,
            phase: Phase::Initializing {
                rpc_id,
                deadline: Instant::now() + self.config.request_timeout,
            },
            encoding: PositionEncoding::Utf16,
            pending: HashMap::new(),
            open: HashMap::new(),
            clock: 0,
            index: IndexState::None,
            has_database,
        });
    }

    /// Record that the server is not available and fail whoever waits.
    fn fail_start(&mut self, why: String) {
        for queued in std::mem::take(&mut self.waiting) {
            self.fail(
                queued.id,
                queued.query.kind(),
                RequestError::Unavailable(why.clone()),
            );
        }
        self.update_status(|status| {
            status.pid = None;
            status.index = IndexState::None;
        });
        self.set_state(ServerState::Failed(why));
    }

    /// The server answered `initialize`.
    fn initialized(&mut self, outcome: Result<Value, RpcError>) {
        let result = match outcome {
            Ok(result) => result,
            Err(err) => {
                let name = self.config.spec.name.clone();
                return self
                    .abandon_server(|_| format!("{name} refused to initialize: {err}"), false);
            }
        };
        let background_index = self.config.spec.background_index;
        let Some(server) = self.server.as_mut() else {
            return;
        };
        server.encoding = PositionEncoding::from_initialize_result(&result);
        server.phase = Phase::Ready;
        server.index = if !background_index {
            IndexState::Disabled
        } else if server.has_database {
            IndexState::Pending
        } else {
            IndexState::None
        };
        let _ = server
            .transport
            .send(&protocol::notification("initialized", json!({})));
        // Set the index going now instead of at the first document: see
        // `ServerSpec::index_primer`.
        if server.index == IndexState::Pending
            && let Some(primer) = self.config.spec.index_primer
        {
            let path = self.config.root.join(primer);
            if let (Some(uri), Some(language)) =
                (path_to_uri(&path), (self.config.spec.language_id)(&path))
            {
                let _ = server.transport.send(&protocol::notification(
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri, "languageId": language, "version": 1, "text": "",
                        }
                    }),
                ));
                let _ = server.transport.send(&protocol::notification(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": uri } }),
                ));
            }
        }

        let (encoding, index) = (server.encoding, server.index);
        let version = result.get("serverInfo").map(|info| {
            let text = |key: &str| info.get(key).and_then(Value::as_str).unwrap_or("").trim();
            let version = text("version");
            // clangd's version already starts with its name.
            let joined = if version.contains(text("name")) {
                version.to_string()
            } else {
                format!("{} {version}", text("name"))
            };
            clip_text(joined.trim(), 100)
        });
        self.update_status(|status| {
            status.encoding = Some(encoding);
            status.index = index;
            status.version = version.filter(|v| !v.is_empty());
        });
        // The index first, so whoever waits for `Ready` already knows
        // whether one is coming.
        if index != IndexState::None {
            self.emit(Event::Index(index));
        }
        self.set_state(ServerState::Ready);

        for queued in std::mem::take(&mut self.waiting) {
            self.dispatch(queued);
        }
    }

    /// Drop a server that failed or died: close it, fail everything that
    /// waits on it, and leave the state `Failed`. `why` is given how the
    /// process ended. `gone` says whether it had been working (requests
    /// then fail as `ServerGone`).
    fn abandon_server(&mut self, why: impl FnOnce(&str) -> String, gone: bool) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        let how = server.transport.close(EXIT_GRACE);
        let mut reason = why(&how);
        if let Some(tail) = log_tail(&self.config.state.server_log()) {
            reason.push_str(&format!(" ({tail})"));
        }
        let error = |reason: &str| {
            if gone {
                RequestError::ServerGone(reason.to_string())
            } else {
                RequestError::Unavailable(reason.to_string())
            }
        };
        for (_, pending) in server.pending.drain() {
            self.fail(pending.id, pending.kind, error(&reason));
        }
        for queued in std::mem::take(&mut self.waiting) {
            self.fail(queued.id, queued.query.kind(), error(&reason));
        }
        self.update_status(|status| {
            status.pid = None;
            status.index = IndexState::None;
        });
        self.set_state(ServerState::Failed(reason));
    }

    /// Stop the server in an orderly way: `shutdown`, a short wait for the
    /// answer, `exit`, a short wait for the process, then a kill. Requests
    /// still open are cancelled.
    fn stop_server(&mut self) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        for (_, pending) in server.pending.drain() {
            self.fail(pending.id, pending.kind, RequestError::Cancelled);
        }
        for queued in std::mem::take(&mut self.waiting) {
            self.fail(queued.id, queued.query.kind(), RequestError::Cancelled);
        }
        if matches!(server.phase, Phase::Ready) {
            let rpc_id = self.rpc_id();
            let shutdown = protocol::request(rpc_id, "shutdown", Value::Null);
            if server.transport.send(&shutdown).is_ok() {
                self.await_response(server.generation, rpc_id, SHUTDOWN_REPLY_WAIT);
                let _ = server
                    .transport
                    .send(&protocol::notification("exit", Value::Null));
            }
        }
        server.transport.close(EXIT_GRACE);
        self.update_status(|status| {
            status.pid = None;
            status.index = IndexState::None;
        });
        self.set_state(ServerState::Off);
    }

    /// Wait for the answer to `rpc_id` from the server of `generation`.
    /// Commands that arrive meanwhile are kept for later; anything else
    /// the stopping server says is dropped.
    fn await_response(&mut self, generation: u64, rpc_id: u64, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inputs.recv_timeout(left) {
                Ok(Input::Transport {
                    generation: from,
                    event,
                }) if from == generation => match event {
                    TransportEvent::Message(message) => {
                        if let Ok(Incoming::Response { id, .. }) = protocol::classify(message)
                            && id.as_u64() == Some(rpc_id)
                        {
                            return true;
                        }
                    }
                    TransportEvent::Closed(_) => return false,
                    TransportEvent::Malformed(_) => {}
                },
                Ok(Input::Transport { .. }) => {}
                Ok(command @ Input::Command(_)) => self.deferred.push_back(command),
                Err(_) => return false,
            }
        }
    }

    // -- deadlines ---------------------------------------------------------

    fn expire(&mut self, now: Instant) {
        if let Some(Phase::Initializing { deadline, .. }) = self.server.as_ref().map(|s| s.phase)
            && deadline <= now
        {
            let name = self.config.spec.name.clone();
            return self.abandon_server(
                |_| format!("{name} did not answer initialize in time and was stopped"),
                false,
            );
        }

        let (late, kept): (Vec<Queued>, Vec<Queued>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|queued| queued.deadline <= now);
        self.waiting = kept;
        for queued in late {
            self.fail(queued.id, queued.query.kind(), RequestError::Timeout);
        }

        let mut timed_out = Vec::new();
        if let Some(server) = self.server.as_mut() {
            let late: Vec<u64> = server
                .pending
                .iter()
                .filter(|(_, pending)| pending.deadline <= now)
                .map(|(rpc_id, _)| *rpc_id)
                .collect();
            for rpc_id in late {
                if let Some(pending) = server.pending.remove(&rpc_id) {
                    let _ = server.transport.send(&protocol::notification(
                        "$/cancelRequest",
                        json!({ "id": rpc_id }),
                    ));
                    timed_out.push(pending);
                }
            }
        }
        for pending in timed_out {
            self.fail(pending.id, pending.kind, RequestError::Timeout);
        }
    }

    // -- from the server ---------------------------------------------------

    fn handle_transport(&mut self, generation: u64, event: TransportEvent) {
        if self.server.as_ref().map(|server| server.generation) != Some(generation) {
            // A server that has already been replaced.
            return;
        }
        match event {
            TransportEvent::Message(message) => match protocol::classify(message) {
                Ok(incoming) => self.handle_incoming(incoming),
                Err(why) => self.note(format!("skipped a message: {why}")),
            },
            TransportEvent::Malformed(why) => self.note(format!("skipped server output: {why}")),
            TransportEvent::Closed(_) => {
                let name = self.config.spec.name.clone();
                self.abandon_server(|how| format!("{name} {how}"), true);
            }
        }
    }

    fn handle_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Response { id, outcome } => {
                let Some(rpc_id) = id.as_u64() else {
                    return self.note(format!("skipped an answer to a request never made: {id}"));
                };
                let Some(server) = self.server.as_mut() else {
                    return;
                };
                if let Phase::Initializing { rpc_id: init, .. } = server.phase
                    && init == rpc_id
                {
                    return self.initialized(outcome);
                }
                // Not found: cancelled or timed out, and answered anyway.
                if let Some(pending) = server.pending.remove(&rpc_id) {
                    self.answered(pending, outcome);
                }
            }
            Incoming::Request { id, method, params } => {
                if let Some(server) = self.server.as_mut() {
                    let answer = protocol::answer_server_request(id, &method, &params);
                    let _ = server.transport.send(&answer);
                }
            }
            Incoming::Notification { method, params } => {
                if method == "$/progress" {
                    self.progress(&params);
                }
            }
        }
    }

    fn progress(&mut self, params: &Value) {
        let Some(progress) = protocol::parse_progress(params) else {
            return;
        };
        if progress.token != BACKGROUND_INDEX_TOKEN {
            return;
        }
        let current = self.server.as_ref().map(|server| server.index);
        let index = match progress.kind {
            ProgressKind::Begin => IndexState::Building { done: 0, total: 0 },
            ProgressKind::End => IndexState::Ready,
            ProgressKind::Report => {
                match progress
                    .message
                    .as_deref()
                    .and_then(protocol::parse_fraction)
                {
                    Some((done, total)) => IndexState::Building { done, total },
                    None => match current {
                        Some(building @ IndexState::Building { .. }) => building,
                        _ => IndexState::Building { done: 0, total: 0 },
                    },
                }
            }
        };
        self.set_index(index);
    }

    fn answered(&mut self, pending: Pending, outcome: Result<Value, RpcError>) {
        let value = match outcome {
            Ok(value) => value,
            Err(err) => {
                return self.fail(
                    pending.id,
                    pending.kind,
                    RequestError::Server {
                        code: err.code,
                        message: err.message,
                    },
                );
            }
        };
        let Some(server) = self.server.as_ref() else {
            return;
        };
        let result = match pending.kind {
            QueryKind::Hover => QueryResult::Hover(protocol::parse_hover(&value)),
            QueryKind::Definition | QueryKind::References => {
                let raw = protocol::parse_locations(&value)
                    .into_iter()
                    .map(|location| RawHit {
                        uri: location.uri,
                        range: Some(location.range),
                        container: location.container_name.filter(|name| !name.is_empty()),
                        symbol: None,
                    })
                    .collect();
                QueryResult::Locations(self.resolve_hits(server, raw))
            }
            QueryKind::WorkspaceSymbol => {
                let raw = protocol::parse_symbols(&value)
                    .into_iter()
                    .filter(|info| {
                        pending
                            .exact_name
                            .as_ref()
                            .is_none_or(|name| &info.name == name)
                    })
                    .map(|info| RawHit {
                        uri: info.uri,
                        range: info.range,
                        container: info.container_name,
                        symbol: Some(SymbolLabel {
                            name: info.name,
                            kind: protocol::symbol_kind_name(info.kind),
                        }),
                    })
                    .collect();
                QueryResult::Locations(self.resolve_hits(server, raw))
            }
        };
        let index = server.index;
        let caveat = match (pending.kind, index) {
            (QueryKind::Hover, _) => None,
            (_, IndexState::Pending | IndexState::Building { .. }) => {
                Some(format!("{}, results may be incomplete", index.describe()))
            }
            (_, IndexState::Disabled) => {
                Some("background index is off, results may be incomplete".to_string())
            }
            (_, IndexState::None) if !server.has_database => {
                Some("no compile database, results cover open files only".to_string())
            }
            _ => None,
        };
        self.emit(Event::Reply {
            id: pending.id,
            kind: pending.kind,
            result,
            index,
            caveat,
        });
    }

    // -- to the server -----------------------------------------------------

    /// Put a request to a ready server: bring its copy of the document up
    /// to date, translate the position, send.
    fn dispatch(&mut self, queued: Queued) {
        let kind = queued.query.kind();
        let rpc_id = self.rpc_id();
        let prepared = self.prepare(&queued.query);
        let Some(server) = self.server.as_mut() else {
            return self.fail(
                queued.id,
                kind,
                RequestError::Unavailable("the language server is not running".to_string()),
            );
        };
        let (method, params, exact_name) = match prepared {
            Ok(prepared) => prepared,
            Err(why) => return self.fail(queued.id, kind, RequestError::Invalid(why)),
        };
        if server
            .transport
            .send(&protocol::request(rpc_id, method, params))
            .is_err()
        {
            // The reader reports the exit and fails the rest.
            let why = format!("{} is gone", self.config.spec.name);
            return self.fail(queued.id, kind, RequestError::ServerGone(why));
        }
        server.pending.insert(
            rpc_id,
            Pending {
                id: queued.id,
                kind,
                deadline: queued.deadline,
                exact_name,
            },
        );
    }

    /// The method and parameters for `query`, after telling the server
    /// about the document it concerns.
    fn prepare(&mut self, query: &Query) -> Result<(&'static str, Value, Option<String>), String> {
        let (method, document) = match query {
            Query::WorkspaceSymbol { name, exact } => {
                return Ok((
                    "workspace/symbol",
                    json!({ "query": name }),
                    exact.then(|| name.clone()),
                ));
            }
            Query::Definition(document) => ("textDocument/definition", document),
            Query::References(document) => ("textDocument/references", document),
            Query::Hover(document) => ("textDocument/hover", document),
        };

        let path = self.server_path(&document.path);
        let Some(language) = (self.config.spec.language_id)(&path) else {
            return Err(format!(
                "{} is not a file {} understands",
                document.path.display(),
                self.config.spec.name
            ));
        };
        let Some(uri) = path_to_uri(&path) else {
            return Err(format!(
                "{} is not an absolute path",
                document.path.display()
            ));
        };
        let Some(line_text) = symbol::line_of(&document.text, document.line) else {
            return Err(format!(
                "line {} is past the end of {}",
                document.line,
                document.path.display()
            ));
        };
        let server = self
            .server
            .as_mut()
            .ok_or_else(|| "the language server is not running".to_string())?;
        let character = server
            .encoding
            .character_for_byte(line_text, document.byte_offset);
        server.sync_document(path, &uri, language, &document.text);

        let mut params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": document.line - 1, "character": character },
        });
        if matches!(query, Query::References(_)) {
            params["context"] = json!({ "includeDeclaration": true });
        }
        Ok((method, params, None))
    }

    /// `path` as the server is told it: under the resolved root, however
    /// the caller spelled the root.
    fn server_path(&self, path: &Path) -> PathBuf {
        if path.starts_with(&self.config.root) {
            return path.to_path_buf();
        }
        match path.strip_prefix(&self.config.given_root) {
            Ok(rest) => self.config.root.join(rest),
            Err(_) => path.to_path_buf(),
        }
    }

    /// `path` from the worktree root, when it is inside the worktree.
    fn rel_path(&self, path: &Path) -> Option<PathBuf> {
        let strip = |candidate: &Path| {
            candidate
                .strip_prefix(&self.config.root)
                .or_else(|_| candidate.strip_prefix(&self.config.given_root))
                .ok()
                .map(Path::to_path_buf)
        };
        strip(path).or_else(|| strip(&std::fs::canonicalize(path).ok()?))
    }

    /// Turn the server's locations into listable hits: read each file
    /// once (the open document's text when the server has one), take the
    /// line, and convert the column to bytes.
    fn resolve_hits(&self, server: &Server, raw: Vec<RawHit>) -> Vec<Hit> {
        struct Source {
            rel_path: Option<PathBuf>,
            text: Option<Arc<str>>,
        }
        let mut sources: HashMap<PathBuf, Source> = HashMap::new();
        let located: Vec<(PathBuf, RawHit)> = raw
            .into_iter()
            .filter_map(|hit| Some((uri_to_path(&hit.uri)?, hit)))
            .collect();
        for (path, _) in &located {
            if sources.contains_key(path) {
                continue;
            }
            let text = match server.open.get(path) {
                Some(document) => Some(Arc::clone(&document.text)),
                None => read_source(path),
            };
            sources.insert(
                path.clone(),
                Source {
                    rel_path: self.rel_path(path),
                    text,
                },
            );
        }
        let lines: HashMap<&Path, Vec<&str>> = sources
            .iter()
            .filter_map(|(path, source)| {
                let text = source.text.as_deref()?;
                Some((path.as_path(), text.split('\n').collect()))
            })
            .collect();

        // The same place twice is one hit, unless two symbols share it.
        let mut seen: HashSet<(PathBuf, u32, u32, Option<SymbolLabel>)> = HashSet::new();
        let mut hits = Vec::with_capacity(located.len());
        for (path, raw) in located {
            let start = raw.range.map(|range| range.start).unwrap_or_default();
            let line_text = lines
                .get(path.as_path())
                .and_then(|lines| lines.get(start.line as usize))
                .map(|line| line.strip_suffix('\r').unwrap_or(line));
            let byte = match line_text {
                Some(line) => server.encoding.byte_for_character(line, start.character),
                None => start.character as usize,
            };
            let line = start.line.saturating_add(1);
            let column = u32::try_from(byte).unwrap_or(u32::MAX).saturating_add(1);
            if !seen.insert((path.clone(), line, column, raw.symbol.clone())) {
                continue;
            }
            hits.push(Hit {
                rel_path: sources.get(&path).and_then(|s| s.rel_path.clone()),
                path,
                line,
                column,
                text: clip_text(line_text.unwrap_or(""), MAX_HIT_TEXT),
                container: raw.container,
                symbol: raw.symbol,
            });
        }
        hits
    }
}

impl Server {
    /// Make the server's copy of `path` equal to `text`: open it, or send
    /// the new text with the next version when it changed. Past
    /// [`MAX_OPEN_DOCUMENTS`] the least recently used document is closed.
    fn sync_document(&mut self, path: PathBuf, uri: &str, language: &str, text: &Arc<str>) {
        self.clock += 1;
        let clock = self.clock;
        if let Some(document) = self.open.get_mut(&path) {
            document.last_used = clock;
            if !Arc::ptr_eq(&document.text, text) && document.text != *text {
                document.version += 1;
                document.text = Arc::clone(text);
                let _ = self.transport.send(&protocol::notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": document.uri, "version": document.version },
                        "contentChanges": [{ "text": &**text }],
                    }),
                ));
            }
            return;
        }

        while self.open.len() >= MAX_OPEN_DOCUMENTS {
            let Some(oldest) = self
                .open
                .iter()
                .min_by_key(|(_, document)| document.last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            if let Some(document) = self.open.remove(&oldest) {
                let _ = self.transport.send(&protocol::notification(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": document.uri } }),
                ));
            }
        }

        let _ = self.transport.send(&protocol::notification(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language,
                    "version": 1,
                    "text": &**text,
                }
            }),
        ));
        self.open.insert(
            path,
            OpenDocument {
                uri: uri.to_string(),
                version: 1,
                text: Arc::clone(text),
                last_used: clock,
            },
        );
    }
}

/// A result file's text, unless it is missing, huge, or not a file.
fn read_source(path: &Path) -> Option<Arc<str>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_RESULT_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(Arc::from(String::from_utf8_lossy(&bytes).as_ref()))
}

/// At most `max` bytes of `text`, cut on a character boundary.
fn clip_text(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// The last line the server wrote to its log, to say why it died.
fn log_tail(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(2048)))
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(clip_text(line.trim(), 200))
}
