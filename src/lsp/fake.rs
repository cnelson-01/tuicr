//! A scripted language server for tests: a [`Connector`] whose server is a
//! closure. Nothing is spawned.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::protocol;
use super::transport::{Connector, EventSink, Launch, Transport, TransportEvent};

/// What the scripted server does with one request: `Some(result)` answers
/// it, `None` leaves it unanswered.
pub(crate) type Responder = Box<dyn FnMut(&str, &Value) -> Option<Value> + Send>;

struct Shared {
    responder: Responder,
    /// What `initialize` answers under `capabilities`.
    capabilities: Value,
    sent: Vec<Value>,
    launches: Vec<Launch>,
    closes: usize,
    sink: Option<EventSink>,
    connect_error: Option<String>,
    answer_initialize: bool,
    answer_shutdown: bool,
}

/// The test's handle on the scripted server. Clones share it.
#[derive(Clone)]
pub(crate) struct FakeServer {
    shared: Arc<Mutex<Shared>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl FakeServer {
    /// A server that completes the handshake, speaks UTF-8 positions, and
    /// answers every other request through `responder`.
    pub(crate) fn new(
        responder: impl FnMut(&str, &Value) -> Option<Value> + Send + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                responder: Box::new(responder),
                capabilities: json!({ "positionEncoding": "utf-8" }),
                sent: Vec::new(),
                launches: Vec::new(),
                closes: 0,
                sink: None,
                connect_error: None,
                answer_initialize: true,
                answer_shutdown: true,
            })),
        }
    }

    /// A server that answers nothing beyond the handshake.
    pub(crate) fn silent() -> Self {
        Self::new(|_, _| None)
    }

    pub(crate) fn connector(&self) -> Box<dyn Connector> {
        Box::new(FakeConnector {
            shared: Arc::clone(&self.shared),
        })
    }

    pub(crate) fn set_capabilities(&self, capabilities: Value) {
        lock(&self.shared).capabilities = capabilities;
    }

    pub(crate) fn fail_to_connect(&self, error: Option<&str>) {
        lock(&self.shared).connect_error = error.map(str::to_string);
    }

    pub(crate) fn ignore_initialize(&self) {
        lock(&self.shared).answer_initialize = false;
    }

    pub(crate) fn ignore_shutdown(&self) {
        lock(&self.shared).answer_shutdown = false;
    }

    /// Say something to the client unprompted: a notification, a request,
    /// or anything else a server might emit.
    pub(crate) fn push(&self, message: Value) {
        self.deliver(TransportEvent::Message(message));
    }

    pub(crate) fn deliver(&self, event: TransportEvent) {
        if let Some(sink) = lock(&self.shared).sink.as_ref() {
            sink(event);
        }
    }

    /// The server dies: its output closes.
    pub(crate) fn die(&self) {
        self.deliver(TransportEvent::Closed(
            "the server closed its output".into(),
        ));
    }

    /// Everything the client has sent, in order.
    pub(crate) fn sent(&self) -> Vec<Value> {
        lock(&self.shared).sent.clone()
    }

    pub(crate) fn sent_methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|message| message.get("method")?.as_str().map(str::to_string))
            .collect()
    }

    /// The messages sent with `method`, in order.
    pub(crate) fn sent_with(&self, method: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|message| message.get("method").and_then(Value::as_str) == Some(method))
            .collect()
    }

    /// Wait until the client has sent `count` messages matching `matches`.
    pub(crate) fn wait_for(&self, count: usize, matches: impl Fn(&Value) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let found: Vec<Value> = self.sent().into_iter().filter(|m| matches(m)).collect();
            if found.len() >= count {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "the client never sent what the test waits for; it sent {:?}",
                self.sent_methods()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn wait_for_method(&self, method: &str, count: usize) -> Vec<Value> {
        self.wait_for(count, |message| {
            message.get("method").and_then(Value::as_str) == Some(method)
        })
    }

    pub(crate) fn launches(&self) -> Vec<Launch> {
        lock(&self.shared).launches.clone()
    }

    /// How many transports have been closed.
    pub(crate) fn closes(&self) -> usize {
        lock(&self.shared).closes
    }
}

struct FakeConnector {
    shared: Arc<Mutex<Shared>>,
}

impl Connector for FakeConnector {
    fn connect(&mut self, launch: &Launch, sink: EventSink) -> Result<Box<dyn Transport>, String> {
        let mut shared = lock(&self.shared);
        shared.launches.push(launch.clone());
        if let Some(error) = &shared.connect_error {
            return Err(error.clone());
        }
        shared.sink = Some(sink);
        Ok(Box::new(FakeTransport {
            shared: Arc::clone(&self.shared),
            closed: false,
        }))
    }
}

struct FakeTransport {
    shared: Arc<Mutex<Shared>>,
    closed: bool,
}

impl Transport for FakeTransport {
    fn send(&mut self, message: &Value) -> io::Result<()> {
        if self.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
        }
        let mut shared = lock(&self.shared);
        shared.sent.push(message.clone());
        let (Some(id), Some(method)) = (
            message.get("id").cloned(),
            message.get("method").and_then(Value::as_str),
        ) else {
            return Ok(());
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => shared.answer_initialize.then(|| {
                json!({
                    "capabilities": shared.capabilities,
                    "serverInfo": { "name": "fake", "version": "fake version 1.0" },
                })
            }),
            "shutdown" => shared.answer_shutdown.then_some(Value::Null),
            other => (shared.responder)(other, &params),
        };
        if let (Some(result), Some(sink)) = (result, shared.sink.as_ref()) {
            // An `{"error": ...}` result from the responder is sent as a
            // JSON-RPC error, so tests can script refusals.
            let reply = match result
                .get("error")
                .filter(|_| result.get("fake_error").is_some())
            {
                Some(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
                None => protocol::response_ok(id, result),
            };
            sink(TransportEvent::Message(reply));
        }
        Ok(())
    }

    fn pid(&self) -> Option<u32> {
        None
    }

    fn close(&mut self, _grace: Duration) -> String {
        if !self.closed {
            self.closed = true;
            let mut shared = lock(&self.shared);
            shared.closes += 1;
            shared.sink = None;
        }
        "exited".to_string()
    }
}

/// A responder result that the fake sends back as a JSON-RPC error.
pub(crate) fn rpc_error(code: i64, message: &str) -> Value {
    json!({ "fake_error": true, "error": { "code": code, "message": message } })
}
