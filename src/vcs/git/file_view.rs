//! What the code view reads from git: the files of a revision, one file's
//! content, its history across renames, its blame, and the lines a commit
//! changed in it.
//!
//! Everything here is given the repository root and runs git with that as
//! the child's working directory. It opens no backend and never reads the
//! process's working directory, so the code view's worker threads can call
//! it whatever tuicr itself is doing. Nothing here writes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};

use super::{parse_blame_porcelain, run_git_command};
use crate::error::{Result, TuicrError};
use crate::vcs::traits::BlameLine;

/// Files larger than this are not loaded into the code view.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// How many commits of a file's history are read at most.
pub const HISTORY_LIMIT: usize = 2000;

/// One commit in a file's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRevision {
    pub id: String,
    pub short_id: String,
    pub author: String,
    pub time: DateTime<Utc>,
    pub summary: String,
    /// The file's path in this commit; the history follows renames, so it
    /// can differ from today's.
    pub path: PathBuf,
    /// The path the commit renamed the file from, when it did.
    pub renamed_from: Option<PathBuf>,
    /// `A`, `M`, `D`, `R`: what the commit did to the file.
    pub status: char,
}

/// The content of one file at one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    Text(String),
    Binary,
    TooLarge(u64),
}

/// What happened to a line of the new side of a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMark {
    Added,
    Modified,
}

/// The lines of a file a change touched, for the gutter's change bars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineMarks {
    /// 1-based new-side line numbers and what happened to each.
    pub changed: std::collections::BTreeMap<u32, LineMark>,
    /// Lines were removed right after these new-side line numbers; `0` is
    /// the top of the file.
    pub removed_after: BTreeSet<u32>,
}

impl LineMarks {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed_after.is_empty()
    }

    /// The first line of every run of changed lines, and every place lines
    /// were removed, in file order: where `]` / `[` stop.
    pub fn stops(&self) -> Vec<u32> {
        let mut stops: BTreeSet<u32> = BTreeSet::new();
        let mut previous: Option<u32> = None;
        for &line in self.changed.keys() {
            if previous.is_none_or(|p| p + 1 != line) {
                stops.insert(line);
            }
            previous = Some(line);
        }
        for &after in &self.removed_after {
            // A removal next to changed lines is part of that block.
            if !self.changed.contains_key(&after) && !self.changed.contains_key(&(after + 1)) {
                stops.insert(after.max(1));
            }
        }
        stops.into_iter().collect()
    }
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Every file of `revision`, or of the working tree when `None`: what is
/// tracked plus what is untracked and not ignored. Sorted by path.
pub fn list_files(root: &Path, revision: Option<&str>) -> Result<Vec<PathBuf>> {
    let output = match revision {
        Some(rev) => run_git_command(
            root,
            &[
                "-c",
                "core.quotepath=off",
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                rev,
            ],
        )?,
        None => run_git_command(
            root,
            &[
                "-c",
                "core.quotepath=off",
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?,
    };
    let files: BTreeSet<PathBuf> = output
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    Ok(files.into_iter().collect())
}

/// `path` (relative to `root`) as `revision` has it, or as it is on disk
/// when `None`.
pub fn read_file(root: &Path, path: &Path, revision: Option<&str>) -> Result<FileContent> {
    let text = match revision {
        Some(rev) => {
            let spec = format!("{rev}:{}", slashed(path));
            let size = run_git_command(root, &["cat-file", "-s", &spec])?;
            let size = size.trim().parse::<u64>().unwrap_or(0);
            if size > MAX_FILE_BYTES {
                return Ok(FileContent::TooLarge(size));
            }
            run_git_command(root, &["show", &spec])?
        }
        None => {
            let full = root.join(path);
            let meta = std::fs::metadata(&full)
                .map_err(|e| TuicrError::VcsCommand(format!("{}: {e}", path.display())))?;
            if !meta.is_file() {
                return Err(TuicrError::VcsCommand(format!(
                    "{} is not a file",
                    path.display()
                )));
            }
            if meta.len() > MAX_FILE_BYTES {
                return Ok(FileContent::TooLarge(meta.len()));
            }
            let bytes = std::fs::read(&full)
                .map_err(|e| TuicrError::VcsCommand(format!("{}: {e}", path.display())))?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    // What git itself goes by: a NUL in the first 8000 bytes.
    let head = &text.as_bytes()[..text.len().min(8000)];
    if head.contains(&0) {
        return Ok(FileContent::Binary);
    }
    Ok(FileContent::Text(text))
}

/// The commits that changed `path`, newest first, following the file across
/// renames. The walk starts at `revision`, or at `HEAD` when `None`.
pub fn file_history(
    root: &Path,
    path: &Path,
    revision: Option<&str>,
    limit: usize,
) -> Result<Vec<FileRevision>> {
    let limit = format!("--max-count={limit}");
    let path = slashed(path);
    let mut args = vec![
        "-c",
        "core.quotepath=off",
        "log",
        "--follow",
        "--name-status",
        "--no-color",
        limit.as_str(),
        "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s",
    ];
    if let Some(rev) = revision {
        args.push(rev);
    }
    args.extend(["--", path.as_str()]);
    let output = run_git_command(root, &args)?;
    Ok(parse_file_history(&output))
}

/// Records start with `\x1e`; the header line is `\x1f`-separated and the
/// lines after it are `--name-status` rows (`M\tpath`, `R087\told\tnew`).
fn parse_file_history(output: &str) -> Vec<FileRevision> {
    output
        .split('\x1e')
        .filter_map(|record| {
            let mut lines = record.lines();
            let mut fields = lines.next()?.split('\x1f');
            let id = fields.next()?.to_string();
            let short_id = fields.next()?.to_string();
            let author = fields.next()?.to_string();
            let time = fields.next()?.trim().parse::<i64>().ok()?;
            let summary = fields.next().unwrap_or("").to_string();
            if id.len() < 7 {
                return None;
            }
            let row = lines.find(|line| !line.trim().is_empty())?;
            let mut cols = row.split('\t');
            let status = cols.next()?.chars().next()?;
            let first = cols.next()?;
            let (path, renamed_from) = match cols.next() {
                Some(new) => (PathBuf::from(new), Some(PathBuf::from(first))),
                None => (PathBuf::from(first), None),
            };
            Some(FileRevision {
                id,
                short_id,
                author,
                time: Utc.timestamp_opt(time, 0).single()?,
                summary,
                path,
                // A copy (`C`) names its source too, but the file was not
                // renamed away from it.
                renamed_from: renamed_from.filter(|_| status == 'R'),
                status,
            })
        })
        .collect()
}

/// Blame `path` at `revision` (the working tree when `None`): one entry per
/// line, index 0 = line 1, `None` for lines no commit has yet.
pub fn blame(root: &Path, path: &Path, revision: Option<&str>) -> Result<Vec<Option<BlameLine>>> {
    let path = slashed(path);
    let mut args = vec!["blame", "--porcelain"];
    if let Some(rev) = revision {
        args.push(rev);
    }
    args.extend(["--", path.as_str()]);
    match run_git_command(root, &args) {
        Ok(output) => Ok(parse_blame_porcelain(&output)),
        // A file git does not track yet has no commits to blame: every
        // line of it is uncommitted, which an empty answer says.
        Err(e) if revision.is_none() && e.to_string().contains("no such path") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The lines of `path` that commit `revision` changed, against its first
/// parent (against nothing for a root commit). `renamed_from` is the path
/// the commit moved the file from, so that a rename is not read as a whole
/// new file.
pub fn commit_line_marks(
    root: &Path,
    path: &Path,
    revision: &str,
    renamed_from: Option<&Path>,
) -> Result<LineMarks> {
    let path = slashed(path);
    let old = renamed_from.map(slashed);
    let mut args = vec![
        "show",
        "--format=",
        "--no-color",
        "--no-ext-diff",
        "--first-parent",
        "-M",
        "-U0",
        revision,
        "--",
    ];
    if let Some(old) = old.as_deref() {
        args.push(old);
    }
    args.push(path.as_str());
    let output = run_git_command(root, &args)?;
    Ok(parse_zero_context_marks(&output))
}

/// The lines of the working-tree `path` that differ from `HEAD`.
pub fn working_tree_line_marks(root: &Path, path: &Path) -> Result<LineMarks> {
    let path = slashed(path);
    let output = run_git_command(
        root,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U0",
            "HEAD",
            "--",
            path.as_str(),
        ],
    )?;
    Ok(parse_zero_context_marks(&output))
}

/// Whether the working tree's `path` reads the same as it does in
/// `revision`, or in the index when there is none. False when the file is
/// not there, or either side cannot be read.
pub fn working_tree_matches(root: &Path, path: &Path, revision: Option<&str>) -> bool {
    let path = slashed(path);
    let stored = match revision {
        Some(revision) => format!("{revision}:{path}"),
        None => format!(":{path}"),
    };
    let Ok(stored) = run_git_command(root, &["rev-parse", "--verify", "--quiet", stored.as_str()])
    else {
        return false;
    };
    let Ok(current) = run_git_command(root, &["hash-object", "--", path.as_str()]) else {
        return false;
    };
    !stored.trim().is_empty() && stored.trim() == current.trim()
}

/// Read the `@@ -a,b +c,d @@` headers of a `-U0` patch: `d` new lines from
/// `c` on are additions when `b` is 0 and modifications otherwise, and `d`
/// of 0 is a removal after new line `c`.
fn parse_zero_context_marks(patch: &str) -> LineMarks {
    let mut marks = LineMarks::default();
    for line in patch.lines() {
        let Some(rest) = line.strip_prefix("@@ -") else {
            continue;
        };
        let Some((old, rest)) = rest.split_once(" +") else {
            continue;
        };
        let Some((new, _)) = rest.split_once(" @@") else {
            continue;
        };
        let span = |text: &str| -> Option<(u32, u32)> {
            match text.split_once(',') {
                Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
                None => Some((text.parse().ok()?, 1)),
            }
        };
        let (Some((_, old_count)), Some((new_start, new_count))) = (span(old), span(new)) else {
            continue;
        };
        if new_count == 0 {
            marks.removed_after.insert(new_start);
            continue;
        }
        let mark = if old_count == 0 {
            LineMark::Added
        } else {
            LineMark::Modified
        };
        for n in new_start..new_start + new_count {
            marks.changed.insert(n, mark);
        }
    }
    marks
}

/// One-line facts about `revision` for the code view's title: short id,
/// author date and subject.
pub fn describe_revision(root: &Path, revision: &str) -> Result<(String, DateTime<Utc>, String)> {
    let output = run_git_command(
        root,
        &[
            "log",
            "-1",
            "--no-color",
            "--format=%h%x1f%at%x1f%s",
            revision,
            "--",
        ],
    )?;
    let mut fields = output.trim_end().split('\x1f');
    let short = fields.next().unwrap_or_default().to_string();
    let time = fields
        .next()
        .and_then(|t| t.trim().parse::<i64>().ok())
        .and_then(|t| Utc.timestamp_opt(t, 0).single())
        .unwrap_or_default();
    let summary = fields.next().unwrap_or_default().to_string();
    if short.is_empty() {
        return Err(TuicrError::VcsCommand(format!(
            "unknown revision {revision}"
        )));
    }
    Ok((short, time, summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(root: &Path, args: &[&str]) -> String {
        run_git_command(root, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    /// `a.txt` written in three commits, the second renaming it to
    /// `dir/b.txt`; `bin.dat` is binary; `untracked.txt` is not added.
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.name", "Kim"]);
        git(root, &["config", "user.email", "kim@example.com"]);
        fs::write(root.join("a.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
        fs::write(root.join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "first"]);
        fs::create_dir(root.join("dir")).unwrap();
        git(root, &["mv", "a.txt", "dir/b.txt"]);
        fs::write(root.join("dir/b.txt"), "one\nTWO\nthree\nfour\nfive\n").unwrap();
        git(root, &["commit", "-qam", "rename and change two"]);
        fs::write(root.join("dir/b.txt"), "one\nTWO\nthree\nfive\nsix\n").unwrap();
        git(root, &["commit", "-qam", "drop four, add six"]);
        fs::write(root.join("untracked.txt"), "u\n").unwrap();
        dir
    }

    #[test]
    fn lists_the_working_tree_with_untracked_files_and_a_revision_without() {
        let dir = fixture();
        let root = dir.path();
        let tree = list_files(root, None).expect("ls");
        assert_eq!(
            tree,
            ["bin.dat", "dir/b.txt", "untracked.txt"].map(PathBuf::from)
        );
        let first = git(root, &["rev-parse", "HEAD~2"]);
        let at_first = list_files(root, Some(first.trim())).expect("ls-tree");
        assert_eq!(at_first, ["a.txt", "bin.dat"].map(PathBuf::from));
    }

    #[test]
    fn reads_the_disk_a_revision_and_knows_a_binary_file() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("dir/b.txt"), "edited\n").unwrap();
        assert_eq!(
            read_file(root, Path::new("dir/b.txt"), None).expect("disk"),
            FileContent::Text("edited\n".into())
        );
        assert_eq!(
            read_file(root, Path::new("dir/b.txt"), Some("HEAD")).expect("HEAD"),
            FileContent::Text("one\nTWO\nthree\nfive\nsix\n".into())
        );
        assert_eq!(
            read_file(root, Path::new("a.txt"), Some("HEAD~2")).expect("old name"),
            FileContent::Text("one\ntwo\nthree\nfour\nfive\n".into())
        );
        assert_eq!(
            read_file(root, Path::new("bin.dat"), None).expect("binary"),
            FileContent::Binary
        );
        assert!(read_file(root, Path::new("a.txt"), Some("HEAD")).is_err());
        assert!(read_file(root, Path::new("dir"), None).is_err());
    }

    #[test]
    fn history_follows_the_rename_and_names_each_commit_s_path() {
        let dir = fixture();
        let root = dir.path();
        let history = file_history(root, Path::new("dir/b.txt"), None, 50).expect("history");
        let rows: Vec<(&str, &str, char)> = history
            .iter()
            .map(|r| (r.summary.as_str(), r.path.to_str().unwrap(), r.status))
            .collect();
        assert_eq!(
            rows,
            [
                ("drop four, add six", "dir/b.txt", 'M'),
                ("rename and change two", "dir/b.txt", 'R'),
                ("first", "a.txt", 'A'),
            ]
        );
        assert_eq!(history[1].renamed_from, Some(PathBuf::from("a.txt")));
        assert_eq!(history[0].author, "Kim");
        assert_eq!(history[0].id.len(), 40);
        // Limited, and started from an older revision.
        let older = file_history(root, Path::new("dir/b.txt"), Some("HEAD~1"), 1).expect("older");
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].summary, "rename and change two");
    }

    #[test]
    fn blame_carries_the_subject_the_original_line_and_the_way_back() {
        let dir = fixture();
        let root = dir.path();
        let lines = blame(root, Path::new("dir/b.txt"), None).expect("blame");
        assert_eq!(lines.len(), 5);
        let line = |n: usize| lines[n - 1].as_ref().expect("committed");
        assert_eq!(line(1).summary, "first");
        assert_eq!(line(1).orig_path, "a.txt");
        assert!(line(1).previous.is_none(), "the file starts there");
        assert_eq!(line(2).summary, "rename and change two");
        assert_eq!(line(2).orig_path, "dir/b.txt");
        let (previous, previous_path) = line(2).previous.clone().expect("a way back");
        assert_eq!(previous, git(root, &["rev-parse", "HEAD~2"]).trim());
        assert_eq!(previous_path, "a.txt");
        // "five" was line 5 when it was written and is line 4 now.
        assert_eq!(line(4).summary, "first");
        assert_eq!(line(4).orig_line, 5);
        assert_eq!(line(5).summary, "drop four, add six");
    }

    #[test]
    fn marks_what_a_commit_changed_and_what_the_working_tree_changes() {
        let dir = fixture();
        let root = dir.path();
        // The rename commit: with the old path given, only line 2 changed.
        let renamed = commit_line_marks(
            root,
            Path::new("dir/b.txt"),
            "HEAD~1",
            Some(Path::new("a.txt")),
        )
        .expect("marks");
        assert_eq!(
            renamed.changed.iter().collect::<Vec<_>>(),
            [(&2, &LineMark::Modified)]
        );
        // The last commit removed "four" after line 3 and added line 5.
        let last = commit_line_marks(root, Path::new("dir/b.txt"), "HEAD", None).expect("marks");
        assert_eq!(
            last.changed.iter().collect::<Vec<_>>(),
            [(&5, &LineMark::Added)]
        );
        assert_eq!(last.removed_after.iter().collect::<Vec<_>>(), [&3]);
        assert_eq!(last.stops(), [3, 5]);
        // A root commit: every line is new.
        let root_marks =
            commit_line_marks(root, Path::new("a.txt"), "HEAD~2", None).expect("root marks");
        assert_eq!(root_marks.changed.len(), 5);
        assert!(root_marks.changed.values().all(|m| *m == LineMark::Added));

        fs::write(root.join("dir/b.txt"), "zero\none\nTWO\nthree\nfive\nSIX\n").unwrap();
        let tree = working_tree_line_marks(root, Path::new("dir/b.txt")).expect("tree marks");
        assert_eq!(
            tree.changed.iter().collect::<Vec<_>>(),
            [(&1, &LineMark::Added), (&6, &LineMark::Modified)]
        );
    }

    #[test]
    fn describes_a_revision() {
        let dir = fixture();
        let root = dir.path();
        let (short, _, summary) = describe_revision(root, "HEAD").expect("describe");
        assert_eq!(summary, "drop four, add six");
        assert!(short.len() >= 7);
        assert!(describe_revision(root, "no-such-rev").is_err());
    }
}
