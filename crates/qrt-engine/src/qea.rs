//! Quantum Execution Analysis (QEA): auditable per-job/child execution evidence.
//!
//! QEA deliberately separates observations from counterfactual estimates. The
//! default record contains identifiers, durations, decisions and money amounts;
//! it does not contain circuits, credentials, environment dumps or provider
//! receipt payloads. Predictions from a plan are labelled as model estimates and
//! rejected alternatives are labelled as counterfactual estimates. Unknown or
//! partial usage remains explicit instead of being filled in with zero.
//!
//! The observation store is bounded and tenant-isolated. Retention and export
//! are opt-in. Replay recomputes the content hash and the observable totals from
//! the frozen record; it never re-executes a job and never fabricates a missing
//! observation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use qrt_core::{hash_bytes, Result, RuntimeError};

use crate::adaptive_eval::DatasetSplit;
use crate::admission::ProviderAttemptRecord;
use crate::lifecycle::{JobRecord, JobState};
use crate::planner::ExecutionPlan;
use crate::store::ProviderBudgetEntry;

pub const QEA_SCHEMA_VERSION: u32 = 1;
pub const QEA_STORE_SCHEMA_VERSION: u32 = 1;
pub const QEA_PROTOCOL_VERSION: &str = "qrt-qea/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QeaEvidenceSource {
    /// A real local CPU/GPU/native/Aer execution observation.
    ActualLocal,
    /// Intercepted provider SDK transport in offline fixture mode. This is a
    /// simulation observation, never a hardware measurement.
    InterceptedProvider,
    /// A live provider observation. Reserved for future authorized runs.
    ProviderLiveObservation,
    /// A model prediction for an alternative that was not executed.
    CounterfactualEstimate,
    /// Synthetic/replay evidence retained for research but not actual inference.
    SyntheticReplay,
    Unknown,
}

impl QeaEvidenceSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ActualLocal => "actual_local",
            Self::InterceptedProvider => "intercepted_provider_offline",
            Self::ProviderLiveObservation => "provider_live_observation",
            Self::CounterfactualEstimate => "counterfactual_estimate",
            Self::SyntheticReplay => "synthetic_replay",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaTimelineEvent {
    pub seq: u64,
    pub at_unix: u64,
    pub state: String,
    pub reason: String,
    /// Event detail is not copied into QEA because it may contain provider or
    /// filesystem details. The presence of detail is still visible.
    pub detail_redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaAlternative {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_cost_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_abs_error: Option<f64>,
    pub evidence: QeaEvidenceSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaDecision {
    pub chosen_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_method: Option<String>,
    pub rationale: String,
    pub rejected_alternatives: Vec<QeaAlternative>,
    pub decision_trace: Vec<String>,
    pub evidence: QeaEvidenceSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaStage {
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_seconds: Option<f64>,
    pub evidence: QeaEvidenceSource,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaMoney {
    pub currency: String,
    pub reserved_microusd: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_microusd: Option<u64>,
    pub unknown_usage: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaQuality {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_half_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_half_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_lower: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_upper: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    pub attainment: String,
    pub systematic_bias: String,
    pub assumptions: String,
    pub exact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaProvenance {
    pub source: QeaEvidenceSource,
    pub model_versions: BTreeMap<String, String>,
    pub plan_revision: Option<u32>,
    pub parent_id: Option<String>,
    pub child_ordinal: Option<usize>,
    pub contains_circuit_data: bool,
    pub contains_secrets: bool,
    pub external_id_sha256: Option<String>,
    pub provider: Option<String>,
    pub device: Option<String>,
    pub transport: Option<String>,
    /// Workload family label supplied by the execution path or an explicit
    /// annotation. It is a bounded label, not circuit contents; learning
    /// ingestion refuses an unlabelled row instead of guessing a family.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_family: Option<String>,
    /// Coarse circuit feature counts for the local learning pipeline. They are
    /// aggregate integers, never circuit contents or gate lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit_qubits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit_gates: Option<u32>,
    /// Observed production shots for this record when the lifecycle recorded a
    /// completed result. Unknown remains absent rather than zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_shots: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaRecord {
    pub schema_version: u32,
    pub protocol_version: String,
    pub record_id: String,
    pub record_hash: String,
    pub job_id: String,
    pub parent_id: Option<String>,
    pub tenant_id: String,
    pub child_ordinal: Option<usize>,
    pub plan_revision: Option<u32>,
    pub plan_hash: Option<String>,
    pub request_fingerprint: String,
    pub input_hash: String,
    pub created_unix: u64,
    pub state: String,
    pub evidence: QeaEvidenceSource,
    pub decision: QeaDecision,
    pub timeline: Vec<QeaTimelineEvent>,
    pub stages: Vec<QeaStage>,
    pub money: QeaMoney,
    pub quality: QeaQuality,
    pub provenance: QeaProvenance,
    pub failures: Vec<String>,
    pub unresolved_usage: bool,
    pub notes: Vec<String>,
}

impl QeaRecord {
    fn compute_hash(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.record_id.clear();
        copy.record_hash.clear();
        Ok(hash_bytes(&serde_json::to_vec(&copy)?))
    }

    pub fn seal(mut self) -> Result<Self> {
        self.record_id = self.compute_hash()?;
        self.record_hash = self.record_id.clone();
        Ok(self)
    }

    pub fn verify(&self) -> Result<()> {
        if self.schema_version != QEA_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported("unsupported QEA schema version"));
        }
        if self.tenant_id.is_empty()
            || self.tenant_id.len() > 128
            || self.tenant_id.chars().any(char::is_control)
        {
            return Err(RuntimeError::invalid("QEA tenant id is invalid"));
        }
        if self.provenance.contains_circuit_data || self.provenance.contains_secrets {
            return Err(RuntimeError::invalid(
                "QEA privacy flags must declare no circuit data and no secrets",
            ));
        }
        if self.record_hash.is_empty() || self.compute_hash()? != self.record_hash {
            return Err(RuntimeError::invalid(
                "QEA record hash is not content-bound",
            ));
        }
        if let Some(family) = &self.provenance.workload_family {
            if family.is_empty()
                || family.len() > 128
                || family.chars().any(|character| character.is_control())
            {
                return Err(RuntimeError::invalid(
                    "QEA workload family is not a bounded safe label",
                ));
            }
        }
        if self.provenance.completed_shots == Some(0) {
            return Err(RuntimeError::invalid(
                "QEA completed shot count must be positive when present",
            ));
        }
        if let Some(qubits) = self.provenance.circuit_qubits {
            if qubits == 0 || qubits > 1024 {
                return Err(RuntimeError::invalid(
                    "QEA circuit qubit feature is outside a safe range",
                ));
            }
        }
        if let Some(gates) = self.provenance.circuit_gates {
            if gates == 0 || gates > 10_000_000 {
                return Err(RuntimeError::invalid(
                    "QEA circuit gate feature is outside a safe range",
                ));
            }
        }
        Ok(())
    }

    /// Attach a bounded workload-family label used by the local learning
    /// pipeline. The record is resealed so the label is covered by its content
    /// hash. This never adds circuit contents or credentials.
    pub fn with_workload_family(mut self, family: impl Into<String>) -> Result<Self> {
        let family = family.into();
        if family.is_empty()
            || family.len() > 128
            || family.chars().any(|character| character.is_control())
        {
            return Err(RuntimeError::invalid(
                "QEA workload family is not a bounded safe label",
            ));
        }
        self.provenance.workload_family = Some(family);
        self.seal()
    }

    /// Attach the coarse workload features required for local model training and
    /// out-of-distribution checks. The record is resealed.
    pub fn with_workload_features(
        mut self,
        family: impl Into<String>,
        qubits: u32,
        gates: u32,
    ) -> Result<Self> {
        let family = family.into();
        if family.is_empty()
            || family.len() > 128
            || family.chars().any(|character| character.is_control())
        {
            return Err(RuntimeError::invalid(
                "QEA workload family is not a bounded safe label",
            ));
        }
        if qubits == 0 || qubits > 1024 {
            return Err(RuntimeError::invalid(
                "QEA circuit qubit feature is outside a safe range",
            ));
        }
        if gates == 0 || gates > 10_000_000 {
            return Err(RuntimeError::invalid(
                "QEA circuit gate feature is outside a safe range",
            ));
        }
        self.provenance.workload_family = Some(family);
        self.provenance.circuit_qubits = Some(qubits);
        self.provenance.circuit_gates = Some(gates);
        self.seal()
    }

    pub fn human_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "QEA {} job={} tenant={} state={} evidence={}\n",
            self.record_id,
            self.job_id,
            self.tenant_id,
            self.state,
            self.evidence.as_str()
        ));
        out.push_str(&format!(
            "chosen={} method={} plan_revision={:?}\n",
            self.decision.chosen_backend,
            self.decision.chosen_method.as_deref().unwrap_or("unknown"),
            self.plan_revision
        ));
        out.push_str(&format!(
            "money reserved={} estimated={:?} actual={:?} unknown_usage={}\n",
            self.money.reserved_microusd,
            self.money.estimated_microusd,
            self.money.actual_microusd,
            self.money.unknown_usage
        ));
        out.push_str(&format!(
            "quality attainment={} interval=[{:?},{:?}] confidence={:?} bias={}\n",
            self.quality.attainment,
            self.quality.interval_lower,
            self.quality.interval_upper,
            self.quality.confidence,
            self.quality.systematic_bias
        ));
        if !self.decision.rejected_alternatives.is_empty() {
            out.push_str(&format!(
                "alternatives: {}\n",
                self.decision
                    .rejected_alternatives
                    .iter()
                    .map(|alternative| format!(
                        "{} ({})",
                        alternative.backend,
                        alternative.rejection_reason.as_deref().unwrap_or(
                            if alternative.eligible {
                                "eligible_not_selected"
                            } else {
                                "ineligible"
                            }
                        )
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for stage in &self.stages {
            out.push_str(&format!(
                "stage {:<10} predicted={:?} observed={:?} ({})\n",
                stage.stage,
                stage.predicted_seconds,
                stage.observed_seconds,
                stage.evidence.as_str()
            ));
        }
        if !self.failures.is_empty() {
            out.push_str(&format!("failures: {}\n", self.failures.join("; ")));
        }
        out
    }
}

pub struct QeaInput<'a> {
    pub job: &'a JobRecord,
    pub tenant: &'a str,
    pub plan: Option<&'a ExecutionPlan>,
    pub budget: Option<&'a ProviderBudgetEntry>,
    pub attempt: Option<&'a ProviderAttemptRecord>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut text = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

fn stage_delta(events: &[crate::lifecycle::JobEvent], from: JobState, to: JobState) -> Option<f64> {
    let begin = events
        .iter()
        .find(|event| event.to == from || event.from == Some(from))?;
    let end = events
        .iter()
        .find(|event| event.to == to || event.from == Some(to))?;
    if end.at_unix >= begin.at_unix {
        Some((end.at_unix - begin.at_unix) as f64)
    } else {
        None
    }
}

fn evidence_for(attempt: Option<&ProviderAttemptRecord>) -> QeaEvidenceSource {
    match attempt {
        Some(attempt) if attempt.transport.contains("intercepted") => {
            QeaEvidenceSource::InterceptedProvider
        }
        Some(attempt) if attempt.transport.contains("live") => {
            QeaEvidenceSource::ProviderLiveObservation
        }
        _ => QeaEvidenceSource::ActualLocal,
    }
}

pub fn build_qea(input: QeaInput<'_>) -> Result<QeaRecord> {
    let job = input.job;
    job.validate()?;
    if let Some(plan) = input.plan {
        if plan.input_hash != job.input_hash {
            return Err(RuntimeError::invalid(
                "QEA plan snapshot does not belong to this job",
            ));
        }
    }
    let evidence = evidence_for(input.attempt);
    let alternatives = input
        .plan
        .map(|plan| {
            plan.alternatives
                .iter()
                .filter(|candidate| candidate.backend != plan.backend || !candidate.eligible)
                .map(|candidate| QeaAlternative {
                    backend: candidate.backend.clone(),
                    method: candidate.method.map(|method| method.as_str().to_string()),
                    eligible: candidate.eligible,
                    rejection_reason: candidate.rejection_reason.clone().or_else(|| {
                        if candidate.eligible {
                            Some("eligible_not_selected".to_string())
                        } else {
                            None
                        }
                    }),
                    predicted_cost_microusd: candidate.estimated_cost_microusd,
                    predicted_seconds: candidate.estimated_total_seconds,
                    upper_abs_error: candidate
                        .quality
                        .as_ref()
                        .and_then(|quality| quality.upper_abs_error),
                    evidence: QeaEvidenceSource::CounterfactualEstimate,
                })
                .collect()
        })
        .unwrap_or_default();
    let decision = QeaDecision {
        chosen_backend: job
            .backend
            .clone()
            .or_else(|| input.plan.map(|plan| plan.backend.clone()))
            .unwrap_or_else(|| "unknown".to_string()),
        chosen_method: input.plan.map(|plan| plan.method.as_str().to_string()),
        rationale: input
            .plan
            .map(|plan| plan.decision_reason.clone())
            .unwrap_or_else(|| {
                "plan snapshot unavailable; the durable job record preserves the selected backend but not the original candidate frontier"
                    .to_string()
            }),
        rejected_alternatives: alternatives,
        decision_trace: input
            .plan
            .map(|plan| plan.decision_trace.clone())
            .unwrap_or_default(),
        evidence,
    };
    let timeline = job
        .events
        .iter()
        .map(|event| QeaTimelineEvent {
            seq: event.seq,
            at_unix: event.at_unix,
            state: event.to.as_str().to_string(),
            reason: event.reason.clone(),
            detail_redacted: event.detail.is_some(),
        })
        .collect();
    let predicted_total = input.plan.and_then(|plan| plan.estimated_total_seconds());
    let observed_total = if job.updated_unix >= job.created_unix {
        Some((job.updated_unix - job.created_unix) as f64)
    } else {
        None
    };
    let mut stages = vec![
        QeaStage {
            stage: "compile".to_string(),
            predicted_seconds: None,
            observed_seconds: stage_delta(&job.events, JobState::Validated, JobState::Planned),
            evidence,
            note: "Observed compile time is derived from durable lifecycle events; the plan model does not separately predict compilation."
                .to_string(),
        },
        QeaStage {
            stage: "queue".to_string(),
            predicted_seconds: input.plan.and_then(|plan| plan.resource.estimated_queue_seconds),
            observed_seconds: stage_delta(&job.events, JobState::Planned, JobState::Running),
            evidence,
            note: "Queue observation is a local lifecycle delta and is not a provider queue estimate."
                .to_string(),
        },
        QeaStage {
            stage: "run".to_string(),
            predicted_seconds: input.plan.map(|plan| plan.resource.estimated_cpu_seconds),
            observed_seconds: stage_delta(&job.events, JobState::Running, job.state),
            evidence,
            note: "Run observation is wall-clock lifecycle time; kernel-only time is not implied."
                .to_string(),
        },
        QeaStage {
            stage: "transfer".to_string(),
            predicted_seconds: None,
            observed_seconds: None,
            evidence: QeaEvidenceSource::Unknown,
            note: "No transfer observation is recorded for this execution class.".to_string(),
        },
        QeaStage {
            stage: "retrieval".to_string(),
            predicted_seconds: input
                .plan
                .and_then(|plan| plan.resource.estimated_queue_seconds),
            observed_seconds: None,
            evidence: QeaEvidenceSource::CounterfactualEstimate,
            note: "The provider/retrieval phase was not separately observed; no value is invented."
                .to_string(),
        },
        QeaStage {
            stage: "aggregation".to_string(),
            predicted_seconds: None,
            observed_seconds: None,
            evidence: QeaEvidenceSource::Unknown,
            note: "Aggregation time is not separately instrumented here.".to_string(),
        },
        QeaStage {
            stage: "total".to_string(),
            predicted_seconds: predicted_total,
            observed_seconds: observed_total,
            evidence,
            note: "Total observed time is job created-to-terminal wall time.".to_string(),
        },
    ];
    if let Some(attempt) = input.attempt {
        stages.push(QeaStage {
            stage: "provider_submit".to_string(),
            predicted_seconds: None,
            observed_seconds: None,
            evidence,
            note: format!(
                "Provider attempt {} transport={} external_handle_present={}",
                input
                    .attempt
                    .map(|attempt| attempt.attempt_id.as_str())
                    .unwrap_or("unknown"),
                attempt.transport,
                attempt.external_id.is_some()
            ),
        });
    }
    let budget_actual = input.budget.and_then(|budget| budget.actual_microusd);
    let budget_reserved = input.budget.map(|budget| budget.reserved_microusd);
    let actual = budget_actual.or(job.actual_cost_microusd);
    let reserved = job.reserved_cost_microusd.max(budget_reserved.unwrap_or(0));
    let estimated = input
        .plan
        .map(|plan| plan.reservation.cost_microusd)
        .or_else(|| input.budget.map(|budget| budget.reserved_microusd));
    let unknown_usage = actual.is_none()
        || matches!(
            job.state,
            JobState::SubmissionUnknown | JobState::TimedOut | JobState::Cancelled
        );
    let money = QeaMoney {
        currency: "micro-USD".to_string(),
        reserved_microusd: reserved,
        estimated_microusd: estimated,
        actual_microusd: actual,
        unknown_usage,
        note: if unknown_usage {
            "At least one money field is unknown or the job ended with uncertain provider usage; unknown is not zero."
                .to_string()
        } else {
            "Local simulation has zero provider fee; electricity/equipment costs are excluded."
                .to_string()
        },
    };
    let (
        target_half_width,
        observed_half_width,
        interval_lower,
        interval_upper,
        confidence,
        attainment,
        systematic_bias,
        assumptions,
        exact,
    ) = match job.result.as_ref().map(|outcome| &outcome.result) {
        Some(qrt_core::ExecutionResult::Expectation { expectation }) => {
            let (lower, upper, confidence) = expectation
                .interval
                .map(|interval| {
                    (
                        Some(interval.lower),
                        Some(interval.upper),
                        Some(interval.confidence),
                    )
                })
                .unwrap_or((None, None, None));
            let observed_half = match (lower, upper) {
                (Some(lower), Some(upper)) => Some((upper - lower) / 2.0),
                _ => None,
            };
            (
                input.plan.and_then(|plan| {
                    plan.alternatives
                        .iter()
                        .find(|candidate| candidate.backend == plan.backend)
                        .and_then(|candidate| candidate.quality.as_ref())
                        .and_then(|quality| quality.upper_abs_error)
                }),
                observed_half,
                lower,
                upper,
                confidence,
                expectation
                    .stop_reason
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
                "unknown".to_string(),
                expectation.assumptions.clone(),
                expectation.exact,
            )
        }
        Some(_) => (
            None,
            None,
            None,
            None,
            None,
            job.state.as_str().to_string(),
            "not_applicable_counts".to_string(),
            "Counts execution; no expectation interval applies.".to_string(),
            false,
        ),
        None => (
            None,
            None,
            None,
            None,
            None,
            job.state.as_str().to_string(),
            "unknown".to_string(),
            "No result is available; quality is unknown, not perfect.".to_string(),
            false,
        ),
    };
    let quality = QeaQuality {
        target_half_width,
        observed_half_width,
        interval_lower,
        interval_upper,
        confidence,
        attainment,
        systematic_bias,
        assumptions,
        exact,
    };
    let mut model_versions = BTreeMap::new();
    if let Some(plan) = input.plan {
        model_versions.insert("router".to_string(), plan.router_version.clone());
        model_versions.insert(
            "policy_schema".to_string(),
            plan.policy_schema_version.to_string(),
        );
        model_versions.insert("runtime".to_string(), plan.runtime_version.clone());
        model_versions.insert(
            "compiler".to_string(),
            qrt_core::COMPILER_VERSION.to_string(),
        );
    }
    model_versions.insert(
        "cost_model".to_string(),
        crate::adaptive_cost::COST_MODEL_VERSION.to_string(),
    );
    if let Some(attempt) = input.attempt {
        model_versions.insert("provider".to_string(), attempt.provider.clone());
        model_versions.insert("provider_transport".to_string(), attempt.transport.clone());
    }
    let provenance = QeaProvenance {
        source: evidence,
        model_versions,
        plan_revision: None,
        parent_id: None,
        child_ordinal: None,
        contains_circuit_data: false,
        contains_secrets: false,
        external_id_sha256: input
            .attempt
            .and_then(|attempt| attempt.external_id.as_ref())
            .map(|external| sha256_hex(external.as_bytes())),
        provider: input.attempt.map(|attempt| attempt.provider.clone()),
        device: input.attempt.map(|attempt| attempt.device.clone()),
        transport: input.attempt.map(|attempt| attempt.transport.clone()),
        workload_family: None,
        circuit_qubits: None,
        circuit_gates: None,
        completed_shots: job
            .result
            .as_ref()
            .map(|outcome| outcome.provenance.completed_shots)
            .filter(|shots| *shots > 0),
    };
    let failures = job
        .error
        .as_ref()
        .map(|error| vec![format!("{}: {}", error.code, error.message)])
        .unwrap_or_default();
    let notes = vec![
        "Default QEA omits circuit contents, credentials, provider receipt payloads and raw external ids."
            .to_string(),
        "Predicted stage times are plan/model estimates; rejected-alternative metrics are counterfactual estimates and are never observations."
            .to_string(),
    ];
    QeaRecord {
        schema_version: QEA_SCHEMA_VERSION,
        protocol_version: QEA_PROTOCOL_VERSION.to_string(),
        record_id: String::new(),
        record_hash: String::new(),
        job_id: job.id.as_str().to_string(),
        parent_id: None,
        tenant_id: input.tenant.to_string(),
        child_ordinal: None,
        plan_revision: None,
        plan_hash: job.plan_hash.clone(),
        request_fingerprint: job.request_fingerprint.clone(),
        input_hash: job.input_hash.clone(),
        created_unix: job.created_unix,
        state: job.state.as_str().to_string(),
        evidence,
        decision,
        timeline,
        stages,
        money,
        quality,
        provenance,
        failures,
        unresolved_usage: unknown_usage,
        notes,
    }
    .seal()
}

/// Build per-child QEA records for a whole-shot split execution. Each child is a
/// separate execution observation; no child is aggregated into another record.
pub fn build_split_child_qea(
    execution: &crate::split::SplitExecution,
    tenant: &str,
    now_unix: u64,
) -> Result<Vec<QeaRecord>> {
    if tenant.is_empty() || tenant.len() > 128 || tenant.chars().any(char::is_control) {
        return Err(RuntimeError::invalid("QEA tenant id is invalid"));
    }
    let mut records = Vec::with_capacity(execution.children.len());
    for child in &execution.children {
        let parent = &execution.plan;
        let observed_shots = child.observed_shots;
        let outcome = &child.outcome;
        let observed_seconds: Option<f64> = None;
        let _ = now_unix;
        let alternatives = parent
            .children
            .iter()
            .filter(|candidate| candidate.child_id != child.child.child_id)
            .map(|_candidate| QeaAlternative {
                backend: parent.identity.target.backend_id.clone(),
                method: None,
                eligible: true,
                rejection_reason: Some("independent_sibling_not_alternative".to_string()),
                predicted_cost_microusd: None,
                predicted_seconds: None,
                upper_abs_error: None,
                evidence: QeaEvidenceSource::CounterfactualEstimate,
            })
            .collect();
        let target = parent.identity.target.clone();
        let evidence = if target.evidence_class.contains("fixture") {
            QeaEvidenceSource::InterceptedProvider
        } else {
            QeaEvidenceSource::ActualLocal
        };
        let record = QeaRecord {
            schema_version: QEA_SCHEMA_VERSION,
            protocol_version: QEA_PROTOCOL_VERSION.to_string(),
            record_id: String::new(),
            record_hash: String::new(),
            job_id: child.child.attempt_id.clone(),
            parent_id: Some(parent.parent_id.clone()),
            tenant_id: tenant.to_string(),
            child_ordinal: Some(child.child.ordinal),
            plan_revision: Some(parent.revision),
            plan_hash: Some(execution.plan_hash.clone()),
            request_fingerprint: parent.identity.semantic_request_hash.clone(),
            input_hash: parent.identity.circuit_hash.clone(),
            created_unix: parent.created_unix,
            state: if matches!(
                outcome.provenance.termination,
                qrt_core::TerminationReason::Completed | qrt_core::TerminationReason::Partial
            ) {
                "succeeded".to_string()
            } else {
                "failed".to_string()
            },
            evidence,
            decision: QeaDecision {
                chosen_backend: child.selected_backend.clone(),
                chosen_method: Some(execution.plan.identity.target.noise_semantics.clone()),
                rationale: format!(
                    "whole-shot child {} of {} selected by the split planner for independent execution",
                    child.child.ordinal,
                    parent.children.len()
                ),
                rejected_alternatives: alternatives,
                decision_trace: vec![
                    format!("parent revision {}", parent.revision),
                    format!("child seed {}", child.child.seed),
                    format!("child reserved shots {}", child.child.shots),
                ],
                evidence,
            },
            timeline: vec![QeaTimelineEvent {
                seq: 1,
                at_unix: parent.created_unix,
                state: "planned".to_string(),
                reason: "split_child_planned".to_string(),
                detail_redacted: false,
            }],
            stages: vec![
                QeaStage {
                    stage: "run".to_string(),
                    predicted_seconds: None,
                    observed_seconds,
                    evidence,
                    note: "Observed child runtime is not separately instrumented in this split record; the field stays unknown rather than fabricated."
                        .to_string(),
                },
                QeaStage {
                    stage: "total".to_string(),
                    predicted_seconds: None,
                    observed_seconds,
                    evidence,
                    note: "Child total time is not separately instrumented.".to_string(),
                },
            ],
            money: QeaMoney {
                currency: "micro-USD".to_string(),
                reserved_microusd: 0,
                estimated_microusd: Some(0),
                actual_microusd: outcome.provenance.actual_cost_microusd,
                unknown_usage: outcome.provenance.actual_cost_microusd.is_none()
                    && matches!(evidence, QeaEvidenceSource::InterceptedProvider),
                note: "Split children are local whole-circuit executions; provider money is unknown unless reported."
                    .to_string(),
            },
            quality: QeaQuality {
                target_half_width: None,
                observed_half_width: None,
                interval_lower: None,
                interval_upper: None,
                confidence: None,
                attainment: format!("completed_shots={observed_shots}"),
                systematic_bias: "unknown".to_string(),
                assumptions: "Whole-shot child; pooled result validity is assessed by the parent aggregation contract."
                    .to_string(),
                exact: false,
            },
            provenance: QeaProvenance {
                source: evidence,
                model_versions: BTreeMap::from([
                    (
                        "split_planner".to_string(),
                        crate::split::SPLIT_PARENT_VERSION.to_string(),
                    ),
                    (
                        "cost_model".to_string(),
                        crate::adaptive_cost::COST_MODEL_VERSION.to_string(),
                    ),
                ]),
                plan_revision: Some(parent.revision),
                parent_id: Some(parent.parent_id.clone()),
                child_ordinal: Some(child.child.ordinal),
                contains_circuit_data: false,
                contains_secrets: false,
                external_id_sha256: None,
                provider: None,
                device: target.device_id.clone(),
                transport: Some(target.noise_semantics.clone()),
                workload_family: None,
                circuit_qubits: None,
                circuit_gates: None,
                completed_shots: Some(observed_shots).filter(|shots| *shots > 0),
            },
            failures: Vec::new(),
            unresolved_usage: false,
            notes: vec![
                "Per-child QEA is deliberately separate from the parent aggregate.".to_string(),
            ],
        }
        .seal()?;
        records.push(record);
    }
    Ok(records)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaMoneyReconciliation {
    pub reserved_matches_job: bool,
    pub actual_matches_ledger: bool,
    pub unknown_is_explicit: bool,
    pub issues: Vec<String>,
}

impl QeaMoneyReconciliation {
    pub fn consistent(&self) -> bool {
        self.reserved_matches_job && self.actual_matches_ledger && self.unknown_is_explicit
    }
}

pub fn reconcile_money(
    record: &QeaRecord,
    job: &JobRecord,
    budget: Option<&ProviderBudgetEntry>,
) -> QeaMoneyReconciliation {
    let mut issues = Vec::new();
    let expected_reserved = job
        .reserved_cost_microusd
        .max(budget.map(|entry| entry.reserved_microusd).unwrap_or(0));
    let reserved_matches_job = record.money.reserved_microusd == expected_reserved;
    if !reserved_matches_job {
        issues.push(format!(
            "reserved amount {} does not match job/ledger {}",
            record.money.reserved_microusd, expected_reserved
        ));
    }
    let ledger_actual = budget
        .and_then(|entry| entry.actual_microusd)
        .or(job.actual_cost_microusd);
    let actual_matches_ledger = record.money.actual_microusd == ledger_actual;
    if !actual_matches_ledger {
        issues.push(format!(
            "actual amount {:?} does not match job/ledger {:?}",
            record.money.actual_microusd, ledger_actual
        ));
    }
    let unknown_is_explicit = record.money.actual_microusd.is_some() || record.money.unknown_usage;
    if !unknown_is_explicit {
        issues.push("missing actual usage is not marked unknown".to_string());
    }
    QeaMoneyReconciliation {
        reserved_matches_job,
        actual_matches_ledger,
        unknown_is_explicit,
        issues,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QeaReplay {
    pub record_id: String,
    pub hash_matches: bool,
    pub money_consistent: bool,
    pub stages_consistent: bool,
    pub observed_stage_seconds: u64,
    pub issues: Vec<String>,
}

pub fn replay(record: &QeaRecord) -> QeaReplay {
    let mut issues = Vec::new();
    let hash_matches = record.verify().is_ok();
    if !hash_matches {
        issues.push("record hash does not match its content".to_string());
    }
    let mut observed_milli = 0u64;
    let mut stages_consistent = true;
    for stage in &record.stages {
        if let Some(seconds) = stage.observed_seconds {
            if !seconds.is_finite() || seconds < 0.0 {
                stages_consistent = false;
                issues.push(format!(
                    "stage {} has an invalid observed time",
                    stage.stage
                ));
            } else {
                observed_milli = observed_milli.saturating_add((seconds * 1000.0).round() as u64);
            }
        }
    }
    let mut money_consistent = true;
    if let (Some(estimated), Some(actual)) = (
        record.money.estimated_microusd,
        record.money.actual_microusd,
    ) {
        if estimated > 0 && actual > estimated.saturating_mul(10).saturating_add(1_000_000) {
            money_consistent = false;
            issues.push("actual cost exceeds ten times the estimate plus a 1 USD tolerance; investigate the ledger"
                .to_string());
        }
    }
    QeaReplay {
        record_id: record.record_id.clone(),
        hash_matches,
        money_consistent,
        stages_consistent,
        observed_stage_seconds: observed_milli,
        issues,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationStoreConfig {
    pub retention_opt_in: bool,
    pub export_opt_in: bool,
    pub max_records_per_tenant: usize,
    pub max_tenants: usize,
    pub max_age_seconds: Option<u64>,
}

impl Default for ObservationStoreConfig {
    fn default() -> Self {
        Self {
            retention_opt_in: false,
            export_opt_in: false,
            max_records_per_tenant: 256,
            max_tenants: 64,
            max_age_seconds: Some(30 * 24 * 60 * 60),
        }
    }
}

impl ObservationStoreConfig {
    fn validate(&self) -> Result<()> {
        if self.max_records_per_tenant == 0 || self.max_records_per_tenant > 1_000_000 {
            return Err(RuntimeError::invalid(
                "observation store record bound is outside a safe range",
            ));
        }
        if self.max_tenants == 0 || self.max_tenants > 10_000 {
            return Err(RuntimeError::invalid(
                "observation store tenant bound is outside a safe range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertOutcome {
    Retained,
    NotRetained,
}

#[derive(Debug, Clone, Default)]
pub struct QeaObservationStore {
    config: ObservationStoreConfig,
    tenants: BTreeMap<String, VecDeque<QeaRecord>>,
}

impl QeaObservationStore {
    pub fn new(config: ObservationStoreConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            tenants: BTreeMap::new(),
        })
    }

    pub fn config(&self) -> &ObservationStoreConfig {
        &self.config
    }

    fn prune_tenant(
        records: &mut VecDeque<QeaRecord>,
        max_age_seconds: Option<u64>,
        max_records: usize,
        now_unix: u64,
    ) {
        if let Some(max_age) = max_age_seconds {
            while let Some(front) = records.front() {
                if now_unix.saturating_sub(front.created_unix) > max_age {
                    records.pop_front();
                } else {
                    break;
                }
            }
        }
        while records.len() > max_records {
            records.pop_front();
        }
    }

    pub fn insert(&mut self, record: QeaRecord, now_unix: u64) -> Result<InsertOutcome> {
        record.verify()?;
        if !self.config.retention_opt_in {
            return Ok(InsertOutcome::NotRetained);
        }
        if !self.tenants.contains_key(&record.tenant_id)
            && self.tenants.len() >= self.config.max_tenants
        {
            return Err(RuntimeError::budget(
                "observation store tenant bound is exhausted",
            ));
        }
        let max_age = self.config.max_age_seconds;
        let max_records = self.config.max_records_per_tenant;
        let tenant = self.tenants.entry(record.tenant_id.clone()).or_default();
        Self::prune_tenant(tenant, max_age, max_records, now_unix);
        tenant.push_back(record);
        Self::prune_tenant(tenant, max_age, max_records, now_unix);
        Ok(InsertOutcome::Retained)
    }

    pub fn get(&self, tenant: &str, record_id: &str) -> Result<QeaRecord> {
        if !self.config.retention_opt_in {
            return Err(
                RuntimeError::unsupported("QEA observation retention is not enabled")
                    .with_detail("code", "RETENTION_DISABLED"),
            );
        }
        let records = self
            .tenants
            .get(tenant)
            .ok_or_else(|| RuntimeError::storage("no QEA observations for this tenant"))?;
        records
            .iter()
            .find(|record| record.record_id == record_id || record.job_id == record_id)
            .cloned()
            .ok_or_else(|| RuntimeError::storage("QEA observation is not retained"))
    }

    pub fn list(&self, tenant: &str, limit: usize) -> Result<Vec<QeaRecord>> {
        if !self.config.retention_opt_in {
            return Err(
                RuntimeError::unsupported("QEA observation retention is not enabled")
                    .with_detail("code", "RETENTION_DISABLED"),
            );
        }
        Ok(self
            .tenants
            .get(tenant)
            .map(|records| {
                records
                    .iter()
                    .rev()
                    .take(limit.min(self.config.max_records_per_tenant))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn export(&self, tenant: &str) -> Result<String> {
        if !self.config.export_opt_in {
            return Err(
                RuntimeError::unsupported("QEA observation export is not enabled")
                    .with_detail("code", "EXPORT_DISABLED"),
            );
        }
        let records = self.list(tenant, self.config.max_records_per_tenant)?;
        Ok(serde_json::to_string_pretty(&records)?)
    }

    pub fn replay(&self, tenant: &str, record_id: &str) -> Result<QeaReplay> {
        let record = self.get(tenant, record_id)?;
        Ok(replay(&record))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QeaDriftStatus {
    NotChecked,
    Stable,
    Suspected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProvenance {
    pub model_version: String,
    pub calibration_epoch: String,
    pub source: QeaEvidenceSource,
    pub calibration_split: DatasetSplit,
    pub trained_families: BTreeSet<String>,
    pub fitted_unix: u64,
    pub max_age_seconds: u64,
    pub drift_status: QeaDriftStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelGate {
    pub allowed: bool,
    pub fallback: bool,
    pub reason: String,
}

impl ModelProvenance {
    pub fn validate_for_inference(&self, now_unix: u64, workload_family: &str) -> ModelGate {
        if self.calibration_split == DatasetSplit::Holdout {
            return ModelGate {
                allowed: false,
                fallback: true,
                reason:
                    "model calibration used the holdout split; final-holdout calibration is refused"
                        .to_string(),
            };
        }
        if self.drift_status != QeaDriftStatus::Stable {
            return ModelGate {
                allowed: false,
                fallback: true,
                reason: format!(
                    "model drift status is {:?}; a stable drift check is required before inference",
                    self.drift_status
                ),
            };
        }
        if matches!(
            self.source,
            QeaEvidenceSource::SyntheticReplay
                | QeaEvidenceSource::InterceptedProvider
                | QeaEvidenceSource::CounterfactualEstimate
                | QeaEvidenceSource::Unknown
        ) {
            return ModelGate {
                allowed: false,
                fallback: true,
                reason: format!(
                    "model provenance '{}' is not actual local evidence; inference falls back conservatively",
                    self.source.as_str()
                ),
            };
        }
        if now_unix < self.fitted_unix
            || now_unix.saturating_sub(self.fitted_unix) > self.max_age_seconds
        {
            return ModelGate {
                allowed: false,
                fallback: true,
                reason: "model calibration is stale or clock-skewed; conservative fallback applies"
                    .to_string(),
            };
        }
        if !self.trained_families.contains(workload_family) {
            return ModelGate {
                allowed: false,
                fallback: true,
                reason: format!(
                    "workload family '{workload_family}' was not observed in calibration; out-of-distribution fallback applies"
                ),
            };
        }
        ModelGate {
            allowed: true,
            fallback: false,
            reason: "model provenance, calibration age and workload family are in scope"
                .to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingSetClassification {
    pub actual_local: usize,
    pub intercepted_provider: usize,
    pub synthetic_or_replay: usize,
    pub production_eligible: bool,
    pub note: String,
}

/// Classify evidence used for model fitting. Synthetic/replay evidence is never
/// silently accepted as production training evidence.
pub fn classify_training_sources(
    sources: &[QeaEvidenceSource],
    allow_synthetic_for_research: bool,
) -> Result<TrainingSetClassification> {
    let mut actual = 0;
    let mut intercepted = 0;
    let mut synthetic = 0;
    for source in sources {
        match source {
            QeaEvidenceSource::ActualLocal => actual += 1,
            QeaEvidenceSource::InterceptedProvider => intercepted += 1,
            QeaEvidenceSource::SyntheticReplay => synthetic += 1,
            QeaEvidenceSource::CounterfactualEstimate | QeaEvidenceSource::Unknown => {
                return Err(RuntimeError::invalid(
                    "counterfactual/unknown evidence cannot be used as training data",
                ))
            }
            QeaEvidenceSource::ProviderLiveObservation => intercepted += 1,
        }
    }
    if synthetic > 0 && !allow_synthetic_for_research {
        return Err(RuntimeError::unsupported(
            "synthetic/replay evidence requires explicit research-only separation",
        )
        .with_detail("code", "SYNTHETIC_TRAINING_REFUSED"));
    }
    Ok(TrainingSetClassification {
        actual_local: actual,
        intercepted_provider: intercepted,
        synthetic_or_replay: synthetic,
        production_eligible: synthetic == 0,
        note: if synthetic > 0 {
            "Synthetic/replay rows are research-only and must not be mixed into production model calibration."
                .to_string()
        } else {
            "All rows are actual local or labelled provider observations.".to_string()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Circuit, Gate, JobId};

    fn bell() -> Circuit {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        circuit
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qrt-qea-{tag}-{}-{}",
            std::process::id(),
            JobId::generate()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_job(
        runtime: &crate::runtime::QrtRuntime,
        prepared: &crate::runtime::PreparedJob,
    ) -> JobId {
        runtime.record_job(prepared).unwrap()
    }

    #[test]
    fn qea_reconciles_with_job_and_budget_ledger() {
        use crate::request::{DesiredResult, ExecutionRequest};
        let dir = temp_dir("ledger");
        let store_path = dir.join("jobs.sqlite");
        let runtime =
            crate::runtime::QrtRuntime::with_store(qrt_core::Limits::default(), &store_path)
                .unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 32 });
        request.seed = Some(11);
        let prepared = runtime.prepare_job(&bell(), &request).unwrap();
        let id = make_job(&runtime, &prepared);
        runtime.enqueue_job(&id).unwrap();
        let report = runtime
            .execute_recorded(&prepared, &id, qrt_core::CancelToken::new())
            .unwrap();
        assert!(report.outcome.validate().is_ok());
        let record = runtime.get_job(id.as_str()).unwrap();
        let plan = runtime
            .job_plan_snapshot(id.as_str())
            .unwrap()
            .expect("stored plan snapshot");
        let qea = build_qea(QeaInput {
            job: &record,
            tenant: "tenant-a",
            plan: Some(&plan),
            budget: None,
            attempt: None,
        })
        .unwrap();
        qea.verify().unwrap();
        let reconciliation = reconcile_money(&qea, &record, None);
        assert!(reconciliation.consistent(), "{reconciliation:?}");
        let budget = ProviderBudgetEntry {
            job_id: id.as_str().to_string(),
            reserved_microusd: record.reserved_cost_microusd.saturating_add(5),
            actual_microusd: Some(3),
            state: "settled".to_string(),
            updated_unix: record.updated_unix,
            source: "test_ledger".to_string(),
        };
        let with_budget = build_qea(QeaInput {
            job: &record,
            tenant: "tenant-a",
            plan: Some(&plan),
            budget: Some(&budget),
            attempt: None,
        })
        .unwrap();
        assert_eq!(
            with_budget.money.reserved_microusd,
            record.reserved_cost_microusd.saturating_add(5)
        );
        assert_eq!(with_budget.money.actual_microusd, Some(3));
        assert!(
            reconcile_money(&with_budget, &record, Some(&budget)).consistent(),
            "provider budget reconciliation failed"
        );
        assert_eq!(qea.evidence, QeaEvidenceSource::ActualLocal);
        assert!(!qea.provenance.contains_circuit_data);
        assert!(!qea.provenance.contains_secrets);
        let replay = replay(&qea);
        assert!(replay.hash_matches);
        assert!(replay.money_consistent);
        assert_eq!(qea.record_id, qea.record_hash);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_and_partial_are_preserved_not_zeroed() {
        let dir = temp_dir("unknown");
        let store_path = dir.join("jobs.sqlite");
        let runtime =
            crate::runtime::QrtRuntime::with_store(qrt_core::Limits::default(), &store_path)
                .unwrap();
        use crate::request::{DesiredResult, ExecutionRequest};
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 8 });
        request.seed = Some(2);
        let prepared = runtime.prepare_job(&bell(), &request).unwrap();
        let id = make_job(&runtime, &prepared);
        let record = runtime.get_job(id.as_str()).unwrap();
        let qea = build_qea(QeaInput {
            job: &record,
            tenant: "tenant-a",
            plan: None,
            budget: None,
            attempt: None,
        })
        .unwrap();
        assert!(qea.money.actual_microusd.is_none());
        assert!(qea.money.unknown_usage);
        assert_ne!(qea.quality.attainment, "unknown");
        assert!(qea.quality.assumptions.contains("No result"));
        assert_eq!(qea.decision.rejected_alternatives.len(), 0);
        assert!(qea.decision.rationale.contains("unavailable"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn retention_export_replay_and_cross_tenant_are_bounded() {
        use crate::request::{DesiredResult, ExecutionRequest};
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 4 });
        request.seed = Some(3);
        let dir = temp_dir("store");
        let store_path = dir.join("jobs.sqlite");
        let durable =
            crate::runtime::QrtRuntime::with_store(qrt_core::Limits::default(), &store_path)
                .unwrap();
        let prepared = durable.prepare_job(&bell(), &request).unwrap();
        let id = make_job(&durable, &prepared);
        let job_record = durable.get_job(id.as_str()).unwrap();
        let plan = durable.job_plan_snapshot(id.as_str()).unwrap().unwrap();
        let qea = build_qea(QeaInput {
            job: &job_record,
            tenant: "tenant-a",
            plan: Some(&plan),
            budget: None,
            attempt: None,
        })
        .unwrap();
        let mut disabled = QeaObservationStore::new(ObservationStoreConfig::default()).unwrap();
        assert_eq!(
            disabled.insert(qea.clone(), 1_000).unwrap(),
            InsertOutcome::NotRetained
        );
        assert!(disabled.get("tenant-a", &qea.record_id).is_err());
        assert!(disabled.export("tenant-a").is_err());
        let mut enabled = QeaObservationStore::new(ObservationStoreConfig {
            retention_opt_in: true,
            export_opt_in: true,
            max_records_per_tenant: 2,
            max_tenants: 2,
            max_age_seconds: Some(86_400),
        })
        .unwrap();
        assert_eq!(
            enabled.insert(qea.clone(), 1_000).unwrap(),
            InsertOutcome::Retained
        );
        assert!(enabled.get("tenant-b", &qea.record_id).is_err());
        let exported = enabled.export("tenant-a").unwrap();
        assert!(exported.contains(&qea.record_id));
        assert!(
            enabled
                .replay("tenant-a", &qea.record_id)
                .unwrap()
                .hash_matches
        );
        let mut other = qea.clone();
        other.job_id = "job-other".to_string();
        other.tenant_id = "tenant-a".to_string();
        other = other.seal().unwrap();
        enabled.insert(other, 1_001).unwrap();
        let mut third = qea.clone();
        third.job_id = "job-third".to_string();
        third = third.seal().unwrap();
        enabled.insert(third, 1_002).unwrap();
        assert_eq!(enabled.list("tenant-a", 10).unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn intercepted_provider_and_counterfactual_labels_are_distinct() {
        use crate::admission::{ProviderAttemptRecord, PROVIDER_ATTEMPT_SCHEMA_VERSION};
        use crate::request::{DesiredResult, ExecutionRequest};
        let dir = temp_dir("provider");
        let store_path = dir.join("jobs.sqlite");
        let runtime =
            crate::runtime::QrtRuntime::with_store(qrt_core::Limits::default(), &store_path)
                .unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 8 });
        request.seed = Some(9);
        let prepared = runtime.prepare_job(&bell(), &request).unwrap();
        let id = make_job(&runtime, &prepared);
        let job = runtime.get_job(id.as_str()).unwrap();
        let plan = runtime.job_plan_snapshot(id.as_str()).unwrap().unwrap();
        let local = build_qea(QeaInput {
            job: &job,
            tenant: "tenant-a",
            plan: Some(&plan),
            budget: None,
            attempt: None,
        })
        .unwrap();
        assert_eq!(local.evidence, QeaEvidenceSource::ActualLocal);
        let attempt = ProviderAttemptRecord {
            schema_version: PROVIDER_ATTEMPT_SCHEMA_VERSION,
            job_id: job.id.as_str().to_string(),
            attempt_id: "att-qea-provider".to_string(),
            provider: "ibm-quantum".to_string(),
            device: "ibm-fixture".to_string(),
            config_path: "provider.json".to_string(),
            fixture_path: "fixture.json".to_string(),
            state_dir: "state".to_string(),
            credential_env: "IBM_QUANTUM_TOKEN".to_string(),
            shots: 8,
            seed: 9,
            request_fingerprint: job.request_fingerprint.clone(),
            plan_hash: job.plan_hash.clone().unwrap_or_default(),
            canonical_circuit: serde_json::json!({"secret_like": "not-a-real-circuit"}),
            external_id: Some("provider-external-id".to_string()),
            transport: "intercepted_offline".to_string(),
        };
        let intercepted = build_qea(QeaInput {
            job: &job,
            tenant: "tenant-a",
            plan: Some(&plan),
            budget: None,
            attempt: Some(&attempt),
        })
        .unwrap();
        assert_eq!(intercepted.evidence, QeaEvidenceSource::InterceptedProvider);
        assert!(intercepted
            .decision
            .rejected_alternatives
            .iter()
            .all(|alternative| alternative.evidence == QeaEvidenceSource::CounterfactualEstimate));
        assert!(intercepted.provenance.external_id_sha256.is_some());
        let serialized = serde_json::to_string(&intercepted).unwrap();
        assert!(!serialized.contains("provider-external-id"));
        assert!(!serialized.contains("not-a-real-circuit"));
        assert!(!serialized.contains("IBM_QUANTUM_TOKEN"));
        assert!(!serialized.contains("fixture.json"));
        assert!(!intercepted.provenance.contains_circuit_data);
        assert!(!intercepted.provenance.contains_secrets);
        let output = repo_root_for_test()
            .join("artifacts")
            .join("reports")
            .join("hr24_qea_labels.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &output,
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "qrt-research/hr24-qea-labels/1",
                "local_evidence": local.evidence,
                "intercepted_provider_evidence": intercepted.evidence,
                "counterfactual_alternative_evidence": QeaEvidenceSource::CounterfactualEstimate,
                "raw_external_id_present": serialized.contains("provider-external-id"),
                "raw_circuit_present": serialized.contains("not-a-real-circuit"),
                "credential_env_present": serialized.contains("IBM_QUANTUM_TOKEN"),
                "fixture_path_present": serialized.contains("fixture.json"),
            }))
            .unwrap(),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn repo_root_for_test() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    #[test]
    fn model_provenance_refuses_synthetic_stale_and_ood() {
        let mut families = BTreeSet::new();
        families.insert("bell".to_string());
        let model = ModelProvenance {
            model_version: "m1".to_string(),
            calibration_epoch: "e1".to_string(),
            source: QeaEvidenceSource::SyntheticReplay,
            calibration_split: DatasetSplit::Validation,
            trained_families: families.clone(),
            fitted_unix: 100,
            max_age_seconds: 1000,
            drift_status: QeaDriftStatus::Stable,
        };
        let gate = model.validate_for_inference(200, "bell");
        assert!(!gate.allowed);
        assert!(gate.fallback);
        let actual = ModelProvenance {
            source: QeaEvidenceSource::ActualLocal,
            ..model.clone()
        };
        assert!(actual.validate_for_inference(200, "bell").allowed);
        assert!(!actual.validate_for_inference(1200, "bell").allowed);
        assert!(!actual.validate_for_inference(200, "other").allowed);
        let holdout = ModelProvenance {
            calibration_split: DatasetSplit::Holdout,
            ..actual.clone()
        };
        assert!(!holdout.validate_for_inference(200, "bell").allowed);
        let unchecked = ModelProvenance {
            drift_status: QeaDriftStatus::NotChecked,
            ..actual.clone()
        };
        assert!(!unchecked.validate_for_inference(200, "bell").allowed);
        let suspected = ModelProvenance {
            drift_status: QeaDriftStatus::Suspected,
            ..actual.clone()
        };
        assert!(!suspected.validate_for_inference(200, "bell").allowed);
        let classification =
            classify_training_sources(&[QeaEvidenceSource::ActualLocal], false).unwrap();
        assert!(classification.production_eligible);
        assert!(classify_training_sources(&[QeaEvidenceSource::SyntheticReplay], false).is_err());
        let research =
            classify_training_sources(&[QeaEvidenceSource::SyntheticReplay], true).unwrap();
        assert!(!research.production_eligible);
        assert!(
            classify_training_sources(&[QeaEvidenceSource::CounterfactualEstimate], true).is_err()
        );
    }
}
