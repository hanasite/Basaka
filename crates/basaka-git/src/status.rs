//! `git status --porcelain=v2 -z --branch` parsing.

use std::path::Path;

use basaka_core::worktree::{HeadState, IndexState, WorkingState};
use basaka_core::{BasakaError, Result};

use crate::cmd::GitCmd;

/// Read HEAD, index summary and working tree summary for the worktree at `path`.
///
/// Equivalent to `git -C <path> status --porcelain=v2 -z --branch`.
pub fn fetch_worktree_status(path: &Path) -> Result<(HeadState, IndexState, WorkingState)> {
    let out = GitCmd::new(path).run_checked(&["status", "--porcelain=v2", "-z", "--branch"])?;
    parse_status_output(&out.stdout)
}

/// Parse NUL-delimited `git status --porcelain=v2 -z --branch` output.
///
/// Counting rules:
/// - `1`/`2` records: `X != '.'` counts as staged, `Y != '.'` counts as unstaged.
/// - `u` records: counted once as conflicted (never as staged/unstaged).
/// - `?` records: counted as untracked.
/// - `dirty` is true if any of the four counts is non-zero.
///
/// [pending verification] porcelain v2 status code semantics are verified
/// against git 2.55.0; other git versions above the minimum are untested.
pub fn parse_status_output(stdout: &[u8]) -> Result<(HeadState, IndexState, WorkingState)> {
    let mut head_oid: Option<String> = None;
    let mut head_name: Option<String> = None;
    let mut staged: u32 = 0;
    let mut unstaged: u32 = 0;
    let mut untracked: u32 = 0;
    let mut conflicted: u32 = 0;

    let tokens: Vec<&[u8]> = stdout.split(|&b| b == 0).collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        if token.is_empty() {
            i += 1;
            continue;
        }
        match token[0] {
            b'#' => {
                let line = String::from_utf8_lossy(token);
                if let Some(value) = line.strip_prefix("# branch.oid ") {
                    head_oid = Some(value.trim().to_string());
                } else if let Some(value) = line.strip_prefix("# branch.head ") {
                    head_name = Some(value.trim().to_string());
                }
            }
            b'1' => {
                let (x, y) = xy_flags(token)?;
                if x != b'.' {
                    staged = staged.saturating_add(1);
                }
                if y != b'.' {
                    unstaged = unstaged.saturating_add(1);
                }
            }
            b'2' => {
                let (x, y) = xy_flags(token)?;
                if x != b'.' {
                    staged = staged.saturating_add(1);
                }
                if y != b'.' {
                    unstaged = unstaged.saturating_add(1);
                }
                // With -z a rename/copy record is followed by the original
                // path as its own NUL-terminated token.
                i += 1;
            }
            b'u' => conflicted = conflicted.saturating_add(1),
            b'?' => untracked = untracked.saturating_add(1),
            _ => {}
        }
        i += 1;
    }

    let head_oid = head_oid
        .ok_or_else(|| BasakaError::Internal("git status output missing branch.oid".into()))?;
    let head_name = head_name
        .ok_or_else(|| BasakaError::Internal("git status output missing branch.head".into()))?;
    let head = build_head(&head_oid, &head_name)?;

    let index_state = IndexState {
        staged_count: staged,
        conflicted_count: conflicted,
    };
    let working_state = WorkingState {
        unstaged_count: unstaged,
        untracked_count: untracked,
        dirty: staged > 0 || conflicted > 0 || unstaged > 0 || untracked > 0,
    };
    Ok((head, index_state, working_state))
}

fn xy_flags(token: &[u8]) -> Result<(u8, u8)> {
    if token.len() < 4 || token[1] != b' ' {
        return Err(BasakaError::Internal(
            "malformed git status porcelain v2 record".into(),
        ));
    }
    Ok((token[2], token[3]))
}

fn build_head(oid: &str, head_name: &str) -> Result<HeadState> {
    if head_name == "(detached)" {
        if oid == "(initial)" {
            return Err(BasakaError::Internal(
                "git status reported detached HEAD without a commit".into(),
            ));
        }
        Ok(HeadState::Detached {
            oid: oid.to_string(),
        })
    } else if oid == "(initial)" {
        Ok(HeadState::Unborn {
            ref_name: format!("refs/heads/{head_name}"),
        })
    } else {
        Ok(HeadState::Branch {
            ref_name: format!("refs/heads/{head_name}"),
            oid: oid.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_headers() {
        assert!(parse_status_output(b"").is_err());
        assert!(parse_status_output(b"# branch.oid abc\0").is_err());
        assert!(parse_status_output(b"# branch.head main\0").is_err());
    }

    #[test]
    fn parses_detached_and_initial_headers() {
        let (head, index, working) =
            parse_status_output(b"# branch.oid (initial)\0# branch.head main\0").unwrap();
        assert_eq!(
            head,
            HeadState::Unborn {
                ref_name: "refs/heads/main".into()
            }
        );
        assert_eq!(index, IndexState::default());
        assert!(!working.dirty);

        let (head, _, _) =
            parse_status_output(b"# branch.oid deadbeef\0# branch.head (detached)\0").unwrap();
        assert_eq!(
            head,
            HeadState::Detached {
                oid: "deadbeef".into()
            }
        );
    }

    #[test]
    fn skips_rename_source_token() {
        let out = b"# branch.oid aa\0# branch.head main\0\
2 R. N... 100644 100644 100644 aaaa aaaa R100 new.txt\0old.txt\0";
        let (_, index, working) = parse_status_output(out).unwrap();
        assert_eq!(index.staged_count, 1);
        assert_eq!(index.conflicted_count, 0);
        assert_eq!(working.unstaged_count, 0);
        assert_eq!(working.untracked_count, 0);
        assert!(working.dirty);
    }
}
