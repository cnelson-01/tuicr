//! What a push of the superproject needs from its submodules: the recorded
//! submodule commits that are on none of the submodule's remotes, and the
//! push that puts each of them there. Without it a clone of the pushed
//! superproject points at commits nobody can fetch.
//!
//! Only commits a superproject commit records count. Work inside a submodule
//! that no commit points at yet is not this push's business, so a push names
//! the recorded commit (`<sha>:refs/heads/<branch>`), not the submodule's
//! branch, which may be further on.
//!
//! Everything is read from local refs. Nothing here fetches or forces.

use std::collections::HashMap;
use std::path::{Component, Path};

use super::{non_interactive_git_env, run_git_command, run_git_env};
use crate::error::Result;
use crate::vcs::traits::{SubmodulePush, SubmodulePushPlan, UnpushableSubmodule};

/// How deep nested submodules are walked, as for the changes window.
const MAX_SUBMODULE_DEPTH: usize = 3;
/// Commits listed per submodule; the count is exact whatever the list holds.
const MAX_LISTED_COMMITS: &str = "50";
/// HEAD moves searched for where a detached commit came from.
const MAX_REFLOG_ENTRIES: &str = "1000";

/// The submodule pushes that must come before pushing HEAD of `root`, where
/// `outgoing` are the `rev-list` arguments naming the commits that push
/// sends. A nested submodule comes before the submodule that records it.
pub(super) fn plan(root: &Path, outgoing: &[&str]) -> Result<SubmodulePushPlan> {
    let mut plan = SubmodulePushPlan::default();
    collect(root, Path::new(""), "HEAD", outgoing, 0, &mut plan)?;
    Ok(plan)
}

/// Push one submodule's recorded commit. Never forces: git refuses when the
/// remote branch has moved on since the plan was made.
pub(super) fn push(root: &Path, push: &SubmodulePush) -> Result<()> {
    let dir = root.join(&push.path);
    // `-C` rather than the working directory, so the console and the busy
    // line say which repository is being pushed.
    let path = push.path.to_string_lossy().into_owned();
    let args = [
        "-C",
        &path,
        "push",
        "--quiet",
        "--recurse-submodules=no",
        &push.remote,
        &format!("{}:refs/heads/{}", push.commit, push.branch),
    ]
    .map(String::from);
    run_git_env(root, &args, &non_interactive_git_env(&dir))?;
    if let Some(local) = push.track.as_deref() {
        // The commit is on the remote, which is what was asked for; a
        // branch left without its upstream is not worth failing over.
        let upstream = format!("--set-upstream-to={}/{}", push.remote, push.branch);
        let _ = run_git_command(&dir, &["branch", "--quiet", &upstream, local]);
    }
    Ok(())
}

/// A submodule as a commit of its superproject has it.
struct Submodule {
    path: String,
    /// `submodule.<name>.branch` from `.gitmodules`.
    branch: Option<String>,
    /// The commit recorded there.
    commit: String,
}

fn collect(
    root: &Path,
    repo: &Path,
    tip: &str,
    outgoing: &[&str],
    depth: usize,
    plan: &mut SubmodulePushPlan,
) -> Result<()> {
    let workdir = root.join(repo);
    let submodules = submodules_at(&workdir, tip)?;
    if submodules.is_empty() {
        return Ok(());
    }
    let mut sent = recorded_by(&workdir, outgoing, &submodules)?;
    for submodule in submodules {
        let path = repo.join(&submodule.path);
        let dir = root.join(&path);
        // Never checked out here: no commit in it was made here either, and
        // git run in that directory would answer for the superproject.
        if !dir.join(".git").exists() {
            continue;
        }
        let sent = sent.remove(&submodule.path).unwrap_or_default();
        if depth < MAX_SUBMODULE_DEPTH && has_commit(&dir, &submodule.commit) {
            let nested_outgoing = [submodule.commit.as_str(), "--not", "--remotes"];
            collect(
                root,
                &path,
                &submodule.commit,
                &nested_outgoing,
                depth + 1,
                plan,
            )?;
        }

        // The commit HEAD records, then those the commits on their way out
        // recorded before it, newest first.
        let mut recorded = vec![submodule.commit.clone()];
        recorded.extend(sent.iter().filter(|c| **c != submodule.commit).cloned());
        // Commits already accounted for, with everything they contain.
        let mut settled: Vec<String> = Vec::new();
        let mut pushing = false;
        for commit in recorded {
            if settled.iter().any(|done| is_ancestor(&dir, &commit, done)) {
                continue;
            }
            if !is_unpublished(&dir, &commit) {
                continue;
            }
            let is_sent = sent.contains(&commit);
            let outcome = if pushing {
                // One push per submodule. What it leaves behind was
                // rewritten since: no branch leads to it any more.
                Some(Err(
                    "an earlier commit records it, and the submodule's history was rewritten since"
                        .to_string(),
                ))
            } else {
                destination(&workdir, &dir, &submodule, &commit, is_sent)
            };
            match outcome {
                Some(Ok(target)) => {
                    plan.pushes.push(SubmodulePush {
                        path: path.clone(),
                        remote: target.remote,
                        branch: target.branch,
                        detached: target.detached,
                        track: target.track,
                        count: outgoing_count(&dir, &commit),
                        commits: outgoing_commits(&dir, &commit),
                        commit: commit.clone(),
                    });
                    pushing = true;
                    settled.push(commit);
                }
                Some(Err(reason)) => {
                    plan.blocked.push(UnpushableSubmodule {
                        path: path.clone(),
                        commit: commit[..commit.len().min(7)].to_string(),
                        reason,
                    });
                    settled.push(commit);
                }
                None => {}
            }
        }
    }
    Ok(())
}

/// The submodules `tip` has: listed in its `.gitmodules` and recorded in its
/// tree. A gitlink `.gitmodules` does not name has no remote anyone else
/// could fetch it from, and is no submodule to git either.
fn submodules_at(workdir: &Path, tip: &str) -> Result<Vec<Submodule>> {
    // Asked of the tree first: reading a `.gitmodules` that is not there is
    // an error, and most repositories have none. A branch with no commit
    // yet has no tree to ask, and no submodules.
    let listed = run_git_command(
        workdir,
        &["ls-tree", "--full-tree", tip, "--", ".gitmodules"],
    )
    .unwrap_or_default();
    if listed.trim().is_empty() {
        return Ok(Vec::new());
    }
    let config = run_git_command(
        workdir,
        &[
            "config",
            "--blob",
            &format!("{tip}:.gitmodules"),
            "-z",
            "--get-regexp",
            r"^submodule\..*\.(path|branch)$",
        ],
    )
    .unwrap_or_default();
    let paths = parse_gitmodules(&config);
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["ls-tree", "-z", "--full-tree", tip, "--"];
    args.extend(paths.iter().map(|(path, _)| path.as_str()));
    let tree = run_git_command(workdir, &args)?;
    let commits: HashMap<&str, &str> = tree
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let commit = meta.strip_prefix("160000 commit ")?;
            Some((path, commit.trim()))
        })
        .collect();
    Ok(paths
        .into_iter()
        .filter_map(|(path, branch)| {
            let commit = commits.get(path.as_str())?.to_string();
            Some(Submodule {
                path,
                branch,
                commit,
            })
        })
        .collect())
}

/// `(path, branch)` of each submodule in `git config -z --get-regexp`
/// output (`key\nvalue\0`), in file order. A path that leaves the
/// repository is dropped: git would not check it out either.
fn parse_gitmodules(config: &str) -> Vec<(String, Option<String>)> {
    let mut names: Vec<(&str, Option<String>, Option<String>)> = Vec::new();
    for record in config.split('\0') {
        let Some((key, value)) = record.split_once('\n') else {
            continue;
        };
        // The name may hold dots of its own; git lowercases only the last
        // part of the key.
        let Some((name, field)) = key
            .strip_prefix("submodule.")
            .and_then(|rest| rest.rsplit_once('.'))
        else {
            continue;
        };
        let index = match names.iter().position(|(n, _, _)| *n == name) {
            Some(index) => index,
            None => {
                names.push((name, None, None));
                names.len() - 1
            }
        };
        match field {
            "path" => names[index].1 = Some(value.trim_end_matches('/').to_string()),
            "branch" => names[index].2 = Some(value.to_string()),
            _ => {}
        }
    }
    names
        .into_iter()
        .filter_map(|(_, path, branch)| Some((path?, branch)))
        .filter(|(path, _)| {
            !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
        .collect()
}

/// Every commit `outgoing` records for each of `submodules`, newest first.
fn recorded_by(
    workdir: &Path,
    outgoing: &[&str],
    submodules: &[Submodule],
) -> Result<HashMap<String, Vec<String>>> {
    // `-c` lists a merge's pointer only when it is neither parent's, which
    // is when the merge itself is what records it; `--full-history` keeps
    // the side branches a path limit would leave out.
    let mut args = vec![
        "--literal-pathspecs",
        "log",
        "--topo-order",
        "--full-history",
        "-c",
        "--raw",
        "-z",
        "--no-abbrev",
        "--format=",
        "--no-show-signature",
        "--no-renames",
        "--ignore-submodules=none",
    ];
    args.extend(outgoing);
    args.push("--");
    args.extend(submodules.iter().map(|s| s.path.as_str()));
    Ok(parse_raw_gitlinks(&run_git_command(workdir, &args)?))
}

/// The gitlinks in `git log --raw -z` output, by path: `:<mode>.. <sha>..
/// <status>` with one more mode and sha than there are colons (one colon per
/// parent), each record followed by its path.
fn parse_raw_gitlinks(raw: &str) -> HashMap<String, Vec<String>> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    let mut tokens = raw.split('\0');
    while let Some(token) = tokens.next() {
        let record = token.trim_start();
        let parents = record.chars().take_while(|c| *c == ':').count();
        if parents == 0 {
            continue;
        }
        let Some(path) = tokens.next() else {
            break;
        };
        let fields: Vec<&str> = record[parents..].split(' ').collect();
        let (mode, commit) = (fields.get(parents), fields.get(2 * parents + 1));
        if let (Some(&"160000"), Some(commit)) = (mode, commit) {
            let commits = found.entry(path.to_string()).or_default();
            if !commits.iter().any(|c| c == commit) {
                commits.push(commit.to_string());
            }
        }
    }
    found
}

/// Where a submodule's commit is pushed to.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    remote: String,
    branch: String,
    /// The commit is on no local branch.
    detached: bool,
    /// The local branch that gets the remote one as its upstream.
    track: Option<String>,
}

/// Where to push `commit` of `submodule`, or why it can't be pushed from
/// here. `None` when nothing suggests the commit was made here: one that was
/// fetched by its id or by a tag is on no remote-tracking branch either, and
/// is not ours to push. `sent` is whether this push is what tells others
/// about the commit, which makes a commit nobody can vouch for worth a
/// warning.
fn destination(
    workdir: &Path,
    dir: &Path,
    submodule: &Submodule,
    commit: &str,
    sent: bool,
) -> Option<std::result::Result<Target, String>> {
    let branches = branches_containing(dir, commit, submodule.branch.as_deref());
    if !branches.is_empty() {
        let mut refused = None;
        for branch in &branches {
            match branch_target(dir, branch, commit) {
                Ok(target) => return Some(Ok(target)),
                Err(reason) => refused = refused.or(Some(reason)),
            }
        }
        return refused.map(Err);
    }
    if made_here(dir, commit) {
        return Some(detached_target(workdir, dir, submodule, commit));
    }
    if !sent || is_tagged(dir, commit) {
        return None;
    }
    Some(Err("it is on no branch there".to_string()))
}

/// The local branches `commit` is on, likeliest first: the one checked out,
/// the one `.gitmodules` names, one that ends at the commit, the rest.
fn branches_containing(dir: &Path, commit: &str, configured: Option<&str>) -> Vec<String> {
    let checked_out = checked_out_branch(dir);
    let mut branches: Vec<(u8, String)> = run_git_command(
        dir,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname:lstrip=2)",
            "--contains",
            commit,
            "refs/heads",
        ],
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|line| {
        let (tip, name) = line.split_once(' ')?;
        let rank = if Some(name) == checked_out.as_deref() {
            0
        } else if Some(name) == configured {
            1
        } else if tip == commit {
            2
        } else {
            3
        };
        Some((rank, name.to_string()))
    })
    .collect();
    branches.sort();
    branches.into_iter().map(|(_, name)| name).collect()
}

/// The checked-out branch; `None` when HEAD is detached.
fn checked_out_branch(dir: &Path) -> Option<String> {
    let head = run_git_command(dir, &["rev-parse", "--symbolic-full-name", "HEAD"]).ok()?;
    head.trim().strip_prefix("refs/heads/").map(str::to_string)
}

fn remotes(dir: &Path) -> Vec<String> {
    run_git_command(dir, &["remote"])
        .unwrap_or_default()
        .lines()
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .collect()
}

fn default_remote(remotes: &[String]) -> std::result::Result<String, String> {
    remotes
        .iter()
        .find(|r| *r == "origin")
        .or_else(|| remotes.first())
        .cloned()
        .ok_or_else(|| "the submodule has no remote".to_string())
}

/// Where `git push` would send local `branch`, for the part of it that ends
/// at `commit`.
fn branch_target(dir: &Path, branch: &str, commit: &str) -> std::result::Result<Target, String> {
    let details = run_git_command(
        dir,
        &[
            "for-each-ref",
            "--format=%(push:remotename)%00%(push)%00%(upstream)%00%(upstream:short)",
            &format!("refs/heads/{branch}"),
        ],
    )
    .map_err(|e| e.to_string())?;
    let mut fields = details.trim_end_matches('\n').split('\0');
    let mut next = || fields.next().unwrap_or_default().to_string();
    let (push_remote, push_ref, upstream, upstream_short) = (next(), next(), next(), next());
    let remotes = remotes(dir);
    let remote = if remotes.contains(&push_remote) {
        push_remote
    } else if push_remote.is_empty() || push_remote == "." {
        default_remote(&remotes)?
    } else {
        return Err(format!(
            "its branch {branch} is pushed to {push_remote}, which is not a remote by name"
        ));
    };
    let target = match push_ref.strip_prefix(&format!("refs/remotes/{remote}/")) {
        Some(name) => name.to_string(),
        // Git has no single answer: the names differ, and pushing to the
        // upstream or to a branch of the same name are both guesses.
        None if upstream.starts_with("refs/remotes/") => {
            return Err(format!(
                "its branch {branch} tracks {upstream_short}, so git can't tell which branch to push to"
            ));
        }
        None => branch.to_string(),
    };
    if !remote_branch_is_behind(dir, &remote, &target, commit) {
        return Err(format!(
            "its branch {branch} has diverged from {remote}/{target}"
        ));
    }
    Ok(Target {
        track: (upstream.is_empty() && push_ref.is_empty()).then(|| branch.to_string()),
        remote,
        branch: target,
        detached: false,
    })
}

/// A commit made on a detached HEAD, which is how `git submodule update`
/// leaves a submodule: it goes to the branch the submodule follows, else to
/// the remote's default one, as long as it only adds to it.
fn detached_target(
    workdir: &Path,
    dir: &Path,
    submodule: &Submodule,
    commit: &str,
) -> std::result::Result<Target, String> {
    let remote = default_remote(&remotes(dir))?;
    let branch = match submodule.branch.as_deref() {
        // `.` means the branch the superproject is on.
        Some(".") => checked_out_branch(workdir),
        Some(branch) => Some(branch.to_string()),
        None => default_branch(dir, &remote),
    };
    branch
        .filter(|branch| {
            has_ref(dir, &format!("refs/remotes/{remote}/{branch}"))
                && remote_branch_is_behind(dir, &remote, branch, commit)
        })
        .map(|branch| Target {
            remote,
            branch,
            detached: true,
            track: None,
        })
        .ok_or_else(|| "it is on no branch there (detached HEAD)".to_string())
}

/// The remote's default branch as the clone recorded it, else `main` or
/// `master`.
fn default_branch(dir: &Path, remote: &str) -> Option<String> {
    let prefix = format!("refs/remotes/{remote}/");
    let head = run_git_command(
        dir,
        &[
            "for-each-ref",
            "--format=%(symref)",
            &format!("{prefix}HEAD"),
        ],
    )
    .unwrap_or_default();
    if let Some(branch) = head.trim().strip_prefix(&prefix) {
        return Some(branch.to_string());
    }
    MAIN_BRANCHES
        .into_iter()
        .find(|branch| has_ref(dir, &format!("{prefix}{branch}")))
        .map(str::to_string)
}

const MAIN_BRANCHES: [&str; 2] = ["main", "master"];

fn has_ref(dir: &Path, full: &str) -> bool {
    run_git_command(dir, &["for-each-ref", "--format=%(refname)", full])
        .is_ok_and(|out| out.lines().any(|line| line == full))
}

/// Whether pushing `commit` only adds to `remote/branch` as last fetched. A
/// branch the remote does not have counts: the push creates it.
fn remote_branch_is_behind(dir: &Path, remote: &str, branch: &str, commit: &str) -> bool {
    let tracking = format!("refs/remotes/{remote}/{branch}");
    !has_ref(dir, &tracking) || is_ancestor(dir, &tracking, commit)
}

fn is_ancestor(dir: &Path, old: &str, new: &str) -> bool {
    // `merge-base --is-ancestor` says no with a failing exit status, which
    // the git console would show as an error.
    run_git_command(dir, &["rev-list", "-n", "1", old, "--not", new])
        .is_ok_and(|out| out.trim().is_empty())
}

fn has_commit(dir: &Path, commit: &str) -> bool {
    run_git_command(dir, &["rev-list", "-n", "1", commit]).is_ok()
}

/// Whether `commit` is on no remote-tracking branch. A commit this clone
/// does not have was not made here, so it is not ours to publish.
fn is_unpublished(dir: &Path, commit: &str) -> bool {
    run_git_command(dir, &["rev-list", "-n", "1", commit, "--not", "--remotes"])
        .is_ok_and(|out| !out.trim().is_empty())
}

fn is_tagged(dir: &Path, commit: &str) -> bool {
    run_git_command(
        dir,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "--contains",
            commit,
            "refs/tags",
        ],
    )
    .is_ok_and(|out| !out.trim().is_empty())
}

/// Whether HEAD reached `commit` by making it, going by the reflog, rather
/// than by checking out something that was fetched.
fn made_here(dir: &Path, commit: &str) -> bool {
    run_git_command(
        dir,
        &[
            "log",
            "-g",
            "-n",
            MAX_REFLOG_ENTRIES,
            "--no-show-signature",
            "--format=%H %gs",
            "HEAD",
        ],
    )
    .is_ok_and(|log| {
        log.lines()
            .filter_map(|line| line.split_once(' '))
            .any(|(id, how)| id == commit && is_commit_making(how))
    })
}

/// Whether a reflog message is that of a command that writes a commit, as
/// opposed to `checkout: moving ...`, `reset: ...`, `pull: Fast-forward`.
fn is_commit_making(message: &str) -> bool {
    const MAKING: [&str; 5] = ["commit", "cherry-pick", "revert", "am", "rebase"];
    if message.contains(": Merge made by") {
        return true;
    }
    let command = message.split(':').next().unwrap_or_default();
    let word = command.split(' ').next().unwrap_or_default();
    MAKING.contains(&word) && command != "rebase (start)" && message != "cherry-pick: fast-forward"
}

fn outgoing_count(dir: &Path, commit: &str) -> usize {
    run_git_command(dir, &["rev-list", "--count", commit, "--not", "--remotes"])
        .ok()
        .and_then(|out| out.trim().parse().ok())
        .unwrap_or(0)
}

/// `<short id> <subject>` of the commits the push sends, newest first.
fn outgoing_commits(dir: &Path, commit: &str) -> Vec<String> {
    run_git_command(
        dir,
        &[
            "log",
            "--no-show-signature",
            "--format=%h %s",
            "-n",
            MAX_LISTED_COMMITS,
            commit,
            "--not",
            "--remotes",
        ],
    )
    .map(|out| out.lines().map(str::to_string).collect())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests;
