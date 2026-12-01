//! Durable local job ledger backed by SQLite (bundled). State updates, events
//! and results are committed in transactions; results are idempotently fenced by
//! the latest worker attempt id.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use qrt_core::{ErrorKind, ExecutionOutcome, JobId, Result, RuntimeError};

use crate::admission::ProviderAttemptRecord;
use crate::lifecycle::{
    CommitDisposition, JobEvent, JobRecord, JobState, NewJob, LIFECYCLE_SCHEMA_VERSION,
};
use crate::planner::ExecutionPlan;
use crate::time::unix_to_rfc3339;

const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredGraphChild {
    pub job_id: String,
    pub node_id: String,
    pub ordinal: usize,
    pub role: String,
    pub attempt_id: String,
    pub target_json: Option<String>,
    pub compiled_hash: String,
    pub shots: u64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_hash: Option<String>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphAdmissionEntry {
    pub job_id: String,
    pub tenant: String,
    pub amount_microusd: u64,
    pub state: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredExecutionGraph {
    pub job_id: String,
    pub graph_id: String,
    pub graph_hash: String,
    pub graph_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_json: Option<String>,
    pub created_unix: u64,
    pub updated_unix: u64,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderBudgetEntry {
    pub job_id: String,
    pub reserved_microusd: u64,
    pub actual_microusd: Option<u64>,
    pub state: String,
    pub updated_unix: u64,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderIncident {
    pub id: u64,
    pub job_id: String,
    pub kind: String,
    pub detail: Option<String>,
    pub at_unix: u64,
}

fn decode_provider_attempt(payload: Option<String>) -> Result<Option<ProviderAttemptRecord>> {
    match payload {
        Some(payload) => {
            let record: ProviderAttemptRecord = serde_json::from_str(&payload)
                .map_err(|_| RuntimeError::storage("stored provider attempt record is corrupt"))?;
            record.validate()?;
            Ok(Some(record))
        }
        None => Ok(None),
    }
}

fn provider_reserved_total(conn: &Connection) -> Result<u64> {
    let total: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(amount_microusd), 0) FROM provider_budget WHERE state IN ('reserved', 'uncertain')",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    Ok(total.max(0) as u64)
}

fn provider_reserved_total_tx(tx: &Transaction<'_>) -> Result<u64> {
    let total: i64 = tx
        .query_row(
            "SELECT COALESCE(SUM(amount_microusd), 0) FROM provider_budget WHERE state IN ('reserved', 'uncertain')",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    Ok(total.max(0) as u64)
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

    /// Persist the immutable plan snapshot used for QEA decision evidence. The
    /// snapshot contains no circuit, credential or provider receipt payload and
    /// is not used as authorization.
    pub fn save_plan_snapshot(
        &self,
        job_id: &str,
        plan: &ExecutionPlan,
        at_unix: u64,
    ) -> Result<()> {
        let payload = serde_json::to_string(plan)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO plan_snapshots (job_id, plan_json, created_unix) VALUES (?1, ?2, ?3)
             ON CONFLICT(job_id) DO UPDATE SET plan_json = excluded.plan_json, created_unix = excluded.created_unix",
            params![job_id, payload, at_unix as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn load_plan_snapshot(&self, job_id: &str) -> Result<Option<ExecutionPlan>> {
        let conn = self.lock()?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT plan_json FROM plan_snapshots WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        match payload {
            Some(payload) => {
                let plan: ExecutionPlan = serde_json::from_str(&payload)
                    .map_err(|_| RuntimeError::storage("stored plan snapshot is corrupt"))?;
                Ok(Some(plan))
            }
            None => Ok(None),
        }
    }

    /// Persist a versioned execution graph as the durable parent authority.
    /// The graph JSON contains no credentials or provider receipts.
    pub fn save_execution_graph(
        &self,
        job_id: &str,
        graph_id: &str,
        graph_hash: &str,
        graph_json: &str,
        at_unix: u64,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO execution_graphs (job_id, graph_id, graph_hash, graph_json, result_json, created_unix, updated_unix)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)
             ON CONFLICT(job_id) DO UPDATE SET graph_id = excluded.graph_id, graph_hash = excluded.graph_hash,
                graph_json = excluded.graph_json, updated_unix = excluded.updated_unix",
            params![job_id, graph_id, graph_hash, graph_json, at_unix as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn save_execution_graph_result(
        &self,
        job_id: &str,
        result_json: &str,
        at_unix: u64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE execution_graphs SET result_json = ?2, updated_unix = ?3 WHERE job_id = ?1",
                params![job_id, result_json, at_unix as i64],
            )
            .map_err(sql_error)?;
        if changed == 0 {
            return Err(RuntimeError::storage(
                "execution graph job does not exist for result commit",
            ));
        }
        Ok(())
    }

    pub fn load_execution_graph(&self, job_id: &str) -> Result<Option<StoredExecutionGraph>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT job_id, graph_id, graph_hash, graph_json, result_json, created_unix, updated_unix
             FROM execution_graphs WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok(StoredExecutionGraph {
                    job_id: row.get(0)?,
                    graph_id: row.get(1)?,
                    graph_hash: row.get(2)?,
                    graph_json: row.get(3)?,
                    result_json: row.get(4)?,
                    created_unix: row.get::<_, i64>(5)? as u64,
                    updated_unix: row.get::<_, i64>(6)? as u64,
                })
            },
        )
        .optional()
        .map_err(sql_error)
    }

    /// Persist immutable child node definitions for a graph parent. The graph
    /// hash must match the stored parent; a changed graph revision is refused
    /// instead of silently mixing materializations.
    pub fn save_graph_children(
        &self,
        job_id: &str,
        graph: &crate::execution_graph::ExecutionGraph,
        at_unix: u64,
    ) -> Result<()> {
        let graph_hash = graph.hash()?;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let stored_hash: Option<String> = tx
            .query_row(
                "SELECT graph_hash FROM execution_graphs WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if stored_hash.as_deref() != Some(graph_hash.as_str()) {
            return Err(RuntimeError::storage(
                "stored execution graph hash does not match child materialization",
            ));
        }
        for node in &graph.nodes {
            let target_json = node
                .target
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            tx.execute(
                "INSERT INTO graph_children
                    (job_id, node_id, ordinal, role, attempt_id, target_json, compiled_hash, shots, status, result_json, receipt_hash, updated_unix)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', NULL, NULL, ?9)
                 ON CONFLICT(job_id, node_id) DO UPDATE SET
                    ordinal = excluded.ordinal,
                    role = excluded.role,
                    target_json = excluded.target_json,
                    compiled_hash = excluded.compiled_hash,
                    shots = excluded.shots,
                    updated_unix = excluded.updated_unix
                 WHERE graph_children.attempt_id = excluded.attempt_id",
                params![
                    job_id,
                    node.node_id,
                    node.ordinal as i64,
                    format!("{:?}", node.role).to_ascii_lowercase(),
                    node.attempt_id,
                    target_json,
                    node.compiled_hash,
                    node.shots as i64,
                    at_unix as i64
                ],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    /// Commit one child result with attempt fencing and idempotent receipts.
    /// A duplicate identical receipt is accepted; a conflicting receipt or a
    /// stale attempt is refused.
    pub fn commit_graph_child(
        &self,
        job_id: &str,
        node_id: &str,
        attempt_id: &str,
        result: &crate::execution_graph::GraphNodeResult,
        at_unix: u64,
    ) -> Result<CommitDisposition> {
        let result_json = serde_json::to_string(result)?;
        let receipt_hash = qrt_core::hash_bytes(result_json.as_bytes());
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let stored: Option<(String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT attempt_id, status, receipt_hash FROM graph_children WHERE job_id = ?1 AND node_id = ?2",
                params![job_id, node_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_error)?;
        let (stored_attempt, status, existing_receipt) = stored.ok_or_else(|| {
            RuntimeError::storage("graph child is not materialized for this parent")
        })?;
        if stored_attempt != attempt_id {
            return Err(
                RuntimeError::invalid("stale graph child attempt cannot commit a result")
                    .with_detail("attempt_id", attempt_id.to_string())
                    .with_detail("stored_attempt_id", stored_attempt),
            );
        }
        if let Some(existing) = &existing_receipt {
            if existing == &receipt_hash {
                return Ok(CommitDisposition::AlreadyCommitted);
            }
            return Err(RuntimeError::storage(
                "graph child already has a different terminal receipt",
            ));
        }
        tx.execute(
            "INSERT INTO graph_receipts (job_id, node_id, attempt_id, receipt_hash, status, created_unix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                job_id,
                node_id,
                attempt_id,
                receipt_hash,
                result.status,
                at_unix as i64
            ],
        )
        .map_err(sql_error)?;
        tx.execute(
            "UPDATE graph_children SET status = ?3, result_json = ?4, receipt_hash = ?5, updated_unix = ?6
             WHERE job_id = ?1 AND node_id = ?2",
            params![
                job_id,
                node_id,
                result.status,
                result_json,
                receipt_hash,
                at_unix as i64
            ],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        let _ = status;
        Ok(CommitDisposition::Committed)
    }

    pub fn load_graph_children(&self, job_id: &str) -> Result<Vec<StoredGraphChild>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT job_id, node_id, ordinal, role, attempt_id, target_json, compiled_hash, shots, status, result_json, receipt_hash, updated_unix
                 FROM graph_children WHERE job_id = ?1 ORDER BY ordinal ASC",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![job_id], |row| {
                Ok(StoredGraphChild {
                    job_id: row.get(0)?,
                    node_id: row.get(1)?,
                    ordinal: row.get::<_, i64>(2)? as usize,
                    role: row.get(3)?,
                    attempt_id: row.get(4)?,
                    target_json: row.get(5)?,
                    compiled_hash: row.get(6)?,
                    shots: row.get::<_, i64>(7)? as u64,
                    status: row.get(8)?,
                    result_json: row.get(9)?,
                    receipt_hash: row.get(10)?,
                    updated_unix: row.get::<_, i64>(11)? as u64,
                })
            })
            .map_err(sql_error)?;
        let mut children = Vec::new();
        for row in rows {
            children.push(row.map_err(sql_error)?);
        }
        Ok(children)
    }

    pub fn load_graph_child_results(
        &self,
        job_id: &str,
    ) -> Result<Vec<(String, crate::execution_graph::GraphNodeResult)>> {
        let children = self.load_graph_children(job_id)?;
        let mut results = Vec::new();
        for child in children {
            if let Some(payload) = child.result_json {
                let result: crate::execution_graph::GraphNodeResult =
                    serde_json::from_str(&payload).map_err(|_| {
                        RuntimeError::storage("stored graph child result is corrupt")
                    })?;
                results.push((child.node_id, result));
            }
        }
        Ok(results)
    }

    /// Atomic cross-parent aggregate admission against a shared money cap.
    /// Concurrent calls are serialized by the store mutex and a transaction.
    pub fn admit_graph_budget(
        &self,
        job_id: &str,
        tenant: &str,
        amount_microusd: u64,
        cap_microusd: u64,
    ) -> Result<GraphAdmissionEntry> {
        if tenant.is_empty() || tenant.len() > 128 {
            return Err(RuntimeError::invalid("graph admission tenant is invalid"));
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if let Some(existing) = tx
            .query_row(
                "SELECT tenant, amount_microusd, state FROM graph_admissions WHERE job_id = ?1",
                params![job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?
        {
            if existing.2 != "released" {
                return Ok(GraphAdmissionEntry {
                    job_id: job_id.to_string(),
                    tenant: existing.0,
                    amount_microusd: existing.1,
                    state: existing.2,
                    updated_unix: crate::time::now_unix(),
                });
            }
        }
        let held: i64 = tx
            .query_row(
                "SELECT COALESCE(SUM(amount_microusd), 0) FROM graph_admissions
                 WHERE tenant = ?1 AND state IN ('held', 'unknown') AND job_id != ?2",
                params![tenant, job_id],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let held = held.max(0) as u64;
        let total = held
            .checked_add(amount_microusd)
            .ok_or_else(|| RuntimeError::budget("graph admission amount overflows u64"))?;
        if total > cap_microusd {
            return Err(RuntimeError::budget(format!(
                "aggregate graph admission {total} micro-USD exceeds cap {cap_microusd}"
            ))
            .with_detail("code", "AGGREGATE_BUDGET_EXCEEDED")
            .with_detail("tenant", tenant.to_string()));
        }
        let now = crate::time::now_unix();
        tx.execute(
            "INSERT INTO graph_admissions (job_id, tenant, amount_microusd, state, updated_unix)
             VALUES (?1, ?2, ?3, 'held', ?4)
             ON CONFLICT(job_id) DO UPDATE SET tenant = excluded.tenant,
                amount_microusd = excluded.amount_microusd, state = 'held', updated_unix = excluded.updated_unix",
            params![job_id, tenant, amount_microusd as i64, now as i64],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(GraphAdmissionEntry {
            job_id: job_id.to_string(),
            tenant: tenant.to_string(),
            amount_microusd,
            state: "held".to_string(),
            updated_unix: now,
        })
    }

    pub fn release_graph_budget(&self, job_id: &str, state: &str) -> Result<()> {
        if !matches!(state, "released" | "overrun" | "unknown") {
            return Err(RuntimeError::invalid(
                "invalid graph admission release state",
            ));
        }
        let conn = self.lock()?;
        conn.execute(
            "UPDATE graph_admissions SET state = ?2, updated_unix = ?3 WHERE job_id = ?1",
            params![job_id, state, crate::time::now_unix() as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn graph_admission(&self, job_id: &str) -> Result<Option<GraphAdmissionEntry>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT job_id, tenant, amount_microusd, state, updated_unix FROM graph_admissions WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok(GraphAdmissionEntry {
                    job_id: row.get(0)?,
                    tenant: row.get(1)?,
                    amount_microusd: row.get::<_, i64>(2)? as u64,
                    state: row.get(3)?,
                    updated_unix: row.get::<_, i64>(4)? as u64,
                })
            },
        )
        .optional()
        .map_err(sql_error)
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
        tx.execute("DELETE FROM job_leases WHERE job_id = ?1", params![id])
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
        if target.is_terminal() {
            tx.execute("DELETE FROM job_leases WHERE job_id = ?1", params![id])
                .map_err(sql_error)?;
        }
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
        tx.execute("DELETE FROM job_leases WHERE job_id = ?1", params![id])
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
            let lease_active: Option<i64> = tx
                .query_row(
                    "SELECT expires_unix FROM job_leases WHERE job_id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            if lease_active
                .map(|expires| expires as u64 > now)
                .unwrap_or(false)
            {
                // Another live process holds a renewable lease; do not claim it
                // as a crash from a mere status/reconcile reader.
                continue;
            }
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

    // ---- Worker leases ----------------------------------------------------------
    //
    // A short renewable lease prevents a second process that merely opens the
    // same store (for status/reconcile) from classifying another live process's
    // in-flight job as a crash. Recovery only claims jobs whose lease is absent
    // or expired.

    pub fn acquire_job_lease(&self, job_id: &str, owner: &str, expires_unix: u64) -> Result<()> {
        if owner.is_empty() || owner.len() > 128 {
            return Err(RuntimeError::invalid("worker lease owner is invalid"));
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO job_leases (job_id, owner, expires_unix) VALUES (?1, ?2, ?3)
             ON CONFLICT(job_id) DO UPDATE SET owner = excluded.owner, expires_unix = excluded.expires_unix",
            params![job_id, owner, expires_unix as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn renew_job_lease(&self, job_id: &str, owner: &str, expires_unix: u64) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE job_leases SET expires_unix = ?3 WHERE job_id = ?1 AND owner = ?2",
                params![job_id, owner, expires_unix as i64],
            )
            .map_err(sql_error)?;
        Ok(changed > 0)
    }

    pub fn release_job_lease(&self, job_id: &str) -> Result<()> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM job_leases WHERE job_id = ?1", params![job_id])
            .map_err(sql_error)?;
        Ok(())
    }

    // ---- Provider budget ledger -------------------------------------------------
    //
    // Reserved provider funds are global across active jobs and child attempts.
    // Unknown/uncertain attempts keep their reservation until a late actual
    // usage arrives; failed admission before any provider write releases it
    // explicitly. All arithmetic is checked integer micro-USD.

    pub fn provider_budget_total_reserved(&self) -> Result<u64> {
        let conn = self.lock()?;
        provider_reserved_total(&conn)
    }

    pub fn try_reserve_provider_budget(
        &self,
        job_id: &str,
        amount_microusd: u64,
        cap_microusd: u64,
        at_unix: u64,
        source: &str,
    ) -> Result<u64> {
        if cap_microusd == 0 {
            return Err(RuntimeError::budget(
                "provider budget cap is zero; zero-spend default refuses reservations",
            )
            .with_detail("provider_code", "UNBOUNDED_SPEND"));
        }
        if amount_microusd > i64::MAX as u64 {
            return Err(RuntimeError::budget(
                "provider reservation amount is outside the durable integer range",
            )
            .with_detail("provider_code", "PROVIDER_BUDGET_OVERFLOW"));
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT amount_microusd, state FROM provider_budget WHERE job_id = ?1",
                params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        if let Some((existing_amount, state)) = existing {
            if state == "reserved" || state == "uncertain" {
                if existing_amount as u64 == amount_microusd {
                    return provider_reserved_total_tx(&tx);
                }
                return Err(RuntimeError::budget(
                    "job already holds a different provider reservation",
                ));
            }
            let total = provider_reserved_total_tx(&tx)?;
            let next = total
                .checked_add(amount_microusd)
                .ok_or_else(|| RuntimeError::budget("provider budget reservation overflows u64"))?;
            if next > cap_microusd {
                return Err(RuntimeError::budget(format!(
                    "provider reservation {amount_microusd} would exceed the global cap {cap_microusd}"
                ))
                .with_detail("provider_code", "PROVIDER_BUDGET_EXHAUSTED"));
            }
            tx.execute(
                "UPDATE provider_budget SET amount_microusd = ?2, actual_microusd = NULL, state = 'reserved', updated_unix = ?3, source = ?4 WHERE job_id = ?1",
                params![job_id, amount_microusd as i64, at_unix as i64, source],
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO provider_incidents (job_id, kind, detail, at_unix) VALUES (?1, 'provider_reservation_retried', ?2, ?3)",
                params![job_id, source, at_unix as i64],
            )
            .map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
            return Ok(next);
        }
        let total = provider_reserved_total_tx(&tx)?;
        let next = total
            .checked_add(amount_microusd)
            .ok_or_else(|| RuntimeError::budget("provider budget reservation overflows u64"))?;
        if next > cap_microusd {
            return Err(RuntimeError::budget(format!(
                "provider reservation {amount_microusd} would exceed the global cap {cap_microusd}"
            ))
            .with_detail("provider_code", "PROVIDER_BUDGET_EXHAUSTED"));
        }
        tx.execute(
            "INSERT INTO provider_budget (job_id, amount_microusd, actual_microusd, state, updated_unix, source)
             VALUES (?1, ?2, NULL, 'reserved', ?3, ?4)",
            params![job_id, amount_microusd as i64, at_unix as i64, source],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(next)
    }

    pub fn settle_provider_budget(
        &self,
        job_id: &str,
        actual_microusd: Option<u64>,
        at_unix: u64,
        source: &str,
    ) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let existing: Option<(i64, Option<i64>, String)> = tx
            .query_row(
                "SELECT amount_microusd, actual_microusd, state FROM provider_budget WHERE job_id = ?1",
                params![job_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(sql_error)?;
        if actual_microusd
            .map(|actual| actual > i64::MAX as u64)
            .unwrap_or(false)
        {
            return Err(RuntimeError::budget(
                "provider actual usage is outside the durable integer range",
            )
            .with_detail("provider_code", "PROVIDER_BUDGET_OVERFLOW"));
        }
        let Some((reserved, previous_actual, state)) = existing else {
            return Err(RuntimeError::storage(
                "no durable provider reservation exists for this job",
            ));
        };
        let reserved = reserved as u64;
        let actual = actual_microusd.or(previous_actual.map(|value| value as u64));
        let new_state = if actual.is_some() {
            "settled"
        } else {
            "uncertain"
        };
        if let Some(actual) = actual {
            if actual > reserved {
                tx.execute(
                    "INSERT INTO provider_incidents (job_id, kind, detail, at_unix) VALUES (?1, 'provider_overspend', ?2, ?3)",
                    params![
                        job_id,
                        format!("actual {actual} exceeds reserved {reserved} ({source})"),
                        at_unix as i64
                    ],
                )
                .map_err(sql_error)?;
            }
        } else if state == "released" || state == "settled" {
            return Err(RuntimeError::storage(
                "cannot reopen a settled provider reservation as uncertain",
            ));
        }
        tx.execute(
            "UPDATE provider_budget SET actual_microusd = ?2, state = ?3, updated_unix = ?4, source = ?5 WHERE job_id = ?1",
            params![
                job_id,
                actual.map(|value| value as i64),
                new_state,
                at_unix as i64,
                source
            ],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn release_provider_budget(&self, job_id: &str, at_unix: u64, reason: &str) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let state: Option<String> = tx
            .query_row(
                "SELECT state FROM provider_budget WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        match state.as_deref() {
            Some("reserved") | Some("uncertain") => {
                tx.execute(
                    "UPDATE provider_budget SET state = 'released', updated_unix = ?2, source = ?3 WHERE job_id = ?1",
                    params![job_id, at_unix as i64, reason],
                )
                .map_err(sql_error)?;
            }
            Some(_) => {}
            None => return Ok(()),
        }
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn provider_budget_entry(&self, job_id: &str) -> Result<Option<ProviderBudgetEntry>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT job_id, amount_microusd, actual_microusd, state, updated_unix, source FROM provider_budget WHERE job_id = ?1",
            params![job_id],
            |row| {
                Ok(ProviderBudgetEntry {
                    job_id: row.get(0)?,
                    reserved_microusd: row.get::<_, i64>(1)? as u64,
                    actual_microusd: row.get::<_, Option<i64>>(2)?.map(|value| value as u64),
                    state: row.get(3)?,
                    updated_unix: row.get::<_, i64>(4)? as u64,
                    source: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(sql_error)
    }

    pub fn record_provider_incident(
        &self,
        job_id: &str,
        kind: &str,
        detail: &str,
        at_unix: u64,
    ) -> Result<()> {
        if kind.is_empty() || kind.len() > 64 {
            return Err(RuntimeError::invalid("provider incident kind is invalid"));
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO provider_incidents (job_id, kind, detail, at_unix) VALUES (?1, ?2, ?3, ?4)",
            params![job_id, kind, detail.chars().take(512).collect::<String>(), at_unix as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn provider_incidents(&self, job_id: &str, limit: usize) -> Result<Vec<ProviderIncident>> {
        let conn = self.lock()?;
        let limit = limit.clamp(1, 1000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id, job_id, kind, detail, at_unix FROM provider_incidents WHERE job_id = ?1 ORDER BY id ASC LIMIT ?2",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![job_id, limit], |row| {
                Ok(ProviderIncident {
                    id: row.get::<_, i64>(0)? as u64,
                    job_id: row.get(1)?,
                    kind: row.get(2)?,
                    detail: row.get(3)?,
                    at_unix: row.get::<_, i64>(4)? as u64,
                })
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    // ---- Provider attempts ------------------------------------------------------

    pub fn save_provider_attempt(
        &self,
        record: &ProviderAttemptRecord,
        at_unix: u64,
    ) -> Result<()> {
        record.validate()?;
        let payload = serde_json::to_string(record)?;
        if payload.len() > 4 * 1024 * 1024 {
            return Err(RuntimeError::budget(
                "provider attempt record exceeds the size limit",
            ));
        }
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO provider_attempts (attempt_id, job_id, provider, record_json, updated_unix)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(attempt_id) DO UPDATE SET record_json = excluded.record_json, updated_unix = excluded.updated_unix",
            params![
                record.attempt_id,
                record.job_id,
                record.provider,
                payload,
                at_unix as i64
            ],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn load_provider_attempt(&self, attempt_id: &str) -> Result<Option<ProviderAttemptRecord>> {
        let conn = self.lock()?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT record_json FROM provider_attempts WHERE attempt_id = ?1",
                params![attempt_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        decode_provider_attempt(payload)
    }

    pub fn load_provider_attempt_by_job(
        &self,
        job_id: &str,
    ) -> Result<Option<ProviderAttemptRecord>> {
        let conn = self.lock()?;
        let payload: Option<String> = conn
            .query_row(
                "SELECT record_json FROM provider_attempts WHERE job_id = ?1 ORDER BY updated_unix DESC, attempt_id ASC LIMIT 1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        decode_provider_attempt(payload)
    }

    pub fn set_provider_external_id(
        &self,
        attempt_id: &str,
        external_id: &str,
        at_unix: u64,
    ) -> Result<()> {
        if external_id.is_empty() || external_id.len() > 512 {
            return Err(RuntimeError::invalid("external provider id is invalid"));
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let payload: Option<String> = tx
            .query_row(
                "SELECT record_json FROM provider_attempts WHERE attempt_id = ?1",
                params![attempt_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(payload) = payload else {
            return Err(RuntimeError::storage(
                "no provider attempt record exists for this attempt",
            ));
        };
        let mut record: ProviderAttemptRecord = serde_json::from_str(&payload)
            .map_err(|_| RuntimeError::storage("stored provider attempt record is corrupt"))?;
        if let Some(existing) = &record.external_id {
            if existing != external_id {
                return Err(RuntimeError::storage(
                    "provider attempt already has a different external handle",
                ));
            }
        }
        record.external_id = Some(external_id.to_string());
        let payload = serde_json::to_string(&record)?;
        tx.execute(
            "UPDATE provider_attempts SET record_json = ?2, updated_unix = ?3 WHERE attempt_id = ?1",
            params![attempt_id, payload, at_unix as i64],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn set_provider_transport(
        &self,
        attempt_id: &str,
        transport: &str,
        at_unix: u64,
    ) -> Result<()> {
        if transport.is_empty() || transport.len() > 64 {
            return Err(RuntimeError::invalid("provider transport label is invalid"));
        }
        let Some(mut record) = self.load_provider_attempt(attempt_id)? else {
            return Err(RuntimeError::storage(
                "no provider attempt record exists for this attempt",
            ));
        };
        record.transport = transport.to_string();
        self.save_provider_attempt(&record, at_unix)
    }

    pub fn record_late_provider_result(
        &self,
        job_id: &str,
        result_digest: &str,
        at_unix: u64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let state = read_state(&tx, job_id)?;
        insert_event(
            &tx,
            job_id,
            at_unix,
            Some(state),
            state,
            "late_provider_result_observed",
            Some(&result_digest.chars().take(128).collect::<String>()),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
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
         );
         CREATE TABLE IF NOT EXISTS execution_graphs (
            job_id TEXT PRIMARY KEY,
            graph_id TEXT NOT NULL,
            graph_hash TEXT NOT NULL,
            graph_json TEXT NOT NULL,
            result_json TEXT,
            created_unix INTEGER NOT NULL,
            updated_unix INTEGER NOT NULL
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
         CREATE TABLE IF NOT EXISTS plan_snapshots (
            job_id TEXT PRIMARY KEY,
            plan_json TEXT NOT NULL,
            created_unix INTEGER NOT NULL
         );
                 CREATE TABLE IF NOT EXISTS plan_snapshots (
                    job_id TEXT PRIMARY KEY,
                    plan_json TEXT NOT NULL,
                    created_unix INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS provider_budget (
                    job_id TEXT PRIMARY KEY,
                    amount_microusd INTEGER NOT NULL,
                    actual_microusd INTEGER,
                    state TEXT NOT NULL,
                    updated_unix INTEGER NOT NULL,
                    source TEXT
                 );
                 CREATE TABLE IF NOT EXISTS provider_incidents (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    job_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    detail TEXT,
                    at_unix INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS provider_attempts (
                    attempt_id TEXT PRIMARY KEY,
                    job_id TEXT NOT NULL,
                    provider TEXT NOT NULL,
                    record_json TEXT NOT NULL,
                    updated_unix INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_provider_attempt_job ON provider_attempts(job_id);
                 CREATE TABLE IF NOT EXISTS job_leases (
                    job_id TEXT PRIMARY KEY,
                    owner TEXT NOT NULL,
                    expires_unix INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS graph_children (
                    job_id TEXT NOT NULL,
                    node_id TEXT NOT NULL,
                    ordinal INTEGER NOT NULL,
                    role TEXT NOT NULL,
                    attempt_id TEXT NOT NULL,
                    target_json TEXT,
                    compiled_hash TEXT NOT NULL,
                    shots INTEGER NOT NULL,
                    status TEXT NOT NULL,
                    result_json TEXT,
                    receipt_hash TEXT,
                    updated_unix INTEGER NOT NULL,
                    PRIMARY KEY (job_id, node_id)
                 );
                 CREATE INDEX IF NOT EXISTS idx_graph_children_job ON graph_children(job_id, ordinal);
                 CREATE TABLE IF NOT EXISTS graph_receipts (
                    job_id TEXT NOT NULL,
                    node_id TEXT NOT NULL,
                    attempt_id TEXT NOT NULL,
                    receipt_hash TEXT NOT NULL,
                    status TEXT NOT NULL,
                    created_unix INTEGER NOT NULL,
                    PRIMARY KEY (job_id, node_id, attempt_id)
                 );
                 CREATE TABLE IF NOT EXISTS graph_admissions (
                    job_id TEXT PRIMARY KEY,
                    tenant TEXT NOT NULL,
                    amount_microusd INTEGER NOT NULL,
                    state TEXT NOT NULL,
                    updated_unix INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_graph_admission_tenant ON graph_admissions(tenant, state);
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
         CREATE INDEX IF NOT EXISTS idx_events_job ON events(job_id, seq);
         CREATE TABLE IF NOT EXISTS plan_snapshots (
            job_id TEXT PRIMARY KEY,
            plan_json TEXT NOT NULL,
            created_unix INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS provider_budget (
            job_id TEXT PRIMARY KEY,
            amount_microusd INTEGER NOT NULL,
            actual_microusd INTEGER,
            state TEXT NOT NULL,
            updated_unix INTEGER NOT NULL,
            source TEXT
         );
         CREATE TABLE IF NOT EXISTS provider_incidents (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            detail TEXT,
            at_unix INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS provider_attempts (
            attempt_id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            record_json TEXT NOT NULL,
            updated_unix INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_provider_attempt_job ON provider_attempts(job_id);
         CREATE TABLE IF NOT EXISTS job_leases (
            job_id TEXT PRIMARY KEY,
            owner TEXT NOT NULL,
            expires_unix INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS graph_children (
            job_id TEXT NOT NULL,
            node_id TEXT NOT NULL,
            ordinal INTEGER NOT NULL,
            role TEXT NOT NULL,
            attempt_id TEXT NOT NULL,
            target_json TEXT,
            compiled_hash TEXT NOT NULL,
            shots INTEGER NOT NULL,
            status TEXT NOT NULL,
            result_json TEXT,
            receipt_hash TEXT,
            updated_unix INTEGER NOT NULL,
            PRIMARY KEY (job_id, node_id)
         );
         CREATE INDEX IF NOT EXISTS idx_graph_children_job ON graph_children(job_id, ordinal);
         CREATE TABLE IF NOT EXISTS graph_receipts (
            job_id TEXT NOT NULL,
            node_id TEXT NOT NULL,
            attempt_id TEXT NOT NULL,
            receipt_hash TEXT NOT NULL,
            status TEXT NOT NULL,
            created_unix INTEGER NOT NULL,
            PRIMARY KEY (job_id, node_id, attempt_id)
         );
         CREATE TABLE IF NOT EXISTS graph_admissions (
            job_id TEXT PRIMARY KEY,
            tenant TEXT NOT NULL,
            amount_microusd INTEGER NOT NULL,
            state TEXT NOT NULL,
            updated_unix INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_graph_admission_tenant ON graph_admissions(tenant, state);",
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
    fn recovery_respects_active_worker_leases_and_expires_crashed_ones() {
        let store = Store::open_in_memory().unwrap();
        let active = new_job();
        store.create_job(&active).unwrap();
        prepare_attempt(&store, active.id.as_str(), "attempt-active");
        let now = crate::time::now_unix();
        store
            .acquire_job_lease(active.id.as_str(), "worker-live", now + 60)
            .unwrap();
        let crashed = new_job();
        store.create_job(&crashed).unwrap();
        prepare_attempt(&store, crashed.id.as_str(), "attempt-crashed");
        store
            .acquire_job_lease(crashed.id.as_str(), "worker-dead", now.saturating_sub(1))
            .unwrap();
        let report = store.recover().unwrap();
        assert_eq!(report.unknown_after_restart, 1);
        assert_eq!(
            store.get_job(active.id.as_str()).unwrap().state,
            JobState::Running
        );
        assert_eq!(
            store.get_job(crashed.id.as_str()).unwrap().state,
            JobState::SubmissionUnknown
        );
        assert!(!store
            .renew_job_lease(active.id.as_str(), "other-worker", now + 120)
            .unwrap());
        assert!(store
            .renew_job_lease(active.id.as_str(), "worker-live", now + 120)
            .unwrap());
    }

    #[test]
    fn provider_budget_reservation_is_atomic_and_bounded() {
        let store = Store::open_in_memory().unwrap();
        let job_a = JobId::generate();
        let job_b = JobId::generate();
        store
            .try_reserve_provider_budget(job_a.as_str(), 600, 1000, 1, "test")
            .unwrap();
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 600);
        let error = store
            .try_reserve_provider_budget(job_b.as_str(), 500, 1000, 2, "test")
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Budget);
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 600);
        // Retaining funds for an uncertain attempt still counts against the cap.
        store
            .settle_provider_budget(job_a.as_str(), None, 3, "unknown_usage")
            .unwrap();
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 600);
        let error = store
            .try_reserve_provider_budget(job_b.as_str(), 500, 1000, 4, "test")
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Budget);
        // A late known actual releases the retention and records an overspend.
        store
            .settle_provider_budget(job_a.as_str(), Some(700), 5, "late_usage")
            .unwrap();
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);
        assert!(store
            .provider_incidents(job_a.as_str(), 10)
            .unwrap()
            .iter()
            .any(|incident| incident.kind == "provider_overspend"));
        store
            .try_reserve_provider_budget(job_b.as_str(), 1000, 1000, 6, "test")
            .unwrap();
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 1000);
    }

    #[test]
    fn concurrent_provider_reservations_never_exceed_the_cap() {
        let store = std::sync::Arc::new(Store::open_in_memory().unwrap());
        let mut handles = Vec::new();
        for index in 0..8u64 {
            let store = store.clone();
            handles.push(std::thread::spawn(move || {
                let id = JobId::generate();
                store.try_reserve_provider_budget(id.as_str(), 300, 1000, index, "concurrent")
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        let accepted = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(accepted, 3);
        assert_eq!(store.provider_budget_total_reserved().unwrap(), 900);
        assert!(results
            .iter()
            .filter(|result| result.is_err())
            .all(|result| result.as_ref().unwrap_err().kind == ErrorKind::Budget));
    }

    #[test]
    fn provider_budget_overflow_cannot_wrap() {
        let store = Store::open_in_memory().unwrap();
        let job = JobId::generate();
        let error = store
            .try_reserve_provider_budget(job.as_str(), u64::MAX, u64::MAX, 1, "test")
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Budget);
        store
            .try_reserve_provider_budget(job.as_str(), i64::MAX as u64, i64::MAX as u64, 2, "test")
            .unwrap();
        let job_b = JobId::generate();
        let error = store
            .try_reserve_provider_budget(job_b.as_str(), 1, i64::MAX as u64, 3, "test")
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Budget);
        assert_eq!(
            store.provider_budget_total_reserved().unwrap(),
            i64::MAX as u64
        );
    }

    #[test]
    fn provider_attempt_records_round_trip_and_late_results_are_visible() {
        let store = Store::open_in_memory().unwrap();
        let job = JobId::generate();
        store.create_job(&new_job_with_id(&job)).unwrap();
        let record = crate::admission::ProviderAttemptRecord {
            schema_version: crate::admission::PROVIDER_ATTEMPT_SCHEMA_VERSION,
            job_id: job.as_str().to_string(),
            attempt_id: "att-provider-1".to_string(),
            provider: "ibm-quantum".to_string(),
            device: "offline-ibm-5q-line-fixture".to_string(),
            config_path: "providers.json".to_string(),
            fixture_path: "fixture.json".to_string(),
            state_dir: "state".to_string(),
            credential_env: "QRT_TEST_TOKEN".to_string(),
            shots: 10,
            seed: 3,
            request_fingerprint: "c".repeat(64),
            plan_hash: "d".repeat(64),
            canonical_circuit: serde_json::json!({"num_qubits": 2}),
            external_id: None,
            transport: "intercepted_offline".to_string(),
        };
        record.validate().unwrap();
        store.save_provider_attempt(&record, 1).unwrap();
        assert_eq!(
            store
                .load_provider_attempt_by_job(job.as_str())
                .unwrap()
                .unwrap(),
            record
        );
        store
            .set_provider_external_id("att-provider-1", "job-offline-1", 2)
            .unwrap();
        assert_eq!(
            store
                .load_provider_attempt("att-provider-1")
                .unwrap()
                .unwrap()
                .external_id
                .as_deref(),
            Some("job-offline-1")
        );
        store
            .record_late_provider_result(job.as_str(), &"e".repeat(64), 3)
            .unwrap();
        let job_record = store.get_job(job.as_str()).unwrap();
        assert!(job_record
            .events
            .iter()
            .any(|event| event.reason == "late_provider_result_observed"));
    }

    fn new_job_with_id(id: &JobId) -> NewJob {
        let mut job = new_job();
        job.id = id.clone();
        job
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
