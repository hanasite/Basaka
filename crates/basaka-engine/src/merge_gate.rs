//! MergeGate state machine, preflight revalidation, execution (worktree merge
//! and CAS ref update) and crash recovery.
//!
//! Every persisted transition appends an event and stores the full gate
//! record (`MergeGateRecord`) in the same SQLite transaction.

use basaka_core::event::{
    EventPayload, MergeGateApprovedPayload, MergeGateCancelledPayload, MergeGateConflictPayload,
    MergeGateCreatedPayload, MergeGateFailedPayload, MergeGateMergedPayload,
    MergeGateMergingPayload, MergeGatePreflightedPayload, MergeGateReadyPayload,
    MergeGateRecoveredPayload, MergeGateRejectedPayload, MergeGateStalePayload, MergeIntent,
    MergeMode,
};
use basaka_core::merge::{
    MergeFailure, MergeGate, MergeGateState, MergeStrategy, PreflightSnapshot,
};
use basaka_core::worktree::ScanTrigger;
use basaka_core::{BasakaError, Result};
use basaka_git::CmdOutput;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::service::RepoService;
use crate::store::NewEvent;

/// Engine-side persisted gate record. `MergeGate` is the domain view; the
/// intent is needed for crash recovery and `notes` carries recovery hints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeGateRecord {
    pub gate: MergeGate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<MergeIntent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

enum WorktreeAction {
    FfOnly,
    MergeCommit { message: String, date: String },
    Squash { message: String, date: String },
}

enum Resolution {
    Merged(String, MergeMode),
    Failed(String),
    Stale(String),
}

impl RepoService {
    pub async fn merge_create(
        &self,
        source_ref: &str,
        target_ref: &str,
        strategy: MergeStrategy,
    ) -> Result<MergeGate> {
        let source_ref = source_ref.to_string();
        let target_ref = target_ref.to_string();
        self.run_locked(move |service| create_locked(service, &source_ref, &target_ref, strategy))
            .await
    }

    /// Single-call `merge.preflight` from GIT_ENGINE_SPEC section 9: create a
    /// gate and run its preflight under one lock acquisition.
    pub async fn merge_preflight_new(
        &self,
        source_ref: &str,
        target_ref: &str,
        strategy: MergeStrategy,
    ) -> Result<MergeGate> {
        let source_ref = source_ref.to_string();
        let target_ref = target_ref.to_string();
        self.run_locked(move |service| {
            let gate = create_locked(service, &source_ref, &target_ref, strategy)?;
            preflight_locked(service, &gate.id)
        })
        .await
    }

    pub async fn merge_preflight(&self, gate_id: &str) -> Result<MergeGate> {
        let gate_id = gate_id.to_string();
        self.run_locked(move |service| preflight_locked(service, &gate_id))
            .await
    }

    pub async fn merge_approve(&self, gate_id: &str, approved_by: &str) -> Result<MergeGate> {
        let gate_id = gate_id.to_string();
        let approved_by = approved_by.to_string();
        self.run_locked(move |service| approve_locked(service, &gate_id, &approved_by))
            .await
    }

    pub async fn merge_execute(&self, gate_id: &str) -> Result<MergeGate> {
        let gate_id = gate_id.to_string();
        self.run_locked(move |service| execute_locked(service, &gate_id))
            .await
    }

    pub async fn merge_cancel(&self, gate_id: &str) -> Result<MergeGate> {
        let gate_id = gate_id.to_string();
        self.run_locked(move |service| {
            let mut record = load_record(service, &gate_id)?;
            if !MergeGateState::can_transition(record.gate.state, MergeGateState::Cancelled) {
                return Err(BasakaError::ConflictStateChanged);
            }
            record.intent = None;
            let id = record.gate.id.clone();
            write_transition(
                service,
                &mut record,
                MergeGateState::Cancelled,
                EventPayload::MergeGateCancelled(MergeGateCancelledPayload { gate_id: id }),
            )
        })
        .await
    }

    pub async fn merge_reject(&self, gate_id: &str, reason: Option<&str>) -> Result<MergeGate> {
        let gate_id = gate_id.to_string();
        let reason = reason.map(str::to_string);
        self.run_locked(move |service| {
            let mut record = load_record(service, &gate_id)?;
            if !MergeGateState::can_transition(record.gate.state, MergeGateState::Rejected) {
                return Err(BasakaError::ConflictStateChanged);
            }
            record.intent = None;
            let id = record.gate.id.clone();
            write_transition(
                service,
                &mut record,
                MergeGateState::Rejected,
                EventPayload::MergeGateRejected(MergeGateRejectedPayload {
                    gate_id: id,
                    reason,
                }),
            )
        })
        .await
    }

    pub async fn merge_get(&self, gate_id: &str) -> Result<Option<MergeGate>> {
        let gate_id = gate_id.to_string();
        self.run_blocking(move |service| {
            match service.store().merge_gate_record_json(&gate_id)? {
                Some(raw) => {
                    let record: MergeGateRecord = serde_json::from_str(&raw)?;
                    Ok(Some(record.gate))
                }
                None => Ok(None),
            }
        })
        .await
    }

    pub async fn merge_list(&self) -> Result<Vec<MergeGate>> {
        self.run_blocking(|service| {
            let raws = service.store().merge_gate_record_jsons(service.repo_id())?;
            let mut gates = Vec::with_capacity(raws.len());
            for raw in raws {
                let record: MergeGateRecord = serde_json::from_str(&raw)?;
                gates.push(record.gate);
            }
            Ok(gates)
        })
        .await
    }

    /// Resolve gates left in `Merging` (or an interrupted `Recovered`) by a
    /// previous engine process. Called on service open.
    pub async fn recover_merge_gates(&self) -> Result<Vec<MergeGate>> {
        self.run_locked(recover_locked).await
    }
}

fn normalize_refs(source_ref: &str, target_ref: &str) -> Result<(String, String)> {
    let source_ref = normalize_ref(source_ref);
    let target_ref = normalize_ref(target_ref);
    if source_ref.trim().is_empty()
        || target_ref.trim().is_empty()
        || source_ref == "refs/heads/"
        || target_ref == "refs/heads/"
    {
        return Err(BasakaError::Internal(
            "source_ref and target_ref must be non-empty ref names".into(),
        ));
    }
    Ok((source_ref, target_ref))
}

fn create_locked(
    service: &RepoService,
    source_ref: &str,
    target_ref: &str,
    strategy: MergeStrategy,
) -> Result<MergeGate> {
    let (source_ref, target_ref) = normalize_refs(source_ref, target_ref)?;
    let now = utc_now();
    let id = format!("mg_{}", Uuid::new_v4().simple());
    let gate = MergeGate {
        id: id.clone(),
        repo_id: service.repo_id().to_string(),
        source_ref: source_ref.clone(),
        target_ref: target_ref.clone(),
        source_oid: None,
        target_oid: None,
        merge_base: None,
        strategy,
        snapshot: None,
        state: MergeGateState::Draft,
        created_at: now,
        updated_at: now,
        approved_by: None,
        result_oid: None,
        failure: None,
    };
    let record = MergeGateRecord {
        gate,
        intent: None,
        notes: Vec::new(),
    };
    let record_json = serde_json::to_string(&record)?;
    let event = NewEvent::engine(EventPayload::MergeGateCreated(MergeGateCreatedPayload {
        gate_id: id,
        source_ref,
        target_ref,
        strategy,
    }))
    .with_repo(service.repo_id().to_string());
    service.store().append_gate_event(
        event,
        &record.gate.id,
        &record.gate.repo_id,
        &record_json,
    )?;
    Ok(record.gate)
}

fn preflight_locked(service: &RepoService, gate_id: &str) -> Result<MergeGate> {
    let mut record = load_record(service, gate_id)?;
    let current = record.gate.state;
    if !MergeGateState::can_transition(current, MergeGateState::Preflight) {
        return Err(BasakaError::ConflictStateChanged);
    }

    let workdir = service.repo().cmd().cwd().to_path_buf();
    let snapshot = basaka_git::preflight(
        &workdir,
        &record.gate.source_ref,
        &record.gate.target_ref,
        record.gate.strategy,
    )?;
    let digest = basaka_git::snapshot_digest(&snapshot);
    let clean = snapshot.merge_tree.clean;
    let conflicts = snapshot.merge_tree.conflicts.clone();

    service.store().append(
        NewEvent::engine(EventPayload::MergeGatePreflighted(
            MergeGatePreflightedPayload {
                gate_id: gate_id.to_string(),
                clean,
                conflicts: conflicts.clone(),
                snapshot_digest: digest,
            },
        ))
        .with_repo(record.gate.repo_id.clone()),
    )?;

    record.gate.source_oid = Some(snapshot.source.oid.clone());
    record.gate.target_oid = Some(snapshot.target.oid.clone());
    record.gate.merge_base = Some(snapshot.merge_base.clone());
    record.gate.snapshot = Some(snapshot);
    record.gate.approved_by = None;
    record.gate.result_oid = None;
    record.gate.failure = None;
    record.intent = None;
    // Conceptual Preflight step; persisted only with the outcome event below.
    record.gate.state = MergeGateState::Preflight;

    if clean {
        write_transition(
            service,
            &mut record,
            MergeGateState::Ready,
            EventPayload::MergeGateReady(MergeGateReadyPayload {
                gate_id: gate_id.to_string(),
                failure_code: None,
            }),
        )
    } else {
        write_transition(
            service,
            &mut record,
            MergeGateState::Conflict,
            EventPayload::MergeGateConflict(MergeGateConflictPayload {
                gate_id: gate_id.to_string(),
                files: conflicts,
            }),
        )
    }
}

fn approve_locked(service: &RepoService, gate_id: &str, approved_by: &str) -> Result<MergeGate> {
    let mut record = load_record(service, gate_id)?;
    match record.gate.state {
        MergeGateState::Ready => {}
        MergeGateState::Conflict => return Err(BasakaError::MergeConflict),
        _ => return Err(BasakaError::ConflictStateChanged),
    }
    let stored = record
        .gate
        .snapshot
        .clone()
        .ok_or_else(|| BasakaError::Internal("ready merge gate has no snapshot".into()))?;
    let workdir = service.repo().cmd().cwd().to_path_buf();
    let fresh = match basaka_git::preflight(
        &workdir,
        &record.gate.source_ref,
        &record.gate.target_ref,
        record.gate.strategy,
    ) {
        Ok(fresh) => fresh,
        Err(err) => return stale_on_revalidation(service, record, gate_id, err),
    };
    let mut reasons = Vec::new();
    if basaka_git::snapshot_digest(&fresh) != basaka_git::snapshot_digest(&stored) {
        reasons = stale_reasons(&stored, &fresh);
    }
    if !fresh.merge_tree.clean {
        reasons.push("merge-tree now reports conflicts".into());
    }
    if !reasons.is_empty() {
        record.gate.failure = None;
        record.intent = None;
        return write_transition(
            service,
            &mut record,
            MergeGateState::Stale,
            EventPayload::MergeGateStale(MergeGateStalePayload {
                gate_id: gate_id.to_string(),
                reasons,
            }),
        );
    }
    record.gate.approved_by = Some(approved_by.to_string());
    record.gate.failure = None;
    write_transition(
        service,
        &mut record,
        MergeGateState::Approved,
        EventPayload::MergeGateApproved(MergeGateApprovedPayload {
            gate_id: gate_id.to_string(),
            approved_by: approved_by.to_string(),
        }),
    )
}

fn execute_locked(service: &RepoService, gate_id: &str) -> Result<MergeGate> {
    let mut record = load_record(service, gate_id)?;
    match record.gate.state {
        MergeGateState::Approved => {}
        MergeGateState::Conflict => return Err(BasakaError::MergeConflict),
        _ => return Err(BasakaError::ConflictStateChanged),
    }
    let stored = record
        .gate
        .snapshot
        .clone()
        .ok_or_else(|| BasakaError::Internal("approved merge gate has no snapshot".into()))?;
    let workdir = service.repo().cmd().cwd().to_path_buf();
    let fresh = match basaka_git::preflight(
        &workdir,
        &record.gate.source_ref,
        &record.gate.target_ref,
        record.gate.strategy,
    ) {
        Ok(fresh) => fresh,
        Err(err) => return stale_on_revalidation(service, record, gate_id, err),
    };
    let mut reasons = Vec::new();
    if basaka_git::snapshot_digest(&fresh) != basaka_git::snapshot_digest(&stored) {
        reasons = stale_reasons(&stored, &fresh);
    }
    if !fresh.merge_tree.clean {
        reasons.push("merge-tree now reports conflicts".into());
    }
    if !reasons.is_empty() {
        record.gate.failure = None;
        record.intent = None;
        return write_transition(
            service,
            &mut record,
            MergeGateState::Stale,
            EventPayload::MergeGateStale(MergeGateStalePayload {
                gate_id: gate_id.to_string(),
                reasons,
            }),
        );
    }
    execute_validated(service, record, fresh)
}

/// Execute an approved gate after revalidation succeeded.
///
/// Split out from `execute_locked` so tests can simulate a ref move between
/// revalidation and the CAS update (the engine lock does not block external
/// git operations).
fn execute_validated(
    service: &RepoService,
    mut record: MergeGateRecord,
    fresh: PreflightSnapshot,
) -> Result<MergeGate> {
    if record.gate.state != MergeGateState::Approved {
        return Err(BasakaError::ConflictStateChanged);
    }
    let gate_id = record.gate.id.clone();
    let source_ref = record.gate.source_ref.clone();
    let target_ref = record.gate.target_ref.clone();
    let strategy = record.gate.strategy;
    let source_oid = fresh.source.oid.clone();
    let target_oid = fresh.target.oid.clone();
    let merge_base = fresh.merge_base.clone();
    let tree_oid = fresh.merge_tree.tree_oid.clone();
    let workdir = service.repo().cmd().cwd().to_path_buf();

    let worktrees = match service.repo().list_worktrees() {
        Ok(worktrees) => worktrees,
        Err(err) => return stale_on_revalidation(service, record, &gate_id, err),
    };
    let target_wt = match fresh.target.checked_out_in.as_ref() {
        Some(id) => match worktrees.iter().find(|wt| &wt.id == id) {
            Some(wt) => Some(wt.clone()),
            None => {
                record.gate.failure = None;
                record.intent = None;
                return write_transition(
                    service,
                    &mut record,
                    MergeGateState::Stale,
                    EventPayload::MergeGateStale(MergeGateStalePayload {
                        gate_id,
                        reasons: vec![format!("target worktree {id} is no longer present")],
                    }),
                );
            }
        },
        None => None,
    };

    match target_wt {
        Some(wt) => {
            if wt.branch_checked_out.as_deref() != Some(target_ref.as_str()) {
                record.gate.failure = None;
                record.intent = None;
                return write_transition(
                    service,
                    &mut record,
                    MergeGateState::Stale,
                    EventPayload::MergeGateStale(MergeGateStalePayload {
                        gate_id,
                        reasons: vec![format!(
                            "target worktree {} is no longer on {}",
                            wt.path.display(),
                            target_ref
                        )],
                    }),
                );
            }
            let index = fresh.target.index;
            let working = fresh.target.working;
            let dirty = index.staged_count > 0
                || index.conflicted_count > 0
                || working.unstaged_count > 0
                || working.untracked_count > 0
                || working.dirty;
            if dirty {
                record.gate.failure = Some(MergeFailure {
                    error_code: BasakaError::WorktreeDirty.code().to_string(),
                    message: format!(
                        "target worktree {} has uncommitted changes",
                        wt.path.display()
                    ),
                });
                record.gate.approved_by = None;
                record.intent = None;
                return write_transition(
                    service,
                    &mut record,
                    MergeGateState::Ready,
                    EventPayload::MergeGateReady(MergeGateReadyPayload {
                        gate_id,
                        failure_code: Some(BasakaError::WorktreeDirty.code().to_string()),
                    }),
                );
            }

            if strategy == MergeStrategy::FastForward && merge_base != target_oid {
                let intent = fast_forward_intent(
                    target_ref,
                    target_oid.clone(),
                    source_oid.clone(),
                    Some(wt.id.clone()),
                );
                return fail_fast_forward(service, record, intent, &target_oid, &source_oid);
            }

            // Persist the expected structure (tree/parents/source), never a
            // predicted commit oid; hooks and commit.cleanup can change the
            // message and therefore the actual oid.
            let (intent, action) = match strategy {
                MergeStrategy::FastForward => (
                    fast_forward_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        Some(wt.id.clone()),
                    ),
                    WorktreeAction::FfOnly,
                ),
                MergeStrategy::MergeCommit => {
                    let date = fixed_date();
                    let message = merge_commit_message(&source_ref, &target_ref);
                    let intent = merge_commit_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        tree_oid.clone(),
                        Some(wt.id.clone()),
                    );
                    (intent, WorktreeAction::MergeCommit { message, date })
                }
                MergeStrategy::Squash => {
                    let date = fixed_date();
                    let message = squash_commit_message(&source_ref, &target_ref);
                    let intent = squash_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        tree_oid.clone(),
                        Some(wt.id.clone()),
                    );
                    (intent, WorktreeAction::Squash { message, date })
                }
            };
            record.intent = Some(intent.clone());
            write_transition(
                service,
                &mut record,
                MergeGateState::Merging,
                EventPayload::MergeGateMerging(MergeGateMergingPayload {
                    gate_id: gate_id.clone(),
                    intent: intent.clone(),
                }),
            )?;

            let outcome = match &action {
                WorktreeAction::FfOnly => basaka_git::git_merge_ff_only(&wt.path, &source_oid),
                WorktreeAction::MergeCommit { message, date } => {
                    basaka_git::git_merge_no_ff(&wt.path, &source_oid, message, date)
                }
                WorktreeAction::Squash { message, date } => {
                    match basaka_git::git_merge_squash(&wt.path, &source_oid, date) {
                        Ok(out) if out.code == 0 => basaka_git::git_commit(&wt.path, message, date),
                        other => other,
                    }
                }
            };
            let out = match outcome {
                Ok(out) => out,
                Err(err) => {
                    return finish_failure(
                        service,
                        record,
                        err.code(),
                        err.to_string(),
                        Some(&wt.path),
                        false,
                    );
                }
            };
            if out.code != 0 {
                let (code, message) = classify_output(&out, "git merge");
                let message = match &action {
                    WorktreeAction::Squash { .. } => format!(
                        "{message}; squash merge state may remain staged in {}",
                        wt.path.display()
                    ),
                    _ => message,
                };
                return finish_failure(service, record, &code, message, Some(&wt.path), true);
            }
            let actual = match basaka_git::current_ref_oid(&workdir, &target_ref)? {
                Some(oid) => oid,
                None => {
                    return finish_failure(
                        service,
                        record,
                        "COMMAND_FAILED",
                        format!("target ref {} is missing after merge", target_ref),
                        Some(&wt.path),
                        true,
                    );
                }
            };
            let head = basaka_git::current_ref_oid(&wt.path, "HEAD")?;
            if head.as_deref() != Some(actual.as_str()) {
                return finish_failure(
                    service,
                    record,
                    "COMMAND_FAILED",
                    format!(
                        "worktree HEAD is {}, target ref {} is {}",
                        head.as_deref().unwrap_or("<missing>"),
                        target_ref,
                        actual
                    ),
                    Some(&wt.path),
                    true,
                );
            }
            match shape_matches_intent(&workdir, &actual, &intent) {
                Ok(true) => {}
                Ok(false) => {
                    return finish_failure(
                        service,
                        record,
                        "COMMAND_FAILED",
                        format!(
                            "merge result {} does not match the preflight tree/parents (tree {}, parents {:?})",
                            actual, tree_oid, intent.expected_parents
                        ),
                        Some(&wt.path),
                        true,
                    );
                }
                Err(err) => {
                    return finish_failure(
                        service,
                        record,
                        err.code(),
                        err.to_string(),
                        Some(&wt.path),
                        true,
                    );
                }
            }
            finish_success(service, record, actual, MergeMode::WorktreeMerge)
        }
        None => {
            if strategy == MergeStrategy::FastForward && merge_base != target_oid {
                let intent =
                    fast_forward_intent(target_ref, target_oid.clone(), source_oid.clone(), None);
                return fail_fast_forward(service, record, intent, &target_oid, &source_oid);
            }
            let (intent, expected) = match strategy {
                MergeStrategy::FastForward => (
                    fast_forward_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        None,
                    ),
                    source_oid.clone(),
                ),
                MergeStrategy::MergeCommit => {
                    let message = merge_commit_message(&source_ref, &target_ref);
                    let expected = basaka_git::commit_tree(
                        &workdir,
                        &tree_oid,
                        &[&target_oid, &source_oid],
                        &message,
                        None,
                    )?;
                    let intent = merge_commit_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        tree_oid.clone(),
                        None,
                    );
                    (intent, expected)
                }
                MergeStrategy::Squash => {
                    let message = squash_commit_message(&source_ref, &target_ref);
                    let expected = basaka_git::commit_tree(
                        &workdir,
                        &tree_oid,
                        &[&target_oid],
                        &message,
                        None,
                    )?;
                    let intent = squash_intent(
                        target_ref.clone(),
                        target_oid.clone(),
                        source_oid.clone(),
                        tree_oid.clone(),
                        None,
                    );
                    (intent, expected)
                }
            };
            record.intent = Some(intent.clone());
            write_transition(
                service,
                &mut record,
                MergeGateState::Merging,
                EventPayload::MergeGateMerging(MergeGateMergingPayload {
                    gate_id: gate_id.clone(),
                    intent: intent.clone(),
                }),
            )?;

            let out =
                match basaka_git::update_ref_cas(&workdir, &target_ref, &expected, &target_oid) {
                    Ok(out) => out,
                    Err(err) => {
                        return finish_failure(
                            service,
                            record,
                            err.code(),
                            err.to_string(),
                            None,
                            false,
                        );
                    }
                };
            if out.code == 0 {
                let current = basaka_git::current_ref_oid(&workdir, &target_ref)?;
                if current.as_deref() != Some(expected.as_str()) {
                    let message = format!(
                        "target ref {} is {}, expected CAS result {}",
                        target_ref,
                        current.as_deref().unwrap_or("<missing>"),
                        expected
                    );
                    return finish_failure(service, record, "COMMAND_FAILED", message, None, true);
                }
                match shape_matches_intent(&workdir, &expected, &intent) {
                    Ok(true) => {}
                    Ok(false) => {
                        return finish_failure(
                            service,
                            record,
                            "COMMAND_FAILED",
                            format!(
                                "CAS result {} does not match the preflight tree/parents",
                                expected
                            ),
                            None,
                            true,
                        );
                    }
                    Err(err) => {
                        return finish_failure(
                            service,
                            record,
                            err.code(),
                            err.to_string(),
                            None,
                            true,
                        );
                    }
                }
                return finish_success(service, record, expected, MergeMode::CasRefUpdate);
            }
            let current = basaka_git::current_ref_oid(&workdir, &target_ref)?;
            if current.as_deref() != Some(target_oid.as_str()) {
                let reasons = vec![format!(
                    "target ref {} moved: expected {}, found {}",
                    target_ref,
                    target_oid,
                    current.as_deref().unwrap_or("<missing>")
                )];
                record.gate.failure = None;
                record.intent = None;
                return write_transition(
                    service,
                    &mut record,
                    MergeGateState::Stale,
                    EventPayload::MergeGateStale(MergeGateStalePayload { gate_id, reasons }),
                );
            }
            let (code, message) = classify_output(&out, "update-ref");
            finish_failure(service, record, &code, message, None, false)
        }
    }
}

fn recover_locked(service: &RepoService) -> Result<Vec<MergeGate>> {
    let raws = service.store().merge_gate_record_jsons(service.repo_id())?;
    let mut recovered = Vec::new();
    for raw in raws {
        let mut record: MergeGateRecord = serde_json::from_str(&raw)?;
        let state = record.gate.state;
        if state != MergeGateState::Merging && state != MergeGateState::Recovered {
            continue;
        }
        let gate_id = record.gate.id.clone();
        let target_ref = record.gate.target_ref.clone();
        let workdir = service.repo().cmd().cwd().to_path_buf();
        let current = basaka_git::current_ref_oid(&workdir, &target_ref)?;

        let merge_head_note = merge_head_note_for(service, &record);
        if let Some(note) = &merge_head_note {
            record.notes.push(note.clone());
        }

        if state == MergeGateState::Merging {
            write_transition(
                service,
                &mut record,
                MergeGateState::Recovered,
                EventPayload::MergeGateRecovered(MergeGateRecoveredPayload {
                    gate_id: gate_id.clone(),
                    found_state: MergeGateState::Merging,
                    resolved_to: MergeGateState::Recovered,
                }),
            )?;
        }

        let resolution = match record.intent.clone() {
            Some(intent) => {
                if current.as_deref() == Some(intent.old_oid.as_str()) {
                    Resolution::Failed(format!(
                        "merge interrupted before target ref update (target still at {}); gate failed, safe to retry",
                        intent.old_oid
                    ))
                } else if let Some(actual) = current.as_deref() {
                    let matches = shape_matches_intent(&workdir, actual, &intent).unwrap_or(false);
                    if matches {
                        let mode = if intent.worktree_id.is_some() {
                            MergeMode::WorktreeMerge
                        } else {
                            MergeMode::CasRefUpdate
                        };
                        Resolution::Merged(actual.to_string(), mode)
                    } else {
                        Resolution::Stale(format!(
                            "target ref {} moved: found {}, expected old {} or a commit matching the merge intent (strategy {:?})",
                            target_ref, actual, intent.old_oid, intent.strategy
                        ))
                    }
                } else {
                    Resolution::Stale(format!(
                        "target ref {} moved: ref is missing (expected old {})",
                        target_ref, intent.old_oid
                    ))
                }
            }
            None => Resolution::Stale("recovered gate record has no merge intent".to_string()),
        };

        let gate = match resolution {
            Resolution::Merged(result_oid, mode) => {
                record.gate.result_oid = Some(result_oid.clone());
                record.gate.failure = None;
                write_transition(
                    service,
                    &mut record,
                    MergeGateState::Merged,
                    EventPayload::MergeGateMerged(MergeGateMergedPayload {
                        gate_id,
                        result_oid,
                        mode,
                    }),
                )?
            }
            Resolution::Failed(message) => {
                let mut message = message;
                if let Some(note) = &merge_head_note {
                    message.push_str("; ");
                    message.push_str(note);
                }
                let failure = MergeFailure {
                    error_code: "COMMAND_FAILED".to_string(),
                    message,
                };
                record.gate.failure = Some(failure.clone());
                write_transition(
                    service,
                    &mut record,
                    MergeGateState::Failed,
                    EventPayload::MergeGateFailed(MergeGateFailedPayload {
                        gate_id,
                        error_code: failure.error_code,
                        message: failure.message,
                    }),
                )?
            }
            Resolution::Stale(reason) => {
                let mut reasons = vec![reason];
                if let Some(note) = &merge_head_note {
                    reasons.push(note.clone());
                }
                record.gate.failure = None;
                write_transition(
                    service,
                    &mut record,
                    MergeGateState::Stale,
                    EventPayload::MergeGateStale(MergeGateStalePayload { gate_id, reasons }),
                )?
            }
        };
        recovered.push(gate);
    }
    Ok(recovered)
}

fn fail_fast_forward(
    service: &RepoService,
    mut record: MergeGateRecord,
    intent: MergeIntent,
    target_oid: &str,
    source_oid: &str,
) -> Result<MergeGate> {
    let gate_id = record.gate.id.clone();
    record.intent = Some(intent.clone());
    write_transition(
        service,
        &mut record,
        MergeGateState::Merging,
        EventPayload::MergeGateMerging(MergeGateMergingPayload {
            gate_id: gate_id.clone(),
            intent,
        }),
    )?;
    let failure = MergeFailure {
        error_code: BasakaError::MergeConflict.code().to_string(),
        message: format!(
            "fast-forward not possible: target {target_oid} is not an ancestor of source {source_oid}"
        ),
    };
    record.gate.failure = Some(failure.clone());
    write_transition(
        service,
        &mut record,
        MergeGateState::Failed,
        EventPayload::MergeGateFailed(MergeGateFailedPayload {
            gate_id,
            error_code: failure.error_code,
            message: failure.message,
        }),
    )
}

fn finish_success(
    service: &RepoService,
    mut record: MergeGateRecord,
    result_oid: String,
    mode: MergeMode,
) -> Result<MergeGate> {
    let gate_id = record.gate.id.clone();
    record.gate.result_oid = Some(result_oid.clone());
    record.gate.failure = None;
    let gate = write_transition(
        service,
        &mut record,
        MergeGateState::Merged,
        EventPayload::MergeGateMerged(MergeGateMergedPayload {
            gate_id,
            result_oid,
            mode,
        }),
    )?;
    service.scan_locked(ScanTrigger::AfterWrite)?;
    Ok(gate)
}

fn finish_failure(
    service: &RepoService,
    mut record: MergeGateRecord,
    error_code: &str,
    mut message: String,
    worktree: Option<&std::path::Path>,
    rescan: bool,
) -> Result<MergeGate> {
    if let Some(path) = worktree {
        if basaka_git::merge_in_progress(path).unwrap_or(false) {
            message.push_str("; merge in progress (MERGE_HEAD present); not auto-aborted");
        }
    }
    let gate_id = record.gate.id.clone();
    let failure = MergeFailure {
        error_code: error_code.to_string(),
        message,
    };
    record.gate.failure = Some(failure.clone());
    let gate = write_transition(
        service,
        &mut record,
        MergeGateState::Failed,
        EventPayload::MergeGateFailed(MergeGateFailedPayload {
            gate_id,
            error_code: failure.error_code,
            message: failure.message,
        }),
    )?;
    if rescan {
        service.scan_locked(ScanTrigger::AfterWrite)?;
    }
    Ok(gate)
}

fn merge_head_note_for(service: &RepoService, record: &MergeGateRecord) -> Option<String> {
    let intent = record.intent.as_ref()?;
    let worktree_id = intent.worktree_id.as_ref()?;
    let worktrees = service.repo().list_worktrees().ok()?;
    let wt = worktrees.iter().find(|wt| &wt.id == worktree_id)?;
    if basaka_git::merge_in_progress(&wt.path).unwrap_or(false) {
        Some(format!(
            "target worktree {} has MERGE_HEAD (merge in progress); not auto-aborted",
            wt.path.display()
        ))
    } else {
        None
    }
}

fn classify_output(out: &CmdOutput, fallback: &str) -> (String, String) {
    let stderr = out.stderr.trim().to_string();
    let lower = out.stderr.to_ascii_lowercase();
    let code = if lower.contains(".lock") {
        BasakaError::GitBusy.code()
    } else if lower.contains("conflict") {
        BasakaError::MergeConflict.code()
    } else {
        "COMMAND_FAILED"
    };
    let message = if stderr.is_empty() {
        format!("{fallback} exited with code {}", out.code)
    } else {
        stderr
    };
    (code.to_string(), message)
}

fn stale_reasons(old: &PreflightSnapshot, new: &PreflightSnapshot) -> Vec<String> {
    let mut reasons = Vec::new();
    if old.source.ref_name != new.source.ref_name || old.source.oid != new.source.oid {
        reasons.push(format!(
            "source ref changed: {} {} -> {} {}",
            old.source.ref_name, old.source.oid, new.source.ref_name, new.source.oid
        ));
    }
    if old.target.ref_name != new.target.ref_name || old.target.oid != new.target.oid {
        reasons.push(format!(
            "target ref changed: {} {} -> {} {}",
            old.target.ref_name, old.target.oid, new.target.ref_name, new.target.oid
        ));
    }
    if old.merge_base != new.merge_base {
        reasons.push(format!(
            "merge base changed: {} -> {}",
            old.merge_base, new.merge_base
        ));
    }
    if old.target.checked_out_in != new.target.checked_out_in {
        reasons.push("target worktree checkout changed".into());
    }
    if old.target.index != new.target.index || old.target.working != new.target.working {
        reasons.push("target worktree state changed".into());
    }
    if old.source.worktree != new.source.worktree {
        reasons.push("source worktree state changed".into());
    }
    if old.config != new.config {
        reasons.push("merge-affecting configuration changed".into());
    }
    if old.merge_strategy != new.merge_strategy {
        reasons.push("merge strategy changed".into());
    }
    if old.merge_tree.clean != new.merge_tree.clean
        || old.merge_tree.tree_oid != new.merge_tree.tree_oid
    {
        reasons.push("merge-tree result changed".into());
    }
    if reasons.is_empty() {
        reasons.push("snapshot digest changed".into());
    }
    reasons
}

fn load_record(service: &RepoService, gate_id: &str) -> Result<MergeGateRecord> {
    let raw = service
        .store()
        .merge_gate_record_json(gate_id)?
        .ok_or_else(|| BasakaError::Internal(format!("merge gate not found: {gate_id}")))?;
    Ok(serde_json::from_str(&raw)?)
}

fn write_transition(
    service: &RepoService,
    record: &mut MergeGateRecord,
    to: MergeGateState,
    payload: EventPayload,
) -> Result<MergeGate> {
    let from = record.gate.state;
    if !MergeGateState::can_transition(from, to) {
        return Err(BasakaError::Internal(format!(
            "invalid merge gate transition: {from:?} -> {to:?}"
        )));
    }
    if matches!(
        to,
        MergeGateState::Stale
            | MergeGateState::Ready
            | MergeGateState::Cancelled
            | MergeGateState::Rejected
    ) {
        record.gate.approved_by = None;
    }
    record.gate.state = to;
    record.gate.updated_at = utc_now();
    let record_json = serde_json::to_string(record)?;
    let event = NewEvent::engine(payload).with_repo(record.gate.repo_id.clone());
    service.store().append_gate_event(
        event,
        &record.gate.id,
        &record.gate.repo_id,
        &record_json,
    )?;
    Ok(record.gate.clone())
}

fn stale_on_revalidation(
    service: &RepoService,
    mut record: MergeGateRecord,
    gate_id: &str,
    err: BasakaError,
) -> Result<MergeGate> {
    let reason = format!("revalidation failed: {}: {}", err.code(), err);
    record.gate.failure = None;
    record.intent = None;
    write_transition(
        service,
        &mut record,
        MergeGateState::Stale,
        EventPayload::MergeGateStale(MergeGateStalePayload {
            gate_id: gate_id.to_string(),
            reasons: vec![reason],
        }),
    )
}

fn fast_forward_intent(
    target_ref: String,
    old_oid: String,
    source_oid: String,
    worktree_id: Option<basaka_core::ids::WorktreeId>,
) -> MergeIntent {
    MergeIntent {
        target_ref,
        old_oid,
        source_oid: Some(source_oid),
        tree_oid: None,
        expected_parents: Vec::new(),
        worktree_id,
        strategy: MergeStrategy::FastForward,
    }
}

fn merge_commit_intent(
    target_ref: String,
    old_oid: String,
    source_oid: String,
    tree_oid: String,
    worktree_id: Option<basaka_core::ids::WorktreeId>,
) -> MergeIntent {
    MergeIntent {
        target_ref,
        old_oid: old_oid.clone(),
        source_oid: Some(source_oid.clone()),
        tree_oid: Some(tree_oid),
        expected_parents: vec![old_oid, source_oid],
        worktree_id,
        strategy: MergeStrategy::MergeCommit,
    }
}

fn squash_intent(
    target_ref: String,
    old_oid: String,
    source_oid: String,
    tree_oid: String,
    worktree_id: Option<basaka_core::ids::WorktreeId>,
) -> MergeIntent {
    MergeIntent {
        target_ref,
        old_oid: old_oid.clone(),
        source_oid: Some(source_oid),
        tree_oid: Some(tree_oid),
        expected_parents: vec![old_oid],
        worktree_id,
        strategy: MergeStrategy::Squash,
    }
}

/// Validate an actual target commit tip against the persisted merge intent.
fn shape_matches_intent(
    workdir: &std::path::Path,
    actual_oid: &str,
    intent: &MergeIntent,
) -> Result<bool> {
    match intent.strategy {
        MergeStrategy::FastForward => Ok(intent.source_oid.as_deref() == Some(actual_oid)),
        MergeStrategy::MergeCommit | MergeStrategy::Squash => {
            let Some(tree_oid) = intent.tree_oid.as_deref() else {
                return Ok(false);
            };
            if intent.expected_parents.is_empty() {
                return Ok(false);
            }
            let shape = basaka_git::commit_shape(workdir, actual_oid)?;
            Ok(shape.tree_oid == tree_oid && shape.parents == intent.expected_parents)
        }
    }
}

fn normalize_ref(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.starts_with("refs/") {
        trimmed.to_string()
    } else {
        format!("refs/heads/{trimmed}")
    }
}

fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/heads/").unwrap_or(name)
}

fn merge_commit_message(source_ref: &str, target_ref: &str) -> String {
    format!(
        "Merge branch '{}' into {}",
        short_ref(source_ref),
        short_ref(target_ref)
    )
}

fn squash_commit_message(source_ref: &str, target_ref: &str) -> String {
    format!(
        "Squash merge {} into {}",
        short_ref(source_ref),
        short_ref(target_ref)
    )
}

fn fixed_date() -> String {
    format!("{} +0000", Utc::now().timestamp())
}

fn utc_now() -> DateTime<Utc> {
    Utc::now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempRepo {
        root: PathBuf,
        path: PathBuf,
    }

    impl TempRepo {
        fn new() -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
            let root = std::env::temp_dir().join(format!(
                "basaka-merge-gate-unit-{}-{}",
                std::process::id(),
                id
            ));
            let path = root.join("repo");
            std::fs::create_dir_all(&path).unwrap();
            let repo = TempRepo { root, path };
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["config", "user.name", "Basaka Test"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo.commit_file("README.md", "hello\n", "initial");
            repo
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }

        fn git(&self, args: &[&str]) -> String {
            let output = Command::new("git")
                .args(args)
                .current_dir(&self.path)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("LC_ALL", "C")
                .env("LANG", "C")
                .output()
                .expect("spawn git");
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
        }

        fn commit_file(&self, rel: &str, content: &str, message: &str) -> String {
            let target = self.path.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(target, content).unwrap();
            self.git(&["add", "--", rel]);
            self.git(&["commit", "-q", "-m", message]);
            self.git(&["rev-parse", "HEAD"]).trim().to_string()
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn path_b_repo() -> (TempRepo, String, String, String) {
        let repo = TempRepo::new();
        let init = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.git(&["checkout", "-q", "-b", "target"]);
        let target_oid = repo.commit_file("target.txt", "target\n", "target change");
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["checkout", "-q", "-b", "feat"]);
        let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
        repo.git(&["checkout", "-q", "main"]);
        (repo, target_oid, feat_oid, init)
    }

    async fn approved_gate(
        service: &RepoService,
        source: &str,
        target: &str,
        strategy: MergeStrategy,
    ) -> MergeGate {
        let gate = service
            .merge_create(source, target, strategy)
            .await
            .unwrap();
        let gate = service.merge_preflight(&gate.id).await.unwrap();
        assert_eq!(gate.state, MergeGateState::Ready);
        let gate = service.merge_approve(&gate.id, "human").await.unwrap();
        assert_eq!(gate.state, MergeGateState::Approved);
        gate
    }

    fn write_merging_record(service: &RepoService, gate: &MergeGate, intent: MergeIntent) {
        let mut record = load_record(service, &gate.id).unwrap();
        assert_eq!(record.gate.state, MergeGateState::Approved);
        record.gate.state = MergeGateState::Merging;
        record.gate.updated_at = utc_now();
        record.intent = Some(intent.clone());
        let json = serde_json::to_string(&record).unwrap();
        let event = NewEvent::engine(EventPayload::MergeGateMerging(MergeGateMergingPayload {
            gate_id: gate.id.clone(),
            intent,
        }))
        .with_repo(service.repo_id().to_string());
        service
            .store()
            .append_gate_event(event, &gate.id, service.repo_id(), &json)
            .unwrap();
    }

    fn event_types(events: &[basaka_core::event::EventEnvelope]) -> Vec<&'static str> {
        events
            .iter()
            .map(|event| event.payload.event_type())
            .collect()
    }

    #[tokio::test]
    async fn cas_conflict_marks_stale() {
        let (repo, target_old, _feat_oid, init) = path_b_repo();
        let service = RepoService::open(repo.path()).await.unwrap();
        let gate = approved_gate(&service, "feat", "target", MergeStrategy::MergeCommit).await;
        let record = load_record(&service, &gate.id).unwrap();
        let workdir = service.repo().cmd().cwd().to_path_buf();
        let fresh = basaka_git::preflight(
            &workdir,
            &record.gate.source_ref,
            &record.gate.target_ref,
            record.gate.strategy,
        )
        .unwrap();
        let before = service.store().latest_seq().unwrap();

        // External move between revalidation and CAS leaves update-ref old oid stale.
        repo.git(&["update-ref", "refs/heads/target", &init]);
        let result = execute_validated(&service, record, fresh).unwrap();
        assert_eq!(result.state, MergeGateState::Stale);
        assert_eq!(
            repo.git(&["rev-parse", "refs/heads/target"]).trim(),
            init,
            "target ref stays at the externally moved oid"
        );
        assert_ne!(target_old, init);

        let events = service
            .store()
            .replay(before, service.store().latest_seq().unwrap())
            .unwrap();
        let types = event_types(&events);
        assert!(types.contains(&"merge_gate.merging"), "{types:?}");
        assert!(types.contains(&"merge_gate.stale"), "{types:?}");
        assert!(!types.contains(&"merge_gate.merged"), "{types:?}");
        let stale = events
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::MergeGateStale(p) => Some(p),
                _ => None,
            })
            .unwrap();
        assert!(
            stale.reasons.iter().any(|reason| reason.contains("moved")),
            "{:?}",
            stale.reasons
        );
    }

    #[tokio::test]
    async fn recovery_resolves_to_merged_when_target_matches_intent_structure() {
        let (repo, target_old, feat_oid, _init) = path_b_repo();
        let service = RepoService::open(repo.path()).await.unwrap();
        let gate = approved_gate(&service, "feat", "target", MergeStrategy::MergeCommit).await;
        let tree = repo
            .git(&["merge-tree", "--write-tree", &target_old, &feat_oid])
            .lines()
            .next()
            .unwrap()
            .trim()
            .to_string();
        let actual = basaka_git::commit_tree(
            repo.path(),
            &tree,
            &[&target_old, &feat_oid],
            "Merge feat into target",
            None,
        )
        .unwrap();
        let intent = merge_commit_intent(
            "refs/heads/target".into(),
            target_old.clone(),
            feat_oid.clone(),
            tree.clone(),
            None,
        );
        write_merging_record(&service, &gate, intent);
        repo.git(&["update-ref", "refs/heads/target", &actual]);
        let before = service.store().latest_seq().unwrap();
        drop(service);

        let service = RepoService::open(repo.path()).await.unwrap();
        let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
        assert_eq!(stored.state, MergeGateState::Merged);
        assert_eq!(stored.result_oid.as_deref(), Some(actual.as_str()));

        let events = service
            .store()
            .replay(before, service.store().latest_seq().unwrap())
            .unwrap();
        let types = event_types(&events);
        assert!(types.contains(&"merge_gate.recovered"), "{types:?}");
        assert!(types.contains(&"merge_gate.merged"), "{types:?}");
        let recovered = events
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::MergeGateRecovered(p) => Some(p),
                _ => None,
            })
            .unwrap();
        assert_eq!(recovered.found_state, MergeGateState::Merging);
        assert_eq!(recovered.resolved_to, MergeGateState::Recovered);
        let merged = events
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::MergeGateMerged(p) => Some(p),
                _ => None,
            })
            .unwrap();
        assert_eq!(merged.result_oid, actual);
        assert_eq!(merged.mode, MergeMode::CasRefUpdate);

        let rows = service.store().merge_gates(service.repo_id()).unwrap();
        let row = rows.iter().find(|row| row.id == gate.id).unwrap();
        assert_eq!(row.state, MergeGateState::Merged);
        assert_eq!(row.result_oid.as_deref(), Some(actual.as_str()));
    }

    #[tokio::test]
    async fn recovery_resolves_to_failed_when_target_still_at_old_oid() {
        let (repo, target_old, feat_oid, _init) = path_b_repo();
        let service = RepoService::open(repo.path()).await.unwrap();
        let gate = approved_gate(&service, "feat", "target", MergeStrategy::FastForward).await;
        let intent = fast_forward_intent(
            "refs/heads/target".into(),
            target_old.clone(),
            feat_oid,
            None,
        );
        write_merging_record(&service, &gate, intent);
        let before = service.store().latest_seq().unwrap();
        drop(service);

        let service = RepoService::open(repo.path()).await.unwrap();
        let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
        assert_eq!(stored.state, MergeGateState::Failed);
        let failure = stored.failure.expect("failure");
        assert_eq!(failure.error_code, "COMMAND_FAILED");
        assert!(
            failure.message.contains("interrupted"),
            "{}",
            failure.message
        );

        let events = service
            .store()
            .replay(before, service.store().latest_seq().unwrap())
            .unwrap();
        let types = event_types(&events);
        assert!(types.contains(&"merge_gate.recovered"), "{types:?}");
        assert!(types.contains(&"merge_gate.failed"), "{types:?}");
        assert!(!types.contains(&"merge_gate.merged"), "{types:?}");
        let rows = service.store().merge_gates(service.repo_id()).unwrap();
        let row = rows.iter().find(|row| row.id == gate.id).unwrap();
        assert_eq!(row.state, MergeGateState::Failed);
        assert_eq!(row.failure_code.as_deref(), Some("COMMAND_FAILED"));
    }

    #[tokio::test]
    async fn recovery_resolves_to_stale_when_target_moved_elsewhere() {
        let (repo, target_old, feat_oid, init) = path_b_repo();
        let service = RepoService::open(repo.path()).await.unwrap();
        let gate = approved_gate(&service, "feat", "target", MergeStrategy::FastForward).await;
        let intent = fast_forward_intent(
            "refs/heads/target".into(),
            target_old.clone(),
            feat_oid,
            None,
        );
        write_merging_record(&service, &gate, intent);
        repo.git(&["update-ref", "refs/heads/target", &init]);
        let before = service.store().latest_seq().unwrap();
        drop(service);

        let service = RepoService::open(repo.path()).await.unwrap();
        let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
        assert_eq!(stored.state, MergeGateState::Stale);

        let events = service
            .store()
            .replay(before, service.store().latest_seq().unwrap())
            .unwrap();
        let types = event_types(&events);
        assert!(types.contains(&"merge_gate.recovered"), "{types:?}");
        assert!(types.contains(&"merge_gate.stale"), "{types:?}");
        let stale = events
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::MergeGateStale(p) => Some(p),
                _ => None,
            })
            .unwrap();
        assert!(
            stale.reasons.iter().any(|reason| reason.contains("moved")),
            "{:?}",
            stale.reasons
        );
    }

    #[tokio::test]
    async fn recovery_reports_merge_head_without_aborting() {
        let repo = TempRepo::new();
        repo.git(&["checkout", "-q", "-b", "feat"]);
        let feat_oid = repo.commit_file("feat.txt", "feat\n", "feat change");
        repo.git(&["checkout", "-q", "main"]);
        let main_oid = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        let service = RepoService::open(repo.path()).await.unwrap();
        let gate = approved_gate(&service, "feat", "main", MergeStrategy::MergeCommit).await;
        let worktree_id = service
            .worktree_list()
            .await
            .unwrap()
            .into_iter()
            .find(|wt| wt.is_main)
            .unwrap()
            .id;
        let tree = repo
            .git(&["merge-tree", "--write-tree", &main_oid, &feat_oid])
            .lines()
            .next()
            .unwrap()
            .trim()
            .to_string();
        let intent = merge_commit_intent(
            "refs/heads/main".into(),
            main_oid.clone(),
            feat_oid.clone(),
            tree,
            Some(worktree_id),
        );
        write_merging_record(&service, &gate, intent);
        let merge_head = repo.path().join(".git").join("MERGE_HEAD");
        std::fs::write(&merge_head, format!("{feat_oid}\n")).unwrap();
        drop(service);

        let service = RepoService::open(repo.path()).await.unwrap();
        let stored = service.merge_get(&gate.id).await.unwrap().unwrap();
        assert_eq!(stored.state, MergeGateState::Failed);
        let failure = stored.failure.expect("failure");
        assert!(
            failure.message.contains("MERGE_HEAD"),
            "{}",
            failure.message
        );
        assert!(
            failure.message.contains("not auto-aborted"),
            "{}",
            failure.message
        );
        assert!(merge_head.exists(), "recovery must not abort the merge");
    }
}
