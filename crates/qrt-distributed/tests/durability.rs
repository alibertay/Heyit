mod common;

use common::*;
use qrt_core::{CancelToken, Limits};
use qrt_distributed::error::DistErrorKind;
use qrt_distributed::job::{CommitDecision, JobState, WorkerResult};
use qrt_distributed::store::{Store, StoreConfig};
use qrt_engine::QrtRuntime;

fn config() -> StoreConfig {
    StoreConfig {
        limits: Limits::default(),
        max_attempts: 3,
        max_queue: 16,
        max_reserved_memory_bytes: 128 * 1024 * 1024,
    }
}

fn local_outcome(payload: &qrt_distributed::job::JobPayload) -> qrt_core::ExecutionOutcome {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let prepared = runtime
        .prepare_job(&payload.circuit, &payload.request)
        .unwrap();
    runtime
        .execute_direct(&prepared, CancelToken::new())
        .unwrap()
}

#[test]
fn durable_queue_survives_each_restart_commit_point_without_loss_or_duplication() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("coordinator.sqlite");
    let payload = bell_payload(9001, 100);

    // Kill immediately after enqueue commit.
    let job_id = {
        let store = Store::open(&db, config()).unwrap();
        let outcome = store
            .submit(&payload, Some("worker-0"), "local-statevector", 1024, 100)
            .unwrap();
        assert!(!outcome.duplicate);
        outcome.job_id
    };
    {
        let store = Store::open(&db, config()).unwrap();
        let recovery = store.rehydrate(101).unwrap();
        assert_eq!(recovery.queued_preserved, 1);
        assert_eq!(
            store.get_job(&job_id).unwrap().summary.state,
            JobState::Queued
        );
    }

    // Kill after claim (pre-dispatch).
    let first_attempt;
    {
        let store = Store::open(&db, config()).unwrap();
        let assignment = store
            .claim_job(&job_id, "worker-0", "local-statevector", 102, 30_000)
            .unwrap()
            .unwrap();
        first_attempt = assignment;
    }
    {
        let store = Store::open(&db, config()).unwrap();
        let recovery = store.rehydrate(103).unwrap();
        assert_eq!(recovery.fenced_attempts, 1);
        assert_eq!(recovery.requeued_jobs, 1);
        assert_eq!(
            store.get_job(&job_id).unwrap().summary.state,
            JobState::Queued
        );
    }

    // The stale attempt can never commit after the restart.
    let mut stale = local_outcome(&payload);
    stale.provenance.input_hash = payload.circuit_sha256();
    let stale_result = WorkerResult::new(
        &first_attempt.job_id,
        &first_attempt.attempt_id,
        first_attempt.fencing_epoch,
        &first_attempt.node_id,
        1234,
        "local-statevector",
        stale,
    )
    .unwrap();
    {
        let store = Store::open(&db, config()).unwrap();
        assert_eq!(
            store.commit_result(&stale_result, 104).unwrap().0,
            CommitDecision::Fenced
        );
    }

    // Kill during a running attempt.
    {
        let store = Store::open(&db, config()).unwrap();
        let assignment = store
            .claim_job(&job_id, "worker-1", "local-statevector", 105, 30_000)
            .unwrap()
            .unwrap();
        store
            .mark_running(
                &job_id,
                &assignment.attempt_id,
                assignment.fencing_epoch,
                106,
            )
            .unwrap();
    }
    {
        let store = Store::open(&db, config()).unwrap();
        store.rehydrate(107).unwrap();
        assert_eq!(
            store.get_job(&job_id).unwrap().summary.state,
            JobState::Queued
        );
    }

    // Complete after the final restart and verify idempotent terminal commit.
    let final_result;
    {
        let store = Store::open(&db, config()).unwrap();
        let assignment = store
            .claim_job(&job_id, "worker-0", "local-statevector", 108, 30_000)
            .unwrap()
            .unwrap();
        store
            .mark_running(
                &job_id,
                &assignment.attempt_id,
                assignment.fencing_epoch,
                109,
            )
            .unwrap();
        let mut outcome = local_outcome(&payload);
        outcome.provenance.input_hash = payload.circuit_sha256();
        let result = WorkerResult::new(
            &assignment.job_id,
            &assignment.attempt_id,
            assignment.fencing_epoch,
            &assignment.node_id,
            4321,
            "local-statevector",
            outcome,
        )
        .unwrap();
        assert_eq!(
            store.commit_result(&result, 110).unwrap().0,
            CommitDecision::Committed
        );
        final_result = result;
    }
    {
        let store = Store::open(&db, config()).unwrap();
        let job = store.get_job(&job_id).unwrap();
        assert_eq!(job.summary.state, JobState::Succeeded);
        assert!(job.result.is_some());
        assert_eq!(
            store.commit_result(&final_result, 111).unwrap().0,
            CommitDecision::Duplicate
        );
        let commits = store
            .job_events(&job_id)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "result_committed")
            .count();
        assert_eq!(commits, 1);
        assert_eq!(store.queue_counts().unwrap().reserved_memory_bytes, 0);
    }
}

#[test]
fn partial_result_write_and_payload_corruption_are_detected() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("coordinator.sqlite");
    let payload = bell_payload(9002, 50);
    let job_id = {
        let store = Store::open(&db, config()).unwrap();
        store
            .submit(&payload, Some("worker-0"), "local-statevector", 1024, 200)
            .unwrap()
            .job_id
    };
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE jobs SET result_json = '{\"partial\":true}' WHERE id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    {
        let store = Store::open(&db, config()).unwrap();
        let error = store.get_job(&job_id).unwrap_err();
        assert_eq!(error.kind, DistErrorKind::Corruption);
    }
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE jobs SET result_json = NULL, payload_json = 'tampered' WHERE id = ?1",
            rusqlite::params![job_id],
        )
        .unwrap();
    }
    {
        let store = Store::open(&db, config()).unwrap();
        let error = store.get_job(&job_id).unwrap_err();
        assert_eq!(error.kind, DistErrorKind::Corruption);
    }
}

#[test]
fn backup_and_restore_preserve_terminal_results_and_ids() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("coordinator.sqlite");
    let backup = dir.path().join("snapshot.sqlite");
    let payload = bell_payload(9003, 50);
    let job_id;
    {
        let store = Store::open(&db, config()).unwrap();
        job_id = store
            .submit(&payload, Some("worker-0"), "local-statevector", 1024, 300)
            .unwrap()
            .job_id;
        let assignment = store
            .claim_job(&job_id, "worker-0", "local-statevector", 301, 30_000)
            .unwrap()
            .unwrap();
        let mut outcome = local_outcome(&payload);
        outcome.provenance.input_hash = payload.circuit_sha256();
        let result = WorkerResult::new(
            &assignment.job_id,
            &assignment.attempt_id,
            assignment.fencing_epoch,
            &assignment.node_id,
            99,
            "local-statevector",
            outcome,
        )
        .unwrap();
        store.commit_result(&result, 302).unwrap();
        store.backup_to(&backup).unwrap();
    }
    Store::verify_backup(&backup).unwrap();
    let restored = dir.path().join("restored.sqlite");
    Store::restore_from(&backup, &restored, config()).unwrap();
    let store = Store::open(&restored, config()).unwrap();
    let job = store.get_job(&job_id).unwrap();
    assert_eq!(job.summary.state, JobState::Succeeded);
    assert_eq!(job.summary.id, job_id);
    assert!(job.result.is_some());
    assert_eq!(store.integrity_check().unwrap(), "ok");
}
