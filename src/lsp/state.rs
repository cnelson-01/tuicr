//! Where code intelligence keeps its files: one directory per reviewed
//! repository, under the user's cache directory and never inside a
//! worktree.
//!
//! ```text
//! <base>/<repo-id>/
//!   cdb/compile_commands.json   link to the compile database in use, or
//!                               a filtered copy of it (see `compile_db`)
//!   cdb/.cache/clangd/index/    clangd's background index
//!   run/                        the server's working directory, empty
//!   module-cache/               clang's module cache, for a database
//!                               whose commands use modules
//!   cmake-build/                `:lsp cmake` configures here
//!   clangd.log  cmake.log
//! ```
//!
//! `<base>` is `<cache>/lsp` (`~/Library/Caches/tuicr/lsp` on macOS,
//! `~/.cache/tuicr/lsp` on Linux) unless `TUICR_LSP_STATE_DIR` names
//! another directory.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Environment variable that replaces the base directory.
pub const STATE_DIR_ENV: &str = "TUICR_LSP_STATE_DIR";

/// The base directory holding one state directory per repository: the
/// value of `TUICR_LSP_STATE_DIR` when it is set, else `<cache>/lsp`.
/// `None` when the platform has no cache directory to offer.
pub fn default_base_dir() -> Option<PathBuf> {
    base_dir_from(std::env::var_os(STATE_DIR_ENV).map(PathBuf::from))
}

fn base_dir_from(env_value: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(dir) = env_value.filter(|dir| !dir.as_os_str().is_empty()) {
        return Some(std::path::absolute(&dir).unwrap_or(dir));
    }
    directories::ProjectDirs::from("", "", "tuicr").map(|dirs| dirs.cache_dir().join("lsp"))
}

/// The worktree root with symlinks resolved, or as given when it cannot
/// be resolved.
pub fn canonical_root(root: &Path) -> PathBuf {
    std::fs::canonicalize(root)
        .or_else(|_| std::path::absolute(root))
        .unwrap_or_else(|_| root.to_path_buf())
}

/// `<worktree dir name>-<first 12 hex of sha256(canonical root)>`: readable
/// in a directory listing, and distinct for two checkouts of one name.
pub fn repo_id(root: &Path) -> String {
    let canonical = canonical_root(root);
    let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let name: String = canonical
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let name = name.trim_matches('.');
    if name.is_empty() {
        format!("root-{hex}")
    } else {
        format!("{name}-{hex}")
    }
}

/// The state directory of one repository. Building one touches nothing on
/// disk; [`StateDir::ensure`] creates it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateDir {
    dir: PathBuf,
}

impl StateDir {
    /// The state directory for `worktree_root` under `base`.
    pub fn new(base: &Path, worktree_root: &Path) -> Self {
        Self {
            dir: base.join(repo_id(worktree_root)),
        }
    }

    /// The state directory under the default base, or `None` when there is
    /// no cache directory.
    pub fn for_root(worktree_root: &Path) -> Option<Self> {
        default_base_dir().map(|base| Self::new(&base, worktree_root))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What `--compile-commands-dir` points at. It must exist before the
    /// server starts: clangd answers a missing directory by searching the
    /// source tree, which is what writes `.cache/` into a repository.
    pub fn cdb_dir(&self) -> PathBuf {
        self.dir.join("cdb")
    }

    /// The link (or copy) of the compile database in use.
    pub fn cdb_link(&self) -> PathBuf {
        self.cdb_dir().join("compile_commands.json")
    }

    /// Where clangd writes its background index.
    pub fn index_dir(&self) -> PathBuf {
        self.cdb_dir().join(".cache").join("clangd").join("index")
    }

    /// The server's working directory. Never the worktree: a compiler
    /// option that names an output file by a relative path (`-MJ x.json`)
    /// is resolved against the working directory of the process that
    /// reads it, and such an option can reach the server from the
    /// repository's own `.clangd` or compile database. Kept apart from
    /// `cdb/` so nothing written here can stand in for the database.
    pub fn run_dir(&self) -> PathBuf {
        self.dir.join("run")
    }

    /// Where the compiler's module cache goes when the compile database
    /// uses modules, instead of wherever the database (or the compiler's
    /// default) would put it.
    pub fn module_cache_dir(&self) -> PathBuf {
        self.dir.join("module-cache")
    }

    pub fn cmake_build_dir(&self) -> PathBuf {
        self.dir.join("cmake-build")
    }

    pub fn server_log(&self) -> PathBuf {
        self.dir.join("clangd.log")
    }

    pub fn cmake_log(&self) -> PathBuf {
        self.dir.join("cmake.log")
    }

    /// Create the directory, and `cdb/` and `run/` inside it.
    pub fn ensure(&self) -> io::Result<()> {
        std::fs::create_dir_all(self.cdb_dir())?;
        std::fs::create_dir_all(self.run_dir())
    }

    /// Whether this directory lies inside `worktree_root`. Such a state
    /// directory must not be used: everything written to it would land in
    /// the repository under review.
    pub fn is_inside(&self, worktree_root: &Path) -> bool {
        let root = canonical_root(worktree_root);
        // The directory may not exist yet, so resolve the nearest ancestor
        // that does and put the rest back on.
        let mut existing = self.dir.clone();
        let mut tail = Vec::new();
        let resolved = loop {
            match std::fs::canonicalize(&existing) {
                Ok(resolved) => break resolved,
                Err(_) => {
                    let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
                        break existing.clone();
                    };
                    tail.push(name);
                    if !existing.pop() {
                        break existing.clone();
                    }
                }
            }
        };
        let mut full = resolved;
        for name in tail.into_iter().rev() {
            full.push(name);
        }
        full.starts_with(&root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_id_is_stable_and_names_the_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("my-project");
        std::fs::create_dir(&root).expect("mkdir");

        let id = repo_id(&root);
        assert_eq!(id, repo_id(&root));
        let (name, hash) = id.rsplit_once('-').expect("name-hash");
        assert_eq!(name, "my-project");
        assert_eq!(hash.len(), 12);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn repo_id_is_the_same_through_a_relative_or_dotted_spelling() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("sub")).expect("mkdir");
        let dotted = root.join("sub").join("..");
        assert_eq!(repo_id(&root), repo_id(&dotted));
    }

    #[cfg(unix)]
    #[test]
    fn repo_id_follows_symlinks_to_the_real_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("real");
        std::fs::create_dir(&root).expect("mkdir");
        let link = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &link).expect("symlink");
        assert_eq!(repo_id(&root), repo_id(&link));
    }

    #[test]
    fn two_checkouts_with_one_name_get_different_ids() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a").join("repo");
        let b = dir.path().join("b").join("repo");
        std::fs::create_dir_all(&a).expect("mkdir");
        std::fs::create_dir_all(&b).expect("mkdir");
        let (id_a, id_b) = (repo_id(&a), repo_id(&b));
        assert_ne!(id_a, id_b);
        assert!(id_a.starts_with("repo-") && id_b.starts_with("repo-"));
    }

    #[test]
    fn odd_directory_names_become_safe_path_components() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("my repo (v2) é");
        std::fs::create_dir(&root).expect("mkdir");
        let id = repo_id(&root);
        assert!(id.starts_with("my_repo__v2___-"), "{id}");
        assert!(
            id.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        );
    }

    #[test]
    fn a_root_that_does_not_exist_still_has_an_id() {
        let id = repo_id(Path::new("/nonexistent/tuicr-lsp-test/thing"));
        assert!(id.starts_with("thing-"));
        assert_eq!(id, repo_id(Path::new("/nonexistent/tuicr-lsp-test/thing")));
    }

    #[test]
    fn the_layout_matches_the_design() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).expect("mkdir");
        let base = dir.path().join("state");
        let state = StateDir::new(&base, &root);

        assert_eq!(state.dir(), base.join(repo_id(&root)));
        assert_eq!(state.cdb_dir(), state.dir().join("cdb"));
        assert_eq!(
            state.cdb_link(),
            state.dir().join("cdb").join("compile_commands.json")
        );
        assert_eq!(
            state.index_dir(),
            state.dir().join("cdb/.cache/clangd/index")
        );
        assert_eq!(state.cmake_build_dir(), state.dir().join("cmake-build"));
        assert_eq!(state.run_dir(), state.dir().join("run"));
        assert_eq!(state.module_cache_dir(), state.dir().join("module-cache"));
        assert_eq!(state.server_log(), state.dir().join("clangd.log"));
        assert_eq!(state.cmake_log(), state.dir().join("cmake.log"));

        // Building the paths wrote nothing.
        assert!(!base.exists());
        state.ensure().expect("ensure");
        assert!(state.cdb_dir().is_dir());
        assert!(state.run_dir().is_dir());
        // The module cache is the compiler's to create, when it needs one.
        assert!(!state.module_cache_dir().exists());
        state.ensure().expect("ensure twice");
    }

    #[test]
    fn the_environment_variable_replaces_the_base() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            base_dir_from(Some(dir.path().to_path_buf())),
            Some(dir.path().to_path_buf())
        );
        // A relative value is anchored, so a later chdir cannot move it.
        let relative = base_dir_from(Some(PathBuf::from("lsp-state"))).expect("base");
        assert!(relative.is_absolute());
        assert!(relative.ends_with("lsp-state"));
        // Empty means unset.
        let fallback = base_dir_from(Some(PathBuf::new()));
        assert_eq!(fallback, base_dir_from(None));
        if let Some(fallback) = fallback {
            assert!(fallback.ends_with("lsp"));
        }
    }

    #[test]
    fn a_state_directory_inside_the_worktree_is_detected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).expect("mkdir");

        let inside = StateDir::new(&root.join(".tuicr-state"), &root);
        assert!(inside.is_inside(&root));

        let outside = StateDir::new(&dir.path().join("state"), &root);
        assert!(!outside.is_inside(&root));

        // A sibling whose name merely starts with the root's is outside.
        let sibling = StateDir::new(&dir.path().join("repo-state"), &root);
        assert!(!sibling.is_inside(&root));
    }

    #[cfg(unix)]
    #[test]
    fn a_state_directory_reached_through_a_symlink_into_the_worktree_is_detected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("hidden")).expect("mkdir");
        let link = dir.path().join("looks-outside");
        std::os::unix::fs::symlink(root.join("hidden"), &link).expect("symlink");
        let state = StateDir::new(&link, &root);
        assert!(state.is_inside(&root));
    }
}
