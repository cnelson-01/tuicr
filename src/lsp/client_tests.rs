//! The client against a scripted server: handshake, document sync,
//! requests, progress, timeouts and shutdown, with nothing spawned.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::client::*;
use super::fake::{FakeServer, rpc_error};
use super::protocol::PositionEncoding;
use super::state::StateDir;
use super::symbol;
use super::transport::TransportEvent;
use super::uri::path_to_uri;
use crate::config::LspConfig;

const MAIN_CPP: &str =
    "#include \"shape.h\"\n\nint main() {\n\treturn total_area(1, 2) + total_area(3, 4);\n}\n";
const SHAPE_H: &str = "#pragma once\nint total_area(int a, int b);\n";

struct Fixture {
    dir: tempfile::TempDir,
    /// The worktree root, symlinks resolved.
    root: PathBuf,
    config: ClientConfig,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let given = dir.path().join("repo");
    std::fs::create_dir_all(given.join("src")).expect("mkdir");
    std::fs::write(given.join("src/main.cpp"), MAIN_CPP).expect("write");
    std::fs::write(given.join("src/shape.h"), SHAPE_H).expect("write");
    let mut config = ClientConfig::clangd(&given, &dir.path().join("state"), &LspConfig::default());
    config.request_timeout = Duration::from_secs(10);
    Fixture {
        root: config.root.clone(),
        dir,
        config,
    }
}

impl Fixture {
    fn client(&self, server: &FakeServer) -> LspClient {
        LspClient::with_connector(self.config.clone(), server.connector())
    }

    fn uri(&self, rel: &str) -> String {
        path_to_uri(&self.root.join(rel)).expect("uri")
    }

    /// A position on `name` in a file of the fixture, read from disk.
    fn position(&self, rel: &str, line: u32, name: &str) -> DocumentPosition {
        let text = std::fs::read_to_string(self.root.join(rel)).expect("read");
        self.position_in(rel, &text, line, name)
    }

    fn position_in(&self, rel: &str, text: &str, line: u32, name: &str) -> DocumentPosition {
        DocumentPosition {
            path: self.root.join(rel),
            byte_offset: symbol::locate(text, line, name, 0).expect("symbol on line"),
            text: Arc::from(text),
            line,
        }
    }

    fn valid_database(&self, rel: &str) -> PathBuf {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let json = json!([{ "directory": self.root, "command": "c++ -c src/main.cpp", "file": "src/main.cpp" }]);
        std::fs::write(&path, json.to_string()).expect("write db");
        path
    }
}

fn location(uri: &str, line: u32, start: u32, end: u32) -> Value {
    json!({
        "uri": uri,
        "range": {
            "start": { "line": line, "character": start },
            "end": { "line": line, "character": end },
        }
    })
}

fn next_event(client: &mut LspClient) -> Event {
    client
        .recv_timeout(Duration::from_secs(10))
        .expect("an event from the client")
}

/// Events up to and including the one `done` accepts.
fn events_until(client: &mut LspClient, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = next_event(client);
        let finished = done(&event);
        seen.push(event);
        if finished {
            return seen;
        }
    }
}

fn wait_ready(client: &mut LspClient) {
    events_until(client, |event| {
        matches!(event, Event::State(ServerState::Ready))
    });
}

struct Answer {
    result: QueryResult,
    index: IndexState,
    caveat: Option<String>,
}

fn reply(client: &mut LspClient, id: RequestId) -> Answer {
    let mut events = events_until(
        client,
        |event| matches!(event, Event::Reply { id: got, .. } | Event::Failed { id: got, .. } if *got == id),
    );
    match events.pop() {
        Some(Event::Reply {
            result,
            index,
            caveat,
            ..
        }) => Answer {
            result,
            index,
            caveat,
        },
        other => panic!("expected a reply, got {other:?}"),
    }
}

fn hits(client: &mut LspClient, id: RequestId) -> Vec<Hit> {
    match reply(client, id).result {
        QueryResult::Locations(hits) => hits,
        other => panic!("expected locations, got {other:?}"),
    }
}

fn failure(client: &mut LspClient, id: RequestId) -> RequestError {
    let mut events = events_until(
        client,
        |event| matches!(event, Event::Reply { id: got, .. } | Event::Failed { id: got, .. } if *got == id),
    );
    match events.pop() {
        Some(Event::Failed { error, .. }) => error,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn no_more_events(client: &mut LspClient) {
    assert_eq!(client.recv_timeout(Duration::from_millis(150)), None);
}

#[test]
fn building_a_client_starts_nothing() {
    let fx = fixture();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);

    assert!(!client.has_started());
    assert!(!client.is_busy());
    assert_eq!(client.try_recv(), None);
    let status = client.status();
    assert_eq!(status.state, ServerState::Off);
    assert_eq!(status.database, None);
    assert_eq!(status.headline(), "clangd: off (starts on first use)");
    assert!(
        status
            .lines()
            .contains(&"compile database: not looked for yet".to_string())
    );

    // Stopping what never ran, and dropping it, still starts nothing.
    client.stop();
    client.cancel_all();
    assert!(!client.has_started());
    drop(client);
    assert!(server.launches().is_empty());
    assert!(server.sent().is_empty());
    assert!(!fx.dir.path().join("state").exists());
}

#[test]
fn the_first_request_starts_the_server_and_runs_the_handshake() {
    let fx = fixture();
    let shape = fx.uri("src/shape.h");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([location(&shape, 1, 4, 14)])),
        _ => None,
    });
    let mut client = fx.client(&server);

    let id = client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    assert!(client.has_started());
    assert!(client.is_busy());

    let events = events_until(&mut client, |event| matches!(event, Event::Reply { .. }));
    assert_eq!(events[0], Event::State(ServerState::Starting));
    assert_eq!(events[1], Event::State(ServerState::Ready));
    let Event::Reply {
        id: got,
        kind,
        result,
        index,
        caveat,
    } = &events[2]
    else {
        panic!("expected the reply third, got {events:?}");
    };
    assert_eq!((*got, *kind), (id, QueryKind::Definition));
    assert_eq!(*index, IndexState::None);
    assert_eq!(
        caveat.as_deref(),
        Some("no compile database, results cover open files only")
    );
    assert_eq!(
        *result,
        QueryResult::Locations(vec![Hit {
            path: fx.root.join("src/shape.h"),
            rel_path: Some(PathBuf::from("src/shape.h")),
            line: 2,
            column: 5,
            text: "int total_area(int a, int b);".to_string(),
            container: None,
            symbol: None,
        }])
    );
    assert!(!client.is_busy());

    // What went over the wire, in order.
    assert_eq!(
        server.sent_methods(),
        vec![
            "initialize",
            "initialized",
            "textDocument/didOpen",
            "textDocument/definition"
        ]
    );
    let sent = server.sent();
    assert_eq!(
        sent[0]["params"]["rootUri"],
        json!(path_to_uri(&fx.root).expect("root uri"))
    );
    assert_eq!(
        sent[2]["params"]["textDocument"],
        json!({
            "uri": fx.uri("src/main.cpp"),
            "languageId": "cpp",
            "version": 1,
            "text": MAIN_CPP,
        })
    );
    assert_eq!(
        sent[3]["params"],
        json!({
            "textDocument": { "uri": fx.uri("src/main.cpp") },
            "position": { "line": 3, "character": 8 },
        })
    );
    assert!(sent[3]["id"].is_u64());

    // How it was launched: pointed at the state directory, and from a
    // directory inside it. Never from the worktree, where a relative
    // output path in a compiler option would land in the repository.
    let launches = server.launches();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].program, "clangd");
    assert_eq!(launches[0].cwd, fx.config.state.run_dir());
    assert!(!launches[0].cwd.starts_with(&fx.root));
    assert!(launches[0].cwd.is_dir());
    assert!(
        launches[0]
            .args
            .contains(&"--enable-config=false".to_string())
    );
    assert_eq!(launches[0].log_path, fx.config.state.server_log());
    assert_eq!(
        launches[0].args[0],
        format!(
            "--compile-commands-dir={}",
            fx.config.state.cdb_dir().display()
        )
    );
    assert_eq!(launches[0].env_remove, vec!["CLANGD_FLAGS".to_string()]);
    // The directory the server is pointed at exists, and holds no link.
    assert!(fx.config.state.cdb_dir().is_dir());
    assert!(std::fs::symlink_metadata(fx.config.state.cdb_link()).is_err());

    let status = client.status();
    assert_eq!(status.state, ServerState::Ready);
    assert_eq!(status.encoding, Some(PositionEncoding::Utf8));
    assert_eq!(status.version.as_deref(), Some("fake version 1.0"));
    assert_eq!(status.headline(), "clangd: ready");
    let lines = status.lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("compile database: none"))
    );
    assert!(lines.iter().any(|l| l.contains(":lsp cmake")));
    assert!(
        lines.contains(&format!("state: {}", fx.config.state.dir().display())),
        "{lines:?}"
    );
}

#[test]
fn a_path_under_either_spelling_of_the_root_reaches_the_server_resolved() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);
    let mut position = fx.position("src/main.cpp", 4, "total_area");
    // The root as the caller spelled it (on macOS a symlink away from the
    // resolved one).
    position.path = fx.dir.path().join("repo").join("src/main.cpp");
    let id = client.request(Query::Hover(position));
    reply(&mut client, id);
    let opened = server.sent_with("textDocument/didOpen");
    assert_eq!(
        opened[0]["params"]["textDocument"]["uri"],
        json!(fx.uri("src/main.cpp"))
    );
}

#[test]
fn a_document_is_opened_once_and_changed_when_its_text_changes() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);

    let first = fx.position("src/main.cpp", 4, "total_area");
    let id = client.request(Query::Definition(first.clone()));
    reply(&mut client, id);
    // The same text again, as the same allocation and as an equal copy.
    let id = client.request(Query::Hover(first.clone()));
    reply(&mut client, id);
    let copy = fx.position("src/main.cpp", 4, "total_area");
    let id = client.request(Query::References(copy));
    reply(&mut client, id);
    assert_eq!(server.sent_with("textDocument/didOpen").len(), 1);
    assert!(server.sent_with("textDocument/didChange").is_empty());

    // The reviewed revision changed: three lines were added on top.
    let edited = format!("// one\n// two\n// three\n{MAIN_CPP}");
    let id = client.request(Query::Definition(fx.position_in(
        "src/main.cpp",
        &edited,
        7,
        "total_area",
    )));
    reply(&mut client, id);
    let changes = server.sent_with("textDocument/didChange");
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0]["params"],
        json!({
            "textDocument": { "uri": fx.uri("src/main.cpp"), "version": 2 },
            "contentChanges": [{ "text": edited }],
        })
    );
    let definitions = server.sent_with("textDocument/definition");
    assert_eq!(
        definitions[1]["params"]["position"],
        json!({ "line": 6, "character": 8 })
    );

    // And back: another change, version 3.
    let id = client.request(Query::Definition(first));
    reply(&mut client, id);
    let changes = server.sent_with("textDocument/didChange");
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1]["params"]["textDocument"]["version"], json!(3));
    assert_eq!(server.sent_with("textDocument/didOpen").len(), 1);
}

#[test]
fn references_include_the_declaration_and_read_each_line_from_the_right_text() {
    let fx = fixture();
    let (main, shape) = (fx.uri("src/main.cpp"), fx.uri("src/shape.h"));
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!([
            // Line 5 of the buffer the server was given, not of the file.
            { "uri": main, "containerName": "main",
              "range": { "start": { "line": 5, "character": 8 }, "end": { "line": 5, "character": 18 } } },
            { "uri": main, "containerName": "main",
              "range": { "start": { "line": 5, "character": 27 }, "end": { "line": 5, "character": 37 } } },
            // The same place twice is listed once.
            { "uri": main,
              "range": { "start": { "line": 5, "character": 8 }, "end": { "line": 5, "character": 18 } } },
            location(&shape, 1, 4, 14),
            location("file:///no/such/file.cpp", 9, 2, 3),
            location("untitled:Untitled-1", 0, 0, 1),
        ])),
        _ => None,
    });
    let mut client = fx.client(&server);

    // The reviewed text has two more lines on top than the file on disk.
    let edited = format!("// added\n// added\n{MAIN_CPP}");
    let id = client.request(Query::References(fx.position_in(
        "src/main.cpp",
        &edited,
        6,
        "total_area",
    )));
    let found = hits(&mut client, id);

    let sent = server.sent_with("textDocument/references");
    assert_eq!(
        sent[0]["params"]["context"],
        json!({ "includeDeclaration": true })
    );
    assert_eq!(
        sent[0]["params"]["position"],
        json!({ "line": 5, "character": 8 })
    );

    type Row<'a> = (Option<&'a Path>, u32, u32, &'a str, Option<&'a str>);
    let summary: Vec<Row> = found
        .iter()
        .map(|hit| {
            (
                hit.rel_path.as_deref(),
                hit.line,
                hit.column,
                hit.text.as_str(),
                hit.container.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                Some(Path::new("src/main.cpp")),
                6,
                9,
                "\treturn total_area(1, 2) + total_area(3, 4);",
                Some("main")
            ),
            (
                Some(Path::new("src/main.cpp")),
                6,
                28,
                "\treturn total_area(1, 2) + total_area(3, 4);",
                Some("main")
            ),
            (
                Some(Path::new("src/shape.h")),
                2,
                5,
                "int total_area(int a, int b);",
                None
            ),
            // Outside the worktree and unreadable: still listed.
            (None, 10, 3, "", None),
        ]
    );
    assert_eq!(found[3].path, PathBuf::from("/no/such/file.cpp"));
}

#[test]
fn hover_comes_back_parsed_and_without_a_caveat() {
    let fx = fixture();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/hover" => Some(json!({
            "contents": { "kind": "markdown", "value": "### function `total_area`\n```cpp\nint total_area(int a, int b)\n```" }
        })),
        _ => None,
    });
    let mut client = fx.client(&server);
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    let answer = reply(&mut client, id);
    assert_eq!(answer.caveat, None);
    let QueryResult::Hover(Some(hover)) = answer.result else {
        panic!("expected hover text");
    };
    assert_eq!(hover.summary(), "int total_area(int a, int b)");

    // Nothing under the cursor is an answer, not a failure.
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    assert_eq!(reply(&mut client, id).result, QueryResult::Hover(None));
}

#[test]
fn workspace_symbols_can_be_kept_to_the_exact_name() {
    let fx = fixture();
    let shape = fx.uri("src/shape.h");
    let server = FakeServer::new(move |method, params| match method {
        "workspace/symbol" => {
            assert_eq!(params, &json!({ "query": "total_area" }));
            Some(json!([
                { "name": "total_area", "kind": 12, "containerName": "probe",
                  "location": location(&shape, 1, 4, 14) },
                { "name": "total_area_squared", "kind": 12,
                  "location": location(&shape, 0, 0, 1) },
                { "name": "total_area", "kind": 13, "location": { "uri": shape } },
            ]))
        }
        _ => None,
    });
    let mut client = fx.client(&server);

    let id = client.request(Query::WorkspaceSymbol {
        name: "total_area".to_string(),
        exact: true,
    });
    let exact = hits(&mut client, id);
    assert_eq!(exact.len(), 2);
    assert_eq!(
        exact[0].symbol,
        Some(SymbolLabel {
            name: "total_area".to_string(),
            kind: "function",
        })
    );
    assert_eq!(exact[0].container.as_deref(), Some("probe"));
    assert_eq!((exact[0].line, exact[0].column), (2, 5));
    assert_eq!(exact[0].text, "int total_area(int a, int b);");
    // A symbol without a range points at the top of its file.
    assert_eq!((exact[1].line, exact[1].column), (1, 1));
    assert_eq!(exact[1].symbol.as_ref().map(|s| s.kind), Some("variable"));

    let id = client.request(Query::WorkspaceSymbol {
        name: "total_area".to_string(),
        exact: false,
    });
    assert_eq!(hits(&mut client, id).len(), 3);
    // No document is involved, so none was opened.
    assert!(server.sent_with("textDocument/didOpen").is_empty());
}

#[test]
fn a_utf16_server_is_sent_utf16_columns_and_its_answers_come_back_in_bytes() {
    let fx = fixture();
    let text = "void f() {\n\tauto größe = länge(\"😀\") + total_area(1, 2);\n}\n";
    let line = "\tauto größe = länge(\"😀\") + total_area(1, 2);";
    std::fs::write(
        fx.root.join("src/umlaut.h"),
        "/* größe 😀 */ int total_area(int, int);\n",
    )
    .expect("write");
    let header_line = "/* größe 😀 */ int total_area(int, int);";

    let byte = line.find("total_area").expect("symbol");
    let utf16 = PositionEncoding::Utf16.character_for_byte(line, byte);
    assert_ne!(
        utf16 as usize, byte,
        "the line must tell bytes from UTF-16 units"
    );
    let header_byte = header_line.find("total_area").expect("symbol");
    let header_utf16 = PositionEncoding::Utf16.character_for_byte(header_line, header_byte);
    assert_ne!(header_utf16 as usize, header_byte);

    let (main, header) = (fx.uri("src/main.cpp"), fx.uri("src/umlaut.h"));
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!([
            location(&main, 1, utf16, utf16 + 10),
            location(&header, 0, header_utf16, header_utf16 + 10),
        ])),
        _ => None,
    });
    // A server that names no encoding counts in UTF-16.
    server.set_capabilities(json!({}));
    let mut client = fx.client(&server);

    let id = client.request(Query::References(fx.position_in(
        "src/main.cpp",
        text,
        2,
        "total_area",
    )));
    let found = hits(&mut client, id);
    assert_eq!(client.status().encoding, Some(PositionEncoding::Utf16));

    let sent = server.sent_with("textDocument/references");
    assert_eq!(
        sent[0]["params"]["position"],
        json!({ "line": 1, "character": utf16 })
    );
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].line, found[0].column as usize), (2, byte + 1));
    assert_eq!(found[0].text, line);
    assert_eq!(
        (found[1].line, found[1].column as usize),
        (1, header_byte + 1)
    );
    assert_eq!(found[1].text, header_line);
}

#[test]
fn what_the_server_asks_is_answered() {
    let fx = fixture();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    server.push(json!({"jsonrpc":"2.0","id":"p1","method":"window/workDoneProgress/create","params":{"token":"backgroundIndexProgress"}}));
    server.push(json!({"jsonrpc":"2.0","id":17,"method":"workspace/configuration","params":{"items":[{"section":"clangd"},{"section":"x"}]}}));
    server.push(json!({"jsonrpc":"2.0","id":18,"method":"client/registerCapability","params":{"registrations":[]}}));
    server.push(json!({"jsonrpc":"2.0","id":19,"method":"workspace/applyEdit","params":{}}));

    let answers = server.wait_for(4, |message| message.get("method").is_none());
    assert_eq!(answers[0], json!({"jsonrpc":"2.0","id":"p1","result":null}));
    assert_eq!(
        answers[1],
        json!({"jsonrpc":"2.0","id":17,"result":[null,null]})
    );
    assert_eq!(answers[2], json!({"jsonrpc":"2.0","id":18,"result":null}));
    assert_eq!(answers[3]["id"], json!(19));
    assert_eq!(answers[3]["error"]["code"], json!(-32601));
}

#[test]
fn index_progress_is_followed_and_noted_on_results() {
    let fx = fixture();
    fx.valid_database("build/compile_commands.json");
    let shape = fx.uri("src/shape.h");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([location(&shape, 1, 4, 14)])),
        "textDocument/hover" => Some(json!({"contents": "text"})),
        _ => None,
    });
    let mut client = fx.client(&server);
    client.start();
    let events = events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Ready))
    });
    // The index is announced before the server is called ready.
    assert_eq!(
        events,
        vec![
            Event::State(ServerState::Starting),
            Event::Index(IndexState::Pending),
            Event::State(ServerState::Ready),
        ]
    );
    assert_eq!(
        client.status().headline(),
        "clangd: ready, index not built yet"
    );

    let query = || Query::Definition(fx.position("src/main.cpp", 4, "total_area"));
    let id = client.request(query());
    let answer = reply(&mut client, id);
    assert_eq!(answer.index, IndexState::Pending);
    assert_eq!(
        answer.caveat.as_deref(),
        Some("index not built yet, results may be incomplete")
    );

    let progress = |value: Value| json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"backgroundIndexProgress","value":value}});
    server.push(progress(
        json!({"kind":"begin","title":"indexing","percentage":0}),
    ));
    assert_eq!(
        next_event(&mut client),
        Event::Index(IndexState::Building { done: 0, total: 0 })
    );
    server.push(progress(
        json!({"kind":"report","message":"3/6","percentage":50}),
    ));
    assert_eq!(
        next_event(&mut client),
        Event::Index(IndexState::Building { done: 3, total: 6 })
    );
    // A report that says nothing new, and another server's progress, are
    // not events.
    server.push(progress(json!({"kind":"report","percentage":50})));
    server.push(json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"other","value":{"kind":"end"}}}));
    assert_eq!(
        client.status().headline(),
        "clangd: ready, index building 3/6"
    );

    let id = client.request(query());
    let events = events_until(&mut client, |event| matches!(event, Event::Reply { .. }));
    let [
        Event::Reply {
            id: got,
            index,
            caveat,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("expected the reply and nothing before it, got {events:?}");
    };
    assert_eq!(*got, id);
    assert_eq!(*index, IndexState::Building { done: 3, total: 6 });
    assert_eq!(
        caveat.as_deref(),
        Some("index building 3/6, results may be incomplete")
    );
    // Hover does not depend on the index.
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    assert_eq!(reply(&mut client, id).caveat, None);

    server.push(progress(json!({"kind":"end"})));
    assert_eq!(next_event(&mut client), Event::Index(IndexState::Ready));
    let id = client.request(query());
    let answer = reply(&mut client, id);
    assert_eq!(answer.index, IndexState::Ready);
    assert_eq!(answer.caveat, None);
    no_more_events(&mut client);
}

#[test]
fn a_compile_database_is_linked_into_the_state_directory() {
    let fx = fixture();
    let database = fx.valid_database("build/compile_commands.json");
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    let status = client.status();
    let discovery = status.database.clone().expect("searched");
    assert_eq!(
        discovery.chosen.as_ref().map(|db| db.path.clone()),
        Some(database.clone())
    );
    assert!(
        status
            .lines()
            .iter()
            .any(|l| l.contains("build/compile_commands.json")
                && l.contains("found in a build directory")),
        "{:?}",
        status.lines()
    );
    let link = fx.config.state.cdb_link();
    assert_eq!(
        std::fs::read_to_string(&link).expect("through the link"),
        std::fs::read_to_string(&database).expect("database")
    );
    #[cfg(unix)]
    assert_eq!(std::fs::read_link(&link).expect("a symlink"), database);

    // The database goes away; a restart looks again and drops the link.
    std::fs::remove_file(&database).expect("remove");
    client.restart();
    events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Off))
    });
    wait_ready(&mut client);
    assert_eq!(client.status().database.expect("searched").chosen, None);
    assert!(std::fs::symlink_metadata(&link).is_err());
    assert_eq!(server.launches().len(), 2);
}

#[test]
fn a_database_whose_commands_write_files_reaches_the_server_as_a_filtered_copy() {
    let fx = fixture();
    let database = fx.root.join("build/compile_commands.json");
    std::fs::create_dir_all(database.parent().expect("parent")).expect("mkdir");
    let planted = fx.root.join("build/main.frag.json");
    let entry = json!({
        "directory": fx.root,
        "arguments": ["c++", "-MJ", planted, "-c", "src/main.cpp"],
        "file": "src/main.cpp",
    });
    let original = json!([entry]).to_string();
    std::fs::write(&database, &original).expect("write db");

    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    let status = client.status();
    let chosen = status
        .database
        .as_ref()
        .and_then(|found| found.chosen.clone())
        .expect("chosen");
    assert_eq!(
        (chosen.path.clone(), chosen.filtered),
        (database.clone(), 1)
    );
    assert!(
        status
            .lines()
            .iter()
            .any(|line| line.contains("filtered copy: 1 of its commands")),
        "{:?}",
        status.lines()
    );
    // What the server was pointed at is a file of tuicr's own, without
    // the option; the database in the repository is as it was.
    let link = fx.config.state.cdb_link();
    assert!(std::fs::read_link(&link).is_err());
    let copy: Value = serde_json::from_slice(&std::fs::read(&link).expect("copy")).expect("json");
    assert_eq!(
        copy,
        json!([{
            "directory": fx.root,
            "arguments": ["c++", "-c", "src/main.cpp"],
            "file": "src/main.cpp",
        }])
    );
    assert_eq!(
        std::fs::read_to_string(&database).expect("database"),
        original
    );
    assert_eq!(client.status().index, IndexState::Pending);
}

#[test]
fn a_request_that_goes_unanswered_times_out() {
    let mut fx = fixture();
    fx.config.request_timeout = Duration::from_millis(150);
    let server = FakeServer::silent();
    let mut client = fx.client(&server);

    let started = Instant::now();
    let id = client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    assert_eq!(failure(&mut client, id), RequestError::Timeout);
    assert!(started.elapsed() >= Duration::from_millis(150));
    assert!(!client.is_busy());

    // The server is told to stop working on it, and stays up.
    let request = &server.sent_with("textDocument/definition")[0];
    let cancels = server.wait_for_method("$/cancelRequest", 1);
    assert_eq!(cancels[0]["params"]["id"], request["id"]);
    assert_eq!(client.status().state, ServerState::Ready);

    // An answer that comes after all is dropped.
    server.push(json!({"jsonrpc":"2.0","id":request["id"],"result":[]}));
    no_more_events(&mut client);
}

#[test]
fn an_initialize_that_goes_unanswered_fails_the_start() {
    let mut fx = fixture();
    fx.config.request_timeout = Duration::from_millis(150);
    let server = FakeServer::silent();
    server.ignore_initialize();
    let mut client = fx.client(&server);

    let id = client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    let error = failure(&mut client, id);
    // Whichever deadline is seen first, the request does not hang.
    assert!(
        matches!(&error, RequestError::Unavailable(why) if why.contains("initialize"))
            || error == RequestError::Timeout,
        "{error:?}"
    );
    events_until(
        &mut client,
        |event| matches!(event, Event::State(ServerState::Failed(why)) if why.contains("initialize")),
    );
    assert_eq!(server.closes(), 1);
    assert_eq!(server.sent_methods(), vec!["initialize"]);
    assert!(matches!(client.status().state, ServerState::Failed(_)));
}

#[test]
fn a_server_that_cannot_be_started_fails_the_request_and_is_tried_again() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    server.fail_to_connect(Some("clangd was not found"));
    let mut client = fx.client(&server);

    let query = || Query::Hover(fx.position("src/main.cpp", 4, "total_area"));
    let id = client.request(query());
    let events = events_until(&mut client, |event| matches!(event, Event::Failed { .. }));
    assert_eq!(
        events,
        vec![
            Event::State(ServerState::Starting),
            Event::State(ServerState::Failed("clangd was not found".to_string())),
            Event::Failed {
                id,
                kind: QueryKind::Hover,
                error: RequestError::Unavailable("clangd was not found".to_string()),
            },
        ]
    );
    assert_eq!(
        client.status().headline(),
        "clangd: failed: clangd was not found"
    );
    assert!(!client.is_busy());

    // Installed meanwhile: the next request starts it.
    server.fail_to_connect(None);
    let id = client.request(query());
    reply(&mut client, id);
    assert_eq!(server.launches().len(), 2);
    assert_eq!(client.status().state, ServerState::Ready);
}

#[test]
fn a_server_that_dies_fails_what_is_open_and_the_next_request_starts_another() {
    let fx = fixture();
    let answer = Arc::new(AtomicUsize::new(0));
    let answering = Arc::clone(&answer);
    let server =
        FakeServer::new(move |_, _| (answering.load(Ordering::SeqCst) > 0).then_some(Value::Null));
    let mut client = fx.client(&server);

    let query = || Query::Definition(fx.position("src/main.cpp", 4, "total_area"));
    let first = client.request(query());
    let second = client.request(Query::WorkspaceSymbol {
        name: "x".to_string(),
        exact: false,
    });
    server.wait_for_method("workspace/symbol", 1);
    std::fs::create_dir_all(fx.config.state.dir()).expect("mkdir");
    std::fs::write(
        fx.config.state.server_log(),
        "E: something\nE: fatal: out of memory\n\n",
    )
    .expect("write log");
    server.die();

    let mut errors = Vec::new();
    let events = events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Failed(_)))
    });
    for event in &events {
        if let Event::Failed { id, error, .. } = event {
            errors.push((*id, error.clone()));
        }
    }
    errors.sort_by_key(|(id, _)| *id);
    let expected = "clangd exited (E: fatal: out of memory)".to_string();
    assert_eq!(
        errors,
        vec![
            (first, RequestError::ServerGone(expected.clone())),
            (second, RequestError::ServerGone(expected.clone())),
        ]
    );
    assert_eq!(client.status().state, ServerState::Failed(expected));
    assert_eq!(server.closes(), 1);
    assert!(!client.is_busy());

    // The next request gets a new server, which is told the document anew.
    answer.store(1, Ordering::SeqCst);
    let id = client.request(query());
    reply(&mut client, id);
    assert_eq!(server.launches().len(), 2);
    assert_eq!(server.sent_with("textDocument/didOpen").len(), 2);
    assert_eq!(server.sent_with("initialize").len(), 2);
}

#[test]
fn stop_shuts_down_in_order_and_cancels_what_is_open() {
    let fx = fixture();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    let id = client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    server.wait_for_method("textDocument/definition", 1);

    client.stop();
    assert!(!client.is_busy());
    let events = events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Off))
    });
    // The cancelled request is not heard from again.
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Failed { id: got, .. } if *got == id)),
        "{events:?}"
    );
    let methods = server.sent_methods();
    assert_eq!(&methods[methods.len() - 2..], ["shutdown", "exit"]);
    assert_eq!(server.closes(), 1);
    let status = client.status();
    assert_eq!(status.state, ServerState::Off);
    assert_eq!(status.pid, None);

    // Stopping twice is nothing; a request starts a fresh server.
    client.stop();
    let id = client.request(Query::WorkspaceSymbol {
        name: "x".to_string(),
        exact: false,
    });
    server.wait_for_method("workspace/symbol", 1);
    client.cancel(id);
    assert_eq!(server.launches().len(), 2);
    assert_eq!(server.sent_with("shutdown").len(), 1);
}

#[test]
fn a_server_that_ignores_shutdown_is_closed_anyway_and_commands_wait_their_turn() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    server.ignore_shutdown();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    let started = Instant::now();
    client.stop();
    // Asked while the worker is still waiting on the old server.
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    let events = events_until(&mut client, |event| matches!(event, Event::Reply { .. }));
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(
        events,
        vec![
            Event::State(ServerState::Off),
            Event::State(ServerState::Starting),
            Event::State(ServerState::Ready),
            Event::Reply {
                id,
                kind: QueryKind::Hover,
                result: QueryResult::Hover(None),
                index: IndexState::None,
                caveat: None,
            },
        ]
    );
    assert_eq!(server.closes(), 1);
    assert_eq!(server.launches().len(), 2);
    let methods = server.sent_methods();
    let exit = methods.iter().position(|m| m == "exit").expect("exit sent");
    assert_eq!(methods[exit - 1], "shutdown");
    assert_eq!(methods[exit + 1], "initialize");
}

#[test]
fn dropping_the_client_shuts_the_server_down() {
    let fx = fixture();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    server.wait_for_method("textDocument/definition", 1);
    drop(client);
    // The drop returns only when the worker has finished.
    let methods = server.sent_methods();
    assert_eq!(&methods[methods.len() - 2..], ["shutdown", "exit"]);
    assert_eq!(server.closes(), 1);
}

#[test]
fn dropping_a_client_whose_server_is_still_starting_closes_it() {
    let mut fx = fixture();
    fx.config.request_timeout = Duration::from_secs(30);
    let server = FakeServer::silent();
    server.ignore_initialize();
    let mut client = fx.client(&server);
    client.start();
    server.wait_for_method("initialize", 1);
    let started = Instant::now();
    drop(client);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(server.closes(), 1);
    // A server that never initialized is not sent `shutdown`.
    assert_eq!(server.sent_methods(), vec!["initialize"]);
}

#[test]
fn restart_replaces_the_server_and_forgets_what_was_open() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);
    let query = || Query::Hover(fx.position("src/main.cpp", 4, "total_area"));
    let id = client.request(query());
    reply(&mut client, id);

    client.restart();
    events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Off))
    });
    wait_ready(&mut client);
    assert_eq!(server.launches().len(), 2);
    assert_eq!(server.closes(), 1);

    let id = client.request(query());
    reply(&mut client, id);
    assert_eq!(server.sent_with("textDocument/didOpen").len(), 2);
    assert!(server.sent_with("textDocument/didChange").is_empty());

    // Restarting a client that never ran starts it.
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.restart();
    wait_ready(&mut client);
    assert_eq!(server.launches().len(), 1);
    assert!(server.sent_with("shutdown").is_empty());
}

#[test]
fn junk_from_the_server_is_noted_and_skipped() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    server.deliver(TransportEvent::Malformed(
        "message is not JSON: oops".to_string(),
    ));
    server.push(json!(["not", "a", "message"]));
    server.push(json!({"jsonrpc":"2.0"}));
    server.push(json!({"jsonrpc":"2.0","id":"never-asked","result":1}));
    server.push(json!({"jsonrpc":"2.0","id":987654,"result":1}));
    server.push(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///x","diagnostics":[]}}));
    server.push(json!({"jsonrpc":"2.0","method":"$/progress","params":"nonsense"}));
    server.push(json!({"jsonrpc":"2.0","method":"$/progress"}));

    // Still working.
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    assert_eq!(reply(&mut client, id).result, QueryResult::Hover(None));
    let status = client.status();
    assert_eq!(status.state, ServerState::Ready);
    assert_eq!(status.notes.len(), 4, "{:?}", status.notes);
    assert!(status.notes[0].contains("not JSON"));
    assert!(status.lines().iter().any(|l| l.starts_with("note: ")));
}

#[test]
fn results_the_server_garbles_are_empty_not_fatal() {
    let fx = fixture();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!({"unexpected": true})),
        "textDocument/references" => Some(json!("a string")),
        "textDocument/hover" => Some(json!([1, 2, 3])),
        "workspace/symbol" => Some(json!({"not": "a list"})),
        _ => None,
    });
    let mut client = fx.client(&server);
    let position = || fx.position("src/main.cpp", 4, "total_area");
    let id = client.request(Query::Definition(position()));
    assert!(hits(&mut client, id).is_empty());
    let id = client.request(Query::References(position()));
    assert!(hits(&mut client, id).is_empty());
    let id = client.request(Query::Hover(position()));
    assert_eq!(reply(&mut client, id).result, QueryResult::Hover(None));
    let id = client.request(Query::WorkspaceSymbol {
        name: "x".to_string(),
        exact: true,
    });
    assert!(hits(&mut client, id).is_empty());
}

#[test]
fn an_error_from_the_server_fails_the_request() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| {
        Some(rpc_error(
            -32602,
            "trying to get AST for non-added document",
        ))
    });
    let mut client = fx.client(&server);
    let id = client.request(Query::Definition(fx.position(
        "src/main.cpp",
        4,
        "total_area",
    )));
    let error = failure(&mut client, id);
    assert_eq!(
        error,
        RequestError::Server {
            code: -32602,
            message: "trying to get AST for non-added document".to_string(),
        }
    );
    assert_eq!(
        error.to_string(),
        "language server: trying to get AST for non-added document"
    );
    assert_eq!(client.status().state, ServerState::Ready);
}

#[test]
fn requests_that_cannot_be_put_to_the_server_are_refused() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);

    let mut not_c = fx.position("src/main.cpp", 4, "total_area");
    not_c.path = fx.root.join("notes.txt");
    let id = client.request(Query::Definition(not_c));
    assert!(
        matches!(failure(&mut client, id), RequestError::Invalid(why) if why.contains("notes.txt"))
    );

    let mut relative = fx.position("src/main.cpp", 4, "total_area");
    relative.path = PathBuf::from("src/main.cpp");
    let id = client.request(Query::Hover(relative));
    assert!(
        matches!(failure(&mut client, id), RequestError::Invalid(why) if why.contains("absolute"))
    );

    let mut past_the_end = fx.position("src/main.cpp", 4, "total_area");
    past_the_end.line = 400;
    let id = client.request(Query::References(past_the_end));
    assert!(
        matches!(failure(&mut client, id), RequestError::Invalid(why) if why.contains("line 400"))
    );

    // None of them reached the server.
    assert_eq!(server.sent_methods(), vec!["initialize", "initialized"]);
}

#[test]
fn the_least_recently_used_document_is_closed_past_the_limit() {
    let fx = fixture();
    let server = FakeServer::new(|_, _| Some(Value::Null));
    let mut client = fx.client(&server);
    let ask = |client: &mut LspClient, idx: usize| {
        let rel = format!("src/file{idx}.c");
        let id = client.request(Query::Hover(fx.position_in(&rel, "int x;\n", 1, "x")));
        reply(client, id);
    };
    for idx in 0..MAX_OPEN_DOCUMENTS {
        ask(&mut client, idx);
    }
    assert!(server.sent_with("textDocument/didClose").is_empty());

    // Touch the first again so the second is now the oldest.
    ask(&mut client, 0);
    ask(&mut client, MAX_OPEN_DOCUMENTS);
    let closed = server.sent_with("textDocument/didClose");
    assert_eq!(closed.len(), 1);
    assert_eq!(
        closed[0]["params"]["textDocument"]["uri"],
        json!(fx.uri("src/file1.c"))
    );
    assert_eq!(
        server.sent_with("textDocument/didOpen").len(),
        MAX_OPEN_DOCUMENTS + 1
    );
    let opened = server.sent_with("textDocument/didOpen");
    assert_eq!(
        opened[0]["params"]["textDocument"]["languageId"],
        json!("c")
    );

    // The closed one is opened again when it is next asked about.
    ask(&mut client, 1);
    assert_eq!(
        server.sent_with("textDocument/didOpen").len(),
        MAX_OPEN_DOCUMENTS + 2
    );
}

#[test]
fn a_state_directory_inside_the_repository_is_refused() {
    let mut fx = fixture();
    fx.config.state = StateDir::new(&fx.root.join(".tuicr-lsp"), &fx.root);
    let before = std::fs::read_dir(&fx.root).expect("read_dir").count();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);

    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    assert!(matches!(
        failure(&mut client, id),
        RequestError::Unavailable(why) if why.contains("inside the repository")
    ));
    assert!(server.launches().is_empty());
    assert_eq!(
        std::fs::read_dir(&fx.root).expect("read_dir").count(),
        before
    );
    assert!(!fx.root.join(".tuicr-lsp").exists());
}

#[test]
fn a_newer_request_supersedes_the_ones_in_flight() {
    let fx = fixture();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let server = FakeServer::new(move |method, _| match method {
        // The first definition request hangs; later ones answer.
        "textDocument/definition" => {
            (counter.fetch_add(1, Ordering::SeqCst) > 0).then(|| json!([]))
        }
        _ => None,
    });
    let mut client = fx.client(&server);
    let query = || Query::Definition(fx.position("src/main.cpp", 4, "total_area"));

    let first = client.request(query());
    let sent = server.wait_for_method("textDocument/definition", 1);
    let second = client.supersede(query());
    assert_ne!(first, second);

    let events = events_until(&mut client, |event| matches!(event, Event::Reply { .. }));
    assert!(matches!(events.last(), Some(Event::Reply { id, .. }) if *id == second));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Failed { .. })),
        "{events:?}"
    );
    let cancels = server.wait_for_method("$/cancelRequest", 1);
    assert_eq!(cancels[0]["params"]["id"], sent[0]["id"]);

    // The server answers the cancelled one late: nobody hears of it.
    server.push(json!({"jsonrpc":"2.0","id":sent[0]["id"],"result":[]}));
    no_more_events(&mut client);
    assert!(!client.is_busy());
}

#[test]
fn ignored_arguments_show_up_in_the_status() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = LspConfig {
        args: vec!["--compile-commands-dir=/elsewhere".to_string()],
        ..LspConfig::default()
    };
    let client_config = ClientConfig::clangd(dir.path(), &dir.path().join("state"), &config);
    let client = LspClient::with_connector(client_config, FakeServer::silent().connector());
    let lines = client.status().lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("note: ") && l.contains("--compile-commands-dir=/elsewhere")),
        "{lines:?}"
    );
}

#[test]
fn a_discarded_client_shuts_its_server_down_without_being_waited_for() {
    let fx = fixture();
    let server = FakeServer::silent();
    server.ignore_shutdown();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);

    let started = Instant::now();
    client.discard();
    // The worker is still waiting on `shutdown`; the caller is not.
    assert!(started.elapsed() < Duration::from_millis(400));
    server.wait_for_method("exit", 1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.closes() == 0 {
        assert!(Instant::now() < deadline, "the server was never closed");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_worker_that_dies_fails_what_is_open_instead_of_hanging() {
    struct Exploding;
    impl super::transport::Connector for Exploding {
        fn connect(
            &mut self,
            _launch: &super::transport::Launch,
            _sink: super::transport::EventSink,
        ) -> Result<Box<dyn super::transport::Transport>, String> {
            panic!("a bug in the worker (expected by this test)");
        }
    }
    let fx = fixture();
    let mut client = LspClient::with_connector(fx.config.clone(), Box::new(Exploding));
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));

    let error = failure(&mut client, id);
    assert!(
        matches!(&error, RequestError::ServerGone(why) if why.contains("unexpectedly")),
        "{error:?}"
    );
    assert!(matches!(client.status().state, ServerState::Failed(_)));
    assert!(!client.is_busy());

    // It stays failed, and says so at once.
    let id = client.request(Query::Hover(fx.position("src/main.cpp", 4, "total_area")));
    assert!(matches!(
        failure(&mut client, id),
        RequestError::Unavailable(_)
    ));
}

#[test]
fn a_whole_session_from_initialize_to_shutdown() {
    let fx = fixture();
    fx.valid_database("build/compile_commands.json");
    // A database from a container sits beside the good one.
    let container = fx.root.join("build_docker/compile_commands.json");
    std::fs::create_dir_all(container.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &container,
        r#"[{"directory":"/home/dev/project","command":"cc -c a.c","file":"a.c"}]"#,
    )
    .expect("write");

    let (main, shape) = (fx.uri("src/main.cpp"), fx.uri("src/shape.h"));
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([location(&shape, 1, 4, 14)])),
        "textDocument/references" => Some(json!([
            location(&main, 3, 8, 18),
            location(&main, 3, 27, 37),
            location(&shape, 1, 4, 14),
        ])),
        "textDocument/hover" => Some(json!({
            "contents": { "kind": "plaintext", "value": "function total_area" }
        })),
        _ => None,
    });
    let mut client = fx.client(&server);
    let position = || fx.position("src/main.cpp", 4, "total_area");

    // initialize -> initialized -> didOpen -> definition
    let id = client.request(Query::Definition(position()));
    let definition = hits(&mut client, id);
    assert_eq!(definition.len(), 1);
    assert_eq!(
        definition[0].rel_path.as_deref(),
        Some(Path::new("src/shape.h"))
    );

    // The server announces its index while the questions go on.
    server.push(json!({"jsonrpc":"2.0","id":1,"method":"window/workDoneProgress/create","params":{"token":"backgroundIndexProgress"}}));
    let progress = |value: Value| json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"backgroundIndexProgress","value":value}});
    server.push(progress(json!({"kind":"begin","title":"indexing"})));
    server.push(progress(json!({"kind":"report","message":"1/2"})));

    let id = client.request(Query::References(position()));
    let answer = reply(&mut client, id);
    assert_eq!(answer.index, IndexState::Building { done: 1, total: 2 });
    let QueryResult::Locations(usages) = answer.result else {
        panic!("expected locations");
    };
    assert_eq!(usages.len(), 3);

    server.push(progress(json!({"kind":"end"})));
    let id = client.request(Query::Hover(position()));
    let answer = reply(&mut client, id);
    assert_eq!(answer.index, IndexState::Ready);
    let QueryResult::Hover(Some(hover)) = answer.result else {
        panic!("expected hover text");
    };
    assert_eq!(hover.summary(), "function total_area");

    let lines = client.status().lines();
    assert_eq!(lines[0], "clangd: ready, index ready");
    assert!(
        lines.iter().any(|l| l.starts_with("  skipped ")
            && l.contains("build_docker")
            && l.contains("/home/dev/project")),
        "{lines:?}"
    );

    drop(client);
    let methods: Vec<String> = server
        .sent()
        .iter()
        .map(
            |message| match message.get("method").and_then(Value::as_str) {
                Some(method) => method.to_string(),
                None => "(answer)".to_string(),
            },
        )
        .collect();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "initialized",
            // The primer that sets the index going, opened and closed.
            "textDocument/didOpen",
            "textDocument/didClose",
            "textDocument/didOpen",
            "textDocument/definition",
            "(answer)",
            "textDocument/references",
            "textDocument/hover",
            "shutdown",
            "exit",
        ]
    );
    assert_eq!(server.closes(), 1);
}

#[test]
fn the_index_is_set_going_as_soon_as_the_server_is_ready() {
    // With a compile database: an empty document that exists nowhere is
    // opened and closed, which is what makes clangd load the database.
    let fx = fixture();
    fx.valid_database("build/compile_commands.json");
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);
    let opened = server.wait_for_method("textDocument/didOpen", 1);
    let closed = server.wait_for_method("textDocument/didClose", 1);
    let primer = fx.uri("tuicr-index-primer.c");
    assert_eq!(
        opened[0]["params"]["textDocument"],
        json!({ "uri": primer, "languageId": "c", "version": 1, "text": "" })
    );
    assert_eq!(
        closed[0]["params"]["textDocument"],
        json!({ "uri": primer })
    );
    assert!(!fx.root.join("tuicr-index-primer.c").exists());
    drop(client);

    // Without a database there is no index to start.
    let fx = fixture();
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    wait_ready(&mut client);
    drop(client);
    assert_eq!(
        server.sent_methods(),
        vec!["initialize", "initialized", "shutdown", "exit"]
    );

    // Nor when background indexing is off.
    let mut fx = fixture();
    fx.valid_database("build/compile_commands.json");
    let settings = LspConfig {
        background_index: false,
        ..LspConfig::default()
    };
    fx.config = ClientConfig::clangd(&fx.root, &fx.dir.path().join("state"), &settings);
    let server = FakeServer::silent();
    let mut client = fx.client(&server);
    client.start();
    let events = events_until(&mut client, |event| {
        matches!(event, Event::State(ServerState::Ready))
    });
    assert!(events.contains(&Event::Index(IndexState::Disabled)));
    assert_eq!(client.status().headline(), "clangd: ready, index off");
    drop(client);
    assert_eq!(
        server.sent_methods(),
        vec!["initialize", "initialized", "shutdown", "exit"]
    );
}
