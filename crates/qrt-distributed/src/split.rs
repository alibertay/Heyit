//! Parent/child split dispatch through the real durable coordinator and mTLS
//! worker protocol.
//!
//! Each child is a complete independent distributed job. The batch performs a
//! common global shot/cost reservation check before any submission, bounds
//! concurrency, waits with a timeout, cancels on timeout, and only pools
//! verified child counts with the complete logical identity. Replay is allowed
//! only for explicitly replayable local-simulation children and uses the same
//! deterministic payload (the coordinator deduplicates the job id). Undispatched
//! children may be replanned with a new revision; a child with a durable job id
//! is never silently replaced.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use qrt_core::{ExecutionOutcome, ExecutionResult};
use qrt_engine::aggregation::{
    pool_equivalent_counts, BiasStatus, CountStratum, MitigationStatus, PooledCounts,
    ResultIdentity,
};
use qrt_engine::request::ExecutionModePolicy;

use crate::client::{ClientConfig, DistributedClient};
use crate::error::{DistError, DistResult};
use crate::job::JobPayload;
use crate::job::JobState;

pub const SPLIT_BATCH_SCHEMA_VERSION: u32 = 1;
pub const MAX_SPLIT_BATCH_CHILDREN: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitChild {
    pub child_id: String,
    pub attempt_id: String,
    pub payload: JobPayload,
    pub identity: ResultIdentity,
    pub requested_shots: u64,
    pub seed: u64,
    pub replayable: bool,
    pub reserved_cost_microusd: u64,
}

impl SplitChild {
    pub fn new(
        payload: JobPayload,
        identity: ResultIdentity,
        replayable: bool,
        reserved_cost_microusd: u64,
    ) -> DistResult<Self> {
        let child_id = payload.job_id()?;
        let attempt_id = format!(
            "att-{}",
            &payload.fingerprint()?.chars().take(24).collect::<String>()
        );
        let seed = payload.seed()?;
        let requested_shots = payload.request.reserved_shots();
        if requested_shots == 0 {
            return Err(DistError::config(
                "split child payload must reserve positive shots",
            ));
        }
        let child = Self {
            child_id,
            attempt_id,
            payload,
            identity,
            requested_shots,
            seed,
            replayable,
            reserved_cost_microusd,
        };
        child.validate()?;
        Ok(child)
    }

    pub fn validate(&self) -> DistResult<()> {
        self.identity.validate().map_err(DistError::from)?;
        if self.child_id.len() != 68 || !self.child_id.starts_with("job-") {
            return Err(DistError::config("split child job id is invalid"));
        }
        if self.attempt_id.len() < 8 || self.attempt_id.len() > 128 {
            return Err(DistError::config("split child attempt id is invalid"));
        }
        if self.requested_shots == 0 {
            return Err(DistError::config(
                "split child requested shots must be positive",
            ));
        }
        if self.seed != self.payload.seed()? {
            return Err(DistError::config(
                "split child seed does not match its durable payload",
            ));
        }
        if self.payload.request.policy.mode == ExecutionModePolicy::Hardware
            || self.identity.target.backend_id.starts_with("provider-")
        {
            return Err(DistError::capability(
                "distributed split dispatch accepts independent local-simulation children only; provider children must use the provider lifecycle and remain visible",
            )
            .with_detail("code", "PROVIDER_CHILD_NOT_DISTRIBUTED"));
        }
        if self.payload.circuit_sha256() != self.identity.circuit_hash {
            return Err(DistError::config(
                "split child payload circuit hash differs from the aggregation identity",
            ));
        }
        if self.payload.request.reserved_shots() != self.requested_shots {
            return Err(DistError::config(
                "split child shot reservation is inconsistent",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitRevision {
    pub revision: u32,
    pub parent_id: String,
    pub note: String,
    pub child_ids: Vec<String>,
    pub total_shots: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitBatch {
    pub schema_version: u32,
    pub parent_id: String,
    pub plan_hash: String,
    pub revision: u32,
    pub history: Vec<SplitRevision>,
    pub children: Vec<SplitChild>,
    pub total_shots: u64,
    pub total_reserved_cost_microusd: u64,
    pub shot_cap: u64,
    pub cost_cap_microusd: u64,
    pub max_concurrency: usize,
    pub timeout_seconds: u64,
}

impl SplitBatch {
    pub fn new(
        plan_hash: impl Into<String>,
        children: Vec<SplitChild>,
        shot_cap: u64,
        cost_cap_microusd: u64,
        max_concurrency: usize,
        timeout_seconds: u64,
    ) -> DistResult<Self> {
        if children.is_empty() || children.len() > MAX_SPLIT_BATCH_CHILDREN {
            return Err(DistError::config(
                "split batch child count is outside the supported range",
            ));
        }
        if max_concurrency == 0 || max_concurrency > 64 {
            return Err(DistError::config(
                "split batch max_concurrency must be in 1..=64",
            ));
        }
        if timeout_seconds == 0 {
            return Err(DistError::config("split batch timeout must be positive"));
        }
        let mut total_shots = 0u64;
        let mut total_cost = 0u64;
        let mut ids = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        let mut seeds = BTreeSet::new();
        for child in &children {
            child.validate()?;
            if !ids.insert(child.child_id.clone()) {
                return Err(DistError::config("duplicate split child id")
                    .with_detail("code", "DUPLICATE_CHILD"));
            }
            if !attempts.insert(child.attempt_id.clone()) {
                return Err(DistError::config("duplicate split child attempt")
                    .with_detail("code", "DUPLICATE_CHILD_ATTEMPT"));
            }
            if !seeds.insert(child.seed) {
                return Err(DistError::config("duplicate split child seed stream")
                    .with_detail("code", "DUPLICATE_CHILD_SEED"));
            }
            total_shots = total_shots
                .checked_add(child.requested_shots)
                .ok_or_else(|| DistError::budget("split shot total overflow"))?;
            total_cost = total_cost
                .checked_add(child.reserved_cost_microusd)
                .ok_or_else(|| DistError::budget("split cost reservation overflow"))?;
        }
        if total_shots > shot_cap {
            return Err(DistError::budget(format!(
                "split batch requests {total_shots} shots, global cap {shot_cap}"
            )));
        }
        if total_cost > cost_cap_microusd {
            return Err(DistError::budget(format!(
                "split batch reserves {total_cost} micro-USD, global cap {cost_cap_microusd}"
            )));
        }
        let plan_hash = plan_hash.into();
        if plan_hash.len() != 64 || !plan_hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(DistError::config(
                "split batch plan hash must be a 64-character hex digest",
            ));
        }
        let parent_id = split_parent_id(&plan_hash, &children, shot_cap, cost_cap_microusd)?;
        Ok(Self {
            schema_version: SPLIT_BATCH_SCHEMA_VERSION,
            parent_id: parent_id.clone(),
            plan_hash,
            revision: 1,
            history: vec![SplitRevision {
                revision: 1,
                parent_id,
                note: "initial child batch".to_string(),
                child_ids: children
                    .iter()
                    .map(|child| child.child_id.clone())
                    .collect(),
                total_shots,
            }],
            children,
            total_shots,
            total_reserved_cost_microusd: total_cost,
            shot_cap,
            cost_cap_microusd,
            max_concurrency,
            timeout_seconds,
        })
    }

    pub fn validate(&self) -> DistResult<()> {
        if self.schema_version != SPLIT_BATCH_SCHEMA_VERSION {
            return Err(DistError::config("unsupported split batch schema version"));
        }
        let rebuilt = Self::new(
            self.plan_hash.clone(),
            self.children.clone(),
            self.shot_cap,
            self.cost_cap_microusd,
            self.max_concurrency,
            self.timeout_seconds,
        )?;
        if rebuilt.parent_id != self.parent_id
            || rebuilt.total_shots != self.total_shots
            || rebuilt.total_reserved_cost_microusd != self.total_reserved_cost_microusd
        {
            return Err(DistError::corruption(
                "split batch parent identity or reservation was tampered",
            ));
        }
        if self.revision == 0
            || self.history.is_empty()
            || self.history.last().map(|entry| entry.revision) != Some(self.revision)
            || self.history.last().map(|entry| entry.parent_id.as_str())
                != Some(self.parent_id.as_str())
        {
            return Err(DistError::config(
                "split batch revision history is inconsistent",
            ));
        }
        Ok(())
    }

    /// Replan only children that have no durable dispatched job id. Any child
    /// already submitted to the coordinator is immutable.
    pub fn replan_undispatched(
        &self,
        dispatched: &BTreeSet<String>,
        replacement: Vec<SplitChild>,
        note: impl Into<String>,
    ) -> DistResult<Self> {
        self.validate()?;
        if self
            .children
            .iter()
            .any(|child| dispatched.contains(&child.child_id))
        {
            return Err(DistError::config(
                "cannot replan a split batch after any child was dispatched",
            )
            .with_detail("code", "DISPATCHED_CHILD_REPLAN_REJECTED"));
        }
        let mut batch = Self::new(
            self.plan_hash.clone(),
            replacement,
            self.shot_cap,
            self.cost_cap_microusd,
            self.max_concurrency,
            self.timeout_seconds,
        )?;
        batch.revision = self.revision.saturating_add(1);
        batch.history = self.history.clone();
        batch.history.push(SplitRevision {
            revision: batch.revision,
            parent_id: batch.parent_id.clone(),
            note: note.into(),
            child_ids: batch
                .children
                .iter()
                .map(|child| child.child_id.clone())
                .collect(),
            total_shots: batch.total_shots,
        });
        batch.validate()?;
        Ok(batch)
    }
}

fn split_parent_id(
    plan_hash: &str,
    children: &[SplitChild],
    shot_cap: u64,
    cost_cap: u64,
) -> DistResult<String> {
    let child_material: Vec<serde_json::Value> = children
        .iter()
        .map(|child| {
            Ok(serde_json::json!({
                "child_id": child.child_id,
                "attempt_id": child.attempt_id,
                "payload_sha256": child.payload.payload_sha256()?,
                "seed": child.seed,
                "shots": child.requested_shots,
                "identity": child.identity,
                "replayable": child.replayable,
                "reserved_cost_microusd": child.reserved_cost_microusd,
            }))
        })
        .collect::<DistResult<Vec<_>>>()?;
    let bytes = serde_json::to_vec(&serde_json::json!({
        "schema": SPLIT_BATCH_SCHEMA_VERSION,
        "plan_hash": plan_hash,
        "shot_cap": shot_cap,
        "cost_cap": cost_cap,
        "children": child_material,
    }))?;
    Ok(qrt_core::hash_bytes(&bytes))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildDispatchOutcome {
    pub child_id: String,
    pub job_id: Option<String>,
    pub state: Option<JobState>,
    pub outcome: Option<ExecutionOutcome>,
    pub error: Option<String>,
    pub attempts: u32,
    pub replayed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitDispatchOutcome {
    pub schema_version: u32,
    pub parent_id: String,
    pub plan_hash: String,
    pub revision: u32,
    pub children: Vec<ChildDispatchOutcome>,
    pub complete: bool,
    pub target_shots: u64,
    pub observed_shots: u64,
    pub pooled: Option<PooledCounts>,
    pub unresolved_children: Vec<String>,
    pub notes: Vec<String>,
}

fn verify_child(child: &SplitChild, outcome: &ExecutionOutcome) -> DistResult<CountStratum> {
    outcome.validate()?;
    if outcome.provenance.input_hash != child.identity.circuit_hash {
        return Err(DistError::corruption(
            "child distributed result circuit hash does not match the parent identity",
        ));
    }
    if outcome.provenance.seed != Some(child.seed) {
        return Err(DistError::corruption(
            "child distributed result seed does not match the requested stream",
        ));
    }
    if outcome.provenance.selected_backend != child.identity.target.backend_id {
        return Err(DistError::corruption(format!(
            "child distributed result ran on '{}', expected '{}'",
            outcome.provenance.selected_backend, child.identity.target.backend_id
        )));
    }
    let ExecutionResult::Counts { counts } = &outcome.result else {
        return Err(DistError::corruption(
            "split child returned a non-counts result",
        ));
    };
    if counts.num_bits != child.identity.logical_clbits {
        return Err(DistError::corruption(
            "split child counts width differs from the logical mapping",
        ));
    }
    if counts.shots != child.requested_shots
        || outcome.provenance.completed_shots != child.requested_shots
    {
        return Err(DistError::corruption(
            "split child completed fewer shots than requested",
        ));
    }
    Ok(CountStratum {
        identity: child.identity.clone(),
        batch_id: child.child_id.clone(),
        requested_shots: child.requested_shots,
        counts: counts.clone(),
        verified: true,
        independent: true,
        bias: BiasStatus::Unknown,
        mitigation: MitigationStatus::None,
    })
}

#[allow(unused_assignments)]
async fn run_one_child(
    child: SplitChild,
    config: ClientConfig,
    timeout: Duration,
    max_retries: u32,
) -> ChildDispatchOutcome {
    let mut attempts = 0u32;
    let mut replayed = false;
    let mut last_error = None;
    let mut job_id = None;
    loop {
        attempts = attempts.saturating_add(1);
        let mut client = match DistributedClient::connect(&config).await {
            Ok(client) => client,
            Err(error) => {
                last_error = Some(error);
                if child.replayable
                    && attempts <= max_retries
                    && last_error
                        .as_ref()
                        .map(DistError::is_retryable)
                        .unwrap_or(false)
                {
                    replayed = true;
                    continue;
                }
                break;
            }
        };
        let ack = match client.submit(&child.payload).await {
            Ok(ack) => ack,
            Err(error) => {
                last_error = Some(error);
                let retry = child.replayable
                    && attempts <= max_retries
                    && last_error
                        .as_ref()
                        .map(DistError::is_retryable)
                        .unwrap_or(false);
                if retry {
                    replayed = true;
                    continue;
                }
                break;
            }
        };
        job_id = Some(ack.job_id.clone());
        match client.wait_outcome(&ack.job_id, timeout).await {
            Ok(outcome) => match verify_child(&child, &outcome) {
                Ok(_) => {
                    let _ = client.close().await;
                    return ChildDispatchOutcome {
                        child_id: child.child_id,
                        job_id,
                        state: Some(JobState::Succeeded),
                        outcome: Some(outcome),
                        error: None,
                        attempts,
                        replayed,
                    };
                }
                Err(error) => {
                    let _ = client.close().await;
                    return ChildDispatchOutcome {
                        child_id: child.child_id,
                        job_id,
                        state: Some(JobState::Succeeded),
                        outcome: None,
                        error: Some(error.to_string()),
                        attempts,
                        replayed,
                    };
                }
            },
            Err(error) => {
                let _ = client.cancel(&ack.job_id).await;
                let _ = client.close().await;
                last_error = Some(error);
                break;
            }
        }
    }
    ChildDispatchOutcome {
        child_id: child.child_id.clone(),
        job_id,
        state: None,
        outcome: None,
        error: last_error.map(|error| error.to_string()),
        attempts,
        replayed,
    }
}

/// Dispatch all children over bounded TLS connections. A failed/timed-out child
/// remains explicit and unresolved; partial child sets are never reported as a
/// complete requested result.
pub async fn dispatch_split_batch(
    batch: &SplitBatch,
    config: ClientConfig,
    max_retries: u32,
) -> DistResult<SplitDispatchOutcome> {
    batch.validate()?;
    let semaphore = Arc::new(tokio::sync::Semaphore::new(batch.max_concurrency));
    let mut handles = Vec::with_capacity(batch.children.len());
    for child in &batch.children {
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| DistError::internal("split concurrency semaphore closed"))?;
        let child = child.clone();
        let config = config.clone();
        let timeout = Duration::from_secs(batch.timeout_seconds);
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            run_one_child(child, config, timeout, max_retries).await
        }));
    }
    let mut children = Vec::with_capacity(handles.len());
    for handle in handles {
        children.push(
            handle.await.map_err(|error| {
                DistError::internal(format!("split child task failed: {error}"))
            })?,
        );
    }
    let mut strata = Vec::new();
    let mut unresolved = Vec::new();
    let mut observed_shots = 0u64;
    for (child, dispatch) in batch.children.iter().zip(children.iter()) {
        match &dispatch.outcome {
            Some(outcome) => match verify_child(child, outcome) {
                Ok(stratum) => {
                    observed_shots = observed_shots.saturating_add(stratum.counts.shots);
                    strata.push(stratum);
                }
                Err(error) => unresolved.push(format!("{}: {}", child.child_id, error)),
            },
            None => unresolved.push(format!(
                "{}: {}",
                child.child_id,
                dispatch.error.as_deref().unwrap_or("unresolved child")
            )),
        }
    }
    let complete = strata.len() == batch.children.len() && observed_shots == batch.total_shots;
    let pooled = if complete {
        Some(pool_equivalent_counts(&strata, batch.total_shots)?)
    } else {
        None
    };
    Ok(SplitDispatchOutcome {
        schema_version: SPLIT_BATCH_SCHEMA_VERSION,
        parent_id: batch.parent_id.clone(),
        plan_hash: batch.plan_hash.clone(),
        revision: batch.revision,
        children,
        complete,
        target_shots: batch.total_shots,
        observed_shots,
        pooled,
        unresolved_children: unresolved,
        notes: vec![
            "child dispatch uses the durable coordinator and mTLS worker protocol".to_string(),
            "bounded concurrency, child leases/fencing and coordinator restart recovery are provided by the distributed store".to_string(),
            "partial or unresolved children are never pooled as a completed requested result".to_string(),
            "no state migration is performed; failed children remain independent whole-circuit jobs"
                .to_string(),
        ],
    })
}

/// Build a local-simulation aggregation identity for a distributed child.
pub fn local_identity(
    payload: &JobPayload,
    backend: &str,
    device: Option<String>,
    noise_semantics: &str,
    evidence_class: &str,
) -> DistResult<ResultIdentity> {
    let identity = ResultIdentity {
        circuit_hash: payload.circuit_sha256(),
        parameter_binding_hash: qrt_core::hash_bytes(
            serde_json::to_string(&payload.request.bindings)?.as_bytes(),
        ),
        semantic_request_hash: qrt_engine::aggregation::semantic_request_hash(&payload.request)?,
        logical_qubits: payload.circuit.qubits,
        logical_clbits: payload.circuit.clbits,
        measurement_basis: "z".to_string(),
        output_bit_order: qrt_core::BIT_ORDER.to_string(),
        output_mapping_hash: qrt_core::hash_bytes(
            serde_json::to_string(&serde_json::json!({
                "qubit_map": (0..payload.circuit.qubits).collect::<Vec<_>>(),
                "clbit_map": (0..payload.circuit.clbits).collect::<Vec<_>>(),
                "output_bit_order": qrt_core::BIT_ORDER,
                "measurement_basis": "z",
            }))?
            .as_bytes(),
        ),
        result_kind: "counts".to_string(),
        postselection: None,
        mitigation: "none".to_string(),
        target: qrt_engine::aggregation::TargetIdentity {
            backend_id: backend.to_string(),
            device_id: device,
            result_semantics: "counts/z-basis".to_string(),
            noise_semantics: noise_semantics.to_string(),
            calibration_epoch: Some(qrt_core::COMPILER_VERSION.to_string()),
            evidence_class: evidence_class.to_string(),
        },
    };
    identity.validate()?;
    Ok(identity)
}

/// Convenience for tests/tools: map a distributed job summary to a stable
/// machine-readable label without inventing a result.
pub fn child_status(
    batch: &SplitBatch,
    dispatch: &SplitDispatchOutcome,
) -> BTreeMap<String, String> {
    let mut statuses = BTreeMap::new();
    for (child, outcome) in batch.children.iter().zip(dispatch.children.iter()) {
        let status = if outcome.outcome.is_some() {
            "succeeded"
        } else if outcome.job_id.is_some() {
            "unresolved"
        } else {
            "not_dispatched"
        };
        statuses.insert(child.child_id.clone(), status.to_string());
    }
    statuses
}
