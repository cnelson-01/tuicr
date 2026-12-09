//! The slice of the Language Server Protocol tuicr speaks: `Content-Length`
//! framing, JSON-RPC message shapes, and the handful of result types the
//! navigation requests return.
//!
//! Everything here is pure: bytes and `serde_json` values in, typed data
//! out. Nothing a server sends can make these functions panic; a shape that
//! is not understood is skipped or reported as an error string.

use std::io::{self, BufRead, BufReader, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Largest message body accepted from a server. A `Content-Length` above
/// this is treated as a corrupt header instead of an allocation request.
pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Longest header line kept. Anything longer is not a header.
const MAX_HEADER_LINE: usize = 8 * 1024;

/// JSON-RPC: the method does not exist or is not available.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// The progress token clangd uses for its background index.
pub const BACKGROUND_INDEX_TOKEN: &str = "backgroundIndexProgress";

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Why a frame could not be read.
#[derive(Debug)]
pub enum FrameError {
    /// The stream failed. No further frames can be read.
    Io(io::Error),
    /// The stream ended inside a frame. No further frames can be read.
    UnexpectedEof,
    /// A header block that cannot be used. The reader has consumed it and
    /// may be asked for the next frame.
    BadHeader(String),
}

impl FrameError {
    /// Whether reading can go on after this error.
    pub fn is_recoverable(&self) -> bool {
        matches!(self, FrameError::BadHeader(_))
    }
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(err) => write!(f, "read failed: {err}"),
            FrameError::UnexpectedEof => write!(f, "stream ended inside a message"),
            FrameError::BadHeader(why) => write!(f, "bad message header: {why}"),
        }
    }
}

/// Write one message with its `Content-Length` header and flush.
pub fn write_frame<W: Write>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body)?;
    writer.flush()
}

/// One message as the bytes that go on the wire.
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 32);
    // Writing to a Vec cannot fail.
    let _ = write_frame(&mut out, body);
    out
}

enum HeaderLine {
    Eof,
    Line { too_long: bool },
}

/// One line of a header block, read for what it is.
enum Header {
    ContentLength(Result<usize, String>),
    /// A header tuicr has no use for (`Content-Type`).
    Other,
    /// Not a header: something else wrote to the stream.
    Junk(String),
}

/// The value of a `Content-Length` header that does not start its line:
/// `}Content-Length: 12`. A message body has no line ending, so a header
/// follows its last byte directly; when a length was wrong, or something
/// else printed to the stream, the next header is found glued to the tail
/// of whatever was in front of it. A longer header name that merely ends
/// the same way (`X-Content-Length`) is not one.
fn glued_content_length(text: &str) -> Option<&str> {
    const NAME: &str = "content-length:";
    let lowered = text.to_ascii_lowercase();
    let mut end = lowered.len();
    while let Some(start) = lowered[..end].rfind(NAME) {
        let glued_to_a_name = start
            .checked_sub(1)
            .and_then(|before| lowered.as_bytes().get(before))
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'-');
        if start > 0 && !glued_to_a_name {
            // ASCII lowering keeps every byte offset.
            return text.get(start + NAME.len()..);
        }
        end = start;
    }
    None
}

fn parse_header(text: &str, too_long: bool) -> Header {
    let length = |value: &str| {
        Header::ContentLength(
            value
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("Content-Length is not a number: {:?}", clip(value, 40))),
        )
    };
    let named = if too_long { None } else { text.split_once(':') };
    if let Some((name, value)) = named
        && name.trim().eq_ignore_ascii_case("content-length")
    {
        return length(value);
    }
    if let Some(value) = glued_content_length(text) {
        return length(value);
    }
    if too_long {
        return Header::Junk("header line too long".to_string());
    }
    match named {
        Some(_) => Header::Other,
        None => Header::Junk(format!("header without a colon: {:?}", clip(text, 60))),
    }
}

/// Reads `Content-Length` framed messages from a byte stream.
///
/// The reader finds its way back after anything that is not a frame, so
/// one stray line (a wrapper script that prints a banner) or one wrong
/// length costs the messages it damaged and not the session: a line that
/// is not a header is reported by itself and never takes the message
/// after it down with it, and a header is recognised wherever on a line
/// it starts (see [`glued_content_length`]).
pub struct FrameReader<R: Read> {
    inner: BufReader<R>,
}

impl<R: Read> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            inner: BufReader::with_capacity(64 * 1024, reader),
        }
    }

    /// The next message body, or `Ok(None)` when the stream ended cleanly
    /// between messages.
    pub fn read_frame(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        let mut content_length: Option<usize> = None;
        let mut problem: Option<String> = None;
        let mut saw_header = false;
        let mut line = Vec::new();

        loop {
            line.clear();
            match self.read_header_line(&mut line).map_err(FrameError::Io)? {
                HeaderLine::Eof => {
                    return if saw_header || !line.is_empty() {
                        Err(FrameError::UnexpectedEof)
                    } else {
                        Ok(None)
                    };
                }
                HeaderLine::Line { too_long } => {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    if line.is_empty() {
                        if saw_header {
                            break;
                        }
                        // Blank lines between messages carry nothing.
                        continue;
                    }
                    match parse_header(&String::from_utf8_lossy(&line), too_long) {
                        Header::ContentLength(Ok(length)) => {
                            content_length = Some(length);
                            saw_header = true;
                        }
                        Header::ContentLength(Err(why)) => {
                            problem.get_or_insert(why);
                            saw_header = true;
                        }
                        Header::Other => saw_header = true,
                        Header::Junk(why) => {
                            // In front of a block it is reported on its
                            // own, the line consumed and nothing else, so
                            // the block that follows is read whole. Inside
                            // one it is passed over.
                            if !saw_header {
                                return Err(FrameError::BadHeader(why));
                            }
                            problem.get_or_insert(why);
                        }
                    }
                }
            }
        }

        // A block that names its length is a message, whatever else was in
        // it: the body has to be consumed either way, or it would be read
        // as headers and take the next message with it.
        let Some(length) = content_length else {
            return Err(FrameError::BadHeader(
                problem.unwrap_or_else(|| "no Content-Length".to_string()),
            ));
        };
        if length > MAX_FRAME_BYTES {
            return Err(FrameError::BadHeader(format!(
                "Content-Length {length} is over the {MAX_FRAME_BYTES} byte limit"
            )));
        }

        let mut body = vec![0u8; length];
        match self.inner.read_exact(&mut body) {
            Ok(()) => Ok(Some(body)),
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                Err(FrameError::UnexpectedEof)
            }
            Err(err) => Err(FrameError::Io(err)),
        }
    }

    /// Read up to and including the next `\n`, keeping at most
    /// `MAX_HEADER_LINE` bytes of it (the newline is not kept). Of a
    /// longer line the end is what is kept: a header glued to the tail of
    /// other output is there.
    fn read_header_line(&mut self, out: &mut Vec<u8>) -> io::Result<HeaderLine> {
        let mut too_long = false;
        loop {
            let available = match self.inner.fill_buf() {
                Ok(buf) => buf,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if available.is_empty() {
                return Ok(HeaderLine::Eof);
            }
            let newline = available.iter().position(|b| *b == b'\n');
            let take = newline.unwrap_or(available.len());
            out.extend_from_slice(&available[..take]);
            if out.len() > MAX_HEADER_LINE {
                let excess = out.len() - MAX_HEADER_LINE;
                out.drain(..excess);
                too_long = true;
            }
            let consumed = newline.map_or(take, |idx| idx + 1);
            self.inner.consume(consumed);
            if newline.is_some() {
                return Ok(HeaderLine::Line { too_long });
            }
        }
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// JSON-RPC
// ---------------------------------------------------------------------------

/// The `error` member of a JSON-RPC response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

/// A message from the server, sorted by kind.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The answer to one of our requests. `id` is kept as sent: a server
    /// may answer with an id we never used.
    Response {
        id: Value,
        outcome: Result<Value, RpcError>,
    },
    /// The server asks us something and waits for an answer under `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Sort a decoded message into request, response or notification.
pub fn classify(message: Value) -> Result<Incoming, String> {
    let Value::Object(mut object) = message else {
        return Err("message is not a JSON object".to_string());
    };
    let id = object.remove("id").filter(|id| !id.is_null());
    let method = object.remove("method");
    match (method, id) {
        (Some(Value::String(method)), Some(id)) => Ok(Incoming::Request {
            id,
            method,
            params: object.remove("params").unwrap_or(Value::Null),
        }),
        (Some(Value::String(method)), None) => Ok(Incoming::Notification {
            method,
            params: object.remove("params").unwrap_or(Value::Null),
        }),
        (Some(_), _) => Err("method is not a string".to_string()),
        (None, Some(id)) => {
            let outcome = match object.remove("error").filter(|e| !e.is_null()) {
                Some(error) => Err(RpcError {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                }),
                None => Ok(object.remove("result").unwrap_or(Value::Null)),
            };
            Ok(Incoming::Response { id, outcome })
        }
        (None, None) => Err("message has neither a method nor an id".to_string()),
    }
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub fn response_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn response_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// What to answer when the server asks the client something.
///
/// The three requests a server needs answered for navigation to work get
/// the empty answer; everything else is refused, so a server never waits
/// on a reply that is not coming.
pub fn answer_server_request(id: Value, method: &str, params: &Value) -> Value {
    match method {
        "window/workDoneProgress/create" | "client/registerCapability" => {
            response_ok(id, Value::Null)
        }
        "workspace/configuration" => {
            let count = params
                .get("items")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            response_ok(id, Value::Array(vec![Value::Null; count]))
        }
        other => response_error(
            id,
            METHOD_NOT_FOUND,
            &format!("tuicr does not handle {other}"),
        ),
    }
}

/// `initialize` parameters: what tuicr can do, as little as the navigation
/// requests need.
pub fn initialize_params(root_uri: Option<&str>, process_id: u32) -> Value {
    json!({
        "processId": process_id,
        "clientInfo": { "name": "tuicr", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root_uri,
        "capabilities": {
            "general": { "positionEncodings": ["utf-8", "utf-16"] },
            "window": { "workDoneProgress": true },
            "workspace": { "symbol": { "dynamicRegistration": false } },
            "textDocument": {
                "synchronization": { "dynamicRegistration": false, "didSave": false },
                "definition": { "dynamicRegistration": false, "linkSupport": false },
                // `container` is a clangd extension: each reference names
                // the function it sits in.
                "references": { "dynamicRegistration": false, "container": true },
                "hover": {
                    "dynamicRegistration": false,
                    "contentFormat": ["markdown", "plaintext"]
                }
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Positions
// ---------------------------------------------------------------------------

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Position {
    /// Zero-based line.
    pub line: u32,
    /// Zero-based offset in the line, in the negotiated encoding's units.
    pub character: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

/// A place in a file. `container_name` is clangd's extension on
/// references: the function the reference sits in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub uri: String,
    pub range: Range,
    #[serde(
        default,
        rename = "containerName",
        skip_serializing_if = "Option::is_none"
    )]
    pub container_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocationLink {
    target_uri: String,
    target_range: Range,
    target_selection_range: Option<Range>,
}

/// The units a server counts `Position::character` in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionEncoding {
    Utf8,
    Utf16,
    Utf32,
}

impl PositionEncoding {
    pub fn from_lsp(name: &str) -> Option<Self> {
        match name {
            "utf-8" => Some(Self::Utf8),
            "utf-16" => Some(Self::Utf16),
            "utf-32" => Some(Self::Utf32),
            _ => None,
        }
    }

    pub fn as_lsp(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
            Self::Utf32 => "utf-32",
        }
    }

    /// The encoding a server chose in its `initialize` result. The protocol
    /// default, when it names none, is UTF-16.
    pub fn from_initialize_result(result: &Value) -> Self {
        let capabilities = result.get("capabilities");
        capabilities
            .and_then(|c| c.get("positionEncoding"))
            .or_else(|| result.get("offsetEncoding"))
            .and_then(Value::as_str)
            .and_then(Self::from_lsp)
            .unwrap_or(Self::Utf16)
    }

    /// A byte offset into `line` as a `character` in this encoding. An
    /// offset past the end counts as the end, and one inside a character
    /// counts as that character's start.
    pub fn character_for_byte(self, line: &str, byte_offset: usize) -> u32 {
        let mut end = byte_offset.min(line.len());
        while end > 0 && !line.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &line[..end];
        let units = match self {
            Self::Utf8 => prefix.len(),
            Self::Utf16 => prefix.chars().map(char::len_utf16).sum(),
            Self::Utf32 => prefix.chars().count(),
        };
        u32::try_from(units).unwrap_or(u32::MAX)
    }

    /// A `character` in this encoding as a byte offset into `line`. Past
    /// the end counts as the end; the middle of a character counts as its
    /// start.
    pub fn byte_for_character(self, line: &str, character: u32) -> usize {
        let target = character as usize;
        match self {
            Self::Utf8 => {
                let mut end = target.min(line.len());
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                end
            }
            Self::Utf16 | Self::Utf32 => {
                let mut units = 0usize;
                for (byte_idx, ch) in line.char_indices() {
                    let width = if self == Self::Utf16 {
                        ch.len_utf16()
                    } else {
                        1
                    };
                    if units + width > target {
                        return byte_idx;
                    }
                    units += width;
                }
                line.len()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// The locations in a `textDocument/definition` or `references` result:
/// `null`, one `Location`, a list of them, or a list of `LocationLink`.
/// Entries that are neither are skipped.
pub fn parse_locations(result: &Value) -> Vec<Location> {
    match result {
        Value::Array(items) => items.iter().filter_map(parse_location).collect(),
        Value::Object(_) => parse_location(result).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn parse_location(value: &Value) -> Option<Location> {
    if value.get("uri").is_some() {
        return Location::deserialize(value).ok();
    }
    let link = LocationLink::deserialize(value).ok()?;
    Some(Location {
        uri: link.target_uri,
        range: link.target_selection_range.unwrap_or(link.target_range),
        container_name: None,
    })
}

/// Hover text as the server sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    pub text: String,
    /// Whether `text` is Markdown (plain text otherwise).
    pub markdown: bool,
    pub range: Option<Range>,
}

/// A `textDocument/hover` result. Its `contents` come in three shapes:
/// `MarkupContent`, one `MarkedString`, or a list of `MarkedString`.
/// `None` when there is nothing to show.
pub fn parse_hover(result: &Value) -> Option<Hover> {
    let contents = result.get("contents")?;
    let (text, markdown) = match contents {
        Value::Object(map) if map.contains_key("kind") => {
            let text = map.get("value").and_then(Value::as_str)?.to_string();
            let markdown = map.get("kind").and_then(Value::as_str) != Some("plaintext");
            (text, markdown)
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(marked_string).collect();
            (parts.join("\n\n"), true)
        }
        other => (marked_string(other)?, true),
    };
    if text.trim().is_empty() {
        return None;
    }
    Some(Hover {
        text,
        markdown,
        range: result
            .get("range")
            .and_then(|range| Range::deserialize(range).ok()),
    })
}

/// A `MarkedString`: Markdown text, or `{language, value}` for code.
fn marked_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => {
            let code = map.get("value").and_then(Value::as_str)?;
            let language = map.get("language").and_then(Value::as_str).unwrap_or("");
            Some(format!("```{language}\n{code}\n```"))
        }
        _ => None,
    }
}

impl Hover {
    /// One line that says what the symbol is: the declaration when the
    /// hover carries one (clangd ends its hover with it), else the first
    /// line of text.
    pub fn summary(&self) -> String {
        let declaration = if self.markdown {
            last_fenced_block(&self.text)
                .as_deref()
                .and_then(first_code_line)
        } else {
            None
        };
        let line = declaration.or_else(|| {
            self.text
                .lines()
                .map(|line| strip_markdown(line, self.markdown))
                .find(|line| !line.is_empty())
        });
        collapse_whitespace(&line.unwrap_or_default())
    }

    /// The text with Markdown markers removed, for a plain-text view.
    pub fn plain_text(&self) -> String {
        if !self.markdown {
            return self.text.clone();
        }
        let mut out = Vec::new();
        let mut in_code = false;
        for line in self.text.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if in_code {
                out.push(line.to_string());
            } else if trimmed.trim_end() == "---" {
                out.push(String::new());
            } else {
                out.push(strip_markdown(line, true));
            }
        }
        // Rules and fences leave runs of blank lines behind.
        let mut collapsed: Vec<String> = Vec::new();
        for line in out {
            if line.is_empty() && collapsed.last().is_none_or(|last| last.is_empty()) {
                continue;
            }
            collapsed.push(line);
        }
        while collapsed.last().is_some_and(|last| last.is_empty()) {
            collapsed.pop();
        }
        collapsed.join("\n")
    }
}

/// The body of the last ``` fenced block in `text`.
fn last_fenced_block(text: &str) -> Option<String> {
    let mut last: Option<String> = None;
    let mut current: Option<Vec<&str>> = None;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            match current.take() {
                Some(lines) => last = Some(lines.join("\n")),
                None => current = Some(Vec::new()),
            }
        } else if let Some(lines) = current.as_mut() {
            lines.push(line);
        }
    }
    // A fence left open still holds the code.
    if let Some(lines) = current {
        last = Some(lines.join("\n"));
    }
    last
}

/// The first line of a code block that is code: not blank, not a comment.
fn first_code_line(block: &str) -> Option<String> {
    block
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("//"))
        .map(str::to_string)
}

fn strip_markdown(line: &str, markdown: bool) -> String {
    let trimmed = line.trim();
    if !markdown {
        return trimmed.to_string();
    }
    if trimmed == "---" || trimmed.starts_with("```") {
        return String::new();
    }
    trimmed
        .trim_start_matches('#')
        .replace(['`', '*'], "")
        .trim()
        .to_string()
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One entry of a `workspace/symbol` result, from either the older
/// `SymbolInformation` shape or `WorkspaceSymbol` (whose location may be a
/// bare URI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolInfo {
    pub name: String,
    pub kind: u32,
    pub container_name: Option<String>,
    pub uri: String,
    pub range: Option<Range>,
}

pub fn parse_symbols(result: &Value) -> Vec<SymbolInfo> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let location = item.get("location")?;
            Some(SymbolInfo {
                name: item.get("name")?.as_str()?.to_string(),
                kind: item
                    .get("kind")
                    .and_then(Value::as_u64)
                    .and_then(|kind| u32::try_from(kind).ok())
                    .unwrap_or(0),
                container_name: item
                    .get("containerName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string),
                uri: location.get("uri")?.as_str()?.to_string(),
                range: location
                    .get("range")
                    .and_then(|range| Range::deserialize(range).ok()),
            })
        })
        .collect()
}

/// The protocol's name for a `SymbolKind` number.
pub fn symbol_kind_name(kind: u32) -> &'static str {
    match kind {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        15 => "string",
        16 => "number",
        17 => "boolean",
        18 => "array",
        19 => "object",
        20 => "key",
        21 => "null",
        22 => "enum member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type parameter",
        _ => "symbol",
    }
}

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressKind {
    Begin,
    Report,
    End,
}

/// One `$/progress` notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// The token as text (servers may send a string or a number).
    pub token: String,
    pub kind: ProgressKind,
    pub title: Option<String>,
    pub message: Option<String>,
    pub percentage: Option<u32>,
}

pub fn parse_progress(params: &Value) -> Option<Progress> {
    let token = match params.get("token")? {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let value = params.get("value")?;
    let kind = match value.get("kind")?.as_str()? {
        "begin" => ProgressKind::Begin,
        "report" => ProgressKind::Report,
        "end" => ProgressKind::End,
        _ => return None,
    };
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Some(Progress {
        token,
        kind,
        title: text("title"),
        message: text("message"),
        percentage: value
            .get("percentage")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok()),
    })
}

/// `"3/6"` as `(3, 6)`: how clangd words its index progress.
pub fn parse_fraction(message: &str) -> Option<(u32, u32)> {
    let (done, total) = message.trim().split_once('/')?;
    Some((done.trim().parse().ok()?, total.trim().parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out one byte per read, the way a slow pipe can.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match (self.0.split_first(), buf.first_mut()) {
                (Some((byte, rest)), Some(slot)) => {
                    *slot = *byte;
                    self.0 = rest;
                    Ok(1)
                }
                _ => Ok(0),
            }
        }
    }

    fn frames(bytes: &[u8]) -> Vec<Result<Option<Vec<u8>>, String>> {
        let mut reader = FrameReader::new(bytes);
        let mut out = Vec::new();
        loop {
            match reader.read_frame() {
                Ok(None) => {
                    out.push(Ok(None));
                    return out;
                }
                Ok(Some(body)) => out.push(Ok(Some(body))),
                Err(err) => {
                    let recoverable = err.is_recoverable();
                    out.push(Err(err.to_string()));
                    if !recoverable {
                        return out;
                    }
                }
            }
        }
    }

    #[test]
    fn frames_round_trip() {
        let mut wire = Vec::new();
        write_frame(&mut wire, br#"{"a":1}"#).expect("write");
        write_frame(&mut wire, b"").expect("write");
        write_frame(&mut wire, "{\"s\":\"h\u{e9}llo \u{1F600}\"}".as_bytes()).expect("write");

        let mut reader = FrameReader::new(wire.as_slice());
        assert_eq!(
            reader.read_frame().expect("frame"),
            Some(br#"{"a":1}"#.to_vec())
        );
        assert_eq!(reader.read_frame().expect("frame"), Some(Vec::new()));
        assert_eq!(
            reader.read_frame().expect("frame"),
            Some("{\"s\":\"h\u{e9}llo \u{1F600}\"}".as_bytes().to_vec())
        );
        assert_eq!(reader.read_frame().expect("eof"), None);
        // Asking again after the end is still a clean end.
        assert_eq!(reader.read_frame().expect("eof"), None);
    }

    #[test]
    fn encode_frame_counts_bytes_not_characters() {
        let frame = encode_frame("é".as_bytes());
        assert_eq!(frame, b"Content-Length: 2\r\n\r\n\xc3\xa9");
    }

    #[test]
    fn frames_survive_one_byte_reads() {
        let mut wire = encode_frame(br#"{"id":1}"#);
        wire.extend(encode_frame(br#"{"id":2,"result":[1,2,3]}"#));
        let mut reader = FrameReader::new(Trickle(&wire));
        assert_eq!(
            reader.read_frame().expect("frame"),
            Some(br#"{"id":1}"#.to_vec())
        );
        assert_eq!(
            reader.read_frame().expect("frame"),
            Some(br#"{"id":2,"result":[1,2,3]}"#.to_vec())
        );
        assert_eq!(reader.read_frame().expect("eof"), None);
    }

    #[test]
    fn header_names_are_case_insensitive_and_other_headers_are_ignored() {
        let wire = b"content-type: application/vscode-jsonrpc; charset=utf-8\r\nCONTENT-LENGTH:  2 \r\n\r\n{}";
        assert_eq!(frames(wire), vec![Ok(Some(b"{}".to_vec())), Ok(None)]);
    }

    #[test]
    fn bare_newlines_and_blank_lines_between_frames_are_tolerated() {
        let wire = b"\r\n\nContent-Length: 2\n\n{}";
        assert_eq!(frames(wire), vec![Ok(Some(b"{}".to_vec())), Ok(None)]);
    }

    #[test]
    fn a_header_block_without_a_length_is_skipped_and_reading_goes_on() {
        let mut wire = b"X-Nothing: here\r\n\r\n".to_vec();
        wire.extend(encode_frame(b"{}"));
        let got = frames(&wire);
        assert_eq!(got.len(), 3);
        assert!(
            got[0]
                .as_ref()
                .is_err_and(|e| e.contains("no Content-Length"))
        );
        assert_eq!(got[1], Ok(Some(b"{}".to_vec())));
        assert_eq!(got[2], Ok(None));
    }

    #[test]
    fn a_length_that_is_not_a_number_is_a_recoverable_error() {
        let mut wire = b"Content-Length: twelve\r\n\r\n".to_vec();
        wire.extend(encode_frame(b"[]"));
        let got = frames(&wire);
        assert!(got[0].as_ref().is_err_and(|e| e.contains("not a number")));
        assert_eq!(got[1], Ok(Some(b"[]".to_vec())));
    }

    #[test]
    fn a_header_line_without_a_colon_is_reported() {
        let mut wire = b"this is not a header\r\n\r\n".to_vec();
        wire.extend(encode_frame(b"1"));
        let got = frames(&wire);
        assert!(
            got[0]
                .as_ref()
                .is_err_and(|e| e.contains("without a colon"))
        );
        assert_eq!(got[1], Ok(Some(b"1".to_vec())));
    }

    #[test]
    fn an_absurd_length_is_refused_without_allocating() {
        let wire = format!("Content-Length: {}\r\n\r\n", usize::MAX);
        let mut reader = FrameReader::new(wire.as_bytes());
        let err = reader.read_frame().expect_err("refused");
        assert!(err.is_recoverable());
        assert!(err.to_string().contains("limit"));
    }

    #[test]
    fn an_overlong_header_line_is_dropped_whole() {
        let mut wire = vec![b'x'; MAX_HEADER_LINE * 3];
        wire.extend(b"\r\n\r\n");
        wire.extend(encode_frame(b"{}"));
        let got = frames(&wire);
        assert!(got[0].as_ref().is_err_and(|e| e.contains("too long")));
        assert_eq!(got[1], Ok(Some(b"{}".to_vec())));
    }

    fn ok_frames(got: &[Result<Option<Vec<u8>>, String>]) -> Vec<String> {
        got.iter()
            .filter_map(|frame| frame.as_ref().ok()?.as_ref())
            .map(|body| String::from_utf8_lossy(body).into_owned())
            .collect()
    }

    #[test]
    fn a_stray_line_directly_in_front_of_a_message_costs_only_itself() {
        // No blank line after the banner: the header follows at once, as
        // it does when a wrapper script echoes before starting the server.
        let mut wire = b"Starting the language server...\n".to_vec();
        for body in [&b"{\"id\":1}"[..], b"{\"id\":2}", b"{\"id\":3}"] {
            wire.extend(encode_frame(body));
        }
        let got = frames(&wire);
        assert!(
            got[0]
                .as_ref()
                .is_err_and(|e| e.contains("without a colon") && e.contains("Starting")),
            "{got:?}"
        );
        assert_eq!(
            ok_frames(&got),
            ["{\"id\":1}", "{\"id\":2}", "{\"id\":3}"],
            "{got:?}"
        );
        assert_eq!(got.last(), Some(&Ok(None)));
    }

    #[test]
    fn a_stray_line_that_looks_like_a_header_does_not_cost_the_message() {
        let mut wire = b"note: starting up\nWARNING no colon here\n".to_vec();
        wire.extend(encode_frame(b"{\"id\":1}"));
        wire.extend(encode_frame(b"{\"id\":2}"));
        let got = frames(&wire);
        assert_eq!(ok_frames(&got), ["{\"id\":1}", "{\"id\":2}"], "{got:?}");
        // Nothing was worth an error: the block named its length.
        assert!(got.iter().all(Result::is_ok), "{got:?}");
    }

    #[test]
    fn a_length_that_is_too_short_costs_one_message() {
        let liar = br#"{"id":1,"result":null}"#;
        let mut wire = format!("Content-Length: {}\r\n\r\n", liar.len() - 5).into_bytes();
        wire.extend_from_slice(liar);
        wire.extend(encode_frame(b"{\"id\":2}"));
        wire.extend(encode_frame(b"{\"id\":3}"));
        let got = frames(&wire);
        // The cut message comes through as what it is (not JSON, which is
        // the caller's to notice); the header after it is found on the
        // tail of what was left over.
        assert_eq!(
            ok_frames(&got),
            ["{\"id\":1,\"result\":", "{\"id\":2}", "{\"id\":3}"],
            "{got:?}"
        );
        assert_eq!(got.last(), Some(&Ok(None)));
    }

    #[test]
    fn a_length_that_is_too_long_is_recovered_from_at_a_later_header() {
        let mut wire = b"Content-Length: 16\r\n\r\n{\"id\":1}".to_vec();
        for id in 2..=4 {
            wire.extend(encode_frame(format!("{{\"id\":{id}}}").as_bytes()));
        }
        let got = frames(&wire);
        // The first read swallowed the start of the second message's
        // header, so that message is lost with it; the third and fourth
        // are whole.
        let whole = ok_frames(&got);
        assert_eq!(
            whole[whole.len() - 2..],
            ["{\"id\":3}", "{\"id\":4}"],
            "{got:?}"
        );
        assert!(!whole.contains(&"{\"id\":2}".to_string()), "{got:?}");
        assert_eq!(got.last(), Some(&Ok(None)));
    }

    #[test]
    fn a_header_on_the_tail_of_an_overlong_line_is_still_found() {
        // What is left of a large message whose length was short: far
        // more than a header line holds, ending as a message ends.
        let mut wire = vec![b'x'; MAX_HEADER_LINE * 3];
        wire.extend(b"\"}");
        wire.extend(encode_frame(b"{}"));
        wire.extend(encode_frame(b"[]"));
        assert_eq!(
            frames(&wire),
            vec![Ok(Some(b"{}".to_vec())), Ok(Some(b"[]".to_vec())), Ok(None)]
        );
    }

    #[test]
    fn a_longer_header_name_is_not_the_length() {
        let wire = b"X-Content-Length: 99\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(frames(wire), vec![Ok(Some(b"{}".to_vec())), Ok(None)]);
        let mut wire = b"X-Content-Length: 2\r\n\r\n".to_vec();
        wire.extend(encode_frame(b"[]"));
        let got = frames(&wire);
        assert!(
            got[0]
                .as_ref()
                .is_err_and(|e| e.contains("no Content-Length")),
            "{got:?}"
        );
        assert_eq!(got[1], Ok(Some(b"[]".to_vec())));
        assert_eq!(glued_content_length("}Content-Length: 7"), Some(" 7"));
        assert_eq!(glued_content_length("}content-LENGTH:7"), Some("7"));
        assert_eq!(glued_content_length("Content-Length: 7"), None);
        assert_eq!(glued_content_length("My-Content-Length: 7"), None);
        assert_eq!(
            glued_content_length("Content-Length: 1}Content-Length: 2"),
            Some(" 2")
        );
    }

    #[test]
    fn a_stream_that_ends_inside_a_frame_is_an_error() {
        let mut reader = FrameReader::new(&b"Content-Length: 10\r\n\r\n{}"[..]);
        assert!(matches!(
            reader.read_frame(),
            Err(FrameError::UnexpectedEof)
        ));

        let mut reader = FrameReader::new(&b"Content-Length: 10\r\n"[..]);
        assert!(matches!(
            reader.read_frame(),
            Err(FrameError::UnexpectedEof)
        ));

        let mut reader = FrameReader::new(&b"Content-Len"[..]);
        assert!(matches!(
            reader.read_frame(),
            Err(FrameError::UnexpectedEof)
        ));
    }

    #[test]
    fn classifies_responses_requests_and_notifications() {
        assert_eq!(
            classify(json!({"jsonrpc":"2.0","id":7,"result":{"x":1}})),
            Ok(Incoming::Response {
                id: json!(7),
                outcome: Ok(json!({"x":1})),
            })
        );
        assert_eq!(
            classify(json!({"jsonrpc":"2.0","id":8,"result":null})),
            Ok(Incoming::Response {
                id: json!(8),
                outcome: Ok(Value::Null),
            })
        );
        assert_eq!(
            classify(json!({"id":9,"error":{"code":-32602,"message":"nope"}})),
            Ok(Incoming::Response {
                id: json!(9),
                outcome: Err(RpcError {
                    code: -32602,
                    message: "nope".to_string(),
                }),
            })
        );
        assert_eq!(
            classify(
                json!({"id":"abc","method":"window/workDoneProgress/create","params":{"token":"t"}})
            ),
            Ok(Incoming::Request {
                id: json!("abc"),
                method: "window/workDoneProgress/create".to_string(),
                params: json!({"token":"t"}),
            })
        );
        assert_eq!(
            classify(json!({"method":"$/progress","params":{}})),
            Ok(Incoming::Notification {
                method: "$/progress".to_string(),
                params: json!({}),
            })
        );
        // A null id on a method is a notification, as JSON-RPC reads it.
        assert!(matches!(
            classify(json!({"id":null,"method":"exit"})),
            Ok(Incoming::Notification { .. })
        ));
    }

    #[test]
    fn classify_rejects_what_is_not_a_message() {
        assert!(classify(json!([1, 2])).is_err());
        assert!(classify(json!("text")).is_err());
        assert!(classify(json!({"jsonrpc":"2.0"})).is_err());
        assert!(classify(json!({"id":1,"method":42})).is_err());
        // An error member of the wrong shape still yields a failed response.
        assert_eq!(
            classify(json!({"id":1,"error":"boom"})),
            Ok(Incoming::Response {
                id: json!(1),
                outcome: Err(RpcError {
                    code: 0,
                    message: String::new(),
                }),
            })
        );
    }

    #[test]
    fn server_requests_get_the_answers_the_design_lists() {
        assert_eq!(
            answer_server_request(json!(1), "window/workDoneProgress/create", &json!({})),
            json!({"jsonrpc":"2.0","id":1,"result":null})
        );
        assert_eq!(
            answer_server_request(json!("r"), "client/registerCapability", &json!({})),
            json!({"jsonrpc":"2.0","id":"r","result":null})
        );
        assert_eq!(
            answer_server_request(
                json!(2),
                "workspace/configuration",
                &json!({"items":[{"section":"a"},{"section":"b"}]})
            ),
            json!({"jsonrpc":"2.0","id":2,"result":[null,null]})
        );
        assert_eq!(
            answer_server_request(json!(3), "workspace/configuration", &Value::Null),
            json!({"jsonrpc":"2.0","id":3,"result":[]})
        );
        let refused = answer_server_request(json!(4), "workspace/applyEdit", &json!({}));
        assert_eq!(refused["error"]["code"], json!(METHOD_NOT_FOUND));
        assert_eq!(refused["id"], json!(4));
    }

    #[test]
    fn initialize_offers_utf8_first_and_asks_for_progress() {
        let params = initialize_params(Some("file:///repo"), 42);
        assert_eq!(
            params["capabilities"]["general"]["positionEncodings"],
            json!(["utf-8", "utf-16"])
        );
        assert_eq!(
            params["capabilities"]["window"]["workDoneProgress"],
            json!(true)
        );
        assert_eq!(
            params["capabilities"]["textDocument"]["hover"]["contentFormat"],
            json!(["markdown", "plaintext"])
        );
        assert_eq!(params["rootUri"], json!("file:///repo"));
        assert_eq!(params["processId"], json!(42));
    }

    #[test]
    fn the_encoding_comes_from_the_initialize_result() {
        let utf8 = json!({"capabilities":{"positionEncoding":"utf-8"}});
        assert_eq!(
            PositionEncoding::from_initialize_result(&utf8),
            PositionEncoding::Utf8
        );
        let legacy = json!({"capabilities":{},"offsetEncoding":"utf-8"});
        assert_eq!(
            PositionEncoding::from_initialize_result(&legacy),
            PositionEncoding::Utf8
        );
        assert_eq!(
            PositionEncoding::from_initialize_result(&json!({"capabilities":{}})),
            PositionEncoding::Utf16
        );
        assert_eq!(
            PositionEncoding::from_initialize_result(
                &json!({"capabilities":{"positionEncoding":"ebcdic"}})
            ),
            PositionEncoding::Utf16
        );
    }

    #[test]
    fn utf16_columns_convert_both_ways() {
        // a | é (2 bytes, 1 unit) | 😀 (4 bytes, 2 units) | b
        let line = "a\u{e9}\u{1F600}b";
        let utf16 = PositionEncoding::Utf16;
        assert_eq!(utf16.character_for_byte(line, 0), 0);
        assert_eq!(utf16.character_for_byte(line, 1), 1);
        assert_eq!(utf16.character_for_byte(line, 3), 2);
        assert_eq!(utf16.character_for_byte(line, 7), 4);
        assert_eq!(utf16.character_for_byte(line, 8), 5);
        // Inside a character: its start. Past the end: the end.
        assert_eq!(utf16.character_for_byte(line, 2), 1);
        assert_eq!(utf16.character_for_byte(line, 5), 2);
        assert_eq!(utf16.character_for_byte(line, 99), 5);

        assert_eq!(utf16.byte_for_character(line, 0), 0);
        assert_eq!(utf16.byte_for_character(line, 1), 1);
        assert_eq!(utf16.byte_for_character(line, 2), 3);
        // The second half of the surrogate pair: the character's start.
        assert_eq!(utf16.byte_for_character(line, 3), 3);
        assert_eq!(utf16.byte_for_character(line, 4), 7);
        assert_eq!(utf16.byte_for_character(line, 5), 8);
        assert_eq!(utf16.byte_for_character(line, 99), 8);

        for byte in [0, 1, 3, 7, 8] {
            let character = utf16.character_for_byte(line, byte);
            assert_eq!(utf16.byte_for_character(line, character), byte);
        }
    }

    #[test]
    fn utf8_and_utf32_columns_convert() {
        let line = "a\u{e9}\u{1F600}b";
        let utf8 = PositionEncoding::Utf8;
        assert_eq!(utf8.character_for_byte(line, 3), 3);
        assert_eq!(utf8.character_for_byte(line, 2), 1);
        assert_eq!(utf8.byte_for_character(line, 3), 3);
        assert_eq!(utf8.byte_for_character(line, 2), 1);
        assert_eq!(utf8.byte_for_character(line, 99), 8);

        let utf32 = PositionEncoding::Utf32;
        assert_eq!(utf32.character_for_byte(line, 7), 3);
        assert_eq!(utf32.byte_for_character(line, 3), 7);
        assert_eq!(utf32.byte_for_character(line, 99), 8);
    }

    fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Range {
        Range {
            start: Position {
                line: l1,
                character: c1,
            },
            end: Position {
                line: l2,
                character: c2,
            },
        }
    }

    #[test]
    fn parses_every_shape_of_location_result() {
        assert!(parse_locations(&Value::Null).is_empty());
        assert!(parse_locations(&json!([])).is_empty());

        let one = json!({"uri":"file:///a.c","range":{"start":{"line":1,"character":2},"end":{"line":1,"character":5}}});
        assert_eq!(
            parse_locations(&one),
            vec![Location {
                uri: "file:///a.c".to_string(),
                range: range(1, 2, 1, 5),
                container_name: None,
            }]
        );

        let list = json!([
            {"uri":"file:///a.c","containerName":"main","range":{"start":{"line":1,"character":2},"end":{"line":1,"character":5}}},
            {"not":"a location"},
            {"targetUri":"file:///b.h",
             "targetRange":{"start":{"line":3,"character":0},"end":{"line":9,"character":1}},
             "targetSelectionRange":{"start":{"line":4,"character":7},"end":{"line":4,"character":11}}},
            {"targetUri":"file:///c.h",
             "targetRange":{"start":{"line":3,"character":0},"end":{"line":9,"character":1}}}
        ]);
        let parsed = parse_locations(&list);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].container_name.as_deref(), Some("main"));
        assert_eq!(parsed[1].uri, "file:///b.h");
        assert_eq!(parsed[1].range, range(4, 7, 4, 11));
        assert_eq!(parsed[2].range, range(3, 0, 9, 1));
    }

    #[test]
    fn parses_hover_in_all_three_shapes() {
        let markup = json!({"contents":{"kind":"plaintext","value":"function f"},
            "range":{"start":{"line":1,"character":2},"end":{"line":1,"character":3}}});
        assert_eq!(
            parse_hover(&markup),
            Some(Hover {
                text: "function f".to_string(),
                markdown: false,
                range: Some(range(1, 2, 1, 3)),
            })
        );

        let markdown = json!({"contents":{"kind":"markdown","value":"### f"}});
        assert_eq!(
            parse_hover(&markdown),
            Some(Hover {
                text: "### f".to_string(),
                markdown: true,
                range: None,
            })
        );

        let marked = json!({"contents":"plain **marked** string"});
        assert_eq!(
            parse_hover(&marked).map(|h| h.text),
            Some("plain **marked** string".to_string())
        );

        let code = json!({"contents":{"language":"cpp","value":"int f();"}});
        assert_eq!(
            parse_hover(&code).map(|h| h.text),
            Some("```cpp\nint f();\n```".to_string())
        );

        let list = json!({"contents":[{"language":"c","value":"int x;"}, "a variable", 7]});
        assert_eq!(
            parse_hover(&list).map(|h| h.text),
            Some("```c\nint x;\n```\n\na variable".to_string())
        );
    }

    #[test]
    fn hover_with_nothing_to_show_is_none() {
        assert_eq!(parse_hover(&Value::Null), None);
        assert_eq!(parse_hover(&json!({})), None);
        assert_eq!(parse_hover(&json!({"contents":[]})), None);
        assert_eq!(
            parse_hover(&json!({"contents":{"kind":"markdown","value":"  \n"}})),
            None
        );
        assert_eq!(parse_hover(&json!({"contents":{"kind":"markdown"}})), None);
    }

    #[test]
    fn hover_summary_prefers_the_declaration() {
        let hover = Hover {
            text: "### function `total_area`  \n\n---\n→ `double`  \nParameters:  \n- `const Shape & a`  \n\n---\n```cpp\n// In namespace probe\ndouble total_area(const Shape &a,   const Shape &b)\n```".to_string(),
            markdown: true,
            range: None,
        };
        assert_eq!(
            hover.summary(),
            "double total_area(const Shape &a, const Shape &b)"
        );

        let macro_hover = Hover {
            text: "### macro `SQUARE`  \n\n---\n```cpp\n#define SQUARE(x) ((x) * (x))\n\n// Expands to\n((1.5) * (1.5))\n```".to_string(),
            markdown: true,
            range: None,
        };
        assert_eq!(macro_hover.summary(), "#define SQUARE(x) ((x) * (x))");
    }

    #[test]
    fn hover_summary_falls_back_to_the_first_line() {
        let heading_only = Hover {
            text: "\n### variable `count`\n\nType: `int`".to_string(),
            markdown: true,
            range: None,
        };
        assert_eq!(heading_only.summary(), "variable count");

        let plain = Hover {
            text: "function total_area\n\n→ double".to_string(),
            markdown: false,
            range: None,
        };
        assert_eq!(plain.summary(), "function total_area");

        let comment_only_block = Hover {
            text: "### thing\n```cpp\n// nothing but a comment\n```".to_string(),
            markdown: true,
            range: None,
        };
        assert_eq!(comment_only_block.summary(), "thing");
    }

    #[test]
    fn hover_plain_text_drops_the_markup() {
        let hover = Hover {
            text: "### function `f`  \n\n---\n→ `int`  \n\n---\n```cpp\n// In namespace n\nint f()\n```".to_string(),
            markdown: true,
            range: None,
        };
        assert_eq!(
            hover.plain_text(),
            "function f\n\n→ int\n\n// In namespace n\nint f()"
        );
    }

    #[test]
    fn parses_both_symbol_shapes() {
        let result = json!([
            {"name":"total_area","kind":12,"containerName":"probe",
             "location":{"uri":"file:///lib/shape.cpp","range":{"start":{"line":9,"character":7},"end":{"line":9,"character":17}}}},
            {"name":"Shape","kind":5,"containerName":"","location":{"uri":"file:///lib/shape.h"}},
            {"name":"broken"},
            {"kind":5,"location":{"uri":"file:///x"}}
        ]);
        let symbols = parse_symbols(&result);
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].name, "total_area");
        assert_eq!(symbols[0].container_name.as_deref(), Some("probe"));
        assert_eq!(symbols[0].range, Some(range(9, 7, 9, 17)));
        assert_eq!(symbol_kind_name(symbols[0].kind), "function");
        assert_eq!(symbols[1].container_name, None);
        assert_eq!(symbols[1].range, None);
        assert!(parse_symbols(&Value::Null).is_empty());
    }

    #[test]
    fn parses_progress_notifications() {
        let begin = json!({"token":"backgroundIndexProgress","value":{"kind":"begin","title":"indexing","percentage":0}});
        assert_eq!(
            parse_progress(&begin),
            Some(Progress {
                token: BACKGROUND_INDEX_TOKEN.to_string(),
                kind: ProgressKind::Begin,
                title: Some("indexing".to_string()),
                message: None,
                percentage: Some(0),
            })
        );
        let report = json!({"token":7,"value":{"kind":"report","message":"3/6","percentage":50}});
        let parsed = parse_progress(&report).expect("report");
        assert_eq!(parsed.token, "7");
        assert_eq!(parsed.kind, ProgressKind::Report);
        assert_eq!(
            parsed.message.as_deref().and_then(parse_fraction),
            Some((3, 6))
        );
        assert_eq!(
            parse_progress(&json!({"token":"t","value":{"kind":"end"}})).map(|p| p.kind),
            Some(ProgressKind::End)
        );
        assert_eq!(
            parse_progress(&json!({"token":"t","value":{"kind":"odd"}})),
            None
        );
        assert_eq!(parse_progress(&json!({"value":{"kind":"end"}})), None);
        assert_eq!(parse_progress(&Value::Null), None);
    }

    #[test]
    fn parses_fractions() {
        assert_eq!(parse_fraction("3/6"), Some((3, 6)));
        assert_eq!(parse_fraction(" 10 / 250 "), Some((10, 250)));
        assert_eq!(parse_fraction("three of six"), None);
        assert_eq!(parse_fraction("3/"), None);
    }
}
