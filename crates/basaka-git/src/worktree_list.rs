//! `git worktree list --porcelain` parsing.

use basaka_core::{BasakaError, Result};

/// One block of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PorcelainWorktree {
    pub path: String,
    pub head_oid: Option<String>,
    /// Full branch ref name, e.g. `refs/heads/main`.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// Parse `git worktree list --porcelain`.
///
/// Blocks are separated by blank lines. Unknown attribute lines are ignored
/// for forward compatibility.
///
/// [pending verification] porcelain attribute names are verified against git
/// 2.55.0; older 2.38+ versions are assumed compatible.
pub fn parse_worktree_list(output: &str) -> Result<Vec<PorcelainWorktree>> {
    let mut result = Vec::new();
    let mut current: Option<PorcelainWorktree> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(block) = current.take() {
                result.push(block);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(block) = current.take() {
                result.push(block);
            }
            current = Some(PorcelainWorktree {
                path: path.to_string(),
                head_oid: None,
                branch: None,
                detached: false,
                bare: false,
                locked: false,
                prunable: false,
            });
            continue;
        }
        let block = current.as_mut().ok_or_else(|| {
            BasakaError::Internal(format!("worktree list output line outside a block: {line}"))
        })?;
        if let Some(rest) = line.strip_prefix("HEAD ") {
            block.head_oid = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("branch ") {
            block.branch = Some(rest.trim().to_string());
        } else if line == "detached" {
            block.detached = true;
        } else if line == "bare" {
            block.bare = true;
        } else if line == "locked" || line.starts_with("locked ") {
            block.locked = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            block.prunable = true;
        }
    }
    if let Some(block) = current.take() {
        result.push(block);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_main_and_linked_blocks() {
        let text = "worktree /tmp/repo\nHEAD aaaa\nbranch refs/heads/main\n\n\
worktree /tmp/wt\nHEAD bbbb\ndetached\nlocked reason here\nprunable gone\n";
        let blocks = parse_worktree_list(text).unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].path, "/tmp/repo");
        assert_eq!(blocks[0].branch.as_deref(), Some("refs/heads/main"));
        assert!(!blocks[0].detached && !blocks[0].locked && !blocks[0].prunable);
        assert_eq!(blocks[1].head_oid.as_deref(), Some("bbbb"));
        assert!(blocks[1].detached);
        assert!(blocks[1].locked);
        assert!(blocks[1].prunable);
    }

    #[test]
    fn parses_bare_block() {
        let blocks = parse_worktree_list("worktree /tmp/b.git\nbare\n").unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].bare);
        assert_eq!(blocks[0].branch, None);
    }

    #[test]
    fn rejects_orphan_line() {
        assert!(parse_worktree_list("HEAD aaaa\n").is_err());
    }
}
