//! Repository opening, scanning, refs and worktree operations.

use std::path::{Path, PathBuf};

use basaka_core::git::RefEntry;
use basaka_core::worktree::{
    HeadState, IndexState, RepositoryInfo, ScanResult, WorkingState, WorktreeBranch,
    WorktreeCreateSpec, WorktreeInfo,
};
use basaka_core::{BasakaError, Result};

use crate::cmd::GitCmd;
use crate::hash::{path_key, repo_id_for, worktree_id_for};
use crate::pathutil::{absolutize, is_zero_oid, path_to_arg};
use crate::refs::{parse_refs_output, FOR_EACH_REF_FORMAT};
use crate::status::fetch_worktree_status;
use crate::worktree_list::{parse_worktree_list, PorcelainWorktree};

/// Minimum git version assumed to support `merge-tree --write-tree`.
/// [pending verification] verify the exact minimum version on older git.
const MIN_GIT_VERSION: (u32, u32) = (2, 38);
const BRANCH_REF_PREFIX: &str = "refs/heads/";

/// An opened git repository. Holds only metadata; every query re-reads git.
pub struct GitRepo {
    info: RepositoryInfo,
}

impl GitRepo {
    pub fn info(&self) -> &RepositoryInfo {
        &self.info
    }

    pub fn id(&self) -> &str {
        &self.info.id
    }

    /// Main worktree root; empty for bare repositories.
    pub fn root_path(&self) -> &Path {
        &self.info.root_path
    }

    /// Git directory of the worktree that was opened (or the bare dir itself).
    pub fn git_dir(&self) -> &Path {
        &self.info.git_dir
    }

    pub fn common_dir(&self) -> &Path {
        &self.info.common_dir
    }

    pub fn is_bare(&self) -> bool {
        self.info.is_bare
    }

    /// Git command runner rooted at the main worktree (or the bare git dir).
    pub fn cmd(&self) -> GitCmd {
        if self.info.is_bare {
            GitCmd::new(&self.info.git_dir)
        } else {
            GitCmd::new(&self.info.root_path)
        }
    }

    /// List branches, tags and remote refs with full ref names.
    pub fn list_refs(&self) -> Result<Vec<RefEntry>> {
        let out = self
            .cmd()
            .run_checked(&["for-each-ref", FOR_EACH_REF_FORMAT])?;
        parse_refs_output(&out.stdout)
    }

    /// List all non-bare worktrees with fresh HEAD/index/working state.
    pub fn list_worktrees(&self) -> Result<Vec<WorktreeInfo>> {
        let out = self
            .cmd()
            .run_checked(&["worktree", "list", "--porcelain"])?;
        let text = String::from_utf8_lossy(&out.stdout);
        let blocks = parse_worktree_list(&text)?;

        let mut worktrees = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            if block.bare {
                continue;
            }
            let abs_path = absolutize(Path::new(&block.path));
            let is_main = index == 0;
            let git_dir = resolve_git_dir(
                &abs_path,
                is_main,
                &self.info.git_dir,
                &self.info.common_dir,
            );

            // Prefer the worktree's own status output. Only missing/prunable
            // worktrees (or a removal race where the directory vanished
            // mid-scan) fall back to porcelain metadata; a live worktree whose
            // status cannot be read must surface the error rather than look
            // clean.
            let status = if abs_path.is_dir() {
                match fetch_worktree_status(&abs_path) {
                    Ok(status) => Some(status),
                    Err(err) => {
                        if block.prunable || !abs_path.is_dir() {
                            None
                        } else {
                            return Err(err);
                        }
                    }
                }
            } else {
                None
            };
            let (head, index_state, working_state) = match status {
                Some((head, index_state, working_state)) => (head, index_state, working_state),
                None => (
                    head_from_porcelain(block)?,
                    IndexState::default(),
                    WorkingState::default(),
                ),
            };
            let branch_checked_out = head.branch_name().map(str::to_string);

            worktrees.push(WorktreeInfo {
                id: worktree_id_for(&self.info.id, &abs_path),
                repo_id: self.info.id.clone(),
                path: abs_path,
                git_dir,
                is_main,
                locked: block.locked,
                prunable: block.prunable,
                head,
                index_state,
                working_state,
                branch_checked_out,
            });
        }
        Ok(worktrees)
    }

    /// Full repository snapshot: repository metadata, refs and worktrees.
    pub fn scan(&self) -> Result<ScanResult> {
        let repository = self.refreshed_info()?;
        let refs = self.list_refs()?;
        let worktrees = self.list_worktrees()?;
        Ok(ScanResult {
            repository,
            refs,
            worktrees,
        })
    }

    /// Create a worktree and return its freshly scanned state.
    ///
    /// `spec.start_ref` is ignored for [`WorktreeBranch::Existing`] because the
    /// branch itself determines the starting commit.
    pub fn worktree_create(&self, path: &Path, spec: WorktreeCreateSpec) -> Result<WorktreeInfo> {
        // PLATFORM_COMPAT section 8: an unborn repository (no commits yet)
        // must not create worktrees. Re-read HEAD instead of trusting the
        // snapshot taken at open time.
        if head_is_unborn(&self.cmd())? {
            return Err(BasakaError::UnbornRepository);
        }

        let abs_path = absolutize(path);
        if abs_path.exists() {
            if !abs_path.is_dir() {
                return Err(BasakaError::WorktreePathExists);
            }
            let mut entries = std::fs::read_dir(&abs_path)?;
            if entries.next().is_some() {
                return Err(BasakaError::WorktreePathExists);
            }
        }

        let worktrees = self.list_worktrees()?;
        let requested_branch = match &spec.branch {
            WorktreeBranch::New(name) | WorktreeBranch::Existing(name) => {
                Some(normalize_branch_ref(name))
            }
            WorktreeBranch::Detached => None,
        };
        if let Some(full_ref) = &requested_branch {
            if worktrees
                .iter()
                .any(|wt| wt.branch_checked_out.as_deref() == Some(full_ref.as_str()))
            {
                return Err(BasakaError::BranchCheckedOut);
            }
        }

        let path_arg = path_to_arg(&abs_path)?;
        let cmd = self.cmd();
        match &spec.branch {
            WorktreeBranch::New(name) => {
                let mut args: Vec<String> = vec![
                    "worktree".into(),
                    "add".into(),
                    "-b".into(),
                    short_branch_name(name).into(),
                    path_arg,
                ];
                if let Some(start_ref) = &spec.start_ref {
                    args.push(start_ref.clone());
                }
                run_args(&cmd, &args)?;
            }
            WorktreeBranch::Existing(name) => {
                let short = short_branch_name(name);
                cmd.run_checked(&["worktree", "add", path_arg.as_str(), short])?;
            }
            WorktreeBranch::Detached => {
                let mut args: Vec<String> =
                    vec!["worktree".into(), "add".into(), "--detach".into(), path_arg];
                if let Some(start_ref) = &spec.start_ref {
                    args.push(start_ref.clone());
                }
                run_args(&cmd, &args)?;
            }
        }

        let refreshed = self.list_worktrees()?;
        refreshed
            .into_iter()
            .find(|wt| same_path(&wt.path, &abs_path))
            .ok_or_else(|| {
                BasakaError::Internal(format!(
                    "created worktree not found after rescan: {}",
                    abs_path.display()
                ))
            })
    }

    /// Remove a worktree. Never deletes the associated branch.
    pub fn worktree_remove(&self, worktree_path: &Path, force: bool) -> Result<()> {
        let abs_path = absolutize(worktree_path);
        let path_arg = path_to_arg(&abs_path)?;
        let mut args: Vec<String> = vec!["worktree".into(), "remove".into()];
        if force {
            args.push("--force".into());
        }
        args.push(path_arg);
        run_args(&self.cmd(), &args)
    }

    fn refreshed_info(&self) -> Result<RepositoryInfo> {
        let mut info = self.info.clone();
        info.is_unborn = head_is_unborn(&self.cmd())?;
        Ok(info)
    }
}

/// Open the repository containing `path`.
///
/// `path` may be a worktree root, a linked worktree, a subdirectory of a
/// working tree, or a bare repository directory.
pub fn open(path: impl AsRef<Path>) -> Result<GitRepo> {
    let input = absolutize(path.as_ref());
    if !input.is_dir() {
        return Err(BasakaError::NotARepo);
    }
    let cmd = GitCmd::new(&input);

    let rp = cmd.run(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
        "--git-dir",
        "--is-bare-repository",
    ])?;
    if rp.code != 0 {
        return Err(BasakaError::NotARepo);
    }
    let text = rp.stdout_lossy();
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let common_dir_raw = lines.next().ok_or(BasakaError::NotARepo)?;
    let git_dir_raw = lines.next().ok_or(BasakaError::NotARepo)?;
    let bare_raw = lines
        .next()
        .ok_or_else(|| BasakaError::Internal("rev-parse output incomplete".into()))?;
    let is_bare = match bare_raw {
        "true" => true,
        "false" => false,
        other => {
            return Err(BasakaError::Internal(format!(
                "unexpected is-bare-repository value: {other}"
            )))
        }
    };

    let common_dir = absolutize(Path::new(common_dir_raw));
    let git_dir = absolutize(Path::new(git_dir_raw));
    let root_path = if is_bare {
        PathBuf::new()
    } else {
        let top = cmd.run(&["rev-parse", "--show-toplevel"])?;
        if top.code != 0 {
            return Err(BasakaError::NotARepo);
        }
        let raw = top.stdout_lossy();
        let line = raw
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .ok_or_else(|| BasakaError::Internal("rev-parse --show-toplevel was empty".into()))?;
        absolutize(Path::new(line))
    };

    let version_out = cmd.run_checked(&["--version"])?;
    let version_text = version_out.stdout_lossy();
    let (major, minor, patch) =
        parse_git_version(&version_text).ok_or(BasakaError::UnsupportedGitVersion)?;
    if (major, minor) < MIN_GIT_VERSION {
        return Err(BasakaError::UnsupportedGitVersion);
    }
    let git_version = format!("{major}.{minor}.{patch}");
    let is_unborn = head_is_unborn(&cmd)?;

    Ok(GitRepo {
        info: RepositoryInfo {
            id: repo_id_for(&common_dir),
            root_path,
            git_dir,
            common_dir,
            is_bare,
            is_unborn,
            git_version,
        },
    })
}

fn head_is_unborn(cmd: &GitCmd) -> Result<bool> {
    let out = cmd.run(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
    Ok(out.code != 0)
}

/// Parse `git --version` output into `(major, minor, patch)`.
///
/// Accepts platform suffixes such as `2.55.0.windows.5`.
pub(crate) fn parse_git_version(output: &str) -> Option<(u32, u32, u32)> {
    let rest = output.trim().strip_prefix("git version ")?;
    let token = rest.split_whitespace().next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

fn head_from_porcelain(block: &PorcelainWorktree) -> Result<HeadState> {
    let oid = block.head_oid.clone().unwrap_or_default();
    if block.detached {
        return Ok(HeadState::Detached { oid });
    }
    match &block.branch {
        Some(ref_name) if oid.is_empty() || is_zero_oid(&oid) => Ok(HeadState::Unborn {
            ref_name: ref_name.clone(),
        }),
        Some(ref_name) => Ok(HeadState::Branch {
            ref_name: ref_name.clone(),
            oid,
        }),
        None => Err(BasakaError::Internal(format!(
            "worktree list entry has no HEAD info: {}",
            block.path
        ))),
    }
}

fn resolve_git_dir(
    worktree_path: &Path,
    is_main: bool,
    repo_git_dir: &Path,
    common_dir: &Path,
) -> PathBuf {
    let dot_git = worktree_path.join(".git");
    if dot_git.is_dir() {
        return absolutize(&dot_git);
    }
    if dot_git.is_file() {
        if let Ok(content) = std::fs::read_to_string(&dot_git) {
            if let Some(raw_gitdir) = content
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("gitdir:"))
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                let raw = Path::new(raw_gitdir);
                let joined = if raw.is_absolute() {
                    raw.to_path_buf()
                } else {
                    worktree_path.join(raw)
                };
                return absolutize(&joined);
            }
        }
    }
    if is_main {
        return repo_git_dir.to_path_buf();
    }
    let name = worktree_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    common_dir.join("worktrees").join(name)
}

fn normalize_branch_ref(name: &str) -> String {
    if name.starts_with(BRANCH_REF_PREFIX) {
        name.to_string()
    } else {
        format!("{BRANCH_REF_PREFIX}{name}")
    }
}

fn short_branch_name(name: &str) -> &str {
    name.strip_prefix(BRANCH_REF_PREFIX).unwrap_or(name)
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn run_args(cmd: &GitCmd, args: &[String]) -> Result<()> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    cmd.run_checked(&refs)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_platform_git_versions() {
        assert_eq!(
            parse_git_version("git version 2.55.0.windows.5\n"),
            Some((2, 55, 0))
        );
        assert_eq!(parse_git_version("git version 2.38.1\n"), Some((2, 38, 1)));
        assert_eq!(parse_git_version("git version 2.38\n"), Some((2, 38, 0)));
        assert_eq!(parse_git_version("not git"), None);
    }

    #[test]
    fn branch_name_helpers() {
        assert_eq!(normalize_branch_ref("feat"), "refs/heads/feat");
        assert_eq!(normalize_branch_ref("refs/heads/feat"), "refs/heads/feat");
        assert_eq!(short_branch_name("refs/heads/feat"), "feat");
        assert_eq!(short_branch_name("feat"), "feat");
    }
}
