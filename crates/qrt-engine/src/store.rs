//! Durable local job ledger backed by SQLite (bundled). State updates, events
//! and results are committed in transactions; results are idempotently fenced by
//! the latest worker attempt id.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use qrt_core::{ErrorKind, ExecutionOutcome, JobId, Result, RuntimeError};

use crate::lifecycle::{
    CommitDisposition, JobEvent, JobRecord, JobState, NewJob, LIFECYCLE_SCHEMA_VERSION,
};
use crate::time::unix_to_rfc3339;

const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSummary {
    pub id: String,
    pub state: String,
    pub backend: Option<String>,
    pub plan_hash: Option<String>,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub created_utc: String,
    pub updated_utc: String,
    pub attempts: usize,
    pub cancel_requested: bool,
    pub has_result: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryReport {
    pub unknown_after_restart: u64,
    pub queued_preserved: u64,
    pub cancelled_preserved: u64,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path).map_err(sql_error)?;
        configure(&conn)?;
        init_schema(&mut conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(path) {
                let mut perms = meta.permissions();
                perms.set_mode(0o600);
                let _ = std::fs::set_permissions(path, perms);
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory().map_err(sql_error)?;
        configure(&conn)?;
        init_schema(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| RuntimeError::storage("store mutex poisoned"))
    }

    pub fn create_job(&self, new: &NewJob) -> Result<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        tx.execute(
            "INSERT INTO jobs (id, request_fingerprint, input_hash, plan_hash, backend, state, seed, created_unix, updated_unix, reserved_cost_microusd, actual_cost_microusd, external_id, attempt_ids, cancel_requested, result_json, error_json)
             VALUES (?1, ?2, ?3, NULL, NULL, 'created', ?4, ?5, ?5, ?6, NULL, NULL, '[]', 0, NULL, NULL)",
            params![
                new.id.as_str(),
                new.request_fingerprint,
                new.input_hash,
                new.seed.map(|s| s as i64),
                new.created_unix as i64,
                new.reserved_cost_microusd as i64,
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            new.id.as_str(),
            new.created_unix,
            None,
            JobState::Created,
            "job_created",
            None,
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn get_job(&self, id: &str) -> Result<JobRecord> {
        let conn = self.lock()?;
        read_job(&conn, id)
    }

    pub fn list_jobs(&self, limit: usize) -> Result<Vec<JobSummary>> {
        let conn = self.lock()?;
        let limit = limit.clamp(1, 1000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id, state, backend, plan_hash, created_unix, updated_unix, attempt_ids, cancel_requested, result_json
                 FROM jobs ORDER BY created_unix DESC, id ASC LIMIT ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![limit], |row| {
                let attempts_json: String = row.get(6)?;
                let result_json: Option<String> = row.get(8)?;
                let created: u64 = row.get::<_, i64>(4)? as u64;
                let updated: u64 = row.get::<_, i64>(5)? as u64;
                Ok(JobSummary {
                    id: row.get(0)?,
                    state: row.get(1)?,
                    backend: row.get(2)?,
                    plan_hash: row.get(3)?,
                    created_unix: created,
                    updated_unix: updated,
                    created_utc: unix_to_rfc3339(created),
                    updated_utc: unix_to_rfc3339(updated),
                    attempts: serde_json::from_str::<Vec<String>>(&attempts_json)
                        .map(|v| v.len())
                        .unwrap_or(0),
                    cancel_requested: row.get::<_, i64>(7)? != 0,
                    has_result: result_json.is_some(),
                })
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    pub fn transition(
        &self,
        id: &str,
        to: JobState,
        at_unix: u64,
        reason: &str,
        detail: Option<&str>,
    ) -> Result<JobState> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let from = read_state(&tx, id)?;
        if !from.can_transition(to) {
            return Err(RuntimeError::storage(format!(
                "invalid job transition {} -> {}",
                from.as_str(),
                to.as_str()
            )));
        }
        tx.execute(
            "UPDATE jobs SET state = ?2, updated_unix = ?3 WHERE id = ?1",
            params![id, to.as_str(), at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(&tx, id, at_unix, Some(from), to, reason, detail)?;
        tx.commit().map_err(sql_error)?;
        Ok(to)
    }

    pub fn attach_plan(
        &self,
        id: &str,
        plan_hash: &str,
        backend: &str,
        reserved_cost_microusd: u64,
        at_unix: u64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, existing_plan, existing_backend): (String, Option<String>, Option<String>) = tx
            .query_row(
                "SELECT state, plan_hash, backend FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        if current == JobState::Planned
            && existing_plan.as_deref() == Some(plan_hash)
            && existing_backend.as_deref() == Some(backend)
        {
            return Ok(());
        }
        if current != JobState::Validated {
            return Err(RuntimeError::storage(format!(
                "cannot attach a plan in state {}",
                current.as_str()
            )));
        }
        tx.execute(
            "UPDATE jobs SET plan_hash = ?2, backend = ?3, reserved_cost_microusd = ?4, state = 'planned', updated_unix = ?5 WHERE id = ?1",
            params![id, plan_hash, backend, reserved_cost_microusd as i64, at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            JobState::Planned,
            "plan_attached",
            Some(plan_hash),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn enqueue(&self, id: &str, at_unix: u64) -> Result<()> {
        self.transition(id, JobState::Queued, at_unix, "job_enqueued", None)?;
        Ok(())
    }

    pub fn begin_attempt(
        &self,
        id: &str,
        attempt_id: &str,
        external_id: Option<&str>,
        at_unix: u64,
    ) -> Result<()> {
        if attempt_id.is_empty()
            || attempt_id.len() > 128
            || !attempt_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(RuntimeError::invalid("attempt id is invalid"));
        }
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, attempts_json): (String, String) = tx
            .query_row(
                "SELECT state, attempt_ids FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        if current != JobState::Queued {
            return Err(RuntimeError::storage(format!(
                "cannot begin an attempt in state {}",
                current.as_str()
            )));
        }
        let mut attempts: Vec<String> = serde_json::from_str(&attempts_json)
            .map_err(|_| RuntimeError::storage("corrupt attempt list"))?;
        if attempts.iter().any(|a| a == attempt_id) {
            return Err(RuntimeError::storage("attempt id already used"));
        }
        attempts.push(attempt_id.to_string());
        let attempts_json = serde_json::to_string(&attempts)?;
        tx.execute(
            "UPDATE jobs SET state = 'submitting', attempt_ids = ?2, external_id = COALESCE(?3, external_id), updated_unix = ?4 WHERE id = ?1",
            params![id, attempts_json, external_id, at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            JobState::Submitting,
            "attempt_started",
            Some(attempt_id),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn mark_running(&self, id: &str, at_unix: u64) -> Result<()> {
        self.transition(id, JobState::Running, at_unix, "execution_running", None)?;
        Ok(())
    }

    pub fn request_cancel(&self, id: &str, at_unix: u64) -> Result<JobState> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, flag): (String, i64) = tx
            .query_row(
                "SELECT state, cancel_requested FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        if current.is_terminal() {
            return Err(RuntimeError::invalid(format!(
                "job is already in terminal state {}",
                current.as_str()
            )));
        }
        if flag != 0 || current == JobState::CancellationRequested {
            return Ok(current);
        }
        let target = match current {
            JobState::Created | JobState::Validated | JobState::Planned => JobState::Cancelled,
            JobState::Queued | JobState::Submitting | JobState::Running => {
                JobState::CancellationRequested
            }
            JobState::SubmissionUnknown => {
                return Err(RuntimeError::invalid(
                    "cannot cancel an unknown external submission; reconcile it first",
                ))
            }
            _ => {
                return Err(RuntimeError::invalid(
                    "job state does not support cancellation",
                ))
            }
        };
        tx.execute(
            "UPDATE jobs SET state = ?2, cancel_requested = 1, updated_unix = ?3 WHERE id = ?1",
            params![id, target.as_str(), at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            target,
            "cancellation_requested",
            None,
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(target)
    }

    pub fn cancel_requested(&self, id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let flag: Option<i64> = conn
            .query_row(
                "SELECT cancel_requested FROM jobs WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        Ok(flag.unwrap_or(0) != 0)
    }

    pub fn commit_result(
        &self,
        id: &str,
        attempt_id: &str,
        outcome: &ExecutionOutcome,
        at_unix: u64,
    ) -> Result<CommitDisposition> {
        outcome.validate()?;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, attempts_json, existing_result): (String, String, Option<String>) = tx
            .query_row(
                "SELECT state, attempt_ids, result_json FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        let attempts: Vec<String> = serde_json::from_str(&attempts_json)
            .map_err(|_| RuntimeError::storage("corrupt attempt list"))?;
        let last = attempts.last().map(String::as_str);
        if last != Some(attempt_id) {
            return Err(
                RuntimeError::invalid("stale worker attempt cannot commit a result")
                    .with_detail("attempt_id", attempt_id.to_string()),
            );
        }
        if current.is_terminal() {
            if let Some(existing) = existing_result {
                let existing_outcome: ExecutionOutcome = serde_json::from_str(&existing)
                    .map_err(|_| RuntimeError::storage("stored result payload is corrupt"))?;
                if &existing_outcome == outcome {
                    return Ok(CommitDisposition::AlreadyCommitted);
                }
                return Err(RuntimeError::storage(
                    "job already has a different terminal result",
                ));
            }
            return Err(RuntimeError::storage(
                "job is terminal without a stored result",
            ));
        }
        let target = if current == JobState::SubmissionUnknown {
            JobState::Reconciled
        } else {
            match outcome.provenance.termination {
                qrt_core::TerminationReason::Completed | qrt_core::TerminationReason::Partial => {
                    JobState::Succeeded
                }
                qrt_core::TerminationReason::Cancelled => JobState::Cancelled,
                qrt_core::TerminationReason::TimedOut => JobState::TimedOut,
                qrt_core::TerminationReason::Failed => JobState::Failed,
            }
        };
        if !current.can_transition(target) {
            return Err(RuntimeError::storage(format!(
                "invalid result commit transition {} -> {}",
                current.as_str(),
                target.as_str()
            )));
        }
        let result_json = serde_json::to_string(outcome)?;
        tx.execute(
            "UPDATE jobs SET state = ?2, result_json = ?3, actual_cost_microusd = ?4, updated_unix = ?5 WHERE id = ?1",
            params![
                id,
                target.as_str(),
                result_json,
                outcome.provenance.actual_cost_microusd.map(|c| c as i64),
                at_unix as i64
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            target,
            "result_committed",
            Some(attempt_id),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(CommitDisposition::Committed)
    }

    pub fn commit_failure(
        &self,
        id: &str,
        attempt_id: &str,
        error: &RuntimeError,
        at_unix: u64,
    ) -> Result<JobState> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, attempts_json): (String, String) = tx
            .query_row(
                "SELECT state, attempt_ids FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        let attempts: Vec<String> = serde_json::from_str(&attempts_json)
            .map_err(|_| RuntimeError::storage("corrupt attempt list"))?;
        if attempts.last().map(String::as_str) != Some(attempt_id) {
            return Err(RuntimeError::invalid(
                "stale worker attempt cannot commit a failure",
            ));
        }
        if current.is_terminal() {
            return Err(RuntimeError::storage(
                "cannot overwrite a terminal job with a failure",
            ));
        }
        let target = match error.kind {
            ErrorKind::UnknownSubmission => JobState::SubmissionUnknown,
            ErrorKind::Cancelled => JobState::Cancelled,
            ErrorKind::Timeout => JobState::TimedOut,
            _ => JobState::Failed,
        };
        if !current.can_transition(target) {
            return Err(RuntimeError::storage(format!(
                "invalid failure transition {} -> {}",
                current.as_str(),
                target.as_str()
            )));
        }
        let error_json = serde_json::to_string(error)?;
        tx.execute(
            "UPDATE jobs SET state = ?2, error_json = ?3, updated_unix = ?4 WHERE id = ?1",
            params![id, target.as_str(), error_json, at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            target,
            "execution_error",
            Some(&error.code),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(target)
    }

    pub fn reconcile(
        &self,
        id: &str,
        attempt_id: &str,
        outcome: &ExecutionOutcome,
        at_unix: u64,
    ) -> Result<CommitDisposition> {
        outcome.validate()?;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let (state, attempts_json, existing_result): (String, String, Option<String>) = tx
            .query_row(
                "SELECT state, attempt_ids, result_json FROM jobs WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| RuntimeError::storage("job not found"))?;
        let current = JobState::parse(&state)?;
        let attempts: Vec<String> = serde_json::from_str(&attempts_json)
            .map_err(|_| RuntimeError::storage("corrupt attempt list"))?;
        if attempts.last().map(String::as_str) != Some(attempt_id) {
            return Err(RuntimeError::invalid(
                "stale attempt cannot reconcile this job",
            ));
        }
        if current == JobState::Reconciled {
            if let Some(existing) = existing_result {
                let existing_outcome: ExecutionOutcome = serde_json::from_str(&existing)
                    .map_err(|_| RuntimeError::storage("stored result payload is corrupt"))?;
                if &existing_outcome == outcome {
                    return Ok(CommitDisposition::AlreadyCommitted);
                }
                return Err(RuntimeError::storage(
                    "reconciliation result differs from the stored result",
                ));
            }
        }
        if current != JobState::SubmissionUnknown {
            return Err(RuntimeError::storage(format!(
                "cannot reconcile a job in state {}",
                current.as_str()
            )));
        }
        let result_json = serde_json::to_string(outcome)?;
        tx.execute(
            "UPDATE jobs SET state = 'reconciled', result_json = ?2, actual_cost_microusd = ?3, updated_unix = ?4 WHERE id = ?1",
            params![
                id,
                result_json,
                outcome.provenance.actual_cost_microusd.map(|c| c as i64),
                at_unix as i64
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(current),
            JobState::Reconciled,
            "result_reconciled",
            Some(attempt_id),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(CommitDisposition::Committed)
    }

    /// Record a late provider bill without overwriting the terminal outcome.
    pub fn record_late_cost(
        &self,
        id: &str,
        actual_cost_microusd: u64,
        at_unix: u64,
        source: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let state = read_state(&tx, id)?;
        tx.execute(
            "UPDATE jobs SET actual_cost_microusd = ?2, updated_unix = ?3 WHERE id = ?1",
            params![id, actual_cost_microusd as i64, at_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            id,
            at_unix,
            Some(state),
            state,
            "late_bill_reconciled",
            Some(source),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    /// On startup, in-flight local work is classified as unknown rather than
    /// silently retried or duplicated. Queued and cancelled jobs are preserved.
    pub fn recover(&self) -> Result<RecoveryReport> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let mut stmt = tx
            .prepare("SELECT id, state FROM jobs")
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql_error)?;
        let mut in_flight = Vec::new();
        let mut queued = 0u64;
        let mut cancelled = 0u64;
        for row in rows {
            let (id, state) = row.map_err(sql_error)?;
            let state = JobState::parse(&state)?;
            match state {
                JobState::Submitting | JobState::Running => in_flight.push(id),
                JobState::Queued => queued += 1,
                JobState::CancellationRequested | JobState::Cancelled => cancelled += 1,
                _ => {}
            }
        }
        drop(stmt);
        let now = crate::time::now_unix();
        let mut unknown = 0u64;
        for id in in_flight {
            let current = read_state(&tx, &id)?;
            if current.can_transition(JobState::SubmissionUnknown) {
                tx.execute(
                    "UPDATE jobs SET state = 'submission_unknown', updated_unix = ?2 WHERE id = ?1",
                    params![id, now as i64],
                )
                .map_err(sql_error)?;
                insert_event(
                    &tx,
                    &id,
                    now,
                    Some(current),
                    JobState::SubmissionUnknown,
                    "unclean_restart",
                    Some("no durable result was committed before restart; reconcile before retry"),
                )?;
                unknown += 1;
            }
        }
        tx.commit().map_err(sql_error)?;
        Ok(RecoveryReport {
            unknown_after_restart: unknown,
            queued_preserved: queued,
            cancelled_preserved: cancelled,
        })
    }

    pub fn integrity_check(&self) -> Result<String> {
        let conn = self.lock()?;
        let result: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(sql_error)?;
        Ok(result)
    }

    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.lock()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        value
            .ok_or_else(|| RuntimeError::storage("store schema version is missing"))?
            .parse::<i64>()
            .map_err(|_| RuntimeError::storage("store schema version is not an integer"))
    }
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(sql_error)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA journal_mode = WAL;",
    )
    .map_err(sql_error)?;
    Ok(())
}

fn init_schema(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
         );",
    )
    .map_err(sql_error)?;
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    match version.as_deref() {
        Some(existing) if existing != SCHEMA_VERSION.to_string() => {
            Err(RuntimeError::storage(format!(
                "unsupported store schema version {existing}; supported version {SCHEMA_VERSION}"
            )))
        }
        Some(_) => {
            create_tables(conn)?;
            Ok(())
        }
        None => {
            let tx = conn.transaction().map_err(sql_error)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS jobs (
                    id TEXT PRIMARY KEY,
                    request_fingerprint TEXT NOT NULL,
                    input_hash TEXT NOT NULL,
                    plan_hash TEXT,
                    backend TEXT,
                    state TEXT NOT NULL,
                    seed INTEGER,
                    created_unix INTEGER NOT NULL,
                    updated_unix INTEGER NOT NULL,
                    reserved_cost_microusd INTEGER NOT NULL,
                    actual_cost_microusd INTEGER,
                    external_id TEXT,
                    attempt_ids TEXT NOT NULL DEFAULT '[]',
                    cancel_requested INTEGER NOT NULL DEFAULT 0,
                    result_json TEXT,
                    error_json TEXT
                 );
                 CREATE TABLE IF NOT EXISTS events (
                    seq INTEGER PRIMARY KEY AUTOINCREMENT,
                    job_id TEXT NOT NULL REFERENCES jobs(id),
                    at_unix INTEGER NOT NULL,
                    from_state TEXT,
                    to_state TEXT NOT NULL,
                    reason TEXT NOT NULL,
                    detail TEXT
                 );
                 CREATE INDEX IF NOT EXISTS idx_events_job ON events(job_id, seq);
                 INSERT INTO meta (key, value) VALUES ('schema_version', '1');",
            )
            .map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
            Ok(())
        }
    }
}

fn create_tables(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
            id TEXT PRIMARY KEY,
            request_fingerprint TEXT NOT NULL,
            input_hash TEXT NOT NULL,
            plan_hash TEXT,
            backend TEXT,
            state TEXT NOT NULL,
            seed INTEGER,
            created_unix INTEGER NOT NULL,
            updated_unix INTEGER NOT NULL,
            reserved_cost_microusd INTEGER NOT NULL,
            actual_cost_microusd INTEGER,
            external_id TEXT,
            attempt_ids TEXT NOT NULL DEFAULT '[]',
            cancel_requested INTEGER NOT NULL DEFAULT 0,
            result_json TEXT,
            error_json TEXT
         );
         CREATE TABLE IF NOT EXISTS events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL REFERENCES jobs(id),
            at_unix INTEGER NOT NULL,
            from_state TEXT,
            to_state TEXT NOT NULL,
            reason TEXT NOT NULL,
            detail TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_events_job ON events(job_id, seq);",
    )
    .map_err(sql_error)?;
    Ok(())
}

fn read_state(conn: &Connection, id: &str) -> Result<JobState> {
    let state: Option<String> = conn
        .query_row("SELECT state FROM jobs WHERE id = ?1", params![id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sql_error)?;
    JobState::parse(&state.ok_or_else(|| RuntimeError::storage(format!("job '{id}' not found")))?)
}

fn read_job(conn: &Connection, id: &str) -> Result<JobRecord> {
    let row = conn
        .query_row(
            "SELECT request_fingerprint, input_hash, plan_hash, backend, state, seed, created_unix, updated_unix, reserved_cost_microusd, actual_cost_microusd, external_id, attempt_ids, cancel_requested, result_json, error_json
             FROM jobs WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| RuntimeError::storage(format!("job '{id}' not found")))?;
    let state = JobState::parse(&row.4)?;
    let attempts: Vec<String> =
        serde_json::from_str(&row.11).map_err(|_| RuntimeError::storage("corrupt attempt list"))?;
    let result = match row.13 {
        Some(json) => Some(
            serde_json::from_str::<ExecutionOutcome>(&json)
                .map_err(|_| RuntimeError::storage("corrupt result payload"))?,
        ),
        None => None,
    };
    let error = match row.14 {
        Some(json) => Some(
            serde_json::from_str::<RuntimeError>(&json)
                .map_err(|_| RuntimeError::storage("corrupt error payload"))?,
        ),
        None => None,
    };
    let mut stmt = conn
        .prepare("SELECT seq, at_unix, from_state, to_state, reason, detail FROM events WHERE job_id = ?1 ORDER BY seq ASC")
        .map_err(sql_error)?;
    let event_rows = stmt
        .query_map(params![id], |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                row.get::<_, i64>(1)? as u64,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(sql_error)?;
    let mut events = Vec::new();
    for event in event_rows {
        let (seq, at_unix, from, to, reason, detail) = event.map_err(sql_error)?;
        let from = match from {
            Some(value) => Some(JobState::parse(&value)?),
            None => None,
        };
        let to = JobState::parse(&to)?;
        events.push(JobEvent {
            seq,
            at_unix,
            from,
            to,
            reason,
            detail,
        });
    }
    let record = JobRecord {
        schema_version: LIFECYCLE_SCHEMA_VERSION,
        id: JobId::parse(id).map_err(|_| RuntimeError::storage("corrupt job id"))?,
        request_fingerprint: row.0,
        input_hash: row.1,
        plan_hash: row.2,
        backend: row.3,
        state,
        seed: row.5.map(|v| v as u64),
        created_unix: row.6 as u64,
        updated_unix: row.7 as u64,
        reserved_cost_microusd: row.8 as u64,
        actual_cost_microusd: row.9.map(|v| v as u64),
        external_id: row.10,
        attempt_ids: attempts,
        cancel_requested: row.12 != 0,
        result,
        error,
        events,
    };
    record.validate()?;
    Ok(record)
}

fn insert_event(
    tx: &Transaction<'_>,
    job_id: &str,
    at_unix: u64,
    from: Option<JobState>,
    to: JobState,
    reason: &str,
    detail: Option<&str>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO events (job_id, at_unix, from_state, to_state, reason, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            job_id,
            at_unix as i64,
            from.map(|s| s.as_str()),
            to.as_str(),
            reason,
            detail
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn sql_error(error: rusqlite::Error) -> RuntimeError {
    RuntimeError::storage(format!("SQLite error: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{BackendKind, ExecutionMode, ExecutionResult, Provenance};
    use std::collections::BTreeMap;

    fn new_job() -> NewJob {
        NewJob {
            id: JobId::generate(),
            request_fingerprint: "a".repeat(64),
            input_hash: "b".repeat(64),
            created_unix: 1_700_000_000,
            reserved_cost_microusd: 0,
            seed: Some(42),
        }
    }

    fn outcome() -> ExecutionOutcome {
        let mut counts = BTreeMap::new();
        counts.insert("0".to_string(), 6);
        counts.insert("1".to_string(), 4);
        let counts = qrt_core::Counts::new(1, 10, counts).unwrap();
        let provenance = Provenance::new(
            "b".repeat(64),
            "local-statevector",
            BackendKind::Simulator,
            ExecutionMode::IdealSimulation,
            "2023-11-14T22:13:20Z",
            "2023-11-14T22:13:21Z",
            10,
        );
        ExecutionOutcome {
            result: ExecutionResult::Counts { counts },
            provenance,
        }
    }

    fn prepare_attempt(store: &Store, id: &str, attempt: &str) {
        store
            .transition(id, JobState::Validated, 1, "validated", None)
            .unwrap();
        store
            .attach_plan(id, "plan-hash", "local-statevector", 0, 2)
            .unwrap();
        store.enqueue(id, 3).unwrap();
        store.begin_attempt(id, attempt, None, 4).unwrap();
        store.mark_running(id, 5).unwrap();
    }

    #[test]
    fn create_get_list_and_events() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        let record = store.get_job(job.id.as_str()).unwrap();
        assert_eq!(record.state, JobState::Created);
        assert_eq!(record.events.len(), 1);
        assert_eq!(record.seed, Some(42));
        assert!(record.events[0].seq >= 1);
        let list = store.list_jobs(10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, job.id.as_str());
    }

    #[test]
    fn result_commit_is_idempotent_and_fenced() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        prepare_attempt(&store, job.id.as_str(), "attempt-1");
        let outcome = outcome();
        assert_eq!(
            store
                .commit_result(job.id.as_str(), "attempt-1", &outcome, 10)
                .unwrap(),
            CommitDisposition::Committed
        );
        assert_eq!(
            store
                .commit_result(job.id.as_str(), "attempt-1", &outcome, 11)
                .unwrap(),
            CommitDisposition::AlreadyCommitted
        );
        let record = store.get_job(job.id.as_str()).unwrap();
        assert_eq!(record.state, JobState::Succeeded);
        assert!(record.result.is_some());
        let result_events = record
            .events
            .iter()
            .filter(|e| e.reason == "result_committed")
            .count();
        assert_eq!(result_events, 1);
        let err = store
            .commit_result(job.id.as_str(), "stale-attempt", &outcome, 12)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn different_terminal_result_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        prepare_attempt(&store, job.id.as_str(), "attempt-1");
        let first = outcome();
        store
            .commit_result(job.id.as_str(), "attempt-1", &first, 10)
            .unwrap();
        let mut second = first.clone();
        second.provenance.completed_shots = 20;
        if let ExecutionResult::Counts { counts } = &mut second.result {
            let mut counts_map = BTreeMap::new();
            counts_map.insert("0".to_string(), 20);
            *counts = qrt_core::Counts::new(1, 20, counts_map).unwrap();
        }
        let err = store
            .commit_result(job.id.as_str(), "attempt-1", &second, 11)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Storage);
    }

    #[test]
    fn cancellation_race_allows_success_commit() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        prepare_attempt(&store, job.id.as_str(), "attempt-1");
        let state = store.request_cancel(job.id.as_str(), 6).unwrap();
        assert_eq!(state, JobState::CancellationRequested);
        assert!(store.cancel_requested(job.id.as_str()).unwrap());
        assert_eq!(
            store
                .commit_result(job.id.as_str(), "attempt-1", &outcome(), 7)
                .unwrap(),
            CommitDisposition::Committed
        );
        assert_eq!(
            store.get_job(job.id.as_str()).unwrap().state,
            JobState::Succeeded
        );
    }

    #[test]
    fn cancel_terminal_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        store
            .transition(job.id.as_str(), JobState::Cancelled, 2, "test_cancel", None)
            .unwrap();
        let err = store.request_cancel(job.id.as_str(), 3).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn recovery_marks_in_flight_unknown_without_duplicating_results() {
        let store = Store::open_in_memory().unwrap();
        let in_flight = new_job();
        store.create_job(&in_flight).unwrap();
        prepare_attempt(&store, in_flight.id.as_str(), "attempt-1");
        let completed = new_job();
        store.create_job(&completed).unwrap();
        prepare_attempt(&store, completed.id.as_str(), "attempt-2");
        store
            .commit_result(completed.id.as_str(), "attempt-2", &outcome(), 10)
            .unwrap();
        let report = store.recover().unwrap();
        assert_eq!(report.unknown_after_restart, 1);
        let record = store.get_job(in_flight.id.as_str()).unwrap();
        assert_eq!(record.state, JobState::SubmissionUnknown);
        assert!(record.result.is_none());
        let done = store.get_job(completed.id.as_str()).unwrap();
        assert_eq!(done.state, JobState::Succeeded);
        assert!(done.result.is_some());
        let events = done
            .events
            .iter()
            .filter(|e| e.reason == "result_committed")
            .count();
        assert_eq!(events, 1);
    }

    #[test]
    fn reconciliation_path() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        store
            .transition(job.id.as_str(), JobState::Validated, 1, "v", None)
            .unwrap();
        store
            .attach_plan(job.id.as_str(), "plan", "mock-simulator", 0, 2)
            .unwrap();
        store.enqueue(job.id.as_str(), 3).unwrap();
        store
            .begin_attempt(job.id.as_str(), "attempt-x", None, 4)
            .unwrap();
        let unknown = RuntimeError::unknown_submission("lost ack");
        store
            .commit_failure(job.id.as_str(), "attempt-x", &unknown, 5)
            .unwrap();
        assert_eq!(
            store.get_job(job.id.as_str()).unwrap().state,
            JobState::SubmissionUnknown
        );
        let outcome = outcome();
        assert_eq!(
            store
                .reconcile(job.id.as_str(), "attempt-x", &outcome, 6)
                .unwrap(),
            CommitDisposition::Committed
        );
        assert_eq!(
            store.get_job(job.id.as_str()).unwrap().state,
            JobState::Reconciled
        );
        let stale = store
            .reconcile(job.id.as_str(), "other", &outcome, 7)
            .unwrap_err();
        assert_eq!(stale.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn late_bill_is_visible_without_overwriting_state() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        prepare_attempt(&store, job.id.as_str(), "attempt-1");
        store
            .commit_result(job.id.as_str(), "attempt-1", &outcome(), 10)
            .unwrap();
        store
            .record_late_cost(job.id.as_str(), 1234, 11, "mock_late_bill")
            .unwrap();
        let record = store.get_job(job.id.as_str()).unwrap();
        assert_eq!(record.state, JobState::Succeeded);
        assert_eq!(record.actual_cost_microusd, Some(1234));
        assert!(record
            .events
            .iter()
            .any(|e| e.reason == "late_bill_reconciled"));
    }

    #[test]
    fn persistence_survives_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "qrt-store-test-{}-{}",
            std::process::id(),
            JobId::generate()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        let job = new_job();
        {
            let store = Store::open(&path).unwrap();
            store.create_job(&job).unwrap();
            assert_eq!(store.schema_version().unwrap(), 1);
        }
        {
            let store = Store::open(&path).unwrap();
            let record = store.get_job(job.id.as_str()).unwrap();
            assert_eq!(record.state, JobState::Created);
            assert_eq!(store.integrity_check().unwrap(), "ok");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_schema_version_is_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "qrt-store-version-{}-{}",
            std::process::id(),
            JobId::generate()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta (key, value) VALUES ('schema_version', '99');",
            )
            .unwrap();
        }
        let err = Store::open(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Storage);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_transition_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        let err = store
            .transition(job.id.as_str(), JobState::Succeeded, 2, "bad", None)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Storage);
    }

    #[test]
    fn stale_attempt_failure_is_rejected() {
        let store = Store::open_in_memory().unwrap();
        let job = new_job();
        store.create_job(&job).unwrap();
        prepare_attempt(&store, job.id.as_str(), "attempt-1");
        let err = store
            .commit_failure(
                job.id.as_str(),
                "attempt-0",
                &RuntimeError::internal("boom"),
                6,
            )
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
