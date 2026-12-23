//! Git execution helpers for MergeGate: object creation, ref CAS updates and
//! worktree merge commands. Every call uses argv arrays and the hardened
//! `GitCmd` environment.

use std::path::{Path, PathBuf};

use basaka_core::{BasakaError, Result};

use crate::cmd::{CmdOutput, GitCmd};
use crate::graph::is_oid;

fn ensure_oid(label: &str, value: &str) -> Result<()> {
    if !is_oid(value) {
        return Err(BasakaError::Internal(format!(
            "invalid {label} oid: {value:?}"
        )));
    }
    Ok(())
}

fn ensure_ref(ref_name: &str) -> Result<()> {
    if ref_name.is_empty() || ref_name.starts_with('-') {
        return Err(BasakaError::Internal(format!(
            "invalid ref name: {ref_name:?}"
        )));
    }
    Ok(())
}

fn cmd_with_date(cwd: &Path, date: Option<&str>) -> GitCmd {
    let mut cmd = GitCmd::new(cwd);
    if let Some(date) = date {
        cmd = cmd
            .with_env("GIT_AUTHOR_DATE", date)
            .with_env("GIT_COMMITTER_DATE", date);
    }
    cmd
}

/// Create a commit object from an existing tree without touching any ref.
///
/// `date` overrides both author and committer dates (used to predict the
/// exact oid `git merge` will create for worktree merges).
pub fn commit_tree(
    cwd: &Path,
    tree_oid: &str,
    parents: &[&str],
    message: &str,
    date: Option<&str>,
) -> Result<String> {
    ensure_oid("tree", tree_oid)?;
    let mut args: Vec<&str> = vec!["commit-tree", tree_oid];
    for parent in parents {
        ensure_oid("parent", parent)?;
        args.push("-p");
        args.push(parent);
    }
    args.push("-m");
    args.push(message);
    let out = cmd_with_date(cwd, date).run(&args)?;
    if out.code != 0 {
        return Err(BasakaError::CommandFailed {
            code: out.code,
            stderr: out.stderr.trim().to_string(),
        });
    }
    let oid = out.stdout_lossy().trim().to_string();
    if !is_oid(&oid) {
        return Err(BasakaError::Internal(format!(
            "commit-tree returned unexpected oid: {oid:?}"
        )));
    }
    Ok(oid)
}

/// `git update-ref <ref> <new> <old>`: compare-and-swap update.
///
/// Returns the raw command output so callers can re-read the target ref and
/// classify a move (Stale) versus a lock/other failure (Failed).
pub fn update_ref_cas(
    cwd: &Path,
    ref_name: &str,
    new_oid: &str,
    old_oid: &str,
) -> Result<CmdOutput> {
    ensure_ref(ref_name)?;
    ensure_oid("new", new_oid)?;
    ensure_oid("old", old_oid)?;
    GitCmd::new(cwd).run(&["update-ref", ref_name, new_oid, old_oid])
}

/// Tree and parent oids of a commit, used to validate a merge result
/// structurally instead of predicting its commit oid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitShape {
    pub tree_oid: String,
    pub parents: Vec<String>,
}

/// Read the tree oid and parent list of commit `oid`.
pub fn commit_shape(cwd: &Path, oid: &str) -> Result<CommitShape> {
    ensure_oid("commit", oid)?;
    let tree_out = GitCmd::new(cwd).run_checked(&["rev-parse", "--verify", &format!("{oid}^{{tree}}")])?;
    let tree_oid = tree_out.stdout_lossy().trim().to_string();
    if !is_oid(&tree_oid) {
        return Err(BasakaError::Internal(format!(
            "rev-parse returned unexpected tree oid: {tree_oid:?}"
        )));
    }
    let parents_out = GitCmd::new(cwd).run_checked(&["rev-list", "--parents", "-n", "1", oid])?;
    let text = parents_out.stdout_lossy();
    let mut parts = text.split_whitespace();
    let first = parts.next().unwrap_or("");
    if first != oid {
        return Err(BasakaError::Internal(format!(
            "rev-list returned unexpected commit oid: {first:?}"
        )));
    }
    let parents = parts.map(str::to_string).collect();
    Ok(CommitShape { tree_oid, parents })
}

/// Current commit oid of `ref_name`, or `None` when the ref does not exist.
pub fn current_ref_oid(cwd: &Path, ref_name: &str) -> Result<Option<String>> {
    ensure_ref(ref_name)?;
    let out = GitCmd::new(cwd).run(&["rev-parse", "--verify", "--quiet", ref_name])?;
    if out.code != 0 {
        return Ok(None);
    }
    let oid = out.stdout_lossy().trim().to_string();
    if oid.is_empty() {
        return Ok(None);
    }
    Ok(Some(oid))
}

/// True when the worktree has a `MERGE_HEAD` file (a merge is in progress).
///
/// [pending verification] `git rev-parse --git-path MERGE_HEAD` output is
/// resolved relative to the worktree root; verified on git 2.55.0 only.
pub fn merge_in_progress(worktree: &Path) -> Result<bool> {
    let out = GitCmd::new(worktree).run(&["rev-parse", "--git-path", "MERGE_HEAD"])?;
    if out.code != 0 {
        return Ok(false);
    }
    let raw = out.stdout_lossy().trim().to_string();
    if raw.is_empty() {
        return Ok(false);
    }
    let raw_path = Path::new(&raw);
    let path: PathBuf = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        worktree.join(raw_path)
    };
    Ok(path.exists())
}

/// `git merge --no-ff -m <message> <source_oid>` inside a clean worktree.
///
/// [pending verification] `--no-gpg-sign` and `--no-verify` support on
/// `git merge` verified on git 2.55.0.
pub fn git_merge_no_ff(
    worktree: &Path,
    source_oid: &str,
    message: &str,
    date: &str,
) -> Result<CmdOutput> {
    ensure_oid("source", source_oid)?;
    cmd_with_date(worktree, Some(date)).run(&[
        "merge",
        "--no-ff",
        "--no-verify",
        "--no-gpg-sign",
        "-m",
        message,
        source_oid,
    ])
}

/// `git merge --ff-only <source_oid>` inside a clean worktree.
pub fn git_merge_ff_only(worktree: &Path, source_oid: &str) -> Result<CmdOutput> {
    ensure_oid("source", source_oid)?;
    GitCmd::new(worktree).run(&[
        "merge",
        "--ff-only",
        "--no-verify",
        source_oid,
    ])
}

/// `git merge --squash <source_oid>`: stages the merged tree, no commit.
pub fn git_merge_squash(worktree: &Path, source_oid: &str, date: &str) -> Result<CmdOutput> {
    ensure_oid("source", source_oid)?;
    cmd_with_date(worktree, Some(date)).run(&[
        "merge",
        "--squash",
        "--no-verify",
        "--no-gpg-sign",
        source_oid,
    ])
}

/// Commit staged changes in a worktree (used after `--squash`).
pub fn git_commit(worktree: &Path, message: &str, date: &str) -> Result<CmdOutput> {
    cmd_with_date(worktree, Some(date)).run(&[
        "commit",
        "--no-verify",
        "--no-gpg-sign",
        "-m",
        message,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_oids_and_refs() {
        assert!(ensure_oid("tree", "not-an-oid").is_err());
        assert!(ensure_ref("-bad").is_err());
        assert!(ensure_ref("").is_err());
    }
}
