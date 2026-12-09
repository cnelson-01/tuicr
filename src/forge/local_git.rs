//! Local git reads shared by the forge backends.
//!
//! Every backend prefers a blob from a local checkout over a REST round trip
//! when the PR's SHAs happen to be present, and editor-target resolution needs
//! the same read to open the reviewed revision. One copy lives here so those
//! callers cannot drift apart.

use std::ffi::OsStr;
use std::path::Path;

use crate::process::run_command_output_env;

/// Keeps git from fetching an object it does not have. In a partial clone
/// (`--filter=blob:none`) a missing blob is otherwise fetched from the
/// promisor remote on demand: a network round trip that also writes a
/// pack into `.git`. Git before 2.45 ignores the variable.
const NO_LAZY_FETCH: &[(&str, &str)] = &[("GIT_NO_LAZY_FETCH", "1")];

/// Read a git blob from the checkout at `repo_root` using
/// `git show <sha>:<path>`. An empty `sha` names the index's copy.
///
/// Both commands only read. They run with `--no-optional-locks`, so they
/// can never touch the index or wait on its lock, and with lazy fetching
/// off, so a blob a partial clone does not hold counts as missing instead
/// of being downloaded into `.git`: code intelligence reads the reviewed
/// revision through here and must leave the repository alone.
///
/// Returns `None` on any failure — the object is missing, `repo_root` is not a
/// checkout, or `git` is not on PATH — so callers fall back to the forge API.
/// The content is lossy UTF-8, so binary blobs come back mangled; callers that
/// can see a file's binary flag should check it first.
pub(crate) fn read_blob(repo_root: &Path, sha: &str, path: &Path) -> Option<String> {
    // Diff paths arrive with forward slashes, but a path joined on Windows can
    // carry backslashes, and git only resolves `<sha>:<path>` with slashes.
    let spec = format!("{}:{}", sha, path.to_string_lossy().replace('\\', "/"));
    let exists = run_command_output_env(
        "git",
        Some(repo_root),
        ["--no-optional-locks", "cat-file", "-e", spec.as_str()]
            .iter()
            .map(|s| OsStr::new(*s)),
        NO_LAZY_FETCH,
    );
    if exists.is_err() {
        return None;
    }
    run_command_output_env(
        "git",
        Some(repo_root),
        ["--no-optional-locks", "show", spec.as_str()]
            .iter()
            .map(|s| OsStr::new(*s)),
        NO_LAZY_FETCH,
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::run_command_output;
    use std::path::PathBuf;

    fn git(dir: &Path, args: &[&str]) {
        run_command_output("git", Some(dir), args.iter().map(|s| OsStr::new(*s)))
            .expect("git command");
    }

    #[test]
    fn reads_a_blob_at_a_commit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        git(root, &["init", "--quiet"]);
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "test"]);
        std::fs::write(root.join("file.txt"), "one\ntwo\n").expect("write");
        git(root, &["add", "file.txt"]);
        git(root, &["commit", "--quiet", "-m", "add file"]);
        let sha = run_command_output(
            "git",
            Some(root),
            ["rev-parse", "HEAD"].iter().map(|s| OsStr::new(*s)),
        )
        .expect("rev-parse");
        let sha = sha.trim();

        // The worktree copy changing must not change what the blob read
        // returns — that difference is exactly what editor targets check.
        std::fs::write(root.join("file.txt"), "clobbered\n").expect("write");

        assert_eq!(
            read_blob(root, sha, &PathBuf::from("file.txt")),
            Some("one\ntwo\n".to_string())
        );
        assert_eq!(read_blob(root, sha, &PathBuf::from("missing.txt")), None);
        assert_eq!(
            read_blob(root, "deadbeef", &PathBuf::from("file.txt")),
            None
        );
    }

    fn git_out(dir: &Path, args: &[&str]) -> String {
        run_command_output("git", Some(dir), args.iter().map(|s| OsStr::new(*s)))
            .expect("git command")
    }

    fn pack_names(repo: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(repo.join(".git/objects/pack"))
            .expect("pack directory")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_blob_a_partial_clone_does_not_hold_is_missing_not_fetched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let origin = dir.path().join("origin");
        std::fs::create_dir(&origin).expect("mkdir");
        git(&origin, &["init", "--quiet"]);
        git(&origin, &["config", "user.email", "test@example.com"]);
        git(&origin, &["config", "user.name", "test"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        git(
            &origin,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        std::fs::write(origin.join("file.txt"), "one\ntwo\n").expect("write");
        git(&origin, &["add", "file.txt"]);
        git(&origin, &["commit", "--quiet", "-m", "add file"]);
        let sha = git_out(&origin, &["rev-parse", "HEAD"]);
        let sha = sha.trim();

        let clone = dir.path().join("clone");
        let url = format!("file://{}", origin.display());
        git(
            dir.path(),
            &[
                "clone",
                "--quiet",
                "--filter=blob:none",
                "--no-checkout",
                &url,
                "clone",
            ],
        );
        // A git too old to make a partial clone holds the blob, and there
        // is nothing to test.
        let missing = git_out(
            &clone,
            &["rev-list", "--objects", "--missing=print", "HEAD"],
        );
        if !missing.lines().any(|line| line.starts_with('?')) {
            eprintln!("skipping: this git did not make a partial clone");
            return;
        }

        let before = pack_names(&clone);
        assert_eq!(read_blob(&clone, sha, &PathBuf::from("file.txt")), None);
        assert_eq!(pack_names(&clone), before, "a pack was fetched into .git");
    }
}
