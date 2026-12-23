//! Merge preflight: resolve refs, compute merge-base and merge-tree result,
//! capture source/target worktree state and merge-affecting config.

use std::path::Path;

use basaka_core::merge::{
    ConflictFile, MergeConfig, MergeStrategy, MergeTreeResult, PreflightSnapshot, SnapshotSource,
    SnapshotTarget, SnapshotWorktreeState,
};
use basaka_core::worktree::{HeadState, IndexState, WorkingState, WorktreeInfo};
use basaka_core::{BasakaError, Result};

use crate::cmd::GitCmd;
use crate::diff::unquote_path;
use crate::graph::{is_oid, resolve_commit, single_line};
use crate::hash::fnv1a_64;
use crate::repo::GitRepo;

/// Build a preflight snapshot for merging `source_ref` into `target_ref`.
///
/// `worktree_path` may be any worktree (or the main checkout) of the repo.
/// Read-only with respect to refs; `git merge-tree --write-tree` may write
/// loose objects to the object database [pending verification].
pub fn preflight(
    worktree_path: &Path,
    source_ref: &str,
    target_ref: &str,
    strategy: MergeStrategy,
) -> Result<PreflightSnapshot> {
    let cmd = GitCmd::new(worktree_path);
    let repo = open_repo(worktree_path)?;

    let source_oid = resolve_commit(&cmd, source_ref)?;
    let target_oid = resolve_commit(&cmd, target_ref)?;

    let mb_out = cmd.run_checked(&["merge-base", &target_oid, &source_oid])?;
    let merge_base = single_line(&mb_out.stdout, "merge-base")?;

    let mt_out = cmd.run(&["merge-tree", "--write-tree", &target_oid, &source_oid])?;
    let merge_tree = parse_merge_tree(&mt_out.stdout, mt_out.code, &mt_out.stderr)?;

    let worktrees = repo.list_worktrees()?;
    let source_worktree =
        find_checked_out(&worktrees, source_ref).map(|wt| SnapshotWorktreeState {
            worktree_id: wt.id.clone(),
            head: wt.head.clone(),
            index: wt.index_state,
            working: wt.working_state,
        });
    let (checked_out_in, index, working) = match find_checked_out(&worktrees, target_ref) {
        Some(wt) => (Some(wt.id.clone()), wt.index_state, wt.working_state),
        None => (None, IndexState::default(), WorkingState::default()),
    };

    let config = MergeConfig {
        merge_ff: get_config(&cmd, "merge.ff")?,
        autocrlf: get_config(&cmd, "core.autocrlf")?,
    };

    Ok(PreflightSnapshot {
        captured_at: chrono::Utc::now(),
        source: SnapshotSource {
            ref_name: source_ref.to_string(),
            oid: source_oid,
            worktree: source_worktree,
        },
        target: SnapshotTarget {
            ref_name: target_ref.to_string(),
            oid: target_oid,
            checked_out_in,
            index,
            working,
        },
        merge_base,
        merge_tree,
        config,
        merge_strategy: strategy,
    })
}

/// Deterministic FNV-1a hex digest over the snapshot fields that decide
/// whether a merge is still valid (timestamp excluded).
///
/// Covers source/target ref and oid, merge base, target checkout id plus its
/// index/working state, source worktree state, `merge.ff`, `core.autocrlf`
/// and the strategy. When the target branch is checked out, its worktree HEAD
/// equals the target ref tip already covered by `target.oid`.
pub fn snapshot_digest(snapshot: &PreflightSnapshot) -> String {
    let mut buf = String::new();
    field(&mut buf, "source.ref", &snapshot.source.ref_name);
    field(&mut buf, "source.oid", &snapshot.source.oid);
    match &snapshot.source.worktree {
        Some(wt) => {
            field(&mut buf, "source.worktree.present", "1");
            field(&mut buf, "source.worktree.id", &wt.worktree_id);
            field(&mut buf, "source.worktree.head", &head_key(&wt.head));
            index_fields(&mut buf, "source.worktree.index", wt.index);
            working_fields(&mut buf, "source.worktree.working", wt.working);
        }
        None => field(&mut buf, "source.worktree.present", "0"),
    }
    field(&mut buf, "target.ref", &snapshot.target.ref_name);
    field(&mut buf, "target.oid", &snapshot.target.oid);
    match &snapshot.target.checked_out_in {
        Some(id) => field(&mut buf, "target.checked_out_in", id),
        None => field(&mut buf, "target.checked_out_in", "-"),
    }
    index_fields(&mut buf, "target.index", snapshot.target.index);
    working_fields(&mut buf, "target.working", snapshot.target.working);
    field(&mut buf, "merge_base", &snapshot.merge_base);
    match &snapshot.config.merge_ff {
        Some(value) => field(&mut buf, "config.merge_ff", value),
        None => field(&mut buf, "config.merge_ff", "-"),
    }
    match &snapshot.config.autocrlf {
        Some(value) => field(&mut buf, "config.autocrlf", value),
        None => field(&mut buf, "config.autocrlf", "-"),
    }
    field(&mut buf, "strategy", strategy_key(snapshot.merge_strategy));
    format!("{:016x}", fnv1a_64(buf.as_bytes()))
}

/// Parse `git merge-tree --write-tree <target> <source>` output.
///
/// Observed on git 2.55.0 [pending verification for older 2.38+ versions]:
/// - exit 0: first line is the merged tree oid, no conflict entries;
/// - exit 1: first line tree oid, then `<mode> <oid> <stage>\t<path>` lines,
///   a blank line, then messages such as `CONFLICT (content): Merge conflict
///   in <path>` or `CONFLICT (modify/delete): <path> deleted in ...`.
///
/// Any other exit code, or a first line that is not an oid, is a command
/// failure.
pub fn parse_merge_tree(stdout: &[u8], code: i32, stderr: &str) -> Result<MergeTreeResult> {
    if code != 0 && code != 1 {
        return Err(BasakaError::CommandFailed {
            code,
            stderr: stderr.trim().to_string(),
        });
    }
    let text = String::from_utf8_lossy(stdout);
    let mut lines = text.lines();
    let first = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .ok_or_else(|| BasakaError::CommandFailed {
            code,
            stderr: format!("merge-tree produced no tree oid: {}", stderr.trim()),
        })?;
    if !is_oid(first) {
        return Err(BasakaError::CommandFailed {
            code,
            stderr: format!("merge-tree produced unexpected output: {first}"),
        });
    }
    let tree_oid = first.to_string();

    let mut conflicts: Vec<ConflictFile> = Vec::new();
    let mut messages: Vec<String> = Vec::new();
    let mut in_messages = false;
    for line in lines {
        if line.trim().is_empty() {
            in_messages = true;
            continue;
        }
        if !in_messages {
            if let Some((_, path)) = line.split_once('\t') {
                let path = unquote_path(path.as_bytes());
                if !path.is_empty() && !conflicts.iter().any(|c| c.path == path) {
                    conflicts.push(ConflictFile { path, kind: None });
                }
            }
        } else if line.starts_with("CONFLICT (") {
            messages.push(line.to_string());
        }
    }

    for message in &messages {
        let Some(rest) = message.strip_prefix("CONFLICT (") else {
            continue;
        };
        let Some((kind, body)) = rest.split_once("):") else {
            continue;
        };
        if kind.is_empty() {
            continue;
        }
        let body = body.trim();
        let mut matched = false;
        if let Some(paths) = conflict_paths_for_message(kind, body) {
            for path in paths {
                if let Some(conflict) = conflicts.iter_mut().find(|c| c.path == path) {
                    if conflict.kind.is_none() {
                        conflict.kind = Some(kind.to_string());
                    }
                    matched = true;
                }
            }
        }
        // Unknown message forms still tag stage entries named in the body;
        // message-only paths are never added.
        if !matched {
            for conflict in conflicts.iter_mut() {
                if conflict.kind.is_none() && body.contains(conflict.path.as_str()) {
                    conflict.kind = Some(kind.to_string());
                }
            }
        }
    }

    if code == 0 {
        Ok(MergeTreeResult {
            tree_oid,
            clean: true,
            conflicts: Vec::new(),
        })
    } else if conflicts.is_empty() {
        Err(BasakaError::CommandFailed {
            code,
            stderr: format!(
                "merge-tree reported conflicts without conflict entries: {}",
                stderr.trim()
            ),
        })
    } else {
        Ok(MergeTreeResult {
            tree_oid,
            clean: false,
            conflicts,
        })
    }
}

/// Candidate conflicted paths named by one `CONFLICT (<kind>): <body>` line.
///
/// Anchored forms observed on git 2.55.0:
/// - `Merge conflict in <path>`
/// - `CONFLICT (rename/delete): <old> renamed to <new> in <side>, but deleted in <other>.`
/// - `CONFLICT (rename/rename): <old> renamed to <dest1> in <side1> and to <dest2> in <side2>.`
/// - `<path> deleted|modified|added in ...`
///
/// Callers only apply these to paths already present in the stage entries.
fn conflict_paths_for_message(kind: &str, body: &str) -> Option<Vec<String>> {
    if let Some(path) = body.strip_prefix("Merge conflict in ") {
        return Some(vec![unquote_path(path.trim().as_bytes())]);
    }
    if kind.starts_with("rename") {
        if let Some(idx) = body.find(" renamed to ") {
            let old = unquote_path(&body.as_bytes()[..idx]);
            let rest = &body[idx + " renamed to ".len()..];
            if let Some(and_idx) = rest.find(" and to ") {
                let dest1 = rest[..and_idx].split(" in ").next().unwrap_or("").trim();
                let rest2 = &rest[and_idx + " and to ".len()..];
                let dest2 = rest2.split(" in ").next().unwrap_or("").trim();
                return Some(vec![
                    old,
                    unquote_path(dest1.as_bytes()),
                    unquote_path(dest2.as_bytes()),
                ]);
            }
            let dest = rest.split(" in ").next().unwrap_or("").trim();
            return Some(vec![old, unquote_path(dest.as_bytes())]);
        }
    }
    for marker in [
        " deleted in ",
        " modified in ",
        " added in ",
        " renamed in ",
        " is beyond a symbolic link",
    ] {
        if let Some(idx) = body.find(marker) {
            return Some(vec![unquote_path(&body.as_bytes()[..idx])]);
        }
    }
    None
}

fn open_repo(worktree_path: &Path) -> Result<GitRepo> {
    crate::open(worktree_path)
}

fn find_checked_out<'a>(worktrees: &'a [WorktreeInfo], ref_name: &str) -> Option<&'a WorktreeInfo> {
    let normalized = normalize_branch_ref(ref_name);
    worktrees
        .iter()
        .find(|wt| wt.branch_checked_out.as_deref() == Some(normalized.as_str()))
}

fn normalize_branch_ref(name: &str) -> String {
    if name.starts_with("refs/") {
        name.to_string()
    } else {
        format!("refs/heads/{name}")
    }
}

fn get_config(cmd: &GitCmd, key: &str) -> Result<Option<String>> {
    let out = cmd.run(&["config", "--get", key])?;
    match out.code {
        0 => Ok(Some(out.stdout_lossy().trim().to_string())),
        1 => Ok(None),
        code => Err(BasakaError::CommandFailed {
            code,
            stderr: format!("git config --get {key}: {}", out.stderr.trim()),
        }),
    }
}

fn head_key(head: &HeadState) -> String {
    match head {
        HeadState::Branch { ref_name, oid } => format!("branch:{ref_name}:{oid}"),
        HeadState::Detached { oid } => format!("detached:{oid}"),
        HeadState::Unborn { ref_name } => format!("unborn:{ref_name}"),
    }
}

fn index_fields(buf: &mut String, prefix: &str, index: IndexState) {
    field(
        buf,
        &format!("{prefix}.staged"),
        &index.staged_count.to_string(),
    );
    field(
        buf,
        &format!("{prefix}.conflicted"),
        &index.conflicted_count.to_string(),
    );
}

fn working_fields(buf: &mut String, prefix: &str, working: WorkingState) {
    field(
        buf,
        &format!("{prefix}.unstaged"),
        &working.unstaged_count.to_string(),
    );
    field(
        buf,
        &format!("{prefix}.untracked"),
        &working.untracked_count.to_string(),
    );
    field(
        buf,
        &format!("{prefix}.dirty"),
        if working.dirty { "1" } else { "0" },
    );
}

fn strategy_key(strategy: MergeStrategy) -> &'static str {
    match strategy {
        MergeStrategy::MergeCommit => "merge_commit",
        MergeStrategy::FastForward => "fast_forward",
        MergeStrategy::Squash => "squash",
    }
}

/// Length-prefixed field so arbitrary ref names cannot collide with
/// separators.
fn field(buf: &mut String, name: &str, value: &str) {
    buf.push_str(name);
    buf.push('=');
    buf.push_str(&value.len().to_string());
    buf.push(':');
    buf.push_str(value);
    buf.push('\x1f');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clean_merge_tree() {
        let out = b"79e0bba6cdb6810ca7f644458d65b720933aac5a\n";
        let result = parse_merge_tree(out, 0, "").unwrap();
        assert!(result.clean);
        assert_eq!(result.tree_oid, "79e0bba6cdb6810ca7f644458d65b720933aac5a");
        assert!(result.conflicts.is_empty());
    }

    #[test]
    fn parses_content_and_modify_delete_conflicts() {
        let out = b"79e0bba6cdb6810ca7f644458d65b720933aac5a\n\
100644 df967b96a579e45a18b8251732d16804b2e56a55 1\tc.txt\n\
100644 ba2906d0666cf726c7eaadd2cd3db615dedfdf3a 2\tc.txt\n\
100644 2299c37978265a95cbe835a4b0f0bbf15aad5549 3\tc.txt\n\
100644 2fa992c0b8b5c6acd2bdd4fa31de29d29799bdd5 1\td.txt\n\
100644 36690f283ac9152a93a66b762429d0ff111e252c 2\td.txt\n\
\n\
Auto-merging c.txt\n\
CONFLICT (content): Merge conflict in c.txt\n\
CONFLICT (modify/delete): d.txt deleted in side and modified in main.  Version main of d.txt left in tree.\n";
        let result = parse_merge_tree(out, 1, "").unwrap();
        assert!(!result.clean);
        assert_eq!(
            result.conflicts,
            vec![
                ConflictFile {
                    path: "c.txt".into(),
                    kind: Some("content".into())
                },
                ConflictFile {
                    path: "d.txt".into(),
                    kind: Some("modify/delete".into())
                },
            ]
        );
    }

    #[test]
    fn rejects_non_oid_first_line_and_unknown_codes() {
        let err = parse_merge_tree(b"fatal: bad\n", 1, "").unwrap_err();
        assert_eq!(err.code(), "COMMAND_FAILED");
        assert!(parse_merge_tree(b"", 128, "boom").is_err());
        assert!(parse_merge_tree(b"", 1, "").is_err());
    }
}
