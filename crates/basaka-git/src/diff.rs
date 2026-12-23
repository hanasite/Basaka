//! Unified patch parsing and diff queries for commits, worktrees and branches.
//!
//! Patch output is produced by `git diff --no-color --no-ext-diff
//! --no-textconv -M` with `core.quotepath=false` so non-ASCII paths stay raw.

use std::io::Read;
use std::path::Path;

use basaka_core::{BasakaError, Result};
use serde::{Deserialize, Serialize};

use crate::cmd::GitCmd;
use crate::graph::resolve_commit;
use crate::repo::GitRepo;

/// Maximum size of an untracked file rendered as a text diff. Larger files
/// are reported as binary/too-large without reading their contents.
pub const UNTRACKED_MAX_BYTES: u64 = 1024 * 1024;
/// Leading bytes inspected by the binary heuristic (matching git).
const BINARY_PROBE_BYTES: usize = 8000;

/// Which changes of a worktree to diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffScope {
    /// Index vs HEAD (`git diff --cached`).
    Staged,
    /// Working tree vs index (`git diff`).
    Unstaged,
    /// Working tree vs HEAD including untracked files.
    All,
}

/// Kind of one line inside a hunk. Serialized as `ctx`, `add`, `del` per
/// GIT_ENGINE_SPEC section 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    #[serde(rename = "ctx")]
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

/// One hunk. `header` is the full `@@ -a,b +c,d @@ ...` line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

/// One changed file. Binary files set `binary` and carry no hunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FileDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

impl GitRepo {
    /// Diff one commit against its first parent (or the empty tree for a root
    /// commit). Merge commits are diffed against their first parent only.
    pub fn diff_commit(&self, oid: &str) -> Result<Vec<FileDiff>> {
        let cmd = self.cmd();
        let commit = resolve_commit(&cmd, oid)?;
        let parent = cmd.run(&["rev-parse", "--verify", "--quiet", &format!("{commit}^")])?;
        let base = if parent.code == 0 {
            let text = String::from_utf8_lossy(&parent.stdout).trim().to_string();
            if text.is_empty() {
                empty_tree_oid(&cmd)?
            } else {
                text
            }
        } else {
            empty_tree_oid(&cmd)?
        };
        let mut args = diff_args();
        args.push(base);
        args.push(commit);
        run_patch(&cmd, &args)
    }
}

/// Diff the working tree at `path`.
///
/// Untracked files (respecting `.gitignore`) are rendered as new-file diffs
/// for [`DiffScope::All`] only; `Staged` and `Unstaged` mirror `git diff
/// --cached` and `git diff`.
pub fn diff_worktree(path: &Path, scope: DiffScope) -> Result<Vec<FileDiff>> {
    let cmd = GitCmd::new(path);
    let mut args = diff_args();
    match scope {
        DiffScope::Staged => args.push("--cached".into()),
        DiffScope::Unstaged => {}
        DiffScope::All => {
            let head = cmd.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
            let base = if head.code == 0 {
                let text = String::from_utf8_lossy(&head.stdout).trim().to_string();
                if text.is_empty() {
                    empty_tree_oid(&cmd)?
                } else {
                    text
                }
            } else {
                empty_tree_oid(&cmd)?
            };
            args.push(base);
        }
    }
    let mut diffs = run_patch(&cmd, &args)?;
    if scope == DiffScope::All {
        append_untracked(&cmd, path, &mut diffs)?;
    }
    Ok(diffs)
}

/// Diff `base...branch` (three-dot, merge-base semantics).
pub fn diff_branch(worktree_path: &Path, base: &str, branch: &str) -> Result<Vec<FileDiff>> {
    if base.is_empty() || branch.is_empty() || base.starts_with('-') || branch.starts_with('-') {
        return Err(BasakaError::Internal(
            "invalid diff_branch revision argument".into(),
        ));
    }
    let cmd = GitCmd::new(worktree_path);
    let mut args = diff_args();
    args.push(format!("{base}...{branch}"));
    run_patch(&cmd, &args)
}

/// Parse unified patch output into per-file diffs.
///
/// Handles modify/add/delete, rename/copy headers, quoted paths, binary
/// markers (`Binary files ... differ` and `GIT binary patch`), and the
/// `\ No newline at end of file` marker (left out of `lines`).
///
/// [pending verification] line content keeps any trailing `\r`; git emits LF
/// line endings regardless of `core.eol`, but CRLF file content keeps its
/// `\r`.
pub fn parse_patch(stdout: &[u8]) -> Result<Vec<FileDiff>> {
    let lines: Vec<&[u8]> = stdout.split(|&b| b == b'\n').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = trim_cr(lines[i]);
        if !line.starts_with(b"diff --git ") {
            i += 1;
            continue;
        }
        let (hdr_old, hdr_new) = parse_diff_git_paths(line);
        let mut file = FileDiff {
            path: hdr_new
                .clone()
                .or_else(|| hdr_old.clone())
                .unwrap_or_default(),
            old_path: match (&hdr_old, &hdr_new) {
                (Some(old), Some(new)) if old != new => Some(old.clone()),
                _ => None,
            },
            binary: false,
            hunks: Vec::new(),
        };
        let mut old_header: Option<String> = None;
        i += 1;
        while i < lines.len() {
            let line = trim_cr(lines[i]);
            if line.starts_with(b"diff --git ") {
                break;
            }
            if line.starts_with(b"rename from ") {
                file.old_path = Some(unquote_path(&line[b"rename from ".len()..]));
                i += 1;
                continue;
            }
            if line.starts_with(b"copy from ") {
                file.old_path = Some(unquote_path(&line[b"copy from ".len()..]));
                i += 1;
                continue;
            }
            if line.starts_with(b"rename to ") {
                file.path = unquote_path(&line[b"rename to ".len()..]);
                i += 1;
                continue;
            }
            if line.starts_with(b"copy to ") {
                file.path = unquote_path(&line[b"copy to ".len()..]);
                i += 1;
                continue;
            }
            if line.starts_with(b"--- ") {
                // git appends a tab after paths containing spaces; a real tab
                // in a path is C-quoted by git, so an unquoted trailing tab is
                // always that disambiguating suffix.
                let raw = trim_trailing_tab(&line[4..]);
                old_header = if raw == b"/dev/null" {
                    None
                } else {
                    Some(strip_path_prefix(raw, b"a/"))
                };
                i += 1;
                continue;
            }
            if line.starts_with(b"+++ ") {
                let raw = trim_trailing_tab(&line[4..]);
                if raw != b"/dev/null" {
                    let new_path = strip_path_prefix(raw, b"b/");
                    if let Some(old_path) = old_header.clone() {
                        if old_path != new_path {
                            file.old_path = Some(old_path);
                        }
                    }
                    file.path = new_path;
                }
                i += 1;
                continue;
            }
            if line.starts_with(b"@@ ") {
                let (hunk, next) = parse_hunk(&lines, i)?;
                file.hunks.push(hunk);
                i = next;
                continue;
            }
            if line.starts_with(b"Binary files ") && line.ends_with(b" differ") {
                file.binary = true;
                i += 1;
                continue;
            }
            if line == b"GIT binary patch" {
                file.binary = true;
                i += 1;
                while i < lines.len() && !lines[i].starts_with(b"diff --git ") {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        if file.binary {
            file.hunks.clear();
        }
        files.push(file);
    }
    Ok(files)
}

fn diff_args() -> Vec<String> {
    vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "diff".into(),
        "--no-color".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "-M".into(),
    ]
}

fn run_patch(cmd: &GitCmd, args: &[String]) -> Result<Vec<FileDiff>> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = cmd.run_checked(&refs)?;
    parse_patch(&out.stdout)
}

/// Hash of the empty tree in this repository's object format.
///
/// `GitCmd` runs git with stdin closed, so `--stdin` hashes zero bytes.
/// [pending verification] works for SHA-256 repositories without hardcoding
/// the oid.
fn empty_tree_oid(cmd: &GitCmd) -> Result<String> {
    let out = cmd.run_checked(&["hash-object", "-t", "tree", "--stdin"])?;
    crate::graph::single_line(&out.stdout, "hash-object empty tree")
}

fn append_untracked(cmd: &GitCmd, worktree_path: &Path, diffs: &mut Vec<FileDiff>) -> Result<()> {
    let out = cmd.run_checked(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    for raw in out.stdout.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(raw).into_owned();
        let full = worktree_path.join(&rel);
        let mut file = match std::fs::File::open(&full) {
            Ok(file) => file,
            // A dangling symlink or a file removed between listing and read.
            Err(_) => continue,
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        // Size gate first: never load oversized or non-regular files.
        if !metadata.is_file() || metadata.len() > UNTRACKED_MAX_BYTES {
            diffs.push(binary_untracked_diff(rel));
            continue;
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        if (&mut file)
            .take(UNTRACKED_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            continue;
        }
        // Catch a file that grew past the cap after the metadata check.
        if bytes.len() as u64 > UNTRACKED_MAX_BYTES {
            diffs.push(binary_untracked_diff(rel));
            continue;
        }
        diffs.push(untracked_file_diff(rel, &bytes));
    }
    Ok(())
}

fn binary_untracked_diff(rel: String) -> FileDiff {
    FileDiff {
        path: rel,
        old_path: None,
        binary: true,
        hunks: Vec::new(),
    }
}

fn untracked_file_diff(rel: String, bytes: &[u8]) -> FileDiff {
    if looks_binary(bytes) {
        return binary_untracked_diff(rel);
    }
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let count = lines.len() as u32;
    let hunks = if count == 0 {
        Vec::new()
    } else {
        vec![Hunk {
            header: format!("@@ -0,0 +1,{count} @@"),
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: count,
            lines: lines
                .iter()
                .enumerate()
                .map(|(idx, line)| DiffLine {
                    kind: DiffLineKind::Add,
                    old_no: None,
                    new_no: Some(idx as u32 + 1),
                    text: (*line).to_string(),
                })
                .collect(),
        }]
    };
    FileDiff {
        path: rel,
        old_path: None,
        binary: false,
        hunks,
    }
}

/// Git's binary heuristic: a NUL byte in the first 8000 bytes.
fn looks_binary(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(BINARY_PROBE_BYTES)];
    head.contains(&0)
}

fn parse_hunk(lines: &[&[u8]], start: usize) -> Result<(Hunk, usize)> {
    let header_line = trim_cr(lines[start]);
    let header = String::from_utf8_lossy(header_line).into_owned();
    let (old_start, old_lines, new_start, new_lines) = parse_hunk_header(header_line)?;

    let mut old_seen = 0u32;
    let mut new_seen = 0u32;
    let mut old_no = old_start;
    let mut new_no = new_start;
    let mut out = Vec::new();
    let mut i = start + 1;

    while i < lines.len() {
        if old_seen >= old_lines && new_seen >= new_lines {
            break;
        }
        let raw = lines[i];
        if raw.starts_with(b"diff --git ") || raw.starts_with(b"@@ ") {
            break;
        }
        match raw.first().copied() {
            Some(b' ') => {
                out.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                    text: String::from_utf8_lossy(&raw[1..]).into_owned(),
                });
                old_no += 1;
                new_no += 1;
                old_seen += 1;
                new_seen += 1;
            }
            Some(b'+') => {
                out.push(DiffLine {
                    kind: DiffLineKind::Add,
                    old_no: None,
                    new_no: Some(new_no),
                    text: String::from_utf8_lossy(&raw[1..]).into_owned(),
                });
                new_no += 1;
                new_seen += 1;
            }
            Some(b'-') => {
                out.push(DiffLine {
                    kind: DiffLineKind::Del,
                    old_no: Some(old_no),
                    new_no: None,
                    text: String::from_utf8_lossy(&raw[1..]).into_owned(),
                });
                old_no += 1;
                old_seen += 1;
            }
            // `\ No newline at end of file` belongs to the previous line.
            Some(b'\\') => {}
            // Tolerate a bare empty line as an empty context line.
            None => {
                out.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                    text: String::new(),
                });
                old_no += 1;
                new_no += 1;
                old_seen += 1;
                new_seen += 1;
            }
            _ => break,
        }
        i += 1;
    }

    Ok((
        Hunk {
            header,
            old_start,
            old_lines,
            new_start,
            new_lines,
            lines: out,
        },
        i,
    ))
}

fn parse_hunk_header(line: &[u8]) -> Result<(u32, u32, u32, u32)> {
    let text = std::str::from_utf8(line)
        .map_err(|_| BasakaError::Internal("hunk header is not UTF-8".into()))?;
    let rest = text
        .strip_prefix("@@ -")
        .ok_or_else(|| BasakaError::Internal(format!("malformed hunk header: {text}")))?;
    let end = rest
        .find(" @@")
        .ok_or_else(|| BasakaError::Internal(format!("malformed hunk header: {text}")))?;
    let parts: Vec<&str> = rest[..end].split_whitespace().collect();
    if parts.len() != 2 {
        return Err(BasakaError::Internal(format!(
            "malformed hunk header: {text}"
        )));
    }
    let (old_start, old_lines) = parse_range(parts[0])?;
    let new_part = parts[1]
        .strip_prefix('+')
        .ok_or_else(|| BasakaError::Internal(format!("malformed hunk header: {text}")))?;
    let (new_start, new_lines) = parse_range(new_part)?;
    Ok((old_start, old_lines, new_start, new_lines))
}

fn parse_range(text: &str) -> Result<(u32, u32)> {
    let (start, lines) = match text.split_once(',') {
        Some((start, lines)) => (start, lines),
        None => (text, "1"),
    };
    let start = start
        .parse::<u32>()
        .map_err(|_| BasakaError::Internal(format!("malformed hunk range: {text}")))?;
    let lines = lines
        .parse::<u32>()
        .map_err(|_| BasakaError::Internal(format!("malformed hunk range: {text}")))?;
    Ok((start, lines))
}

fn trim_cr(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

fn trim_trailing_tab(raw: &[u8]) -> &[u8] {
    match raw.last() {
        Some(b'\t') => &raw[..raw.len() - 1],
        _ => raw,
    }
}

fn strip_prefix_owned(path: &str, prefix: &str) -> String {
    path.strip_prefix(prefix).unwrap_or(path).to_string()
}

fn strip_path_prefix(raw: &[u8], prefix: &[u8]) -> String {
    let unquoted = unquote_path(raw);
    let bytes = unquoted.as_bytes();
    if bytes.starts_with(prefix) {
        String::from_utf8_lossy(&bytes[prefix.len()..]).into_owned()
    } else {
        unquoted
    }
}

fn parse_diff_git_paths(line: &[u8]) -> (Option<String>, Option<String>) {
    let rest = &line[b"diff --git ".len()..];
    if rest.first() == Some(&b'"') {
        let mut tokens = Vec::new();
        let mut pos = 0;
        while pos < rest.len() && tokens.len() < 2 {
            while pos < rest.len() && rest[pos] == b' ' {
                pos += 1;
            }
            if pos >= rest.len() {
                break;
            }
            if rest[pos] == b'"' {
                let end = find_closing_quote(rest, pos);
                tokens.push(unquote_path(&rest[pos..end]));
                pos = end;
            } else {
                let start = pos;
                while pos < rest.len() && rest[pos] != b' ' {
                    pos += 1;
                }
                tokens.push(String::from_utf8_lossy(&rest[start..pos]).into_owned());
            }
        }
        let old = tokens.first().map(|p| strip_prefix_owned(p, "a/"));
        let new = tokens.get(1).map(|p| strip_prefix_owned(p, "b/"));
        return (old, new);
    }

    if !rest.starts_with(b"a/") {
        return (None, None);
    }
    let mut search = 0;
    while let Some(pos) = find_sub(rest, b" b/", search) {
        let left = &rest[2..pos];
        let right = &rest[pos + 3..];
        if left == right {
            return (Some(unquote_path(left)), Some(unquote_path(right)));
        }
        search = pos + 1;
    }
    if let Some(pos) = find_sub(rest, b" b/", 0) {
        let left = &rest[2..pos];
        let right = &rest[pos + 3..];
        return (Some(unquote_path(left)), Some(unquote_path(right)));
    }
    (None, None)
}

/// Index just past the closing quote that ends the quoted token starting at
/// `start` (inclusive of the closing quote).
fn find_closing_quote(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn find_sub(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&idx| &haystack[idx..idx + needle.len()] == needle)
}

/// Decode a git C-style quoted path (`"a/foo\tbar"`); unquoted paths pass
/// through lossily as UTF-8.
pub(crate) fn unquote_path(raw: &[u8]) -> String {
    let raw = trim_cr(raw);
    if raw.len() >= 2 && raw[0] == b'"' && raw[raw.len() - 1] == b'"' {
        let inner = &raw[1..raw.len() - 1];
        let mut out = Vec::with_capacity(inner.len());
        let mut i = 0;
        while i < inner.len() {
            let byte = inner[i];
            if byte == b'\\' && i + 1 < inner.len() {
                let next = inner[i + 1];
                match next {
                    b'a' => {
                        out.push(0x07);
                        i += 2;
                    }
                    b'b' => {
                        out.push(0x08);
                        i += 2;
                    }
                    b'f' => {
                        out.push(0x0c);
                        i += 2;
                    }
                    b'n' => {
                        out.push(b'\n');
                        i += 2;
                    }
                    b'r' => {
                        out.push(b'\r');
                        i += 2;
                    }
                    b't' => {
                        out.push(b'\t');
                        i += 2;
                    }
                    b'v' => {
                        out.push(0x0b);
                        i += 2;
                    }
                    b'\\' => {
                        out.push(b'\\');
                        i += 2;
                    }
                    b'"' => {
                        out.push(b'"');
                        i += 2;
                    }
                    b'0'..=b'7' => {
                        let mut value = 0u32;
                        let mut j = i + 1;
                        let mut digits = 0;
                        while j < inner.len() && digits < 3 && (b'0'..=b'7').contains(&inner[j]) {
                            value = value * 8 + u32::from(inner[j] - b'0');
                            j += 1;
                            digits += 1;
                        }
                        out.push((value & 0xff) as u8);
                        i = j;
                    }
                    other => {
                        out.push(other);
                        i += 2;
                    }
                }
            } else {
                out.push(byte);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unquoted_and_quoted_paths() {
        assert_eq!(
            parse_diff_git_paths(b"diff --git a/sp ace.txt b/sp ace.txt"),
            (Some("sp ace.txt".into()), Some("sp ace.txt".into()))
        );
        assert_eq!(
            parse_diff_git_paths(b"diff --git \"a/tab\\there\" \"b/tab\\there\""),
            (Some("tab\there".into()), Some("tab\there".into()))
        );
    }

    #[test]
    fn unquotes_octal_and_escapes() {
        assert_eq!(unquote_path(b"\"a/\\303\\274.txt\""), "a/\u{fc}.txt");
        assert_eq!(unquote_path(b"plain/path.txt"), "plain/path.txt");
    }

    #[test]
    fn parses_hunk_header_ranges() {
        assert_eq!(parse_hunk_header(b"@@ -1 +1 @@").unwrap(), (1, 1, 1, 1));
        assert_eq!(
            parse_hunk_header(b"@@ -0,0 +1,3 @@ fn x").unwrap(),
            (0, 0, 1, 3)
        );
        assert_eq!(
            parse_hunk_header(b"@@ -12,3 +14,4 @@").unwrap(),
            (12, 3, 14, 4)
        );
        assert!(parse_hunk_header(b"@@ bad @@").is_err());
    }

    #[test]
    fn binary_marker_sets_flag_without_hunks() {
        let patch = b"diff --git a/img.png b/img.png\n\
new file mode 100644\n\
index 0000000..1234567\n\
Binary files /dev/null and b/img.png differ\n";
        let files = parse_patch(patch).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].binary);
        assert_eq!(files[0].path, "img.png");
        assert!(files[0].hunks.is_empty());
    }
}
