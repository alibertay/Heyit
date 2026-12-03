//! HR305 per-slice resource/price checks.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::allocation::{
    solve_allocation, AllocationBackend, AllocationObjective, AllocationRequest,
};
use qrt_engine::backend::{MockBackend, MockFaults, Registry};
use qrt_engine::capabilities::{BackendCapabilities, BackendMethod};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

#[allow(clippy::too_many_arguments)]
fn backend(
    id: &str,
    resource: &str,
    activation: u64,
    per_shot: u64,
    minimum: u64,
    granularity: u64,
    max_shots: u64,
    max_jobs: u32,
) -> AllocationBackend {
    AllocationBackend {
        id: id.to_string(),
        resource_key: resource.to_string(),
        available: true,
        activation_microusd: activation,
        per_shot_microusd: per_shot,
        minimum_microusd: minimum,
        shot_granularity: granularity,
        min_shots: 1,
        max_shots_per_job: max_shots,
        max_jobs,
        concurrent_slots: max_jobs,
        queue_seconds: 0.0,
        seconds_per_shot: 0.0001,
        bias_abs: Some(0.0),
        uncertainty_per_shot: Some(1.0),
        statistical_source: "declared test".to_string(),
        price_fresh: true,
        time_known: true,
        quality_error: Some(0.01),
        quality_confidence: Some(0.95),
        quality_provenance: "declared test".to_string(),
        evidence_class: "synthetic_test_fixture".to_string(),
    }
}

fn request(total: u64, min: usize, max: Option<usize>, cap: Option<u64>) -> AllocationRequest {
    AllocationRequest {
        total_shots: total,
        objective: AllocationObjective::MinCost,
        allow_split: true,
        deadline_seconds: None,
        max_total_cost_microusd: cap,
        max_jobs: None,
        min_distinct_targets: min,
        max_distinct_targets: max,
    }
}

#[test]
fn exact_quote_matches_activation_minimum_and_granularity() {
    let backends = vec![
        backend("a", "ra", 100, 1, 1_000, 10, 100_000, 4),
        backend("b", "rb", 0, 5, 500, 100, 100_000, 4),
    ];
    let solution = solve_allocation(&request(10_000, 1, Some(2), None), &backends).unwrap();
    for slice in &solution.allocations {
        let backend = backends.iter().find(|b| b.id == slice.backend).unwrap();
        let jobs = slice.shots.div_ceil(backend.max_shots_per_job).max(1);
        let billable = slice.shots.div_ceil(backend.shot_granularity) * backend.shot_granularity;
        let expected = (backend.activation_microusd * jobs + backend.per_shot_microusd * billable)
            .max(backend.minimum_microusd * jobs);
        assert_eq!(slice.cost_microusd, expected, "{}", slice.backend);
        assert_eq!(slice.jobs, jobs);
        assert_eq!(slice.billable_shots, billable);
    }
}

#[test]
fn unknown_expired_and_granularity_edges_are_typed_and_never_zero() {
    let mut backends = vec![backend("a", "ra", 100, 1, 0, 10, 100_000, 1)];
    backends[0].price_fresh = false;
    let error = solve_allocation(&request(1_000, 1, Some(1), None), &backends).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("ALL_INFEASIBLE")
    );
    assert!(error
        .details
        .get("reasons")
        .map(|value| value.contains("UNKNOWN_OR_STALE_COST"))
        .unwrap_or(false));

    let fresh = vec![backend("a", "ra", 100, 1, 0, 10, 100_000, 1)];
    let error = solve_allocation(&request(1_005, 1, Some(1), None), &fresh).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("ALL_INFEASIBLE")
    );

    let error = solve_allocation(&request(1_000, 1, Some(1), Some(999)), &fresh).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("ALL_INFEASIBLE")
    );
}

#[test]
fn capacity_can_force_an_unequal_but_legal_shot_split() {
    let backends = vec![
        backend("wide", "rw", 0, 1, 0, 1, 100, 1),
        backend("narrow", "rn", 0, 1, 0, 1, 10, 1),
    ];
    let solution = solve_allocation(&request(100, 2, Some(2), None), &backends).unwrap();
    assert_eq!(solution.total_shots, 100);
    let narrow = solution
        .allocations
        .iter()
        .find(|slice| slice.backend == "narrow")
        .unwrap();
    let wide = solution
        .allocations
        .iter()
        .find(|slice| slice.backend == "wide")
        .unwrap();
    assert!(narrow.shots <= 10);
    assert_eq!(narrow.shots + wide.shots, 100);
    assert_ne!(narrow.shots, wide.shots);
}

#[test]
fn graph_nodes_carry_independently_checkable_slice_quotes() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let mut caps_a = BackendCapabilities::mock_with_id("mock-a", now, 2, 0.0, 8, 100_000);
    caps_a.cost.fixed_microusd = Some(1_000);
    caps_a.cost.minimum_microusd = Some(1_000);
    caps_a.cost.shot_granularity = Some(1);
    caps_a.methods = vec![BackendMethod::ReferenceStateVector];
    let mut caps_b = caps_a.clone();
    caps_b.id = "mock-b".to_string();
    caps_b.device_id = Some("mock-b".to_string());
    caps_b.cost.fixed_microusd = Some(0);
    caps_b.cost.minimum_microusd = Some(0);
    caps_b.cost.per_shot_microusd = Some(3);
    caps_b.methods = vec![BackendMethod::ReferenceStateVector];
    let registry = Registry::new(vec![
        Arc::new(MockBackend::new(caps_a.clone(), limits, MockFaults::default()).unwrap()),
        Arc::new(MockBackend::new(caps_b.clone(), limits, MockFaults::default()).unwrap()),
    ])
    .unwrap();
    let runtime = QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock));
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 1_000 });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec!["mock-a".to_string(), "mock-b".to_string()];
    request.policy.max_provider_cost_microusd = Some(100_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.seed = Some(3);
    let graph = runtime.plan_graph(&bell(), &request).unwrap();
    let mut quoted = 0u64;
    for node in graph.quantum_nodes() {
        let target = node.target.as_ref().unwrap();
        let caps = runtime
            .registry()
            .get(&target.engine)
            .unwrap()
            .capabilities()
            .clone();
        let jobs = node.shots.div_ceil(caps.max_shots).max(1);
        let billable = node.shots.div_ceil(caps.cost.shot_granularity.unwrap())
            * caps.cost.shot_granularity.unwrap();
        let expected = (caps.cost.fixed_microusd.unwrap() * jobs
            + caps.cost.per_shot_microusd.unwrap() * billable)
            .max(caps.cost.minimum_microusd.unwrap() * jobs);
        assert_eq!(node.estimated_cost_microusd, Some(expected));
        quoted = quoted.checked_add(expected).unwrap();
    }
    assert!(quoted <= request.policy.max_provider_cost_microusd.unwrap());
}

#[test]
fn alias_pool_does_not_multiply_slots() {
    let backends = vec![
        backend("alias-a", "one-pool", 0, 1, 0, 1, 100_000, 4),
        backend("alias-b", "one-pool", 0, 1, 0, 1, 100_000, 4),
    ];
    let error = solve_allocation(&request(100, 2, Some(2), None), &backends).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("ALL_INFEASIBLE")
    );
}
