//! Phase 5 Task S2: boundary repository tests (PLATFORM_COMPAT section 8),
//! all against real git and the real engine behavior.

mod common;

use std::io::Write;
use std::process::Stdio;

use basaka_engine::start_server;
use common::{http_request, TempDir, TestRepo};
use serde_json::{json, Value};

async fn rpc(addr: std::net::SocketAddr, token: &str, method: &str, params: Value) -> (u16, Value) {
    let body = json!({ "method": method, "params": params }).to_string();
    let auth = format!("Bearer {token}");
    let response = http_request(
        addr,
        "POST",
        "/rpc",
        &[("Authorization", auth.as_str())],
        Some(&body),
    )
    .await;
    let parsed = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    (response.status, parsed)
}

fn result_ok(body: &Value) -> &Value {
    assert_eq!(body["ok"], Value::Bool(true), "rpc body: {body}");
    &body["result"]
}

async fn open_repo(addr: std::net::SocketAddr, token: &str, path: &std::path::Path) -> Value {
    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": path.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body).clone()
}

#[tokio::test(flavor = "current_thread")]
async fn unborn_repository_opens_empty_and_rejects_worktree_create() {
    let repo = TestRepo::new();
    let token = "boundary-unborn";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let opened = open_repo(addr, token, repo.path()).await;
    assert_eq!(opened["repository"]["is_unborn"], true, "{opened}");

    let (status, body) = rpc(addr, token, "graph.page", json!({ "limit": 10 })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["commits"], json!([]));

    let (status, body) = rpc(addr, token, "refs.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body), &json!([]));

    let wt_path = repo.sibling("wt-unborn");
    let (status, body) = rpc(
        addr,
        token,
        "worktree.create",
        json!({ "path": wt_path.to_string_lossy(), "branch": { "new": "feat/unborn" } }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(false), "{body}");
    assert_eq!(body["error"]["code"], "UNBORN_REPOSITORY", "{body}");
    assert!(!wt_path.exists());

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn bare_repository_opens_with_is_bare_flag_and_supports_worktrees() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let bare_path = temp.join("bare.git");
    TestRepo::git_ok_in(
        temp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            repo.path().to_str().unwrap(),
            bare_path.to_str().unwrap(),
        ],
    );

    let token = "boundary-bare";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let opened = open_repo(addr, token, &bare_path).await;
    assert_eq!(opened["repository"]["is_bare"], true, "{opened}");

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body), &json!([]));

    let (status, body) = rpc(addr, token, "graph.page", json!({ "limit": 10 })).await;
    assert_eq!(status, 200, "{body}");
    let commits = result_ok(&body)["commits"].as_array().unwrap().clone();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["subject"], "initial");

    // git supports worktrees on bare repositories; v0.1 allows creating one
    // and lists it afterwards (the bare repo itself is not a worktree).
    let wt_path = temp.join("wt-from-bare");
    let (status, body) = rpc(
        addr,
        token,
        "worktree.create",
        json!({ "path": wt_path.to_string_lossy(), "branch": { "new": "feat/bare" } }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let created = result_ok(&body);
    assert_eq!(created["branch_checked_out"], "refs/heads/feat/bare");
    assert_eq!(created["is_main"], false);
    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let listed = result_ok(&body).as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["branch_checked_out"], "refs/heads/feat/bare");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn submodule_is_treated_as_a_path_without_recursion() {
    let sub = TestRepo::with_initial_commit();
    let main = TestRepo::with_initial_commit();
    let output = TestRepo::run_git_in(
        main.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.path().to_str().unwrap(),
            "sub",
        ],
    );
    assert!(
        output.status.success(),
        "submodule add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    main.git_ok(&["commit", "-q", "-m", "add submodule"]);

    let token = "boundary-submodule";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, main.path()).await;

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    assert_eq!(worktrees.len(), 1, "submodule worktrees are not listed: {worktrees:?}");
    assert_eq!(worktrees[0]["working_state"]["dirty"], false, "{worktrees:?}");

    let main_id = worktrees[0]["id"].as_str().unwrap().to_string();
    // Modifying a file inside the submodule marks the parent worktree dirty
    // through git status, without recursing into the submodule repository.
    TestRepo::write_file_in(&main.path().join("sub"), "README.md", "changed inside sub\n");
    let (status, body) = rpc(addr, token, "status.get", json!({ "worktree_id": main_id })).await;
    assert_eq!(status, 200, "{body}");
    let wt = result_ok(&body);
    assert_eq!(wt["working_state"]["dirty"], true, "{wt}");

    let (status, body) = rpc(addr, token, "refs.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let names: Vec<&str> = result_ok(&body)
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"refs/heads/main"), "{names:?}");
    assert!(
        !names.iter().any(|name| name.contains("sub")),
        "submodule refs must not leak into the parent: {names:?}"
    );

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn nested_repository_is_a_plain_entry_not_a_subrepo() {
    let main = TestRepo::with_initial_commit();
    let nested_dir = main.path().join("inner");
    std::fs::create_dir_all(&nested_dir).unwrap();
    TestRepo::git_ok_in(&nested_dir, &["init", "-q", "-b", "main"]);
    TestRepo::git_ok_in(&nested_dir, &["config", "user.name", "Nested"]);
    TestRepo::git_ok_in(&nested_dir, &["config", "user.email", "nested@example.com"]);
    TestRepo::write_file_in(&nested_dir, "inner.txt", "inner\n");
    TestRepo::git_ok_in(&nested_dir, &["add", "-A"]);
    TestRepo::git_ok_in(&nested_dir, &["commit", "-q", "-m", "nested commit"]);

    let token = "boundary-nested";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, main.path()).await;

    let (status, body) = rpc(addr, token, "refs.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let names: Vec<&str> = result_ok(&body)
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["refs/heads/main"]);

    let (status, body) = rpc(addr, token, "graph.page", json!({ "limit": 20 })).await;
    assert_eq!(status, 200, "{body}");
    let commits = result_ok(&body)["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["subject"], "initial");

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap();
    assert_eq!(worktrees.len(), 1);
    assert_eq!(worktrees[0]["working_state"]["untracked_count"], 1, "{worktrees:?}");
    assert_eq!(worktrees[0]["working_state"]["dirty"], true);

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn worktree_create_path_and_branch_guard_errors() {
    let repo = TestRepo::with_initial_commit();
    let token = "boundary-worktree-create";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    // Non-empty directory -> WORKTREE_PATH_EXISTS.
    let non_empty = repo.sibling("wt-non-empty");
    std::fs::create_dir_all(&non_empty).unwrap();
    std::fs::write(non_empty.join("existing.txt"), "x\n").unwrap();
    let (status, body) = rpc(
        addr,
        token,
        "worktree.create",
        json!({ "path": non_empty.to_string_lossy(), "branch": { "new": "feat/nonempty" } }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["error"]["code"], "WORKTREE_PATH_EXISTS", "{body}");

    // Branch already checked out -> BRANCH_CHECKED_OUT.
    let checked_out = repo.sibling("wt-checked-out");
    let (status, body) = rpc(
        addr,
        token,
        "worktree.create",
        json!({ "path": checked_out.to_string_lossy(), "branch": { "existing": "main" } }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["error"]["code"], "BRANCH_CHECKED_OUT", "{body}");
    assert!(!checked_out.exists());

    // An existing empty directory is allowed.
    let empty = repo.sibling("wt-empty");
    std::fs::create_dir_all(&empty).unwrap();
    let (status, body) = rpc(
        addr,
        token,
        "worktree.create",
        json!({ "path": empty.to_string_lossy(), "branch": { "new": "feat/empty" }, "start_ref": "main" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let created = result_ok(&body);
    assert_eq!(created["branch_checked_out"], "refs/heads/feat/empty");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn prunable_worktree_is_reported_and_not_auto_removed() {
    let repo = TestRepo::with_initial_commit();
    let wt_path = repo.sibling("wt-prune");
    repo.git_ok(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt/prune",
        wt_path.to_str().unwrap(),
    ]);

    let token = "boundary-prunable";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    std::fs::remove_dir_all(&wt_path).unwrap();
    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    assert_eq!(worktrees.len(), 2, "directory deletion must not drop the worktree: {worktrees:?}");
    let removed = worktrees
        .iter()
        .find(|wt| wt["is_main"] == Value::Bool(false))
        .expect("extra worktree listed");
    assert_eq!(removed["prunable"], true, "{removed}");
    assert!(!wt_path.exists(), "engine must not prune automatically");
    let porcelain = repo.git_ok(&["worktree", "list", "--porcelain"]);
    assert!(porcelain.contains("prunable"), "{porcelain}");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn detached_head_worktree_is_listed_and_commits_stay_detached() {
    let repo = TestRepo::with_initial_commit();
    let base = repo.commit_file("second.txt", "2\n", "second");
    let wt_path = repo.sibling("wt-detached");
    repo.git_ok(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        wt_path.to_str().unwrap(),
        "HEAD~1",
    ]);

    let token = "boundary-detached";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    let detached = worktrees
        .iter()
        .find(|wt| wt["path"].as_str().unwrap().replace('\\', "/").eq_ignore_ascii_case(
            &wt_path.to_string_lossy().replace('\\', "/"),
        ))
        .unwrap_or_else(|| panic!("detached worktree missing: {worktrees:?}"));
    assert_eq!(detached["head"]["kind"], "detached", "{detached}");
    assert!(detached["branch_checked_out"].is_null(), "{detached}");

    // A commit inside the detached worktree lands on detached HEAD only.
    TestRepo::write_file_in(&wt_path, "detached.txt", "detached\n");
    TestRepo::git_ok_in(&wt_path, &["add", "-A"]);
    TestRepo::git_ok_in(&wt_path, &["commit", "-q", "-m", "detached commit"]);
    let detached_oid = TestRepo::git_ok_in(&wt_path, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(repo.head_oid(), base, "main must not move");
    assert_eq!(
        repo.git_ok(&["rev-parse", "refs/heads/main"]).trim(),
        base,
        "no branch created for detached commit"
    );

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    let detached = worktrees
        .iter()
        .find(|wt| wt["head"]["kind"] == "detached")
        .expect("detached worktree still listed");
    assert_eq!(detached["head"]["oid"], detached_oid);
    assert_eq!(detached["branch_checked_out"], Value::Null);

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn in_progress_merge_reports_conflicted_count_and_is_not_auto_resolved() {
    let repo = TestRepo::with_initial_commit();
    repo.write_file("conflict.txt", "base\n");
    repo.git_ok(&["add", "-A"]);
    repo.git_ok(&["commit", "-q", "-m", "base conflict file"]);
    repo.git_ok(&["checkout", "-q", "-b", "other"]);
    repo.commit_file("conflict.txt", "other side\n", "other side");
    repo.git_ok(&["checkout", "-q", "main"]);
    repo.commit_file("conflict.txt", "main side\n", "main side");
    let merge = TestRepo::run_git_in(repo.path(), &["merge", "other"]);
    assert!(!merge.status.success(), "merge should conflict");
    assert!(repo.path().join(".git").join("MERGE_HEAD").is_file());

    let token = "boundary-merge-in-progress";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    assert_eq!(worktrees.len(), 1);
    let main_wt = &worktrees[0];
    assert!(
        main_wt["index_state"]["conflicted_count"].as_u64().unwrap() >= 1,
        "{main_wt}"
    );
    assert_eq!(main_wt["working_state"]["dirty"], true);

    let main_id = main_wt["id"].as_str().unwrap().to_string();
    let (status, body) = rpc(addr, token, "status.get", json!({ "worktree_id": main_id })).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        result_ok(&body)["index_state"]["conflicted_count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    // v0.1 never resolves or aborts an in-progress merge on its own.
    assert!(repo.path().join(".git").join("MERGE_HEAD").is_file());

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn invalid_utf8_filename_does_not_panic_scan_or_diff() {
    let repo = TestRepo::with_initial_commit();
    let blob = repo.git_ok(&["rev-parse", "HEAD:README.md"]).trim().to_string();
    // Feed a C-quoted octal path to `git update-index --index-info` to create
    // an index entry whose name is not valid UTF-8 (byte 0xE9).
    let mut child = std::process::Command::new("git")
        .args(["update-index", "--index-info"])
        .current_dir(repo.path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git update-index");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(format!("100644 {blob}\t\"caf\\351.txt\"\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "update-index failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    repo.git_ok(&["commit", "-q", "-m", "invalid utf8 filename"]);
    let oid = repo.head_oid();

    let token = "boundary-invalid-utf8";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap();
    assert_eq!(worktrees.len(), 1);

    let (status, body) = rpc(addr, token, "repo.scan", json!({})).await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    let (status, body) = rpc(addr, token, "diff.commit", json!({ "oid": oid })).await;
    assert_eq!(status, 200, "{body}");
    let files = result_ok(&body).as_array().unwrap();
    let weird = files
        .iter()
        .find(|file| file["path"].as_str().unwrap().contains("caf"))
        .unwrap_or_else(|| panic!("invalid-utf8 path missing from diff: {files:?}"));
    let path = weird["path"].as_str().unwrap();
    assert!(path.ends_with(".txt"), "lossy path: {path}");
    assert!(
        path.contains('\u{FFFD}') || path.contains("\\351"),
        "expected lossy or quoted path: {path}"
    );
    assert_eq!(weird["binary"], false);

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn large_binary_diff_is_flagged_without_text() {
    let repo = TestRepo::with_initial_commit();
    let mut blob = Vec::with_capacity(128 * 1024);
    for i in 0..(128 * 1024u32) {
        blob.push((i % 251) as u8);
    }
    blob[10] = 0;
    std::fs::write(repo.path().join("blob.bin"), &blob).unwrap();
    repo.git_ok(&["add", "-A"]);
    repo.git_ok(&["commit", "-q", "-m", "add binary blob"]);
    let oid = repo.head_oid();

    let token = "boundary-binary";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, repo.path()).await;

    let (status, body) = rpc(addr, token, "diff.commit", json!({ "oid": oid })).await;
    assert_eq!(status, 200, "{body}");
    let files = result_ok(&body).as_array().unwrap();
    let binary = files
        .iter()
        .find(|file| file["path"] == "blob.bin")
        .unwrap_or_else(|| panic!("blob.bin missing: {files:?}"));
    assert_eq!(binary["binary"], true, "{binary}");
    assert_eq!(binary["hunks"], json!([]), "binary file must not carry text hunks");
    assert!(!body.to_string().contains("blob.bin text"));

    server.shutdown().await;
}
