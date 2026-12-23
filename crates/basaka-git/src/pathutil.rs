//! Path normalization helpers shared by the git engine.

use std::path::{Path, PathBuf};

use basaka_core::{BasakaError, Result};

/// Make `path` absolute and canonical when it exists, without the Windows
/// verbatim (`\\?\`) prefix. Non-existent leaf paths canonicalize their parent.
pub(crate) fn absolutize(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };

    if let Ok(canonical) = std::fs::canonicalize(&abs) {
        return strip_verbatim(canonical);
    }
    if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
        if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
            return strip_verbatim(canonical_parent).join(name);
        }
    }
    abs
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

pub(crate) fn is_zero_oid(oid: &str) -> bool {
    !oid.is_empty() && oid.bytes().all(|b| b == b'0')
}

/// Render a path as a git command argument. Windows paths are passed with
/// forward slashes because git accepts them unambiguously.
pub(crate) fn path_to_arg(path: &Path) -> Result<String> {
    let text = path.to_str().ok_or_else(|| {
        BasakaError::Internal(format!("path is not valid UTF-8: {}", path.display()))
    })?;
    #[cfg(windows)]
    {
        Ok(text.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        Ok(text.to_string())
    }
}
