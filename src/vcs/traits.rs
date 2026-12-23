use chrono::{DateTime, Utc};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::model::{DiffFile, DiffLine, FileStatus};
use crate::syntax::SyntaxHighlighter;
use crate::vcs::conflict::{ConflictDetails, ConflictEntry, ConflictStages};

/// Extensions whose whitespace is ignored by the built-in auto table.
pub(crate) const AUTO_IGNORE_WHITESPACE_EXTENSIONS: &[&str] =
    &["json", "js", "jsx", "mjs", "cjs", "ts", "tsx", "rs"];

/// Information about the VCS type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcsType {
    Git,
    Mercurial,
    Jujutsu,
    File,
}

impl std::fmt::Display for VcsType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VcsType::Git => write!(f, "git"),
            VcsType::Mercurial => write!(f, "hg"),
            VcsType::Jujutsu => write!(f, "jj"),
            VcsType::File => write!(f, "file"),
        }
    }
}

/// Repository information
#[derive(Debug, Clone)]
pub struct VcsInfo {
    pub root_path: PathBuf,
    pub head_commit: String,
    pub branch_name: Option<String>,
    /// VCS type - displayed in status bar header
    pub vcs_type: VcsType,
}

/// Per-extension ignore decisions used by [`DiffWhitespaceMode::Auto`].
///
/// Built-in ignored extensions are JSON/JavaScript/TypeScript/Rust. User
/// overrides replace the decision for an extension; they never invert a
/// separate boolean. Unknown extensions, extensionless files, Python, and
/// YAML compare whitespace normally unless overridden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhitespaceAutoPolicy {
    ignore_extensions: HashMap<String, bool>,
}

impl Default for WhitespaceAutoPolicy {
    fn default() -> Self {
        Self::builtin()
    }
}

impl WhitespaceAutoPolicy {
    pub fn builtin() -> Self {
        Self {
            ignore_extensions: AUTO_IGNORE_WHITESPACE_EXTENSIONS
                .iter()
                .map(|ext| ((*ext).to_string(), true))
                .collect(),
        }
    }

    pub fn with_overrides(overrides: impl IntoIterator<Item = (String, bool)>) -> Self {
        let mut policy = Self::builtin();
        for (ext, ignore) in overrides {
            policy.ignore_extensions.insert(ext, ignore);
        }
        policy
    }

    pub fn ignores_extension(&self, ext: &str) -> bool {
        self.ignore_extensions.get(ext).copied().unwrap_or(false)
    }

    pub fn ignores_diff_file(&self, file: &DiffFile) -> bool {
        comparison_extension(file.old_path.as_deref(), file.new_path.as_deref())
            .is_some_and(|ext| self.ignores_extension(&ext))
    }
}

/// Extension used to choose a whitespace comparison, matching `DiffFile`
/// display/syntax path precedence: destination for additions/renames/copies
/// and modified files, source for deletions. Non-UTF-8 and missing
/// extensions yield `None` (Normal comparison).
pub(crate) fn comparison_extension(
    old_path: Option<&Path>,
    new_path: Option<&Path>,
) -> Option<String> {
    let path = new_path.or(old_path)?;
    let ext = path.extension()?.to_str()?;
    if ext.is_empty() {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// Whitespace comparison policy used when a backend materializes diff hunks.
///
/// This is a local-diff setting,
/// not a review-session identity or forge option.
/// Cheap change probes intentionally ignore it so selectors can still show
/// staged/unstaged choices before the full diff is loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DiffWhitespaceMode {
    /// Compare whitespace normally.
    #[default]
    Normal,
    /// Ignore all whitespace while comparing lines.
    IgnoreAll,
    /// Choose Normal vs IgnoreAll per file from an owned extension table.
    Auto(WhitespaceAutoPolicy),
}

impl DiffWhitespaceMode {
    pub fn ignores_all(&self) -> bool {
        matches!(self, Self::IgnoreAll)
    }
}

/// Commit information for commit selection UI
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub id: String,
    pub short_id: String,
    /// Optional branch label for this commit in commit selection UI.
    /// For Git this is populated for commits that are branch tips.
    pub branch_name: Option<String>,
    /// Parent commit IDs, first parent first. Drives the commit-graph
    /// track gutter in the selector; empty when the backend doesn't
    /// report parents (hg/jj, pseudo entries).
    pub parent_ids: Vec<String>,
    /// Every ref pointing at this commit: local branches, remote-tracking
    /// branches, and tags, in that order. Rendered as chips in the log.
    /// Empty for backends that only report `branch_name`.
    pub refs: Vec<RefLabel>,
    /// Whether HEAD points at this commit.
    pub is_head: bool,
    pub summary: String,
    pub body: Option<String>,
    pub author: String,
    pub time: DateTime<Utc>,
}

/// What an interactive rebase does with one commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    /// Keep the change, replace the message with [`RebaseStep::message`].
    Reword,
    /// Fold into the commit above it, combining the messages.
    Squash,
    /// Fold into the commit above it, keeping that commit's message.
    Fixup,
    Drop,
}

impl RebaseAction {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Reword => "reword",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }

    /// Whether the commit is folded into the one before it.
    pub fn melds(self) -> bool {
        matches!(self, Self::Squash | Self::Fixup)
    }
}

/// One line of an interactive rebase todo, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseStep {
    pub action: RebaseAction,
    pub id: String,
    /// New full message for [`RebaseAction::Reword`].
    pub message: Option<String>,
}

/// A ref that points at a commit, for the log's label chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLabel {
    pub name: String,
    pub kind: RefKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    /// The `refs/heads/*` branch HEAD is attached to (the checked-out
    /// branch). Listed first and labelled `HEAD → name` in the log.
    Head,
    /// `refs/heads/*`
    Local,
    /// `refs/remotes/*`
    Remote,
    /// `refs/tags/*`
    Tag,
}

/// A log filter. Free words match the commit message (every word must
/// match, case-insensitively), `author:NAME` matches the author,
/// `path:PATH` keeps commits touching that path, `branch:NAME` walks only
/// branches (local and remote-tracking) whose name contains NAME, and
/// `ref:NAME` walks exactly that ref (what the branch picker's log uses).
/// Typed as one line: `fix retry author:kim path:src/net branch:release`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitQuery {
    pub text: Vec<String>,
    pub author: Option<String>,
    pub path: Option<String>,
    /// Substrings; each becomes a `*NAME*` glob over branch names.
    pub branch: Vec<String>,
    /// Exact revisions to walk instead of every branch.
    pub refs: Vec<String>,
}

impl CommitQuery {
    /// `None` when the input holds nothing to filter on.
    pub fn parse(input: &str) -> Option<Self> {
        let mut query = Self::default();
        for word in input.split_whitespace() {
            if let Some(author) = word.strip_prefix("author:") {
                if !author.is_empty() {
                    query.author = Some(author.to_string());
                }
            } else if let Some(path) = word.strip_prefix("path:") {
                if !path.is_empty() {
                    query.path = Some(path.to_string());
                }
            } else if let Some(branch) = word.strip_prefix("branch:") {
                if !branch.is_empty() {
                    query.branch.push(branch.to_string());
                }
            } else if let Some(rev) = word.strip_prefix("ref:") {
                if !rev.is_empty() {
                    query.refs.push(rev.to_string());
                }
            } else {
                query.text.push(word.to_string());
            }
        }
        (!query.is_empty()).then_some(query)
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.author.is_none()
            && self.path.is_none()
            && self.branch.is_empty()
            && self.refs.is_empty()
    }
}

impl std::fmt::Display for CommitQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = self.text.clone();
        if let Some(author) = &self.author {
            parts.push(format!("author:{author}"));
        }
        if let Some(path) = &self.path {
            parts.push(format!("path:{path}"));
        }
        for branch in &self.branch {
            parts.push(format!("branch:{branch}"));
        }
        for rev in &self.refs {
            parts.push(format!("ref:{rev}"));
        }
        f.write_str(&parts.join(" "))
    }
}

/// Which diff a hunk was displayed from. Hunk operations re-read that diff
/// from git and apply only the hunk with the same `@@` coordinates, so the
/// rendered lines never have to be turned back into a patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HunkScope {
    /// HEAD → working tree (the combined and working-tree reviews).
    WorkingTree,
    /// index → working tree (the unstaged review).
    Unstaged,
    /// HEAD → index (the staged review).
    Staged,
}

/// Lines picked out of one hunk for a partial stage or unstage: deletions
/// by old line number, additions by new line number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinePick {
    pub old: std::collections::BTreeSet<u32>,
    pub new: std::collections::BTreeSet<u32>,
}

impl LinePick {
    pub fn is_empty(&self) -> bool {
        self.old.is_empty() && self.new.is_empty()
    }
}

/// Who last touched a line, for the blame gutter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlameLine {
    pub sha: String,
    pub author: String,
    pub time: DateTime<Utc>,
    /// First line of the commit message.
    pub summary: String,
    /// The line's number in `sha`'s own version of the file.
    pub orig_line: u32,
    /// The file's path in `sha`; another one than today's after a rename.
    pub orig_path: String,
    /// The commit `sha` changed the file from, and the file's path there.
    /// `None` when `sha` is where the file starts.
    pub previous: Option<(String, String)>,
}

/// How `git reset` treats the index and working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Move the branch; keep index and working tree (changes stay staged).
    Soft,
    /// Move the branch and reset the index; keep the working tree.
    Mixed,
    /// Move the branch, index, and working tree. Destructive.
    Hard,
    /// Move the branch and the files that differ, keeping uncommitted
    /// changes. Git refuses when one of them is in a file that differs.
    Keep,
}

/// One `git stash list` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// `N` in `stash@{N}`.
    pub index: usize,
    pub message: String,
}

/// Which list of the changes window a path belongs to. The order is the
/// display order: what blocks a commit first, then what the next commit
/// holds, then what it could hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChangeArea {
    /// Unmerged paths of an in-progress merge / rebase / cherry-pick.
    Conflict,
    /// HEAD → index: what `:commit` would record.
    Staged,
    /// index → working tree, tracked paths only.
    Unstaged,
    /// Paths git does not know about (`??`).
    Untracked,
}

impl ChangeArea {
    pub const ALL: [ChangeArea; 4] = [
        ChangeArea::Conflict,
        ChangeArea::Staged,
        ChangeArea::Unstaged,
        ChangeArea::Untracked,
    ];

    /// Group heading in the changes window.
    pub fn label(self) -> &'static str {
        match self {
            ChangeArea::Conflict => "Conflicts",
            ChangeArea::Staged => "Staged",
            ChangeArea::Unstaged => "Unstaged",
            ChangeArea::Untracked => "Untracked",
        }
    }

    /// Lowercase noun for counts and messages (`2 staged`).
    pub fn noun(self) -> &'static str {
        match self {
            ChangeArea::Conflict => "conflict",
            ChangeArea::Staged => "staged",
            ChangeArea::Unstaged => "unstaged",
            ChangeArea::Untracked => "untracked",
        }
    }
}

/// How a submodule differs from the commit its superproject records, as
/// `git status` reports it (`S<C><M><U>` in porcelain v2) plus commit
/// counts between the recorded commit and the submodule's HEAD.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubmoduleState {
    /// The submodule's HEAD is not the recorded commit.
    pub commit_changed: bool,
    /// Tracked files inside the submodule are modified (worktree or index).
    pub modified: bool,
    /// The submodule has untracked files.
    pub untracked: bool,
    /// Commits the submodule's checkout has that the recorded commit lacks.
    pub ahead: usize,
    /// Commits the recorded commit has that the submodule's checkout lacks.
    pub behind: usize,
}

impl SubmoduleState {
    /// Whether anything inside the submodule's worktree differs, which is
    /// what the changes window lists nested under the submodule row.
    pub fn is_dirty(&self) -> bool {
        self.modified || self.untracked
    }
}

/// A submodule commit the superproject records and no remote of the
/// submodule has, with the push that puts it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmodulePush {
    /// The submodule, relative to the repository root.
    pub path: PathBuf,
    /// The recorded commit (full id): what is pushed, and no further.
    pub commit: String,
    pub remote: String,
    /// The branch on `remote` it goes to.
    pub branch: String,
    /// The commit is on no local branch of the submodule.
    pub detached: bool,
    /// The local branch to give `remote/branch` as its upstream.
    pub track: Option<String>,
    /// How many commits the push sends.
    pub count: usize,
    /// `<short id> <subject>` of the newest of them, newest first.
    pub commits: Vec<String>,
}

/// A recorded submodule commit no remote has, and that can't be pushed from
/// here as things are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpushableSubmodule {
    /// The submodule, relative to the repository root.
    pub path: PathBuf,
    /// The recorded commit (short id).
    pub commit: String,
    pub reason: String,
}

/// What pushing the checked-out branch needs from the submodules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubmodulePushPlan {
    /// In the order to push them: a nested submodule before the one that
    /// records it, and all of them before the superproject.
    pub pushes: Vec<SubmodulePush>,
    pub blocked: Vec<UnpushableSubmodule>,
}

/// One row of `git status`, for the changes window.
///
/// A path that is both staged and modified again appears twice, once in
/// each area, as an IDE's commit window shows it. Entries inside a dirty
/// submodule carry the submodule's path in `repo` and sit right after the
/// submodule's own `Unstaged` row, at `depth + 1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    /// The worktree this entry lives in, relative to the repository root:
    /// empty for the root itself, the submodule's path otherwise. Every
    /// operation on the entry runs git there.
    pub repo: PathBuf,
    pub area: ChangeArea,
    /// Path relative to `repo`. The new path for a rename.
    pub path: PathBuf,
    /// The old path of a rename or copy.
    pub orig_path: Option<PathBuf>,
    /// Git's status letter (`M`, `A`, `D`, `R`, `C`, `T`, `?`), or the
    /// two-letter unmerged pair (`UU`, `AA`, `DU`, ...) for a conflict.
    pub code: String,
    /// `Some` when the path is a submodule.
    pub submodule: Option<SubmoduleState>,
    /// 0 at the root, 1 inside a submodule, 2 inside a nested submodule.
    pub depth: usize,
}

impl StatusEntry {
    pub fn is_submodule(&self) -> bool {
        self.submodule.is_some()
    }

    /// The worktree path a submodule entry stands for, relative to the
    /// root: where its nested entries run git.
    pub fn worktree(&self) -> PathBuf {
        self.repo.join(&self.path)
    }

    /// The status letter shown in the window: `S` for a submodule, the
    /// first letter of a conflict pair, git's letter otherwise.
    pub fn glyph(&self) -> char {
        if self.is_submodule() {
            'S'
        } else {
            self.code.chars().next().unwrap_or('?')
        }
    }
}

/// One row of the branch picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    /// Short name: `main`, or `origin/main` for remote-tracking branches.
    pub name: String,
    pub tip_id: String,
    pub is_current: bool,
    pub is_remote: bool,
    /// Upstream short name for a local branch that tracks one.
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    /// The tracked upstream no longer exists.
    pub upstream_gone: bool,
}

/// ResolvedRevisionRange is the VCS boundary's parsed form of a user-provided
/// revision expression.
///
/// It preserves the knowledge gained while resolving the expression so callers
/// do not need to keep passing the raw revision string through lower layers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRevisionRange<'a> {
    /// Commit IDs selected by the expression, oldest first.
    pub commit_ids: Cow<'a, [String]>,

    /// Boundary to use when materializing the file diff for this range.
    pub diff_target: RevisionDiffTarget,
}

impl<'a> ResolvedRevisionRange<'a> {
    /// Build a range from borrowed commit IDs and a diff boundary.
    ///
    /// Selection and reload paths use this when application state already
    /// stores the selected commits and no clone is needed.
    pub fn from_commit_ids(commit_ids: &'a [String], diff_target: RevisionDiffTarget) -> Self {
        Self {
            commit_ids: Cow::Borrowed(commit_ids),
            diff_target,
        }
    }

    /// Build a range from owned commit IDs and a diff boundary.
    ///
    /// VCS adapters use this after resolving both the commit list and the
    /// old/new diff target that should be used to materialize the range.
    pub fn from_owned_commit_ids(commit_ids: Vec<String>, diff_target: RevisionDiffTarget) -> Self {
        Self {
            commit_ids: Cow::Owned(commit_ids),
            diff_target,
        }
    }
}

/// RevisionDiffTarget describes the old and new sides of a revision diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionDiffTarget {
    /// Infer diff endpoints from the selected commit list.
    ///
    /// This is used when the user selected commits as commits,
    /// for example through the inline commit selector,
    /// reloading an active commit-range session,
    /// or a backend that only reports a resolved commit list.
    /// In this mode,
    /// backends infer the old side from the oldest selected commit.
    CommitList,

    /// Compare the resolved base revision to the resolved head revision.
    ///
    /// This is used when the user supplied a revision expression,
    /// for example `tuicr -r A..B`,
    /// `tuicr -r A...B`,
    /// or `tuicr -r REV`.
    /// In this mode,
    /// the parsed expression supplies the diff boundary directly.
    Explicit {
        /// Old side of the diff, or None for the empty tree.
        base: Option<String>,

        /// New side of the diff.
        head: String,
    },
}

/// The log's leftmost track: the repository's main line, with the local
/// branch drawn on top of its remote-tracking branch.
///
/// With one of the two only, or when one contains the other along first
/// parents, the track is a single line from whichever tip is ahead and
/// `stacked` is empty. When they have diverged (local commits not pushed,
/// remote commits not pulled, or a merge of the remote not pushed yet) the
/// line is the remote's, and the local branch's own commits are `stacked`
/// on top of it in the same track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MainTrack {
    /// Where the track's line starts; it follows first parents from here.
    pub tip: String,
    /// The local branch's first-parent commits that `tip` does not have,
    /// newest first, at most [`MainTrack::MAX_STACKED`].
    pub stacked: Vec<String>,
}

impl MainTrack {
    /// Local commits drawn on top of the remote line. A branch further
    /// ahead than this keeps the rest on an ordinary track.
    pub const MAX_STACKED: usize = 256;

    /// Branch names the log treats as the repository's main line, in order
    /// of preference.
    pub const BRANCH_NAMES: [&'static str; 2] = ["main", "master"];

    /// Whether a branch label is the main line: `main` / `master`, or for a
    /// remote-tracking branch (`remote = true`) the same name on any remote
    /// (`origin/main`). Nothing else counts: `feat/main` is a feature
    /// branch.
    pub fn is_main_branch(label: &str, remote: bool) -> bool {
        let name = if remote {
            match label.split_once('/') {
                Some((_, name)) => name,
                None => return false,
            }
        } else {
            label
        };
        Self::BRANCH_NAMES.contains(&name)
    }

    /// A track that is one line from `tip`.
    pub fn line(tip: impl Into<String>) -> Self {
        Self {
            tip: tip.into(),
            stacked: Vec::new(),
        }
    }

    /// Whether `id` is the line's tip or one of the stacked commits.
    pub fn names(&self, id: &str) -> bool {
        self.tip == id || self.stacked.iter().any(|stacked| stacked == id)
    }
}

/// Cheap repository change summary used by selection UIs before loading full diffs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VcsChangeStatus {
    pub staged: bool,
    pub unstaged: bool,
}

/// Identity of the commit feeding one side of a conflict, so the merge
/// view can attribute each pane to a concrete commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConflictCommit {
    pub short_id: String,
    pub summary: String,
}

/// An in-progress merge (or cherry-pick/rebase stop) with unresolved
/// conflicts, as surfaced by [`VcsBackend::get_merge_conflicts`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeConflictInfo {
    /// Friendly label for the "ours" side, e.g. the current branch.
    pub ours_label: String,
    /// Friendly label for the "theirs" side, e.g. the branch being merged.
    pub theirs_label: String,
    /// Commit currently checked out (HEAD) — the "ours" content.
    pub ours_commit: Option<ConflictCommit>,
    /// Incoming commit (MERGE_HEAD / CHERRY_PICK_HEAD / REBASE_HEAD…).
    pub theirs_commit: Option<ConflictCommit>,
    /// Repo-relative paths with unresolved conflict entries, index order.
    pub paths: Vec<PathBuf>,
    /// What the index records for each of `paths`, in the same order.
    /// Empty for a backend that cannot tell.
    pub stages: Vec<ConflictStages>,
}

/// Which side of the working tree to enumerate for the cheap path probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// HEAD vs index — paths that would land in `get_staged_diff`.
    Staged,
    /// Index vs workdir, including untracked — paths that would land in
    /// `get_unstaged_diff`.
    Unstaged,
}

/// Trait for VCS backend implementations
pub trait VcsBackend: Send {
    /// Get repository information
    fn info(&self) -> &VcsInfo;

    /// Resolve a named remote's fetch/pull URL using this VCS's configuration.
    /// Missing remotes and unavailable URLs are errors, not fallback requests.
    fn remote_url(&self, _name: &str) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Named remotes not supported for this VCS".into(),
        ))
    }

    /// Non-fatal notices that should be shown after startup.
    fn startup_warnings(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether this concrete backend can operate on Git sparse-checkout repos.
    ///
    /// Non-Git VCS implementations keep the default `false`; Git backends
    /// override this based on the selected implementation.
    fn supports_sparse_checkout(&self) -> bool {
        false
    }

    /// Get the working tree diff (staged + unstaged changes)
    fn get_working_tree_diff(&self, highlighter: &SyntaxHighlighter) -> Result<Vec<DiffFile>>;

    /// Get the staged diff (index vs HEAD)
    fn get_staged_diff(&self, _highlighter: &SyntaxHighlighter) -> Result<Vec<DiffFile>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Staged diff not supported for this VCS".into(),
        ))
    }

    /// Get the unstaged diff (working tree vs index)
    fn get_unstaged_diff(&self, _highlighter: &SyntaxHighlighter) -> Result<Vec<DiffFile>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Unstaged diff not supported for this VCS".into(),
        ))
    }

    /// Get a cheap staged/unstaged summary without parsing or highlighting diffs.
    fn get_change_status(&self) -> Result<VcsChangeStatus> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Change status not supported for this VCS".into(),
        ))
    }

    /// List the paths that would appear in the corresponding diff, without
    /// parsing hunks or highlighting. Used to verify `get_change_status`
    /// against `.gitignore`/`.tuicrignore` rules without paying the diff cost.
    fn list_changed_paths(&self, _kind: ChangeKind) -> Result<Vec<PathBuf>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Listing changed paths not supported for this VCS".into(),
        ))
    }

    /// Fetch context lines for gap expansion.
    /// When `ref_commit` is `Some`, reads from that commit; otherwise reads
    /// from the working tree (or VCS HEAD for deleted files).
    fn fetch_context_lines(
        &self,
        file_path: &Path,
        file_status: FileStatus,
        ref_commit: Option<&str>,
        start_line: u32,
        end_line: u32,
    ) -> Result<Vec<DiffLine>>;

    /// Get the total number of lines in a file.
    /// When `ref_commit` is `Some`, reads from that commit; otherwise reads
    /// from the working tree (or VCS HEAD for deleted files).
    fn file_line_count(
        &self,
        file_path: &Path,
        file_status: FileStatus,
        ref_commit: Option<&str>,
    ) -> Result<u32>;

    /// Get recent commits for commit selection UI.
    /// Returns empty vec if not supported (default).
    fn get_recent_commits(&self, _offset: usize, _limit: usize) -> Result<Vec<CommitInfo>> {
        Ok(Vec::new())
    }

    /// Resolve a revisions expression into the VCS boundary's parsed range.
    /// Returns error if not supported (default).
    fn resolve_revision_range(&self, _revisions: &str) -> Result<ResolvedRevisionRange<'static>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Revision range resolution not supported for this VCS".into(),
        ))
    }

    /// Get diff for a commit range.
    /// Returns error if not supported (default).
    fn get_commit_range_diff(
        &self,
        _revision_range: &ResolvedRevisionRange<'_>,
        _highlighter: &SyntaxHighlighter,
    ) -> Result<Vec<DiffFile>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Commit range diff not supported for this VCS".into(),
        ))
    }

    /// Get commit info for specific commit IDs (for inline commit selector).
    /// Returns CommitInfo for each ID, in the same order as the input.
    fn get_commits_info(&self, _ids: &[String]) -> Result<Vec<CommitInfo>> {
        Ok(Vec::new())
    }

    /// Get a combined diff from the parent of the oldest commit through to the working tree.
    /// This shows both committed and working tree changes in a single diff.
    /// Returns error if not supported (default).
    fn get_working_tree_with_commits_diff(
        &self,
        _commit_ids: &[String],
        _highlighter: &SyntaxHighlighter,
    ) -> Result<Vec<DiffFile>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Working tree + commits diff not supported for this VCS".into(),
        ))
    }

    /// Stage a file (add to index).
    fn stage_file(&self, _path: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Staging not supported for this VCS".into(),
        ))
    }

    /// Report unresolved merge conflicts, or `None` when the repository has
    /// no conflicted paths. Backends without conflict support return `None`.
    fn get_merge_conflicts(&self) -> Result<Option<MergeConflictInfo>> {
        Ok(None)
    }

    /// True when nothing was merged into the working copy of a conflicted
    /// path: it is still exactly our side and holds no markers (a binary
    /// file, a path whose merge driver gives up).
    fn conflict_left_as_ours(&self, _path: &Path, _stages: &ConflictStages) -> bool {
        false
    }

    /// What to show about a conflict that is settled by taking one side
    /// whole. The default says what the index records alone tell.
    fn describe_conflict(&self, _path: &Path, stages: &ConflictStages) -> ConflictDetails {
        ConflictDetails::from_stages(stages)
    }

    /// Settle a conflicted path as `entry`, one side taken whole, and mark
    /// it resolved. A file's working copy follows; a submodule's checkout
    /// is left where it stands.
    fn resolve_conflict_as(&self, _path: &Path, _entry: &ConflictEntry) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Taking a whole side is not supported for this VCS".into(),
        ))
    }

    /// Cherry-pick the given commits (oldest first) onto the current
    /// checkout. Stops with conflict state on failure, like the CLI.
    fn cherry_pick(&self, _commit_ids: &[String]) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Cherry-pick not supported for this VCS".into(),
        ))
    }

    /// Rebase the current branch onto the given commit.
    fn rebase_onto(&self, _commit_id: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Rebase not supported for this VCS".into(),
        ))
    }

    /// Conclude the conflicted operation once every path is resolved and
    /// staged: commit a merge, or continue a cherry-pick/rebase/revert.
    /// Returns the operation's name for user messaging.
    fn continue_merge_operation(&self) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Continuing a merge is not supported for this VCS".into(),
        ))
    }

    /// Squash the given commits (oldest first) into one commit, combining
    /// their messages. Backends may restrict which ranges are legal (Git:
    /// a contiguous first-parent chain ending at HEAD).
    fn squash_commits(&self, _commit_ids: &[String]) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Squashing is not supported for this VCS".into(),
        ))
    }

    /// Page `offset..offset+limit` of the history that matches `query`, in
    /// the same order and shape as [`get_recent_commits`](Self::get_recent_commits).
    fn search_commits(
        &self,
        _query: &CommitQuery,
        _offset: usize,
        _limit: usize,
    ) -> Result<Vec<CommitInfo>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Searching history is not supported for this VCS".into(),
        ))
    }

    /// Local and remote-tracking branches, local ones first, each sorted
    /// by name, with tracking state for the local ones.
    fn list_branches(&self) -> Result<Vec<BranchInfo>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Listing branches is not supported for this VCS".into(),
        ))
    }

    /// Check out a branch name or a commit (detached). A bare name that only
    /// exists as a remote-tracking branch creates the local tracking branch,
    /// like `git checkout` does.
    fn checkout(&self, _target: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Checkout is not supported for this VCS".into(),
        ))
    }

    /// Create `name` at `start_point` (HEAD when `None`) and switch to it.
    fn create_branch(&self, _name: &str, _start_point: Option<&str>) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Creating branches is not supported for this VCS".into(),
        ))
    }

    /// Stash the working tree (untracked files included) so a checkout can
    /// proceed; [`stash_pop`](Self::stash_pop) restores it.
    fn stash_push(&self, _message: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Stashing is not supported for this VCS".into(),
        ))
    }

    fn stash_pop(&self) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Stashing is not supported for this VCS".into(),
        ))
    }

    /// Abort the conflicted operation (merge, cherry-pick, rebase, revert)
    /// and restore the pre-operation state. Returns the operation's name.
    fn abort_merge_operation(&self) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Aborting a merge is not supported for this VCS".into(),
        ))
    }

    /// Remove a file's changes from the index (keeping the working tree).
    fn unstage_file(&self, _path: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Unstaging is not supported for this VCS".into(),
        ))
    }

    /// Throw away every change to a file: restore it from HEAD, or delete it
    /// when it is new. Destructive; callers confirm first.
    fn discard_file(&self, _path: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Discarding changes is not supported for this VCS".into(),
        ))
    }

    /// Stage one hunk of `path`, identified by its `@@ -old +new @@` starts
    /// in the diff `scope` was displayed from.
    fn stage_hunk(
        &self,
        _path: &Path,
        _scope: HunkScope,
        _old_start: u32,
        _new_start: u32,
    ) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Staging hunks is not supported for this VCS".into(),
        ))
    }

    /// Unstage one hunk of `path`, identified in the staged (HEAD → index)
    /// diff.
    fn unstage_hunk(&self, _path: &Path, _old_start: u32, _new_start: u32) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Unstaging hunks is not supported for this VCS".into(),
        ))
    }

    /// Revert one hunk in the working tree (and the index when the hunk was
    /// displayed against HEAD). Destructive; callers confirm first.
    fn discard_hunk(
        &self,
        _path: &Path,
        _scope: HunkScope,
        _old_start: u32,
        _new_start: u32,
    ) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Discarding hunks is not supported for this VCS".into(),
        ))
    }

    /// Commit the index with `message` (or amend HEAD). Returns the new
    /// commit's short id.
    fn commit(&self, _message: &str, _amend: bool) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Committing is not supported for this VCS".into(),
        ))
    }

    /// HEAD's full commit message, for amend prompts.
    fn head_commit_message(&self) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Reading the head commit is not supported for this VCS".into(),
        ))
    }

    /// Every changed path in the working tree for the changes window:
    /// conflicts, staged, unstaged and untracked entries, submodule rows
    /// with their state, and the entries inside dirty submodules nested
    /// under them. See [`StatusEntry`].
    fn working_tree_status(&self) -> Result<Vec<StatusEntry>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Working tree status not supported for this VCS".into(),
        ))
    }

    /// Stage `paths` in the worktree at `repo` (relative to the root: empty
    /// for the root, a submodule's path otherwise).
    fn stage_in(&self, _repo: &Path, _paths: &[PathBuf]) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Staging not supported for this VCS".into(),
        ))
    }

    /// Unstage `paths` in the worktree at `repo`.
    fn unstage_in(&self, _repo: &Path, _paths: &[PathBuf]) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Unstaging not supported for this VCS".into(),
        ))
    }

    /// Stage every change in the worktree at `repo`, untracked files
    /// included.
    fn stage_all_in(&self, _repo: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Staging not supported for this VCS".into(),
        ))
    }

    /// Empty the index of the worktree at `repo` back to HEAD.
    fn unstage_all_in(&self, _repo: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Unstaging not supported for this VCS".into(),
        ))
    }

    /// Throw away every change to `path` in the worktree at `repo`: a
    /// tracked file returns to HEAD, a new file is deleted.
    fn discard_in(&self, _repo: &Path, _path: &Path) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Discarding changes not supported for this VCS".into(),
        ))
    }

    /// Commit the index of the worktree at `repo`. Returns the short id.
    fn commit_in(&self, _repo: &Path, _message: &str, _amend: bool) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Commit not supported for this VCS".into(),
        ))
    }

    /// HEAD's full message in the worktree at `repo`, for amending.
    fn head_commit_message_in(&self, _repo: &Path) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Commit messages not supported for this VCS".into(),
        ))
    }

    /// Put the submodule at `path` (inside the worktree at `repo`) back on
    /// the commit the superproject records: the index's commit, or HEAD's
    /// when `to_head` (which also unstages a staged pointer change).
    fn submodule_checkout(&self, _repo: &Path, _path: &Path, _to_head: bool) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Submodules not supported for this VCS".into(),
        ))
    }

    fn stash_list(&self) -> Result<Vec<StashEntry>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Stashing is not supported for this VCS".into(),
        ))
    }

    /// Apply `stash@{index}`, dropping it too when `pop`.
    fn stash_apply(&self, _index: usize, _pop: bool) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Stashing is not supported for this VCS".into(),
        ))
    }

    fn stash_drop(&self, _index: usize) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Stashing is not supported for this VCS".into(),
        ))
    }

    /// A new commit that undoes `id`. Conflicts leave revert state behind.
    fn revert_commit(&self, _id: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Reverting is not supported for this VCS".into(),
        ))
    }

    /// `git reset --<mode> <target>`.
    fn reset_to(&self, _target: &str, _mode: ResetMode) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Reset is not supported for this VCS".into(),
        ))
    }

    /// Change the message of `id`: amend when it is HEAD, otherwise replay
    /// the later commits on top of the reworded one.
    fn reword_commit(&self, _id: &str, _message: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Rewording is not supported for this VCS".into(),
        ))
    }

    /// Replay history without `id`.
    fn drop_commit(&self, _id: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Dropping commits is not supported for this VCS".into(),
        ))
    }

    /// Squash `id` into its parent, keeping the parent's message.
    fn fixup_commit(&self, _id: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Fixup is not supported for this VCS".into(),
        ))
    }

    /// A lightweight tag `name` at `target`.
    fn create_tag(&self, _name: &str, _target: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Tagging is not supported for this VCS".into(),
        ))
    }

    /// An annotated tag `name` at `target`: a tag object of its own, with
    /// a tagger, a date and `message`.
    fn create_annotated_tag(&self, _name: &str, _target: &str, _message: &str) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Tagging is not supported for this VCS".into(),
        ))
    }

    /// The full message of commit `id`.
    fn commit_message(&self, _id: &str) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Reading commit messages is not supported for this VCS".into(),
        ))
    }

    /// `git fetch --all --prune`. Returns a one-line summary of what moved.
    fn fetch(&self) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Fetching is not supported for this VCS".into(),
        ))
    }

    /// Pull the current branch's upstream: fast-forward only, or rebase
    /// onto it when `rebase`. Returns a one-line summary.
    fn pull(&self, _rebase: bool) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Pulling is not supported for this VCS".into(),
        ))
    }

    /// Push the current branch to its upstream, setting the upstream on the
    /// default remote when it has none. Never forces. Returns a summary.
    fn push(&self) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Pushing is not supported for this VCS".into(),
        ))
    }

    /// The recorded submodule commits that have to be on their remotes for
    /// a push of HEAD to be usable, where `outgoing` are the `rev-list`
    /// arguments naming the commits it sends. Reads local refs only. Empty
    /// for a VCS without submodules.
    fn submodule_push_plan(&self, _outgoing: &[&str]) -> Result<SubmodulePushPlan> {
        Ok(SubmodulePushPlan::default())
    }

    /// Push one submodule's recorded commit, never forcing.
    fn push_submodule(&self, _push: &SubmodulePush) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Submodules are not supported for this VCS".into(),
        ))
    }

    /// Stage only the picked lines of the hunk at `(old_start, new_start)`
    /// in the `scope` diff (an IDE's per-line checkboxes).
    fn stage_lines(
        &self,
        _path: &Path,
        _scope: HunkScope,
        _old_start: u32,
        _new_start: u32,
        _pick: &LinePick,
    ) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Line staging is not supported for this VCS".into(),
        ))
    }

    /// Unstage only the picked lines of a hunk in the staged diff.
    fn unstage_lines(
        &self,
        _path: &Path,
        _old_start: u32,
        _new_start: u32,
        _pick: &LinePick,
    ) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Line staging is not supported for this VCS".into(),
        ))
    }

    /// Rewrite the commits after `base` (exclusive; `None` rewrites from the
    /// root) as `steps` say, in that order. A conflict stop is left in place
    /// for the merge view and `:continue` / `:abort`.
    fn rebase_interactive(&self, _base: Option<&str>, _steps: &[RebaseStep]) -> Result<()> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Interactive rebase is not supported for this VCS".into(),
        ))
    }

    /// What the log draws on its leftmost track: `main` (else `master`)
    /// and its remote-tracking branch. `None` when the repository has
    /// neither, or the backend reports no parents to draw a graph from.
    fn main_track(&self) -> Option<MainTrack> {
        None
    }

    /// Run `git <args>` in the repository root and return its stdout (Git
    /// backends only). `network` disables credential and ssh prompts, for
    /// commands that talk to a remote from under the TUI.
    fn run_git(&self, _args: &[&str], _network: bool) -> Result<String> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "This operation needs a Git repository".into(),
        ))
    }

    /// Blame `path` at `revision` (the working tree when `None`): one entry
    /// per line, index 0 = line 1, `None` for lines without a commit.
    fn blame_file(&self, _path: &Path, _revision: Option<&str>) -> Result<Vec<Option<BlameLine>>> {
        Err(crate::error::TuicrError::UnsupportedOperation(
            "Blame is not supported for this VCS".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_branch_is_main_or_master_on_any_remote() {
        assert!(MainTrack::is_main_branch("main", false));
        assert!(MainTrack::is_main_branch("master", false));
        assert!(MainTrack::is_main_branch("origin/main", true));
        assert!(MainTrack::is_main_branch("upstream/master", true));
        // names that only contain or resemble it are other branches
        for local in ["feat/main", "mainline", "Main", "origin/main"] {
            assert!(!MainTrack::is_main_branch(local, false), "{local}");
        }
        for remote in ["main", "origin/feat/main", "origin/mainline"] {
            assert!(!MainTrack::is_main_branch(remote, true), "{remote}");
        }
    }

    #[test]
    fn commit_query_parses_words_author_and_path() {
        let query = CommitQuery::parse("fix  retry author:kim path:src/net").expect("query");
        assert_eq!(query.text, ["fix", "retry"]);
        assert_eq!(query.author.as_deref(), Some("kim"));
        assert_eq!(query.path.as_deref(), Some("src/net"));
        assert_eq!(query.to_string(), "fix retry author:kim path:src/net");
        assert!(CommitQuery::parse("   ").is_none());
        assert!(CommitQuery::parse("author: path:").is_none());
        let by_branch = CommitQuery::parse("branch:release branch:hotfix").expect("query");
        assert_eq!(by_branch.branch, ["release", "hotfix"]);
        assert!(by_branch.text.is_empty());
        assert_eq!(by_branch.to_string(), "branch:release branch:hotfix");
        let exact = CommitQuery::parse("ref:master ref:origin/master").expect("query");
        assert_eq!(exact.refs, ["master", "origin/master"]);
        assert_eq!(exact.to_string(), "ref:master ref:origin/master");
    }

    #[test]
    fn vcs_type_display_git() {
        assert_eq!(format!("{}", VcsType::Git), "git");
    }

    #[test]
    fn vcs_type_display_mercurial() {
        assert_eq!(format!("{}", VcsType::Mercurial), "hg");
    }

    #[test]
    fn vcs_type_display_jujutsu() {
        assert_eq!(format!("{}", VcsType::Jujutsu), "jj");
    }

    #[test]
    fn vcs_type_equality() {
        assert_eq!(VcsType::Git, VcsType::Git);
        assert_eq!(VcsType::Mercurial, VcsType::Mercurial);
        assert_ne!(VcsType::Git, VcsType::Mercurial);
        assert_eq!(VcsType::Jujutsu, VcsType::Jujutsu);
        assert_ne!(VcsType::Git, VcsType::Jujutsu);
    }

    #[test]
    fn vcs_info_clone() {
        let info = VcsInfo {
            root_path: PathBuf::from("/test/repo"),
            head_commit: "abc123".to_string(),
            branch_name: Some("main".to_string()),
            vcs_type: VcsType::Git,
        };

        let cloned = info.clone();
        assert_eq!(cloned.root_path, PathBuf::from("/test/repo"));
        assert_eq!(cloned.head_commit, "abc123");
        assert_eq!(cloned.branch_name, Some("main".to_string()));
        assert_eq!(cloned.vcs_type, VcsType::Git);
    }

    #[test]
    fn vcs_info_without_branch() {
        let info = VcsInfo {
            root_path: PathBuf::from("/detached"),
            head_commit: "def456".to_string(),
            branch_name: None,
            vcs_type: VcsType::Git,
        };

        assert!(info.branch_name.is_none());
    }

    #[test]
    fn commit_info_clone() {
        let commit = CommitInfo {
            id: "abc123def456".to_string(),
            short_id: "abc123d".to_string(),
            branch_name: Some("main".to_string()),
            parent_ids: Vec::new(),
            refs: Vec::new(),
            is_head: false,
            summary: "Fix bug".to_string(),
            body: None,
            author: "Test User".to_string(),
            time: Utc::now(),
        };

        let cloned = commit.clone();
        assert_eq!(cloned.id, "abc123def456");
        assert_eq!(cloned.short_id, "abc123d");
        assert_eq!(cloned.branch_name, Some("main".to_string()));
        assert_eq!(cloned.summary, "Fix bug");
        assert_eq!(cloned.author, "Test User");
    }
}
