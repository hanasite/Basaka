mod common;

use basaka_core::event::{
    DedupKind, EventPayload, EventSource, MergeGateApprovedPayload, MergeGateCreatedPayload,
    MergeGateMergedPayload, MergeGateReadyPayload, RefUpdatedPayload, RepoOpenedPayload,
    WorktreeCreatedPayload, WorktreeDirtyChangedPayload, WorktreeHeadChangedPayload,
    WorktreeRemovedPayload,
};
use basaka_core::git::RefKind;
use basaka_core::lane::LaneDisplayConfig;
use basaka_core::merge::{MergeGateState, MergeStrategy};
use basaka_core::worktree::HeadState;
use basaka_engine::{EventStore, NewEvent};
use common::TempDir;

fn repo_opened(root: &std::path::Path) -> NewEvent {
    NewEvent::engine(EventPayload::RepoOpened(RepoOpenedPayload {
        root_path: root.to_path_buf(),
        git_dir: root.join(".git"),
        common_dir: root.join(".git"),
        is_bare: false,
        is_unborn: false,
        git_version: "2.55.0".into(),
        problem: None,
    }))
    .with_repo("r_test")
}

fn ref_updated(name: &str, old: Option<&str>, new: Option<&str>) -> NewEvent {
    NewEvent::engine(EventPayload::RefUpdated(RefUpdatedPayload {
        ref_name: name.into(),
        old_oid: old.map(str::to_string),
        new_oid: new.map(str::to_string),
        kind: RefKind::Branch,
    }))
    .with_repo("r_test")
}

fn branch_head(oid: &str) -> HeadState {
    HeadState::Branch {
        ref_name: "refs/heads/main".into(),
        oid: oid.into(),
    }
}

fn worktree_created(id: &str, path: &str, oid: &str) -> NewEvent {
    NewEvent::engine(EventPayload::WorktreeCreated(WorktreeCreatedPayload {
        worktree_id: id.into(),
        path: path.into(),
        branch: Some("refs/heads/main".into()),
        head: branch_head(oid),
    }))
    .with_repo("r_test")
    .with_worktree(id)
}

fn sample_events(root: &std::path::Path) -> Vec<NewEvent> {
    vec![
        repo_opened(root),
        ref_updated("refs/heads/main", None, Some("aaaa")),
        worktree_created("w_main", "/tmp/repo", "aaaa"),
        worktree_created("w_side", "/tmp/repo-side", "aaaa"),
        NewEvent::engine(EventPayload::WorktreeHeadChanged(
            WorktreeHeadChangedPayload {
                worktree_id: "w_side".into(),
                head: branch_head("bbbb"),
                previous_head: branch_head("aaaa"),
            },
        ))
        .with_repo("r_test")
        .with_worktree("w_side"),
        NewEvent::engine(EventPayload::WorktreeDirtyChanged(
            WorktreeDirtyChangedPayload {
                worktree_id: "w_side".into(),
                dirty: true,
                staged: 1,
                unstaged: 2,
                untracked: 3,
                conflicted: 0,
            },
        ))
        .with_repo("r_test")
        .with_worktree("w_side"),
        ref_updated("refs/heads/main", Some("aaaa"), Some("bbbb")),
        ref_updated("refs/heads/topic", None, Some("cccc")),
        NewEvent::engine(EventPayload::WorktreeRemoved(WorktreeRemovedPayload {
            worktree_id: "w_side".into(),
            path: "/tmp/repo-side".into(),
        }))
        .with_repo("r_test")
        .with_worktree("w_side"),
        ref_updated("refs/heads/topic", Some("cccc"), None),
        NewEvent::engine(EventPayload::MergeGateCreated(MergeGateCreatedPayload {
            gate_id: "g1".into(),
            source_ref: "refs/heads/feat".into(),
            target_ref: "refs/heads/main".into(),
            strategy: MergeStrategy::MergeCommit,
        }))
        .with_repo("r_test"),
        NewEvent::engine(EventPayload::MergeGateReady(MergeGateReadyPayload {
            gate_id: "g1".into(),
            failure_code: None,
        }))
        .with_repo("r_test"),
        NewEvent::engine(EventPayload::MergeGateApproved(MergeGateApprovedPayload {
            gate_id: "g1".into(),
            approved_by: "human".into(),
        }))
        .with_repo("r_test"),
        NewEvent::engine(EventPayload::MergeGateMerged(MergeGateMergedPayload {
            gate_id: "g1".into(),
            result_oid: "dddd".into(),
            mode: basaka_core::event::MergeMode::WorktreeMerge,
        }))
        .with_repo("r_test"),
    ]
}

#[test]
fn open_fresh_store_has_zero_seq() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    assert_eq!(store.latest_seq().unwrap(), 0);
    assert!(store.replay(1, 10).unwrap().is_empty());
    let snapshot = store.resync(None).unwrap();
    assert_eq!(snapshot.latest_seq, 0);
    assert!(snapshot.repos.is_empty());
}

#[test]
fn append_assigns_monotonic_seq_and_unique_ids() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let root = temp.path();
    let mut seqs = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for payload in [
        repo_opened(root),
        ref_updated("refs/heads/main", None, Some("aaaa")),
        worktree_created("w1", "/tmp/repo", "aaaa"),
    ] {
        let env = store.append(payload).unwrap();
        seqs.push(env.seq);
        assert!(ids.insert(env.id.clone()), "duplicate event id");
        assert_eq!(env.version, 1);
    }
    assert_eq!(seqs, vec![1, 2, 3]);
    assert_eq!(store.latest_seq().unwrap(), 3);
    assert_eq!(store.replay(1, 3).unwrap().len(), 3);
}

#[test]
fn exact_dedupe_returns_existing_event_without_new_row() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let event = NewEvent::new(
        EventSource::Hook,
        EventPayload::RepoScanCompleted(basaka_core::event::RepoScanCompletedPayload {
            trigger: basaka_core::worktree::ScanTrigger::Watcher,
            changed_count: 0,
        }),
    )
    .with_repo("r_test")
    .with_source_event_id("hook-1")
    .with_dedup(DedupKind::Exact);

    let first = store.append(event.clone()).unwrap();
    let second = store.append(event.clone()).unwrap();
    assert_eq!(first.seq, second.seq);
    assert_eq!(first.id, second.id);
    assert_eq!(store.latest_seq().unwrap(), 1);

    // Same source_event_id from another producer is not a duplicate.
    let mut other = event;
    other.source = EventSource::Transcript;
    let third = store.append(other).unwrap();
    assert_eq!(third.seq, 2);
    assert_ne!(third.id, first.id);
}

#[test]
fn replay_and_events_since_bounds() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    for i in 0..5 {
        let mut event = ref_updated("refs/heads/main", None, Some(&format!("{i:040}")));
        event.source_event_id = Some(format!("ev-{i}"));
        store.append(event).unwrap();
    }
    let replay: Vec<i64> = store
        .replay(2, 4)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(replay, vec![2, 3, 4]);

    let since: Vec<i64> = store
        .events_since(3, 10)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(since, vec![4, 5]);

    let limited: Vec<i64> = store
        .events_since(0, 2)
        .unwrap()
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(limited, vec![1, 2]);

    // Payload survives the round trip.
    let first = &store.replay(1, 1).unwrap()[0];
    match &first.payload {
        EventPayload::RefUpdated(p) => {
            assert_eq!(p.ref_name, "refs/heads/main");
            assert_eq!(
                p.new_oid.as_deref(),
                Some("0000000000000000000000000000000000000000")
            );
        }
        other => panic!("unexpected payload {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_receives_committed_events() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let mut rx = store.subscribe();
    let env = store
        .append(ref_updated("refs/heads/main", None, Some("aaaa")))
        .unwrap();
    let received = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, env);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broadcast_preserves_seq_order_under_concurrent_appends() {
    const THREADS: usize = 4;
    const PER_THREAD: usize = 40;

    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let mut rx = store.subscribe();
    let mut handles = Vec::new();
    for thread in 0..THREADS {
        let store = store.clone();
        handles.push(std::thread::spawn(move || {
            for n in 0..PER_THREAD {
                store
                    .append(ref_updated(
                        "refs/heads/main",
                        None,
                        Some(&format!("{thread:x}{n:04x}")),
                    ))
                    .unwrap();
            }
        }));
    }
    let total = THREADS * PER_THREAD;
    let mut received = Vec::with_capacity(total);
    for _ in 0..total {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for broadcast event")
            .expect("broadcast channel closed");
        received.push(event.seq);
    }
    for handle in handles {
        handle.join().unwrap();
    }

    let mut sorted = received.clone();
    sorted.sort_unstable();
    assert_eq!(
        received, sorted,
        "broadcast order must match strictly increasing seq order"
    );
}

#[test]
fn projection_updates_and_resync_returns_rows() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    for event in sample_events(temp.path()) {
        store.append(event).unwrap();
    }
    let snapshot = store.resync(Some("r_test")).unwrap();
    assert_eq!(snapshot.repos.len(), 1);
    assert_eq!(snapshot.repos[0].id, "r_test");
    assert!(!snapshot.repos[0].is_bare);

    // w_side was removed; only w_main remains with head updated by main ref?
    // (head_changed only applied to w_side, so w_main keeps "aaaa").
    assert_eq!(snapshot.worktrees.len(), 1);
    assert_eq!(snapshot.worktrees[0].id, "w_main");
    assert_eq!(snapshot.worktrees[0].head, branch_head("aaaa"));

    // topic ref was added then deleted; main moved to bbbb.
    assert_eq!(snapshot.refs.len(), 1);
    assert_eq!(snapshot.refs[0].name, "refs/heads/main");
    assert_eq!(snapshot.refs[0].target_oid, "bbbb");

    assert_eq!(snapshot.merge_gates.len(), 1);
    let gate = &snapshot.merge_gates[0];
    assert_eq!(gate.id, "g1");
    assert_eq!(gate.state, MergeGateState::Merged);
    assert_eq!(gate.approved_by.as_deref(), Some("human"));
    assert_eq!(gate.result_oid.as_deref(), Some("dddd"));
}

#[test]
fn dirty_and_head_projection_updates() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    store
        .append(worktree_created("w1", "/tmp/w1", "aaaa"))
        .unwrap();
    store
        .append(
            NewEvent::engine(EventPayload::WorktreeHeadChanged(
                WorktreeHeadChangedPayload {
                    worktree_id: "w1".into(),
                    head: branch_head("bbbb"),
                    previous_head: branch_head("aaaa"),
                },
            ))
            .with_repo("r_test"),
        )
        .unwrap();
    store
        .append(
            NewEvent::engine(EventPayload::WorktreeDirtyChanged(
                WorktreeDirtyChangedPayload {
                    worktree_id: "w1".into(),
                    dirty: true,
                    staged: 1,
                    unstaged: 2,
                    untracked: 3,
                    conflicted: 0,
                },
            ))
            .with_repo("r_test"),
        )
        .unwrap();
    let rows = store.worktrees("r_test").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].head, branch_head("bbbb"));
    assert!(rows[0].dirty);
    assert_eq!(
        (rows[0].staged, rows[0].unstaged, rows[0].untracked),
        (1, 2, 3)
    );
}

#[test]
fn rebuild_matches_incremental_and_preserves_display_config() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    for event in sample_events(temp.path()) {
        store.append(event).unwrap();
    }
    let config = LaneDisplayConfig {
        key: "wt:w_main+ref:refs/heads/main".into(),
        title: Some("Main".into()),
        color: Some("#112233".into()),
        order: Some(3),
        hidden: false,
    };
    store.set_lane_display("r_test", &config).unwrap();

    let before = store.resync(None).unwrap();
    let replayed = store.rebuild().unwrap();
    assert_eq!(replayed, before.latest_seq as usize);
    let after = store.resync(None).unwrap();
    assert_eq!(
        before, after,
        "rebuild must reproduce the incremental projection"
    );

    // Display config is user state, not event-derived.
    let configs = store.lane_display_configs("r_test").unwrap();
    assert_eq!(configs, vec![config]);
    assert!(store
        .remove_lane_display("r_test", "wt:w_main+ref:refs/heads/main")
        .unwrap());
    assert!(store.lane_display_configs("r_test").unwrap().is_empty());
}

#[test]
fn reopen_keeps_events_and_rebuilds_on_version_mismatch() {
    let temp = TempDir::new();
    let db = temp.path().join("state.db");
    {
        let store = EventStore::open(&db).unwrap();
        for event in sample_events(temp.path()) {
            store.append(event).unwrap();
        }
    }
    let store = EventStore::open(&db).unwrap();
    assert_eq!(store.latest_seq().unwrap(), 14);
    assert_eq!(store.repos().unwrap().len(), 1);
    assert_eq!(store.refs("r_test").unwrap().len(), 1);

    // Simulate a projection version bump: next open replays the log.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("DELETE FROM worktrees", []).unwrap();
        conn.execute(
            "UPDATE meta SET value = '0' WHERE key = 'projection_version'",
            [],
        )
        .unwrap();
    }
    let store = EventStore::open(&db).unwrap();
    assert_eq!(store.worktrees("r_test").unwrap().len(), 1);
    assert_eq!(store.refs("r_test").unwrap().len(), 1);
}
