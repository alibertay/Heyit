//! Versioned execution graph shared by every allocation mode.
//!
//! The graph is the common immutable parent authority: planning is pure, all
//! children reference a concrete target identity plus a compiled circuit hash,
//! and execution dispatches the bound child plan through the same runtime
//! planner/admission/execution path. Legacy `run_split` remains a wrapper.
//!
//! Scope: local engines and explicitly configured offline/intercepted provider
//! snapshots. No graph plan creates a job, reservation, network call or spend.
#![allow(clippy::too_many_arguments)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use qrt_core::{
    hash_bytes, hash_circuit, CancelToken, Circuit, Counts, ExecutionOutcome, ExecutionResult,
    Limits, Result, RuntimeError,
};

use crate::aggregation::{
    analyze_mixture, estimate_weighted_observable, pool_equivalent_counts, semantic_request_hash,
    AggregationPurpose, BiasStatus, CountStratum, MitigationStatus, MixtureEstimate,
    OutcomeObservable, PooledCounts, ResultIdentity, StratifiedEstimate, StratifiedEstimateRequest,
    TargetIdentity,
};
use crate::allocation::{
    solve_allocation, AllocationBackend, AllocationObjective, AllocationRequest, AllocationSolution,
};
use crate::capabilities::{BackendCapabilities, BackendMethod};
use crate::compiler::Compiled;
use crate::planner::{ExecutionPlan, Planner};
use crate::request::{
    AllocationPolicy, BackendSelection, DesiredResult, ExecutionRequest, GraphOptions,
    HybridStageSpec,
};
use crate::runtime::QrtRuntime;

pub const GRAPH_SCHEMA_VERSION: u32 = 1;
pub const GRAPH_VERSION: &str = "execution-graph/1";
pub const GRAPH_AGGREGATION_VERSION: u32 = 1;

/// Full target identity. `resource_key` deliberately excludes the method so two
/// methods on one physical device are not counted as distinct devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphTarget {
    pub provider: String,
    pub device: String,
    pub region: String,
    pub engine: String,
    pub method: String,
    pub backend_id: String,
    pub result_semantics: String,
    pub noise_semantics: String,
    pub calibration_epoch: Option<String>,
    pub evidence_class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixture_path: Option<String>,
}

impl GraphTarget {
    pub fn from_capabilities(caps: &BackendCapabilities, method: BackendMethod) -> Self {
        let provider = caps.vendor.clone().unwrap_or_else(|| "local".to_string());
        let device = caps.device_id.clone().unwrap_or_else(|| caps.id.clone());
        let noise = match method {
            BackendMethod::AerNoise => "noisy_simulation".to_string(),
            BackendMethod::AerMps => "approximate_simulation".to_string(),
            BackendMethod::ProviderStateVector => "provider_simulation".to_string(),
            BackendMethod::MockStateVector => "mock_fixture".to_string(),
            _ => "ideal_simulation".to_string(),
        };
        Self {
            provider,
            device,
            region: caps.region.clone().unwrap_or_else(|| "local".to_string()),
            engine: caps.id.clone(),
            method: method.as_str().to_string(),
            backend_id: caps.id.clone(),
            result_semantics: "counts/z-basis".to_string(),
            noise_semantics: format!("{noise}:{}", method.as_str()),
            calibration_epoch: caps.calibration.epoch.clone(),
            evidence_class: caps.evidence_class.as_str().to_string(),
            sdk_version: None,
            snapshot_source: Some(caps.snapshot_source.clone()),
            expires_unix: Some(caps.snapshot_unix.saturating_add(caps.snapshot_ttl_seconds)),
            fixture_path: None,
        }
    }

    /// Physical resource identity excludes engine/method so two methods on one
    /// device can never be counted as distinct devices.
    pub fn resource_key(&self) -> String {
        format!("{}|{}|{}", self.provider, self.device, self.region)
    }

    pub fn identity_key(&self) -> String {
        format!("{}|{}|{}", self.resource_key(), self.engine, self.method)
    }

    pub fn is_ideal_equivalent(&self) -> bool {
        self.noise_semantics.starts_with("ideal_simulation")
            && self.result_semantics == "counts/z-basis"
    }

    pub fn as_target_identity(&self) -> TargetIdentity {
        TargetIdentity {
            backend_id: self.backend_id.clone(),
            device_id: Some(self.device.clone()),
            result_semantics: self.result_semantics.clone(),
            noise_semantics: self.noise_semantics.clone(),
            calibration_epoch: self.calibration_epoch.clone(),
            evidence_class: self.evidence_class.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeRole {
    Primary,
    Split,
    Stratum,
    Validation,
    Pilot,
    Production,
    Stage,
    Checkpoint,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNode {
    pub node_id: String,
    pub ordinal: usize,
    pub role: GraphNodeRole,
    pub stage: String,
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<GraphTarget>,
    pub shots: u64,
    pub seed: u64,
    pub attempt_id: String,
    pub compiled_hash: String,
    pub bindings: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_of: Option<String>,
    pub replayable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logical_to_physical: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physical_to_logical: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compile_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_microusd: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphAggregationPlan {
    EquivalentPool {
        target: TargetIdentity,
    },
    ExplicitMixture {
        fixed_weights: BTreeMap<String, f64>,
    },
    SeparateValidation {
        tolerance: f64,
        confidence: f64,
        parity_qubits: Vec<usize>,
    },
    AdaptiveParity {
        epsilon: f64,
        confidence: f64,
        parity_qubits: Vec<usize>,
        pilot_shots: u64,
        max_shots: u64,
        max_batches: usize,
    },
    TypedWorkflow {
        stages: Vec<usize>,
    },
    OrderedFailover {
        primary: String,
        alternatives: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionGraph {
    pub schema_version: u32,
    pub graph_version: String,
    pub graph_id: String,
    pub plan_revision: u32,
    pub mode: AllocationPolicy,
    pub requested_shots: u64,
    pub reserved_shots: u64,
    pub parent_seed: u64,
    pub circuit_hash: String,
    pub bound_circuit_hash: String,
    pub request_fingerprint: String,
    pub policy_hash: String,
    pub snapshot_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_target: Option<TargetIdentity>,
    pub nodes: Vec<GraphNode>,
    pub aggregation: GraphAggregationPlan,
    pub min_distinct_targets: usize,
    pub max_distinct_targets: usize,
    pub decision_trace: Vec<String>,
    pub created_unix: u64,
    pub expires_unix: u64,
    pub planner_version: String,
    pub assumptions: Vec<String>,
}

impl ExecutionGraph {
    pub fn hash(&self) -> Result<String> {
        self.validate()?;
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != GRAPH_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported execution graph schema version",
            ));
        }
        if self.graph_version != GRAPH_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported execution graph version",
            ));
        }
        if self.graph_id.is_empty() || self.graph_id.len() > 128 {
            return Err(RuntimeError::invalid("execution graph id is invalid"));
        }
        for (label, value) in [
            ("circuit", &self.circuit_hash),
            ("bound circuit", &self.bound_circuit_hash),
        ] {
            if value.len() != 64 || !value.chars().all(|character| character.is_ascii_hexdigit()) {
                return Err(RuntimeError::invalid(format!(
                    "execution graph {label} hash is invalid"
                )));
            }
        }
        if self.nodes.is_empty() || self.nodes.len() > 4096 {
            return Err(RuntimeError::invalid(
                "execution graph node count is outside a safe range",
            ));
        }
        let mut ids = BTreeSet::new();
        let mut seeds = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        let mut shot_total = 0u64;
        for (ordinal, node) in self.nodes.iter().enumerate() {
            if node.ordinal != ordinal {
                return Err(RuntimeError::invalid(
                    "graph node ordinal does not match its position",
                ));
            }
            if !ids.insert(node.node_id.clone()) {
                return Err(RuntimeError::invalid("duplicate graph node id")
                    .with_detail("code", "DUPLICATE_CHILD"));
            }
            if !attempts.insert(node.attempt_id.clone()) {
                return Err(RuntimeError::invalid("duplicate graph attempt id")
                    .with_detail("code", "DUPLICATE_CHILD_ATTEMPT"));
            }
            if !seeds.insert(node.seed) {
                return Err(RuntimeError::invalid("duplicate graph seed stream")
                    .with_detail("code", "DUPLICATE_CHILD_SEED"));
            }
            for dep in &node.depends_on {
                if !ids.contains(dep) && !self.nodes.iter().any(|other| &other.node_id == dep) {
                    return Err(RuntimeError::invalid(format!(
                        "graph node {} depends on missing node {dep}",
                        node.node_id
                    )));
                }
            }
            match node.role {
                GraphNodeRole::Checkpoint => {
                    if node.target.is_some() || node.shots != 0 {
                        return Err(RuntimeError::invalid(
                            "classical checkpoint nodes cannot carry a target or shots",
                        ));
                    }
                }
                _ => {
                    if node.target.is_none() {
                        return Err(RuntimeError::invalid(format!(
                            "graph node {} is missing its target identity",
                            node.node_id
                        )));
                    }
                    if node.shots == 0 {
                        return Err(RuntimeError::invalid(
                            "quantum graph node shots must be positive",
                        ));
                    }
                    if node.compiled_hash.len() != 64
                        || !node
                            .compiled_hash
                            .chars()
                            .all(|character| character.is_ascii_hexdigit())
                    {
                        return Err(RuntimeError::invalid("graph node compiled hash is invalid"));
                    }
                    shot_total = shot_total.checked_add(node.shots).ok_or_else(|| {
                        RuntimeError::invalid("graph shot total overflows u64")
                            .with_detail("code", "SHOT_OVERFLOW")
                    })?;
                }
            }
        }
        if shot_total > self.reserved_shots {
            return Err(RuntimeError::invalid(
                "graph node shots exceed the parent reservation",
            ));
        }
        if matches!(
            self.aggregation,
            GraphAggregationPlan::EquivalentPool { .. }
                | GraphAggregationPlan::ExplicitMixture { .. }
                | GraphAggregationPlan::SeparateValidation { .. }
                | GraphAggregationPlan::OrderedFailover { .. }
                | GraphAggregationPlan::TypedWorkflow { .. }
        ) && shot_total != self.reserved_shots
        {
            return Err(RuntimeError::invalid(
                "graph node shot total does not match the reserved parent shots",
            )
            .with_detail("code", "SHOT_MATERIALIZATION_MISMATCH"));
        }
        if self.requested_shots == 0 {
            return Err(RuntimeError::invalid(
                "execution graph requested shots must be positive",
            ));
        }
        if self.plan_revision == 0 {
            return Err(RuntimeError::invalid(
                "execution graph revision must be positive",
            ));
        }
        self.validate_acyclic()?;
        Ok(())
    }

    fn validate_acyclic(&self) -> Result<()> {
        let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in &self.nodes {
            indegree.entry(node.node_id.as_str()).or_insert(0);
            for dep in &node.depends_on {
                *indegree.entry(node.node_id.as_str()).or_insert(0) += 1;
                children
                    .entry(dep.as_str())
                    .or_default()
                    .push(node.node_id.as_str());
            }
        }
        let mut ready: Vec<&str> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| *id)
            .collect();
        ready.sort_unstable();
        let mut visited = 0usize;
        while let Some(id) = ready.pop() {
            visited += 1;
            if let Some(next) = children.get(id) {
                for child in next {
                    if let Some(degree) = indegree.get_mut(*child) {
                        *degree -= 1;
                        if *degree == 0 {
                            ready.push(child);
                        }
                    }
                }
            }
        }
        if visited != self.nodes.len() {
            return Err(RuntimeError::invalid("execution graph contains a cycle"));
        }
        Ok(())
    }

    pub fn is_expired(&self, now_unix: u64) -> bool {
        now_unix > self.expires_unix
    }

    pub fn quantum_nodes(&self) -> impl Iterator<Item = &GraphNode> {
        self.nodes
            .iter()
            .filter(|node| node.role != GraphNodeRole::Checkpoint)
    }

    pub fn distinct_resource_keys(&self) -> BTreeSet<String> {
        self.quantum_nodes()
            .filter_map(|node| node.target.as_ref().map(GraphTarget::resource_key))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeResult {
    pub node_id: String,
    pub ordinal: usize,
    pub role: GraphNodeRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<GraphTarget>,
    pub attempt_id: String,
    pub seed: u64,
    pub shots_requested: u64,
    pub shots_observed: u64,
    pub status: String,
    pub started_unix_micros: u64,
    pub finished_unix_micros: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ExecutionOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<crate::quality::QualityEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_job_id: Option<String>,
}

impl GraphNodeResult {
    pub fn succeeded(&self) -> bool {
        self.status == "succeeded"
    }

    pub fn counts(&self) -> Option<&Counts> {
        match self.outcome.as_ref().map(|outcome| &outcome.result) {
            Some(ExecutionResult::Counts { counts }) => Some(counts),
            _ => None,
        }
    }

    pub fn interval_overlaps(&self, other: &Self) -> bool {
        self.started_unix_micros < other.finished_unix_micros
            && other.started_unix_micros < self.finished_unix_micros
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedundantValidationReport {
    pub schema_version: u32,
    pub tolerance: f64,
    pub confidence: f64,
    pub observable: String,
    pub comparisons: Vec<ValidationComparison>,
    pub agreement: bool,
    pub discrepancy: bool,
    pub separate_strata: bool,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationComparison {
    pub left: String,
    pub right: String,
    pub left_mean: f64,
    pub right_mean: f64,
    pub difference: f64,
    pub combined_half_width: f64,
    pub within_tolerance: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveGraphBatch {
    pub node_id: String,
    pub role: GraphNodeRole,
    pub shots: u64,
    pub included_in_inference: bool,
    pub mean_parity: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveGraphReport {
    pub schema_version: u32,
    pub observable: String,
    pub epsilon: f64,
    pub confidence: f64,
    pub pilot_shots: u64,
    pub production_shots: u64,
    pub total_shots: u64,
    pub value: f64,
    pub half_width: f64,
    pub lower: f64,
    pub upper: f64,
    pub target_met: bool,
    pub stop_reason: String,
    pub batches: Vec<AdaptiveGraphBatch>,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridStageReport {
    pub stage_id: usize,
    pub node_ids: Vec<String>,
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<BTreeMap<String, u64>>,
    pub shots: u64,
    pub barriers_satisfied: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridGraphReport {
    pub schema_version: u32,
    pub stages: Vec<HybridStageReport>,
    pub checkpoint_committed: bool,
    pub stages_pooled: bool,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailoverGraphReport {
    pub schema_version: u32,
    pub primary_node: String,
    pub primary_succeeded: bool,
    pub selected_node: Option<String>,
    pub attempted_nodes: Vec<String>,
    pub ambiguous_attempt: bool,
    pub alternatives_reserved: u64,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphOutcome {
    Single {
        outcome: Box<ExecutionOutcome>,
    },
    EquivalentCounts {
        pooled: Box<PooledCounts>,
    },
    ExplicitMixture {
        mixture: Box<MixtureEstimate>,
    },
    RedundantValidation {
        report: Box<RedundantValidationReport>,
    },
    Adaptive {
        report: Box<AdaptiveGraphReport>,
    },
    Hybrid {
        report: Box<HybridGraphReport>,
    },
    Failover {
        report: Box<FailoverGraphReport>,
    },
}

impl GraphOutcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Single { .. } => "single",
            Self::EquivalentCounts { .. } => "equivalent_counts",
            Self::ExplicitMixture { .. } => "explicit_mixture",
            Self::RedundantValidation { .. } => "redundant_validation",
            Self::Adaptive { .. } => "adaptive",
            Self::Hybrid { .. } => "hybrid",
            Self::Failover { .. } => "failover",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphQea {
    pub schema_version: u32,
    pub graph_id: String,
    pub graph_hash: String,
    pub mode: AllocationPolicy,
    pub requested_shots: u64,
    pub reserved_shots: u64,
    pub observed_shots: u64,
    pub distinct_targets: Vec<GraphTarget>,
    pub node_timeline: Vec<GraphNodeResult>,
    pub estimated_cost_microusd: Option<u64>,
    pub actual_cost_microusd: Option<u64>,
    pub decision_trace: Vec<String>,
    pub revision: u32,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphExecution {
    pub schema_version: u32,
    pub graph_version: String,
    pub graph: ExecutionGraph,
    pub graph_hash: String,
    pub plan_hash: String,
    pub plan_revision: u32,
    pub results: Vec<GraphNodeResult>,
    pub outcome: GraphOutcome,
    pub qea: GraphQea,
    pub partial: bool,
    pub cancelled: bool,
}

impl GraphExecution {
    pub fn node(&self, id: &str) -> Option<&GraphNodeResult> {
        self.results.iter().find(|result| result.node_id == id)
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    target: GraphTarget,
    caps: BackendCapabilities,
    plan: ExecutionPlan,
    compiled: Compiled,
    logical_to_physical: Vec<usize>,
    physical_to_logical: Vec<usize>,
    compile_steps: Vec<String>,
}

fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_micros()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn derive_seed(parent: u64, ordinal: usize, role: &str) -> u64 {
    let digest = hash_bytes(format!("qrt-graph-seed/1:{parent}:{ordinal}:{role}").as_bytes());
    let mut bytes = [0u8; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let start = index * 2;
        *byte = u8::from_str_radix(&digest[start..start + 2], 16).unwrap_or(0);
    }
    (u64::from_be_bytes(bytes) ^ (ordinal as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        & 0x7FFF_FFFF_FFFF_FFFF
}

fn derive_child_id(prefix: &str, identity: &str, ordinal: usize) -> String {
    let digest = hash_bytes(format!("qrt-graph-{prefix}/1:{identity}:{ordinal}").as_bytes());
    format!("{prefix}-{ordinal}-{}", &digest[..16])
}

fn graph_id(
    mode: AllocationPolicy,
    circuit_hash: &str,
    request_fingerprint: &str,
    nodes: &[GraphNode],
) -> Result<String> {
    let material = serde_json::json!({
        "schema": GRAPH_SCHEMA_VERSION,
        "graph": GRAPH_VERSION,
        "mode": mode,
        "circuit_hash": circuit_hash,
        "request_fingerprint": request_fingerprint,
        "nodes": nodes,
    });
    Ok(hash_bytes(serde_json::to_vec(&material)?.as_slice()))
}

fn probe_candidate(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    request: &ExecutionRequest,
    backend_id: &str,
    shots: u64,
    seed: u64,
    now_unix: u64,
) -> Result<Option<Candidate>> {
    let backend = match registry.get(backend_id) {
        Some(backend) => backend,
        None => return Ok(None),
    };
    let caps = backend.capabilities();
    if !backend.availability().available {
        return Ok(None);
    }
    if !caps.supports_result("counts") {
        return Ok(None);
    }
    if !request.policy.backend_allowlist.is_empty()
        && !request
            .policy
            .backend_allowlist
            .iter()
            .any(|allowed| allowed == backend_id)
    {
        return Ok(None);
    }
    if matches!(request.backend, BackendSelection::Id { ref id } if id != backend_id) {
        return Ok(None);
    }
    let probe_shots = shots.min(caps.max_shots).max(1);
    let mut probe = request.clone();
    probe.policy.allocation = AllocationPolicy::Single;
    probe.backend = BackendSelection::Id {
        id: backend_id.to_string(),
    };
    probe.desired = DesiredResult::Counts { shots: probe_shots };
    probe.seed = Some(seed);
    probe.graph = GraphOptions::default();
    if probe
        .policy
        .max_shots
        .map(|cap| cap < probe_shots)
        .unwrap_or(false)
    {
        probe.policy.max_shots = Some(probe_shots);
    }
    match planner.plan_detailed(registry, circuit, &probe, now_unix) {
        Ok((plan, compiled, _)) => {
            let method = plan.method;
            let fixture_path = registry
                .get(backend_id)
                .and_then(|backend| backend.provider_snapshot_path())
                .map(|path| path.to_string_lossy().to_string());
            let lowered = crate::compiler::compile_for_target(circuit, caps.connectivity, limits)?;
            if hash_circuit(&lowered.circuit) != hash_circuit(&compiled.circuit) {
                return Err(RuntimeError::internal(
                    "candidate-specific compilation is not reproducible at graph planning",
                ));
            }
            let mut target = GraphTarget::from_capabilities(caps, method);
            target.fixture_path = fixture_path;
            Ok(Some(Candidate {
                target,
                caps: caps.clone(),
                plan,
                compiled,
                logical_to_physical: lowered.logical_to_physical,
                physical_to_logical: lowered.physical_to_logical,
                compile_steps: lowered.steps,
            }))
        }
        Err(error)
            if matches!(
                error.kind,
                qrt_core::ErrorKind::Unsupported
                    | qrt_core::ErrorKind::InvalidInput
                    | qrt_core::ErrorKind::BackendUnavailable
                    | qrt_core::ErrorKind::Budget
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn collect_candidates(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    request: &ExecutionRequest,
    shots: u64,
    seed: u64,
    now_unix: u64,
    ideal_only: bool,
) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    for backend in registry.list() {
        let caps = backend.capabilities().clone();
        match probe_candidate(
            planner, registry, limits, circuit, request, &caps.id, shots, seed, now_unix,
        ) {
            Ok(Some(candidate)) if !ideal_only || candidate.target.is_ideal_equivalent() => {
                candidates.push(candidate)
            }
            Ok(_) => {}
            Err(error) => return Err(error),
        }
    }
    candidates.sort_by(|left, right| {
        let left_cost = left
            .plan
            .resource
            .estimated_cost_microusd
            .unwrap_or(u64::MAX);
        let right_cost = right
            .plan
            .resource
            .estimated_cost_microusd
            .unwrap_or(u64::MAX);
        left_cost
            .cmp(&right_cost)
            .then_with(|| {
                left.plan
                    .resource
                    .estimated_cpu_seconds
                    .partial_cmp(&right.plan.resource.estimated_cpu_seconds)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.target.engine.cmp(&right.target.engine))
    });
    Ok(candidates)
}

fn allocation_backend(candidate: &Candidate, requested_shots: u64) -> AllocationBackend {
    let mut backend = AllocationBackend::from_capabilities(&candidate.caps);
    let seconds = candidate.plan.resource.estimated_cpu_seconds.max(0.0);
    backend.seconds_per_shot = seconds / requested_shots.max(1) as f64;
    backend.max_jobs = backend.max_jobs.max(1);
    backend.concurrent_slots = backend.concurrent_slots.max(1);
    backend.min_shots = 1;
    backend.max_shots_per_job = backend.max_shots_per_job.max(1);
    backend
}

fn equal_shares(candidates: &[Candidate], total: u64) -> Result<Vec<u64>> {
    if candidates.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "no eligible graph targets",
        ));
    }
    if total < candidates.len() as u64 {
        return Err(RuntimeError::budget(
            "total shots are insufficient for the required distinct targets",
        ));
    }
    let base = total / candidates.len() as u64;
    let mut remainder = total % candidates.len() as u64;
    let mut shares = Vec::with_capacity(candidates.len());
    for _ in candidates {
        let mut share = base;
        if remainder > 0 {
            share += 1;
            remainder -= 1;
        }
        shares.push(share);
    }
    Ok(shares)
}

fn weighted_shares(
    candidates: &[Candidate],
    weights: &BTreeMap<String, f64>,
    total: u64,
) -> Result<Vec<u64>> {
    if candidates.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "no eligible graph targets",
        ));
    }
    let mut raw = Vec::with_capacity(candidates.len());
    let mut assigned = 0u64;
    for candidate in candidates {
        let weight = weights
            .get(&candidate.target.engine)
            .copied()
            .unwrap_or(0.0);
        if weight <= 0.0 {
            return Err(RuntimeError::invalid(format!(
                "fixed mixture weight for '{}' must be positive",
                candidate.target.engine
            )));
        }
        let share = (total as f64 * weight).floor() as u64;
        let share = share.max(1);
        raw.push(share);
        assigned = assigned.saturating_add(share);
    }
    if assigned > total {
        return Err(RuntimeError::budget(
            "fixed mixture weights cannot be represented with positive integer shots",
        ));
    }
    let mut remainder = total - assigned;
    let mut index = 0usize;
    let width = raw.len();
    while remainder > 0 {
        raw[index % width] += 1;
        remainder -= 1;
        index += 1;
    }
    Ok(raw)
}

fn selected_candidates(
    candidates: Vec<Candidate>,
    options: &GraphOptions,
    default_min: usize,
) -> Result<(Vec<Candidate>, usize, usize)> {
    let min = options.min_distinct_targets.unwrap_or(default_min).max(1);
    let max = options
        .max_distinct_targets
        .unwrap_or(candidates.len().max(min))
        .max(1);
    if candidates.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "no eligible target satisfies the graph constraints",
        )
        .with_detail("code", "ALL_INFEASIBLE"));
    }
    if min > candidates.len() {
        return Err(RuntimeError::backend_unavailable(format!(
            "graph requires {min} distinct targets but only {} are eligible",
            candidates.len()
        ))
        .with_detail("code", "MIN_DISTINCT_UNSATISFIED"));
    }
    let keep = candidates.len().min(max);
    let mut kept = candidates;
    kept.truncate(keep);
    Ok((kept, min, max))
}

fn solver_allocation(
    candidates: &[Candidate],
    total: u64,
    request: &ExecutionRequest,
) -> Result<Option<AllocationSolution>> {
    let backends = candidates
        .iter()
        .map(|candidate| allocation_backend(candidate, total))
        .collect::<Vec<_>>();
    let objective = match request.policy.objective {
        crate::request::PlanObjective::MinCost => AllocationObjective::MinCost,
        _ => AllocationObjective::MinMakespan,
    };
    let allocation_request = AllocationRequest {
        total_shots: total,
        objective,
        allow_split: true,
        deadline_seconds: request
            .policy
            .max_wall_seconds
            .map(|seconds| seconds as f64),
        max_total_cost_microusd: request.policy.max_provider_cost_microusd,
        max_jobs: None,
    };
    match solve_allocation(&allocation_request, &backends) {
        Ok(solution) => Ok(Some(solution)),
        Err(error)
            if error
                .details
                .get("code")
                .map(String::as_str)
                .unwrap_or_default()
                == "ALL_INFEASIBLE" =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn node_from_candidate(
    candidate: &Candidate,
    ordinal: usize,
    role: GraphNodeRole,
    stage: &str,
    shots: u64,
    seed: u64,
    depends_on: Vec<String>,
    bindings: &BTreeMap<String, f64>,
    fallback_of: Option<String>,
    replayable: bool,
) -> GraphNode {
    let identity = candidate.target.identity_key();
    GraphNode {
        node_id: derive_child_id("node", &identity, ordinal),
        ordinal,
        role,
        stage: stage.to_string(),
        depends_on,
        target: Some(candidate.target.clone()),
        shots,
        seed,
        attempt_id: derive_child_id("att", &identity, ordinal),
        compiled_hash: hash_circuit(&candidate.compiled.circuit),
        bindings: bindings.clone(),
        fallback_of,
        replayable,
        logical_to_physical: candidate.logical_to_physical.clone(),
        physical_to_logical: candidate.physical_to_logical.clone(),
        compile_steps: candidate.compile_steps.clone(),
        estimated_cost_microusd: candidate.plan.resource.estimated_cost_microusd,
    }
}

fn checkpoint_node(ordinal: usize, stage: &str, depends_on: Vec<String>) -> GraphNode {
    let digest = hash_bytes(format!("qrt-graph-checkpoint/1:{stage}:{ordinal}").as_bytes());
    GraphNode {
        node_id: format!("checkpoint-{ordinal}-{}", &digest[..16]),
        ordinal,
        role: GraphNodeRole::Checkpoint,
        stage: stage.to_string(),
        depends_on,
        target: None,
        shots: 0,
        seed: derive_seed(0, ordinal, "checkpoint"),
        attempt_id: format!("att-cp-{}", &digest[..20]),
        compiled_hash: hash_bytes(b"checkpoint"),
        bindings: BTreeMap::new(),
        fallback_of: None,
        replayable: true,
        logical_to_physical: Vec::new(),
        physical_to_logical: Vec::new(),
        compile_steps: Vec::new(),
        estimated_cost_microusd: None,
    }
}

fn build_graph(
    mode: AllocationPolicy,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    nodes: Vec<GraphNode>,
    aggregation: GraphAggregationPlan,
    min: usize,
    max: usize,
    reserved_shots: u64,
    now_unix: u64,
    mut decision_trace: Vec<String>,
) -> Result<ExecutionGraph> {
    let seed = request
        .seed
        .ok_or_else(|| RuntimeError::internal("graph planning requires a resolved seed"))?;
    let request_fingerprint = request.request_fingerprint(circuit)?;
    let policy_hash = hash_bytes(&serde_json::to_vec(&request.policy)?);
    let logical_target = match mode {
        AllocationPolicy::NoiseAwareSplit => None,
        _ => nodes
            .iter()
            .find_map(|node| node.target.as_ref().map(GraphTarget::as_target_identity)),
    };
    let graph_id = graph_id(mode, &hash_circuit(circuit), &request_fingerprint, &nodes)?;
    let bound_circuit_hash = hash_circuit(bound_circuit);
    decision_trace.push(format!(
        "mode={} seed={} revision=1 nodes={} reserved_shots={reserved_shots}",
        mode.as_str(),
        seed,
        nodes.len()
    ));
    let graph = ExecutionGraph {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_version: GRAPH_VERSION.to_string(),
        graph_id,
        plan_revision: 1,
        mode,
        requested_shots: request.reserved_shots(),
        reserved_shots,
        parent_seed: seed,
        circuit_hash: hash_circuit(circuit),
        bound_circuit_hash,
        request_fingerprint,
        policy_hash,
        snapshot_fingerprint: String::new(),
        logical_target,
        nodes,
        aggregation,
        min_distinct_targets: min,
        max_distinct_targets: max,
        decision_trace,
        created_unix: now_unix,
        expires_unix: now_unix.saturating_add(3600),
        planner_version: GRAPH_VERSION.to_string(),
        assumptions: vec![
            "planning is pure: no job, reservation, network call or spend".to_string(),
            "every child executes a complete bound circuit".to_string(),
            "child targets and compiled hashes are immutable in this revision".to_string(),
        ],
    };
    graph.validate()?;
    Ok(graph)
}

/// Pure automatic graph planning. No job or reservation is created.
pub fn plan_execution_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
) -> Result<ExecutionGraph> {
    circuit.validate(limits)?;
    request.validate(limits)?;
    let mode = request.policy.allocation;
    let base_bound = if mode == AllocationPolicy::Hybrid {
        circuit
            .bind(&request.bindings)
            .unwrap_or_else(|_| circuit.clone())
    } else {
        circuit.bind(&request.bindings)?
    };
    let seed = request
        .seed
        .ok_or_else(|| RuntimeError::internal("graph planning requires a resolved seed"))?;
    if mode == AllocationPolicy::Single {
        if !matches!(request.desired, DesiredResult::Counts { .. }) {
            return Err(RuntimeError::unsupported(
                "SINGLE non-counts estimands use the verified legacy single-plan path",
            )
            .with_detail("code", "GRAPH_SINGLE_NON_COUNTS"));
        }
        let (plan, compiled, _) =
            planner.plan_detailed(registry, &base_bound, request, now_unix)?;
        let caps = registry
            .get(&plan.backend)
            .map(|backend| backend.capabilities().clone())
            .ok_or_else(|| RuntimeError::internal("planned backend disappeared"))?;
        let target = GraphTarget::from_capabilities(&caps, plan.method);
        let lowered = crate::compiler::compile_for_target(&base_bound, caps.connectivity, limits)?;
        if hash_circuit(&lowered.circuit) != plan.compiled_hash {
            return Err(RuntimeError::internal(
                "single graph compile differs from the planner's candidate-specific compile",
            ));
        }
        let candidate = Candidate {
            target: target.clone(),
            caps: caps.clone(),
            plan,
            compiled,
            logical_to_physical: lowered.logical_to_physical,
            physical_to_logical: lowered.physical_to_logical,
            compile_steps: lowered.steps,
        };
        let node = node_from_candidate(
            &candidate,
            0,
            GraphNodeRole::Primary,
            "single",
            request.reserved_shots(),
            derive_seed(seed, 0, "primary"),
            Vec::new(),
            &request.bindings,
            None,
            true,
        );
        let graph = build_graph(
            mode,
            circuit,
            &base_bound,
            request,
            vec![node],
            GraphAggregationPlan::EquivalentPool {
                target: target.as_target_identity(),
            },
            1,
            1,
            request.reserved_shots(),
            now_unix,
            vec![format!(
                "SINGLE selected {} ({})",
                target.engine, candidate.plan.decision_reason
            )],
        )?;
        return Ok(with_snapshot_fingerprint(graph, registry));
    }
    if !matches!(request.desired, DesiredResult::Counts { .. }) {
        return Err(RuntimeError::unsupported(format!(
            "allocation '{}' currently requires a counts estimand through the common graph executor",
            mode.as_str()
        ))
        .with_detail("code", "GRAPH_ESTIMAND_UNSUPPORTED")
        .with_detail("allocation", mode.as_str()));
    }

    match mode {
        AllocationPolicy::Split => plan_split_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::NoiseAwareSplit => plan_noise_aware_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::RedundantValidation => plan_redundant_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::Adaptive => plan_adaptive_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::Hybrid => plan_hybrid_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::Failover => plan_failover_graph(
            planner,
            registry,
            limits,
            circuit,
            &base_bound,
            request,
            now_unix,
            seed,
        ),
        AllocationPolicy::Single => unreachable!(),
    }
}

fn with_snapshot_fingerprint(
    mut graph: ExecutionGraph,
    registry: &crate::backend::Registry,
) -> ExecutionGraph {
    graph.snapshot_fingerprint = registry.capabilities_fingerprint().to_string();
    graph
}

fn total_requested(request: &ExecutionRequest) -> u64 {
    request.reserved_shots()
}

fn plan_split_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    let candidates = collect_candidates(
        planner,
        registry,
        limits,
        bound_circuit,
        request,
        total,
        seed,
        now_unix,
        true,
    )?;
    let (candidates, min, max) = selected_candidates(candidates, &request.graph, 2)?;
    let solution = solver_allocation(&candidates, total, request)?;
    let (chosen, shares) = match solution {
        Some(solution) if solution.allocations.len() >= min => {
            let mut chosen = Vec::new();
            let mut shares = Vec::new();
            for slice in &solution.allocations {
                if let Some(candidate) = candidates
                    .iter()
                    .find(|candidate| candidate.target.engine == slice.backend)
                {
                    chosen.push(candidate.clone());
                    shares.push(slice.shots);
                }
            }
            (chosen, shares)
        }
        _ => {
            let chosen = candidates
                .iter()
                .take(min.max(2))
                .cloned()
                .collect::<Vec<_>>();
            let shares = equal_shares(&chosen, total)?;
            (chosen, shares)
        }
    };
    if chosen.len() < min {
        return Err(RuntimeError::backend_unavailable(
            "automatic split could not satisfy the minimum distinct target count",
        )
        .with_detail("code", "MIN_DISTINCT_UNSATISFIED"));
    }
    let mut nodes = Vec::new();
    let mut trace = Vec::new();
    for (ordinal, (candidate, shots)) in chosen.iter().zip(shares.iter()).enumerate() {
        nodes.push(node_from_candidate(
            candidate,
            ordinal,
            GraphNodeRole::Split,
            "split",
            *shots,
            derive_seed(seed, ordinal, "split"),
            Vec::new(),
            &request.bindings,
            None,
            true,
        ));
        trace.push(format!(
            "SPLIT child {} -> {} engine={} device={} shots={shots}",
            ordinal, candidate.target.engine, candidate.target.engine, candidate.target.device
        ));
    }
    let target = TargetIdentity {
        backend_id: "equivalent-ideal-pool".to_string(),
        device_id: None,
        result_semantics: "counts/z-basis".to_string(),
        noise_semantics: "ideal_simulation".to_string(),
        calibration_epoch: None,
        evidence_class: "measured_local".to_string(),
    };
    if let Some(solution) = solver_allocation(&candidates, total, request)? {
        trace.push(format!(
            "allocation solver status={:?} cost={} makespan={:.6} note={}",
            solution.optimality.status,
            solution.total_cost_microusd,
            solution.makespan_seconds,
            solution.optimality.note
        ));
    }
    let reserved: u64 = shares.iter().sum();
    let mut graph = build_graph(
        AllocationPolicy::Split,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::EquivalentPool { target },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    graph.assumptions.push(
        "all selected engines are declared ideal/numerically equivalent whole-shot implementations"
            .to_string(),
    );
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn plan_noise_aware_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    if request.graph.mixture_weights.is_empty() {
        return Err(RuntimeError::invalid(
            "noise-aware split requires explicit fixed mixture weights",
        )
        .with_detail("code", "MIXTURE_WEIGHTS_REQUIRED"));
    }
    let all = collect_candidates(
        planner,
        registry,
        limits,
        bound_circuit,
        request,
        total,
        seed,
        now_unix,
        false,
    )?;
    let mut candidates = all
        .into_iter()
        .filter(|candidate| {
            request
                .graph
                .mixture_weights
                .contains_key(&candidate.target.engine)
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| left.target.engine.cmp(&right.target.engine));
    let (candidates, min, max) = selected_candidates(candidates, &request.graph, 2)?;
    if candidates.len() < 2 {
        return Err(RuntimeError::backend_unavailable(
            "noise-aware split requires at least two distinct eligible strata",
        )
        .with_detail("code", "MIN_DISTINCT_UNSATISFIED"));
    }
    let weight_sum: f64 = candidates
        .iter()
        .map(|candidate| {
            request
                .graph
                .mixture_weights
                .get(&candidate.target.engine)
                .copied()
                .unwrap_or(0.0)
        })
        .sum();
    let weights = request
        .graph
        .mixture_weights
        .iter()
        .filter(|(engine, _)| {
            candidates
                .iter()
                .any(|candidate| &candidate.target.engine == *engine)
        })
        .map(|(engine, weight)| (engine.clone(), weight / weight_sum))
        .collect::<BTreeMap<_, _>>();
    let shares = weighted_shares(&candidates, &weights, total)?;
    let mut nodes = Vec::new();
    let mut trace = vec![format!(
        "NOISE_AWARE fixed target weights {:?} over strata {:?}",
        weights,
        candidates
            .iter()
            .map(|candidate| candidate.target.engine.clone())
            .collect::<Vec<_>>()
    )];
    for (ordinal, (candidate, shots)) in candidates.iter().zip(shares.iter()).enumerate() {
        nodes.push(node_from_candidate(
            candidate,
            ordinal,
            GraphNodeRole::Stratum,
            "noise-aware",
            *shots,
            derive_seed(seed, ordinal, "noise"),
            Vec::new(),
            &request.bindings,
            None,
            true,
        ));
        trace.push(format!(
            "STRATUM {} engine={} noise={} shots={shots} weight={:.6}",
            ordinal,
            candidate.target.engine,
            candidate.target.noise_semantics,
            weights
                .get(&candidate.target.engine)
                .copied()
                .unwrap_or(0.0)
        ));
    }
    let reserved: u64 = shares.iter().sum();
    let mut graph = build_graph(
        AllocationPolicy::NoiseAwareSplit,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::ExplicitMixture {
            fixed_weights: weights,
        },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    graph.assumptions.push(
        "fixed weights are declared before sampling; observed shot shares may differ".to_string(),
    );
    graph
        .assumptions
        .push("a heterogeneous mixture is not ideal truth and no fidelity is inferred".to_string());
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn plan_redundant_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    let candidates = collect_candidates(
        planner,
        registry,
        limits,
        bound_circuit,
        request,
        total,
        seed,
        now_unix,
        false,
    )?;
    let (candidates, min, max) = selected_candidates(candidates, &request.graph, 2)?;
    let chosen = candidates
        .iter()
        .take(min.max(2))
        .cloned()
        .collect::<Vec<_>>();
    if chosen.len() < 2 {
        return Err(RuntimeError::backend_unavailable(
            "redundant validation requires at least two distinct targets",
        )
        .with_detail("code", "MIN_DISTINCT_UNSATISFIED"));
    }
    let shares = equal_shares(&chosen, total)?;
    let parity = if request.graph.adaptive_parity_qubits.is_empty() {
        vec![0usize]
    } else {
        request.graph.adaptive_parity_qubits.clone()
    };
    if parity.iter().any(|qubit| *qubit >= circuit.clbits) {
        return Err(RuntimeError::invalid(
            "redundant validation parity qubit is outside the measured bits",
        ));
    }
    let tolerance = request.graph.redundancy_tolerance.unwrap_or(0.05);
    let confidence = request.graph.redundancy_confidence.unwrap_or(0.95);
    let mut nodes = Vec::new();
    let mut trace = vec![format!(
        "REDUNDANT_VALIDATION independent targets={} tolerance={tolerance} confidence={confidence}",
        chosen.len()
    )];
    for (ordinal, (candidate, shots)) in chosen.iter().zip(shares.iter()).enumerate() {
        nodes.push(node_from_candidate(
            candidate,
            ordinal,
            GraphNodeRole::Validation,
            "validation",
            *shots,
            derive_seed(seed, ordinal, "validation"),
            Vec::new(),
            &request.bindings,
            None,
            true,
        ));
        trace.push(format!(
            "VALIDATION child {} engine={} shots={shots}",
            ordinal, candidate.target.engine
        ));
    }
    let reserved: u64 = shares.iter().sum();
    let mut graph = build_graph(
        AllocationPolicy::RedundantValidation,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::SeparateValidation {
            tolerance,
            confidence,
            parity_qubits: parity,
        },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    graph
        .assumptions
        .push("validation results remain separate; agreement is not proof of fidelity".to_string());
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn plan_adaptive_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    let candidates = collect_candidates(
        planner,
        registry,
        limits,
        bound_circuit,
        request,
        total,
        seed,
        now_unix,
        false,
    )?;
    let (candidates, min, max) = selected_candidates(candidates, &request.graph, 1)?;
    let candidate = candidates
        .into_iter()
        .next()
        .ok_or_else(|| RuntimeError::backend_unavailable("no adaptive target is eligible"))?;
    let epsilon = request.graph.adaptive_epsilon.unwrap_or(0.05);
    let confidence = request.graph.adaptive_confidence.unwrap_or(0.95);
    let max_shots = request
        .graph
        .adaptive_max_shots
        .unwrap_or(total)
        .min(total)
        .max(2);
    let min_shots = request
        .graph
        .adaptive_min_shots
        .unwrap_or(32)
        .min(max_shots / 2)
        .max(1);
    let max_batches = request.graph.adaptive_max_batches.unwrap_or(8).max(2);
    let pilot_shots = min_shots.min(max_shots / 4).max(1);
    let production_budget = max_shots - pilot_shots;
    let batch_shots = (production_budget / max_batches as u64).max(1);
    let parity = if request.graph.adaptive_parity_qubits.is_empty() {
        vec![0usize]
    } else {
        request.graph.adaptive_parity_qubits.clone()
    };
    if parity.iter().any(|qubit| *qubit >= circuit.clbits) {
        return Err(RuntimeError::invalid(
            "adaptive parity qubit is outside the measured bits",
        ));
    }
    let mut nodes = Vec::new();
    let mut trace = vec![format!(
        "ADAPTIVE pilot={pilot_shots} batch={batch_shots} max_batches={max_batches} max_shots={max_shots} epsilon={epsilon} confidence={confidence}"
    )];
    nodes.push(node_from_candidate(
        &candidate,
        0,
        GraphNodeRole::Pilot,
        "adaptive-pilot",
        pilot_shots,
        derive_seed(seed, 0, "pilot"),
        Vec::new(),
        &request.bindings,
        None,
        true,
    ));
    trace.push(format!(
        "ADAPTIVE pilot engine={} shots={pilot_shots} excluded_from_inference=true",
        candidate.target.engine
    ));
    let mut reserved = pilot_shots;
    let mut previous = String::new();
    for batch in 0..max_batches {
        let shots = if batch as u64 + 1 == max_batches as u64 {
            max_shots.saturating_sub(reserved).max(1)
        } else {
            batch_shots
        };
        if reserved.saturating_add(shots) > max_shots {
            break;
        }
        let node = node_from_candidate(
            &candidate,
            batch + 1,
            GraphNodeRole::Production,
            "adaptive-production",
            shots,
            derive_seed(seed, batch + 1, "production"),
            if previous.is_empty() {
                Vec::new()
            } else {
                vec![previous.clone()]
            },
            &request.bindings,
            None,
            true,
        );
        previous = node.node_id.clone();
        reserved = reserved.saturating_add(shots);
        nodes.push(node);
    }
    let graph = build_graph(
        AllocationPolicy::Adaptive,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::AdaptiveParity {
            epsilon,
            confidence,
            parity_qubits: parity,
            pilot_shots,
            max_shots: reserved,
            max_batches,
        },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn plan_hybrid_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    let probe_circuit = bound_circuit;
    let candidates = collect_candidates(
        planner,
        registry,
        limits,
        probe_circuit,
        request,
        total,
        seed,
        now_unix,
        false,
    )?;
    let (candidates, min, max) = selected_candidates(candidates, &request.graph, 1)?;
    let candidate = candidates
        .into_iter()
        .next()
        .ok_or_else(|| RuntimeError::backend_unavailable("no hybrid target is eligible"))?;
    let stages = if request.graph.hybrid_stages.is_empty() {
        vec![HybridStageSpec {
            id: 0,
            depends_on: Vec::new(),
            bindings: request.bindings.clone(),
            shots: Some(total),
            label: "quantum".to_string(),
        }]
    } else {
        request.graph.hybrid_stages.clone()
    };
    let mut ordered = stages.clone();
    ordered.sort_by_key(|stage| stage.id);
    let mut nodes = Vec::new();
    let mut stage_nodes: BTreeMap<usize, String> = BTreeMap::new();
    let mut trace = vec![format!(
        "HYBRID typed stages={} engine={}",
        ordered.len(),
        candidate.target.engine
    )];
    let mut reserved = 0u64;
    for (ordinal, stage) in ordered.iter().enumerate() {
        let shots = stage.shots.unwrap_or(total);
        let depends_on = stage
            .depends_on
            .iter()
            .filter_map(|dep| stage_nodes.get(dep).cloned())
            .collect::<Vec<_>>();
        let node = node_from_candidate(
            &candidate,
            ordinal,
            GraphNodeRole::Stage,
            &format!("stage-{}", stage.id),
            shots,
            derive_seed(seed, ordinal, "stage"),
            depends_on,
            &stage.bindings,
            None,
            true,
        );
        stage_nodes.insert(stage.id, node.node_id.clone());
        reserved = reserved.saturating_add(shots);
        trace.push(format!(
            "STAGE {} label='{}' shots={shots} depends_on={:?}",
            stage.id, stage.label, stage.depends_on
        ));
        nodes.push(node);
    }
    let checkpoint = checkpoint_node(
        nodes.len(),
        "workflow-checkpoint",
        stage_nodes.values().cloned().collect(),
    );
    nodes.push(checkpoint);
    let graph = build_graph(
        AllocationPolicy::Hybrid,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::TypedWorkflow {
            stages: ordered.iter().map(|stage| stage.id).collect(),
        },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn plan_failover_graph(
    planner: &Planner,
    registry: &crate::backend::Registry,
    limits: &Limits,
    circuit: &Circuit,
    bound_circuit: &Circuit,
    request: &ExecutionRequest,
    now_unix: u64,
    seed: u64,
) -> Result<ExecutionGraph> {
    let total = total_requested(request);
    let candidates = collect_candidates(
        planner,
        registry,
        limits,
        bound_circuit,
        request,
        total,
        seed,
        now_unix,
        false,
    )?;
    if candidates.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "failover has no eligible target",
        ));
    }
    let mut ordered = Vec::new();
    if request.graph.failover_alternatives.is_empty() {
        ordered.extend(candidates.iter().cloned());
    } else {
        for alternative in &request.graph.failover_alternatives {
            if let Some(candidate) = candidates
                .iter()
                .find(|candidate| &candidate.target.engine == alternative)
            {
                ordered.push(candidate.clone());
            } else {
                return Err(RuntimeError::backend_unavailable(format!(
                    "failover alternative '{alternative}' is not eligible"
                )));
            }
        }
        for candidate in &candidates {
            if !ordered
                .iter()
                .any(|existing| existing.target.engine == candidate.target.engine)
            {
                ordered.push(candidate.clone());
            }
        }
    }
    let (ordered, min, max) = selected_candidates(ordered, &request.graph, 1)?;
    let primary = ordered
        .first()
        .ok_or_else(|| RuntimeError::backend_unavailable("no failover primary"))?;
    let alternatives = ordered.iter().skip(1).cloned().collect::<Vec<_>>();
    let mut nodes = vec![node_from_candidate(
        primary,
        0,
        GraphNodeRole::Primary,
        "failover-primary",
        total,
        derive_seed(seed, 0, "primary"),
        Vec::new(),
        &request.bindings,
        None,
        true,
    )];
    let primary_node = nodes[0].node_id.clone();
    let mut alternative_ids = Vec::new();
    for (ordinal, alternative) in alternatives.iter().enumerate() {
        let node = node_from_candidate(
            alternative,
            ordinal + 1,
            GraphNodeRole::Fallback,
            "failover-alternative",
            total,
            derive_seed(seed, ordinal + 1, "fallback"),
            Vec::new(),
            &request.bindings,
            Some(primary_node.clone()),
            true,
        );
        alternative_ids.push(node.node_id.clone());
        nodes.push(node);
    }
    let reserved = total
        .checked_mul(nodes.len() as u64)
        .ok_or_else(|| RuntimeError::invalid("failover shot reservation overflow"))?;
    let mut trace = vec![format!(
        "FAILOVER ordered alternatives primary={} alternatives={:?}",
        primary.target.engine,
        alternatives
            .iter()
            .map(|candidate| candidate.target.engine.clone())
            .collect::<Vec<_>>()
    )];
    trace.push(
        "ambiguous provider acknowledgement never triggers automatic duplicate submit".to_string(),
    );
    let graph = build_graph(
        AllocationPolicy::Failover,
        circuit,
        bound_circuit,
        request,
        nodes,
        GraphAggregationPlan::OrderedFailover {
            primary: primary_node,
            alternatives: alternative_ids,
        },
        min,
        max,
        reserved,
        now_unix,
        trace,
    )?;
    Ok(with_snapshot_fingerprint(graph, registry))
}

fn node_request(node: &GraphNode, request: &ExecutionRequest) -> ExecutionRequest {
    let mut child = request.clone();
    child.policy.allocation = AllocationPolicy::Single;
    child.desired = DesiredResult::Counts { shots: node.shots };
    child.seed = Some(node.seed);
    child.backend = BackendSelection::Id {
        id: node
            .target
            .as_ref()
            .map(|target| target.engine.clone())
            .unwrap_or_default(),
    };
    child.graph = GraphOptions::default();
    if let Some(target) = &node.target {
        child.policy.backend_allowlist = vec![target.engine.clone()];
    }
    child.bindings = node.bindings.clone();
    if let Some(target) = &node.target {
        if crate::providers::PROVIDER_IDS.contains(&target.provider.as_str()) {
            if let Some(path) = request.graph.child_provider_admissions.get(&target.engine) {
                child.backend_options.insert(
                    crate::admission::AUTHORIZATION_BACKEND_OPTION.to_string(),
                    path.clone(),
                );
            }
            child.backend_options.insert(
                crate::admission::DEVICE_BACKEND_OPTION.to_string(),
                target.device.clone(),
            );
            if let Some(fixture) = &target.fixture_path {
                child.backend_options.insert(
                    crate::admission::FIXTURE_BACKEND_OPTION.to_string(),
                    fixture.clone(),
                );
            }
        }
    }
    child.note = Some(format!(
        "graph child {} attempt {} seed {}",
        node.node_id, node.attempt_id, node.seed
    ));
    child
}

fn is_provider_target(target: &GraphTarget) -> bool {
    crate::providers::PROVIDER_IDS.contains(&target.provider.as_str())
        || target.backend_id.starts_with("provider-")
}

fn execute_node(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    request: &ExecutionRequest,
    node: &GraphNode,
    cancel: &CancelToken,
) -> GraphNodeResult {
    let started = now_micros();
    let mut result = GraphNodeResult {
        node_id: node.node_id.clone(),
        ordinal: node.ordinal,
        role: node.role,
        target: node.target.clone(),
        attempt_id: node.attempt_id.clone(),
        seed: node.seed,
        shots_requested: node.shots,
        shots_observed: 0,
        status: "failed".to_string(),
        started_unix_micros: started,
        finished_unix_micros: started,
        error_code: None,
        error_message: None,
        outcome: None,
        fallback_of: node.fallback_of.clone(),
        quality: None,
        child_job_id: None,
    };
    if node.role == GraphNodeRole::Checkpoint {
        result.status = "succeeded".to_string();
        result.finished_unix_micros = now_micros();
        return result;
    }
    if cancel.is_cancelled() {
        result.status = "cancelled".to_string();
        result.error_code = Some("CANCELLED".to_string());
        result.error_message = Some("cancelled before child dispatch".to_string());
        result.finished_unix_micros = now_micros();
        return result;
    }
    let execute = || -> Result<(ExecutionOutcome, crate::quality::QualityEvidence, Option<String>)> {
        let bound = if node.bindings.is_empty() {
            circuit.clone()
        } else {
            circuit.bind(&node.bindings)?
        };
        bound.validate(&qrt_core::Limits::default())?;
        let child = node_request(node, request);
        let prepared = runtime.prepare_job(&bound, &child)?;
        let target = node
            .target
            .as_ref()
            .ok_or_else(|| RuntimeError::internal("quantum node has no target"))?;
        if prepared.plan.backend != target.engine {
            return Err(RuntimeError::invalid(format!(
                "child plan selected '{}' instead of bound target '{}'",
                prepared.plan.backend, target.engine
            ))
            .with_detail("code", "CHILD_TARGET_MISMATCH"));
        }
        if prepared.plan.compiled_hash != node.compiled_hash {
            return Err(RuntimeError::invalid(
                "child compiled layout differs from the immutable graph node",
            )
            .with_detail("code", "CHILD_LAYOUT_MISMATCH"));
        }
        let (outcome, child_job_id) = if is_provider_target(target) {
            let (job_id, outcome) = runtime.run_provider_child(&prepared, cancel.clone())?;
            (outcome, Some(job_id.as_str().to_string()))
        } else {
            (runtime.execute_direct(&prepared, cancel.clone())?, None)
        };
        outcome.validate()?;
        if outcome.provenance.selected_backend != target.engine {
            return Err(RuntimeError::invalid(format!(
                "child outcome backend {} differs from the graph target {}",
                outcome.provenance.selected_backend, target.engine
            ))
            .with_detail("code", "CHILD_TARGET_MISMATCH"));
        }
        if outcome.provenance.seed != Some(node.seed) {
            return Err(RuntimeError::invalid(
                "child outcome seed differs from the immutable graph seed",
            )
            .with_detail("code", "CHILD_SEED_MISMATCH"));
        }
        match &outcome.result {
            ExecutionResult::Counts { counts } => {
                if counts.shots != node.shots || outcome.provenance.completed_shots != node.shots {
                    return Err(RuntimeError::invalid(
                        "child completed a partial shot count; the node cannot be accepted",
                    )
                    .with_detail("code", "PARTIAL_CHILD"));
                }
            }
            _ => {
                return Err(RuntimeError::invalid(
                    "graph child returned a non-counts result",
                ))
            }
        }
        let analysis = runtime.analyze(&bound)?;
        let caps = runtime
            .registry()
            .get(&target.engine)
            .map(|backend| backend.capabilities().clone())
            .ok_or_else(|| {
                RuntimeError::backend_unavailable("graph target disappeared before quality evidence")
            })?;
        let confidence = request.policy.min_quality_confidence.unwrap_or(0.95);
        let quality = crate::quality::evidence_for(
            &caps,
            &analysis,
            &outcome,
            confidence,
            runtime.clock().now_unix(),
        );
        quality.validate()?;
        Ok((outcome, quality, child_job_id))
    };
    match execute() {
        Ok((outcome, quality, child_job_id)) => {
            result.shots_observed = outcome.provenance.completed_shots;
            result.status = "succeeded".to_string();
            result.outcome = Some(outcome);
            result.quality = Some(quality);
            result.child_job_id = child_job_id;
        }
        Err(error) => {
            result.status = if error.kind == qrt_core::ErrorKind::Cancelled {
                "cancelled".to_string()
            } else if error.kind == qrt_core::ErrorKind::Timeout {
                "timeout".to_string()
            } else {
                "failed".to_string()
            };
            result.error_code = Some(error.code.clone());
            result.error_message = Some(error.message.clone());
        }
    }
    result.finished_unix_micros = now_micros();
    result
}

fn execute_parallel_batch(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    request: &ExecutionRequest,
    nodes: &[&GraphNode],
    cancel: &CancelToken,
) -> Vec<GraphNodeResult> {
    if nodes.len() <= 1 {
        return nodes
            .iter()
            .map(|node| execute_node(runtime, circuit, request, node, cancel))
            .collect();
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(nodes.len());
        for node in nodes {
            let cancel = cancel.clone();
            handles
                .push(scope.spawn(move || execute_node(runtime, circuit, request, node, &cancel)));
        }
        handles
            .into_iter()
            .map(|handle| {
                handle.join().unwrap_or_else(|_| {
                    let started = now_micros();
                    GraphNodeResult {
                        node_id: "unknown".to_string(),
                        ordinal: 0,
                        role: GraphNodeRole::Primary,
                        target: None,
                        attempt_id: "unknown".to_string(),
                        seed: 0,
                        shots_requested: 0,
                        shots_observed: 0,
                        status: "failed".to_string(),
                        started_unix_micros: started,
                        finished_unix_micros: started,
                        error_code: Some("WORKER_PANIC".to_string()),
                        error_message: Some("graph child worker panicked".to_string()),
                        outcome: None,
                        fallback_of: None,
                        quality: None,
                        child_job_id: None,
                    }
                })
            })
            .collect()
    })
}

fn result_identity(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    target: TargetIdentity,
    num_bits: usize,
) -> Result<ResultIdentity> {
    let identity = ResultIdentity {
        circuit_hash: graph.bound_circuit_hash.clone(),
        parameter_binding_hash: crate::split::bindings_hash(request),
        semantic_request_hash: semantic_request_hash(request)?,
        logical_qubits: num_bits,
        logical_clbits: num_bits,
        measurement_basis: "z".to_string(),
        output_bit_order: qrt_core::BIT_ORDER.to_string(),
        output_mapping_hash: hash_bytes(
            serde_json::to_string(&serde_json::json!({
                "qubit_map": (0..num_bits).collect::<Vec<_>>(),
                "clbit_map": (0..num_bits).collect::<Vec<_>>(),
                "output_bit_order": qrt_core::BIT_ORDER,
                "measurement_basis": "z",
            }))?
            .as_bytes(),
        ),
        result_kind: "counts".to_string(),
        postselection: None,
        mitigation: "none".to_string(),
        target,
    };
    identity.validate()?;
    Ok(identity)
}

fn stratum_for_result(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    result: &GraphNodeResult,
    target: TargetIdentity,
) -> Result<CountStratum> {
    let counts = result
        .counts()
        .ok_or_else(|| RuntimeError::invalid("graph child has no counts result"))?;
    let identity = result_identity(graph, request, target, counts.num_bits)?;
    Ok(CountStratum {
        identity,
        batch_id: result.node_id.clone(),
        requested_shots: result.shots_requested,
        counts: counts.clone(),
        verified: true,
        independent: true,
        bias: BiasStatus::Unknown,
        mitigation: MitigationStatus::None,
    })
}

fn aggregate_split(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    results: &[GraphNodeResult],
    target: TargetIdentity,
) -> Result<GraphOutcome> {
    if results.len() == 1 && results[0].role == GraphNodeRole::Primary {
        let outcome = results[0]
            .outcome
            .clone()
            .ok_or_else(|| RuntimeError::invalid("single graph node has no outcome"))?;
        return Ok(GraphOutcome::Single {
            outcome: Box::new(outcome),
        });
    }
    let strata = results
        .iter()
        .filter(|result| result.role == GraphNodeRole::Split)
        .map(|result| stratum_for_result(graph, request, result, target.clone()))
        .collect::<Result<Vec<_>>>()?;
    let pooled = pool_equivalent_counts(&strata, graph.requested_shots)?;
    Ok(GraphOutcome::EquivalentCounts {
        pooled: Box::new(pooled),
    })
}

fn mixture_identity(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    result: &GraphNodeResult,
) -> Result<CountStratum> {
    let target = result
        .target
        .as_ref()
        .ok_or_else(|| RuntimeError::internal("stratum result has no target"))?;
    stratum_for_result(graph, request, result, target.as_target_identity())
}

fn aggregate_mixture(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    results: &[GraphNodeResult],
) -> Result<GraphOutcome> {
    let GraphAggregationPlan::ExplicitMixture { fixed_weights } = &graph.aggregation else {
        return Err(RuntimeError::internal("graph is not an explicit mixture"));
    };
    let strata = results
        .iter()
        .filter(|result| result.role == GraphNodeRole::Stratum)
        .map(|result| mixture_identity(graph, request, result))
        .collect::<Result<Vec<_>>>()?;
    let mut stratum_weights = BTreeMap::new();
    for stratum in &strata {
        let engine = stratum.identity.target.backend_id.clone();
        let weight = graph
            .nodes
            .iter()
            .find(|node| node.node_id == stratum.batch_id)
            .and_then(|node| node.target.as_ref())
            .and_then(|target| fixed_weights.get(&target.engine))
            .copied()
            .or_else(|| fixed_weights.get(&engine).copied())
            .ok_or_else(|| {
                RuntimeError::invalid("fixed mixture weight is missing for a selected stratum")
            })?;
        if stratum_weights
            .insert(stratum.identity.stratum_id(), weight)
            .is_some()
        {
            return Err(RuntimeError::invalid(
                "duplicate stratum identity in fixed mixture",
            ));
        }
    }
    let mixture = analyze_mixture(&strata, Some(&stratum_weights))?;
    Ok(GraphOutcome::ExplicitMixture {
        mixture: Box::new(mixture),
    })
}

fn parity_observable(parity: &[usize], num_bits: usize) -> Result<OutcomeObservable> {
    if parity.is_empty() || parity.iter().any(|qubit| *qubit >= num_bits) {
        return Err(RuntimeError::invalid(
            "parity observable qubit indices are invalid",
        ));
    }
    OutcomeObservable::parity(parity, num_bits)
}

fn counts_parity_mean(counts: &Counts, parity: &[usize]) -> Result<f64> {
    let observable = parity_observable(parity, counts.num_bits)?;
    let mut total = 0.0f64;
    for (bits, count) in &counts.counts {
        total += observable.weights.get(bits).copied().unwrap_or(0.0) * *count as f64;
    }
    Ok(total / counts.shots.max(1) as f64)
}

fn aggregate_redundant(
    _graph: &ExecutionGraph,
    results: &[GraphNodeResult],
    tolerance: f64,
    confidence: f64,
    parity: &[usize],
) -> Result<GraphOutcome> {
    let validation = results
        .iter()
        .filter(|result| result.role == GraphNodeRole::Validation && result.succeeded())
        .collect::<Vec<_>>();
    if validation.len() < 2 {
        return Err(RuntimeError::invalid(
            "redundant validation requires at least two independent successful children",
        )
        .with_detail("code", "PARTIAL_BATCH"));
    }
    let alpha = (1.0 - confidence).max(1e-12);
    let mut comparisons = Vec::new();
    let mut agreement = true;
    for left_index in 0..validation.len() {
        for right_index in left_index + 1..validation.len() {
            let left = validation[left_index];
            let right = validation[right_index];
            let left_counts = left
                .counts()
                .ok_or_else(|| RuntimeError::internal("validation child has no counts"))?;
            let right_counts = right
                .counts()
                .ok_or_else(|| RuntimeError::internal("validation child has no counts"))?;
            let left_mean = counts_parity_mean(left_counts, parity)?;
            let right_mean = counts_parity_mean(right_counts, parity)?;
            let left_half =
                (2.0 * (2.0 / alpha).ln() / (2.0 * left_counts.shots.max(1) as f64)).sqrt();
            let right_half =
                (2.0 * (2.0 / alpha).ln() / (2.0 * right_counts.shots.max(1) as f64)).sqrt();
            let half = left_half + right_half;
            let difference = left_mean - right_mean;
            let within = difference.abs() <= tolerance + half;
            agreement &= within;
            comparisons.push(ValidationComparison {
                left: left.node_id.clone(),
                right: right.node_id.clone(),
                left_mean,
                right_mean,
                difference,
                combined_half_width: half,
                within_tolerance: within,
            });
        }
    }
    Ok(GraphOutcome::RedundantValidation {
        report: Box::new(RedundantValidationReport {
            schema_version: GRAPH_AGGREGATION_VERSION,
            tolerance,
            confidence,
            observable: format!("z-parity{parity:?}"),
            comparisons,
            agreement,
            discrepancy: !agreement,
            separate_strata: true,
            assumptions: vec![
                "children are independent whole-circuit executions".to_string(),
                "the discrepancy interval is a conservative bounded-observation union bound"
                    .to_string(),
                "agreement does not prove equal distributions, state fidelity or hardware correctness"
                    .to_string(),
            ],
        }),
    })
}

fn adaptive_report(
    _graph: &ExecutionGraph,
    results: &[GraphNodeResult],
    epsilon: f64,
    confidence: f64,
    parity: &[usize],
    _pilot_shots: u64,
    max_shots: u64,
) -> Result<GraphOutcome> {
    let mut batches = Vec::new();
    let mut pilot = 0u64;
    let mut production = 0u64;
    let mut weighted_sum = 0.0f64;
    let mut value = 0.0f64;
    let mut half_width = f64::INFINITY;
    let mut target_met = false;
    let mut stop_reason = "max_shots_reached".to_string();
    let alpha = (1.0 - confidence).max(1e-12);
    for result in results.iter().filter(|result| {
        matches!(
            result.role,
            GraphNodeRole::Pilot | GraphNodeRole::Production
        )
    }) {
        if !result.succeeded() {
            break;
        }
        let counts = result
            .counts()
            .ok_or_else(|| RuntimeError::internal("adaptive child has no counts"))?;
        let mean = counts_parity_mean(counts, parity)?;
        let included = result.role == GraphNodeRole::Production;
        if included {
            weighted_sum += mean * counts.shots as f64;
            production = production.saturating_add(counts.shots);
            value = weighted_sum / production.max(1) as f64;
            half_width = (2.0 * (2.0 / alpha).ln() / (2.0 * production.max(1) as f64)).sqrt();
            if half_width <= epsilon {
                target_met = true;
                stop_reason = "target_met".to_string();
            }
        } else {
            pilot = pilot.saturating_add(counts.shots);
        }
        batches.push(AdaptiveGraphBatch {
            node_id: result.node_id.clone(),
            role: result.role,
            shots: counts.shots,
            included_in_inference: included,
            mean_parity: mean,
        });
        if target_met {
            break;
        }
    }
    if production == 0 {
        return Err(
            RuntimeError::invalid("adaptive execution produced no production samples")
                .with_detail("code", "PARTIAL_BATCH"),
        );
    }
    let executed = pilot.saturating_add(production);
    if !target_met && executed >= max_shots {
        stop_reason = "target_unmet".to_string();
    }
    Ok(GraphOutcome::Adaptive {
        report: Box::new(AdaptiveGraphReport {
            schema_version: GRAPH_AGGREGATION_VERSION,
            observable: format!("z-parity{parity:?}"),
            epsilon,
            confidence,
            pilot_shots: pilot,
            production_shots: production,
            total_shots: executed,
            value,
            half_width,
            lower: value - half_width,
            upper: value + half_width,
            target_met,
            stop_reason,
            batches,
            assumptions: vec![
                "pilot samples are excluded from the inference estimate".to_string(),
                "production batches are independent bounded parity observations".to_string(),
                "the half-width is a conservative Hoeffding bound for the declared confidence"
                    .to_string(),
                "future-only replanning: no executed child is reallocated".to_string(),
            ],
        }),
    })
}

fn aggregate_hybrid(graph: &ExecutionGraph, results: &[GraphNodeResult]) -> Result<GraphOutcome> {
    let _ = graph;
    let GraphAggregationPlan::TypedWorkflow { stages } = &graph.aggregation else {
        return Err(RuntimeError::internal("graph is not a typed workflow"));
    };
    let mut reports = Vec::new();
    let mut checkpoint_committed = false;
    for stage in stages {
        let nodes = graph
            .nodes
            .iter()
            .filter(|node| node.stage == format!("stage-{stage}"))
            .collect::<Vec<_>>();
        let node_ids = nodes
            .iter()
            .map(|node| node.node_id.clone())
            .collect::<Vec<_>>();
        let stage_results = results
            .iter()
            .filter(|result| node_ids.contains(&result.node_id))
            .collect::<Vec<_>>();
        let completed =
            !stage_results.is_empty() && stage_results.iter().all(|result| result.succeeded());
        let shots = stage_results
            .iter()
            .map(|result| result.shots_observed)
            .sum::<u64>();
        let mut totals = BTreeMap::new();
        if completed {
            for result in &stage_results {
                if let Some(counts) = result.counts() {
                    for (bits, count) in &counts.counts {
                        *totals.entry(bits.clone()).or_insert(0) += count;
                    }
                }
            }
        }
        reports.push(HybridStageReport {
            stage_id: *stage,
            node_ids,
            completed,
            totals: if completed { Some(totals) } else { None },
            shots,
            barriers_satisfied: nodes
                .iter()
                .flat_map(|node| node.depends_on.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        });
    }
    for result in results {
        if result.role == GraphNodeRole::Checkpoint && result.succeeded() {
            checkpoint_committed = true;
        }
    }
    Ok(GraphOutcome::Hybrid {
        report: Box::new(HybridGraphReport {
            schema_version: GRAPH_AGGREGATION_VERSION,
            stages: reports,
            checkpoint_committed,
            stages_pooled: false,
            assumptions: vec![
                "each stage is a complete circuit with an isolated parameter binding set"
                    .to_string(),
                "stage results are never pooled across distinct bindings".to_string(),
                "the checkpoint commits only after every declared dependency completed".to_string(),
            ],
        }),
    })
}

fn aggregate_failover(
    _graph: &ExecutionGraph,
    results: &[GraphNodeResult],
    primary: &str,
    alternatives: &[String],
    total: u64,
) -> Result<GraphOutcome> {
    let mut attempted = Vec::new();
    let mut selected = None;
    let mut ambiguous = false;
    let mut primary_succeeded = false;
    for id in std::iter::once(primary).chain(alternatives.iter().map(String::as_str)) {
        let Some(result) = results.iter().find(|result| result.node_id == id) else {
            break;
        };
        attempted.push(id.to_string());
        if result.succeeded() {
            selected = Some(id.to_string());
            if id == primary {
                primary_succeeded = true;
            }
            break;
        }
        if result
            .error_code
            .as_deref()
            .map(|code| code.contains("UNKNOWN") || code.contains("AMBIGUOUS"))
            .unwrap_or(false)
        {
            ambiguous = true;
            break;
        }
    }
    if selected.is_none() && !ambiguous {
        return Err(
            RuntimeError::invalid("no failover target completed the bounded request")
                .with_detail("code", "PARTIAL_BATCH"),
        );
    }
    let alternatives_reserved = alternatives.first().map(|_| total).unwrap_or(0);
    Ok(GraphOutcome::Failover {
        report: Box::new(FailoverGraphReport {
            schema_version: GRAPH_AGGREGATION_VERSION,
            primary_node: primary.to_string(),
            primary_succeeded,
            selected_node: selected,
            attempted_nodes: attempted,
            ambiguous_attempt: ambiguous,
            alternatives_reserved,
            assumptions: vec![
                "only safe replayable units are retried on an alternate target".to_string(),
                "an ambiguous provider acknowledgement is never blindly resubmitted".to_string(),
            ],
        }),
    })
}

pub struct GraphPersistence<'a> {
    pub store: &'a crate::store::Store,
    pub job_id: &'a str,
}

fn persist_child(
    persistence: Option<&GraphPersistence<'_>>,
    result: &GraphNodeResult,
    now_unix: u64,
) -> Result<()> {
    if let Some(persistence) = persistence {
        persistence.store.commit_graph_child(
            persistence.job_id,
            &result.node_id,
            &result.attempt_id,
            result,
            now_unix,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_graph_inner(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    cancel: &CancelToken,
    persistence: Option<&GraphPersistence<'_>>,
    initial_results: Vec<GraphNodeResult>,
) -> Result<GraphExecution> {
    graph.validate()?;
    if hash_circuit(circuit) != graph.circuit_hash {
        return Err(RuntimeError::invalid(
            "execution graph circuit hash does not match the supplied circuit",
        ));
    }
    if graph.is_expired(runtime.clock().now_unix()) {
        return Err(RuntimeError::backend_unavailable(
            "execution graph plan has expired; plan again",
        )
        .with_detail("code", "PLAN_EXPIRED"));
    }
    for initial in &initial_results {
        if initial.node_id == "unknown"
            || !graph
                .nodes
                .iter()
                .any(|node| node.node_id == initial.node_id)
        {
            return Err(RuntimeError::storage(
                "stored graph child result does not belong to this parent",
            ));
        }
    }
    let mut results = initial_results.clone();
    let mut completed = results
        .iter()
        .filter(|result| result.succeeded())
        .map(|result| result.node_id.clone())
        .collect::<BTreeSet<_>>();
    let mut partial = false;
    let mut cancelled = false;
    match &graph.aggregation {
        GraphAggregationPlan::AdaptiveParity {
            epsilon,
            confidence,
            parity_qubits,
            pilot_shots,
            max_shots,
            ..
        } => {
            for node in &graph.nodes {
                if node.role == GraphNodeRole::Checkpoint {
                    continue;
                }
                if completed.contains(&node.node_id) {
                    continue;
                }
                if cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                let result = execute_node(runtime, circuit, request, node, cancel);
                let stop = if result.succeeded() {
                    match &result.outcome {
                        Some(ExecutionOutcome {
                            result: ExecutionResult::Counts { counts },
                            ..
                        }) => {
                            let mut production = 0u64;
                            for previous in results.iter().filter(|previous: &&GraphNodeResult| {
                                previous.role == GraphNodeRole::Production && previous.succeeded()
                            }) {
                                production = production.saturating_add(previous.shots_observed);
                            }
                            production = production.saturating_add(
                                if result.role == GraphNodeRole::Production {
                                    counts.shots
                                } else {
                                    0
                                },
                            );
                            let half = (2.0 * (2.0 / (1.0 - confidence).max(1e-12)).ln()
                                / (2.0 * production.max(1) as f64))
                                .sqrt();
                            production > 0 && half <= *epsilon
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                persist_child(persistence, &result, runtime.clock().now_unix())?;
                if result.succeeded() {
                    completed.insert(result.node_id.clone());
                }
                results.push(result);
                if stop {
                    break;
                }
            }
            let outcome = adaptive_report(
                graph,
                &results,
                *epsilon,
                *confidence,
                parity_qubits,
                *pilot_shots,
                *max_shots,
            )?;
            return finalize_graph_execution(graph, results, outcome, partial, cancelled);
        }
        GraphAggregationPlan::OrderedFailover {
            primary,
            alternatives,
        } => {
            let primary_node = graph
                .nodes
                .iter()
                .find(|node| &node.node_id == primary)
                .ok_or_else(|| RuntimeError::internal("failover primary node disappeared"))?;
            let primary_result = if let Some(existing) = results
                .iter()
                .find(|result| &result.node_id == primary)
                .cloned()
            {
                existing
            } else {
                let result = execute_node(runtime, circuit, request, primary_node, cancel);
                persist_child(persistence, &result, runtime.clock().now_unix())?;
                results.push(result.clone());
                result
            };
            let primary_succeeded = primary_result.succeeded();
            let ambiguous = primary_result
                .error_code
                .as_deref()
                .map(|code| code.contains("UNKNOWN") || code.contains("AMBIGUOUS"))
                .unwrap_or(false);
            if !primary_succeeded && !ambiguous {
                for alternative in alternatives {
                    if results
                        .iter()
                        .any(|result| &result.node_id == alternative && result.succeeded())
                    {
                        break;
                    }
                    let node = graph
                        .nodes
                        .iter()
                        .find(|node| &node.node_id == alternative)
                        .ok_or_else(|| {
                            RuntimeError::internal("failover alternative node disappeared")
                        })?;
                    let result = execute_node(runtime, circuit, request, node, cancel);
                    let succeeded = result.succeeded();
                    persist_child(persistence, &result, runtime.clock().now_unix())?;
                    results.push(result);
                    if succeeded || cancel.is_cancelled() {
                        break;
                    }
                }
            }
            let outcome = aggregate_failover(
                graph,
                &results,
                primary,
                alternatives,
                graph.requested_shots,
            )?;
            let ambiguous_or_missing = match &outcome {
                GraphOutcome::Failover { report } => {
                    report.ambiguous_attempt || report.selected_node.is_none()
                }
                _ => false,
            };
            return finalize_graph_execution(
                graph,
                results,
                outcome,
                ambiguous_or_missing,
                cancelled,
            );
        }
        _ => {}
    }

    // DAG scheduler for split, mixture, redundant and hybrid modes. Nodes whose
    // dependencies are not satisfied remain undispatched; independent nodes are
    // dispatched in a bounded parallel batch. Completed receipts from a resumed
    // parent are never re-dispatched.
    let mut scheduled = completed.clone();
    let max_parallelism = request.graph.max_parallelism.unwrap_or(8).max(1);
    loop {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        if completed.len() == graph.nodes.len() {
            break;
        }
        let ready = graph
            .nodes
            .iter()
            .filter(|node| {
                !scheduled.contains(&node.node_id)
                    && node.depends_on.iter().all(|dep| completed.contains(dep))
            })
            .collect::<Vec<_>>();
        if ready.is_empty() {
            partial = true;
            break;
        }
        let batch = ready.into_iter().take(max_parallelism).collect::<Vec<_>>();
        for node in &batch {
            scheduled.insert(node.node_id.clone());
        }
        let batch_results = execute_parallel_batch(runtime, circuit, request, &batch, cancel);
        for result in &batch_results {
            persist_child(persistence, result, runtime.clock().now_unix())?;
            if result.status == "cancelled" {
                cancelled = true;
            }
            if !result.succeeded()
                && !matches!(
                    result.role,
                    GraphNodeRole::Fallback | GraphNodeRole::Checkpoint
                )
            {
                partial = true;
            }
            if result.succeeded() || result.role == GraphNodeRole::Checkpoint {
                completed.insert(result.node_id.clone());
            }
        }
        results.extend(batch_results);
        if cancelled {
            break;
        }
    }
    let outcome = match &graph.aggregation {
        GraphAggregationPlan::EquivalentPool { target } => {
            aggregate_split(graph, request, &results, target.clone())?
        }
        GraphAggregationPlan::ExplicitMixture { .. } => {
            aggregate_mixture(graph, request, &results)?
        }
        GraphAggregationPlan::SeparateValidation {
            tolerance,
            confidence,
            parity_qubits,
        } => aggregate_redundant(graph, &results, *tolerance, *confidence, parity_qubits)?,
        GraphAggregationPlan::TypedWorkflow { .. } => aggregate_hybrid(graph, &results)?,
        GraphAggregationPlan::AdaptiveParity { .. }
        | GraphAggregationPlan::OrderedFailover { .. } => {
            unreachable!()
        }
    };
    finalize_graph_execution(graph, results, outcome, partial, cancelled)
}

fn finalize_graph_execution(
    graph: &ExecutionGraph,
    results: Vec<GraphNodeResult>,
    outcome: GraphOutcome,
    partial: bool,
    cancelled: bool,
) -> Result<GraphExecution> {
    let graph_hash = graph.hash()?;
    let observed_shots = results.iter().map(|result| result.shots_observed).sum();
    let estimated_cost = results
        .iter()
        .filter_map(|result| {
            result
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.provenance.estimated_cost_microusd)
        })
        .try_fold(0u64, |total, cost| total.checked_add(cost));
    let actual_cost = results
        .iter()
        .filter_map(|result| {
            result
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.provenance.actual_cost_microusd)
        })
        .try_fold(0u64, |total, cost| total.checked_add(cost));
    let distinct_targets = results
        .iter()
        .filter_map(|result| {
            result
                .target
                .clone()
                .map(|target| (target.identity_key(), target))
        })
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect::<Vec<_>>();
    let qea = GraphQea {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_id: graph.graph_id.clone(),
        graph_hash: graph_hash.clone(),
        mode: graph.mode,
        requested_shots: graph.requested_shots,
        reserved_shots: graph.reserved_shots,
        observed_shots,
        distinct_targets,
        node_timeline: results.clone(),
        estimated_cost_microusd: estimated_cost,
        actual_cost_microusd: actual_cost,
        decision_trace: graph.decision_trace.clone(),
        revision: graph.plan_revision,
        notes: vec![
            "node intervals are wall-clock observations of actual local dispatch".to_string(),
            "predicted costs are model estimates, not provider invoices".to_string(),
        ],
    };
    Ok(GraphExecution {
        schema_version: GRAPH_SCHEMA_VERSION,
        graph_version: GRAPH_VERSION.to_string(),
        graph: graph.clone(),
        graph_hash: graph_hash.clone(),
        plan_hash: graph_hash,
        plan_revision: graph.plan_revision,
        results,
        outcome,
        qea,
        partial,
        cancelled,
    })
}

/// Execute a previously planned graph. The planner/admission path is
/// re-entered per child with the immutable target and shot budget; no mode
/// re-plans a different backend behind the parent.
pub fn execute_execution_graph(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    cancel: &CancelToken,
) -> Result<GraphExecution> {
    execute_execution_graph_persisted(
        runtime,
        circuit,
        graph,
        request,
        cancel,
        None,
        None,
        Vec::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execute_execution_graph_persisted(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    cancel: &CancelToken,
    store: Option<&crate::store::Store>,
    job_id: Option<&str>,
    initial_results: Vec<GraphNodeResult>,
) -> Result<GraphExecution> {
    if graph.mode != request.policy.allocation {
        return Err(RuntimeError::invalid(
            "request allocation differs from the frozen execution graph mode",
        ));
    }
    if request.request_fingerprint(circuit)? != graph.request_fingerprint {
        return Err(RuntimeError::invalid(
            "request fingerprint differs from the frozen execution graph",
        )
        .with_detail("code", "PLAN_REQUEST_MISMATCH"));
    }
    let persistence = match (store, job_id) {
        (Some(store), Some(job_id)) => Some(GraphPersistence { store, job_id }),
        _ => None,
    };
    execute_graph_inner(
        runtime,
        circuit,
        graph,
        request,
        cancel,
        persistence.as_ref(),
        initial_results,
    )
}

/// Validate a graph against the current registry and circuit without creating a
/// job. Snapshot drift, expired plans and target identity changes are typed.
pub fn revalidate_execution_graph(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
) -> Result<()> {
    revalidate_execution_graph_against_hash(runtime, circuit, graph, request, None)
}

pub fn revalidate_execution_graph_against_hash(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    expected_hash: Option<&str>,
) -> Result<()> {
    graph.validate()?;
    if let Some(expected) = expected_hash {
        if expected != graph.hash()? {
            return Err(RuntimeError::invalid(
                "execution graph payload does not match its frozen plan hash",
            )
            .with_detail("code", "PLAN_HASH_MISMATCH"));
        }
    }
    if graph.is_expired(runtime.clock().now_unix()) {
        return Err(
            RuntimeError::backend_unavailable("execution graph plan has expired")
                .with_detail("code", "PLAN_EXPIRED"),
        );
    }
    if graph.circuit_hash != hash_circuit(circuit) {
        return Err(RuntimeError::invalid(
            "execution graph circuit hash does not match the supplied circuit",
        ));
    }
    if graph.request_fingerprint != request.request_fingerprint(circuit)? {
        return Err(RuntimeError::invalid(
            "execution graph request fingerprint does not match the supplied request",
        ));
    }
    let current = runtime.registry().capabilities_fingerprint();
    if !graph.snapshot_fingerprint.is_empty() && graph.snapshot_fingerprint != current {
        return Err(RuntimeError::backend_unavailable(
            "capability snapshots changed since the execution graph was frozen; plan again",
        )
        .with_detail("code", "PLAN_SNAPSHOT_CHANGED"));
    }
    for node in graph.quantum_nodes() {
        let target = node
            .target
            .as_ref()
            .ok_or_else(|| RuntimeError::internal("quantum node has no target"))?;
        let backend = runtime.registry().get(&target.engine).ok_or_else(|| {
            RuntimeError::backend_unavailable(format!(
                "graph target '{}' is no longer registered",
                target.engine
            ))
        })?;
        if !backend.availability().available {
            return Err(RuntimeError::backend_unavailable(format!(
                "graph target '{}' is not currently available",
                target.engine
            ))
            .with_detail("code", "TARGET_UNAVAILABLE"));
        }
        let caps = backend.capabilities();
        let mut current_target =
            GraphTarget::from_capabilities(caps, plan_method_for_node(node, caps)?);
        current_target.fixture_path = backend
            .provider_snapshot_path()
            .map(|path| path.to_string_lossy().to_string());
        if current_target != *target {
            return Err(RuntimeError::backend_unavailable(format!(
                "graph target identity for '{}' changed since planning",
                target.engine
            ))
            .with_detail("code", "TARGET_IDENTITY_CHANGED"));
        }
        if caps.is_stale(runtime.clock().now_unix()) {
            return Err(RuntimeError::backend_unavailable(format!(
                "capability snapshot for '{}' is stale",
                target.engine
            ))
            .with_detail("code", "STALE_SNAPSHOT"));
        }
    }
    Ok(())
}

fn plan_method_for_node(node: &GraphNode, caps: &BackendCapabilities) -> Result<BackendMethod> {
    let method = node
        .target
        .as_ref()
        .map(|target| target.method.as_str())
        .unwrap_or_default();
    caps.methods
        .iter()
        .copied()
        .find(|candidate| candidate.as_str() == method)
        .ok_or_else(|| {
            RuntimeError::backend_unavailable(format!(
                "graph method '{method}' is no longer offered by '{}'",
                caps.id
            ))
            .with_detail("code", "METHOD_UNAVAILABLE")
        })
}

/// Actual local cost/latency traces from a completed graph. Each child's wall
/// interval and observed shots become one trace; provider/model estimates are
/// never relabelled as measured invoice truth.
pub fn graph_cost_traces(
    circuit: &Circuit,
    execution: &GraphExecution,
    split: crate::adaptive_eval::DatasetSplit,
) -> Result<Vec<crate::adaptive_cost::CostTrace>> {
    let analysis = crate::analyze::analyze(circuit, &Limits::default())?;
    let mut traces = Vec::new();
    for result in &execution.results {
        if !result.succeeded() || result.shots_observed == 0 {
            continue;
        }
        let Some(target) = result.target.as_ref() else {
            continue;
        };
        let elapsed = result
            .finished_unix_micros
            .saturating_sub(result.started_unix_micros);
        if elapsed == 0 {
            continue;
        }
        let outcome = result
            .outcome
            .as_ref()
            .ok_or_else(|| RuntimeError::internal("successful node has no outcome"))?;
        let cost = outcome
            .provenance
            .actual_cost_microusd
            .or(outcome.provenance.estimated_cost_microusd);
        let source = if matches!(
            outcome.provenance.backend_kind,
            qrt_core::BackendKind::Simulator | qrt_core::BackendKind::Mock
        ) {
            crate::adaptive_cost::CostSource::ActualLocal
        } else {
            crate::adaptive_cost::CostSource::ProviderReplay
        };
        let trace = crate::adaptive_cost::CostTrace {
            workload_family: format!("{}/{}", execution.graph.mode.as_str(), result.role_as_str()),
            backend: target.engine.clone(),
            method: target.method.clone(),
            qubits: u32::try_from(analysis.qubits).unwrap_or(1).max(1),
            gates: u32::try_from(analysis.gates.max(1)).unwrap_or(1),
            terms: 1,
            shots: result.shots_observed,
            measured_seconds: elapsed as f64 / 1_000_000.0,
            measured_cost_microusd: cost,
            source,
            split,
            timestamp_unix: result.finished_unix_micros / 1_000_000,
        };
        trace.validate_for_graph()?;
        traces.push(trace);
    }
    Ok(traces)
}

impl GraphNodeResult {
    pub fn role_as_str(&self) -> String {
        format!("{:?}", self.role).to_ascii_lowercase()
    }
}

trait CostTraceGraphValidation {
    fn validate_for_graph(&self) -> Result<()>;
}

impl CostTraceGraphValidation for crate::adaptive_cost::CostTrace {
    fn validate_for_graph(&self) -> Result<()> {
        if self.measured_seconds.is_finite()
            && self.measured_seconds >= 0.0
            && self.shots > 0
            && self.qubits > 0
        {
            Ok(())
        } else {
            Err(RuntimeError::invalid("graph cost trace is invalid"))
        }
    }
}

/// Convenience helpers for registry/policy introspection used by the public
/// surfaces and tests. They perform no execution.
pub fn supported_graph_modes() -> Vec<&'static str> {
    [
        AllocationPolicy::Single,
        AllocationPolicy::Split,
        AllocationPolicy::NoiseAwareSplit,
        AllocationPolicy::RedundantValidation,
        AllocationPolicy::Adaptive,
        AllocationPolicy::Hybrid,
        AllocationPolicy::Failover,
    ]
    .iter()
    .map(|mode| mode.as_str())
    .collect()
}

pub fn graph_uses_targets(graph: &ExecutionGraph) -> Vec<String> {
    graph
        .quantum_nodes()
        .filter_map(|node| node.target.as_ref().map(|target| target.identity_key()))
        .collect()
}

/// Aggregate helper used by tests and the certification script: verified
/// independent strata for redundant mode, with separate result identities.
pub fn validation_strata(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    execution: &GraphExecution,
) -> Result<Vec<CountStratum>> {
    if !matches!(
        graph.aggregation,
        GraphAggregationPlan::SeparateValidation { .. }
    ) {
        return Err(RuntimeError::invalid(
            "validation_strata requires a redundant-validation graph",
        ));
    }
    execution
        .results
        .iter()
        .filter(|result| result.role == GraphNodeRole::Validation && result.succeeded())
        .map(|result| mixture_identity(graph, request, result))
        .collect()
}

/// Expose a stratified estimate for validation consumers without pooling the
/// raw counts. This reuses the common unbiased estimator and keeps unknown bias
/// explicit.
pub fn redundant_stratified_estimate(
    graph: &ExecutionGraph,
    request: &ExecutionRequest,
    execution: &GraphExecution,
    confidence: f64,
) -> Result<StratifiedEstimate> {
    let strata = validation_strata(graph, request, execution)?;
    if strata.is_empty() {
        return Err(RuntimeError::invalid("no validation strata are available"));
    }
    let num_bits = strata[0].counts.num_bits;
    let mut observable = OutcomeObservable::parity(&[0], num_bits)?;
    observable.description = "z-parity validation observable".to_string();
    let mut weights = BTreeMap::new();
    for stratum in &strata {
        weights.insert(stratum.identity.stratum_id(), 1.0 / strata.len() as f64);
    }
    estimate_weighted_observable(&StratifiedEstimateRequest {
        strata,
        target_weights: weights,
        observable,
        confidence,
        purpose: AggregationPurpose::Target,
        required_total_error_bound: None,
    })
}

// Keep Arc/BackendMethod imports honest for downstream feature combinations.
#[allow(dead_code)]
fn _type_anchors(_: Arc<dyn crate::backend::Backend>, _: Release) {}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
enum Release {
    Local,
}
