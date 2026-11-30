//! Durable distributed job payloads, stable identifiers and state contracts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qrt_core::{Circuit, ExecutionOutcome, Limits, RuntimeError};
use qrt_engine::request::ExecutionRequest;
use qrt_engine::store::RecoveryReport;

use crate::error::{DistError, DistResult};
use crate::placement::PlacementPolicy;

pub const JOB_SCHEMA_VERSION: u32 = 1;

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Leased,
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Rejected,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Leased => "leased",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(value: &str) -> DistResult<Self> {
        match value {
            "queued" => Ok(Self::Queued),
            "leased" => Ok(Self::Leased),
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "timed_out" => Ok(Self::TimedOut),
            "cancelled" => Ok(Self::Cancelled),
            "rejected" => Ok(Self::Rejected),
            other => Err(DistError::corruption(format!(
                "unknown durable job state '{other}'"
            ))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::TimedOut | Self::Cancelled | Self::Rejected
        )
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Leased | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    Leased,
    Running,
    Completed,
    Failed,
    Expired,
    Fenced,
}

impl AttemptState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Leased => "leased",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Fenced => "fenced",
        }
    }

    pub fn parse(value: &str) -> DistResult<Self> {
        match value {
            "leased" => Ok(Self::Leased),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "expired" => Ok(Self::Expired),
            "fenced" => Ok(Self::Fenced),
            other => Err(DistError::corruption(format!(
                "unknown durable attempt state '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobPayload {
    pub schema_version: u32,
    pub circuit: Circuit,
    pub request: ExecutionRequest,
    pub placement: PlacementPolicy,
}

impl JobPayload {
    pub fn new(
        circuit: Circuit,
        request: ExecutionRequest,
        placement: PlacementPolicy,
    ) -> DistResult<Self> {
        let mut payload = Self {
            schema_version: JOB_SCHEMA_VERSION,
            circuit,
            request,
            placement,
        };
        payload.resolve_seed()?;
        Ok(payload)
    }

    pub fn validate(&self, limits: &Limits) -> DistResult<()> {
        if self.schema_version != JOB_SCHEMA_VERSION {
            return Err(DistError::config("unsupported distributed job schema"));
        }
        self.circuit.validate(limits)?;
        self.request.validate(limits)?;
        self.placement.validate()?;
        let bound = self.circuit.bind(&self.request.bindings)?;
        if !bound.is_fully_bound() {
            return Err(DistError::config(
                "distributed job circuit must be fully bound",
            ));
        }
        if self.request.seed.is_none() {
            return Err(DistError::config(
                "distributed job seed must be resolved before persistence",
            ));
        }
        if let Some(backend) = &self.placement.backend {
            if let Some(requested) = self.request.backend.id() {
                if backend != requested {
                    return Err(DistError::config(
                        "placement backend conflicts with request backend selection",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn resolve_seed(&mut self) -> DistResult<u64> {
        if let Some(seed) = self.request.seed {
            return Ok(seed);
        }
        let seed = self.derived_seed()?;
        self.request.seed = Some(seed);
        Ok(seed)
    }

    fn derived_seed(&self) -> DistResult<u64> {
        let material = format!(
            "qrt-distributed-seed:v1:{}:{}",
            self.request.fingerprint()?,
            self.placement.fingerprint_material()?
        );
        let digest = Sha256::digest(material.as_bytes());
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest[..8]);
        Ok(u64::from_be_bytes(bytes))
    }

    pub fn seed(&self) -> DistResult<u64> {
        self.request
            .seed
            .ok_or_else(|| DistError::internal("distributed job seed is not resolved"))
    }

    /// Hash of the bound circuit. The engine's provenance uses the bound
    /// circuit hash, so the durable result check must use the same value even
    /// when parameter bindings rewrite the IR.
    pub fn circuit_sha256(&self) -> String {
        self.circuit
            .bind(&self.request.bindings)
            .map(|bound| qrt_core::hash_circuit(&bound))
            .unwrap_or_else(|_| qrt_core::hash_circuit(&self.circuit))
    }

    pub fn payload_json(&self) -> DistResult<String> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn payload_sha256(&self) -> DistResult<String> {
        Ok(sha256_hex(self.payload_json()?.as_bytes()))
    }

    pub fn fingerprint(&self) -> DistResult<String> {
        let material = format!(
            "qrt-distributed-job:v1:{}:{}:{}:{}",
            self.circuit_sha256(),
            self.request.fingerprint()?,
            self.placement.fingerprint_material()?,
            self.seed()?
        );
        Ok(sha256_hex(material.as_bytes()))
    }

    pub fn job_id(&self) -> DistResult<String> {
        Ok(format!("job-{}", self.fingerprint()?))
    }

    pub fn payload_bytes(&self) -> DistResult<u64> {
        Ok(self.payload_json()?.len() as u64)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitOutcome {
    pub job_id: String,
    pub fingerprint: String,
    pub duplicate: bool,
    pub state: JobState,
    pub preferred_node: Option<String>,
    pub preferred_backend: String,
    pub reserved_memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSummary {
    pub id: String,
    pub fingerprint: String,
    pub state: JobState,
    pub preferred_node: Option<String>,
    pub preferred_backend: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub cancel_requested: bool,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub reserved_memory_bytes: u64,
    pub has_result: bool,
    pub error: Option<RuntimeError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredJob {
    pub summary: JobSummary,
    pub payload: JobPayload,
    pub payload_sha256: String,
    pub last_attempt_id: Option<String>,
    pub last_fencing_epoch: u64,
    pub last_node_id: Option<String>,
    pub lease_expires_unix: Option<u64>,
    pub result: Option<ExecutionOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobAssignment {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
    pub lease_id: String,
    pub lease_expires_unix: u64,
    pub node_id: String,
    pub backend: String,
    pub payload_sha256: String,
    pub payload: JobPayload,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerResult {
    pub job_id: String,
    pub attempt_id: String,
    pub fencing_epoch: u64,
    pub node_id: String,
    pub worker_pid: u32,
    pub backend: String,
    pub outcome: ExecutionOutcome,
    pub result_sha256: String,
}

impl WorkerResult {
    pub fn new(
        job_id: impl Into<String>,
        attempt_id: impl Into<String>,
        fencing_epoch: u64,
        node_id: impl Into<String>,
        worker_pid: u32,
        backend: impl Into<String>,
        outcome: ExecutionOutcome,
    ) -> DistResult<Self> {
        let result_json = serde_json::to_string(&outcome)?;
        Ok(Self {
            job_id: job_id.into(),
            attempt_id: attempt_id.into(),
            fencing_epoch,
            node_id: node_id.into(),
            worker_pid,
            backend: backend.into(),
            outcome,
            result_sha256: sha256_hex(result_json.as_bytes()),
        })
    }

    pub fn verify_hash(&self) -> DistResult<()> {
        let encoded = serde_json::to_string(&self.outcome)?;
        let actual = sha256_hex(encoded.as_bytes());
        if actual != self.result_sha256 {
            return Err(DistError::corruption("worker result checksum mismatch"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitDecision {
    Committed,
    Duplicate,
    Fenced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryStatus {
    pub coordinator_epoch: u64,
    pub fenced_attempts: u64,
    pub requeued_jobs: u64,
    pub failed_jobs: u64,
    pub queued_preserved: u64,
    pub engine_recovery: Option<RecoveryReport>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::Gate;
    use qrt_engine::request::{BackendSelection, DesiredResult};

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    #[test]
    fn seed_resolution_and_fingerprint_are_stable() {
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request.backend = BackendSelection::Auto;
        let a = JobPayload::new(bell(), request.clone(), PlacementPolicy::default()).unwrap();
        let b = JobPayload::new(bell(), request, PlacementPolicy::default()).unwrap();
        assert_eq!(a.seed().unwrap(), b.seed().unwrap());
        assert_eq!(a.fingerprint().unwrap(), b.fingerprint().unwrap());
        assert_eq!(a.job_id().unwrap(), b.job_id().unwrap());
        assert_eq!(a.payload_sha256().unwrap().len(), 64);
    }

    #[test]
    fn explicit_seed_is_preserved() {
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request.seed = Some(12345);
        let payload = JobPayload::new(bell(), request, PlacementPolicy::default()).unwrap();
        assert_eq!(payload.seed().unwrap(), 12345);
    }
}
