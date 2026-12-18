//! Conflicted paths that are settled by taking one side whole: a submodule
//! whose recorded commit differs on the two sides, a path one side deleted,
//! a file that is not text.
//!
//! Everything here goes through the git CLI, whichever backend reads the
//! diffs: it runs once when the merge view opens and once per `w`.

use std::path::{Path, PathBuf};

use crate::error::{Result, TuicrError};
use crate::vcs::conflict::{ConflictDetails, ConflictEntry, ConflictStages};

use super::run_git_command;

/// Parse `git ls-files -u -z`: one `<mode> <object> <stage>\t<path>` record
/// per index stage, grouped here by path in index order.
pub(super) fn parse_unmerged(output: &str) -> (Vec<PathBuf>, Vec<ConflictStages>) {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut stages: Vec<ConflictStages> = Vec::new();
    for record in output.split('\0') {
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let path = PathBuf::from(path);
        if paths.last() != Some(&path) {
            paths.push(path);
            stages.push(ConflictStages::default());
        }
        let mut fields = meta.split_whitespace();
        let (Some(mode), Some(id), Some(stage)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(mode), Ok(stage)) = (u32::from_str_radix(mode, 8), stage.parse::<u32>()) else {
            continue;
        };
        if let Some(entry) = stages.last_mut() {
            entry.set_stage(stage, ConflictEntry::from_index(mode, id.to_string()));
        }
    }
    (paths, stages)
}

/// True when git merged nothing into the working copy of `path`: it is
/// still exactly our side, and their side differs. That is what git leaves
/// for content it cannot merge line by line (a binary file, a path whose
/// merge driver gives up), so there are no markers and never will be.
pub(super) fn left_as_ours(root: &Path, path: &Path, stages: &ConflictStages) -> bool {
    let (ConflictEntry::Blob { id: ours, .. }, ConflictEntry::Blob { id: theirs, .. }) =
        (&stages.ours, &stages.theirs)
    else {
        return false;
    };
    let Some(path_str) = path.to_str() else {
        return false;
    };
    ours != theirs
        && run_git_command(root, &["hash-object", "--", path_str]).is_ok_and(|id| id.trim() == ours)
}

/// What to show about the two sides of `path`: sizes for files, and for a
/// submodule each side's commit, how the two relate and where the checkout
/// stands.
pub(super) fn describe(root: &Path, path: &Path, stages: &ConflictStages) -> ConflictDetails {
    // A submodule's commits live in its own repository. Only ask there when
    // it is checked out: git run in an empty directory would answer for the
    // superproject.
    let checkout = root.join(path);
    let submodule = (stages.ours.is_submodule() || stages.theirs.is_submodule())
        && checkout.join(".git").exists();
    let submodule = submodule.then_some(checkout.as_path());

    let mut details = ConflictDetails {
        ours: describe_entry(root, submodule, &stages.ours),
        theirs: describe_entry(root, submodule, &stages.theirs),
        notes: Vec::new(),
    };

    if let (ConflictEntry::Submodule { id: ours }, ConflictEntry::Submodule { id: theirs }) =
        (&stages.ours, &stages.theirs)
    {
        details
            .notes
            .push(relation_note(submodule, ours, theirs).unwrap_or_else(|| {
                "The two commits cannot be compared here (submodule not checked out, or a commit not fetched)."
                    .to_string()
            }));
    }
    if let Some(dir) = submodule
        && let Ok(head) = run_git_command(dir, &["rev-parse", "HEAD"])
    {
        let head = head.trim();
        let is =
            |entry: &ConflictEntry| matches!(entry, ConflictEntry::Submodule { id } if id == head);
        let which = if is(&stages.ours) {
            "ours"
        } else if is(&stages.theirs) {
            "theirs"
        } else {
            "neither side"
        };
        details.notes.push(format!(
            "Checked out in the submodule now: {} ({which}). Taking a side records the commit; the checkout stays where it is.",
            &head[..head.len().min(7)]
        ));
    }
    details
}

fn describe_entry(root: &Path, submodule: Option<&Path>, entry: &ConflictEntry) -> Vec<String> {
    match entry {
        ConflictEntry::Absent => vec![entry.describe()],
        ConflictEntry::Blob { id, .. } => {
            let size = run_git_command(root, &["cat-file", "-s", id])
                .ok()
                .and_then(|out| out.trim().parse::<u64>().ok());
            let what = entry.describe();
            vec![match size {
                Some(size) => format!("{what} \u{00b7} {}", human_size(size)),
                None => what,
            }]
        }
        ConflictEntry::Submodule { id } => {
            let commit = submodule.and_then(|dir| {
                run_git_command(dir, &["log", "-1", "--format=%cs%x09%s", id, "--"]).ok()
            });
            let mut lines = vec![entry.describe()];
            match commit
                .as_deref()
                .map(str::trim)
                .and_then(|c| c.split_once('\t'))
            {
                Some((date, summary)) => {
                    lines.push(summary.to_string());
                    lines.push(date.to_string());
                }
                None => lines.push("(commit not in the local checkout)".to_string()),
            }
            lines
        }
    }
}

/// How two commits of a submodule relate: which contains the other, or
/// that they have diverged.
fn relation_note(submodule: Option<&Path>, ours: &str, theirs: &str) -> Option<String> {
    let dir = submodule?;
    let range = format!("{ours}...{theirs}");
    let out = run_git_command(dir, &["rev-list", "--left-right", "--count", &range, "--"]).ok()?;
    let mut counts = out.split_whitespace().map(str::parse::<usize>);
    let (Some(Ok(only_ours)), Some(Ok(only_theirs))) = (counts.next(), counts.next()) else {
        return None;
    };
    let commits = |n: usize| {
        if n == 1 {
            "1 commit".to_string()
        } else {
            format!("{n} commits")
        }
    };
    Some(match (only_ours, only_theirs) {
        (0, 0) => "Both sides record the same commit.".to_string(),
        (0, n) => format!("Theirs is the newer one: ours plus {}.", commits(n)),
        (n, 0) => format!("Ours is the newer one: theirs plus {}.", commits(n)),
        (a, b) => format!(
            "The two have diverged: ours has {} theirs lacks, theirs has {} ours lacks.",
            commits(a),
            commits(b)
        ),
    })
}

fn human_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let size = bytes as f64;
    if size < KIB {
        format!("{bytes} bytes")
    } else if size < KIB * KIB {
        format!("{:.1} KB", size / KIB)
    } else {
        format!("{:.1} MB", size / (KIB * KIB))
    }
}

/// Settle `path` as `entry` and mark it resolved.
///
/// The index is written first, with plumbing that replaces the conflict
/// records whatever their kind; a file's working copy is then written from
/// the index. A submodule is index only: its checkout may hold work, and
/// git itself never moves it when a recorded commit changes.
pub(super) fn resolve_as(root: &Path, path: &Path, entry: &ConflictEntry) -> Result<()> {
    let Some(path_str) = path.to_str() else {
        return Err(TuicrError::VcsCommand(format!(
            "{} is not a UTF-8 path",
            path.display()
        )));
    };
    match entry {
        ConflictEntry::Absent => {
            run_git_command(root, &["update-index", "--force-remove", "--", path_str])?;
            let on_disk = root.join(path);
            if std::fs::symlink_metadata(&on_disk).is_ok_and(|meta| !meta.is_dir()) {
                std::fs::remove_file(&on_disk)?;
            }
        }
        ConflictEntry::Blob { mode, id } => {
            let mode = format!("{mode:o}");
            run_git_command(
                root,
                &["update-index", "--add", "--cacheinfo", &mode, id, path_str],
            )?;
            run_git_command(root, &["checkout-index", "--force", "--", path_str])?;
        }
        ConflictEntry::Submodule { id } => {
            run_git_command(
                root,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "160000",
                    id,
                    path_str,
                ],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_group_unmerged_records_by_path() {
        // given `ls-files -u -z` output for a submodule and a deleted file
        let output = "160000 aaaaaaa1 1\tlibs/sub\x00160000 bbbbbbb2 2\tlibs/sub\x00160000 ccccccc3 3\tlibs/sub\x00100644 ddddddd4 1\tgone.txt\x00100755 eeeeeee5 3\tgone.txt\x00";

        // when parsed
        let (paths, stages) = parse_unmerged(output);

        // then each path has its stages, and a missing stage reads as absent
        assert_eq!(
            paths,
            vec![PathBuf::from("libs/sub"), PathBuf::from("gone.txt")]
        );
        assert_eq!(
            stages[0].theirs,
            ConflictEntry::Submodule {
                id: "ccccccc3".to_string()
            }
        );
        assert!(stages[0].needs_whole_side());
        assert_eq!(stages[1].ours, ConflictEntry::Absent);
        assert_eq!(
            stages[1].theirs,
            ConflictEntry::Blob {
                mode: 0o100755,
                id: "eeeeeee5".to_string()
            }
        );
        assert!(stages[1].needs_whole_side());
    }

    #[test]
    fn should_leave_a_two_sided_file_to_the_text_view() {
        let (_, stages) =
            parse_unmerged("100644 a 1\tf.txt\x00100644 b 2\tf.txt\x00100644 c 3\tf.txt\x00");
        assert!(!stages[0].needs_whole_side());
    }
}
