//! Commit graph reads: topo-ordered pages and incremental refreshes.
//!
//! `git rev-list --topo-order --parents --format=...` prints one
//! `commit <oid>` header line per commit followed by the formatted line.
//! Fields are NUL-separated inside that line; `%s` is single-line subject.

use std::collections::{HashMap, HashSet};

use basaka_core::git::{CommitInfo, RefEntry};
use basaka_core::{BasakaError, Result};

use crate::cmd::GitCmd;
use crate::repo::GitRepo;

/// Format argument for `git rev-list`.
const GRAPH_FORMAT: &str = "--format=%H%x00%P%x00%at%x00%ct%x00%s";

impl GitRepo {
    /// Default tips: every ref (annotated tags peeled to their commit) plus
    /// every worktree HEAD commit, deduplicated in first-seen order.
    ///
    /// [pending verification] rev-list peels annotated tags itself; we pass
    /// the peeled commit oid explicitly to keep tag objects out of the argv.
    pub fn all_tips(&self) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        let mut tips = Vec::new();
        for entry in self.list_refs()? {
            let oid = entry.peeled_oid.unwrap_or(entry.target_oid);
            if !oid.is_empty() && seen.insert(oid.clone()) {
                tips.push(oid);
            }
        }
        for wt in self.list_worktrees()? {
            if let Some(oid) = wt.head.oid() {
                if !oid.is_empty() && seen.insert(oid.to_string()) {
                    tips.push(oid.to_string());
                }
            }
        }
        Ok(tips)
    }

    /// First page (or skip-offset page) of the DAG, newest/topo first.
    ///
    /// `tips` are revisions/oids; an empty tip list yields an empty page.
    pub fn graph_page(
        &self,
        tips: &[String],
        limit: usize,
        skip: usize,
    ) -> Result<Vec<CommitInfo>> {
        if limit == 0 || tips.is_empty() {
            return Ok(Vec::new());
        }
        let mut args: Vec<String> = vec![
            "rev-list".into(),
            "--topo-order".into(),
            "--parents".into(),
            GRAPH_FORMAT.into(),
            format!("--max-count={limit}"),
            format!("--skip={skip}"),
        ];
        push_tips(&mut args, tips)?;
        self.run_graph(&args)
    }

    /// Number of commits in `--topo-order` from `tips` up to and including
    /// `before_oid`, used as the `--skip` count for cursor pagination.
    ///
    /// Returns `None` when `before_oid` is not reachable from `tips`.
    /// [pending verification] this walks the prefix to locate the cursor;
    /// revisit with a parent-frontier cursor if large-repo paging cost matters.
    pub fn graph_skip_count(&self, tips: &[String], before_oid: &str) -> Result<Option<usize>> {
        if tips.is_empty() || !is_oid(before_oid) {
            return Ok(None);
        }
        let mut args: Vec<String> = vec!["rev-list".into(), "--topo-order".into()];
        push_tips(&mut args, tips)?;
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.cmd().run_checked(&refs)?;
        let mut count = 0usize;
        for raw in out.stdout.split(|&b| b == b'\n') {
            let line = match raw.last() {
                Some(b'\r') => &raw[..raw.len() - 1],
                _ => raw,
            };
            if line.is_empty() {
                continue;
            }
            count += 1;
            if line == before_oid.as_bytes() {
                return Ok(Some(count));
            }
        }
        Ok(None)
    }

    /// Commits reachable from `new_tips` but not from any `known_oids`.
    ///
    /// Revisions are fed to `git rev-list --stdin` (tips, then `--not`, then
    /// known oids) so large known sets never hit the OS argv length limit.
    pub fn graph_incremental(
        &self,
        new_tips: &[String],
        known_oids: &HashSet<String>,
        limit: usize,
    ) -> Result<Vec<CommitInfo>> {
        if limit == 0 || new_tips.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = String::new();
        for tip in new_tips {
            validate_tip(tip)?;
            input.push_str(tip);
            input.push('\n');
        }
        let mut known: Vec<&String> = known_oids
            .iter()
            .filter(|oid| !oid.is_empty() && !oid.starts_with('-'))
            .collect();
        known.sort();
        if !known.is_empty() {
            input.push_str("--not\n");
            for oid in known {
                input.push_str(oid);
                input.push('\n');
            }
        }
        let max_count = format!("--max-count={limit}");
        let args = [
            "rev-list",
            "--topo-order",
            "--parents",
            GRAPH_FORMAT,
            max_count.as_str(),
            "--stdin",
        ];
        let out = ensure_ok(self.cmd().run_with_input(&args, input.as_bytes())?)?;
        self.finish_graph(&out.stdout)
    }

    fn run_graph(&self, args: &[String]) -> Result<Vec<CommitInfo>> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.cmd().run_checked(&refs)?;
        self.finish_graph(&out.stdout)
    }

    fn finish_graph(&self, stdout: &[u8]) -> Result<Vec<CommitInfo>> {
        let mut commits = parse_graph_output(stdout)?;
        attach_refs(&mut commits, &self.list_refs()?);
        Ok(commits)
    }
}

fn ensure_ok(out: crate::cmd::CmdOutput) -> Result<crate::cmd::CmdOutput> {
    if out.code != 0 {
        return Err(BasakaError::CommandFailed {
            code: out.code,
            stderr: out.stderr.trim().to_string(),
        });
    }
    Ok(out)
}

fn validate_tip(tip: &str) -> Result<()> {
    if tip.is_empty() || tip.starts_with('-') {
        return Err(BasakaError::Internal(format!("invalid graph tip: {tip:?}")));
    }
    Ok(())
}

fn push_tips(args: &mut Vec<String>, tips: &[String]) -> Result<()> {
    for tip in tips {
        validate_tip(tip)?;
        args.push(tip.clone());
    }
    Ok(())
}

/// Parse `rev-list --parents --format=<GRAPH_FORMAT>` output.
///
/// Skips the `commit <oid>` header lines. A commit line whose subject looks
/// like a header cannot collide because it starts with the oid hex, not
/// `commit `.
///
/// [pending verification] `%s` maps embedded newlines to spaces and never
/// contains NUL, so one commit fits on one line.
pub fn parse_graph_output(stdout: &[u8]) -> Result<Vec<CommitInfo>> {
    let mut commits = Vec::new();
    for raw_line in stdout.split(|&b| b == b'\n') {
        let line = match raw_line.last() {
            Some(b'\r') => &raw_line[..raw_line.len() - 1],
            _ => raw_line,
        };
        if line.is_empty() || line.starts_with(b"commit ") {
            continue;
        }
        let fields: Vec<&[u8]> = line.split(|&b| b == 0).collect();
        if fields.len() != 5 {
            return Err(BasakaError::Internal(format!(
                "rev-list line has {} fields, expected 5",
                fields.len()
            )));
        }
        let oid = ascii_field(fields[0], "oid")?;
        let parents: Vec<String> = ascii_field(fields[1], "parents")?
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let author_ts = parse_ts(fields[2], "author timestamp")?;
        let committer_ts = parse_ts(fields[3], "committer timestamp")?;
        let subject = String::from_utf8_lossy(fields[4]).into_owned();
        commits.push(CommitInfo {
            oid,
            parents,
            author_ts,
            committer_ts,
            subject,
            refs: Vec::new(),
        });
    }
    Ok(commits)
}

fn attach_refs(commits: &mut [CommitInfo], refs: &[RefEntry]) {
    let mut by_oid: HashMap<&str, Vec<String>> = HashMap::new();
    for entry in refs {
        let target = entry.peeled_oid.as_deref().unwrap_or(&entry.target_oid);
        by_oid.entry(target).or_default().push(entry.name.clone());
    }
    for commit in commits {
        if let Some(names) = by_oid.get(commit.oid.as_str()) {
            commit.refs = names.clone();
        }
    }
}

fn ascii_field(bytes: &[u8], label: &str) -> Result<String> {
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| BasakaError::Internal(format!("rev-list {label} is not UTF-8")))
}

fn parse_ts(bytes: &[u8], label: &str) -> Result<i64> {
    ascii_field(bytes, label)?
        .trim()
        .parse::<i64>()
        .map_err(|_| BasakaError::Internal(format!("rev-list {label} is not an integer")))
}

/// True for a full SHA-1 (40) or SHA-256 (64) lowercase/uppercase hex oid.
pub(crate) fn is_oid(text: &str) -> bool {
    (text.len() == 40 || text.len() == 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Trim a checked command's stdout to a single non-empty line.
pub(crate) fn single_line(stdout: &[u8], label: &str) -> Result<String> {
    let text = String::from_utf8_lossy(stdout);
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| BasakaError::Internal(format!("{label} produced no output")))?;
    Ok(line.to_string())
}

/// Resolve `rev` to a commit oid (peels annotated tags via `^{commit}`).
pub(crate) fn resolve_commit(cmd: &GitCmd, rev: &str) -> Result<String> {
    if rev.is_empty() || rev.starts_with('-') {
        return Err(BasakaError::Internal(format!(
            "invalid revision argument: {rev:?}"
        )));
    }
    let spec = format!("{rev}^{{commit}}");
    let out = cmd.run_checked(&["rev-parse", "--verify", &spec])?;
    single_line(&out.stdout, "rev-parse")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headers_and_nul_fields() {
        let out = b"commit aaa\n\
aaa\x00bbb ccc\x00170\x00171\x00subject here\n\
commit bbb\n\
bbb\x00\x00172\x00173\x00root\n";
        let commits = parse_graph_output(out).unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].oid, "aaa");
        assert_eq!(commits[0].parents, vec!["bbb", "ccc"]);
        assert_eq!(commits[0].author_ts, 170);
        assert_eq!(commits[0].committer_ts, 171);
        assert_eq!(commits[0].subject, "subject here");
        assert!(commits[1].parents.is_empty());
        assert_eq!(commits[1].subject, "root");
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(parse_graph_output(b"aaa\x00bbb\n").is_err());
        assert!(parse_graph_output(b"aaa\x00\x00xx\x00yy\x00s\n").is_err());
    }

    #[test]
    fn oid_shape() {
        assert!(is_oid(&"a".repeat(40)));
        assert!(is_oid(&"0".repeat(64)));
        assert!(!is_oid("abc"));
        assert!(!is_oid(&"g".repeat(40)));
    }
}
