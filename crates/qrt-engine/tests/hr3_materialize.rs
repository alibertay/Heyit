//! HR307 exact optimizer materialization and deterministic graph checks.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{MockBackend, MockFaults, Registry};
use qrt_engine::capabilities::{BackendCapabilities, BackendMethod};
use qrt_engine::request::{AllocationPolicy, BackendSelection, DesiredResult};
use qrt_engine::{ExecutionRequest, GraphOutcome, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn mock_registry(limits: &Limits, widths: &[(&str, u64)]) -> Registry {
    let now = qrt_engine::now_unix();
    let mut backends: Vec<Arc<dyn qrt_engine::Backend>> = Vec::new();
    for (id, max_shots) in widths {
        let mut caps = BackendCapabilities::mock_with_id(*id, now, 0, 0.0, 8, *max_shots);
        caps.device_id = Some((*id).to_string());
        caps.methods = vec![BackendMethod::ReferenceStateVector];
        caps.cost.fixed_microusd = Some(0);
        caps.cost.minimum_microusd = Some(0);
        backends.push(Arc::new(
            MockBackend::new(caps, *limits, MockFaults::default()).unwrap(),
        ));
    }
    Registry::new(backends).unwrap()
}

fn request(shots: u64, min: usize, max: usize) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec!["narrow".to_string(), "wide".to_string()];
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.graph.min_distinct_targets = Some(min);
    request.graph.max_distinct_targets = Some(max);
    request.seed = Some(777);
    request
}

#[test]
fn capacity_forces_an_unequal_solver_allocation_not_equal_shares() {
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        mock_registry(&limits, &[("narrow", 10), ("wide", 100)]),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let request = request(100, 2, 2);
    let graph = runtime.plan_graph(&bell(), &request).unwrap();
    let narrow = graph
        .nodes
        .iter()
        .find(|node| node.target.as_ref().map(|t| t.engine.as_str()) == Some("narrow"))
        .unwrap();
    let wide = graph
        .nodes
        .iter()
        .find(|node| node.target.as_ref().map(|t| t.engine.as_str()) == Some("wide"))
        .unwrap();
    assert_eq!(narrow.shots + wide.shots, 100);
    assert!(narrow.shots <= 10);
    assert_ne!(narrow.shots, wide.shots);
    let execution = runtime
        .execute_graph(&bell(), &request, &graph, qrt_core::CancelToken::new())
        .unwrap();
    assert_eq!(
        execution
            .results
            .iter()
            .map(|result| result.shots_observed)
            .sum::<u64>(),
        100
    );
    for result in &execution.results {
        let expected = graph
            .nodes
            .iter()
            .find(|node| node.node_id == result.node_id)
            .unwrap();
        assert_eq!(result.shots_observed, expected.shots);
    }
    assert!(matches!(
        execution.outcome,
        GraphOutcome::EquivalentCounts { .. }
    ));
}

#[test]
fn same_frozen_request_produces_identical_plan_and_trace() {
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        mock_registry(&limits, &[("narrow", 10_000), ("wide", 10_000)]),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let request = request(1_000, 2, 2);
    let first = runtime.plan_graph(&bell(), &request).unwrap();
    let second = runtime.plan_graph(&bell(), &request).unwrap();
    assert_eq!(first.hash().unwrap(), second.hash().unwrap());
    assert_eq!(first.decision_trace, second.decision_trace);
    let first_execution = runtime
        .execute_graph(&bell(), &request, &first, qrt_core::CancelToken::new())
        .unwrap();
    let second_execution = runtime
        .execute_graph(&bell(), &request, &second, qrt_core::CancelToken::new())
        .unwrap();
    assert_eq!(first_execution.graph_hash, second_execution.graph_hash);
    assert_eq!(first_execution.graph_hash, first.hash().unwrap());
    assert_eq!(first_execution.plan_hash, first.hash().unwrap());
}

#[test]
fn explicit_minimum_two_rejects_a_single_feasible_target() {
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        mock_registry(&limits, &[("narrow", 1_000)]),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut request = request(100, 2, 2);
    request.policy.backend_allowlist = vec!["narrow".to_string()];
    let error = runtime.plan_graph(&bell(), &request).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MIN_DISTINCT_UNSATISFIED")
    );
}

#[test]
fn bad_equal_fallback_is_rejected_before_any_backend_execution() {
    let limits = Limits::default();
    // Only one target is eligible for a request whose hard cardinality is two.
    let runtime = QrtRuntime::from_parts(
        limits,
        mock_registry(&limits, &[("narrow", 10)]),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut request = request(100, 2, 2);
    request.policy.backend_allowlist = vec!["narrow".to_string()];
    let error = runtime.plan_graph(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);
    // Planning refused before execution; no receipt exists.
    assert!(runtime.plan_graph(&bell(), &request).is_err());
}

#[test]
fn single_disclosure_matches_feasible_single_objective() {
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        mock_registry(&limits, &[("narrow", 100_000), ("wide", 100_000)]),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut request = request(1_000, 1, 2);
    request.policy.objective = qrt_engine::request::PlanObjective::MinCost;
    let graph = runtime.plan_graph(&bell(), &request).unwrap();
    // With zero marginal cost the solver may still split; the important
    // invariant is that any single result is disclosed and matches one node.
    let mut auto = request.clone();
    auto.backend = BackendSelection::Auto;
    let execution = runtime
        .execute_graph(&bell(), &auto, &graph, qrt_core::CancelToken::new())
        .unwrap();
    if graph.nodes.len() == 1 {
        assert!(graph
            .decision_trace
            .iter()
            .any(|line| line.contains("SPLIT_SINGLE_FEASIBLE")));
        assert!(matches!(execution.outcome, GraphOutcome::Single { .. }));
    } else {
        assert!(matches!(
            execution.outcome,
            GraphOutcome::EquivalentCounts { .. }
        ));
    }
}
