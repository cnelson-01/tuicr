//! Real repositories throughout: what counts as unpublished, and where git
//! would push it, is git's to say.

use std::path::PathBuf;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "init.defaultRefFormat=files",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "user.name=tuicr",
            "-c",
            "user.email=tuicr@example.com",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("failed to run git");
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn commit_file(dir: &Path, name: &str, message: &str) -> String {
    std::fs::write(dir.join(name), message).unwrap();
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A bare `<name>.git` with one commit on `main`.
fn remote(dir: &Path, name: &str) -> PathBuf {
    let bare = dir.join(format!("{name}.git"));
    git(
        dir,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let seed = dir.join(format!("{name}-seed"));
    git(dir, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
    commit_file(&seed, "base.txt", &format!("{name} base"));
    git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
    bare
}

/// `work/`, a clone of `super.git` with `sub.git` at `lib/sub`, everything
/// pushed and the submodule on `main`.
struct Fixture {
    _dir: tempfile::TempDir,
    top: PathBuf,
    root: PathBuf,
    sub: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let top = dir.path().canonicalize().unwrap();
    let sub_remote = remote(&top, "sub");
    let super_remote = remote(&top, "super");
    let root = top.join("work");
    git(
        &top,
        &["clone", "-q", super_remote.to_str().unwrap(), "work"],
    );
    add_submodule(&root, &sub_remote, "lib/sub");
    git(&root, &["commit", "-q", "-m", "add submodule"]);
    git(&root, &["push", "-q", "origin", "main"]);
    let sub = root.join("lib/sub");
    Fixture {
        _dir: dir,
        top,
        root,
        sub,
    }
}

fn add_submodule(repo: &Path, url: &Path, path: &str) {
    git(
        repo,
        &["submodule", "--quiet", "add", url.to_str().unwrap(), path],
    );
}

/// Record what `path` is on in a commit of its own.
fn record(repo: &Path, path: &str, message: &str) {
    git(repo, &["add", path]);
    git(repo, &["commit", "-q", "-m", message]);
}

fn plan_of(root: &Path) -> SubmodulePushPlan {
    plan(root, &["origin/main..HEAD"]).expect("plan")
}

#[test]
fn a_repository_without_submodules_has_no_plan() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let unborn = plan(dir.path(), &["HEAD", "--not", "--remotes"]).unwrap();
    assert_eq!(unborn, SubmodulePushPlan::default());
    commit_file(dir.path(), "a.txt", "one");
    let plain = plan(dir.path(), &["HEAD", "--not", "--remotes"]).unwrap();
    assert_eq!(plain, SubmodulePushPlan::default());
}

#[test]
fn published_pointers_need_no_push() {
    let f = fixture();
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
    commit_file(&f.sub, "a.txt", "sub two");
    git(&f.sub, &["push", "-q", "origin", "main"]);
    record(&f.root, "lib/sub", "bump");
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn only_committed_pointers_count() {
    let f = fixture();
    let recorded = commit_file(&f.sub, "a.txt", "sub two");
    // Committed in the submodule, but no superproject commit records it.
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
    git(&f.root, &["add", "lib/sub"]);
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default(), "staged");

    git(&f.root, &["commit", "-q", "-m", "bump"]);
    commit_file(&f.sub, "b.txt", "not recorded yet");
    let plan = plan_of(&f.root);
    assert!(plan.blocked.is_empty(), "{plan:?}");
    let [push_] = plan.pushes.as_slice() else {
        panic!("one push expected: {plan:?}");
    };
    assert_eq!(push_.path, Path::new("lib/sub"));
    assert_eq!(push_.commit, recorded);
    assert_eq!(
        (push_.remote.as_str(), push_.branch.as_str()),
        ("origin", "main")
    );
    assert!(!push_.detached);
    assert_eq!(push_.track, None, "main already tracks origin/main");
    assert_eq!(push_.count, 1);
    assert!(
        push_.commits[0].ends_with(" sub two"),
        "{:?}",
        push_.commits
    );

    // The push stops at the recorded commit; the branch is one further on.
    push(&f.root, push_).unwrap();
    assert_eq!(
        git(&f.top.join("sub.git"), &["rev-parse", "main"]),
        recorded
    );
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn a_commit_on_a_detached_head_goes_to_the_default_branch() {
    let f = fixture();
    git(&f.sub, &["checkout", "-q", "--detach"]);
    let recorded = commit_file(&f.sub, "a.txt", "made detached");
    record(&f.root, "lib/sub", "bump");
    let plan = plan_of(&f.root);
    assert!(plan.blocked.is_empty(), "{plan:?}");
    assert_eq!(plan.pushes.len(), 1);
    assert!(plan.pushes[0].detached);
    assert_eq!(plan.pushes[0].branch, "main");
    push(&f.root, &plan.pushes[0]).unwrap();
    assert_eq!(
        git(&f.top.join("sub.git"), &["rev-parse", "main"]),
        recorded
    );
}

#[test]
fn a_detached_commit_follows_the_branch_gitmodules_names() {
    let f = fixture();
    git(&f.sub, &["push", "-q", "origin", "main:stable"]);
    git(&f.sub, &["fetch", "-q"]);
    git(
        &f.root,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.lib/sub.branch",
            "stable",
        ],
    );
    git(&f.sub, &["checkout", "-q", "--detach"]);
    commit_file(&f.sub, "a.txt", "made detached");
    git(&f.root, &["add", "lib/sub", ".gitmodules"]);
    git(&f.root, &["commit", "-q", "-m", "follow stable"]);
    let plan = plan_of(&f.root);
    assert_eq!(plan.pushes.len(), 1, "{plan:?}");
    assert_eq!(plan.pushes[0].branch, "stable");
}

#[test]
fn a_new_branch_is_created_and_tracked() {
    let f = fixture();
    git(&f.sub, &["checkout", "-q", "-b", "topic"]);
    let recorded = commit_file(&f.sub, "a.txt", "on topic");
    record(&f.root, "lib/sub", "bump");
    let plan = plan_of(&f.root);
    assert_eq!(plan.pushes.len(), 1, "{plan:?}");
    assert_eq!(plan.pushes[0].branch, "topic");
    assert_eq!(plan.pushes[0].track.as_deref(), Some("topic"));
    push(&f.root, &plan.pushes[0]).unwrap();
    assert_eq!(
        git(&f.top.join("sub.git"), &["rev-parse", "topic"]),
        recorded
    );
    assert_eq!(
        git(&f.sub, &["rev-parse", "--abbrev-ref", "topic@{u}"]),
        "origin/topic"
    );
}

#[test]
fn a_pointer_already_pushed_without_its_commit_is_still_found() {
    let f = fixture();
    commit_file(&f.sub, "a.txt", "sub two");
    record(&f.root, "lib/sub", "bump");
    // The mistake: the superproject went out alone.
    git(
        &f.root,
        &["push", "-q", "--recurse-submodules=no", "origin", "main"],
    );
    let plan = plan_of(&f.root);
    assert_eq!(plan.pushes.len(), 1, "{plan:?}");
}

#[test]
fn a_diverged_submodule_branch_is_a_warning_not_a_force() {
    let f = fixture();
    // Someone else pushes to the submodule's main first.
    let seed = f.top.join("sub-seed");
    commit_file(&seed, "theirs.txt", "theirs");
    git(
        &seed,
        &[
            "push",
            "-q",
            f.top.join("sub.git").to_str().unwrap(),
            "main",
        ],
    );
    commit_file(&f.sub, "a.txt", "ours");
    record(&f.root, "lib/sub", "bump");

    // Not fetched yet: the plan can't know, and git refuses the push.
    let stale = plan_of(&f.root);
    assert_eq!(stale.pushes.len(), 1);
    assert!(push(&f.root, &stale.pushes[0]).is_err());

    git(&f.sub, &["fetch", "-q"]);
    let plan = plan_of(&f.root);
    assert!(plan.pushes.is_empty(), "{plan:?}");
    assert_eq!(plan.blocked.len(), 1);
    assert_eq!(
        plan.blocked[0].reason,
        "its branch main has diverged from origin/main"
    );
}

#[test]
fn a_branch_tracking_one_of_another_name_is_a_warning() {
    let f = fixture();
    git(
        &f.sub,
        &["checkout", "-q", "-b", "topic", "--track", "origin/main"],
    );
    commit_file(&f.sub, "a.txt", "on topic");
    record(&f.root, "lib/sub", "bump");
    let plan = plan_of(&f.root);
    assert!(plan.pushes.is_empty(), "{plan:?}");
    assert!(
        plan.blocked[0].reason.contains("topic tracks origin/main"),
        "{plan:?}"
    );
}

/// Someone's pull request, fetched by its ref and checked out: it is on no
/// remote-tracking branch, but it is not ours to put on `main`.
#[test]
fn a_fetched_commit_is_never_offered_for_pushing() {
    let f = fixture();
    let seed = f.top.join("sub-seed");
    let theirs = commit_file(&seed, "theirs.txt", "theirs");
    git(
        &seed,
        &[
            "push",
            "-q",
            f.top.join("sub.git").to_str().unwrap(),
            "main:refs/pull/1/head",
        ],
    );
    git(&f.sub, &["fetch", "-q", "origin", "refs/pull/1/head"]);
    git(&f.sub, &["checkout", "-q", "FETCH_HEAD"]);
    record(&f.root, "lib/sub", "try the pull request");

    let plan = plan_of(&f.root);
    assert!(plan.pushes.is_empty(), "{plan:?}");
    assert_eq!(plan.blocked.len(), 1);
    assert_eq!(plan.blocked[0].commit, theirs[..7]);
    assert_eq!(plan.blocked[0].reason, "it is on no branch there");

    // Once the superproject is out, the pointer is no news.
    git(
        &f.root,
        &["push", "-q", "--recurse-submodules=no", "origin", "main"],
    );
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn a_fetched_tag_is_published() {
    let f = fixture();
    let seed = f.top.join("sub-seed");
    commit_file(&seed, "release.txt", "release");
    git(&seed, &["tag", "v1"]);
    git(
        &seed,
        &["push", "-q", f.top.join("sub.git").to_str().unwrap(), "v1"],
    );
    git(&f.sub, &["fetch", "-q", "--tags"]);
    git(&f.sub, &["checkout", "-q", "v1"]);
    record(&f.root, "lib/sub", "use v1");
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn an_earlier_pointer_to_rewritten_history_is_a_warning() {
    let f = fixture();
    let first = commit_file(&f.sub, "a.txt", "first try");
    record(&f.root, "lib/sub", "bump");
    git(&f.sub, &["commit", "-q", "--amend", "-m", "second try"]);
    let second = git(&f.sub, &["rev-parse", "HEAD"]);
    record(&f.root, "lib/sub", "bump again");
    commit_file(&f.sub, "b.txt", "and more");
    record(&f.root, "lib/sub", "bump on top");
    let plan = plan_of(&f.root);
    assert_eq!(plan.pushes.len(), 1, "{plan:?}");
    assert_eq!(plan.pushes[0].count, 2, "the amended commit goes along");
    assert_ne!(plan.pushes[0].commit, second);
    assert_eq!(plan.blocked.len(), 1, "{plan:?}");
    assert_eq!(plan.blocked[0].commit, first[..7]);
}

#[test]
fn a_nested_submodule_comes_before_the_one_that_records_it() {
    let f = fixture();
    let inner_remote = remote(&f.top, "inner");
    add_submodule(&f.sub, &inner_remote, "deep");
    git(&f.sub, &["commit", "-q", "-m", "add inner"]);
    let inner = f.sub.join("deep");
    commit_file(&inner, "i.txt", "inner two");
    record(&f.sub, "deep", "bump inner");
    record(&f.root, "lib/sub", "bump sub");
    let plan = plan_of(&f.root);
    assert!(plan.blocked.is_empty(), "{plan:?}");
    let paths: Vec<&Path> = plan.pushes.iter().map(|p| p.path.as_path()).collect();
    assert_eq!(paths, [Path::new("lib/sub/deep"), Path::new("lib/sub")]);
    for each in &plan.pushes {
        push(&f.root, each).unwrap();
    }
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn a_submodule_that_is_not_checked_out_is_left_alone() {
    let f = fixture();
    commit_file(&f.sub, "a.txt", "sub two");
    record(&f.root, "lib/sub", "bump");
    git(
        &f.root,
        &["submodule", "--quiet", "deinit", "-f", "lib/sub"],
    );
    assert_eq!(plan_of(&f.root), SubmodulePushPlan::default());
}

#[test]
fn a_submodule_without_a_remote_is_a_warning() {
    let f = fixture();
    commit_file(&f.sub, "a.txt", "sub two");
    record(&f.root, "lib/sub", "bump");
    git(&f.sub, &["remote", "remove", "origin"]);
    let plan = plan_of(&f.root);
    assert!(plan.pushes.is_empty(), "{plan:?}");
    assert_eq!(plan.blocked[0].reason, "the submodule has no remote");
}

#[test]
fn gitmodules_names_with_dots_and_odd_paths_are_read() {
    let config = "submodule.a.b.path\nlib/a b\0submodule.a.b.branch\ndev\0\
                  submodule.up.path\n../elsewhere\0submodule.abs.path\n/etc\0\
                  submodule.c.path\nc/\0submodule.only.branch\nmain\0";
    assert_eq!(
        parse_gitmodules(config),
        vec![
            ("lib/a b".to_string(), Some("dev".to_string())),
            ("c".to_string(), None),
        ]
    );
}

#[test]
fn raw_records_of_merges_and_plain_commits_are_read() {
    let raw = "::160000 160000 160000 aaa bbb ccc MM\0lib/sub\0\
               :160000 160000 aaa bbb M\0lib/sub\0\
               :160000 000000 aaa 000 D\0gone\0\
               :100644 100644 ddd eee M\0file\0";
    let found = parse_raw_gitlinks(raw);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found["lib/sub"], ["ccc", "bbb"]);
}

#[test]
fn reflog_messages_that_make_a_commit() {
    for made in [
        "commit: one",
        "commit (amend): one",
        "commit (initial): one",
        "cherry-pick: one",
        "revert: Revert \"one\"",
        "rebase (pick): one",
        "commit: handle a fast-forward",
        "merge topic: Merge made by the 'ort' strategy.",
        "pull https://example.com/x: Merge made by the 'ort' strategy.",
    ] {
        assert!(is_commit_making(made), "{made}");
    }
    for moved in [
        "checkout: moving from main to 1234567",
        "clone: from https://example.com/x",
        "reset: moving to HEAD~1",
        "pull: Fast-forward",
        "merge topic: Fast-forward",
        "rebase (start): checkout origin/main",
        "cherry-pick: fast-forward",
        "",
    ] {
        assert!(!is_commit_making(moved), "{moved}");
    }
}
