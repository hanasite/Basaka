//! Phase 5 Task S2: deterministic seeded fuzz of external git operations.
//! After every step the engine rescans and the projection (refs, worktrees,
//! graph) is compared against real `git` output.

mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;

use basaka_core::worktree::ScanTrigger;
use basaka_engine::RepoService;
use common::TestRepo;

/// Small deterministic LCG (MMIX constants); no external rng dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn git_refs(repo: &TestRepo) -> Vec<(String, String)> {
    let out = repo.git_ok(&["for-each-ref", "--format=%(refname) %(objectname)"]);
    let mut refs: Vec<(String, String)> = out
        .lines()
        .filter(|line| {
            line.starts_with("refs/heads/")
                || line.starts_with("refs/tags/")
                || line.starts_with("refs/remotes/")
        })
        .map(|line| {
            let (name, oid) = line.split_once(' ').expect("for-each-ref pair");
            (name.to_string(), oid.to_string())
        })
        .collect();
    refs.sort();
    refs
}

fn git_worktrees(repo: &TestRepo) -> BTreeSet<(String, Option<String>)> {
    let out = repo.git_ok(&["worktree", "list", "--porcelain"]);
    let mut result = BTreeSet::new();
    let mut path: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut flush = |path: &mut Option<String>, branch: &mut Option<String>| {
        if let Some(current) = path.take() {
            result.insert((normalize_path(&current), branch.take()));
        }
    };
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(&mut path, &mut branch);
            path = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(rest.to_string());
        }
    }
    flush(&mut path, &mut branch);
    result
}

async fn assert_projection_matches(service: &RepoService, repo: &TestRepo) {
    let repo_id = service.repo_id().to_string();

    // Refs.
    let snapshot = service.store().resync(Some(&repo_id)).unwrap();
    let mut projected_refs: Vec<(String, String)> = snapshot
        .refs
        .iter()
        .map(|row| (row.name.clone(), row.target_oid.clone()))
        .collect();
    projected_refs.sort();
    assert_eq!(projected_refs, git_refs(repo), "refs diverged from git");

    // Worktrees.
    let projected_wts: BTreeSet<(String, Option<String>)> = snapshot
        .worktrees
        .iter()
        .map(|row| {
            (
                normalize_path(&row.path.to_string_lossy()),
                row.branch_checked_out.clone(),
            )
        })
        .collect();
    assert_eq!(projected_wts, git_worktrees(repo), "worktrees diverged from git");

    // Graph: with fewer than the page limit of commits the page must contain
    // exactly the full commit set reachable from all tips.
    let total: usize = repo
        .git_ok(&["rev-list", "--all", "--count"])
        .trim()
        .parse()
        .unwrap();
    assert!(total <= 50, "fuzz sequence unexpectedly created {total} commits");
    let page = service.graph_page(None, 50, 0).await.unwrap();
    let projected: BTreeSet<String> = page.iter().map(|commit| commit.oid.clone()).collect();
    let expected: BTreeSet<String> = repo
        .git_ok(&["rev-list", "--all"])
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .collect();
    assert_eq!(projected, expected, "graph.page diverged from git rev-list");
}

#[tokio::test(flavor = "current_thread")]
async fn seeded_external_git_ops_keep_projection_in_sync() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    assert!(service.repo_id().starts_with("r_"));

    let mut rng = Lcg(0x5eed_cafe_1234_5678);
    let mut branches: Vec<String> = vec!["main".to_string()];
    let mut worktrees: Vec<PathBuf> = Vec::new();
    let mut ops = 0usize;

    for step in 0..40u64 {
        match rng.below(7) {
            0..=2 => {
                // Commit a brand-new file on the current branch: merges stay clean.
                let file = format!("fuzz-{step}.txt");
                repo.write_file(&file, &format!("fuzz content {step}\n"));
                repo.git_ok(&["add", "-A"]);
                repo.git_ok(&["commit", "-q", "-m", &format!("fuzz commit {step}")]);
            }
            3 => {
                let name = format!("fuzz-b{step}");
                repo.git_ok(&["branch", &name]);
                branches.push(name);
            }
            4 => {
                let current = repo.git_ok(&["symbolic-ref", "--short", "HEAD"]).trim().to_string();
                let candidates: Vec<String> = branches
                    .iter()
                    .filter(|branch| **branch != current)
                    .cloned()
                    .collect();
                if !candidates.is_empty() {
                    let chosen = &candidates[rng.below(candidates.len() as u64) as usize];
                    repo.git_ok(&["checkout", "-q", chosen]);
                }
            }
            5 => {
                let current = repo.git_ok(&["symbolic-ref", "--short", "HEAD"]).trim().to_string();
                let candidates: Vec<String> = branches
                    .iter()
                    .filter(|branch| **branch != current)
                    .cloned()
                    .collect();
                if !candidates.is_empty() {
                    let chosen = &candidates[rng.below(candidates.len() as u64) as usize];
                    repo.git_ok(&[
                        "merge",
                        "-q",
                        "--no-ff",
                        "-m",
                        &format!("fuzz merge {step}"),
                        chosen,
                    ]);
                }
            }
            6 => {
                if worktrees.is_empty() || step % 2 == 0 {
                    let name = format!("fuzz-wt{step}");
                    let path = repo.sibling(&name);
                    repo.git_ok(&[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        &name,
                        path.to_str().unwrap(),
                    ]);
                    worktrees.push(path);
                } else {
                    let path = worktrees.remove(0);
                    repo.git_ok(&["worktree", "remove", "--force", path.to_str().unwrap()]);
                }
            }
            _ => {
                let name = format!("fuzz-t{step}");
                repo.git_ok(&["tag", &name]);
            }
        }
        ops += 1;
        service.scan_now(ScanTrigger::Manual).await.unwrap();
        assert_projection_matches(&service, &repo).await;
    }

    assert_eq!(ops, 40);
    println!(
        "FUZZ_OK ops={ops} branches={} worktrees={} commits={}",
        branches.len(),
        worktrees.len(),
        repo.git_ok(&["rev-list", "--all", "--count"]).trim()
    );
}
