//! `git for-each-ref` output parsing.

use basaka_core::git::{RefEntry, RefKind};
use basaka_core::{BasakaError, Result};

/// Format argument passed to `git for-each-ref`.
pub const FOR_EACH_REF_FORMAT: &str =
    "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(symref)";

/// Parse the output of `git for-each-ref --format=<FOR_EACH_REF_FORMAT>`.
///
/// Only `refs/heads/*`, `refs/tags/*` and `refs/remotes/*` are classified.
/// Symbolic refs (e.g. `refs/remotes/origin/HEAD`) and refs in other
/// namespaces (e.g. `refs/stash`, `refs/notes/*`) are skipped.
/// `peeled_oid` is set only when `%(*objectname)` is non-empty (annotated tags).
///
/// [pending verification] `%(*objectname)` peels nested tags fully to the
/// final target; confirmed against git 2.55.0 only.
pub fn parse_refs_output(stdout: &[u8]) -> Result<Vec<RefEntry>> {
    let mut refs = Vec::new();
    for raw_line in stdout.split(|&b| b == b'\n') {
        let line = match raw_line.last() {
            Some(b'\r') => &raw_line[..raw_line.len() - 1],
            _ => raw_line,
        };
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split(|&b| b == 0);
        let name = fields.next().ok_or_else(|| malformed("missing refname"))?;
        let oid = fields
            .next()
            .ok_or_else(|| malformed("missing objectname"))?;
        let _object_type = fields
            .next()
            .ok_or_else(|| malformed("missing objecttype"))?;
        let peeled = fields
            .next()
            .ok_or_else(|| malformed("missing peeled oid"))?;
        let symref = fields.next().ok_or_else(|| malformed("missing symref"))?;
        if fields.next().is_some() {
            return Err(malformed("too many fields"));
        }
        if !symref.is_empty() {
            continue;
        }
        let name = String::from_utf8_lossy(name).into_owned();
        let kind = if name.starts_with("refs/heads/") {
            RefKind::Branch
        } else if name.starts_with("refs/tags/") {
            RefKind::Tag
        } else if name.starts_with("refs/remotes/") {
            RefKind::Remote
        } else {
            continue;
        };
        let target_oid = String::from_utf8_lossy(oid).into_owned();
        let peeled_oid = if peeled.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(peeled).into_owned())
        };
        refs.push(RefEntry {
            name,
            kind,
            target_oid,
            peeled_oid,
        });
    }
    Ok(refs)
}

fn malformed(msg: &str) -> BasakaError {
    BasakaError::Internal(format!("for-each-ref output: {msg}"))
}
