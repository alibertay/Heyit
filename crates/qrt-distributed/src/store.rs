//! Durable coordinator ledger with checked persistence.
//!
//! The queue is a single SQLite database in the coordinator state directory.
//! SQLite provides atomic transactions and write-ahead-log partial-write
//! recovery; the store adds per-payload SHA-256 checks, a schema version gate,
//! `quick_check` on open, fencing epochs, bounded attempts and an atomic
//! backup/restore path. Worker processes never open this database: they only
//! receive jobs over mTLS and return results.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qrt_core::{ErrorKind, ExecutionOutcome, JobId, Limits, RuntimeError, TerminationReason};
use qrt_engine::store::RecoveryReport;

use crate::error::{DistError, DistResult};
use crate::job::{
    CommitDecision, JobAssignment, JobPayload, JobState, JobSummary, RecoveryStatus, StoredJob,
    SubmitOutcome, WorkerResult,
};
use crate::placement::NodeCapabilities;

pub const DIST_STORE_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone)]
pub struct StoreConfig {
    pub limits: Limits,
    pub max_attempts: u32,
    pub max_queue: usize,
    pub max_reserved_memory_bytes: u64,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            max_attempts: 3,
            max_queue: 1024,
            max_reserved_memory_bytes: 4 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableEvent {
    pub seq: u64,
    pub job_id: Option<String>,
    pub node_id: Option<String>,
    pub at_unix: u64,
    pub kind: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRecord {
    pub node_id: String,
    pub pid: u32,
    pub certificate_fingerprint: String,
    pub capabilities_sha256: String,
    pub online: bool,
    pub registered_unix: u64,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueCounts {
    pub queued: u64,
    pub leased: u64,
    pub running: u64,
    pub terminal: u64,
    pub total: u64,
    pub reserved_memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreCounters {
    pub submitted: u64,
    pub result_commits: u64,
    pub failures: u64,
    pub expired_attempts: u64,
    pub fenced_attempts: u64,
    pub stale_result_rejections: u64,
    pub duplicate_results: u64,
    pub duplicate_submissions: u64,
    pub retry_requeues: u64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub struct Store {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    config: StoreConfig,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("max_attempts", &self.config.max_attempts)
            .finish_non_exhaustive()
    }
}

impl Store {
    pub fn open(path: &Path, config: StoreConfig) -> DistResult<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(path).map_err(sql_error)?;
        configure(&conn)?;
        init_schema(&mut conn)?;
        quick_check_connection(&conn)?;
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
            path: Some(path.to_path_buf()),
            config,
        })
    }

    pub fn open_in_memory(config: StoreConfig) -> DistResult<Self> {
        let mut conn = Connection::open_in_memory().map_err(sql_error)?;
        configure(&conn)?;
        init_schema(&mut conn)?;
        quick_check_connection(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: None,
            config,
        })
    }

    pub fn config(&self) -> &StoreConfig {
        &self.config
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn lock(&self) -> DistResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| DistError::storage("coordinator store mutex poisoned"))
    }

    pub fn schema_version(&self) -> DistResult<i64> {
        let conn = self.lock()?;
        meta_i64(&*conn, "schema_version")
    }

    pub fn coordinator_epoch(&self) -> DistResult<u64> {
        let conn = self.lock()?;
        Ok(meta_i64(&*conn, "coordinator_epoch")? as u64)
    }

    pub fn integrity_check(&self) -> DistResult<String> {
        let conn = self.lock()?;
        conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(sql_error)
    }

    pub fn quick_check(&self) -> DistResult<String> {
        let conn = self.lock()?;
        conn.query_row("PRAGMA quick_check", [], |row| row.get(0))
            .map_err(sql_error)
    }

    /// On coordinator startup, increment the coordinator epoch and fence every
    /// in-flight attempt. Local simulation is replay-safe, so jobs are requeued
    /// within the bounded attempt budget; cancelled and exhausted jobs become
    /// typed terminal states. Old worker results can never commit because their
    /// attempts and fencing epochs are now stale.
    pub fn rehydrate(&self, now_unix: u64) -> DistResult<RecoveryStatus> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let epoch = meta_i64(&tx, "coordinator_epoch")?.saturating_add(1);
        set_meta(&tx, "coordinator_epoch", &epoch.to_string())?;
        let mut stmt = tx
            .prepare(
                "SELECT a.attempt_id, a.job_id, a.node_id FROM attempts a
                 WHERE a.state IN ('leased','running') ORDER BY a.started_unix ASC",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql_error)?;
        let mut active = Vec::new();
        for row in rows {
            active.push(row.map_err(sql_error)?);
        }
        drop(stmt);
        let mut fenced = 0u64;
        let mut requeued = 0u64;
        let mut failed = 0u64;
        for (attempt_id, job_id, node_id) in active {
            tx.execute(
                "UPDATE attempts SET state = 'fenced', updated_unix = ?2 WHERE attempt_id = ?1",
                params![attempt_id, now_unix as i64],
            )
            .map_err(sql_error)?;
            insert_event(
                &tx,
                Some(&job_id),
                Some(&node_id),
                now_unix,
                "attempt_fenced",
                Some("coordinator_restart"),
            )?;
            fenced += 1;
            let outcome = requeue_or_fail(
                &tx,
                &job_id,
                now_unix,
                self.config.max_attempts,
                "coordinator_restart",
            )?;
            match outcome {
                RequeueOutcome::Requeued => requeued += 1,
                RequeueOutcome::Failed => failed += 1,
                RequeueOutcome::Cancelled => {}
            }
        }
        let queued: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE state = 'queued'",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(RecoveryStatus {
            coordinator_epoch: epoch as u64,
            fenced_attempts: fenced,
            requeued_jobs: requeued,
            failed_jobs: failed,
            queued_preserved: queued as u64,
            engine_recovery: None::<RecoveryReport>,
        })
    }

    /// Idempotent submission keyed by the stable job fingerprint. The same
    /// logical payload returns the existing job id with `duplicate=true`; a
    /// conflicting payload under the same fingerprint is a corruption error.
    pub fn submit(
        &self,
        payload: &JobPayload,
        preferred_node: Option<&str>,
        preferred_backend: &str,
        reserved_memory_bytes: u64,
        now_unix: u64,
    ) -> DistResult<SubmitOutcome> {
        payload.validate(&self.config.limits)?;
        let payload_json = payload.payload_json()?;
        let payload_sha = sha256_hex(payload_json.as_bytes());
        let fingerprint = payload.fingerprint()?;
        let job_id = payload.job_id()?;
        JobId::parse(job_id.clone())?;
        let placement_json = serde_json::to_string(&payload.placement)?;
        let seed = payload.seed()? as i64;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        if let Some(existing) = tx
            .query_row(
                "SELECT id, payload_sha256, state, preferred_node, preferred_backend, reserved_memory_bytes FROM jobs WHERE fingerprint = ?1",
                params![fingerprint],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)? as u64,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?
        {
            if existing.1 != payload_sha {
                return Err(DistError::corruption(
                    "idempotent submission fingerprint collides with a different payload",
                )
                .with_detail("job_id", existing.0));
            }
            insert_event(
                &tx,
                Some(&job_id),
                None,
                now_unix,
                "duplicate_submission",
                Some(&fingerprint),
            )?;
            tx.commit().map_err(sql_error)?;
            return Ok(SubmitOutcome {
                job_id: existing.0,
                fingerprint,
                duplicate: true,
                state: JobState::parse(&existing.2)?,
                preferred_node: existing.3,
                preferred_backend: existing.4,
                reserved_memory_bytes: existing.5,
            });
        }
        let queued: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE state IN ('queued','leased','running')",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if queued as usize >= self.config.max_queue {
            return Err(
                DistError::budget("distributed queue is full; backpressure applied")
                    .with_detail("max_queue", self.config.max_queue.to_string()),
            );
        }
        let reserved: i64 = tx
            .query_row(
                "SELECT COALESCE(SUM(reserved_memory_bytes), 0) FROM jobs
                 WHERE state NOT IN ('succeeded','failed','timed_out','cancelled','rejected')",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if (reserved as u64).saturating_add(reserved_memory_bytes)
            > self.config.max_reserved_memory_bytes
        {
            return Err(DistError::budget(
                "distributed memory reservation would exceed the node budget",
            )
            .with_detail(
                "max_reserved_memory_bytes",
                self.config.max_reserved_memory_bytes.to_string(),
            ));
        }
        tx.execute(
            "INSERT INTO jobs (
                id, fingerprint, payload_json, payload_sha256, circuit_sha256, seed, state,
                placement_json, preferred_node, preferred_backend, reserved_memory_bytes,
                max_attempts, attempts, cancel_requested, created_unix, updated_unix
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9, ?10, ?11, 0, 0, ?12, ?12)",
            params![
                job_id,
                fingerprint,
                payload_json,
                payload_sha,
                payload.circuit_sha256(),
                seed,
                placement_json,
                preferred_node,
                preferred_backend,
                reserved_memory_bytes as i64,
                self.config.max_attempts as i64,
                now_unix as i64,
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(&job_id),
            preferred_node,
            now_unix,
            "job_submitted",
            Some(&format!("backend={preferred_backend}")),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(SubmitOutcome {
            job_id,
            fingerprint,
            duplicate: false,
            state: JobState::Queued,
            preferred_node: preferred_node.map(str::to_string),
            preferred_backend: preferred_backend.to_string(),
            reserved_memory_bytes,
        })
    }

    pub fn summary(&self, job_id: &str) -> DistResult<JobSummary> {
        let conn = self.lock()?;
        read_summary(&conn, job_id)
    }

    pub fn get_job(&self, job_id: &str) -> DistResult<StoredJob> {
        let conn = self.lock()?;
        read_stored_job(&conn, job_id)
    }

    pub fn list_jobs(&self, limit: usize) -> DistResult<Vec<JobSummary>> {
        let conn = self.lock()?;
        let limit = limit.clamp(1, 10_000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id, fingerprint, state, preferred_node, preferred_backend, attempts,
                        max_attempts, cancel_requested, created_unix, updated_unix,
                        reserved_memory_bytes, result_json IS NOT NULL, error_json
                 FROM jobs ORDER BY created_unix ASC, id ASC LIMIT ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![limit], summary_from_row)
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    pub fn queued_ids(&self, limit: usize) -> DistResult<Vec<String>> {
        let conn = self.lock()?;
        let limit = limit.clamp(1, 10_000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id FROM jobs WHERE state = 'queued' AND cancel_requested = 0
                 ORDER BY created_unix ASC, id ASC LIMIT ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![limit], |row| row.get::<_, String>(0))
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    pub fn claim_job(
        &self,
        job_id: &str,
        node_id: &str,
        backend: &str,
        now_unix: u64,
        lease_ttl_ms: u64,
    ) -> DistResult<Option<JobAssignment>> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let row = tx
            .query_row(
                "SELECT payload_json, payload_sha256, state, attempts, max_attempts,
                        cancel_requested, reserved_memory_bytes
                 FROM jobs WHERE id = ?1",
                params![job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? as u32,
                        row.get::<_, i64>(4)? as u32,
                        row.get::<_, i64>(5)? != 0,
                        row.get::<_, i64>(6)? as u64,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?;
        let Some((
            payload_json,
            payload_sha,
            state,
            attempts,
            max_attempts,
            cancel_requested,
            _reserved,
        )) = row
        else {
            return Ok(None);
        };
        if state != "queued" || cancel_requested {
            return Ok(None);
        }
        if attempts >= max_attempts {
            mark_job_terminal(
                &tx,
                job_id,
                JobState::Failed,
                now_unix,
                &RuntimeError::timeout(format!(
                    "distributed attempt budget exhausted ({attempts}/{max_attempts})"
                )),
                "retry_exhausted",
            )?;
            tx.commit().map_err(sql_error)?;
            return Ok(None);
        }
        let payload: JobPayload = serde_json::from_str(&payload_json)
            .map_err(|_| DistError::corruption("stored job payload is not decodable"))?;
        let actual_sha = sha256_hex(payload_json.as_bytes());
        if actual_sha != payload_sha {
            return Err(DistError::corruption(
                "stored job payload checksum mismatch",
            ));
        }
        let epoch = meta_i64(&tx, "fencing_counter")?.saturating_add(1);
        set_meta(&tx, "fencing_counter", &epoch.to_string())?;
        let attempt_id = format!("att-{epoch:016x}-{}", ulid_like());
        let lease_id = crate::protocol::new_lease_id();
        let lease_expires = now_unix.saturating_add(lease_ttl_ms.div_ceil(1000).max(1));
        tx.execute(
            "UPDATE jobs SET state = 'leased', attempts = attempts + 1,
                    last_attempt_id = ?2, last_fencing_epoch = ?3, last_node_id = ?4,
                    updated_unix = ?5
             WHERE id = ?1 AND state = 'queued'",
            params![job_id, attempt_id, epoch, node_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        if tx.changes() == 0 {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO attempts (
                attempt_id, job_id, node_id, fencing_epoch, lease_id, state,
                lease_expires_unix, started_unix, updated_unix, backend
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'leased', ?6, ?7, ?7, ?8)",
            params![
                attempt_id,
                job_id,
                node_id,
                epoch,
                lease_id,
                lease_expires as i64,
                now_unix as i64,
                backend,
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            Some(node_id),
            now_unix,
            "job_leased",
            Some(&format!(
                "attempt={attempt_id};epoch={epoch};backend={backend}"
            )),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(Some(JobAssignment {
            job_id: job_id.to_string(),
            attempt_id,
            fencing_epoch: epoch as u64,
            lease_id,
            lease_expires_unix: lease_expires,
            node_id: node_id.to_string(),
            backend: backend.to_string(),
            payload_sha256: payload_sha,
            payload,
        }))
    }

    pub fn mark_running(
        &self,
        job_id: &str,
        attempt_id: &str,
        fencing_epoch: u64,
        now_unix: u64,
    ) -> DistResult<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let attempt_state: Option<String> = tx
            .query_row(
                "SELECT state FROM attempts WHERE attempt_id = ?1 AND job_id = ?2 AND fencing_epoch = ?3",
                params![attempt_id, job_id, fencing_epoch as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(state) = attempt_state else {
            return Err(DistError::fenced(
                "attempt is not the active fenced attempt",
            ));
        };
        if state == "running" {
            return Ok(());
        }
        if state != "leased" {
            return Err(DistError::fenced("attempt is no longer active"));
        }
        tx.execute(
            "UPDATE jobs SET state = 'running', updated_unix = ?4
             WHERE id = ?1 AND last_attempt_id = ?2 AND last_fencing_epoch = ?3
               AND state IN ('leased','running')",
            params![job_id, attempt_id, fencing_epoch as i64, now_unix as i64],
        )
        .map_err(sql_error)?;
        if tx.changes() == 0 {
            return Err(DistError::fenced("job fencing token changed before start"));
        }
        tx.execute(
            "UPDATE attempts SET state = 'running', updated_unix = ?2 WHERE attempt_id = ?1",
            params![attempt_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            None,
            now_unix,
            "job_running",
            Some(attempt_id),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn renew_node(
        &self,
        node_id: &str,
        now_unix: u64,
        lease_ttl_ms: u64,
    ) -> DistResult<Vec<crate::protocol::LeaseRenewal>> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        tx.execute(
            "UPDATE nodes SET last_seen_unix = ?2, online = 1 WHERE node_id = ?1",
            params![node_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        let lease_expires = now_unix.saturating_add(lease_ttl_ms.div_ceil(1000).max(1)) as i64;
        let mut stmt = tx
            .prepare(
                "SELECT a.job_id, a.attempt_id, a.fencing_epoch, j.cancel_requested
                 FROM attempts a JOIN jobs j ON j.id = a.job_id
                 WHERE a.node_id = ?1 AND a.state IN ('leased','running')
                   AND j.last_attempt_id = a.attempt_id
                   AND j.last_fencing_epoch = a.fencing_epoch",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![node_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? as u64,
                    row.get::<_, i64>(3)? != 0,
                ))
            })
            .map_err(sql_error)?;
        let mut renewals = Vec::new();
        for row in rows {
            let (job_id, attempt_id, epoch, cancel) = row.map_err(sql_error)?;
            tx.execute(
                "UPDATE attempts SET lease_expires_unix = ?2, updated_unix = ?3 WHERE attempt_id = ?1",
                params![attempt_id, lease_expires, now_unix as i64],
            )
            .map_err(sql_error)?;
            renewals.push(crate::protocol::LeaseRenewal {
                job_id,
                attempt_id,
                fencing_epoch: epoch,
                lease_expires_unix: lease_expires as u64,
                cancel_requested: cancel,
            });
        }
        drop(stmt);
        tx.commit().map_err(sql_error)?;
        Ok(renewals)
    }

    pub fn fence_node(&self, node_id: &str, reason: &str, now_unix: u64) -> DistResult<u64> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        tx.execute(
            "UPDATE nodes SET online = 0, last_seen_unix = ?2 WHERE node_id = ?1",
            params![node_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        let mut stmt = tx
            .prepare(
                "SELECT attempt_id, job_id FROM attempts
                 WHERE node_id = ?1 AND state IN ('leased','running')",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![node_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql_error)?;
        let mut active = Vec::new();
        for row in rows {
            active.push(row.map_err(sql_error)?);
        }
        drop(stmt);
        let mut count = 0u64;
        for (attempt_id, job_id) in active {
            tx.execute(
                "UPDATE attempts SET state = 'fenced', updated_unix = ?2 WHERE attempt_id = ?1",
                params![attempt_id, now_unix as i64],
            )
            .map_err(sql_error)?;
            insert_event(
                &tx,
                Some(&job_id),
                Some(node_id),
                now_unix,
                "attempt_fenced",
                Some(reason),
            )?;
            count += 1;
            requeue_or_fail(&tx, &job_id, now_unix, self.config.max_attempts, reason)?;
        }
        insert_event(
            &tx,
            None,
            Some(node_id),
            now_unix,
            "node_offline",
            Some(reason),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(count)
    }

    pub fn expire_leases(&self, now_unix: u64) -> DistResult<u64> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let mut stmt = tx
            .prepare(
                "SELECT attempt_id, job_id, node_id FROM attempts
                 WHERE state IN ('leased','running') AND lease_expires_unix <= ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![now_unix as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql_error)?;
        let mut active = Vec::new();
        for row in rows {
            active.push(row.map_err(sql_error)?);
        }
        drop(stmt);
        let mut count = 0u64;
        let mut expired_nodes = std::collections::BTreeSet::new();
        for (attempt_id, job_id, node_id) in active {
            tx.execute(
                "UPDATE attempts SET state = 'expired', updated_unix = ?2 WHERE attempt_id = ?1",
                params![attempt_id, now_unix as i64],
            )
            .map_err(sql_error)?;
            insert_event(
                &tx,
                Some(&job_id),
                Some(&node_id),
                now_unix,
                "lease_expired",
                Some(&attempt_id),
            )?;
            requeue_or_fail(
                &tx,
                &job_id,
                now_unix,
                self.config.max_attempts,
                "lease_expired",
            )?;
            expired_nodes.insert(node_id);
            count += 1;
        }
        // A node that misses heartbeats long enough for a lease to expire is
        // suspended from routing until its next heartbeat marks it online.
        for node_id in expired_nodes {
            tx.execute(
                "UPDATE nodes SET online = 0 WHERE node_id = ?1",
                params![node_id],
            )
            .map_err(sql_error)?;
        }
        tx.commit().map_err(sql_error)?;
        Ok(count)
    }

    pub fn abandon_attempt(
        &self,
        job_id: &str,
        attempt_id: &str,
        fencing_epoch: u64,
        reason: &str,
        now_unix: u64,
    ) -> DistResult<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let active: Option<String> = tx
            .query_row(
                "SELECT state FROM attempts WHERE attempt_id = ?1 AND job_id = ?2 AND fencing_epoch = ?3",
                params![attempt_id, job_id, fencing_epoch as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if !matches!(active.as_deref(), Some("leased") | Some("running")) {
            return Ok(());
        }
        tx.execute(
            "UPDATE attempts SET state = 'fenced', updated_unix = ?2 WHERE attempt_id = ?1",
            params![attempt_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            None,
            now_unix,
            "attempt_abandoned",
            Some(reason),
        )?;
        requeue_or_fail(&tx, job_id, now_unix, self.config.max_attempts, reason)?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn fail_job(&self, job_id: &str, error: &RuntimeError, now_unix: u64) -> DistResult<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let state: Option<String> = tx
            .query_row(
                "SELECT state FROM jobs WHERE id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(state) = state else {
            return Ok(());
        };
        let state = JobState::parse(&state)?;
        if state.is_terminal() {
            return Ok(());
        }
        let terminal = match error.kind {
            ErrorKind::Cancelled => JobState::Cancelled,
            ErrorKind::Timeout => JobState::TimedOut,
            _ => JobState::Failed,
        };
        tx.execute(
            "UPDATE jobs SET state = ?2, error_json = ?3, terminal_unix = ?4, updated_unix = ?4
             WHERE id = ?1",
            params![
                job_id,
                terminal.as_str(),
                serde_json::to_string(error)?,
                now_unix as i64
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            None,
            now_unix,
            "job_terminal",
            Some(&error.code),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn inflight_count(&self, node_id: &str) -> DistResult<u64> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*) FROM attempts WHERE node_id = ?1 AND state IN ('leased','running')",
            params![node_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v as u64)
        .map_err(sql_error)
    }

    pub fn request_cancel(&self, job_id: &str, now_unix: u64) -> DistResult<JobSummary> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let row = tx
            .query_row(
                "SELECT state FROM jobs WHERE id = ?1",
                params![job_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| DistError::storage("job not found"))?;
        let state = JobState::parse(&row)?;
        if state.is_terminal() {
            return Err(DistError::config(format!(
                "job is already terminal in state {}",
                state.as_str()
            )));
        }
        if state == JobState::Queued {
            tx.execute(
                "UPDATE jobs SET state = 'cancelled', cancel_requested = 1,
                        terminal_unix = ?2, updated_unix = ?2
                 WHERE id = ?1",
                params![job_id, now_unix as i64],
            )
            .map_err(sql_error)?;
            insert_event(
                &tx,
                Some(job_id),
                None,
                now_unix,
                "job_cancelled",
                Some("queued job cancelled"),
            )?;
        } else {
            tx.execute(
                "UPDATE jobs SET cancel_requested = 1, updated_unix = ?2 WHERE id = ?1",
                params![job_id, now_unix as i64],
            )
            .map_err(sql_error)?;
            insert_event(
                &tx,
                Some(job_id),
                None,
                now_unix,
                "cancellation_requested",
                None,
            )?;
        }
        tx.commit().map_err(sql_error)?;
        drop(conn);
        let conn = self.lock()?;
        read_summary(&conn, job_id)
    }

    pub fn commit_result(
        &self,
        result: &WorkerResult,
        now_unix: u64,
    ) -> DistResult<(CommitDecision, Option<JobState>)> {
        result.verify_hash()?;
        result
            .outcome
            .validate()
            .map_err(|e| DistError::protocol(format!("invalid worker outcome: {}", e.message)))?;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let job = tx
            .query_row(
                "SELECT state, payload_json, payload_sha256, circuit_sha256, seed,
                        result_json, result_sha256, cancel_requested
                 FROM jobs WHERE id = ?1",
                params![result.job_id],
                |row| {
                    Ok(JobRow {
                        state: row.get(0)?,
                        payload_json: row.get(1)?,
                        payload_sha256: row.get(2)?,
                        circuit_sha256: row.get(3)?,
                        seed: row.get::<_, i64>(4)? as u64,
                        result_json: row.get(5)?,
                        result_sha256: row.get(6)?,
                        cancel_requested: row.get::<_, i64>(7)? != 0,
                    })
                },
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| DistError::storage("job not found"))?;
        let state = JobState::parse(&job.state)?;
        let attempt = tx
            .query_row(
                "SELECT job_id, node_id, fencing_epoch, state, backend, lease_expires_unix
                 FROM attempts WHERE attempt_id = ?1",
                params![result.attempt_id],
                |row| {
                    Ok(AttemptRow {
                        job_id: row.get(0)?,
                        node_id: row.get(1)?,
                        fencing_epoch: row.get::<_, i64>(2)? as u64,
                        state: row.get(3)?,
                        backend: row.get(4)?,
                        lease_expires_unix: row.get::<_, i64>(5)? as u64,
                    })
                },
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| DistError::fenced("unknown attempt cannot commit a result"))?;
        if attempt.job_id != result.job_id {
            return Err(DistError::fenced("attempt belongs to a different job"));
        }
        if attempt.node_id != result.node_id {
            return Err(DistError::fenced(
                "result node does not match the attempt node",
            ));
        }
        if attempt.fencing_epoch != result.fencing_epoch {
            record_stale(&tx, result, now_unix, "fencing epoch mismatch")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if attempt.backend != result.backend {
            record_stale(&tx, result, now_unix, "backend mismatch")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        let actual_payload_sha = sha256_hex(job.payload_json.as_bytes());
        if actual_payload_sha != job.payload_sha256 {
            return Err(DistError::corruption(
                "stored job payload failed its integrity check",
            ));
        }
        let payload: JobPayload = serde_json::from_str(&job.payload_json)
            .map_err(|_| DistError::corruption("stored job payload is not decodable"))?;
        if payload.seed()? != job.seed {
            return Err(DistError::corruption("stored job seed mismatch"));
        }
        if result.outcome.provenance.seed != Some(job.seed) {
            record_stale(&tx, result, now_unix, "seed mismatch")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if result.outcome.provenance.input_hash != job.circuit_sha256 {
            record_stale(&tx, result, now_unix, "input hash mismatch")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if result.outcome.provenance.selected_backend != attempt.backend {
            record_stale(&tx, result, now_unix, "selected backend mismatch")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if state.is_terminal() {
            if let (Some(_existing_json), Some(existing_sha)) =
                (job.result_json.as_ref(), job.result_sha256.as_ref())
            {
                if existing_sha == &result.result_sha256 {
                    insert_event(
                        &tx,
                        Some(&result.job_id),
                        Some(&result.node_id),
                        now_unix,
                        "duplicate_result_ignored",
                        Some(&result.attempt_id),
                    )?;
                    tx.commit().map_err(sql_error)?;
                    return Ok((CommitDecision::Duplicate, Some(state)));
                }
            }
            record_stale(
                &tx,
                result,
                now_unix,
                "job already terminal with a different result",
            )?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if !matches!(attempt.state.as_str(), "leased" | "running") {
            record_stale(&tx, result, now_unix, "attempt is not active")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if attempt.lease_expires_unix < now_unix && !job.cancel_requested {
            record_stale(&tx, result, now_unix, "lease expired before result commit")?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        let terminal = match result.outcome.provenance.termination {
            TerminationReason::Completed | TerminationReason::Partial => JobState::Succeeded,
            TerminationReason::Cancelled => JobState::Cancelled,
            TerminationReason::TimedOut => JobState::TimedOut,
            TerminationReason::Failed => JobState::Failed,
        };
        let result_json = serde_json::to_string(&result.outcome)?;
        let result_sha = sha256_hex(result_json.as_bytes());
        tx.execute(
            "UPDATE jobs SET state = ?2, result_json = ?3, result_sha256 = ?4,
                    error_json = NULL, terminal_unix = ?5, updated_unix = ?5
             WHERE id = ?1 AND state NOT IN ('succeeded','failed','timed_out','cancelled','rejected')",
            params![
                result.job_id,
                terminal.as_str(),
                result_json,
                result_sha,
                now_unix as i64
            ],
        )
        .map_err(sql_error)?;
        if tx.changes() == 0 {
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        tx.execute(
            "UPDATE attempts SET state = 'completed', result_sha256 = ?2, updated_unix = ?3
             WHERE attempt_id = ?1",
            params![result.attempt_id, result_sha, now_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(&result.job_id),
            Some(&result.node_id),
            now_unix,
            "result_committed",
            Some(&format!(
                "attempt={};epoch={};backend={}",
                result.attempt_id, result.fencing_epoch, result.backend
            )),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok((CommitDecision::Committed, Some(terminal)))
    }

    pub fn commit_worker_failure(
        &self,
        job_id: &str,
        attempt_id: &str,
        fencing_epoch: u64,
        node_id: &str,
        error: &RuntimeError,
        now_unix: u64,
    ) -> DistResult<(CommitDecision, Option<JobState>)> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        let job_state: Option<String> = tx
            .query_row(
                "SELECT state FROM jobs WHERE id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(state_raw) = job_state else {
            return Err(DistError::storage("job not found"));
        };
        let state = JobState::parse(&state_raw)?;
        let attempt = tx
            .query_row(
                "SELECT a.node_id, a.fencing_epoch, a.state, a.lease_expires_unix, j.cancel_requested
                 FROM attempts a JOIN jobs j ON j.id = a.job_id
                 WHERE a.attempt_id = ?1 AND a.job_id = ?2",
                params![attempt_id, job_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? as u64,
                        row.get::<_, i64>(4)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?
            .ok_or_else(|| DistError::fenced("unknown attempt cannot commit a failure"))?;
        if attempt.0 != node_id || attempt.1 != fencing_epoch {
            insert_event(
                &tx,
                Some(job_id),
                Some(node_id),
                now_unix,
                "stale_failure_rejected",
                Some(attempt_id),
            )?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if !matches!(attempt.2.as_str(), "leased" | "running") {
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if attempt.3 < now_unix && !attempt.4 {
            insert_event(
                &tx,
                Some(job_id),
                Some(node_id),
                now_unix,
                "stale_failure_rejected",
                Some(&format!("{attempt_id};lease_expired")),
            )?;
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Fenced, Some(state)));
        }
        if state.is_terminal() {
            tx.commit().map_err(sql_error)?;
            return Ok((CommitDecision::Duplicate, Some(state)));
        }
        let terminal = match error.kind {
            ErrorKind::Cancelled => JobState::Cancelled,
            ErrorKind::Timeout => JobState::TimedOut,
            _ => JobState::Failed,
        };
        let error_json = serde_json::to_string(error)?;
        tx.execute(
            "UPDATE attempts SET state = 'failed', error_json = ?2, updated_unix = ?3 WHERE attempt_id = ?1",
            params![attempt_id, error_json, now_unix as i64],
        )
        .map_err(sql_error)?;
        tx.execute(
            "UPDATE jobs SET state = ?2, error_json = ?3, terminal_unix = ?4, updated_unix = ?4
             WHERE id = ?1",
            params![
                job_id,
                terminal.as_str(),
                serde_json::to_string(error)?,
                now_unix as i64
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            Some(node_id),
            now_unix,
            "worker_failure",
            Some(&error.code),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok((CommitDecision::Committed, Some(terminal)))
    }

    pub fn record_stale_result(
        &self,
        job_id: &str,
        node_id: &str,
        attempt_id: &str,
        reason: &str,
        now_unix: u64,
    ) -> DistResult<()> {
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        insert_event(
            &tx,
            Some(job_id),
            Some(node_id),
            now_unix,
            "stale_result_rejected",
            Some(&format!("attempt={attempt_id};reason={reason}")),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn record_node(
        &self,
        capabilities: &NodeCapabilities,
        certificate_fingerprint: &str,
        now_unix: u64,
    ) -> DistResult<()> {
        capabilities.validate()?;
        let caps_sha = capabilities.capabilities_sha256()?;
        let caps_json = serde_json::to_string(capabilities)?;
        let conn = self.lock()?;
        let tx = conn.unchecked_transaction().map_err(sql_error)?;
        if let Some(existing) = tx
            .query_row(
                "SELECT certificate_fingerprint FROM nodes WHERE node_id = ?1",
                params![capabilities.node_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sql_error)?
        {
            if existing != certificate_fingerprint {
                return Err(DistError::security(
                    "node id is already bound to a different certificate fingerprint",
                )
                .with_detail("node_id", capabilities.node_id.clone()));
            }
        }
        tx.execute(
            "INSERT INTO nodes (
                node_id, pid, certificate_fingerprint, capabilities_json,
                capabilities_sha256, online, registered_unix, last_seen_unix
             ) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)
             ON CONFLICT(node_id) DO UPDATE SET
                pid = excluded.pid,
                capabilities_json = excluded.capabilities_json,
                capabilities_sha256 = excluded.capabilities_sha256,
                online = 1,
                last_seen_unix = excluded.last_seen_unix",
            params![
                capabilities.node_id,
                capabilities.pid as i64,
                certificate_fingerprint,
                caps_json,
                caps_sha,
                now_unix as i64,
            ],
        )
        .map_err(sql_error)?;
        insert_event(
            &tx,
            None,
            Some(&capabilities.node_id),
            now_unix,
            "node_registered",
            Some(&format!("pid={}", capabilities.pid)),
        )?;
        tx.commit().map_err(sql_error)?;
        Ok(())
    }

    pub fn node_offline(&self, node_id: &str, now_unix: u64) -> DistResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE nodes SET online = 0, last_seen_unix = ?2 WHERE node_id = ?1",
            params![node_id, now_unix as i64],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn nodes(&self) -> DistResult<Vec<NodeRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT node_id, pid, certificate_fingerprint, capabilities_sha256,
                        online, registered_unix, last_seen_unix
                 FROM nodes ORDER BY node_id ASC",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(NodeRecord {
                    node_id: row.get(0)?,
                    pid: row.get::<_, i64>(1)? as u32,
                    certificate_fingerprint: row.get(2)?,
                    capabilities_sha256: row.get(3)?,
                    online: row.get::<_, i64>(4)? != 0,
                    registered_unix: row.get::<_, i64>(5)? as u64,
                    last_seen_unix: row.get::<_, i64>(6)? as u64,
                })
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    pub fn node_capabilities(&self) -> DistResult<Vec<NodeCapabilities>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT capabilities_json, capabilities_sha256 FROM nodes ORDER BY node_id ASC",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            let (json, sha) = row.map_err(sql_error)?;
            if sha256_hex(json.as_bytes()) != sha {
                return Err(DistError::corruption(
                    "stored node capability snapshot failed its integrity check",
                ));
            }
            let caps: NodeCapabilities = serde_json::from_str(&json)
                .map_err(|_| DistError::corruption("stored node capabilities are not decodable"))?;
            out.push(caps);
        }
        Ok(out)
    }

    pub fn queue_counts(&self) -> DistResult<QueueCounts> {
        let conn = self.lock()?;
        let mut counts = BTreeMap::new();
        let mut stmt = conn
            .prepare("SELECT state, COUNT(*) FROM jobs GROUP BY state")
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })
            .map_err(sql_error)?;
        for row in rows {
            let (state, count) = row.map_err(sql_error)?;
            counts.insert(state, count);
        }
        drop(stmt);
        let reserved: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(reserved_memory_bytes), 0) FROM jobs
                 WHERE state NOT IN ('succeeded','failed','timed_out','cancelled','rejected')",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let terminal: u64 = counts
            .iter()
            .filter(|(state, _)| {
                matches!(
                    state.as_str(),
                    "succeeded" | "failed" | "timed_out" | "cancelled" | "rejected"
                )
            })
            .map(|(_, count)| *count)
            .sum();
        Ok(QueueCounts {
            queued: *counts.get("queued").unwrap_or(&0),
            leased: *counts.get("leased").unwrap_or(&0),
            running: *counts.get("running").unwrap_or(&0),
            terminal,
            total: counts.values().sum(),
            reserved_memory_bytes: reserved as u64,
        })
    }

    pub fn counters(&self) -> DistResult<StoreCounters> {
        let conn = self.lock()?;
        let count = |kind: &str| -> DistResult<u64> {
            conn.query_row(
                "SELECT COUNT(*) FROM events WHERE kind = ?1",
                params![kind],
                |row| row.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(sql_error)
        };
        let attempts = |state: &str| -> DistResult<u64> {
            conn.query_row(
                "SELECT COUNT(*) FROM attempts WHERE state = ?1",
                params![state],
                |row| row.get::<_, i64>(0),
            )
            .map(|v| v as u64)
            .map_err(sql_error)
        };
        Ok(StoreCounters {
            submitted: count("job_submitted")?,
            result_commits: count("result_committed")?,
            failures: count("worker_failure")?,
            expired_attempts: attempts("expired")?,
            fenced_attempts: attempts("fenced")?,
            stale_result_rejections: count("stale_result_rejected")?,
            duplicate_results: count("duplicate_result_ignored")?,
            duplicate_submissions: count("duplicate_submission")?,
            retry_requeues: count("job_requeued")?,
        })
    }

    pub fn job_events(&self, job_id: &str) -> DistResult<Vec<DurableEvent>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT seq, job_id, node_id, at_unix, kind, detail FROM events
                 WHERE job_id = ?1 ORDER BY seq ASC",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![job_id], |row| {
                Ok(DurableEvent {
                    seq: row.get::<_, i64>(0)? as u64,
                    job_id: row.get(1)?,
                    node_id: row.get(2)?,
                    at_unix: row.get::<_, i64>(3)? as u64,
                    kind: row.get(4)?,
                    detail: row.get(5)?,
                })
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    pub fn all_events(&self, limit: usize) -> DistResult<Vec<DurableEvent>> {
        let conn = self.lock()?;
        let limit = limit.clamp(1, 100_000) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT seq, job_id, node_id, at_unix, kind, detail FROM events
                 ORDER BY seq ASC LIMIT ?1",
            )
            .map_err(sql_error)?;
        let rows = stmt
            .query_map(params![limit], |row| {
                Ok(DurableEvent {
                    seq: row.get::<_, i64>(0)? as u64,
                    job_id: row.get(1)?,
                    node_id: row.get(2)?,
                    at_unix: row.get::<_, i64>(3)? as u64,
                    kind: row.get(4)?,
                    detail: row.get(5)?,
                })
            })
            .map_err(sql_error)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sql_error)?);
        }
        Ok(out)
    }

    /// Consistent single-file snapshot via SQLite `VACUUM INTO`, then verified
    /// independently before the caller relies on it.
    pub fn backup_to(&self, destination: &Path) -> DistResult<()> {
        if destination.exists() {
            return Err(DistError::config(
                "backup destination already exists; refusing to overwrite",
            ));
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = self.lock()?;
        conn.execute("VACUUM INTO ?1", params![destination.to_string_lossy()])
            .map_err(sql_error)?;
        drop(conn);
        Store::verify_backup(destination)
    }

    pub fn verify_backup(path: &Path) -> DistResult<()> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql_error)?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if version.as_deref() != Some(&DIST_STORE_SCHEMA_VERSION.to_string()) {
            return Err(DistError::corruption(
                "backup does not contain a supported coordinator schema",
            ));
        }
        let check: String = conn
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .map_err(sql_error)?;
        if check != "ok" {
            return Err(DistError::corruption(format!(
                "backup integrity check failed: {check}"
            )));
        }
        Ok(())
    }

    /// Offline restore: verify the snapshot, copy into place atomically, clear
    /// stale WAL sidecars and reopen the restored database with a full check.
    pub fn restore_from(backup: &Path, target: &Path, config: StoreConfig) -> DistResult<()> {
        if !backup.exists() {
            return Err(DistError::config("backup file does not exist"));
        }
        Store::verify_backup(backup)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        {
            use std::io::Write;
            let bytes = std::fs::read(backup)?;
            temp.write_all(&bytes)?;
            temp.as_file().sync_all()?;
        }
        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{}", target.to_string_lossy(), suffix));
            if sidecar.exists() {
                std::fs::remove_file(sidecar)?;
            }
        }
        temp.persist(target)
            .map_err(|e| DistError::io(format!("restore persist failed: {}", e.error.kind())))?;
        let store = Store::open(target, config)?;
        let check = store.integrity_check()?;
        if check != "ok" {
            return Err(DistError::corruption(format!(
                "restored database integrity check failed: {check}"
            )));
        }
        Ok(())
    }

    pub fn set_node_offline_except<'a>(
        &self,
        live: impl Iterator<Item = &'a str>,
    ) -> DistResult<()> {
        let live: std::collections::BTreeSet<&str> = live.collect();
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT node_id FROM nodes WHERE online = 1")
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql_error)?;
        let mut stale = Vec::new();
        for row in rows {
            let node = row.map_err(sql_error)?;
            if !live.contains(node.as_str()) {
                stale.push(node);
            }
        }
        drop(stmt);
        for node in stale {
            conn.execute(
                "UPDATE nodes SET online = 0 WHERE node_id = ?1",
                params![node],
            )
            .map_err(sql_error)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct JobRow {
    state: String,
    payload_json: String,
    payload_sha256: String,
    circuit_sha256: String,
    seed: u64,
    result_json: Option<String>,
    result_sha256: Option<String>,
    cancel_requested: bool,
}

#[derive(Debug)]
struct AttemptRow {
    job_id: String,
    node_id: String,
    fencing_epoch: u64,
    state: String,
    backend: String,
    lease_expires_unix: u64,
}

enum RequeueOutcome {
    Requeued,
    Failed,
    Cancelled,
}

fn requeue_or_fail(
    tx: &Transaction<'_>,
    job_id: &str,
    now_unix: u64,
    max_attempts: u32,
    reason: &str,
) -> DistResult<RequeueOutcome> {
    let row = tx
        .query_row(
            "SELECT state, attempts, max_attempts, cancel_requested FROM jobs WHERE id = ?1",
            params![job_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as u32,
                    row.get::<_, i64>(2)? as u32,
                    row.get::<_, i64>(3)? != 0,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    let Some((state_raw, attempts, stored_max, cancel)) = row else {
        return Ok(RequeueOutcome::Failed);
    };
    let state = JobState::parse(&state_raw)?;
    if state.is_terminal() {
        return Ok(RequeueOutcome::Failed);
    }
    if cancel {
        let error = RuntimeError::cancelled("cancellation requested; in-flight attempt fenced");
        tx.execute(
            "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, error_json = ?2,
                    terminal_unix = ?3, updated_unix = ?3 WHERE id = ?1",
            params![job_id, serde_json::to_string(&error)?, now_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            tx,
            Some(job_id),
            None,
            now_unix,
            "job_cancelled",
            Some(reason),
        )?;
        return Ok(RequeueOutcome::Cancelled);
    }
    let max = max_attempts.max(stored_max);
    if attempts >= max {
        let error = RuntimeError::timeout(format!(
            "distributed attempt budget exhausted after {attempts} attempts"
        ));
        tx.execute(
            "UPDATE jobs SET state = 'failed', error_json = ?2,
                    terminal_unix = ?3, updated_unix = ?3 WHERE id = ?1",
            params![job_id, serde_json::to_string(&error)?, now_unix as i64],
        )
        .map_err(sql_error)?;
        insert_event(
            tx,
            Some(job_id),
            None,
            now_unix,
            "job_failed",
            Some(&format!("retry_exhausted:{reason}")),
        )?;
        return Ok(RequeueOutcome::Failed);
    }
    tx.execute(
        "UPDATE jobs SET state = 'queued', last_attempt_id = NULL, last_fencing_epoch = 0,
                last_node_id = NULL, updated_unix = ?2
         WHERE id = ?1 AND state IN ('leased','running')",
        params![job_id, now_unix as i64],
    )
    .map_err(sql_error)?;
    insert_event(
        tx,
        Some(job_id),
        None,
        now_unix,
        "job_requeued",
        Some(reason),
    )?;
    Ok(RequeueOutcome::Requeued)
}

fn mark_job_terminal(
    tx: &Transaction<'_>,
    job_id: &str,
    state: JobState,
    now_unix: u64,
    error: &RuntimeError,
    reason: &str,
) -> DistResult<()> {
    tx.execute(
        "UPDATE jobs SET state = ?2, error_json = ?3, terminal_unix = ?4, updated_unix = ?4
         WHERE id = ?1 AND state NOT IN ('succeeded','failed','timed_out','cancelled','rejected')",
        params![
            job_id,
            state.as_str(),
            serde_json::to_string(error)?,
            now_unix as i64
        ],
    )
    .map_err(sql_error)?;
    insert_event(
        tx,
        Some(job_id),
        None,
        now_unix,
        "job_terminal",
        Some(reason),
    )?;
    Ok(())
}

fn record_stale(
    tx: &Transaction<'_>,
    result: &WorkerResult,
    now_unix: u64,
    reason: &str,
) -> DistResult<()> {
    insert_event(
        tx,
        Some(&result.job_id),
        Some(&result.node_id),
        now_unix,
        "stale_result_rejected",
        Some(&format!(
            "attempt={};epoch={};reason={}",
            result.attempt_id, result.fencing_epoch, reason
        )),
    )?;
    Ok(())
}

fn ulid_like() -> String {
    let nonce = crate::protocol::new_nonce();
    nonce[..16].to_string()
}

fn configure(conn: &Connection) -> DistResult<()> {
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(sql_error)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;
         PRAGMA journal_mode = WAL;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(sql_error)?;
    Ok(())
}

fn init_schema(conn: &mut Connection) -> DistResult<()> {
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
        Some(existing) if existing != DIST_STORE_SCHEMA_VERSION.to_string() => {
            Err(DistError::storage(format!(
                "unsupported coordinator store schema {existing}; supported {}",
                DIST_STORE_SCHEMA_VERSION
            )))
        }
        Some(_) => {
            create_tables(conn)?;
            Ok(())
        }
        None => {
            let tx = conn.transaction().map_err(sql_error)?;
            create_tables_tx(&tx)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
                params![DIST_STORE_SCHEMA_VERSION.to_string()],
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('coordinator_epoch', '0')",
                [],
            )
            .map_err(sql_error)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('fencing_counter', '0')",
                [],
            )
            .map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
            Ok(())
        }
    }
}

fn create_tables(conn: &mut Connection) -> DistResult<()> {
    let tx = conn.transaction().map_err(sql_error)?;
    create_tables_tx(&tx)?;
    tx.commit().map_err(sql_error)?;
    Ok(())
}

fn create_tables_tx(tx: &Transaction<'_>) -> DistResult<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
            id TEXT PRIMARY KEY,
            fingerprint TEXT NOT NULL UNIQUE,
            payload_json TEXT NOT NULL,
            payload_sha256 TEXT NOT NULL,
            circuit_sha256 TEXT NOT NULL,
            seed INTEGER NOT NULL,
            state TEXT NOT NULL,
            placement_json TEXT NOT NULL,
            preferred_node TEXT,
            preferred_backend TEXT NOT NULL,
            reserved_memory_bytes INTEGER NOT NULL,
            max_attempts INTEGER NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0,
            cancel_requested INTEGER NOT NULL DEFAULT 0,
            created_unix INTEGER NOT NULL,
            updated_unix INTEGER NOT NULL,
            terminal_unix INTEGER,
            last_attempt_id TEXT,
            last_fencing_epoch INTEGER NOT NULL DEFAULT 0,
            last_node_id TEXT,
            result_json TEXT,
            result_sha256 TEXT,
            error_json TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_jobs_state ON jobs(state, created_unix);
         CREATE TABLE IF NOT EXISTS attempts (
            attempt_id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL REFERENCES jobs(id),
            node_id TEXT NOT NULL,
            fencing_epoch INTEGER NOT NULL,
            lease_id TEXT NOT NULL,
            state TEXT NOT NULL,
            lease_expires_unix INTEGER NOT NULL,
            started_unix INTEGER NOT NULL,
            updated_unix INTEGER NOT NULL,
            backend TEXT NOT NULL,
            result_sha256 TEXT,
            error_json TEXT
         );
         CREATE UNIQUE INDEX IF NOT EXISTS idx_attempt_epoch ON attempts(job_id, fencing_epoch);
         CREATE INDEX IF NOT EXISTS idx_attempts_node ON attempts(node_id, state);
         CREATE TABLE IF NOT EXISTS nodes (
            node_id TEXT PRIMARY KEY,
            pid INTEGER NOT NULL,
            certificate_fingerprint TEXT NOT NULL,
            capabilities_json TEXT NOT NULL,
            capabilities_sha256 TEXT NOT NULL,
            online INTEGER NOT NULL,
            registered_unix INTEGER NOT NULL,
            last_seen_unix INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT,
            node_id TEXT,
            at_unix INTEGER NOT NULL,
            kind TEXT NOT NULL,
            detail TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_events_job ON events(job_id, seq);",
    )
    .map_err(sql_error)?;
    Ok(())
}

fn quick_check_connection(conn: &Connection) -> DistResult<()> {
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(sql_error)?;
    if check != "ok" {
        return Err(DistError::corruption(format!(
            "coordinator database quick_check failed: {check}"
        )));
    }
    Ok(())
}

fn meta_i64(conn: &impl Queryable, key: &str) -> DistResult<i64> {
    let value: Option<String> =
        conn.query_optional_text("SELECT value FROM meta WHERE key = ?1", params![key])?;
    let value =
        value.ok_or_else(|| DistError::corruption(format!("meta key '{key}' is missing")))?;
    value
        .parse::<i64>()
        .map_err(|_| DistError::corruption(format!("meta key '{key}' is not an integer")))
}

trait Queryable {
    fn query_optional_text(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> DistResult<Option<String>>;
}

impl Queryable for Connection {
    fn query_optional_text(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> DistResult<Option<String>> {
        self.query_row(sql, params, |row| row.get(0))
            .optional()
            .map_err(sql_error)
    }
}

impl Queryable for Transaction<'_> {
    fn query_optional_text(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> DistResult<Option<String>> {
        self.query_row(sql, params, |row| row.get(0))
            .optional()
            .map_err(sql_error)
    }
}

fn set_meta(tx: &Transaction<'_>, key: &str, value: &str) -> DistResult<()> {
    tx.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        params![key, value],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobSummary> {
    let error = match row.get::<_, Option<String>>(12)? {
        Some(json) => Some(
            serde_json::from_str::<RuntimeError>(&json)
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
        ),
        None => None,
    };
    Ok(JobSummary {
        id: row.get(0)?,
        fingerprint: row.get(1)?,
        state: JobState::parse(&row.get::<_, String>(2)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        preferred_node: row.get(3)?,
        preferred_backend: row.get(4)?,
        attempts: row.get::<_, i64>(5)? as u32,
        max_attempts: row.get::<_, i64>(6)? as u32,
        cancel_requested: row.get::<_, i64>(7)? != 0,
        created_unix: row.get::<_, i64>(8)? as u64,
        updated_unix: row.get::<_, i64>(9)? as u64,
        reserved_memory_bytes: row.get::<_, i64>(10)? as u64,
        has_result: row.get::<_, i64>(11)? != 0,
        error,
    })
}

fn read_summary(conn: &Connection, job_id: &str) -> DistResult<JobSummary> {
    conn.query_row(
        "SELECT id, fingerprint, state, preferred_node, preferred_backend, attempts,
                max_attempts, cancel_requested, created_unix, updated_unix,
                reserved_memory_bytes, result_json IS NOT NULL, error_json
         FROM jobs WHERE id = ?1",
        params![job_id],
        summary_from_row,
    )
    .optional()
    .map_err(sql_error)?
    .ok_or_else(|| DistError::storage("job not found"))
}

fn read_stored_job(conn: &Connection, job_id: &str) -> DistResult<StoredJob> {
    let row = conn
        .query_row(
            "SELECT id, fingerprint, state, preferred_node, preferred_backend, attempts,
                    max_attempts, cancel_requested, created_unix, updated_unix,
                    reserved_memory_bytes, result_json IS NOT NULL, error_json,
                    payload_json, payload_sha256, last_attempt_id, last_fencing_epoch,
                    last_node_id, result_json, result_sha256,
                    (SELECT MAX(lease_expires_unix) FROM attempts WHERE job_id = jobs.id)
             FROM jobs WHERE id = ?1",
            params![job_id],
            |row| {
                Ok((
                    summary_from_row(row)?,
                    row.get::<_, String>(13)?,
                    row.get::<_, String>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, i64>(16)? as u64,
                    row.get::<_, Option<String>>(17)?,
                    row.get::<_, Option<String>>(18)?,
                    row.get::<_, Option<String>>(19)?,
                    row.get::<_, Option<i64>>(20)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(|| DistError::storage("job not found"))?;
    if sha256_hex(row.1.as_bytes()) != row.2 {
        return Err(DistError::corruption(
            "stored job payload failed its integrity check",
        ));
    }
    let payload: JobPayload = serde_json::from_str(&row.1)
        .map_err(|_| DistError::corruption("stored job payload is not decodable"))?;
    let result = match (row.6, row.7) {
        (Some(json), Some(sha)) => {
            if sha256_hex(json.as_bytes()) != sha {
                return Err(DistError::corruption(
                    "stored job result failed its integrity check",
                ));
            }
            Some(
                serde_json::from_str::<ExecutionOutcome>(&json)
                    .map_err(|_| DistError::corruption("stored job result is not decodable"))?,
            )
        }
        (None, None) => None,
        _ => {
            return Err(DistError::corruption(
                "stored job result is partially written",
            ))
        }
    };
    Ok(StoredJob {
        summary: row.0,
        payload,
        payload_sha256: row.2,
        last_attempt_id: row.3,
        last_fencing_epoch: row.4,
        last_node_id: row.5,
        lease_expires_unix: row.8.map(|v| v as u64),
        result,
    })
}

fn insert_event(
    tx: &Transaction<'_>,
    job_id: Option<&str>,
    node_id: Option<&str>,
    at_unix: u64,
    kind: &str,
    detail: Option<&str>,
) -> DistResult<()> {
    tx.execute(
        "INSERT INTO events (job_id, node_id, at_unix, kind, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![job_id, node_id, at_unix as i64, kind, detail],
    )
    .map_err(sql_error)?;
    Ok(())
}

fn sql_error(error: rusqlite::Error) -> DistError {
    DistError::storage(format!("SQLite error: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{BackendKind, ExecutionMode, ExecutionResult, Provenance};
    use qrt_engine::request::{DesiredResult, ExecutionRequest};
    use std::collections::BTreeMap;

    fn config() -> StoreConfig {
        StoreConfig {
            limits: Limits::default(),
            max_attempts: 3,
            max_queue: 32,
            max_reserved_memory_bytes: 64 * 1024 * 1024,
        }
    }

    fn payload(seed: Option<u64>) -> JobPayload {
        let mut c = qrt_core::Circuit::new(2, 2);
        c.add_gate(qrt_core::Gate::H, &[0]).unwrap();
        c.add_gate(qrt_core::Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request.seed = seed;
        JobPayload::new(c, request, crate::placement::PlacementPolicy::default()).unwrap()
    }

    fn outcome(seed: u64) -> ExecutionOutcome {
        let mut counts = BTreeMap::new();
        counts.insert("00".to_string(), 6);
        counts.insert("11".to_string(), 4);
        let counts = qrt_core::Counts::new(2, 10, counts).unwrap();
        let mut provenance = Provenance::new(
            "b".repeat(64),
            "local-statevector",
            BackendKind::Simulator,
            ExecutionMode::IdealSimulation,
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:01Z",
            10,
        );
        provenance.seed = Some(seed);
        ExecutionOutcome {
            result: ExecutionResult::Counts { counts },
            provenance,
        }
    }

    fn submit(store: &Store, p: &JobPayload) -> String {
        store
            .submit(p, Some("worker-0"), "local-statevector", 1024, 100)
            .unwrap()
            .job_id
    }

    fn claim(store: &Store, job_id: &str, node: &str) -> JobAssignment {
        store
            .claim_job(job_id, node, "local-statevector", 101, 60_000)
            .unwrap()
            .unwrap()
    }

    fn claim_short(store: &Store, job_id: &str, node: &str) -> JobAssignment {
        store
            .claim_job(job_id, node, "local-statevector", 101, 1000)
            .unwrap()
            .unwrap()
    }

    fn worker_result(assignment: &JobAssignment, p: &JobPayload) -> WorkerResult {
        let mut out = outcome(p.seed().unwrap());
        out.provenance.input_hash = qrt_core::hash_circuit(&p.circuit);
        out.provenance.selected_backend = "local-statevector".to_string();
        WorkerResult::new(
            &assignment.job_id,
            &assignment.attempt_id,
            assignment.fencing_epoch,
            &assignment.node_id,
            777,
            "local-statevector",
            out,
        )
        .unwrap()
    }

    #[test]
    fn idempotent_submission_returns_same_job() {
        let store = Store::open_in_memory(config()).unwrap();
        let p = payload(None);
        let first = store
            .submit(&p, Some("worker-0"), "local-statevector", 1024, 100)
            .unwrap();
        let second = store
            .submit(&p, Some("worker-0"), "local-statevector", 1024, 101)
            .unwrap();
        assert_eq!(first.job_id, second.job_id);
        assert!(!first.duplicate);
        assert!(second.duplicate);
        assert_eq!(store.list_jobs(10).unwrap().len(), 1);
    }

    #[test]
    fn claim_result_commit_is_idempotent_and_fenced() {
        let store = Store::open_in_memory(config()).unwrap();
        let p = payload(Some(5));
        let job_id = submit(&store, &p);
        let assignment = claim(&store, &job_id, "worker-0");
        store
            .mark_running(
                &job_id,
                &assignment.attempt_id,
                assignment.fencing_epoch,
                102,
            )
            .unwrap();
        let result = worker_result(&assignment, &p);
        assert_eq!(
            store.commit_result(&result, 103).unwrap().0,
            CommitDecision::Committed
        );
        assert_eq!(
            store.commit_result(&result, 104).unwrap().0,
            CommitDecision::Duplicate
        );
        let job = store.get_job(&job_id).unwrap();
        assert_eq!(job.summary.state, JobState::Succeeded);
        assert!(job.result.is_some());
        let commits = store
            .job_events(&job_id)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "result_committed")
            .count();
        assert_eq!(commits, 1);

        let job2 = submit(&store, &payload(Some(6)));
        let assignment2 = claim(&store, &job2, "worker-0");
        let stale = worker_result(&assignment2, &payload(Some(6)));
        let stale_epoch = assignment2.fencing_epoch + 100;
        let stale = WorkerResult {
            fencing_epoch: stale_epoch,
            ..stale
        };
        assert_eq!(
            store.commit_result(&stale, 105).unwrap().0,
            CommitDecision::Fenced
        );
        assert_eq!(
            store.get_job(&job2).unwrap().summary.state,
            JobState::Leased
        );
    }

    #[test]
    fn coordinator_restart_fences_and_requeues() {
        let store = Store::open_in_memory(config()).unwrap();
        let p = payload(Some(9));
        let job_id = submit(&store, &p);
        let assignment = claim(&store, &job_id, "worker-0");
        let report = store.rehydrate(200).unwrap();
        assert_eq!(report.fenced_attempts, 1);
        assert_eq!(report.requeued_jobs, 1);
        assert_eq!(report.coordinator_epoch, 1);
        let job = store.get_job(&job_id).unwrap();
        assert_eq!(job.summary.state, JobState::Queued);
        let result = worker_result(&assignment, &p);
        assert_eq!(
            store.commit_result(&result, 201).unwrap().0,
            CommitDecision::Fenced
        );
        let assignment2 = claim(&store, &job_id, "worker-1");
        assert!(assignment2.fencing_epoch > assignment.fencing_epoch);
    }

    #[test]
    fn lease_expiry_requeues_then_exhausts() {
        let mut config = config();
        config.max_attempts = 2;
        let store = Store::open_in_memory(config).unwrap();
        let p = payload(Some(11));
        let job_id = submit(&store, &p);
        let _first = claim_short(&store, &job_id, "worker-0");
        assert_eq!(store.expire_leases(300).unwrap(), 1);
        assert_eq!(
            store.get_job(&job_id).unwrap().summary.state,
            JobState::Queued
        );
        let _second = claim_short(&store, &job_id, "worker-0");
        assert_eq!(store.expire_leases(400).unwrap(), 1);
        let job = store.get_job(&job_id).unwrap();
        assert_eq!(job.summary.state, JobState::Failed);
    }

    #[test]
    fn cancellation_of_queued_and_running_jobs_is_durable() {
        let store = Store::open_in_memory(config()).unwrap();
        let queued = submit(&store, &payload(Some(21)));
        let summary = store.request_cancel(&queued, 150).unwrap();
        assert_eq!(summary.state, JobState::Cancelled);
        let running = submit(&store, &payload(Some(22)));
        let _ = claim_short(&store, &running, "worker-0");
        store.request_cancel(&running, 151).unwrap();
        store.expire_leases(500).unwrap();
        assert_eq!(
            store.get_job(&running).unwrap().summary.state,
            JobState::Cancelled
        );
        assert_eq!(store.queue_counts().unwrap().reserved_memory_bytes, 0);
    }

    #[test]
    fn corruption_in_payload_is_detected() {
        let store = Store::open_in_memory(config()).unwrap();
        let p = payload(Some(31));
        let job_id = submit(&store, &p);
        let conn = store.lock().unwrap();
        conn.execute(
            "UPDATE jobs SET payload_json = 'tampered' WHERE id = ?1",
            params![job_id],
        )
        .unwrap();
        drop(conn);
        let err = store.get_job(&job_id).unwrap_err();
        assert_eq!(err.kind, crate::error::DistErrorKind::Corruption);
        let err = store
            .claim_job(&job_id, "worker-0", "local-statevector", 400, 1000)
            .unwrap_err();
        assert_eq!(err.kind, crate::error::DistErrorKind::Corruption);
    }

    #[test]
    fn persistence_backup_and_restore_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state").join("coordinator.sqlite");
        let backup = dir.path().join("backup.sqlite");
        let p = payload(Some(41));
        {
            let store = Store::open(&state, config()).unwrap();
            let job_id = submit(&store, &p);
            let assignment = claim(&store, &job_id, "worker-0");
            let result = worker_result(&assignment, &p);
            store.commit_result(&result, 102).unwrap();
            store.backup_to(&backup).unwrap();
        }
        let restored_dir = dir.path().join("restored");
        let target = restored_dir.join("coordinator.sqlite");
        Store::restore_from(&backup, &target, config()).unwrap();
        let restored = Store::open(&target, config()).unwrap();
        let jobs = restored.list_jobs(10).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].state, JobState::Succeeded);
        assert_eq!(restored.integrity_check().unwrap(), "ok");
    }

    #[test]
    fn queue_and_memory_quotas_fail_closed_and_release_reservations() {
        let mut cfg = config();
        cfg.max_queue = 2;
        cfg.max_reserved_memory_bytes = 1500;
        let store = Store::open_in_memory(cfg).unwrap();
        let first = payload(Some(61));
        let second = payload(Some(62));
        let first_ack = store
            .submit(&first, Some("worker-0"), "local-statevector", 800, 100)
            .unwrap();
        assert!(!first_ack.duplicate);
        let err = store
            .submit(&second, Some("worker-0"), "local-statevector", 800, 101)
            .unwrap_err();
        assert_eq!(err.kind, crate::error::DistErrorKind::Budget);
        let assignment = claim(&store, &first_ack.job_id, "worker-0");
        let result = worker_result(&assignment, &first);
        store.commit_result(&result, 102).unwrap();
        assert_eq!(store.queue_counts().unwrap().reserved_memory_bytes, 0);
        let second_ack = store
            .submit(&second, Some("worker-0"), "local-statevector", 800, 103)
            .unwrap();
        assert!(!second_ack.duplicate);
        store.request_cancel(&second_ack.job_id, 104).unwrap();
        assert_eq!(store.queue_counts().unwrap().reserved_memory_bytes, 0);
    }

    #[test]
    fn bounded_queue_rejects_when_capacity_is_exhausted() {
        let mut cfg = config();
        cfg.max_queue = 1;
        let store = Store::open_in_memory(cfg).unwrap();
        let first = payload(Some(71));
        let second = payload(Some(72));
        store
            .submit(&first, Some("worker-0"), "local-statevector", 100, 100)
            .unwrap();
        let err = store
            .submit(&second, Some("worker-0"), "local-statevector", 100, 101)
            .unwrap_err();
        assert_eq!(err.kind, crate::error::DistErrorKind::Budget);
    }

    #[test]
    fn duplicate_terminal_result_is_not_lost_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("coordinator.sqlite");
        let p = payload(Some(51));
        let job_id;
        let result;
        {
            let store = Store::open(&state, config()).unwrap();
            job_id = submit(&store, &p);
            let assignment = claim(&store, &job_id, "worker-0");
            result = worker_result(&assignment, &p);
            store.commit_result(&result, 102).unwrap();
        }
        let store = Store::open(&state, config()).unwrap();
        assert_eq!(
            store.commit_result(&result, 601).unwrap().0,
            CommitDecision::Duplicate
        );
        let job = store.get_job(&job_id).unwrap();
        assert_eq!(job.summary.state, JobState::Succeeded);
        assert_eq!(
            store
                .job_events(&job_id)
                .unwrap()
                .into_iter()
                .filter(|e| e.kind == "result_committed")
                .count(),
            1
        );
    }
}
