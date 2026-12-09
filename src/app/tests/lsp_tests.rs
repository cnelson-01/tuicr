//! Code intelligence in the diff, against a scripted language server:
//! which symbol a lookup takes, the position it asks about, where answers
//! go, and the `:lsp` commands. No clangd, cmake or network is involved.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::app::*;
use crate::handler::handle_command_action;
use crate::input::Action;
use crate::lsp::StateDir;
use crate::lsp::cmake::CmakeOutcome;
use crate::lsp::fake::FakeServer;
use crate::lsp::uri::path_to_uri;
use crate::model::{FileStatus, LineOrigin};
use crate::vcs::traits::VcsType;

struct DummyVcs {
    info: VcsInfo,
}

impl VcsBackend for DummyVcs {
    fn info(&self) -> &VcsInfo {
        &self.info
    }

    fn get_working_tree_diff(&self, _highlighter: &SyntaxHighlighter) -> Result<Vec<DiffFile>> {
        Err(TuicrError::NoChanges)
    }

    fn fetch_context_lines(
        &self,
        _file_path: &Path,
        _file_status: FileStatus,
        _ref_commit: Option<&str>,
        _start_line: u32,
        _end_line: u32,
    ) -> Result<Vec<DiffLine>> {
        Ok(Vec::new())
    }

    fn file_line_count(
        &self,
        _file_path: &Path,
        _file_status: FileStatus,
        _ref_commit: Option<&str>,
    ) -> Result<u32> {
        Ok(0)
    }
}

// The reviewed revision of `src/main.cpp`. Line 4 holds one identifier,
// line 5 three, and line 7 has a tab and non-ASCII text in front of its
// one identifier.
const MAIN_CPP: &str = "#include \"shape.h\"\n\nint main() {\n\tint w = 3;\n\treturn total_area(w, 2) + scale(w);\n}\n\t/* \u{17e}lu\u{165}ou\u{10d}k\u{fd} k\u{16f}\u{148} */ total_area(1, 2);\n";
const SHAPE_H: &str = "#pragma once\nint total_area(int a, int b);\nint scale(int v);\n";
const OTHER_CPP: &str = "int total_area(int a, int b) {\n\treturn a * b;\n}\n";

/// The diff's files, by the path the diff shows.
const MAIN: &str = "src/main.cpp";
const HEADER: &str = "src/shape.h";
const README: &str = "README.md";

/// A worktree on disk: the files the diff talks about, and one it does not.
struct Repo {
    dir: tempfile::TempDir,
    /// The root with symlinks resolved, as the client spells it.
    root: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("src")).expect("mkdir");
        let root = std::fs::canonicalize(&root).expect("canonical root");
        std::fs::write(root.join("src/main.cpp"), MAIN_CPP).expect("write");
        std::fs::write(root.join("src/shape.h"), SHAPE_H).expect("write");
        std::fs::write(root.join("src/other.cpp"), OTHER_CPP).expect("write");
        std::fs::write(root.join("README.md"), "# readme\ntotal_area is here\n").expect("write");
        Self { dir, root }
    }

    fn uri(&self, rel: &str) -> String {
        path_to_uri(&self.root.join(rel)).expect("uri")
    }

    fn state_base(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    /// The location of `name` on line `line` (from one) of a file on disk.
    fn location(&self, rel: &str, line: u32, name: &str) -> Value {
        let text = std::fs::read_to_string(self.root.join(rel)).expect("read");
        let source = text.lines().nth(line as usize - 1).expect("line");
        let start = source.find(name).expect("name on line");
        json!({
            "uri": self.uri(rel),
            "range": {
                "start": { "line": line - 1, "character": start },
                "end": { "line": line - 1, "character": start + name.len() },
            }
        })
    }
}

fn line(origin: LineOrigin, raw: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
    DiffLine {
        origin,
        // What the diff shows: tabs expanded, as the parsers leave them.
        content: raw.replace('\t', "    "),
        raw_content: raw.contains('\t').then(|| raw.to_string()),
        old_lineno: old,
        new_lineno: new,
        highlighted_spans: None,
    }
}

fn diff_file(path: &str, lines: Vec<DiffLine>) -> DiffFile {
    let old_count = lines.iter().filter(|l| l.old_lineno.is_some()).count() as u32;
    let new_count = lines.iter().filter(|l| l.new_lineno.is_some()).count() as u32;
    let hunks = vec![DiffHunk {
        header: format!("@@ -1,{old_count} +1,{new_count} @@"),
        lines,
        old_start: 1,
        old_count,
        new_start: 1,
        new_count,
    }];
    let content_hash = DiffFile::compute_content_hash(&hunks);
    DiffFile {
        old_path: Some(PathBuf::from(path)),
        new_path: Some(PathBuf::from(path)),
        status: FileStatus::Modified,
        hunks,
        is_binary: false,
        is_too_large: false,
        is_commit_message: false,
        content_hash,
    }
}

/// The diff under review: `src/main.cpp` (with one removed line), the
/// header, and a file that is not C or C++.
fn diff_files() -> Vec<DiffFile> {
    use LineOrigin::{Addition, Context, Deletion};
    let source: Vec<&str> = MAIN_CPP.lines().collect();
    let header: Vec<&str> = SHAPE_H.lines().collect();
    vec![
        diff_file(
            "src/main.cpp",
            vec![
                line(Context, source[0], Some(1), Some(1)),
                line(Context, source[1], Some(2), Some(2)),
                line(Context, source[2], Some(3), Some(3)),
                line(Deletion, "\treturn legacy_area(7);", Some(4), None),
                line(Addition, source[3], None, Some(4)),
                line(Addition, source[4], None, Some(5)),
                line(Context, source[5], Some(5), Some(6)),
                line(Addition, source[6], None, Some(7)),
            ],
        ),
        diff_file(
            "src/shape.h",
            vec![
                line(Context, header[0], Some(1), Some(1)),
                line(Addition, header[1], None, Some(2)),
                line(Context, header[2], Some(2), Some(3)),
            ],
        ),
        diff_file(
            "README.md",
            vec![
                line(Context, "# readme", Some(1), Some(1)),
                line(Addition, "total_area is here", None, Some(2)),
            ],
        ),
    ]
}

fn build_app(root: PathBuf, files: Vec<DiffFile>) -> App {
    let vcs_info = VcsInfo {
        root_path: root,
        head_commit: "head".to_string(),
        branch_name: Some("main".to_string()),
        vcs_type: VcsType::Git,
    };
    let session = ReviewSession::new(
        vcs_info.root_path.clone(),
        vcs_info.head_commit.clone(),
        vcs_info.branch_name.clone(),
        SessionDiffSource::WorkingTree,
    );
    let mut app = App::build(
        Box::new(DummyVcs {
            info: vcs_info.clone(),
        }),
        vcs_info,
        Theme::dark(),
        None,
        false,
        files,
        session,
        DiffSource::WorkingTree,
        InputMode::Normal,
        Vec::new(),
        None,
        None,
    )
    .expect("failed to build test app");
    app.focused_panel = FocusedPanel::Diff;
    app.rebuild_annotations();
    app
}

/// An app reviewing `repo`, whose language server is `server`.
fn app_for(repo: &Repo, server: &FakeServer) -> App {
    app_with_files(repo, server, diff_files())
}

fn app_with_files(repo: &Repo, server: &FakeServer, files: Vec<DiffFile>) -> App {
    let mut app = build_app(repo.root.clone(), files);
    let server = server.clone();
    app.lsp
        .use_test_server(repo.state_base(), Box::new(move || server.connector()));
    app
}

/// The index of the diff's file `path`. The app orders the files itself.
fn file_index(app: &App, path: &str) -> usize {
    app.diff_files
        .iter()
        .position(|file| file.display_path() == Path::new(path))
        .expect("the file is in the diff")
}

fn row(app: &App, path: &str, new: Option<u32>, old: Option<u32>) -> usize {
    let file_idx = file_index(app, path);
    app.line_annotations
        .iter()
        .position(|annotation| match annotation {
            AnnotatedLine::DiffLine {
                file_idx: idx,
                old_lineno,
                new_lineno,
                ..
            }
            | AnnotatedLine::SideBySideLine {
                file_idx: idx,
                old_lineno,
                new_lineno,
                ..
            } => {
                *idx == file_idx
                    && new.is_none_or(|n| *new_lineno == Some(n))
                    && old.is_none_or(|o| *old_lineno == Some(o) && new_lineno.is_none())
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("the row is not in the diff: {:#?}", app.line_annotations))
}

/// Put the cursor on new-side line `new` of the diff's file `path`.
fn cursor_on(app: &mut App, path: &str, new: u32) {
    app.diff_state.cursor_line = row(app, path, Some(new), None);
    app.diff_state.current_file_idx = file_index(app, path);
}

/// Put the cursor on the removed line that was old-side line `old`.
fn cursor_on_removed(app: &mut App, path: &str, old: u32) {
    app.diff_state.cursor_line = row(app, path, None, Some(old));
    app.diff_state.current_file_idx = file_index(app, path);
}

/// Run the main loop's poll until `done`.
fn pump(app: &mut App, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll_lsp();
        if done(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the app never got there; message: {:?}, mode: {:?}",
            app.message.as_ref().map(|m| &m.content),
            app.input_mode
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Poll until the request in flight has been answered and applied.
fn settle(app: &mut App) {
    pump(app, |app| app.lsp.pending().is_none());
}

fn message(app: &App) -> &str {
    app.message
        .as_ref()
        .map(|m| m.content.as_str())
        .unwrap_or("")
}

fn run_command(app: &mut App, command: &str) {
    app.enter_command_mode();
    app.command_buffer = command.to_string();
    handle_command_action(app, Action::SubmitInput);
}

/// The one request sent with `method`, once it has been sent.
fn sent(server: &FakeServer, method: &str) -> Value {
    server
        .wait_for_method(method, 1)
        .pop()
        .expect("the request")
}

fn position_of(request: &Value) -> (u64, u64) {
    let position = &request["params"]["position"];
    (
        position["line"].as_u64().expect("line"),
        position["character"].as_u64().expect("character"),
    )
}

fn hover(text: &str) -> Value {
    json!({ "contents": { "kind": "markdown", "value": text } })
}

fn picker(app: &App) -> &ChoicePrompt {
    assert_eq!(app.input_mode, InputMode::Confirm);
    assert_eq!(app.pending_confirm, Some(ConfirmAction::Choice));
    app.pending_choice.as_ref().expect("the symbol picker")
}

// ── Nothing happens until asked ─────────────────────────────────────────

#[test]
fn nothing_of_code_intelligence_exists_until_a_lookup() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    cursor_on(&mut app, MAIN, 4);
    assert!(app.lsp_hints_apply(), "the hint needs only the file name");
    assert!(!app.poll_lsp(), "nothing to poll, nothing to redraw");
    assert!(app.lsp_activity().is_none());
    app.lsp_head_moved();

    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
    assert!(!repo.state_base().exists());

    // A click is remembered, and still starts nothing.
    app.note_diff_click(SelPoint {
        annotation_idx: app.diff_state.cursor_line,
        char_offset: 8,
        side: LineSide::New,
    });
    app.shutdown_lsp();
    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
}

// ── Which symbol ────────────────────────────────────────────────────────

#[test]
fn a_line_with_one_identifier_is_looked_up_at_once() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/hover" => Some(hover("```cpp\nint w\n```")),
        _ => None,
    });
    let mut app = app_for(&repo, &server);

    // `int w = 3;`: `int` is a keyword and `3` a number, so `w` it is.
    cursor_on(&mut app, MAIN, 4);
    app.lsp_info(None, false);

    let pending = app.lsp.pending().expect("a request in flight");
    assert_eq!(pending.symbol, "w");
    assert!(!pending.by_name);
    assert_eq!(app.input_mode, InputMode::Normal, "no picker");
    let (label, _) = app
        .lsp_activity()
        .expect("the spinner has something to say");
    assert!(label.starts_with("Info on w\u{2026}"), "{label}");

    let request = sent(&server, "textDocument/hover");
    assert_eq!(
        request["params"]["textDocument"]["uri"],
        json!(repo.uri("src/main.cpp"))
    );
    // Line 4, and the column in the file's own text: after the one tab.
    assert_eq!(position_of(&request), (3, 5));

    settle(&mut app);
    assert_eq!(message(&app), "int w");
    assert!(app.lsp_activity().is_none());
}

#[test]
fn several_identifiers_open_a_picker_and_one_key_chooses() {
    let repo = Repo::new();
    let shape = repo.location("src/shape.h", 3, "scale");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([shape])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);

    // `return total_area(w, 2) + scale(w);`
    cursor_on(&mut app, MAIN, 5);
    app.lsp_definition(None);

    let prompt = picker(&app);
    assert_eq!(prompt.title, "Definition of which symbol?");
    let offered: Vec<(char, &str)> = prompt
        .options
        .iter()
        .map(|option| (option.key, option.description.as_str()))
        .collect();
    // `return` is a keyword, `2` a number, and `w` is offered once.
    assert_eq!(
        offered,
        vec![('1', "total_area"), ('2', "w"), ('3', "scale")]
    );
    assert_eq!(prompt.default, '1', "Enter takes the first");
    assert!(
        app.lsp.pending().is_none(),
        "nothing is asked before the choice"
    );
    assert!(server.launches().is_empty());

    app.choose('3');
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(app.lsp.pending().expect("request").symbol, "scale");
    let request = sent(&server, "textDocument/definition");
    let column = MAIN_CPP.lines().nth(4).unwrap().find("scale").unwrap() as u64;
    assert_eq!(position_of(&request), (4, column));

    // The header is in the diff: the cursor goes to the declaration.
    settle(&mut app);
    assert_eq!(app.diff_state.current_file_idx, file_index(&app, HEADER));
    assert_eq!(app.get_line_at_cursor(), Some((3, LineSide::New)));
    assert_eq!(
        message(&app),
        "Definition of scale: src/shape.h:3 (no compile database, results cover open files only)"
    );
}

#[test]
fn enter_takes_the_first_symbol_and_esc_cancels_the_picker() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 5);

    app.lsp_usages(None);
    assert_eq!(picker(&app).title, "Usages of which symbol?");
    app.cancel_choice();
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.lsp.pending().is_none());
    assert!(server.launches().is_empty(), "cancelling asks nothing");
    // A key pressed after the picker closed does nothing.
    app.choose('1');
    assert!(app.lsp.pending().is_none());

    app.lsp_usages(None);
    app.choose_default();
    assert_eq!(app.lsp.pending().expect("request").symbol, "total_area");

    // A key that is not on offer leaves the picker open.
    app.lsp_usages(None);
    app.choose('9');
    assert_eq!(picker(&app).options.len(), 3);
}

#[test]
fn the_identifier_under_the_last_click_wins_over_the_picker() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 5);
    let cursor = app.diff_state.cursor_line;
    let shown = app
        .content_for_side(cursor, LineSide::New)
        .expect("row text")
        .to_string();

    // A click in the middle of the second `w`, counted in the row as
    // displayed (tab expanded to four spaces).
    let second_w = shown.rfind('w').expect("w");
    app.note_diff_click(SelPoint {
        annotation_idx: cursor,
        char_offset: second_w,
        side: LineSide::New,
    });
    app.lsp_usages(None);

    assert_eq!(app.input_mode, InputMode::Normal, "no picker");
    assert_eq!(app.lsp.pending().expect("request").symbol, "w");
    let request = sent(&server, "textDocument/references");
    // The second `w` of the file's line, not the first and not the
    // displayed column.
    let column = MAIN_CPP.lines().nth(4).unwrap().rfind('w').unwrap() as u64;
    assert_eq!(position_of(&request), (4, column));
    assert_ne!(column as usize, second_w);
    assert_eq!(
        request["params"]["context"]["includeDeclaration"],
        json!(true)
    );

    // A click on another row says nothing about this one.
    app.note_diff_click(SelPoint {
        annotation_idx: cursor + 1,
        char_offset: 0,
        side: LineSide::New,
    });
    app.lsp_usages(None);
    assert_eq!(picker(&app).options.len(), 3);
    app.cancel_choice();

    // Nor does a click on whitespace.
    app.note_diff_click(SelPoint {
        annotation_idx: cursor,
        char_offset: 1,
        side: LineSide::New,
    });
    app.lsp_usages(None);
    assert_eq!(picker(&app).options.len(), 3);
}

#[test]
fn a_name_on_the_command_line_picks_the_symbol() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/hover" => Some(hover(
            "### function `scale`\n\nScales a value.\n\n---\n```cpp\nint scale(int v)\n```",
        )),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 5);

    run_command(&mut app, "info scale");
    assert_eq!(
        app.input_mode,
        InputMode::Normal,
        "no picker, no command line"
    );
    assert_eq!(app.lsp.pending().expect("request").symbol, "scale");
    settle(&mut app);
    // The declaration is the summary, and there is more to read.
    assert_eq!(message(&app), "int scale(int v)  (:info! shows all)");

    // `:hover` is the same command, and a qualified name means its last
    // part.
    run_command(&mut app, "hover ns::scale");
    assert_eq!(app.lsp.pending().expect("request").symbol, "scale");
    settle(&mut app);

    // `:info!` opens the whole text.
    run_command(&mut app, "info! scale");
    settle(&mut app);
    assert_eq!(app.input_mode, InputMode::MessageDetails);
    let (title, text) = app.details_content().expect("the full text");
    assert_eq!(title, "Info on scale");
    assert!(text.contains("Scales a value."), "{text}");
    assert!(text.contains("int scale(int v)"), "{text}");
    app.toggle_help();
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.details.is_none());
}

#[test]
fn a_name_that_is_not_on_the_line_is_looked_up_across_the_project() {
    let repo = Repo::new();
    let other = repo.uri("src/other.cpp");
    let server = FakeServer::new(move |method, _| match method {
        "workspace/symbol" => Some(json!([
            { "name": "total_area", "kind": 12, "location": { "uri": other, "range": {
                "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 14 } } } },
            { "name": "total_area_of", "kind": 12, "location": { "uri": other, "range": {
                "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 3 } } } },
        ])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    run_command(&mut app, "def total_area");
    let pending = app.lsp.pending().expect("request");
    assert!(pending.by_name);
    let request = sent(&server, "workspace/symbol");
    assert_eq!(request["params"]["query"], json!("total_area"));
    assert!(server.sent_with("textDocument/definition").is_empty());

    // Only the exact name, and the file is outside the diff: a list.
    settle(&mut app);
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(
        app.find.title.as_deref(),
        Some("Symbols named total_area (1)")
    );
    assert_eq!(app.find.hits[0].path, PathBuf::from("src/other.cpp"));
    assert_eq!(app.find.hits[0].text, "int total_area(int a, int b) {");
}

// ── The position asked about ────────────────────────────────────────────

#[test]
fn the_column_is_counted_in_the_file_not_in_the_displayed_row() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    // `\t/* žluťoučký kůň */ total_area(1, 2);`: a tab and two-byte
    // characters in front of the identifier.
    cursor_on(&mut app, MAIN, 7);
    app.lsp_definition(None);
    assert_eq!(app.lsp.pending().expect("request").symbol, "total_area");

    let request = sent(&server, "textDocument/definition");
    let file_line = MAIN_CPP.lines().nth(6).unwrap();
    let in_file = file_line.find("total_area").unwrap();
    let shown = app
        .content_for_side(app.diff_state.cursor_line, LineSide::New)
        .unwrap();
    let in_row = shown.find("total_area").unwrap();
    let in_chars = file_line[..in_file].chars().count();
    assert_eq!(position_of(&request), (6, in_file as u64));
    assert_ne!(in_file, in_row, "the tab makes the displayed row longer");
    assert_ne!(
        in_file, in_chars,
        "the accents make bytes and characters differ"
    );

    // The server was given the file's text, tab and all.
    let opened = sent(&server, "textDocument/didOpen");
    assert_eq!(opened["params"]["textDocument"]["text"], json!(MAIN_CPP));
    assert_eq!(opened["params"]["textDocument"]["languageId"], json!("cpp"));
}

#[test]
fn a_utf16_server_is_given_utf16_columns() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    server.set_capabilities(json!({}));
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_definition(None);

    let request = sent(&server, "textDocument/definition");
    let file_line = MAIN_CPP.lines().nth(6).unwrap();
    let before = &file_line[..file_line.find("total_area").unwrap()];
    assert_eq!(
        position_of(&request),
        (6, before.encode_utf16().count() as u64)
    );
}

#[test]
fn a_file_that_no_longer_matches_the_diff_is_refused() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    // The file changed on disk after the diff was read.
    std::fs::write(repo.root.join("src/main.cpp"), "int main() {}\n").expect("write");
    app.lsp_definition(None);

    assert!(app.lsp.pending().is_none());
    assert_eq!(
        message(&app),
        "`w` is not on line 4 of src/main.cpp: the file no longer matches the diff (:e reloads it)"
    );
    assert!(server.launches().is_empty(), "nothing was started for it");
}

#[test]
fn a_committed_revision_is_read_from_git_not_from_the_worktree() {
    let repo = Repo::new();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo.root)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if git(&["init", "--quiet"]).is_none() {
        eprintln!("skipping: git is not available");
        return;
    }
    git(&["config", "user.email", "test@example.com"]).expect("config");
    git(&["config", "user.name", "test"]).expect("config");
    git(&["add", "-A"]).expect("add");
    git(&[
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "-m",
        "first",
    ])
    .expect("commit");
    let sha = git(&["rev-parse", "HEAD"]).expect("rev-parse");
    let status_before = git(&["status", "--porcelain", "--ignored"]).expect("status");

    // The worktree moves on; the review is of the commit.
    let edited = format!("// a new first line\n{MAIN_CPP}");
    std::fs::write(repo.root.join("src/main.cpp"), &edited).expect("write");
    let status_edited = git(&["status", "--porcelain", "--ignored"]).expect("status");

    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    app.diff_source = DiffSource::CommitRange(vec![sha]);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);

    assert_eq!(app.lsp.pending().expect("request").symbol, "w");
    let opened = sent(&server, "textDocument/didOpen");
    assert_eq!(opened["params"]["textDocument"]["text"], json!(MAIN_CPP));
    assert_eq!(
        position_of(&sent(&server, "textDocument/definition")),
        (3, 5)
    );

    // Reading the revision left the repository as it was.
    assert_ne!(status_before, status_edited);
    assert_eq!(
        git(&["status", "--porcelain", "--ignored"]).expect("status"),
        status_edited
    );
    assert!(!repo.root.join(".cache").exists());
}

// ── Rows only the old side has ──────────────────────────────────────────

#[test]
fn a_removed_line_is_looked_up_by_name() {
    let repo = Repo::new();
    let other = repo.uri("src/other.cpp");
    let server = FakeServer::new(move |method, _| match method {
        "workspace/symbol" => Some(json!([
            { "name": "legacy_area", "kind": 12, "containerName": "geo", "location": {
                "uri": other, "range": {
                    "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 14 } } } },
            { "name": "legacy_area", "kind": 12, "location": { "uri": other, "range": {
                "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 1 } } } },
        ])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);

    // `return legacy_area(7);` exists in the old revision only.
    cursor_on_removed(&mut app, MAIN, 4);
    app.lsp_usages(None);

    let pending = app.lsp.pending().expect("request");
    assert_eq!(pending.symbol, "legacy_area");
    assert!(pending.by_name);
    let request = sent(&server, "workspace/symbol");
    assert_eq!(request["params"]["query"], json!("legacy_area"));

    settle(&mut app);
    assert!(server.sent_with("textDocument/references").is_empty());
    assert!(server.sent_with("textDocument/didOpen").is_empty());
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(
        app.find.title.as_deref(),
        Some("Symbols named legacy_area (2)")
    );
    assert_eq!(app.find.hits.len(), 2);
}

#[test]
fn the_old_pane_of_a_changed_row_is_looked_up_by_name_in_side_by_side() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let source: Vec<&str> = MAIN_CPP.lines().collect();
    let files = vec![diff_file(
        "src/main.cpp",
        vec![
            line(LineOrigin::Context, source[2], Some(3), Some(3)),
            line(
                LineOrigin::Deletion,
                "\treturn legacy_area(7);",
                Some(4),
                None,
            ),
            line(LineOrigin::Addition, source[3], None, Some(4)),
        ],
    )];
    let mut app = app_with_files(&repo, &server, files);
    app.diff_view_mode = DiffViewMode::SideBySide;
    app.rebuild_annotations();

    // The removed line and the added line share a row.
    let paired = app
        .line_annotations
        .iter()
        .position(|annotation| {
            matches!(
                annotation,
                AnnotatedLine::SideBySideLine {
                    file_idx: 0,
                    old_lineno: Some(4),
                    new_lineno: Some(4),
                    ..
                }
            )
        })
        .expect("the paired row");
    app.diff_state.cursor_line = paired;

    app.cursor_side = LineSide::Old;
    app.lsp_definition(None);
    let pending = app.lsp.pending().expect("request");
    assert_eq!(
        (pending.symbol.as_str(), pending.by_name),
        ("legacy_area", true)
    );

    app.cursor_side = LineSide::New;
    app.lsp_definition(None);
    let pending = app.lsp.pending().expect("request");
    assert_eq!((pending.symbol.as_str(), pending.by_name), ("w", false));

    // A click in the old pane beats the keyboard's side.
    let shown = app.content_for_side(paired, LineSide::Old).unwrap();
    let char_offset = shown.find("legacy_area").unwrap() + 2;
    app.note_diff_click(SelPoint {
        annotation_idx: paired,
        char_offset,
        side: LineSide::Old,
    });
    app.lsp_definition(None);
    assert_eq!(app.lsp.pending().expect("request").symbol, "legacy_area");
}

// ── Where answers go ────────────────────────────────────────────────────

#[test]
fn a_definition_outside_the_diff_is_listed_and_opens_in_the_editor() {
    let repo = Repo::new();
    let definition = repo.location("src/other.cpp", 1, "total_area");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([definition])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    let cursor = app.diff_state.cursor_line;
    app.lsp_definition(None);
    settle(&mut app);

    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Definition of total_area"));
    assert_eq!(
        app.find.note.as_deref(),
        Some("no compile database, results cover open files only")
    );
    assert_eq!(
        app.find.hits,
        vec![FindHit {
            path: PathBuf::from("src/other.cpp"),
            line: 1,
            column: 5,
            text: "int total_area(int a, int b) {".to_string(),
        }]
    );
    assert_eq!(app.diff_state.cursor_line, cursor, "the diff did not move");

    // Enter: the file is not in the diff, so the editor gets it, at the
    // symbol's line and column.
    app.find_open_selected(false);
    assert_eq!(app.input_mode, InputMode::Normal);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(target.path, repo.root.join("src/other.cpp"));
    assert_eq!((target.line, target.column), (Some(1), Some(5)));
    let command = crate::editor::EditorCommand::from_editor("hx", &target);
    assert_eq!(
        command.args,
        vec![std::ffi::OsString::from(format!(
            "{}:1:5",
            repo.root.join("src/other.cpp").display()
        ))]
    );
}

#[test]
fn a_definition_on_the_cursor_line_says_so() {
    let repo = Repo::new();
    let here = repo.location("src/main.cpp", 4, "w");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([here])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    let cursor = app.diff_state.cursor_line;
    app.lsp_definition(None);
    settle(&mut app);

    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(app.diff_state.cursor_line, cursor);
    assert_eq!(
        message(&app),
        "`w` is defined on this line (no compile database, results cover open files only)"
    );
}

#[test]
fn several_definitions_are_listed_even_inside_the_diff() {
    let repo = Repo::new();
    let first = repo.location("src/shape.h", 2, "total_area");
    let second = repo.location("src/other.cpp", 1, "total_area");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([first, second])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_definition(None);
    settle(&mut app);

    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Definition of total_area"));
    assert_eq!(app.find.hits.len(), 2);

    // Enter on the hit in the diff jumps there instead of leaving tuicr.
    app.find_open_selected(false);
    assert!(app.take_pending_editor_target().is_none());
    assert_eq!(app.diff_state.current_file_idx, file_index(&app, HEADER));
    assert_eq!(app.get_line_at_cursor(), Some((2, LineSide::New)));

    // `e` opens the editor even so.
    app.reopen_find_results();
    app.find_open_selected(true);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(target.path, repo.root.join("src/shape.h"));
    assert_eq!((target.line, target.column), (Some(2), Some(5)));
}

#[test]
fn no_definition_is_a_message() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        "textDocument/references" => Some(Value::Null),
        "textDocument/hover" => Some(Value::Null),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(
        message(&app),
        "No definition found for `w` (no compile database, results cover open files only)"
    );

    app.lsp_usages(None);
    settle(&mut app);
    assert_eq!(
        message(&app),
        "No usages of `w` found (no compile database, results cover open files only)"
    );

    app.lsp_info(None, false);
    settle(&mut app);
    assert_eq!(message(&app), "No information for `w`");
}

#[test]
fn usages_are_listed_with_the_symbol_and_the_count() {
    let repo = Repo::new();
    let uses = vec![
        repo.location("src/shape.h", 2, "total_area"),
        repo.location("src/main.cpp", 5, "total_area"),
        repo.location("src/main.cpp", 7, "total_area"),
        repo.location("src/other.cpp", 1, "total_area"),
    ];
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!(uses)),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_usages(None);
    settle(&mut app);

    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Usages of total_area (4)"));
    let listed: Vec<(String, u32)> = app
        .find
        .hits
        .iter()
        .map(|hit| (hit.path.display().to_string(), hit.line))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("src/shape.h".to_string(), 2),
            ("src/main.cpp".to_string(), 5),
            ("src/main.cpp".to_string(), 7),
            ("src/other.cpp".to_string(), 1),
        ]
    );
    // Each row carries the source line. The one on line 7 has accents in
    // front of the symbol: its column counts bytes, and the editor is
    // given characters.
    let accented = &app.find.hits[2];
    let file_line = MAIN_CPP.lines().nth(6).unwrap();
    assert_eq!(accented.text, file_line);
    let byte = file_line.find("total_area").unwrap();
    assert_eq!(accented.column as usize, byte + 1);

    app.find_select_down(2);
    app.find_open_selected(true);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(
        target.column,
        Some(file_line[..byte].chars().count() as u32 + 1)
    );

    // The list is still there for `:find` to bring back.
    app.reopen_find_results();
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Usages of total_area (4)"));
}

#[test]
fn a_text_search_after_a_lookup_is_a_plain_search_again() {
    let repo = Repo::new();
    let uses = vec![repo.location("src/other.cpp", 1, "total_area")];
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!(uses)),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_usages(None);
    settle(&mut app);
    assert!(app.find.title.is_some());
    app.exit_find_results();

    let hit = FindHit {
        path: PathBuf::from("src/lib.rs"),
        line: 42,
        column: 9,
        text: "        needle".to_string(),
    };
    app.open_find_results("needle", vec![hit], "rg");
    assert_eq!(
        (app.find.title.as_deref(), app.find.root.as_deref()),
        (None, None)
    );
    app.find_open_selected(false);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(target.path, repo.root.join("src/lib.rs"));
    assert_eq!((target.line, target.column), (Some(42), None));
}

#[test]
fn a_result_whose_request_was_replaced_is_dropped() {
    let repo = Repo::new();
    let usage = repo.location("src/other.cpp", 1, "total_area");
    // Definitions are never answered by the script; usages are.
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!([usage])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);

    app.lsp_definition(None);
    let first = app.lsp.pending().expect("first request").id;
    let definition = sent(&server, "textDocument/definition");

    app.lsp_usages(None);
    let second = app.lsp.pending().expect("second request").id;
    assert_ne!(first, second);
    // The server is told the first one is no longer wanted.
    let cancelled = sent(&server, "$/cancelRequest");
    assert_eq!(cancelled["params"]["id"], definition["id"]);

    // Its answer arrives anyway, in the header, which is in the diff: if it
    // were applied the cursor would jump there.
    let late = repo.location("src/shape.h", 2, "total_area");
    server.push(json!({ "jsonrpc": "2.0", "id": definition["id"], "result": [late] }));

    settle(&mut app);
    for _ in 0..20 {
        app.poll_lsp();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Usages of total_area (1)"));
    assert_eq!(
        app.diff_state.current_file_idx,
        file_index(&app, MAIN),
        "no jump to the header"
    );
}

#[test]
fn an_answer_waits_while_the_command_line_is_open() {
    let repo = Repo::new();
    let usage = repo.location("src/other.cpp", 1, "total_area");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!([usage])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_usages(None);

    // The user starts typing a command before the answer is in.
    app.enter_command_mode();
    app.command_buffer = "sta".to_string();
    settle(&mut app);
    assert_eq!(
        app.input_mode,
        InputMode::Command,
        "the prompt is not taken away"
    );
    assert_eq!(app.command_buffer, "sta");

    app.exit_command_mode();
    app.poll_lsp();
    assert_eq!(app.input_mode, InputMode::FindResults);
    assert_eq!(app.find.title.as_deref(), Some("Usages of total_area (1)"));
}

#[test]
fn an_index_still_building_is_said_with_the_result() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    // Get the server up, then let it report its index.
    app.lsp_definition(None);
    settle(&mut app);
    let progress = |value: Value| json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"backgroundIndexProgress","value":value}});
    server.push(progress(json!({"kind":"begin","title":"indexing"})));
    server.push(progress(json!({"kind":"report","message":"3/6"})));
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: ready, index building 3/6"
    });

    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(
        message(&app),
        "No definition found for `w` (index building 3/6, results may be incomplete)"
    );
}

#[test]
fn a_failed_request_names_the_symbol_and_the_reason() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    server.fail_to_connect(Some(
        "clangd was not found. Install it, or set [lsp] clangd to its path",
    ));
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);

    let shown = app.message.as_ref().expect("an error");
    assert_eq!(shown.message_type, MessageType::Error);
    assert_eq!(
        shown.content,
        "Definition of `w` failed: clangd was not found. Install it, or set [lsp] clangd to its path"
    );
    assert_eq!(
        app.lsp_status_lines()[0],
        "clangd: failed: clangd was not found. Install it, or set [lsp] clangd to its path"
    );

    // The server's own report of the same failure does not replace it, and
    // the next request tries again.
    for _ in 0..10 {
        app.poll_lsp();
    }
    assert!(message(&app).starts_with("Definition of `w` failed"));
    server.fail_to_connect(None);
    app.lsp_definition(None);
    assert!(app.message.is_none(), "the spinner has the bar");
    sent(&server, "textDocument/definition");
}

#[test]
fn a_server_that_dies_while_idle_is_reported_once() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);
    app.message = None;

    server.die();
    pump(&mut app, |app| app.message.is_some());
    let shown = app.message.as_ref().expect("a warning");
    assert_eq!(shown.message_type, MessageType::Warning);
    assert!(
        shown.content.starts_with("clangd is not running: clangd ")
            && shown.content.ends_with("(:lsp has the details)"),
        "{}",
        shown.content
    );
}

#[test]
fn a_language_client_that_crashed_is_replaced_on_the_next_use() {
    let repo = Repo::new();
    let armed = Arc::new(AtomicBool::new(true));
    let crash = Arc::clone(&armed);
    // The first definition request takes the client's worker thread down
    // with it; later ones are answered.
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" if crash.swap(false, Ordering::SeqCst) => {
            panic!("the language client's worker dies here (part of the test)")
        }
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(
        message(&app),
        "Definition of `w` failed: the language client stopped unexpectedly"
    );
    assert!(app.lsp_status_lines()[0].starts_with("clangd: failed: "));

    // Nothing is stuck: the next lookup gets a new client and an answer.
    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(
        message(&app),
        "No definition found for `w` (no compile database, results cover open files only)"
    );
    assert_eq!(server.launches().len(), 2);

    // And so does `:lsp restart` after a crash.
    armed.store(true, Ordering::SeqCst);
    app.lsp_definition(None);
    settle(&mut app);
    assert!(message(&app).contains("stopped unexpectedly"));
    run_command(&mut app, "lsp restart");
    pump(&mut app, |app| app.lsp_status_lines()[0] == "clangd: ready");
    assert_eq!(server.launches().len(), 3);
}

// ── Where a lookup is refused ───────────────────────────────────────────

#[test]
fn a_file_that_is_not_c_or_cpp_is_refused_with_its_name() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    cursor_on(&mut app, README, 2);
    for lookup in [
        App::lsp_definition as fn(&mut App, Option<&str>),
        App::lsp_usages,
    ] {
        app.message = None;
        lookup(&mut app, None);
        assert_eq!(
            message(&app),
            "Code intelligence covers C, C++ and Objective-C files; README.md is not one"
        );
    }
    run_command(&mut app, "info total_area");
    assert_eq!(
        message(&app),
        "Code intelligence covers C, C++ and Objective-C files; README.md is not one"
    );
    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
}

#[test]
fn a_row_without_code_or_symbols_is_refused() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    // A file header.
    app.diff_state.cursor_line = app
        .line_annotations
        .iter()
        .position(|a| matches!(a, AnnotatedLine::FileHeader { .. }))
        .expect("file header");
    app.lsp_definition(None);
    assert_eq!(
        message(&app),
        "Put the cursor on a line of code to look up a symbol"
    );

    // `}`: code, with nothing to look up.
    cursor_on(&mut app, MAIN, 6);
    app.lsp_definition(None);
    assert_eq!(
        message(&app),
        "No symbol on this line to look up (keywords, numbers and strings do not count)"
    );

    // The selector is not a diff.
    app.input_mode = InputMode::CommitSelect;
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    assert_eq!(
        message(&app),
        "Code intelligence works on a diff: open a review first"
    );
    assert!(!app.lsp.has_client());
}

#[test]
fn disabled_in_the_config_every_entry_point_says_so() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    app.lsp.config.enabled = false;
    cursor_on(&mut app, MAIN, 4);
    let off = "Code intelligence is off: set enabled = true under [lsp] in the config to use it";

    assert!(!app.lsp_hints_apply());
    for command in [
        "def",
        "usages",
        "refs w",
        "info",
        "hover",
        "info!",
        "lsp",
        "lsp status",
        "lsp restart",
        "lsp stop",
        "lsp cmake",
        "lsp cmake -G Ninja",
    ] {
        app.message = None;
        run_command(&mut app, command);
        assert_eq!(message(&app), off, ":{command}");
        assert_eq!(app.input_mode, InputMode::Normal, ":{command}");
    }
    assert_eq!(app.lsp_status_lines(), vec![off.to_string()]);
    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
}

struct CheckoutForge {
    checkout: Option<PathBuf>,
}

impl crate::forge::traits::ForgeBackend for CheckoutForge {
    fn list_pull_requests(
        &self,
        _query: crate::forge::traits::PullRequestListQuery,
    ) -> crate::error::Result<crate::forge::traits::PagedPullRequests> {
        unimplemented!()
    }
    fn get_pull_request(
        &self,
        _target: crate::forge::traits::PullRequestTarget,
    ) -> crate::error::Result<crate::forge::traits::PullRequestDetails> {
        unimplemented!()
    }
    fn get_pull_request_diff(
        &self,
        _pr: &crate::forge::traits::PullRequestDetails,
    ) -> crate::error::Result<Vec<crate::model::FilePatch>> {
        unimplemented!()
    }
    fn fetch_file_lines(
        &self,
        _request: crate::forge::traits::ForgeFileLinesRequest,
    ) -> crate::error::Result<Vec<DiffLine>> {
        unimplemented!()
    }
    fn list_review_threads(
        &self,
        _pr: &crate::forge::traits::PullRequestDetails,
    ) -> crate::error::Result<Vec<crate::forge::remote_comments::RemoteReviewThread>> {
        unimplemented!()
    }
    fn list_pull_request_commits(
        &self,
        _pr: &crate::forge::traits::PullRequestDetails,
    ) -> crate::error::Result<Vec<crate::forge::traits::PullRequestCommit>> {
        unimplemented!()
    }
    fn get_pull_request_commit_range_diff(
        &self,
        _pr: &crate::forge::traits::PullRequestDetails,
        _start_sha: &str,
        _end_sha: &str,
    ) -> crate::error::Result<Vec<crate::model::FilePatch>> {
        unimplemented!()
    }
    fn create_review(
        &self,
        _pr: &crate::forge::traits::PullRequestDetails,
        _request: crate::forge::traits::CreateReviewRequest<'_>,
    ) -> crate::error::Result<crate::forge::traits::GhCreateReviewResponse> {
        unimplemented!()
    }
    fn fetch_file_content(
        &self,
        _request: crate::forge::traits::ForgeFileLinesRequest,
    ) -> crate::error::Result<String> {
        panic!("code intelligence must not go to the network for a file")
    }
    fn local_checkout_path(&self) -> Option<PathBuf> {
        self.checkout.clone()
    }
}

/// A pull request review: the root is the forge identity, not a directory.
fn pr_app(repo: &Repo, server: &FakeServer, checkout: Option<PathBuf>) -> App {
    let mut app = build_app(PathBuf::from("forge:github.com/agavra/tuicr"), diff_files());
    app.diff_source = DiffSource::PullRequest(Box::new(PullRequestDiffSource {
        key: crate::forge::traits::PrSessionKey::new(
            crate::forge::traits::ForgeRepository::github("github.com", "agavra", "tuicr"),
            7,
            "1a2b3c4d5e6f7a8b",
        ),
        base_sha: "9f8e7d6c5b4a3928".to_string(),
        title: "a pull request".to_string(),
        url: "https://github.com/agavra/tuicr/pull/7".to_string(),
        head_ref_name: "feature".to_string(),
        base_ref_name: "main".to_string(),
        state: "OPEN".to_string(),
        closed: false,
        merged: false,
    }));
    app.forge_backend = Some(Box::new(CheckoutForge { checkout }));
    let server = server.clone();
    app.lsp
        .use_test_server(repo.state_base(), Box::new(move || server.connector()));
    app
}

#[test]
fn a_pull_request_without_a_local_checkout_is_refused() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let needs = "Code intelligence needs a local checkout of the repository; this review has none";

    let mut app = pr_app(&repo, &server, None);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    assert_eq!(message(&app), needs);
    for command in ["lsp", "lsp restart", "lsp cmake"] {
        app.message = None;
        run_command(&mut app, command);
        assert_eq!(message(&app), needs, ":{command}");
    }

    // No forge backend at all is the same case.
    app.forge_backend = None;
    app.message = None;
    app.lsp_usages(None);
    assert_eq!(message(&app), needs);
    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
}

#[test]
fn a_pull_request_with_a_local_checkout_uses_it() {
    let repo = Repo::new();
    let definition = repo.location("src/other.cpp", 1, "total_area");
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/definition" => Some(json!([definition])),
        _ => None,
    });
    let mut app = pr_app(&repo, &server, Some(repo.root.clone()));
    cursor_on(&mut app, MAIN, 7);
    app.lsp_definition(None);

    let request = sent(&server, "textDocument/definition");
    assert_eq!(
        request["params"]["textDocument"]["uri"],
        json!(repo.uri("src/main.cpp"))
    );
    // The checkout is the project the server is told about. It is not the
    // server's working directory: that is never the worktree.
    assert_eq!(
        sent(&server, "initialize")["params"]["rootUri"],
        json!(path_to_uri(&repo.root).expect("uri"))
    );
    assert!(!server.launches()[0].cwd.starts_with(&repo.root));

    settle(&mut app);
    assert_eq!(app.find.title.as_deref(), Some("Definition of total_area"));
    // Enter resolves the hit under the checkout, not the forge identity.
    app.find_open_selected(false);
    let target = app.take_pending_editor_target().expect("editor target");
    assert_eq!(target.path, repo.root.join("src/other.cpp"));
}

// ── `:lsp` ──────────────────────────────────────────────────────────────

fn status(app: &App) -> Vec<String> {
    let (title, text) = app.details_content().expect("the status view");
    assert_eq!(title, "Code intelligence");
    text.lines().map(str::to_string).collect()
}

#[test]
fn lsp_shows_the_status_for_every_state_of_the_server() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    // Off: asking for the status starts nothing.
    run_command(&mut app, "lsp");
    assert_eq!(app.input_mode, InputMode::MessageDetails);
    let lines = status(&app);
    assert_eq!(lines[0], "clangd: off (starts on first use)");
    assert_eq!(lines[1], "server: clangd");
    assert_eq!(lines[2], "compile database: not looked for yet");
    let state_dir = app
        .lsp
        .client()
        .expect("client")
        .config()
        .state
        .dir()
        .to_path_buf();
    assert!(state_dir.starts_with(repo.state_base()));
    assert_eq!(lines[3], format!("state: {}", state_dir.display()));
    assert_eq!(
        lines[4],
        format!("log: {}", state_dir.join("clangd.log").display())
    );
    assert!(lines.iter().any(|l| l.starts_with(":lsp restart")));
    assert!(lines.iter().any(|l| l.starts_with(":lsp cmake [args]")));
    assert!(server.launches().is_empty());
    assert!(!repo.state_base().exists());
    // `q` / Esc closes it.
    app.toggle_help();
    assert_eq!(app.input_mode, InputMode::Normal);

    // Starting: a server that has not answered `initialize` yet.
    server.ignore_initialize();
    run_command(&mut app, "lsp restart");
    assert_eq!(message(&app), "clangd: restarting");
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: starting"
    });
    server.wait_for_method("initialize", 1);

    // Ready, with no compile database: the status says how to get one.
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);
    run_command(&mut app, "lsp status");
    let lines = status(&app);
    assert_eq!(lines[0], "clangd: ready");
    assert!(lines[1].starts_with("server: ") && lines[1].contains("fake version 1.0"));
    assert!(
        lines[2].starts_with("compile database: none") && lines[2].contains(":lsp cmake"),
        "{}",
        lines[2]
    );

    // Indexing: the view is live, so the open status follows the server.
    let progress = |value: Value| json!({"jsonrpc":"2.0","method":"$/progress","params":{"token":"backgroundIndexProgress","value":value}});
    server.push(progress(json!({"kind":"begin","title":"indexing"})));
    server.push(progress(json!({"kind":"report","message":"3/6"})));
    pump(&mut app, |app| {
        status(app)[0] == "clangd: ready, index building 3/6"
    });
    server.push(progress(json!({"kind":"end"})));
    pump(&mut app, |app| {
        status(app)[0] == "clangd: ready, index ready"
    });
    assert_eq!(app.input_mode, InputMode::MessageDetails, "still open");
    app.toggle_help();

    // Stopped by hand.
    run_command(&mut app, "lsp stop");
    assert_eq!(
        message(&app),
        "clangd: stopped; the next request starts it again"
    );
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: off (starts on first use)"
    });
    assert_eq!(server.closes(), 1);
    run_command(&mut app, "lsp stop");
    assert_eq!(message(&app), "clangd is not running");

    // Failed, with the reason.
    server.fail_to_connect(Some("could not start clangd: permission denied"));
    run_command(&mut app, "lsp restart");
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: failed: could not start clangd: permission denied"
    });
}

#[test]
fn lsp_shows_the_compile_database_in_use() {
    let repo = Repo::new();
    let database = repo.root.join("build/compile_commands.json");
    std::fs::create_dir_all(database.parent().unwrap()).expect("mkdir");
    let entries = json!([{ "directory": repo.root, "command": "c++ -c src/main.cpp", "file": "src/main.cpp" }]);
    std::fs::write(&database, entries.to_string()).expect("write");

    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    run_command(&mut app, "lsp restart");
    pump(&mut app, |app| {
        app.lsp_status_lines()[0].starts_with("clangd: ready")
    });

    let lines = app.lsp_status_lines();
    assert_eq!(lines[0], "clangd: ready, index not built yet");
    assert!(
        lines[2].starts_with(&format!("compile database: {}", database.display()))
            && lines[2].contains("1 entry"),
        "{}",
        lines[2]
    );
    // It is used through a link in the state directory; the repository's
    // own directory gained nothing.
    let launch = &server.launches()[0];
    let state_dir = app.lsp.client().unwrap().config().state.dir().to_path_buf();
    assert!(launch.args.contains(&format!(
        "--compile-commands-dir={}",
        state_dir.join("cdb").display()
    )));
    assert!(state_dir.join("cdb/compile_commands.json").exists());
    assert!(!repo.root.join(".cache").exists());
    let mut top: Vec<String> = std::fs::read_dir(&repo.root)
        .expect("read root")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    top.sort();
    assert_eq!(top, vec!["README.md", "build", "src"]);
}

#[test]
fn a_head_move_stops_the_server_and_the_next_request_starts_a_fresh_one() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(server.launches().len(), 1);

    // A request is in flight when the branch moves: its answer is no
    // longer wanted.
    app.lsp_usages(None);
    assert!(app.lsp.pending().is_some());
    app.lsp_head_moved();
    assert!(app.lsp.pending().is_none());
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: off (starts on first use)"
    });
    assert_eq!(server.closes(), 1);
    assert!(app.lsp_activity().is_none());

    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(server.launches().len(), 2, "a fresh server");
    assert_eq!(server.sent_with("textDocument/didOpen").len(), 2);
}

#[test]
fn after_head_moved_stops_the_server() {
    let repo = Repo::new();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo.root)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if git(&["init", "--quiet"]).is_none() {
        eprintln!("skipping: git is not available");
        return;
    }
    git(&["config", "user.email", "test@example.com"]).expect("config");
    git(&["config", "user.name", "test"]).expect("config");
    git(&["add", "-A"]).expect("add");
    git(&[
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "-m",
        "first",
    ])
    .expect("commit");
    let sha = git(&["rev-parse", "HEAD"]).expect("rev-parse");

    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    // A commit review: the reopen has no working-tree diff to reload.
    app.diff_source = DiffSource::CommitRange(vec![sha]);
    app.vcs_open_options.root = Some(repo.root.clone());
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(server.launches().len(), 1);

    // What every checkout, reset and rebase ends with.
    app.after_head_moved();
    pump(&mut app, |app| {
        app.lsp_status_lines()[0] == "clangd: off (starts on first use)"
    });
    assert_eq!(server.closes(), 1);

    app.lsp_definition(None);
    settle(&mut app);
    assert_eq!(server.launches().len(), 2);
}

#[test]
fn quitting_shuts_the_server_down() {
    let repo = Repo::new();
    let server = FakeServer::new(|method, _| match method {
        "textDocument/definition" => Some(json!([])),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);
    app.lsp_definition(None);
    settle(&mut app);

    app.shutdown_lsp();
    // Shutting down waits: by now the server has been told and closed.
    assert_eq!(server.sent_with("shutdown").len(), 1);
    assert_eq!(server.sent_with("exit").len(), 1);
    assert_eq!(server.closes(), 1);
    assert!(!app.lsp.has_client());

    // Dropping the app does the same for a server still running.
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    run_command(&mut app, "lsp restart");
    server.wait_for_method("initialized", 1);
    drop(app);
    assert_eq!(server.closes(), 1);
}

// ── `:lsp cmake` ────────────────────────────────────────────────────────

struct CmakeCall {
    root: PathBuf,
    build_dir: PathBuf,
    extra: Vec<String>,
}

fn outcome(state: &StateDir, success: bool, summary: &str) -> CmakeOutcome {
    CmakeOutcome {
        success,
        cancelled: false,
        database: None,
        log_path: state.cmake_log(),
        elapsed: Duration::from_millis(5),
        summary: summary.to_string(),
    }
}

#[test]
fn lsp_cmake_configures_on_a_worker_and_restarts_the_server() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    let calls: Arc<Mutex<Vec<CmakeCall>>> = Arc::default();
    let release = Arc::new(AtomicBool::new(false));
    let (seen, gate) = (Arc::clone(&calls), Arc::clone(&release));
    app.lsp.use_cmake_runner(Arc::new(
        move |root: &Path, state: &StateDir, extra: &[String], cancel: &AtomicBool| {
            seen.lock().unwrap().push(CmakeCall {
                root: root.to_path_buf(),
                build_dir: state.cmake_build_dir(),
                extra: extra.to_vec(),
            });
            while !gate.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            outcome(
                state,
                true,
                "cmake configured in 0.1s, compile database ready",
            )
        },
    ));

    run_command(&mut app, "lsp cmake -G Ninja -DCMAKE_BUILD_TYPE=Debug");
    assert_eq!(app.input_mode, InputMode::Normal);
    assert!(app.lsp.cmake_running());
    let (label, _) = app.lsp_activity().expect("the spinner");
    assert_eq!(label, "cmake configuring\u{2026}");
    assert!(server.launches().is_empty(), "cmake alone starts no server");

    // A second run is refused while the first is going.
    run_command(&mut app, "lsp cmake");
    assert_eq!(
        message(&app),
        "cmake is already configuring; wait for it to finish (:lsp shows it)"
    );
    app.message = None;
    assert!(
        app.lsp_status_lines()
            .iter()
            .any(|l| l.starts_with("cmake: configuring for "))
    );

    release.store(true, Ordering::SeqCst);
    pump(&mut app, |app| !app.lsp.cmake_running());
    assert_eq!(
        message(&app),
        "cmake configured in 0.1s, compile database ready; clangd restarted to use it"
    );
    assert!(app.lsp_activity().is_none());
    assert!(
        app.lsp_status_lines()
            .contains(&"cmake: cmake configured in 0.1s, compile database ready".to_string())
    );

    // It ran once, out of the tree, with the arguments given.
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].root, repo.root);
    assert!(calls[0].build_dir.starts_with(repo.state_base()));
    assert!(!calls[0].build_dir.starts_with(&repo.root));
    assert_eq!(
        calls[0].extra,
        vec!["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Debug"]
    );
    // And the server was started to pick the database up.
    server.wait_for_method("initialize", 1);
    assert_eq!(server.launches().len(), 1);
}

#[test]
fn lsp_cmake_reports_a_failure_and_refuses_bad_arguments() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&runs);
    app.lsp.use_cmake_runner(Arc::new(
        move |_: &Path, state: &StateDir, _: &[String], _: &AtomicBool| {
            counter.fetch_add(1, Ordering::SeqCst);
            outcome(
                state,
                false,
                "cmake failed (exit 1): CMake Error: no CMakeLists.txt (see cmake.log)",
            )
        },
    ));

    // The source and build directories are tuicr's to set.
    run_command(&mut app, "lsp cmake -B build");
    assert_eq!(
        message(&app),
        ":lsp cmake: -B is not allowed: tuicr sets the source and build directories itself"
    );
    run_command(&mut app, "lsp cmake -DX='unterminated");
    assert_eq!(message(&app), ":lsp cmake: unbalanced quotes");
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(!app.lsp.cmake_running());

    run_command(&mut app, "lsp cmake");
    pump(&mut app, |app| !app.lsp.cmake_running());
    let shown = app.message.as_ref().expect("an error");
    assert_eq!(shown.message_type, MessageType::Error);
    assert_eq!(
        shown.content,
        "cmake failed (exit 1): CMake Error: no CMakeLists.txt (see cmake.log)"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(
        server.launches().is_empty(),
        "a failed configure restarts nothing"
    );
}

#[test]
fn quitting_stops_a_cmake_run() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    let cancelled = Arc::new(AtomicBool::new(false));
    let saw = Arc::clone(&cancelled);
    app.lsp.use_cmake_runner(Arc::new(
        move |_: &Path, state: &StateDir, _: &[String], cancel: &AtomicBool| {
            while !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            saw.store(true, Ordering::SeqCst);
            CmakeOutcome {
                cancelled: true,
                ..outcome(state, false, "cmake was stopped")
            }
        },
    ));
    run_command(&mut app, "lsp cmake");
    assert!(app.lsp.cmake_running());

    app.shutdown_lsp();
    assert!(
        cancelled.load(Ordering::SeqCst),
        "the run was told to stop, and waited for"
    );
    assert!(!app.lsp.cmake_running());
}

// ── The command line ────────────────────────────────────────────────────

#[test]
fn every_command_form_reaches_its_lookup() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 4);

    for (command, phrase, method) in [
        ("def", "Definition of w", "textDocument/definition"),
        ("usages", "Usages of w", "textDocument/references"),
        ("refs", "Usages of w", "textDocument/references"),
        ("info", "Info on w", "textDocument/hover"),
        ("hover", "Info on w", "textDocument/hover"),
        ("info!", "Info on w", "textDocument/hover"),
        ("hover!", "Info on w", "textDocument/hover"),
        ("def w", "Definition of w", "textDocument/definition"),
        ("usages  w ", "Usages of w", "textDocument/references"),
        ("refs w", "Usages of w", "textDocument/references"),
    ] {
        let before = server.sent_with(method).len();
        run_command(&mut app, command);
        assert_eq!(app.input_mode, InputMode::Normal, ":{command}");
        let (label, _) = app
            .lsp_activity()
            .unwrap_or_else(|| panic!(":{command} asked nothing"));
        assert!(label.starts_with(phrase), ":{command} -> {label}");
        server.wait_for_method(method, before + 1);
    }

    run_command(&mut app, "lsp nonsense");
    assert_eq!(message(&app), "Unknown command: lsp nonsense");
}

// ── On screen ───────────────────────────────────────────────────────────

/// Draw the app and return the screen, a string per row.
fn draw(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    terminal
        .draw(|frame| crate::ui::render(frame, app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

fn status_row(app: &mut App) -> String {
    draw(app, 240, 30).pop().expect("the status bar")
}

#[test]
fn the_status_bar_offers_the_lookup_keys_only_on_c_family_files() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);

    cursor_on(&mut app, MAIN, 4);
    let bar = status_row(&mut app);
    assert!(
        bar.contains("c comment \u{00b7} ;d def \u{00b7} ;u usages \u{00b7} r reviewed"),
        "{bar}"
    );
    cursor_on(&mut app, HEADER, 2);
    assert!(status_row(&mut app).contains(";d def"));

    // Not on a file clangd has nothing to say about.
    cursor_on(&mut app, README, 2);
    let bar = status_row(&mut app);
    assert!(!bar.contains("def") && !bar.contains("usages"), "{bar}");
    assert!(bar.contains("c comment \u{00b7} r reviewed"), "{bar}");

    // Not from another pane, and not when it is switched off.
    cursor_on(&mut app, MAIN, 4);
    app.focused_panel = FocusedPanel::FileList;
    assert!(!status_row(&mut app).contains(";d def"));
    app.focused_panel = FocusedPanel::Diff;
    app.lsp.config.enabled = false;
    assert!(!status_row(&mut app).contains(";d def"));

    // The configured leader is the one shown.
    app.lsp.config.enabled = true;
    app.leader_key = ',';
    assert!(status_row(&mut app).contains(",d def \u{00b7} ,u usages"));

    // Showing the hint started nothing.
    assert!(!app.lsp.has_client());
    assert!(server.launches().is_empty());
}

#[test]
fn a_lookup_in_flight_shows_in_the_status_bar_until_it_is_answered() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.set_message("an older message");

    app.lsp_usages(None);
    let bar = status_row(&mut app);
    assert!(bar.contains("Usages of total_area\u{2026}"), "{bar}");
    assert!(!bar.contains("an older message"), "{bar}");
    // The spinner turns: a poll asks for a redraw when the spinner's frame
    // changes (ten times a second), not on every tick.
    sent(&server, "textDocument/references");
    assert!(
        (0..50).any(|_| !app.poll_lsp()),
        "every poll asked for a redraw"
    );
    std::thread::sleep(Duration::from_millis(120));
    assert!(app.poll_lsp(), "the spinner did not turn");

    // A message that arrives meanwhile is shown in its place.
    app.set_warning("something else happened");
    assert!(status_row(&mut app).contains("something else happened"));
}

#[test]
fn the_results_view_is_headed_by_what_was_asked() {
    let repo = Repo::new();
    let uses = vec![
        repo.location("src/main.cpp", 5, "total_area"),
        repo.location("src/other.cpp", 1, "total_area"),
    ];
    let server = FakeServer::new(move |method, _| match method {
        "textDocument/references" => Some(json!(uses)),
        _ => None,
    });
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 7);
    app.lsp_usages(None);
    settle(&mut app);

    let screen = draw(&mut app, 160, 20).join("\n");
    assert!(
        screen.contains(
            " Usages of total_area (2) \u{00b7} no compile database, results cover open files only "
        ),
        "{screen}"
    );
    assert!(!screen.contains("Find \u{00b7}"), "{screen}");
    assert!(
        screen.contains("src/main.cpp:5:9  return total_area(w, 2) + scale(w);"),
        "{screen}"
    );
    assert!(
        screen.contains("src/other.cpp:1:5  int total_area(int a, int b) {"),
        "{screen}"
    );

    // A text search keeps its own header.
    app.exit_find_results();
    let hit = FindHit {
        path: PathBuf::from("src/lib.rs"),
        line: 42,
        column: 9,
        text: "needle".to_string(),
    };
    app.open_find_results("needle", vec![hit], "rg");
    let screen = draw(&mut app, 160, 20).join("\n");
    assert!(
        screen.contains(" Find \u{00b7} \"needle\" \u{00b7} 1 hit \u{00b7} rg "),
        "{screen}"
    );
}

#[test]
fn the_symbol_picker_and_the_status_view_are_drawn() {
    let repo = Repo::new();
    let server = FakeServer::silent();
    let mut app = app_for(&repo, &server);
    cursor_on(&mut app, MAIN, 5);

    app.lsp_definition(None);
    let rows = draw(&mut app, 120, 30);
    let screen = rows.join("\n");
    assert!(screen.contains("Definition of which symbol?"), "{screen}");
    assert!(
        screen.contains("return total_area(w, 2) + scale(w);"),
        "{screen}"
    );
    for option in ["1    total_area  (Enter)", "2    w", "3    scale"] {
        assert!(screen.contains(option), "{option:?} in\n{screen}");
    }
    let bar = rows.last().expect("status bar");
    assert!(
        bar.contains("1 total_area") && bar.contains("3 scale"),
        "{bar}"
    );
    app.cancel_choice();

    run_command(&mut app, "lsp");
    let screen = draw(&mut app, 120, 30).join("\n");
    assert!(
        screen.contains(" Code intelligence (j/k scroll, q/Esc close) "),
        "{screen}"
    );
    assert!(
        screen.contains("clangd: off (starts on first use)"),
        "{screen}"
    );
    assert!(
        screen.contains("compile database: not looked for yet"),
        "{screen}"
    );

    // The current error still has the view when nothing else claims it.
    app.toggle_help();
    app.set_error("something broke");
    app.open_message_details();
    let screen = draw(&mut app, 120, 30).join("\n");
    assert!(
        screen.contains(" Messages (j/k scroll, q/Esc close) "),
        "{screen}"
    );
    assert!(screen.contains("something broke"), "{screen}");
}
