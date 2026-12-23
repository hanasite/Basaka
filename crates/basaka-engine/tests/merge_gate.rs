mod common;

use basaka_core::event::{EventEnvelope, EventPayload, MergeMode};
use basaka_core::merge::{MergeGateState, MergeStrategy};
use basaka_engine::RepoService;
use common::TestRepo;

fn payload_types(events: &[EventEnvelope]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| event.payload.event_type())
        .collect()
}

fn events_of(service: &RepoService, from_seq: i64) -> Vec<EventEnvelope> {
    let latest = service.store().latest_seq().unwrap();
    service.store().replay(from_seq, latest).unwrap()
}

fn diverged_main_feat() -> (TestRepo, String, String) {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
    repo.git_ok(&["checkout", "-q", "main"]);
    let main_oid = repo.commit_file("main.txt", "main\n", "main change");
    (repo, main_oid, feat_oid)
}

/// main is checked out; `target` and `feat` diverge from main's initial commit
/// and neither is checked out.
fn path_b_repo() -> (TestRepo, String, String, String) {
    let repo = TestRepo::with_initial_commit();
    let init = repo.head_oid();
    repo.git_ok(&["checkout", "-q", "-b", "target"]);
    let target_oid = repo.commit_file("target.txt", "target\n", "target change");
    repo.git_ok(&["checkout", "-q", "main"]);
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
    repo.git_ok(&["checkout", "-q", "main"]);
    (repo, target_oid, feat_oid, init)
}

fn rev_parse(repo: &TestRepo, rev: &str) -> String {
    repo.git_ok(&["rev-parse", rev]).trim().to_string()
}

async fn stored_snapshot(
    service: &RepoService,
    gate_id: &str,
) -> basaka_core::merge::PreflightSnapshot {
    // The snapshot is captured at preflight; re-read it from the gate record
    // via the store's record JSON to avoid changing public Merges API.
    let raw = service
        .store()
        .merge_gate_record_json(gate_id)
        .unwrap()
        .expect("gate record");
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    serde_json::from_value(value["gate"]["snapshot"].clone()).unwrap()
}

#[tokio::test]
async fn path_a_merge_commit_success() {
    let (repo, main_old, feat_oid) = diverged_main_feat();
    let service = RepoService::open(repo.path()).await.unwrap();
    let base_seq = service.store().latest_seq().unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    assert_eq!(gate.state, MergeGateState::Draft);
    assert_eq!(gate.source_ref, "refs/heads/feat");
    assert_eq!(gate.target_ref, "refs/heads/main");

    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    assert_eq!(gate.source_oid.as_deref(), Some(feat_oid.as_str()));
    assert_eq!(gate.target_oid.as_deref(), Some(main_old.as_str()));
    let snapshot = gate.snapshot.as_ref().unwrap();
    assert!(snapshot.target.checked_out_in.is_some());

    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Approved);
    assert_eq!(gate.approved_by.as_deref(), Some("human"));

    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().expect("result oid");

    assert_eq!(repo.head_oid(), result);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts[0], result);
    assert_eq!(parts[1], main_old);
    assert_eq!(parts[2], feat_oid);
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:feat.txt")]),
        "feat\n"
    );
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:main.txt")]),
        "main\n"
    );
    assert!(repo.git_ok(&["status", "--porcelain"]).trim().is_empty());

    let events = events_of(&service, base_seq);
    let types = payload_types(&events);
    for expected in [
        "merge_gate.created",
        "merge_gate.preflighted",
        "merge_gate.ready",
        "merge_gate.approved",
        "merge_gate.merging",
        "merge_gate.merged",
    ] {
        assert!(types.contains(&expected), "missing {expected}: {types:?}");
    }
    let merged = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateMerged(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(merged.result_oid, result);
    assert_eq!(merged.mode, MergeMode::WorktreeMerge);
    assert!(types.contains(&"ref.updated"));

    let merging = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateMerging(p) => Some(p),
            _ => None,
        })
        .unwrap();
    let snapshot = stored_snapshot(&service, &gate.id).await;
    assert_eq!(
        merging.intent.source_oid.as_deref(),
        Some(feat_oid.as_str())
    );
    assert_eq!(
        merging.intent.tree_oid.as_deref(),
        Some(snapshot.merge_tree.tree_oid.as_str())
    );
    assert_eq!(
        merging.intent.expected_parents,
        vec![main_old.clone(), feat_oid.clone()]
    );
    let serialized = serde_json::to_value(
        events
            .iter()
            .find(|event| matches!(event.payload, EventPayload::MergeGateMerging(_)))
            .unwrap(),
    )
    .unwrap();
    assert!(
        serialized["payload"]["intent"]
            .get("expected_new_oid")
            .is_none(),
        "intent must not persist a predicted oid: {serialized}"
    );

    let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
    assert_eq!(stored.state, MergeGateState::Merged);
    assert_eq!(stored.result_oid.as_deref(), Some(result.as_str()));
    let rows = service.store().merge_gates(service.repo_id()).unwrap();
    let row = rows.iter().find(|row| row.id == gate.id).unwrap();
    assert_eq!(row.state, MergeGateState::Merged);
    assert_eq!(row.result_oid.as_deref(), Some(result.as_str()));
}

#[tokio::test]
async fn path_a_dirty_target_rejected() {
    let (repo, main_old, _feat_oid) = diverged_main_feat();
    repo.write_file("dirty.txt", "untracked\n");
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Approved);
    let before = service.store().latest_seq().unwrap();

    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let failure = gate.failure.as_ref().expect("failure");
    assert_eq!(failure.error_code, "WORKTREE_DIRTY");
    assert_eq!(repo.head_oid(), main_old);
    assert_eq!(rev_parse(&repo, "refs/heads/main"), main_old);

    let events = events_of(&service, before);
    let types = payload_types(&events);
    assert!(!types.contains(&"merge_gate.merging"), "{types:?}");
    assert!(!types.contains(&"merge_gate.merged"), "{types:?}");
    assert!(types.contains(&"merge_gate.ready"), "{types:?}");
    let ready_event = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateReady(p) => Some(p),
            _ => None,
        })
        .expect("ready event");
    assert_eq!(ready_event.failure_code.as_deref(), Some("WORKTREE_DIRTY"));

    let rows = service.store().merge_gates(service.repo_id()).unwrap();
    let row = rows.iter().find(|row| row.id == gate.id).unwrap();
    assert_eq!(row.state, MergeGateState::Ready);
    assert_eq!(row.approved_by, None);
    assert_eq!(row.failure_code.as_deref(), Some("WORKTREE_DIRTY"));
    assert_eq!(row.failure_message, None);

    // Re-preflight from Ready clears the stale approval and failure note.
    let before_repreflight = service.store().latest_seq().unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    assert!(gate.failure.is_none());
    let events = events_of(&service, before_repreflight + 1);
    let ready_event = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateReady(p) => Some(p),
            _ => None,
        })
        .expect("ready event after re-preflight");
    assert!(ready_event.failure_code.is_none());
    let rows = service.store().merge_gates(service.repo_id()).unwrap();
    let row = rows.iter().find(|row| row.id == gate.id).unwrap();
    assert_eq!(row.state, MergeGateState::Ready);
    assert_eq!(row.approved_by, None);
    assert_eq!(row.failure_code, None);
}

#[tokio::test]
async fn path_a_squash_success() {
    let (repo, main_old, feat_oid) = diverged_main_feat();
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::Squash)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().unwrap();

    assert_eq!(repo.head_oid(), result);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(
        parts.len(),
        2,
        "squash commit must have one parent: {parents}"
    );
    assert_eq!(parts[1], main_old);
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:feat.txt")]),
        "feat\n"
    );
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:main.txt")]),
        "main\n"
    );
    assert!(repo.git_ok(&["status", "--porcelain"]).trim().is_empty());
    assert_ne!(result, feat_oid);
}

#[tokio::test]
async fn path_a_fast_forward_success() {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
    repo.git_ok(&["checkout", "-q", "main"]);
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::FastForward)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    assert_eq!(gate.result_oid.as_deref(), Some(feat_oid.as_str()));
    assert_eq!(repo.head_oid(), feat_oid);
    assert_eq!(repo.git_ok(&["show", "HEAD:feat.txt"]), "feat\n");
}

#[tokio::test]
async fn path_b_merge_commit_cas_success() {
    let (repo, target_old, feat_oid, init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();
    let base_seq = service.store().latest_seq().unwrap();

    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let snapshot = gate.snapshot.as_ref().unwrap();
    assert!(snapshot.target.checked_out_in.is_none());
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().unwrap();

    assert_eq!(rev_parse(&repo, "refs/heads/target"), result);
    assert_eq!(repo.head_oid(), init, "checked-out main worktree untouched");
    assert!(!repo.path().join("feat.txt").exists());
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts[1], target_old);
    assert_eq!(parts[2], feat_oid);
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:target.txt")]),
        "target\n"
    );
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:feat.txt")]),
        "feat\n"
    );

    let events = events_of(&service, base_seq);
    let merged = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateMerged(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(merged.mode, MergeMode::CasRefUpdate);
    assert_eq!(merged.result_oid, result);
    let types = payload_types(&events);
    assert!(types.contains(&"ref.updated"), "{types:?}");
    assert!(types.contains(&"commit.created"), "{types:?}");
    let ref_events: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::RefUpdated(p) if p.ref_name == "refs/heads/target" => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(ref_events.len(), 1);
    assert_eq!(ref_events[0].old_oid.as_deref(), Some(target_old.as_str()));
    assert_eq!(ref_events[0].new_oid.as_deref(), Some(result.as_str()));
}

#[tokio::test]
async fn path_b_fast_forward_success() {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["branch", "target"]);
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
    repo.git_ok(&["checkout", "-q", "main"]);
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "target", MergeStrategy::FastForward)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    assert_eq!(gate.result_oid.as_deref(), Some(feat_oid.as_str()));
    assert_eq!(rev_parse(&repo, "refs/heads/target"), feat_oid);
}

#[tokio::test]
async fn path_b_squash_success() {
    let (repo, target_old, _feat_oid, init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "target", MergeStrategy::Squash)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().unwrap();
    assert_eq!(rev_parse(&repo, "refs/heads/target"), result);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1], target_old);
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:feat.txt")]),
        "feat\n"
    );
    assert_eq!(repo.head_oid(), init);
}

#[tokio::test]
async fn stale_after_external_target_advance() {
    let (repo, target_old, _feat_oid, init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Approved);
    let before = service.store().latest_seq().unwrap();

    repo.git_ok(&["update-ref", "refs/heads/target", &init]);
    assert_ne!(init, target_old);

    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Stale);
    assert_eq!(rev_parse(&repo, "refs/heads/target"), init);

    let events = events_of(&service, before);
    let stale = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateStale(p) => Some(p),
            _ => None,
        })
        .expect("stale event");
    assert!(
        stale
            .reasons
            .iter()
            .any(|reason| reason.contains("target ref")),
        "{:?}",
        stale.reasons
    );
    let types = payload_types(&events);
    assert!(!types.contains(&"merge_gate.merging"), "{types:?}");
    assert!(!types.contains(&"merge_gate.merged"), "{types:?}");
}

#[tokio::test]
async fn approve_marks_stale_after_external_target_advance() {
    let (repo, _target_old, _feat_oid, init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let before = service.store().latest_seq().unwrap();

    repo.git_ok(&["update-ref", "refs/heads/target", &init]);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Stale);
    assert!(gate.approved_by.is_none());
    let events = events_of(&service, before);
    let types = payload_types(&events);
    assert!(types.contains(&"merge_gate.stale"), "{types:?}");
    assert!(!types.contains(&"merge_gate.approved"), "{types:?}");
}

#[tokio::test]
async fn conflict_blocks_approve() {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    repo.commit_file("README.md", "feat side\n", "feat conflict");
    repo.git_ok(&["checkout", "-q", "main"]);
    repo.commit_file("README.md", "main side\n", "main conflict");
    let service = RepoService::open(repo.path()).await.unwrap();
    let before = service.store().latest_seq().unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Conflict);
    let snapshot = gate.snapshot.as_ref().unwrap();
    assert!(!snapshot.merge_tree.clean);
    assert!(snapshot
        .merge_tree
        .conflicts
        .iter()
        .any(|conflict| conflict.path == "README.md"));

    let err = service.merge_approve(&gate.id, "human").await.unwrap_err();
    assert_eq!(err.code(), "MERGE_CONFLICT");
    let err = service.merge_execute(&gate.id).await.unwrap_err();
    assert_eq!(err.code(), "MERGE_CONFLICT");
    let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
    assert_eq!(stored.state, MergeGateState::Conflict);

    let events = events_of(&service, before);
    let types = payload_types(&events);
    assert!(types.contains(&"merge_gate.preflighted"), "{types:?}");
    assert!(types.contains(&"merge_gate.conflict"), "{types:?}");
    assert!(!types.contains(&"merge_gate.ready"), "{types:?}");
    assert!(!types.contains(&"merge_gate.approved"), "{types:?}");
    let conflict = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateConflict(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert!(conflict.files.iter().any(|file| file.path == "README.md"));
}

#[tokio::test]
async fn state_machine_preconditions_and_cancel_reject() {
    let (repo, _main_old, _feat_oid) = diverged_main_feat();
    let service = RepoService::open(repo.path()).await.unwrap();

    // Draft gate cannot be approved or executed.
    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    assert_eq!(gate.state, MergeGateState::Draft);
    let err = service.merge_approve(&gate.id, "human").await.unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");
    let err = service.merge_execute(&gate.id).await.unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");

    // Cancel from Draft is terminal.
    let cancelled = service.merge_cancel(&gate.id).await.unwrap();
    assert_eq!(cancelled.state, MergeGateState::Cancelled);
    let err = service.merge_cancel(&gate.id).await.unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");
    let err = service.merge_preflight(&gate.id).await.unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");

    // Reject from Ready records the reason.
    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let before = service.store().latest_seq().unwrap();
    let rejected = service
        .merge_reject(&gate.id, Some("not now"))
        .await
        .unwrap();
    assert_eq!(rejected.state, MergeGateState::Rejected);
    let events = events_of(&service, before);
    let rejected_event = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateRejected(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert_eq!(rejected_event.reason.as_deref(), Some("not now"));
    let err = service.merge_preflight(&gate.id).await.unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");
}

fn install_prepare_commit_msg_hook(repo: &TestRepo, marker: &str) {
    let hooks = repo.path().join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("prepare-commit-msg");
    std::fs::write(&hook, format!("#!/bin/sh\necho \"{marker}\" >> \"$1\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn path_a_merge_commit_survives_prepare_commit_msg_hook() {
    let (repo, main_old, feat_oid) = diverged_main_feat();
    install_prepare_commit_msg_hook(&repo, "hook-marker");
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let snapshot_tree = gate.snapshot.as_ref().unwrap().merge_tree.tree_oid.clone();
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let before = service.store().latest_seq().unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().expect("result oid");

    assert_eq!(repo.head_oid(), result);
    assert_ne!(result, main_old);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts[1], main_old);
    assert_eq!(parts[2], feat_oid);
    let tree = repo
        .git_ok(&["rev-parse", "--verify", &format!("{result}^{{tree}}")])
        .trim()
        .to_string();
    assert_eq!(tree, snapshot_tree);
    let message = repo.git_ok(&["log", "-1", "--format=%B", &result]);
    assert!(message.contains("hook-marker"), "message: {message}");
    assert!(repo.git_ok(&["status", "--porcelain"]).trim().is_empty());

    let events = events_of(&service, before);
    let merged = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateMerged(p) => Some(p),
            _ => None,
        })
        .expect("merged event");
    assert_eq!(merged.result_oid, result);
    assert_eq!(merged.mode, MergeMode::WorktreeMerge);
}

#[tokio::test]
async fn path_a_squash_survives_commit_cleanup_verbatim() {
    let (repo, main_old, feat_oid) = diverged_main_feat();
    repo.git_ok(&["config", "commit.cleanup", "verbatim"]);
    let service = RepoService::open(repo.path()).await.unwrap();

    let gate = service
        .merge_create("feat", "main", MergeStrategy::Squash)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let snapshot_tree = gate.snapshot.as_ref().unwrap().merge_tree.tree_oid.clone();
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Merged);
    let result = gate.result_oid.clone().expect("result oid");

    assert_eq!(repo.head_oid(), result);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &result]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts.len(), 2, "squash must have one parent: {parents}");
    assert_eq!(parts[1], main_old);
    let tree = repo
        .git_ok(&["rev-parse", "--verify", &format!("{result}^{{tree}}")])
        .trim()
        .to_string();
    assert_eq!(tree, snapshot_tree);
    assert_eq!(
        repo.git_ok(&["show", &format!("{result}:feat.txt")]),
        "feat\n"
    );
    assert!(repo.git_ok(&["status", "--porcelain"]).trim().is_empty());
    assert_ne!(result, feat_oid);
}

#[tokio::test]
async fn execute_revalidation_failure_marks_stale() {
    let (repo, _target_old, _feat_oid, _init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();
    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Approved);
    let before = service.store().latest_seq().unwrap();

    repo.git_ok(&["branch", "-D", "target"]);
    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Stale);
    assert!(gate.failure.is_none());
    assert!(gate.approved_by.is_none());

    let events = events_of(&service, before);
    let types = payload_types(&events);
    assert!(types.contains(&"merge_gate.stale"), "{types:?}");
    assert!(!types.contains(&"merge_gate.merging"), "{types:?}");
    assert!(!types.contains(&"merge_gate.merged"), "{types:?}");
    let stale = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateStale(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert!(
        stale
            .reasons
            .iter()
            .any(|reason| reason.contains("revalidation failed")),
        "{:?}",
        stale.reasons
    );
    let rows = service.store().merge_gates(service.repo_id()).unwrap();
    let row = rows.iter().find(|row| row.id == gate.id).unwrap();
    assert_eq!(row.state, MergeGateState::Stale);
    assert_eq!(row.approved_by, None);
    assert_eq!(row.failure_code, None);
}

#[tokio::test]
async fn approve_revalidation_failure_marks_stale() {
    let (repo, _target_old, _feat_oid, _init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();
    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let before = service.store().latest_seq().unwrap();

    repo.git_ok(&["branch", "-D", "target"]);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Stale);
    assert!(gate.approved_by.is_none());

    let events = events_of(&service, before);
    let types = payload_types(&events);
    assert!(types.contains(&"merge_gate.stale"), "{types:?}");
    assert!(!types.contains(&"merge_gate.approved"), "{types:?}");
    let stale = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateStale(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert!(
        stale
            .reasons
            .iter()
            .any(|reason| reason.contains("revalidation failed")),
        "{:?}",
        stale.reasons
    );
    let rows = service.store().merge_gates(service.repo_id()).unwrap();
    let row = rows.iter().find(|row| row.id == gate.id).unwrap();
    assert_eq!(row.state, MergeGateState::Stale);
    assert_eq!(row.approved_by, None);
}

#[tokio::test]
async fn revalidation_unrelated_histories_marks_stale() {
    let (repo, target_old, _feat_oid, _init) = path_b_repo();
    let service = RepoService::open(repo.path()).await.unwrap();
    let gate = service
        .merge_create("feat", "target", MergeStrategy::MergeCommit)
        .await
        .unwrap();
    let gate = service.merge_preflight(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Ready);
    let gate = service.merge_approve(&gate.id, "human").await.unwrap();
    assert_eq!(gate.state, MergeGateState::Approved);

    let tree = repo
        .git_ok(&["rev-parse", "--verify", "HEAD^{tree}"])
        .trim()
        .to_string();
    let orphan = repo
        .git_ok(&["commit-tree", &tree, "-m", "orphan root"])
        .trim()
        .to_string();
    repo.git_ok(&["update-ref", "refs/heads/target", &orphan]);
    assert_ne!(orphan, target_old);
    let before = service.store().latest_seq().unwrap();

    let gate = service.merge_execute(&gate.id).await.unwrap();
    assert_eq!(gate.state, MergeGateState::Stale);
    assert_eq!(rev_parse(&repo, "refs/heads/target"), orphan);
    let events = events_of(&service, before);
    let stale = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MergeGateStale(p) => Some(p),
            _ => None,
        })
        .unwrap();
    assert!(
        stale
            .reasons
            .iter()
            .any(|reason| reason.contains("revalidation failed")),
        "{:?}",
        stale.reasons
    );
    let types = payload_types(&events);
    assert!(!types.contains(&"merge_gate.merging"), "{types:?}");
}
