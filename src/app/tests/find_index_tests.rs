//! The find-in-files index: its answers are those of a full search of the
//! tree as it is now, whatever happened to the files since it was built.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use super::code_view_tests::Fixture as RepoFixture;
use crate::app::find::{FindHit, parse_grep_line};
use crate::app::find_index::{self, Matcher, Outcome, SearchStats};
use crate::app::*;

/// A repository of a few text files, an ignored directory, a hidden file
/// and a binary file, every file older than the index's distrust of fresh
/// timestamps, and a directory to keep the index in.
struct Tree {
    repo: tempfile::TempDir,
    cache: tempfile::TempDir,
}

impl Tree {
    fn new() -> Self {
        let tree = Self {
            repo: tempfile::tempdir().expect("tempdir"),
            cache: tempfile::tempdir().expect("tempdir"),
        };
        let status = Command::new("git")
            .current_dir(tree.root())
            .args(["init", "-q", "-b", "main"])
            .status()
            .expect("git init");
        assert!(status.success());
        tree.write(".gitignore", "build/\n");
        tree.write(
            "src/sched.c",
            "int schedule_timeout(long t)\n{\n\treturn Schedule_Timeout_Locked(t);\n}\n",
        );
        tree.write(
            "src/timer.c",
            "/* calls schedule_timeout twice: schedule_timeout */\nvoid tick(void) { timeout(); }\n",
        );
        tree.write(
            "docs/notes.md",
            "Über naïve notes\r\nthe TIMEOUT is a.b(c) long\r\nab\n",
        );
        tree.write("build/out.txt", "schedule_timeout in a build product\n");
        tree.write(".hidden/secret.txt", "schedule_timeout kept out of sight\n");
        tree.write_bytes("data/blob.bin", b"schedule_timeout\x00\x01 binary\n");
        for n in 0..40 {
            tree.write(
                &format!("gen/unit_{n:02}.c"),
                &format!("static int unit_{n:02}(void) {{ return {n}; }}\n"),
            );
        }
        tree
    }

    fn root(&self) -> &Path {
        self.repo.path()
    }

    fn index(&self) -> PathBuf {
        find_index::index_file(self.cache.path(), self.root())
    }

    fn write(&self, name: &str, content: &str) {
        self.write_bytes(name, content.as_bytes());
    }

    /// Write a file dated an hour ago, so the index trusts its entry.
    fn write_bytes(&self, name: &str, content: &[u8]) {
        self.write_at(name, content, Duration::from_secs(3600));
    }

    fn write_at(&self, name: &str, content: &[u8], age: Duration) {
        let path = self.root().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, content).expect("write");
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now() - age))
            .expect("set the modification time");
    }

    fn build(&self) {
        find_index::build(self.root(), &self.index()).expect("build the index");
    }

    fn wait_for_build(&self) {
        let started = Instant::now();
        while find_index::building(&self.index()) {
            assert!(started.elapsed() < Duration::from_secs(20), "build hangs");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Search through the index: how it ended, what it did, the hits.
    fn find(&self, query: &str, word: bool) -> (Outcome, SearchStats, Vec<FindHit>) {
        let matcher = matcher(query, word);
        let mut hits = Vec::new();
        let (outcome, stats) = find_index::search(
            self.root(),
            &self.index(),
            &matcher,
            &find_index::query_trigrams(query, ignores_case(query, word)),
            usize::MAX,
            &AtomicBool::new(false),
            &mut |more| {
                hits.extend(more);
                true
            },
        )
        .expect("search");
        // Hits reported before the tree was checked, in files that turned
        // out to have left it, are dropped as `:find` drops them.
        let outcome = match outcome {
            Outcome::Done { truncated, retract } => {
                hits.retain(|hit| !retract.iter().any(|gone| Path::new(gone) == hit.path));
                done(truncated)
            }
            Outcome::NoIndex => Outcome::NoIndex,
        };
        sort(&mut hits);
        (outcome, stats, hits)
    }

    /// The same search with every file read.
    fn full(&self, query: &str, word: bool) -> Vec<FindHit> {
        let mut hits = find_index::search_without_index(self.root(), &matcher(query, word));
        sort(&mut hits);
        hits
    }
}

/// A search that read everything it had to and has nothing to take back.
fn done(truncated: bool) -> Outcome {
    Outcome::Done {
        truncated,
        retract: Vec::new(),
    }
}

/// `:find`'s rule: case counts once the query has an upper-case letter.
fn ignores_case(query: &str, word: bool) -> bool {
    !word && query.chars().all(|c| !c.is_uppercase())
}

fn matcher(query: &str, word: bool) -> Matcher {
    Matcher::new(query, word, ignores_case(query, word)).expect("pattern")
}

fn sort(hits: &mut [FindHit]) {
    hits.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
}

fn places(hits: &[FindHit]) -> Vec<(String, u32, u32)> {
    hits.iter()
        .map(|hit| (hit.path.display().to_string(), hit.line, hit.column))
        .collect()
}

/// (query, whole word) pairs that cover: case ignored, case kept, a word
/// with and without word characters around it, fewer than three bytes,
/// letters outside ASCII, pattern characters, and no match at all.
const QUERIES: [(&str, bool); 12] = [
    ("schedule_timeout", false),
    ("Schedule_Timeout", false),
    ("timeout", true),
    ("TIMEOUT", true),
    ("schedule", true),
    ("ab", false),
    ("t", true),
    ("über", false),
    ("naïve", false),
    ("a.b(c)", false),
    ("unit_3", false),
    ("nowhere_to_be_found", false),
];

#[test]
fn the_index_answers_as_a_full_search_does() {
    // given an index of the tree as it is
    let tree = Tree::new();
    tree.build();

    for (query, word) in QUERIES {
        // when a query goes through it
        let (outcome, stats, hits) = tree.find(query, word);

        // then the hits are those of reading every file, and nothing has
        // changed since the build
        assert_eq!(outcome, done(false));
        assert_eq!(places(&hits), places(&tree.full(query, word)), "{query}");
        assert_eq!(hits, tree.full(query, word), "{query}");
        assert_eq!(stats.changed, 0, "{query}");
    }
}

#[test]
fn it_reads_only_the_files_that_can_hold_the_query() {
    // given an index over 40-odd files
    let tree = Tree::new();
    tree.build();

    // when a name two files hold is searched, and one no file holds
    let (_, some, hits) = tree.find("schedule_timeout", false);
    let (_, none, _) = tree.find("nowhere_to_be_found", false);
    let (_, short, _) = tree.find("ab", false);

    // then only those files are read; a query too short for a trigram
    // reads them all (the binary file is never read)
    assert_eq!(some.read, 2, "{hits:?}");
    assert_eq!(none.read, 0);
    assert_eq!(short.read, some.files - 1);
}

#[test]
fn it_reports_what_rg_reports() {
    if Command::new("rg").arg("--version").output().is_err() {
        return;
    }
    // given the index, and ripgrep on this machine
    let tree = Tree::new();
    tree.build();

    for (query, word) in QUERIES {
        // when ripgrep runs the search `:find` would give it
        let mut args = vec![
            "--line-number",
            "--column",
            "--no-heading",
            "--color",
            "never",
            "--fixed-strings",
        ];
        args.push(if ignores_case(query, word) {
            "--ignore-case"
        } else {
            "--case-sensitive"
        });
        if word {
            args.push("--word-regexp");
        }
        args.extend(["-e", query]);
        let output = Command::new("rg")
            .current_dir(tree.root())
            .args(&args)
            .env_remove("RIPGREP_CONFIG_PATH")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run rg");
        let mut expected: Vec<FindHit> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| parse_grep_line(line.trim_end_matches('\r')))
            .collect();
        sort(&mut expected);

        // then the index gives the same lines, columns and text
        let (_, _, hits) = tree.find(query, word);
        assert_eq!(hits, expected, "{query}");
    }
}

#[test]
fn ignored_hidden_and_binary_files_are_not_searched() {
    // given files that hold the query where ripgrep would not look
    let tree = Tree::new();
    tree.build();

    // when it is searched
    let (_, _, hits) = tree.find("schedule_timeout", false);

    // then only the two source files answer
    let paths: Vec<String> = places(&hits).into_iter().map(|(path, ..)| path).collect();
    assert_eq!(
        paths,
        ["src/sched.c", "src/sched.c", "src/timer.c"],
        "{hits:?}"
    );
    assert!(!find_index::indexed_paths(&tree.index()).contains("build/out.txt"));
}

#[test]
fn a_file_changed_after_the_build_is_read_again() {
    // given an index, then an edit that adds the query to another file
    let tree = Tree::new();
    tree.build();
    tree.write_at(
        "gen/unit_07.c",
        b"int schedule_timeout_shim;\n",
        Duration::from_secs(60),
    );

    // when it is searched
    let (_, stats, hits) = tree.find("schedule_timeout", false);

    // then the edited file's hit is there, and the edit was noticed
    assert!(
        places(&hits).contains(&("gen/unit_07.c".to_string(), 1, 5)),
        "{hits:?}"
    );
    assert_eq!(stats.changed, 1);
    assert!(!stats.rebuilding, "one file is not worth a rebuild");
    assert_eq!(hits, tree.full("schedule_timeout", false));
}

#[test]
fn an_edit_that_removes_the_query_removes_the_hit() {
    // given an index, then the query edited out of a file it listed
    let tree = Tree::new();
    tree.build();
    tree.write_at(
        "src/timer.c",
        b"void tick(void) {}\n",
        Duration::from_secs(60),
    );

    // when it is searched
    let (_, _, hits) = tree.find("schedule_timeout", false);

    // then that file no longer answers
    assert!(hits.iter().all(|hit| hit.path != Path::new("src/timer.c")));
    assert_eq!(hits, tree.full("schedule_timeout", false));
}

#[test]
fn new_deleted_and_newly_ignored_files_follow_the_tree() {
    // given an index, then a new file, a deleted one and one now ignored
    let tree = Tree::new();
    tree.build();
    tree.write("src/fresh.c", "long schedule_timeout_new(void);\n");
    std::fs::remove_file(tree.root().join("src/timer.c")).expect("remove");
    tree.write(".gitignore", "build/\nsrc/sched.c\n");

    // when it is searched
    let (_, stats, hits) = tree.find("schedule_timeout", false);

    // then only the new file answers
    assert_eq!(
        places(&hits),
        [("src/fresh.c".to_string(), 1, 6)],
        "{hits:?}"
    );
    assert_eq!(stats.changed, 3, "one new, one deleted, one now ignored");
}

#[test]
fn a_file_written_during_the_build_is_never_trusted() {
    // given a file modified in the same moment the index is built
    let tree = Tree::new();
    tree.write_at("src/now.c", b"int settled;\n", Duration::ZERO);
    tree.build();
    let stamp = std::fs::metadata(tree.root().join("src/now.c"))
        .and_then(|meta| meta.modified())
        .expect("stat");

    // when it changes again without its time or size changing
    std::fs::write(tree.root().join("src/now.c"), b"int sched42;\n").expect("write");
    std::fs::File::options()
        .write(true)
        .open(tree.root().join("src/now.c"))
        .and_then(|file| file.set_modified(stamp))
        .expect("put the time back");

    // then a search still finds what it holds now
    let (_, _, hits) = tree.find("sched42", false);
    assert_eq!(places(&hits), [("src/now.c".to_string(), 1, 5)]);
}

#[test]
fn a_file_too_large_to_index_is_read_every_time() {
    // given a file over the indexing limit with the query at its end
    let tree = Tree::new();
    let mut big = vec![b'x'; 17 << 20];
    big.extend_from_slice(b"\nfind_me_in_the_big_file\n");
    tree.write_bytes("big.txt", &big);
    tree.build();

    // when it is searched
    let (_, stats, hits) = tree.find("find_me_in_the_big_file", false);

    // then the hit is found though no trigram of the file was indexed
    assert_eq!(places(&hits), [("big.txt".to_string(), 2, 1)]);
    assert_eq!(stats.changed, 0);
}

#[test]
fn the_first_search_starts_the_build_and_reports_nothing() {
    // given no index
    let tree = Tree::new();

    // when it is searched
    let (outcome, _, hits) = tree.find("schedule_timeout", false);

    // then the caller is told to search another way, and the index is
    // there for the next search
    assert_eq!(outcome, Outcome::NoIndex);
    assert!(hits.is_empty());
    tree.wait_for_build();
    let (outcome, _, hits) = tree.find("schedule_timeout", false);
    assert_eq!(outcome, done(false));
    assert_eq!(hits.len(), 3);
}

#[test]
fn many_changed_files_rebuild_the_index_in_the_background() {
    // given an index, then a third of the files rewritten
    let tree = Tree::new();
    tree.build();
    for n in 0..15 {
        tree.write_at(
            &format!("gen/unit_{n:02}.c"),
            format!("int rewritten_{n};\n").as_bytes(),
            Duration::from_secs(60),
        );
    }

    // when it is searched
    let (_, stats, hits) = tree.find("rewritten_3", false);

    // then the search is right at once and the index catches up behind it
    assert_eq!(places(&hits), [("gen/unit_03.c".to_string(), 1, 5)]);
    assert_eq!(stats.changed, 15);
    assert!(stats.rebuilding);
    tree.wait_for_build();
    let (_, stats, hits) = tree.find("rewritten_3", false);
    assert_eq!(places(&hits), [("gen/unit_03.c".to_string(), 1, 5)]);
    assert_eq!((stats.changed, stats.read), (0, 1));
}

#[test]
fn a_damaged_index_is_replaced() {
    // given an index file cut short
    let tree = Tree::new();
    tree.build();
    let bytes = std::fs::read(tree.index()).expect("read");
    std::fs::write(tree.index(), &bytes[..bytes.len() / 2]).expect("write");

    // when it is searched
    let (outcome, _, _) = tree.find("schedule_timeout", false);

    // then it is not used, and a new one is built
    assert_eq!(outcome, Outcome::NoIndex);
    tree.wait_for_build();
    let (outcome, _, hits) = tree.find("schedule_timeout", false);
    assert_eq!(outcome, done(false));
    assert_eq!(hits.len(), 3);
}

#[test]
fn the_hit_limit_cuts_a_search_short() {
    // given 40 files with one matching line each
    let tree = Tree::new();
    tree.build();
    let matcher = matcher("static int", false);
    let mut hits: Vec<FindHit> = Vec::new();

    // when the search may report ten hits
    let (outcome, _) = find_index::search(
        tree.root(),
        &tree.index(),
        &matcher,
        &find_index::query_trigrams("static int", true),
        10,
        &AtomicBool::new(false),
        &mut |more| {
            hits.extend(more);
            true
        },
    )
    .expect("search");

    // then it stops there and says so
    assert_eq!(outcome, done(true));
    assert_eq!(hits.len(), 10);
}

fn wait_for_find(app: &mut App) {
    let started = Instant::now();
    while app.find_job.is_some() {
        app.poll_find();
        assert!(started.elapsed() < Duration::from_secs(20), "search hangs");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn find_in_files_uses_the_index_from_the_second_search_on() {
    // given a repository and a directory for its index
    let fx = RepoFixture::new();
    let cache = tempfile::tempdir().expect("tempdir");
    let mut app = fx.bare_app();
    app.find_index_dir = Some(cache.path().to_path_buf());
    let index = find_index::index_file(cache.path(), fx.root());

    // when the same repository is searched twice, for different things
    app.find_in_files("three");
    wait_for_find(&mut app);
    let (first_tool, first) = (app.find.tool, app.find.hits.clone());
    let started = Instant::now();
    while find_index::building(&index) || !index.exists() {
        assert!(started.elapsed() < Duration::from_secs(20), "build hangs");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.find_in_files("five");
    wait_for_find(&mut app);

    // then the first went to a tool and the second through the index
    assert!(matches!(first_tool, "rg" | "git grep"), "{first_tool}");
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(app.find.tool, "index");
    assert_eq!(app.find.hits.len(), 1, "{:?}", app.find.hits);
    assert_eq!(app.find.hits[0].text, "five");

    // and a search already made comes back the same through the index
    app.find_in_files("three");
    wait_for_find(&mut app);
    assert_eq!(app.find.tool, "index");
    assert_eq!(app.find.hits, first);
}

#[test]
fn hits_in_a_file_ignored_since_the_build_do_not_stay_in_the_list() {
    // given an index that lists a file, which .gitignore then leaves out
    let fx = RepoFixture::new();
    let cache = tempfile::tempdir().expect("tempdir");
    let mut app = fx.bare_app();
    app.find_index_dir = Some(cache.path().to_path_buf());
    find_index::build(fx.root(), &find_index::index_file(cache.path(), fx.root()))
        .expect("build the index");
    fx.write(".gitignore", "docs/\n");

    // when a text both a kept and the ignored file hold is searched
    app.find_in_files("fi");
    wait_for_find(&mut app);

    // then only the kept file's hit is listed
    let paths: Vec<String> = app
        .find
        .hits
        .iter()
        .map(|hit| hit.path.display().to_string())
        .collect();
    assert_eq!(paths, ["src/lib.rs"], "{:?}", app.find.hits);
    assert_eq!(app.find.tool, "index");
}
