//! HR213-HR215, HR217: eligible target set, solver wiring, exact child
//! materialization and graph revalidation.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{
    LocalStabilizerBackend, LocalStateVectorBackend, MockBackend, MockFaults, Registry,
};
use qrt_engine::capabilities::BackendCapabilities;
use qrt_engine::request::{AllocationPolicy, BackendSelection, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn runtime(limits: Limits) -> QrtRuntime {
    let now = qrt_engine::now_unix();
    QrtRuntime::from_parts(
        limits,
        Registry::new(vec![
            Arc::new(LocalStateVectorBackend::new(limits, now).unwrap()),
            Arc::new(LocalStabilizerBackend::new(limits, now).unwrap()),
        ])
        .unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    )
}

fn split_request(shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.seed = Some(20261201);
    request
}

#[test]
fn stale_and_ineligible_candidates_are_excluded_before_the_solver() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let mut stale = BackendCapabilities::mock_with_id("mock-stale", 0, 0, 0.0, 8, 1000);
    stale.snapshot_ttl_seconds = 1;
    let stale = Arc::new(MockBackend::new(stale, limits, MockFaults::default()).unwrap())
        as Arc<dyn qrt_engine::Backend>;
    let runtime = QrtRuntime::from_parts(
        limits,
        Registry::new(vec![
            Arc::new(LocalStateVectorBackend::new(limits, now).unwrap()),
            Arc::new(LocalStabilizerBackend::new(limits, now).unwrap()),
            stale,
        ])
        .unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut request = split_request(1000);
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
        "mock-stale".to_string(),
    ];
    request.policy.max_provider_cost_microusd = Some(10_000);
    let graph = runtime.plan_graph(&bell(), &request).unwrap();
    assert!(graph
        .quantum_nodes()
        .all(|node| node.target.as_ref().unwrap().engine != "mock-stale"));

    request.graph.min_distinct_targets = Some(4);
    request.graph.max_distinct_targets = Some(4);
    let error = runtime.plan_graph(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MIN_DISTINCT_UNSATISFIED")
    );
}

#[test]
fn hundred_thousand_shot_graph_materializes_solver_slices_exactly() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let request = split_request(100_000);
    let graph = runtime.plan_graph(&bell(), &request).unwrap();
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(
        graph.nodes.iter().map(|node| node.shots).sum::<u64>(),
        100_000
    );
    assert_eq!(graph.distinct_resource_keys().len(), 2);
    let seeds = graph
        .nodes
        .iter()
        .map(|node| node.seed)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(seeds.len(), 2);
    assert!(graph
        .nodes
        .iter()
        .all(|node| node.compiled_hash.len() == 64 && node.attempt_id.starts_with("att-")));
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    assert_eq!(
        execution
            .results
            .iter()
            .map(|result| result.shots_observed)
            .sum::<u64>(),
        100_000
    );
    for (node, result) in graph.nodes.iter().zip(execution.results.iter()) {
        assert_eq!(node.node_id, result.node_id);
        assert_eq!(node.shots, result.shots_requested);
        assert_eq!(node.seed, result.seed);
        assert_eq!(
            node.compiled_hash,
            result
                .outcome
                .as_ref()
                .unwrap()
                .provenance
                .compiled_hash
                .clone()
                .unwrap()
        );
    }
}

#[test]
fn manual_single_target_split_is_explicit_and_revalidates_request_binding() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();
    let mut request = split_request(500);
    request.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.graph.min_distinct_targets = Some(1);
    request.graph.max_distinct_targets = Some(1);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.nodes[0].shots, 500);
    let original_hash = graph.hash().unwrap();
    let mut tampered = graph.clone();
    tampered.nodes[0].shots = 499;
    assert!(tampered.validate().is_err());
    let mut rehashed = graph.clone();
    rehashed.decision_trace.push("injected".to_string());
    let error = qrt_engine::revalidate_execution_graph_against_hash(
        &runtime,
        &circuit,
        &rehashed,
        &request,
        Some(&original_hash),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("PLAN_HASH_MISMATCH")
    );
    let mut changed = request.clone();
    changed.seed = Some(7);
    let error =
        qrt_engine::revalidate_execution_graph(&runtime, &circuit, &graph, &changed).unwrap_err();
    assert!(
        error.message.contains("fingerprint") || error.message.contains("seed"),
        "unexpected error: {error:?}"
    );
    let mut graph_request = request.clone();
    graph_request.graph.adaptive_epsilon = Some(0.1);
    let error = qrt_engine::revalidate_execution_graph(&runtime, &circuit, &graph, &graph_request)
        .unwrap_err();
    assert!(
        error.message.contains("fingerprint"),
        "unexpected error: {error:?}"
    );
}
