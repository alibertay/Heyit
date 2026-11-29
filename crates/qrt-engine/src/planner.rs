//! Deterministic baseline planner with hard-constraint filtering first and
//! transparent heuristic scoring second. Planning is pure: it never submits a
//! job, reserves provider money or mutates a ledger.

use serde::{Deserialize, Serialize};

use qrt_core::{
    hash_bytes, hash_circuit, BackendKind, Circuit, ErrorKind, ExecutionMode, Limits, MicroUsd,
    Result, RuntimeError,
};

use crate::backend::Registry;
use crate::capabilities::{BackendCapabilities, BackendMethod};
use crate::compiler::optimize;
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{BackendSelection, ExecutionRequest, PlanObjective};
use crate::time::unix_to_rfc3339;

pub const PLAN_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateEvaluation {
    pub backend: String,
    pub eligible: bool,
    pub method: Option<BackendMethod>,
    pub estimated_total_seconds: Option<f64>,
    pub estimated_cost_microusd: Option<u64>,
    pub rejection_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanReservation {
    pub memory_bytes: u64,
    pub wall_millis: u64,
    pub cost_microusd: u64,
    pub shots: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    pub schema_version: u32,
    pub input_hash: String,
    pub compiled_hash: String,
    pub request_fingerprint: String,
    pub backend: String,
    pub method: BackendMethod,
    pub mode: ExecutionMode,
    pub result_kind: String,
    pub seed: Option<u64>,
    pub compilation_steps: Vec<String>,
    pub resource: ResourceEstimate,
    pub reservation: PlanReservation,
    pub decision_reason: String,
    pub alternatives: Vec<CandidateEvaluation>,
    pub created_unix: u64,
    pub expires_unix: u64,
    pub snapshot_unix: u64,
    pub strategy: String,
    pub runtime_version: String,
}

impl ExecutionPlan {
    pub fn hash(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self)?;
        Ok(hash_bytes(&bytes))
    }

    pub fn is_expired(&self, now_unix: u64) -> bool {
        now_unix > self.expires_unix
    }

    pub fn mode_is_mock(&self) -> bool {
        matches!(self.mode, ExecutionMode::Mock)
    }

    pub fn estimated_total_seconds(&self) -> Option<f64> {
        self.resource
            .estimated_queue_seconds
            .map(|q| q + self.resource.estimated_cpu_seconds)
    }
}

#[derive(Debug, Clone)]
pub struct Planner {
    pub model: CostModel,
    pub limits: Limits,
    pub plan_ttl_seconds: u64,
}

impl Planner {
    pub fn new(limits: Limits) -> Self {
        Self {
            model: CostModel::default(),
            limits,
            plan_ttl_seconds: 300,
        }
    }

    pub fn plan(
        &self,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<ExecutionPlan> {
        circuit.validate(&self.limits)?;
        request.validate(&self.limits)?;
        if !circuit.is_fully_bound() {
            return Err(RuntimeError::invalid(
                "request must be bound before planning",
            ));
        }
        validate_result_semantics(circuit, request)?;
        if request.reserved_shots() > request.policy.shot_budget(&self.limits) {
            return Err(RuntimeError::budget(
                "requested shots exceed the policy shot budget",
            ));
        }
        let compiled = optimize(circuit, &self.limits)?;
        let compiled_hash = hash_circuit(&compiled.circuit);
        let forced = request.backend.id().map(str::to_string);
        let allowlist = &request.policy.backend_allowlist;
        let mut alternatives = Vec::new();
        let mut eligible: Vec<(String, ResourceEstimate, f64)> = Vec::new();

        for backend in registry.list() {
            let caps = backend.capabilities();
            let id = caps.id.clone();
            let mut rejection: Option<RuntimeError> = None;
            if !backend.availability().available {
                rejection = Some(RuntimeError::backend_unavailable(format!(
                    "backend unavailable: {}",
                    backend.availability().reason
                )));
            } else if caps.is_stale(now_unix) {
                rejection = Some(RuntimeError::backend_unavailable(format!(
                    "capability snapshot for {} is stale",
                    caps.id
                )));
            } else if !allowlist.is_empty() && !allowlist.iter().any(|allowed| allowed == &id) {
                rejection = Some(RuntimeError::unsupported(
                    "backend is not in the request allowlist",
                ));
            }
            let mut estimate = None;
            if rejection.is_none() {
                match backend.supports(&compiled.circuit, request, &self.limits) {
                    Ok(()) => match backend.estimate(
                        &compiled.circuit,
                        request,
                        &self.limits,
                        &self.model,
                    ) {
                        Ok(est) => {
                            if let Err(reason) = self.check_estimate(caps, &est, request) {
                                rejection = Some(reason);
                            } else {
                                estimate = Some(est);
                            }
                        }
                        Err(e) => rejection = Some(e),
                    },
                    Err(e) => rejection = Some(e),
                }
            }
            match estimate {
                Some(est) => {
                    let score = match request.policy.objective {
                        PlanObjective::MinTime => est
                            .estimated_queue_seconds
                            .map(|q| q + est.estimated_cpu_seconds),
                        PlanObjective::MinCost => {
                            est.estimated_cost_microusd.map(|c| c as f64 / 1_000_000.0)
                        }
                    };
                    alternatives.push(CandidateEvaluation {
                        backend: id.clone(),
                        eligible: true,
                        method: Some(est.method),
                        estimated_total_seconds: est
                            .estimated_queue_seconds
                            .map(|q| q + est.estimated_cpu_seconds),
                        estimated_cost_microusd: est.estimated_cost_microusd,
                        rejection_reason: None,
                    });
                    if let Some(score) = score {
                        eligible.push((id, est, score));
                    } else if forced.as_deref() == Some(id.as_str()) {
                        // Forced selection may proceed with unknown ranking data,
                        // but the unknown is preserved in the plan.
                        eligible.push((id, est, f64::INFINITY));
                    } else if let Some(last) = alternatives.last_mut() {
                        last.eligible = false;
                        last.rejection_reason = Some(
                            "queue time unknown; cannot rank by time (use min-cost objective or force the backend)"
                                .to_string(),
                        );
                    }
                }
                None => {
                    let reason = rejection
                        .as_ref()
                        .map(|e| e.message.clone())
                        .unwrap_or_else(|| "not eligible".to_string());
                    alternatives.push(CandidateEvaluation {
                        backend: id,
                        eligible: false,
                        method: None,
                        estimated_total_seconds: None,
                        estimated_cost_microusd: None,
                        rejection_reason: Some(reason),
                    });
                }
            }
        }

        let selected = if let Some(forced) = &forced {
            let candidate = alternatives
                .iter()
                .find(|c| &c.backend == forced)
                .ok_or_else(|| {
                    RuntimeError::backend_unavailable(format!(
                        "requested backend '{forced}' is not registered"
                    ))
                })?;
            if !candidate.eligible {
                return Err(RuntimeError::backend_unavailable(format!(
                    "requested backend '{forced}' is not eligible: {}",
                    candidate
                        .rejection_reason
                        .clone()
                        .unwrap_or_else(|| "unknown reason".to_string())
                ))
                .with_detail("backend", forced.clone()));
            }
            eligible
                .iter()
                .find(|(id, _, _)| id == forced)
                .ok_or_else(|| {
                    RuntimeError::backend_unavailable("forced backend has no usable estimate")
                })?
                .clone()
        } else {
            eligible
                .into_iter()
                .min_by(|a, b| {
                    let objective = request.policy.objective;
                    let first = match objective {
                        PlanObjective::MinTime => {
                            a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal)
                        }
                        PlanObjective::MinCost => {
                            a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal)
                        }
                    };
                    first
                        .then_with(|| {
                            a.1.estimated_cost_microusd
                                .unwrap_or(u64::MAX)
                                .cmp(&b.1.estimated_cost_microusd.unwrap_or(u64::MAX))
                        })
                        .then_with(|| a.0.cmp(&b.0))
                })
                .ok_or_else(|| {
                    let detail = alternatives
                        .iter()
                        .filter(|c| !c.eligible)
                        .map(|c| {
                            format!(
                                "{}: {}",
                                c.backend,
                                c.rejection_reason.as_deref().unwrap_or("ineligible")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    RuntimeError::backend_unavailable(format!(
                        "no eligible backend for this request ({detail})"
                    ))
                    .with_detail("rejected", detail)
                })?
        };

        let backend = registry.get(&selected.0).ok_or_else(|| {
            RuntimeError::internal("selected backend disappeared from the registry")
        })?;
        let caps = backend.capabilities();
        let memory_bytes = selected
            .1
            .state_bytes
            .or(selected.1.tableau_bytes)
            .unwrap_or(0);
        let wall_millis = ((selected.1.estimated_cpu_seconds
            + selected.1.estimated_queue_seconds.unwrap_or(0.0))
            * 1000.0)
            .ceil()
            .max(1.0) as u64;
        let cost_microusd = selected.1.estimated_cost_microusd.unwrap_or(0);
        let mode = match caps.kind {
            BackendKind::Simulator => {
                if caps.methods.iter().any(|m| m.as_str() == "aer-noise") {
                    ExecutionMode::NoisySimulation
                } else if caps.methods.iter().any(|m| m.as_str() == "aer-mps") {
                    ExecutionMode::ApproximateSimulation
                } else {
                    ExecutionMode::IdealSimulation
                }
            }
            BackendKind::Mock => ExecutionMode::Mock,
            BackendKind::Hardware => ExecutionMode::Hardware,
        };
        let requested = request.backend.id().unwrap_or("auto").to_string();
        let decision_reason = format!(
            "selected '{}' (method {}) under {:?} objective; requested backend '{}'; {} eligible alternative(s); hard constraints checked before scoring",
            caps.id,
            selected.1.method.as_str(),
            request.policy.objective,
            requested,
            alternatives.iter().filter(|c| c.eligible).count().saturating_sub(1)
        );
        let strategy = match request.backend {
            BackendSelection::Auto => match request.policy.objective {
                PlanObjective::MinTime => "first-eligible/min-estimated-time baseline".to_string(),
                PlanObjective::MinCost => "min-estimated-cost baseline".to_string(),
            },
            BackendSelection::Id { .. } => "forced-backend".to_string(),
        };
        let plan = ExecutionPlan {
            schema_version: PLAN_SCHEMA_VERSION,
            input_hash: hash_circuit(circuit),
            compiled_hash,
            request_fingerprint: request.fingerprint()?,
            backend: caps.id.clone(),
            method: selected.1.method,
            mode,
            result_kind: request.desired.kind().to_string(),
            seed: request.seed,
            compilation_steps: compiled.steps.clone(),
            resource: selected.1.clone(),
            reservation: PlanReservation {
                memory_bytes,
                wall_millis,
                cost_microusd,
                shots: selected.1.shots_reserved,
            },
            decision_reason,
            alternatives,
            created_unix: now_unix,
            expires_unix: now_unix.saturating_add(self.plan_ttl_seconds),
            snapshot_unix: caps.snapshot_unix,
            strategy,
            runtime_version: qrt_core::RUNTIME_VERSION.to_string(),
        };
        Ok(plan)
    }

    fn check_estimate(
        &self,
        caps: &BackendCapabilities,
        est: &ResourceEstimate,
        request: &ExecutionRequest,
    ) -> Result<()> {
        if est.state_bytes.is_none() && est.tableau_bytes.is_none() {
            return Err(RuntimeError::budget(
                "backend did not produce a memory estimate",
            ));
        }
        if !est.estimated_cpu_seconds.is_finite() || est.estimated_cpu_seconds < 0.0 {
            return Err(RuntimeError::internal("invalid CPU estimate"));
        }
        let required_memory = est.state_bytes.or(est.tableau_bytes).unwrap_or(0);
        let budget = request.policy.memory_budget(&self.limits);
        if required_memory > budget {
            return Err(RuntimeError::budget(format!(
                "estimated memory {} bytes exceeds policy budget {}",
                required_memory, budget
            )));
        }
        if let Some(cap) = request.policy.max_provider_cost_microusd {
            match est.estimated_cost_microusd {
                Some(cost) if cost <= cap => {}
                Some(cost) => {
                    return Err(RuntimeError::budget(format!(
                        "estimated provider cost {cost} micro-USD exceeds cap {cap}"
                    )))
                }
                None => {
                    return Err(RuntimeError::budget(
                        "provider cost is unknown; a hard budget cannot be guaranteed",
                    ))
                }
            }
        }
        if matches!(caps.kind, BackendKind::Hardware) && est.estimated_cost_microusd.is_none() {
            return Err(RuntimeError::budget(
                "hardware backend has unknown cost; refusing to plan external spend",
            ));
        }
        if let Some(deadline) = request.policy.max_wall_seconds {
            match est.estimated_queue_seconds {
                Some(queue) => {
                    let total = queue + est.estimated_cpu_seconds;
                    if total > deadline as f64 {
                        return Err(RuntimeError::timeout(format!(
                            "estimated wall time {:.3}s exceeds deadline {deadline}s",
                            total
                        )));
                    }
                }
                None => {
                    return Err(RuntimeError::timeout(
                        "queue time is unknown; cannot guarantee the wall deadline",
                    ))
                }
            }
        }
        Ok(())
    }

    /// Revalidate an executable plan against the current registry and request.
    /// Expired plans, changed circuits/requests, changed snapshots and newly
    /// violated hard constraints are rejected before dispatch.
    pub fn revalidate(
        &self,
        plan: &ExecutionPlan,
        registry: &Registry,
        circuit: &Circuit,
        request: &ExecutionRequest,
        now_unix: u64,
    ) -> Result<()> {
        if plan.schema_version != PLAN_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported("unsupported plan schema version"));
        }
        if plan.is_expired(now_unix) {
            return Err(RuntimeError::timeout(format!(
                "execution plan expired at {}",
                unix_to_rfc3339(plan.expires_unix)
            )));
        }
        if hash_circuit(circuit) != plan.input_hash {
            return Err(RuntimeError::invalid(
                "plan input hash does not match the supplied circuit",
            ));
        }
        if request.fingerprint()? != plan.request_fingerprint {
            return Err(RuntimeError::invalid(
                "plan request fingerprint does not match the supplied request",
            ));
        }
        if request.seed != plan.seed {
            return Err(RuntimeError::invalid(
                "plan seed does not match the supplied request",
            ));
        }
        let compiled = optimize(circuit, &self.limits)?;
        if hash_circuit(&compiled.circuit) != plan.compiled_hash {
            return Err(RuntimeError::invalid(
                "plan compiled hash does not match deterministic compilation",
            ));
        }
        let backend = registry.get(&plan.backend).ok_or_else(|| {
            RuntimeError::backend_unavailable("planned backend is no longer registered")
        })?;
        if !backend.availability().available {
            return Err(RuntimeError::backend_unavailable(format!(
                "planned backend unavailable: {}",
                backend.availability().reason
            )));
        }
        let caps = backend.capabilities();
        if caps.snapshot_unix != plan.snapshot_unix {
            return Err(RuntimeError::backend_unavailable(
                "capability snapshot changed since planning; replan required",
            ));
        }
        if caps.is_stale(now_unix) {
            return Err(RuntimeError::backend_unavailable(
                "capability snapshot is stale; refresh metadata before execution",
            ));
        }
        if caps.id != plan.backend || !caps.methods.contains(&plan.method) {
            return Err(RuntimeError::backend_unavailable(
                "planned backend method is no longer available",
            ));
        }
        if !caps.supports_result(&plan.result_kind) {
            return Err(RuntimeError::unsupported(
                "planned result kind is no longer supported",
            ));
        }
        backend.supports(&compiled.circuit, request, &self.limits)?;
        let estimate = backend.estimate(&compiled.circuit, request, &self.limits, &self.model)?;
        self.check_estimate(caps, &estimate, request)?;
        let required_memory = estimate.state_bytes.or(estimate.tableau_bytes).unwrap_or(0);
        if required_memory > plan.reservation.memory_bytes {
            return Err(RuntimeError::budget(
                "plan reservation no longer covers the updated memory estimate; replan required",
            ));
        }
        Ok(())
    }

    /// Estimate provider spend for display. Unknown remains unknown; this is not
    /// a charge and never triggers external work.
    pub fn estimated_cost(
        &self,
        registry: &Registry,
        backend_id: &str,
        shots: u64,
    ) -> Result<Option<MicroUsd>> {
        let backend = registry.get(backend_id).ok_or_else(|| {
            RuntimeError::backend_unavailable(format!("backend '{backend_id}' is not registered"))
        })?;
        Ok(backend.capabilities().estimated_cost(shots))
    }

    pub fn error_kind_for_no_backend(err: &RuntimeError) -> ErrorKind {
        err.kind
    }
}

/// Validate result semantics before backend enumeration so invalid requests get
/// the correct typed error instead of being disguised as "no eligible backend".
fn validate_result_semantics(circuit: &Circuit, request: &ExecutionRequest) -> Result<()> {
    use crate::request::{DesiredResult, EstimationMode};
    match &request.desired {
        DesiredResult::Counts { .. } => {
            if circuit.clbits == 0 || !circuit.has_measurements() {
                return Err(RuntimeError::invalid(
                    "counts require explicit measurement operations (or an explicit measure_all)",
                ));
            }
        }
        DesiredResult::Expectation {
            observable,
            estimation,
        } => {
            if observable.num_qubits != circuit.qubits {
                return Err(RuntimeError::invalid(
                    "observable width does not match circuit width",
                ));
            }
            for instruction in &circuit.instructions {
                match instruction.op {
                    qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "expectation requests require a unitary preparation circuit without measurement, reset or classical control",
                        ))
                    }
                }
            }
            if let EstimationMode::FixedShot { shots, confidence } = estimation {
                if *shots == 0 || !(*confidence > 0.0 && *confidence < 1.0) {
                    return Err(RuntimeError::invalid(
                        "fixed-shot confidence and shot count are invalid",
                    ));
                }
            }
        }
        DesiredResult::StateVector => {
            for instruction in &circuit.instructions {
                match instruction.op {
                    qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "state-vector requests require a unitary-only circuit",
                        ))
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, MockBackend, MockFaults, Registry};
    use crate::capabilities::BackendCapabilities;
    use crate::request::{
        BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionRequest,
        PlanObjective,
    };
    use qrt_core::{Gate, PauliSum};
    use std::sync::Arc;

    fn now() -> u64 {
        1_700_000_000
    }

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    fn counts_request(shots: u64) -> ExecutionRequest {
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots });
        req.seed = Some(42);
        req
    }

    fn local_registry() -> Registry {
        Registry::local(&Limits::default(), now()).unwrap()
    }

    #[test]
    fn planner_selects_an_eligible_local_backend_and_explains() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let plan = planner
            .plan(&registry, &bell(), &counts_request(100), now())
            .unwrap();
        assert_eq!(plan.result_kind, "counts");
        assert_eq!(plan.seed, Some(42));
        assert!(!plan.is_expired(now()));
        assert!(plan.alternatives.len() >= 2);
        assert!(plan
            .alternatives
            .iter()
            .any(|c| c.eligible && c.backend == plan.backend));
        assert!(plan.decision_reason.contains(&plan.backend));
        assert_eq!(plan.hash().unwrap().len(), 64);
        let again = planner
            .plan(&registry, &bell(), &counts_request(100), now())
            .unwrap();
        assert_eq!(plan.hash().unwrap(), again.hash().unwrap());
    }

    #[test]
    fn forced_backend_is_honored_and_unknown_backends_fail() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(50);
        req.backend = BackendSelection::Id {
            id: "local-stabilizer".to_string(),
        };
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "local-stabilizer");
        assert_eq!(plan.method, crate::capabilities::BackendMethod::Stabilizer);
        let mut missing = counts_request(50);
        missing.backend = BackendSelection::Id {
            id: "does-not-exist".to_string(),
        };
        let err = planner
            .plan(&registry, &bell(), &missing, now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn hardware_mode_never_uses_a_simulator() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(10);
        req.policy.mode = ExecutionModePolicy::Hardware;
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn allowlist_is_a_hard_constraint() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut req = counts_request(10);
        req.policy.backend_allowlist = vec!["not-registered".to_string()];
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn stale_capabilities_are_never_selected() {
        let old = now() - 100_000;
        let limits = Limits::default();
        let backend = crate::backend::LocalStateVectorBackend::new(limits, old).unwrap();
        let registry = Registry::new(vec![Arc::new(backend)]).unwrap();
        let planner = Planner::new(limits);
        let err = planner
            .plan(&registry, &bell(), &counts_request(10), now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn memory_budget_rejects_infeasible_circuits() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut c = Circuit::new(12, 12);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_rotation(Gate::Rz, 0, qrt_core::Expr::constant(0.1).unwrap())
            .unwrap();
        c.measure_all().unwrap();
        let mut req = counts_request(10);
        req.policy.max_memory_bytes = Some(1024);
        let err = planner.plan(&registry, &c, &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    fn mock_backend(
        limits: &Limits,
        id: &str,
        per_shot: u64,
        queue: f64,
        cost_known: bool,
    ) -> Arc<dyn Backend> {
        let mut caps = BackendCapabilities::mock_with_id(id, now(), per_shot, queue, 8, 1000);
        if !cost_known {
            caps.cost.per_shot_microusd = None;
        }
        Arc::new(MockBackend::new(caps, *limits, MockFaults::default()).unwrap())
    }

    #[test]
    fn min_cost_prefers_the_cheaper_mock_and_unknown_cost_fails_closed() {
        let limits = Limits::small_for_tests();
        let registry = Registry::new(vec![
            mock_backend(&limits, "mock-a", 10, 0.01, true),
            mock_backend(&limits, "mock-b", 1, 0.02, true),
        ])
        .unwrap();
        let planner = Planner::new(limits);
        let mut req = counts_request(100);
        req.policy.backend_allowlist = vec!["mock-a".to_string(), "mock-b".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        req.policy.objective = PlanObjective::MinCost;
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "mock-b");
        assert!(plan.mode_is_mock());

        let registry_unknown =
            Registry::new(vec![mock_backend(&limits, "mock-a", 10, 0.01, false)]).unwrap();
        let mut req_unknown = counts_request(100);
        req_unknown.policy.backend_allowlist = vec!["mock-a".to_string()];
        req_unknown.policy.max_provider_cost_microusd = Some(1_000_000);
        req_unknown.policy.objective = PlanObjective::MinCost;
        let err = planner
            .plan(&registry_unknown, &bell(), &req_unknown, now())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
    }

    #[test]
    fn unknown_queue_rejects_time_objective_but_forced_backend_reports_unknown() {
        let limits = Limits::small_for_tests();
        let mut caps = BackendCapabilities::mock_with_id("mock-x", now(), 0, 0.0, 8, 1000);
        caps.queue.known = false;
        caps.queue.estimate_seconds = None;
        let registry = Registry::new(vec![Arc::new(
            MockBackend::new(caps, limits, MockFaults::default()).unwrap(),
        )])
        .unwrap();
        let planner = Planner::new(limits);
        let mut req = counts_request(10);
        req.policy.backend_allowlist = vec!["mock-x".to_string()];
        req.policy.max_provider_cost_microusd = Some(1_000_000);
        let err = planner.plan(&registry, &bell(), &req, now()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::BackendUnavailable);
        req.policy.objective = PlanObjective::MinCost;
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        assert_eq!(plan.backend, "mock-x");
        assert!(plan.resource.estimated_queue_seconds.is_none());
    }

    #[test]
    fn revalidation_detects_expiry_seed_and_changed_circuits() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let req = counts_request(10);
        let plan = planner.plan(&registry, &bell(), &req, now()).unwrap();
        planner
            .revalidate(&plan, &registry, &bell(), &req, now() + 1)
            .unwrap();
        assert!(planner
            .revalidate(&plan, &registry, &bell(), &req, now() + 1000)
            .is_err());
        let mut changed = req.clone();
        changed.seed = Some(43);
        let err = planner
            .revalidate(&plan, &registry, &bell(), &changed, now() + 1)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
        let mut other = bell();
        other.add_gate(Gate::X, &[0]).unwrap();
        assert!(planner
            .revalidate(&plan, &registry, &other, &req, now() + 1)
            .is_err());
    }

    #[test]
    fn adaptive_expectation_plan_reserves_max_shots() {
        let registry = local_registry();
        let planner = Planner::new(Limits::default());
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("Z", 1, None).unwrap(),
            estimation: EstimationMode::Adaptive {
                epsilon: 0.05,
                confidence: 0.95,
                max_shots: 5000,
                min_shots: 100,
                max_looks: 8,
            },
        });
        let plan = planner.plan(&registry, &c, &req, now()).unwrap();
        assert_eq!(plan.reservation.shots, 5000);
        assert_eq!(plan.backend, "local-statevector");
        assert_eq!(plan.resource.estimated_cost_microusd, Some(0));
    }
}
