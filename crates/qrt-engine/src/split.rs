//! Versioned parent/child whole-shot plans.
//!
//! A split child is always an independent execution of the complete bound
//! circuit, including in-shot classical feed-forward. Gate sequences and state
//! vectors are never fragmented. Children receive distinct deterministic seed
//! streams and exact integer shot budgets. A parent plan carries the complete
//! logical result identity, a target identity that is separate from the compiled
//! layout, and an immutable child attempt set.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use qrt_core::{
    hash_bytes, CancelToken, Circuit, Counts, ExecutionOutcome, ExecutionResult, Result,
    RuntimeError, BIT_ORDER,
};

use crate::aggregation::{
    pool_equivalent_counts, semantic_request_hash, BiasStatus, CountStratum, MitigationStatus,
    PooledCounts, ResultIdentity, TargetIdentity,
};
use crate::capabilities::BackendCapabilities;
use crate::request::{AllocationPolicy, BackendSelection, DesiredResult, ExecutionRequest};
use crate::runtime::QrtRuntime;

pub const SPLIT_SCHEMA_VERSION: u32 = 1;
pub const SPLIT_PARENT_VERSION: &str = "split-parent/1";
pub const MAX_SPLIT_CHILDREN: usize = 512;

/// Compiled layout/provenance. This is deliberately not a target identity: the
/// same backend target may compile a logical circuit with a different layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompiledLayout {
    pub compiled_hash: String,
    /// Logical qubit -> physical index.
    pub qubit_map: Vec<usize>,
    /// Logical clbit -> output position.
    pub clbit_map: Vec<usize>,
    pub output_bit_order: String,
    pub measurement_basis: String,
}

impl CompiledLayout {
    pub fn identity(circuit: &Circuit, compiled_hash: impl Into<String>) -> Self {
        Self {
            compiled_hash: compiled_hash.into(),
            qubit_map: (0..circuit.qubits).collect(),
            clbit_map: (0..circuit.clbits).collect(),
            output_bit_order: BIT_ORDER.to_string(),
            measurement_basis: "z".to_string(),
        }
    }

    pub fn validate(&self, circuit: &Circuit) -> Result<()> {
        if self.compiled_hash.len() != 64
            || !self.compiled_hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(RuntimeError::invalid(
                "compiled layout hash must be a 64-character hex digest",
            ));
        }
        validate_map(&self.qubit_map, circuit.qubits, "qubit")?;
        validate_map(&self.clbit_map, circuit.clbits, "clbit")?;
        if self.output_bit_order != BIT_ORDER {
            return Err(RuntimeError::invalid(format!(
                "unsupported output bit order '{}'",
                self.output_bit_order
            )));
        }
        if self.measurement_basis != "z" {
            return Err(RuntimeError::unsupported(format!(
                "split pooling supports Z-basis counts only, got '{}'",
                self.measurement_basis
            ))
            .with_detail("code", "INCOMPATIBLE_BASIS"));
        }
        Ok(())
    }

    pub fn output_mapping_hash(&self) -> String {
        hash_bytes(
            serde_json::to_string(&serde_json::json!({
                "qubit_map": self.qubit_map,
                "clbit_map": self.clbit_map,
                "output_bit_order": self.output_bit_order,
                "measurement_basis": self.measurement_basis,
            }))
            .unwrap_or_default()
            .as_bytes(),
        )
    }
}

fn validate_map(map: &[usize], dimension: usize, label: &str) -> Result<()> {
    if map.len() != dimension {
        return Err(RuntimeError::invalid(format!(
            "{label} mapping has {} entries for {dimension} logical {label}s",
            map.len()
        ))
        .with_detail("code", "INVALID_LOGICAL_MAPPING"));
    }
    let mut seen = BTreeSet::new();
    for entry in map {
        if *entry >= dimension || !seen.insert(*entry) {
            return Err(RuntimeError::invalid(format!(
                "{label} mapping is not a permutation of logical {label}s"
            ))
            .with_detail("code", "INVALID_LOGICAL_MAPPING"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildPlan {
    pub schema_version: u32,
    pub ordinal: usize,
    pub child_id: String,
    pub attempt_id: String,
    pub shots: u64,
    pub seed: u64,
    pub target: TargetIdentity,
    pub layout: CompiledLayout,
    pub identity_key: String,
    pub replayable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRevision {
    pub revision: u32,
    pub parent_id: String,
    pub note: String,
    pub child_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentSplitPlan {
    pub schema_version: u32,
    pub planner_version: String,
    pub parent_id: String,
    pub identity: ResultIdentity,
    pub parent_seed: u64,
    pub requested_shots: u64,
    pub reserved_shots: u64,
    pub children: Vec<ChildPlan>,
    pub revision: u32,
    pub revision_history: Vec<PlanRevision>,
    pub created_unix: u64,
    pub assumptions: Vec<String>,
}

/// Derive the pooled target identity from a compiled backend capability
/// snapshot. Compiled layout is intentionally not part of this value.
pub fn target_from_capabilities(caps: &BackendCapabilities) -> TargetIdentity {
    let noise = match caps.kind {
        qrt_core::BackendKind::Simulator => {
            if caps.methods.iter().any(|m| m.as_str() == "aer-noise") {
                "noisy_simulation"
            } else if caps.methods.iter().any(|m| m.as_str() == "aer-mps") {
                "approximate_simulation"
            } else {
                "ideal_simulation"
            }
        }
        qrt_core::BackendKind::Hardware => "hardware_stratum",
        qrt_core::BackendKind::Mock => "mock_fixture",
    };
    TargetIdentity {
        backend_id: caps.id.clone(),
        device_id: caps.device_id.clone(),
        result_semantics: "counts/z-basis".to_string(),
        noise_semantics: format!(
            "{noise}:{}",
            caps.methods
                .first()
                .map(|method| method.as_str())
                .unwrap_or("unknown")
        ),
        calibration_epoch: caps.calibration.epoch.clone(),
        evidence_class: caps.evidence_class.as_str().to_string(),
    }
}

pub struct SplitPlanInput<'a> {
    pub circuit: &'a Circuit,
    pub request: &'a ExecutionRequest,
    pub target: TargetIdentity,
    pub layout: CompiledLayout,
    pub child_shots: Vec<u64>,
    pub seed: u64,
    pub now_unix: u64,
    pub replayable: bool,
}

pub fn bindings_hash(request: &ExecutionRequest) -> String {
    hash_bytes(
        serde_json::to_string(&request.bindings)
            .unwrap_or_default()
            .as_bytes(),
    )
}

/// Deterministic domain-separated child seed. Distinct ordinals always produce
/// distinct streams; the attempt id is included so retries cannot silently reuse
/// a stream under a new logical child.
pub fn derive_child_seed(parent_seed: u64, ordinal: usize, attempt_id: &str) -> u64 {
    let digest = hash_bytes(
        format!("qrt-split-child-seed/v1:{parent_seed}:{ordinal}:{attempt_id}").as_bytes(),
    );
    let mut bytes = [0u8; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let start = index * 2;
        *byte = u8::from_str_radix(&digest[start..start + 2], 16).unwrap_or(0);
    }
    let seed = u64::from_be_bytes(bytes);
    // Mix in the ordinal once more so a hash prefix collision cannot repeat a
    // stream within one plan. The high bit is cleared because provider bridge
    // seeds are constrained to i64::MAX by the existing protocol.
    (seed ^ (ordinal as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) & 0x7FFF_FFFF_FFFF_FFFF
}

fn child_id(identity_key: &str, parent_seed: u64, ordinal: usize) -> String {
    let digest =
        hash_bytes(format!("qrt-split-child/v1:{identity_key}:{parent_seed}:{ordinal}").as_bytes());
    format!("child-{ordinal}-{}", &digest[..16])
}

fn attempt_id(identity_key: &str, parent_seed: u64, ordinal: usize) -> String {
    let digest = hash_bytes(
        format!("qrt-split-attempt/v1:{identity_key}:{parent_seed}:{ordinal}").as_bytes(),
    );
    format!("att-{}", &digest[..24])
}

fn parent_id(
    identity: &ResultIdentity,
    requested_shots: u64,
    children: &[(u64, u64, String)],
) -> Result<String> {
    Ok(hash_bytes(
        serde_json::to_string(&serde_json::json!({
            "schema": SPLIT_SCHEMA_VERSION,
            "planner": SPLIT_PARENT_VERSION,
            "identity": identity,
            "requested_shots": requested_shots,
            "children": children,
        }))?
        .as_bytes(),
    ))
}

pub fn plan_whole_shot_split(input: SplitPlanInput<'_>) -> Result<ParentSplitPlan> {
    let SplitPlanInput {
        circuit,
        request,
        target,
        layout,
        child_shots,
        seed,
        now_unix,
        replayable,
    } = input;
    let desired = match &request.desired {
        DesiredResult::Counts { shots } => *shots,
        DesiredResult::StateVector => {
            return Err(RuntimeError::unsupported(
                "an exact state vector is a single global object and cannot be split into shot jobs",
            )
            .with_detail("code", "STATEEVECTOR_SPLIT_REJECTED"));
        }
        DesiredResult::Expectation { .. } => {
            return Err(RuntimeError::unsupported(
                "expectation requests require a stratified observable contract, not raw count splitting",
            )
            .with_detail("code", "EXPECTATION_SPLIT_UNSUPPORTED"));
        }
    };
    if matches!(request.policy.allocation, AllocationPolicy::Single) {
        return Err(RuntimeError::invalid(
            "split planning requires an explicit split allocation policy",
        ));
    }
    if !matches!(
        request.policy.allocation,
        AllocationPolicy::Split | AllocationPolicy::NoiseAwareSplit
    ) {
        return Err(RuntimeError::unsupported(format!(
            "allocation '{}' is not a whole-shot split mode",
            request.policy.allocation.as_str()
        )));
    }
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "split planning requires a fully bound circuit",
        ));
    }
    layout.validate(circuit)?;
    target.validate()?;
    if target.result_semantics != "counts/z-basis" {
        return Err(RuntimeError::unsupported(format!(
            "target result semantics '{}' cannot be pooled as Z counts",
            target.result_semantics
        ))
        .with_detail("code", "INCOMPATIBLE_RESULT_SEMANTICS"));
    }
    if child_shots.is_empty() {
        return Err(RuntimeError::invalid(
            "split plan requires at least one child shot allocation",
        ));
    }
    if child_shots.len() > MAX_SPLIT_CHILDREN {
        return Err(RuntimeError::invalid(format!(
            "split plan has {} children, maximum {MAX_SPLIT_CHILDREN}",
            child_shots.len()
        ))
        .with_detail("code", "TOO_MANY_CHILDREN"));
    }
    let identity = ResultIdentity {
        circuit_hash: qrt_core::hash_circuit(circuit),
        parameter_binding_hash: bindings_hash(request),
        semantic_request_hash: semantic_request_hash(request)?,
        logical_qubits: circuit.qubits,
        logical_clbits: circuit.clbits,
        measurement_basis: layout.measurement_basis.clone(),
        output_bit_order: layout.output_bit_order.clone(),
        output_mapping_hash: layout.output_mapping_hash(),
        result_kind: "counts".to_string(),
        postselection: None,
        mitigation: "none".to_string(),
        target: target.clone(),
    };
    identity.validate()?;
    let mut total: u64 = 0;
    let mut seed_material = Vec::with_capacity(child_shots.len());
    for shots in &child_shots {
        if *shots == 0 {
            return Err(
                RuntimeError::invalid("each split child requires a positive shot count")
                    .with_detail("code", "ZERO_CHILD_SHOTS"),
            );
        }
        total = total.checked_add(*shots).ok_or_else(|| {
            RuntimeError::invalid("split shot total overflows u64")
                .with_detail("code", "SHOT_OVERFLOW")
        })?;
        seed_material.push(*shots);
    }
    if total != desired {
        return Err(RuntimeError::invalid(format!(
            "split child shots sum to {total}, requested {desired}; exact conservation is required"
        ))
        .with_detail("code", "SHOT_CONSERVATION"));
    }
    let identity_key = identity.pooling_key()?;
    let mut children = Vec::with_capacity(child_shots.len());
    let mut seen_seeds = BTreeSet::new();
    let mut seen_attempts = BTreeSet::new();
    for (ordinal, shots) in child_shots.iter().enumerate() {
        let child_id = child_id(&identity_key, seed, ordinal);
        let attempt_id = attempt_id(&identity_key, seed, ordinal);
        let child_seed = derive_child_seed(seed, ordinal, &attempt_id);
        if !seen_seeds.insert(child_seed) {
            return Err(RuntimeError::internal(
                "child seed derivation produced a duplicate stream",
            )
            .with_detail("code", "DUPLICATE_CHILD_SEED"));
        }
        if !seen_attempts.insert(attempt_id.clone()) {
            return Err(RuntimeError::internal(
                "child attempt derivation produced a duplicate attempt id",
            )
            .with_detail("code", "DUPLICATE_CHILD_ATTEMPT"));
        }
        children.push(ChildPlan {
            schema_version: SPLIT_SCHEMA_VERSION,
            ordinal,
            child_id,
            attempt_id,
            shots: *shots,
            seed: child_seed,
            target: target.clone(),
            layout: layout.clone(),
            identity_key: identity_key.clone(),
            replayable,
        });
    }
    let child_material: Vec<(u64, u64, String)> = children
        .iter()
        .map(|child| (child.shots, child.seed, child.attempt_id.clone()))
        .collect();
    let parent = parent_id(&identity, desired, &child_material)?;
    let plan = ParentSplitPlan {
        schema_version: SPLIT_SCHEMA_VERSION,
        planner_version: SPLIT_PARENT_VERSION.to_string(),
        parent_id: parent.clone(),
        identity,
        parent_seed: seed,
        requested_shots: desired,
        reserved_shots: total,
        children,
        revision: 1,
        revision_history: vec![PlanRevision {
            revision: 1,
            parent_id: parent,
            note: "initial whole-shot split plan".to_string(),
            child_ids: Vec::new(),
        }],
        created_unix: now_unix,
        assumptions: vec![
            "each child executes the complete bound circuit including in-shot feed-forward"
                .to_string(),
            "children are independent executions over the same logical result identity and noise stratum"
                .to_string(),
            "state-vector and gate-sequence fragments are never dispatched".to_string(),
            "distinct deterministic child seeds provide disjoint simulation streams".to_string(),
        ],
    };
    plan.validate()?;
    Ok(plan)
}

impl ParentSplitPlan {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != SPLIT_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported split plan schema version",
            ));
        }
        if self.planner_version != SPLIT_PARENT_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported split planner version",
            ));
        }
        self.identity.validate()?;
        if self.children.is_empty() || self.children.len() > MAX_SPLIT_CHILDREN {
            return Err(RuntimeError::invalid("split plan child count is invalid"));
        }
        let mut total: u64 = 0;
        let mut seen_children = BTreeSet::new();
        let mut seen_attempts = BTreeSet::new();
        let mut seen_seeds = BTreeSet::new();
        for (ordinal, child) in self.children.iter().enumerate() {
            if child.schema_version != SPLIT_SCHEMA_VERSION {
                return Err(RuntimeError::unsupported(
                    "unsupported child plan schema version",
                ));
            }
            if child.ordinal != ordinal {
                return Err(RuntimeError::invalid(
                    "child ordinal does not match its position",
                ));
            }
            if child.shots == 0 {
                return Err(RuntimeError::invalid("child shot count must be positive"));
            }
            if !seen_children.insert(child.child_id.clone()) {
                return Err(RuntimeError::invalid("duplicate child id in split plan")
                    .with_detail("code", "DUPLICATE_CHILD"));
            }
            if !seen_attempts.insert(child.attempt_id.clone()) {
                return Err(
                    RuntimeError::invalid("duplicate child attempt id in split plan")
                        .with_detail("code", "DUPLICATE_CHILD_ATTEMPT"),
                );
            }
            if !seen_seeds.insert(child.seed) {
                return Err(
                    RuntimeError::invalid("duplicate child seed stream in split plan")
                        .with_detail("code", "DUPLICATE_CHILD_SEED"),
                );
            }
            if child.target != self.identity.target {
                return Err(RuntimeError::invalid(
                    "child target differs from the parent target identity",
                )
                .with_detail("code", "TARGET_IDENTITY_MISMATCH"));
            }
            if child.layout.output_mapping_hash() != self.identity.output_mapping_hash
                || child.layout.measurement_basis != self.identity.measurement_basis
            {
                return Err(RuntimeError::invalid(
                    "child compiled layout differs from the parent result identity",
                )
                .with_detail("code", "LAYOUT_IDENTITY_MISMATCH"));
            }
            total = total
                .checked_add(child.shots)
                .ok_or_else(|| RuntimeError::invalid("split shot total overflow"))?;
        }
        if total != self.requested_shots || total != self.reserved_shots {
            return Err(
                RuntimeError::invalid("split plan shot totals are not conserved")
                    .with_detail("code", "SHOT_CONSERVATION"),
            );
        }
        if self.revision == 0 || self.revision_history.is_empty() {
            return Err(RuntimeError::invalid(
                "split plan must carry a nonempty revision history",
            ));
        }
        if self.revision_history.last().map(|entry| entry.revision) != Some(self.revision) {
            return Err(RuntimeError::invalid(
                "split plan revision does not match its history",
            ));
        }
        let child_material: Vec<(u64, u64, String)> = self
            .children
            .iter()
            .map(|child| (child.shots, child.seed, child.attempt_id.clone()))
            .collect();
        if parent_id(&self.identity, self.requested_shots, &child_material)? != self.parent_id {
            return Err(RuntimeError::invalid(
                "split parent id does not match its immutable child semantics",
            )
            .with_detail("code", "PARENT_ID_MISMATCH"));
        }
        Ok(())
    }

    pub fn hash(&self) -> Result<String> {
        self.validate()?;
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }

    pub fn child_requests(
        &self,
        base: &ExecutionRequest,
    ) -> Result<Vec<(ChildPlan, ExecutionRequest)>> {
        self.validate()?;
        if semantic_request_hash(base)? != self.identity.semantic_request_hash
            || bindings_hash(base) != self.identity.parameter_binding_hash
        {
            return Err(RuntimeError::invalid(
                "base request bindings/semantics differ from the split parent identity",
            )
            .with_detail("code", "BINDING_MISMATCH"));
        }
        let mut requests = Vec::with_capacity(self.children.len());
        for child in &self.children {
            let mut request = base.clone();
            request.desired = DesiredResult::Counts { shots: child.shots };
            request.seed = Some(child.seed);
            request.policy.allocation = AllocationPolicy::Single;
            request.backend = BackendSelection::Id {
                id: child.target.backend_id.clone(),
            };
            if !request.policy.backend_allowlist.is_empty()
                && !request
                    .policy
                    .backend_allowlist
                    .iter()
                    .any(|id| id == &child.target.backend_id)
            {
                return Err(RuntimeError::invalid(
                    "target backend is not in the parent request allowlist",
                )
                .with_detail("code", "TARGET_NOT_ALLOWED"));
            }
            request.policy.backend_allowlist = vec![child.target.backend_id.clone()];
            if request
                .policy
                .max_shots
                .map(|cap| cap < child.shots)
                .unwrap_or(false)
            {
                return Err(RuntimeError::budget(
                    "child shots exceed the request max_shots policy",
                ));
            }
            request.note = Some(format!(
                "whole-circuit split child {} attempt {} seed {}",
                child.child_id, child.attempt_id, child.seed
            ));
            request.validate(&qrt_core::Limits::default())?;
            requests.push((child.clone(), request));
        }
        Ok(requests)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildExecution {
    pub child: ChildPlan,
    pub selected_backend: String,
    pub observed_shots: u64,
    pub outcome: ExecutionOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitExecution {
    pub schema_version: u32,
    pub plan: ParentSplitPlan,
    pub plan_hash: String,
    pub children: Vec<ChildExecution>,
    pub pooled: PooledCounts,
    pub target: TargetIdentity,
}

fn verify_child_outcome(
    plan: &ParentSplitPlan,
    child: &ChildPlan,
    outcome: &ExecutionOutcome,
    request: &ExecutionRequest,
) -> Result<Counts> {
    outcome.validate()?;
    if outcome.provenance.input_hash != plan.identity.circuit_hash {
        return Err(RuntimeError::invalid(format!(
            "child '{}' reported a different circuit hash",
            child.child_id
        ))
        .with_detail("code", "CHILD_CIRCUIT_MISMATCH"));
    }
    if outcome.provenance.seed != Some(child.seed) {
        return Err(RuntimeError::invalid(format!(
            "child '{}' reported a different seed stream",
            child.child_id
        ))
        .with_detail("code", "CHILD_SEED_MISMATCH"));
    }
    if outcome.provenance.selected_backend != child.target.backend_id {
        return Err(RuntimeError::invalid(format!(
            "child '{}' ran on '{}', expected target '{}'",
            child.child_id, outcome.provenance.selected_backend, child.target.backend_id
        ))
        .with_detail("code", "CHILD_TARGET_MISMATCH"));
    }
    if let Some(compiled) = &outcome.provenance.compiled_hash {
        if compiled.len() != 64 || !compiled.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(RuntimeError::invalid(format!(
                "child '{}' reported an invalid compiled layout hash",
                child.child_id
            ))
            .with_detail("code", "CHILD_LAYOUT_MISMATCH"));
        }
    }
    if let Some(requested) = outcome.provenance.requested_shots {
        if requested != child.shots {
            return Err(RuntimeError::invalid(
                "child provenance requested shots disagree with the plan",
            ));
        }
    }
    if request.reserved_shots() != child.shots {
        return Err(RuntimeError::internal(
            "child request shot reservation disagrees with the plan",
        ));
    }
    match &outcome.result {
        ExecutionResult::Counts { counts } => {
            if counts.num_bits != plan.identity.logical_clbits {
                return Err(RuntimeError::invalid(
                    "child counts width differs from the logical clbit mapping",
                )
                .with_detail("code", "CHILD_BIT_MAPPING_MISMATCH"));
            }
            if counts.shots != child.shots || outcome.provenance.completed_shots != child.shots {
                return Err(RuntimeError::invalid(
                    "child completed fewer shots than requested; partial child cannot be pooled",
                )
                .with_detail("code", "PARTIAL_CHILD"));
            }
            Ok(counts.clone())
        }
        _ => Err(RuntimeError::invalid(
            "split child returned a non-counts result",
        )),
    }
}

/// Execute every child as a complete independent job through the common runtime,
/// verify each outcome against the immutable parent identity, then pool only
/// verified compatible counts.
pub fn execute_split(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    plan: &ParentSplitPlan,
    base_request: &ExecutionRequest,
    cancel: &CancelToken,
) -> Result<SplitExecution> {
    plan.validate()?;
    if qrt_core::hash_circuit(circuit) != plan.identity.circuit_hash {
        return Err(RuntimeError::invalid(
            "split plan circuit hash does not match the supplied circuit",
        )
        .with_detail("code", "CIRCUIT_HASH_MISMATCH"));
    }
    let requests = plan.child_requests(base_request)?;
    let mut children = Vec::with_capacity(requests.len());
    let mut strata = Vec::with_capacity(requests.len());
    for (child, request) in requests {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled(
                "split parent cancelled before dispatching every child",
            ));
        }
        let report = runtime.run(circuit, &request)?;
        let counts = verify_child_outcome(plan, &child, &report.outcome, &request)?;
        let stratum = CountStratum {
            identity: plan.identity.clone(),
            batch_id: child.child_id.clone(),
            requested_shots: child.shots,
            counts,
            verified: true,
            independent: true,
            bias: BiasStatus::Unknown,
            mitigation: MitigationStatus::None,
        };
        strata.push(stratum);
        children.push(ChildExecution {
            child,
            selected_backend: report.outcome.provenance.selected_backend.clone(),
            observed_shots: report.outcome.provenance.completed_shots,
            outcome: report.outcome,
        });
    }
    let pooled = pool_equivalent_counts(&strata, plan.requested_shots)?;
    Ok(SplitExecution {
        schema_version: SPLIT_SCHEMA_VERSION,
        plan: plan.clone(),
        plan_hash: plan.hash()?,
        children,
        pooled,
        target: plan.identity.target.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{DesiredResult, ExecutionRequest};
    use qrt_core::{Gate, Limits, Op};

    fn bell() -> Circuit {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        circuit
    }

    fn request(allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
        request.policy.allocation = allocation;
        request.seed = Some(99);
        request
    }

    fn target() -> TargetIdentity {
        TargetIdentity::ideal_local("local-statevector", Some("local-cpu".to_string()))
    }

    fn input<'a>(
        circuit: &'a Circuit,
        request: &'a ExecutionRequest,
        child_shots: Vec<u64>,
    ) -> SplitPlanInput<'a> {
        SplitPlanInput {
            circuit,
            request,
            target: target(),
            layout: CompiledLayout::identity(circuit, qrt_core::hash_circuit(circuit)),
            child_shots,
            seed: 12345,
            now_unix: 1_700_000_000,
            replayable: true,
        }
    }

    #[test]
    fn hundred_thousand_bell_plan_conserves_shots_and_seeds() {
        let circuit = bell();
        let request = request(AllocationPolicy::Split, 100_000);
        let plan =
            plan_whole_shot_split(input(&circuit, &request, vec![40_000, 50_000, 10_000])).unwrap();
        assert_eq!(plan.requested_shots, 100_000);
        assert_eq!(plan.reserved_shots, 100_000);
        assert_eq!(plan.children.len(), 3);
        assert_eq!(plan.children.iter().map(|c| c.shots).sum::<u64>(), 100_000);
        let seeds: BTreeSet<u64> = plan.children.iter().map(|c| c.seed).collect();
        assert_eq!(seeds.len(), 3);
        let attempts: BTreeSet<&str> = plan
            .children
            .iter()
            .map(|c| c.attempt_id.as_str())
            .collect();
        assert_eq!(attempts.len(), 3);
        plan.validate().unwrap();
        assert_eq!(plan.hash().unwrap().len(), 64);
    }

    #[test]
    fn statevector_exact_and_overflow_are_rejected() {
        let circuit = bell();
        let mut state = request(AllocationPolicy::Split, 10);
        state.desired = DesiredResult::StateVector;
        let error = plan_whole_shot_split(input(&circuit, &state, vec![10])).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("STATEEVECTOR_SPLIT_REJECTED")
        );

        let mut overflow = request(AllocationPolicy::Split, u64::MAX);
        overflow.seed = Some(1);
        let error =
            plan_whole_shot_split(input(&circuit, &overflow, vec![u64::MAX, 1])).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("SHOT_OVERFLOW")
        );

        let not_conserved = request(AllocationPolicy::Split, 100);
        let error =
            plan_whole_shot_split(input(&circuit, &not_conserved, vec![40, 50])).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("SHOT_CONSERVATION")
        );
    }

    #[test]
    fn duplicate_children_and_bad_mapping_are_rejected() {
        let circuit = bell();
        let request = request(AllocationPolicy::Split, 20);
        let mut plan = plan_whole_shot_split(input(&circuit, &request, vec![10, 10])).unwrap();
        plan.children[1].attempt_id = plan.children[0].attempt_id.clone();
        let error = plan.validate().unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("DUPLICATE_CHILD_ATTEMPT")
        );

        let mut bad_layout = CompiledLayout::identity(&circuit, qrt_core::hash_circuit(&circuit));
        bad_layout.clbit_map = vec![0, 0];
        assert_eq!(
            bad_layout
                .validate(&circuit)
                .unwrap_err()
                .details
                .get("code")
                .map(String::as_str),
            Some("INVALID_LOGICAL_MAPPING")
        );
        bad_layout.clbit_map = vec![0, 1];
        bad_layout.measurement_basis = "x".to_string();
        assert_eq!(
            bad_layout
                .validate(&circuit)
                .unwrap_err()
                .details
                .get("code")
                .map(String::as_str),
            Some("INCOMPATIBLE_BASIS")
        );
    }

    #[test]
    fn binding_mismatch_and_target_layout_mismatch_are_rejected() {
        let circuit = bell();
        let request = request(AllocationPolicy::Split, 10);
        let plan = plan_whole_shot_split(input(&circuit, &request, vec![10])).unwrap();
        let mut changed = request.clone();
        changed.bindings.insert("theta".to_string(), 0.3);
        let error = plan.child_requests(&changed).unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("BINDING_MISMATCH")
        );

        let mut different = plan.clone();
        different.children[0].target.noise_semantics = "noisy-other".to_string();
        let error = different.validate().unwrap_err();
        assert_eq!(
            error.details.get("code").map(String::as_str),
            Some("TARGET_IDENTITY_MISMATCH")
        );
    }

    #[test]
    fn dynamic_feed_forward_executes_inside_each_child() {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.measure(0, 0).unwrap();
        circuit
            .push_op(Op::conditional(0, true, Op::gate(Gate::X, &[1], vec![])))
            .unwrap();
        circuit.measure(1, 1).unwrap();
        let request = request(AllocationPolicy::Split, 200);
        let plan = plan_whole_shot_split(input(&circuit, &request, vec![80, 120])).unwrap();
        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let execution =
            execute_split(&runtime, &circuit, &plan, &request, &CancelToken::new()).unwrap();
        assert_eq!(execution.pooled.counts.shots, 200);
        assert_eq!(execution.children.len(), 2);
        // In-shot feed-forward must preserve the correlation 00 <-> 01 mapping:
        // measuring q0 and flipping q1 conditionally yields only 00 and 11.
        assert!(execution
            .pooled
            .counts
            .counts
            .keys()
            .all(|bits| bits == "00" || bits == "11"));
        assert_eq!(
            execution.children[0].outcome.provenance.seed,
            Some(plan.children[0].seed)
        );
    }
}
