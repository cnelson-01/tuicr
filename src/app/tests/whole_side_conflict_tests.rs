//! Conflicts that have no text to merge: a submodule whose commit differs
//! on the two sides, a path one side deleted, a binary file. The merge
//! view settles each by taking one side whole. Run against a real rebase
//! stopped on all of them, because what git leaves in the index and the
//! working tree is the behaviour under test.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::code_view_tests::screen;
use crate::app::*;
use crate::handler::handle_merge_conflict_action;
use crate::input::Action;
use crate::model::review::SessionDiffSource;
use crate::vcs::git::{GitBackend, GitBackendPreference};
use crate::vcs::{ConflictSide, DiffWhitespaceMode};

/// A superproject whose rebase of `main` onto `upstream` stopped on:
///
/// - `libs/sub`: a submodule, moved to a different commit on each side
/// - `blob.bin`: a binary file changed on both sides, its bytes valid UTF-8
/// - `raw.bin`: the same, its bytes not valid UTF-8
/// - `gone_ours.txt`: deleted upstream ("ours" in a rebase), edited on main
/// - `gone_theirs.txt`: edited upstream, deleted on main ("theirs")
/// - `text.txt`: an ordinary text conflict with markers
///
/// The submodule's checkout stands at main's commit ("theirs").
struct Fixture {
    dir: tempfile::TempDir,
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=tester",
            "-c",
            "user.email=tester@example.com",
        ])
        .args(args)
        .output()
        .expect("failed to run git");
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string()
}

impl Fixture {
    fn new() -> Self {
        let fx = Self {
            dir: tempfile::tempdir().expect("tempdir"),
        };
        let origin = fx.dir.path().join("sub-origin");
        std::fs::create_dir_all(&origin).expect("mkdir");
        git_in(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("lib.c"), "one\n").expect("write");
        git_in(&origin, &["add", "-A"]);
        git_in(&origin, &["commit", "-q", "-m", "lib: first"]);

        std::fs::create_dir_all(fx.root()).expect("mkdir");
        fx.git(&["init", "-q", "-b", "main"]);
        fx.git(&["submodule", "-q", "add", "../sub-origin", "libs/sub"]);
        fx.write("text.txt", b"a\nb\nc\n");
        fx.write("blob.bin", b"\x00\x01\x02base");
        fx.write("raw.bin", b"\x00\xff\xfebase");
        fx.write("gone_ours.txt", b"keep\n");
        fx.write("gone_theirs.txt", b"keep\n");
        fx.git(&["add", "-A"]);
        fx.git(&["commit", "-q", "-m", "base"]);

        fx.git(&["checkout", "-q", "-b", "upstream"]);
        fx.sub_commit("two\n", "lib: upstream change");
        fx.write("text.txt", b"a\nB-upstream\nc\n");
        fx.write("blob.bin", b"\x00\x01\x02upstream");
        fx.write("raw.bin", b"\x00\xff\xfeupstream");
        fx.git(&["rm", "-q", "gone_ours.txt"]);
        fx.write("gone_theirs.txt", b"keep\nupstream-edit\n");
        fx.git(&["add", "-A"]);
        fx.git(&["commit", "-q", "-m", "upstream work"]);

        fx.git(&["checkout", "-q", "main"]);
        git_in(&fx.sub(), &["checkout", "-q", "HEAD~1"]);
        fx.sub_commit("mine\n", "lib: my change");
        fx.write("text.txt", b"a\nB-mine\nc\n");
        fx.write("blob.bin", b"\x00\x01\x02mine");
        fx.write("raw.bin", b"\x00\xff\xfemine");
        fx.write("gone_ours.txt", b"keep\nmine-edit\n");
        fx.git(&["rm", "-q", "gone_theirs.txt"]);
        fx.git(&["add", "-A"]);
        fx.git(&["commit", "-q", "-m", "my work"]);

        // Stops on conflicts, so git exits non-zero.
        let _ = Command::new("git")
            .current_dir(fx.root())
            .args(["-c", "commit.gpgsign=false", "rebase", "upstream"])
            .output()
            .expect("failed to run git");
        assert_eq!(
            fx.unmerged(),
            [
                "blob.bin",
                "gone_ours.txt",
                "gone_theirs.txt",
                "libs/sub",
                "raw.bin",
                "text.txt"
            ]
        );
        fx
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("super")
    }

    fn sub(&self) -> PathBuf {
        self.root().join("libs/sub")
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.root(), args)
    }

    fn write(&self, name: &str, content: &[u8]) {
        std::fs::write(self.root().join(name), content).expect("write");
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.root().join(name)).expect("read")
    }

    /// Commit one more line to the submodule's `lib.c`.
    fn sub_commit(&self, line: &str, message: &str) {
        let file = self.sub().join("lib.c");
        let mut content = std::fs::read_to_string(&file).expect("read");
        content.push_str(line);
        std::fs::write(&file, content).expect("write");
        git_in(&self.sub(), &["commit", "-q", "-am", message]);
    }

    /// Paths the index still holds conflict records for.
    fn unmerged(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .git(&["diff", "--name-only", "--diff-filter=U"])
            .lines()
            .map(str::to_string)
            .collect();
        paths.dedup();
        paths
    }

    /// The commit the index records for the submodule, at `stage`
    /// (0 = resolved, 2 = ours, 3 = theirs).
    fn recorded_sub(&self, stage: u32) -> Option<String> {
        self.git(&["ls-files", "--stage", "--", "libs/sub"])
            .lines()
            .find_map(|line| {
                let mut fields = line.split_whitespace();
                let (_mode, id, at) = (fields.next()?, fields.next()?, fields.next()?);
                (at == stage.to_string()).then(|| id.to_string())
            })
    }

    fn app(&self, preference: GitBackendPreference) -> App {
        let backend =
            GitBackend::discover_from(&self.root(), preference, DiffWhitespaceMode::Normal)
                .expect("open the fixture");
        let vcs_info = crate::vcs::VcsBackend::info(&backend).clone();
        let session = ReviewSession::new(
            vcs_info.root_path.clone(),
            vcs_info.head_commit.clone(),
            vcs_info.branch_name.clone(),
            SessionDiffSource::CommitRange,
        );
        let head = vcs_info.head_commit.clone();
        let mut app = App::build(
            Box::new(backend),
            vcs_info,
            Theme::dark(),
            None,
            false,
            Vec::new(),
            session,
            DiffSource::CommitRange(vec![head]),
            InputMode::Normal,
            Vec::new(),
            None,
            None,
        )
        .expect("failed to build test app");
        app.vcs_open_options.root = Some(self.root());
        app
    }
}

const BACKENDS: [GitBackendPreference; 2] =
    [GitBackendPreference::Libgit2, GitBackendPreference::Cli];

fn message(app: &App) -> String {
    app.message
        .as_ref()
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

fn open_on(app: &mut App, path: &str) {
    app.open_merge_view(InputMode::Normal).expect("open");
    let view = app.merge_view.as_mut().expect("merge view");
    view.current_file = view
        .files
        .iter()
        .position(|f| f.path == Path::new(path))
        .unwrap_or_else(|| panic!("{path} is not in the merge view"));
}

fn current(app: &App) -> &MergeFileState {
    app.merge_view
        .as_ref()
        .and_then(MergeView::current_file_state)
        .expect("a file in the merge view")
}

fn press(app: &mut App, action: Action) {
    handle_merge_conflict_action(app, action);
}

#[test]
fn a_conflicted_submodule_is_shown_with_both_commits_not_as_an_error() {
    for backend in BACKENDS {
        // given a rebase stopped on a submodule both sides moved
        let fx = Fixture::new();
        let mut app = fx.app(backend);

        // when the merge view opens on it
        open_on(&mut app, "libs/sub");
        app.input_mode = InputMode::MergeConflict;
        let rows = screen(&mut app, 200, 30).join("\n");

        // then each pane names its side's commit, and the note says how
        // the two relate and where the checkout stands
        assert!(current(&app).load_error.is_none());
        assert!(!rows.contains("Cannot display"), "{rows}");
        assert!(rows.contains("lib: upstream change"), "{rows}");
        assert!(rows.contains("lib: my change"), "{rows}");
        assert!(rows.contains("The two have diverged"), "{rows}");
        assert!(rows.contains("(theirs)"), "{rows}");
        assert!(rows.contains("0 resolved \u{00b7} 6 unresolved"), "{rows}");
    }
}

#[test]
fn taking_a_side_records_that_commit_for_the_submodule() {
    for backend in BACKENDS {
        for (key, side, stage) in [
            (Action::MergeTakeOurs, ConflictSide::Ours, 2),
            (Action::MergeTakeTheirs, ConflictSide::Theirs, 3),
        ] {
            // given the conflicted submodule, its checkout at main's commit
            let fx = Fixture::new();
            let wanted = fx.recorded_sub(stage).expect("the side's commit");
            let checked_out = git_in(&fx.sub(), &["rev-parse", "HEAD"]);
            let mut app = fx.app(backend);
            open_on(&mut app, "libs/sub");

            // when a side is picked and written
            press(&mut app, key);
            assert_eq!(current(&app).whole.as_ref().unwrap().pick, Some(side));
            assert!(current(&app).dirty, "a pick waits for w");
            assert_eq!(fx.recorded_sub(0), None, "nothing is recorded before w");
            press(&mut app, Action::MergeSaveFile);

            // then the index records that side's commit, the path is no
            // longer in conflict, and the checkout was not moved
            assert_eq!(fx.recorded_sub(0), Some(wanted), "{}", message(&app));
            assert!(!fx.unmerged().contains(&"libs/sub".to_string()));
            assert!(current(&app).staged);
            assert_eq!(git_in(&fx.sub(), &["rev-parse", "HEAD"]), checked_out);
            assert!(message(&app).contains(side.name()), "{}", message(&app));
        }
    }
}

#[test]
fn writing_without_a_pick_changes_nothing() {
    // given the conflicted submodule with no side picked
    let fx = Fixture::new();
    let mut app = fx.app(GitBackendPreference::Libgit2);
    open_on(&mut app, "libs/sub");

    // when w, b and e are pressed
    press(&mut app, Action::MergeSaveFile);
    let after_write = message(&app);
    press(&mut app, Action::MergeTakeBoth);
    press(&mut app, Action::MergeEditFile);

    // then the conflict stands and each key says what to do instead
    assert!(after_write.contains("Pick a side first"), "{after_write}");
    assert!(fx.unmerged().contains(&"libs/sub".to_string()));
    assert!(current(&app).whole.as_ref().unwrap().pick.is_none());
    assert!(app.pending_editor_target.is_none());
}

#[test]
fn a_binary_file_takes_the_picked_side_in_the_index_and_on_disk() {
    for backend in BACKENDS {
        for (path, key, content) in [
            (
                "blob.bin",
                Action::MergeTakeOurs,
                b"\x00\x01\x02upstream".as_slice(),
            ),
            ("blob.bin", Action::MergeTakeTheirs, b"\x00\x01\x02mine"),
            ("raw.bin", Action::MergeTakeOurs, b"\x00\xff\xfeupstream"),
            ("raw.bin", Action::MergeTakeTheirs, b"\x00\xff\xfemine"),
        ] {
            // given a binary file changed on both sides
            let fx = Fixture::new();
            let mut app = fx.app(backend);
            open_on(&mut app, path);
            assert!(current(&app).whole.is_some(), "{path} is taken whole");

            // when a side is picked and written
            press(&mut app, key);
            press(&mut app, Action::MergeSaveFile);

            // then the file holds that side, staged and out of conflict
            assert_eq!(fx.read(path), content, "{}", message(&app));
            assert!(!fx.unmerged().contains(&path.to_string()));
            assert_eq!(fx.git(&["diff", "--name-only", "--", path]), "");
        }
    }
}

#[test]
fn a_path_one_side_deleted_is_deleted_or_kept_by_the_pick() {
    for backend in BACKENDS {
        // (path, key, what the file holds afterwards: None = deleted)
        let cases: [(&str, Action, Option<&[u8]>); 4] = [
            ("gone_ours.txt", Action::MergeTakeOurs, None),
            (
                "gone_ours.txt",
                Action::MergeTakeTheirs,
                Some(b"keep\nmine-edit\n"),
            ),
            (
                "gone_theirs.txt",
                Action::MergeTakeOurs,
                Some(b"keep\nupstream-edit\n"),
            ),
            ("gone_theirs.txt", Action::MergeTakeTheirs, None),
        ];
        for (path, key, expected) in cases {
            // given a path deleted on one side and edited on the other
            let fx = Fixture::new();
            let mut app = fx.app(backend);
            open_on(&mut app, path);

            // when a side is picked and written
            press(&mut app, key);
            press(&mut app, Action::MergeSaveFile);

            // then the deleting side removes the file, the editing side
            // keeps its version; either way the conflict is gone
            let on_disk = fx.root().join(path);
            match expected {
                None => {
                    assert!(!on_disk.exists(), "{path}: {}", message(&app));
                    assert_eq!(fx.git(&["ls-files", "--", path]), "");
                }
                Some(content) => assert_eq!(fx.read(path), content, "{}", message(&app)),
            }
            assert!(!fx.unmerged().contains(&path.to_string()));
        }
    }
}

#[test]
fn a_text_file_resolved_by_hand_still_only_waits_for_w() {
    // given the text conflict with its markers edited away in an editor
    let fx = Fixture::new();
    fx.write("text.txt", b"a\nB-merged-by-hand\nc\n");
    let mut app = fx.app(GitBackendPreference::Libgit2);

    // when the merge view opens on it and w is pressed
    open_on(&mut app, "text.txt");
    assert!(current(&app).whole.is_none(), "not a whole-side conflict");
    press(&mut app, Action::MergeSaveFile);

    // then the hand-made content is what gets staged
    assert_eq!(fx.read("text.txt"), b"a\nB-merged-by-hand\nc\n");
    assert!(!fx.unmerged().contains(&"text.txt".to_string()));
}

#[test]
fn the_other_side_can_be_taken_after_one_was_written() {
    // given the submodule already written as ours
    let fx = Fixture::new();
    let theirs = fx.recorded_sub(3).expect("their commit");
    let mut app = fx.app(GitBackendPreference::Libgit2);
    open_on(&mut app, "gone_ours.txt");
    press(&mut app, Action::MergeTakeOurs);
    press(&mut app, Action::MergeSaveFile);
    assert!(!fx.root().join("gone_ours.txt").exists());
    {
        let view = app.merge_view.as_mut().unwrap();
        view.current_file = view
            .files
            .iter()
            .position(|f| f.path == Path::new("libs/sub"))
            .unwrap();
    }
    press(&mut app, Action::MergeTakeOurs);
    press(&mut app, Action::MergeSaveFile);

    // when the other side is picked and written, for both paths
    press(&mut app, Action::MergeTakeTheirs);
    assert!(!current(&app).staged, "a new pick is not yet staged");
    press(&mut app, Action::MergeSaveFile);
    {
        let view = app.merge_view.as_mut().unwrap();
        view.current_file = view
            .files
            .iter()
            .position(|f| f.path == Path::new("gone_ours.txt"))
            .unwrap();
    }
    press(&mut app, Action::MergeTakeTheirs);
    press(&mut app, Action::MergeSaveFile);

    // then the index and the tree follow the later pick
    assert_eq!(fx.recorded_sub(0), Some(theirs));
    assert_eq!(fx.read("gone_ours.txt"), b"keep\nmine-edit\n");
}

#[test]
fn the_rebase_continues_once_every_kind_of_conflict_is_settled() {
    for backend in BACKENDS {
        // given the rebase stopped on six conflicts of four kinds
        let fx = Fixture::new();
        let mut app = fx.app(backend);
        app.open_merge_view(InputMode::Normal).expect("open");
        let count = app.merge_view.as_ref().unwrap().files.len();
        assert_eq!(count, 6);

        // when every file takes theirs and is written, in view order
        for idx in 0..count {
            app.merge_view.as_mut().unwrap().current_file = idx;
            assert_eq!(
                app.input_mode,
                InputMode::MergeConflict,
                "no prompt before the last file: {}",
                message(&app)
            );
            press(&mut app, Action::MergeTakeTheirs);
            press(&mut app, Action::MergeSaveFile);
        }

        // then nothing is in conflict, the text file kept its other
        // lines, and tuicr offers to continue; continuing ends the rebase
        assert!(fx.unmerged().is_empty(), "{:?}", fx.unmerged());
        assert_eq!(fx.read("text.txt"), b"a\nB-mine\nc\n");
        assert_eq!(app.input_mode, InputMode::Confirm, "{}", message(&app));
        app.confirm_continue_merge_operation();
        assert!(
            !fx.root().join(".git/rebase-merge").exists(),
            "{}",
            message(&app)
        );
        assert_eq!(fx.git(&["log", "-1", "--format=%s"]), "my work");
        assert_eq!(
            fx.git(&["rev-parse", "HEAD:libs/sub"]),
            git_in(&fx.sub(), &["rev-parse", "HEAD"]),
            "theirs is the commit the submodule is checked out at"
        );
    }
}
