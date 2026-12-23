//! Deterministic 64-bit FNV-1a hashing for stable repository and worktree ids.

use std::path::Path;

use basaka_core::ids::{RepoId, WorktreeId};

use crate::pathutil::absolutize;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a, 64-bit.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Normalized absolute path string used as hash input: forward slashes, and
/// lowercase on Windows (case-insensitive filesystem).
pub(crate) fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Repository id: `r_` + first 16 hex digits of FNV-1a over the canonical
/// common dir path.
pub fn repo_id_for(common_dir: &Path) -> RepoId {
    let normalized = absolutize(common_dir);
    format!("r_{:016x}", fnv1a_64(path_key(&normalized).as_bytes()))
}

/// Worktree id: `w_` + 16 hex digits of FNV-1a over `repo_id` and the
/// normalized absolute worktree path.
pub fn worktree_id_for(repo_id: &str, path: &Path) -> WorktreeId {
    let normalized = absolutize(path);
    let input = format!("{}\0{}", repo_id, path_key(&normalized));
    format!("w_{:016x}", fnv1a_64(input.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_matches_reference_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn path_key_normalizes_separators() {
        assert_eq!(
            path_key(Path::new("C:\\a\\b")),
            path_key(Path::new("C:/a/b"))
        );
    }

    #[test]
    fn ids_are_deterministic_and_prefixed() {
        let dir = std::env::temp_dir();
        let a = repo_id_for(&dir);
        let b = repo_id_for(&dir);
        assert_eq!(a, b);
        assert!(a.starts_with("r_"));
        assert_eq!(a.len(), 18);

        let w1 = worktree_id_for(&a, &dir);
        let w2 = worktree_id_for(&a, &dir.join("."));
        assert_eq!(w1, w2);
        assert!(w1.starts_with("w_"));
        assert_eq!(w1.len(), 18);
        assert_ne!(w1, worktree_id_for(&a, &dir.join("other")));
        assert_ne!(w1, worktree_id_for("r_other", &dir));
    }
}
