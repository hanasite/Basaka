mod common;

use std::time::Duration;

use basaka_core::event::{EventPayload, GraphLoadedPayload};
use basaka_core::worktree::{ScanTrigger, WorktreeBranch, WorktreeCreateSpec};
use basaka_engine::RepoService;
use common::TestRepo;

fn payload_types(events: &[basaka_core::event::EventEnvelope]) -> Vec<&'static str> {
    events.iter().map(|e| e.payload.event_type()).collect()
}

#[tokio::test]
async fn open_emits_repo_opened_and_baseline_projection() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let events = service
        .store()
        .replay(1, service.store().latest_seq().unwrap())
        .unwrap();
    assert_eq!(events[0].payload.event_type(), "repo.opened");
    match &events[0].payload {
        EventPayload::RepoOpened(p) => {
            assert!(!p.is_bare);
            assert!(!p.is_unborn);
            assert!(p.root_path.ends_with("repo"));
        }
        other => panic!("unexpected payload {other:?}"),
    }
    assert_eq!(events[0].repo_id.as_deref(), Some(service.repo_id()));

    let types = payload_types(&events);
    assert!(types.contains(&"ref.updated"));
    assert!(types.contains(&"worktree.created"));
    assert_eq!(
        events.last().unwrap().payload.event_type(),
        "repo.scan_completed"
    );

    let snapshot = service.store().resync(Some(service.repo_id())).unwrap();
    assert_eq!(snapshot.repos.len(), 1);
    assert_eq!(snapshot.refs.len(), 1);
    assert_eq!(snapshot.refs[0].name, "refs/heads/main");
    assert_eq!(snapshot.worktrees.len(), 1);
    assert!(!snapshot.worktrees[0].dirty);
}

#[tokio::test]
async fn external_commit_is_detected_by_scan_now() {
    let repo = TestRepo::with_initial_commit();
    let old_oid = repo.head_oid();
    let service = RepoService::open(repo.path()).await.unwrap();
    let baseline = service.store().latest_seq().unwrap();

    let new_oid = repo.commit_file("next.txt", "next\n", "external commit");
    assert_ne!(old_oid, new_oid);

    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    let after = service
        .store()
        .replay(baseline + 1, service.store().latest_seq().unwrap())
        .unwrap();
    assert_eq!(report.changed_count, 3);

    let ref_events: Vec<_> = after
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::RefUpdated(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(ref_events.len(), 1);
    assert_eq!(ref_events[0].ref_name, "refs/heads/main");
    assert_eq!(ref_events[0].old_oid.as_deref(), Some(old_oid.as_str()));
    assert_eq!(ref_events[0].new_oid.as_deref(), Some(new_oid.as_str()));

    let commit_events: Vec<_> = after
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::CommitCreated(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(commit_events.len(), 1);
    assert_eq!(commit_events[0].oid, new_oid);
    assert_eq!(commit_events[0].parents, vec![old_oid.clone()]);
    assert_eq!(commit_events[0].subject, "external commit");
    assert!(commit_events[0]
        .refs
        .contains(&"refs/heads/main".to_string()));

    let head_events: Vec<_> = after
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeHeadChanged(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(head_events.len(), 1);
    assert_eq!(head_events[0].previous_head.oid(), Some(old_oid.as_str()));
    assert_eq!(head_events[0].head.oid(), Some(new_oid.as_str()));

    let scan_event = after.last().unwrap();
    match &scan_event.payload {
        EventPayload::RepoScanCompleted(p) => {
            assert_eq!(p.trigger, ScanTrigger::Manual);
            assert_eq!(p.changed_count, 3);
        }
        other => panic!("unexpected payload {other:?}"),
    }
    assert_eq!(
        service.store().refs(service.repo_id()).unwrap()[0].target_oid,
        new_oid
    );

    // Nothing changed: next scan emits only scan_completed.
    let quiet = service.scan_now(ScanTrigger::Periodic).await.unwrap();
    assert_eq!(quiet.changed_count, 0);
    assert_eq!(payload_types(&quiet.events), vec!["repo.scan_completed"]);
}

#[tokio::test]
async fn dirty_worktree_changes_emit_dirty_events() {
    let repo = TestRepo::new();
    let service = RepoService::open(repo.path()).await.unwrap();

    repo.write_file("notes.txt", "draft\n");
    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    let dirty: Vec<_> = report
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeDirtyChanged(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(dirty.len(), 1);
    assert!(dirty[0].dirty);
    assert_eq!(dirty[0].untracked, 1);
    assert_eq!(dirty[0].staged, 0);
    let row = &service.store().worktrees(service.repo_id()).unwrap()[0];
    assert!(row.dirty);
    assert_eq!(row.untracked, 1);

    repo.git_ok(&["add", "--", "notes.txt"]);
    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    let dirty: Vec<_> = report
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeDirtyChanged(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].staged, 1);
    assert_eq!(dirty[0].untracked, 0);

    repo.git_ok(&["commit", "-q", "-m", "first"]);
    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    let dirty: Vec<_> = report
        .events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeDirtyChanged(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(dirty.len(), 1);
    assert!(!dirty[0].dirty);
    assert_eq!(
        (dirty[0].staged, dirty[0].unstaged, dirty[0].untracked),
        (0, 0, 0)
    );
    // Unborn repo becomes born: ref.updated + head_changed + commit.created.
    let types = payload_types(&report.events);
    assert!(types.contains(&"ref.updated"));
    assert!(types.contains(&"worktree.head_changed"));
    assert!(types.contains(&"commit.created"));
}

#[tokio::test]
async fn worktree_create_and_remove_emit_events() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let wt_path = repo.sibling("wt-feat");
    let spec = WorktreeCreateSpec {
        branch: WorktreeBranch::New("feat".into()),
        start_ref: None,
    };
    let created = service.worktree_create(&wt_path, spec).await.unwrap();
    assert_eq!(
        created.branch_checked_out.as_deref(),
        Some("refs/heads/feat")
    );

    let events = service
        .store()
        .replay(1, service.store().latest_seq().unwrap())
        .unwrap();
    let created_events: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeCreated(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(created_events.len(), 2);
    let feat_created = created_events
        .iter()
        .find(|p| p.worktree_id == created.id)
        .expect("feat worktree.created event");
    assert_eq!(feat_created.branch.as_deref(), Some("refs/heads/feat"));
    assert_eq!(feat_created.path, created.path);
    assert_eq!(feat_created.head, created.head);

    let feat_ref = service
        .store()
        .refs(service.repo_id())
        .unwrap()
        .into_iter()
        .find(|r| r.name == "refs/heads/feat")
        .expect("feat ref projected");
    assert_eq!(feat_ref.target_oid, created.head.oid().unwrap());

    assert_eq!(
        service.store().worktrees(service.repo_id()).unwrap().len(),
        2
    );

    // An external commit in the linked worktree moves its ref and head.
    TestRepo::write_file_in(&wt_path, "feat.txt", "feature\n");
    TestRepo::git_ok_in(&wt_path, &["add", "--", "feat.txt"]);
    TestRepo::git_ok_in(&wt_path, &["commit", "-q", "-m", "feat commit"]);
    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    let types = payload_types(&report.events);
    assert!(types.contains(&"ref.updated"));
    assert!(types.contains(&"worktree.head_changed"));
    assert!(types.contains(&"commit.created"));

    service.worktree_remove(&wt_path, false).await.unwrap();
    let events = service
        .store()
        .replay(1, service.store().latest_seq().unwrap())
        .unwrap();
    let removed: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::WorktreeRemoved(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].worktree_id, created.id);
    assert_eq!(
        service.store().worktrees(service.repo_id()).unwrap().len(),
        1
    );
    // The branch survives worktree removal.
    assert!(service
        .store()
        .refs(service.repo_id())
        .unwrap()
        .iter()
        .any(|r| r.name == "refs/heads/feat"));
}

#[tokio::test]
async fn write_ops_verify_snapshot_and_report_conflict() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    repo.commit_file("drift.txt", "drift\n", "external drift");

    let wt_path = repo.sibling("wt-late");
    let spec = WorktreeCreateSpec {
        branch: WorktreeBranch::New("late".into()),
        start_ref: None,
    };
    let err = service
        .worktree_create(&wt_path, spec.clone())
        .await
        .unwrap_err();
    assert_eq!(err.code(), "CONFLICT_STATE_CHANGED");
    assert!(!wt_path.exists());

    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let created = service.worktree_create(&wt_path, spec).await.unwrap();
    assert_eq!(
        created.branch_checked_out.as_deref(),
        Some("refs/heads/late")
    );
}

#[tokio::test]
async fn lock_file_contention_returns_git_busy() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let lock_path = service.lock_file_path();
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let live_pid = std::process::id();
    std::fs::write(&lock_path, format!("{live_pid}\n1700000000\n")).unwrap();

    let err = service.scan_now(ScanTrigger::Manual).await.unwrap_err();
    assert_eq!(err.code(), "GIT_BUSY");

    let spec = WorktreeCreateSpec {
        branch: WorktreeBranch::New("blocked".into()),
        start_ref: None,
    };
    let err = service
        .worktree_create(&repo.sibling("wt-blocked"), spec)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "GIT_BUSY");

    std::fs::remove_file(&lock_path).unwrap();
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    // The transient lock file is cleaned up after a successful operation.
    assert!(!lock_path.exists());
}

#[tokio::test]
async fn stale_lock_from_dead_pid_is_recovered() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let lock_path = service.lock_file_path();
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    // u32::MAX is never a valid live pid on the test platforms.
    std::fs::write(&lock_path, format!("{}\n1700000000\n", u32::MAX)).unwrap();

    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    assert_eq!(report.changed_count, 0);
    assert!(
        !lock_path.exists(),
        "stale lock removed and guard cleaned up"
    );

    // Explicit recovery helper reports false for a live owner, true for dead.
    std::fs::write(&lock_path, format!("{}\n1700000000\n", u32::MAX)).unwrap();
    assert!(service.recover_stale_lock().unwrap());
    assert!(!lock_path.exists());
    std::fs::write(&lock_path, format!("{}\n1700000000\n", std::process::id())).unwrap();
    assert!(!service.recover_stale_lock().unwrap());
    assert!(lock_path.exists());
    std::fs::remove_file(&lock_path).unwrap();
}

#[tokio::test]
async fn periodic_reconciliation_detects_external_commit() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let handle = service.spawn_reconciliation(Duration::from_millis(100));

    let new_oid = repo.commit_file("periodic.txt", "p\n", "periodic commit");
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let latest = service.store().latest_seq().unwrap();
            let events = service.store().replay(1, latest).unwrap();
            if events
                .iter()
                .any(|e| matches!(&e.payload, EventPayload::CommitCreated(p) if p.oid == new_oid))
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(found);
    handle.abort();

    let events = service
        .store()
        .replay(1, service.store().latest_seq().unwrap())
        .unwrap();
    let scan_triggers: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::RepoScanCompleted(p) => Some(p.trigger),
            _ => None,
        })
        .collect();
    assert!(scan_triggers.contains(&ScanTrigger::Periodic));
}

#[tokio::test]
async fn watcher_triggers_scan_on_worktree_change() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let _watcher =
        basaka_engine::start_watcher_with_debounce(&service, Duration::from_millis(100)).unwrap();

    repo.write_file("watched.txt", "x\n");
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let latest = service.store().latest_seq().unwrap();
            let events = service.store().replay(1, latest).unwrap();
            let dirty = events.iter().any(
                |e| matches!(&e.payload, EventPayload::WorktreeDirtyChanged(p) if p.untracked == 1),
            );
            let watcher_scan = events.iter().any(|e| {
                matches!(
                    &e.payload,
                    EventPayload::RepoScanCompleted(p) if p.trigger == ScanTrigger::Watcher
                )
            });
            if dirty && watcher_scan {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(found);
}

#[tokio::test]
async fn watcher_sees_index_files_and_repos_under_target_dist_ancestors() {
    let repo = TestRepo::with_initial_commit_nested("dist/target/repo");
    let service = RepoService::open(repo.path()).await.unwrap();
    let _watcher =
        basaka_engine::start_watcher_with_debounce(&service, Duration::from_millis(100)).unwrap();

    repo.write_file("index.js", "console.log(1)\n");
    repo.write_file("src/index.html", "<p>hi</p>\n");
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let latest = service.store().latest_seq().unwrap();
            let events = service.store().replay(1, latest).unwrap();
            let saw_watcher = events.iter().any(|e| {
                matches!(
                    &e.payload,
                    EventPayload::RepoScanCompleted(p) if p.trigger == ScanTrigger::Watcher
                )
            });
            let row = &service.store().worktrees(service.repo_id()).unwrap()[0];
            if saw_watcher && row.untracked >= 2 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(found);
}

#[tokio::test]
async fn graph_page_returns_commits_and_emits_graph_loaded() {
    let repo = TestRepo::with_initial_commit();
    repo.commit_file("second.txt", "2\n", "second");
    let service = RepoService::open(repo.path()).await.unwrap();

    let page = service.graph_page(None, 10, 0).await.unwrap();
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].subject, "second");
    assert_eq!(page[1].subject, "initial");

    let paged = service.graph_page(None, 1, 0).await.unwrap();
    assert_eq!(paged.len(), 1);

    let events = service
        .store()
        .replay(1, service.store().latest_seq().unwrap())
        .unwrap();
    let loaded: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::GraphLoaded(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].tip_count, 1);
    assert_eq!(loaded[0].new_commit_count, 2);
    assert_eq!(loaded[1].new_commit_count, 1);
    let _ = GraphLoadedPayload {
        tip_count: 0,
        new_commit_count: 0,
        cursor: None,
    };
}

#[tokio::test]
async fn projection_rebuild_matches_service_incremental_state() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    repo.commit_file("a.txt", "a\n", "a");
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let wt_path = repo.sibling("wt-rebuild");
    let spec = WorktreeCreateSpec {
        branch: WorktreeBranch::New("rebuild".into()),
        start_ref: None,
    };
    service.worktree_create(&wt_path, spec).await.unwrap();
    TestRepo::write_file_in(&wt_path, "dirty.txt", "x\n");
    service.scan_now(ScanTrigger::Manual).await.unwrap();

    let before = service.store().resync(None).unwrap();
    let commits_before = service.store().commits(service.repo_id()).unwrap();
    let applied = service.store().rebuild().unwrap();
    assert_eq!(applied, before.latest_seq as usize);
    let after = service.store().resync(None).unwrap();
    assert_eq!(before, after);
    assert_eq!(
        commits_before,
        service.store().commits(service.repo_id()).unwrap()
    );
    assert_eq!(after.worktrees.len(), 2);
    assert_eq!(after.refs.len(), 2);
    assert!(after.worktrees.iter().any(|w| w.dirty));
}

#[tokio::test]
async fn external_checkout_updates_branch_checked_out() {
    let repo = TestRepo::with_initial_commit();
    let service = RepoService::open(repo.path()).await.unwrap();
    let wid = service.store().worktrees(service.repo_id()).unwrap()[0]
        .id
        .clone();
    assert_eq!(
        service.store().worktrees(service.repo_id()).unwrap()[0]
            .branch_checked_out
            .as_deref(),
        Some("refs/heads/main")
    );

    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let row = service.store().worktrees(service.repo_id()).unwrap()[0].clone();
    assert_eq!(row.id, wid);
    assert_eq!(row.branch_checked_out.as_deref(), Some("refs/heads/feat"));
    assert_eq!(
        service
            .store()
            .resync(Some(service.repo_id()))
            .unwrap()
            .worktrees[0]
            .branch_checked_out
            .as_deref(),
        Some("refs/heads/feat")
    );

    repo.git_ok(&["checkout", "-q", "main"]);
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let row = service.store().worktrees(service.repo_id()).unwrap()[0].clone();
    assert_eq!(row.branch_checked_out.as_deref(), Some("refs/heads/main"));

    repo.git_ok(&["checkout", "-q", "--detach", "HEAD"]);
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let row = service.store().worktrees(service.repo_id()).unwrap()[0].clone();
    assert_eq!(row.branch_checked_out, None);

    let before = service.store().resync(None).unwrap();
    service.store().rebuild().unwrap();
    assert_eq!(before, service.store().resync(None).unwrap());
}

#[tokio::test]
async fn checkout_back_and_forth_does_not_reemit_known_commits() {
    let repo = TestRepo::with_initial_commit();
    let first = repo.head_oid();
    let service = RepoService::open(repo.path()).await.unwrap();

    // Branch feat stays at the first commit; main advances.
    repo.git_ok(&["branch", "feat", &first]);
    let second = repo.commit_file("main.txt", "m\n", "main commit");
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    let commit_created = |service: &RepoService, oid: &str| -> usize {
        service
            .store()
            .replay(1, service.store().latest_seq().unwrap())
            .unwrap()
            .iter()
            .filter(|e| matches!(&e.payload, EventPayload::CommitCreated(p) if p.oid == oid))
            .count()
    };
    assert_eq!(commit_created(&service, &second), 1);

    repo.git_ok(&["checkout", "-q", "feat"]);
    service.scan_now(ScanTrigger::Manual).await.unwrap();
    repo.git_ok(&["checkout", "-q", "main"]);
    let report = service.scan_now(ScanTrigger::Manual).await.unwrap();
    assert_eq!(commit_created(&service, &second), 1);
    let types = payload_types(&report.events);
    assert!(types.contains(&"worktree.head_changed"));
    assert!(!types.contains(&"commit.created"));

    assert_eq!(service.store().commits(service.repo_id()).unwrap().len(), 1);
}
