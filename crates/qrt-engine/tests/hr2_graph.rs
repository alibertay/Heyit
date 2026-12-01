use std::collections::BTreeMap;
use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{
    LocalStabilizerBackend, LocalStateVectorBackend, MockBackend, MockFaults, Registry,
};
use qrt_engine::capabilities::BackendCapabilities;
use qrt_engine::request::{AllocationPolicy, BackendSelection, DesiredResult};
use qrt_engine::{ExecutionRequest, GraphOutcome, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn ideal_registry(limits: &Limits) -> Registry {
    let now = qrt_engine::now_unix();
    Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(*limits, now).unwrap()),
        Arc::new(LocalStabilizerBackend::new(*limits, now).unwrap()),
    ])
    .unwrap()
}

fn request(allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = allocation;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.policy.max_provider_cost_microusd = Some(0);
    request.seed = Some(20261201);
    request
}

fn runtime_with(registry: Registry, limits: Limits) -> QrtRuntime {
    QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock))
}

#[test]
fn automatic_split_uses_multiple_real_local_engines_and_conserves_shots() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Split, 10_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    assert_eq!(graph.mode, AllocationPolicy::Split);
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(
        graph.nodes.iter().map(|node| node.shots).sum::<u64>(),
        10_000
    );
    assert_eq!(graph.distinct_resource_keys().len(), 2);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::EquivalentCounts { pooled } = &execution.outcome else {
        panic!("expected equivalent counts");
    };
    assert_eq!(pooled.counts.shots, 10_000);
    assert_eq!(execution.results.len(), 2);
    assert_eq!(
        execution
            .results
            .iter()
            .map(|result| result.shots_observed)
            .sum::<u64>(),
        10_000
    );
    let targets = execution
        .results
        .iter()
        .filter_map(|result| result.target.as_ref().map(|target| target.engine.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(targets.len(), 2);
}

#[test]
fn noise_aware_split_preserves_fixed_weights_and_separate_strata() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::NoiseAwareSplit, 1_000);
    request
        .graph
        .mixture_weights
        .insert("local-statevector".to_string(), 0.4);
    request
        .graph
        .mixture_weights
        .insert("local-stabilizer".to_string(), 0.6);
    request.graph.min_distinct_targets = Some(2);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::ExplicitMixture { mixture } = &execution.outcome else {
        panic!("expected explicit mixture");
    };
    assert_eq!(mixture.total_shots, 1_000);
    assert_eq!(mixture.strata.len(), 2);
    let fixed = mixture.fixed_target_weights.as_ref().unwrap();
    assert_eq!(fixed.len(), 2);
    assert!(fixed.values().all(|weight| (0.0..=1.0).contains(weight)));
    assert!(!mixture.fidelity_claimed);
}

#[test]
fn redundant_validation_keeps_results_separate() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::RedundantValidation, 1_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.redundancy_tolerance = Some(0.25);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::RedundantValidation { report } = &execution.outcome else {
        panic!("expected redundant validation");
    };
    assert!(report.separate_strata);
    assert_eq!(report.comparisons.len(), 1);
    assert!(report.agreement);
}

#[test]
fn adaptive_executes_pilot_and_production_batches() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Adaptive, 400);
    request.graph.adaptive_epsilon = Some(0.5);
    request.graph.adaptive_confidence = Some(0.9);
    request.graph.adaptive_max_shots = Some(400);
    request.graph.adaptive_max_batches = Some(4);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::Adaptive { report } = &execution.outcome else {
        panic!("expected adaptive outcome");
    };
    assert!(report.pilot_shots > 0);
    assert!(report.production_shots > 0);
    assert!(report
        .batches
        .iter()
        .any(|batch| !batch.included_in_inference));
    assert!(report
        .batches
        .iter()
        .any(|batch| batch.included_in_inference));
}

#[test]
fn hybrid_checkpoint_commits_after_quantum_stage() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let request = request(AllocationPolicy::Hybrid, 500);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::Hybrid { report } = &execution.outcome else {
        panic!("expected hybrid outcome");
    };
    assert!(report.checkpoint_committed);
    assert!(!report.stages_pooled);
    assert_eq!(report.stages.len(), 1);
    assert!(report.stages[0].completed);
}

#[test]
fn failover_uses_real_alternate_after_primary_timeout() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let caps = BackendCapabilities::mock_with_id("mock-primary", now, 0, 0.0, 8, 1_000);
    let registry = Registry::new(vec![
        Arc::new(
            MockBackend::new(
                caps,
                limits,
                MockFaults {
                    timeout: true,
                    ..MockFaults::default()
                },
            )
            .unwrap(),
        ),
        Arc::new(LocalStateVectorBackend::new(limits, now).unwrap()),
        Arc::new(LocalStabilizerBackend::new(limits, now).unwrap()),
    ])
    .unwrap();
    let runtime = runtime_with(registry, limits);
    let circuit = bell();
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 200 });
    request.policy.allocation = AllocationPolicy::Failover;
    request.policy.max_provider_cost_microusd = Some(100_000);
    request.policy.backend_allowlist = vec![
        "mock-primary".to_string(),
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.graph.failover_alternatives = vec![
        "mock-primary".to_string(),
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.seed = Some(77);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::Failover { report } = &execution.outcome else {
        panic!("expected failover outcome");
    };
    assert!(!report.primary_succeeded);
    assert!(report.selected_node.is_some());
    assert!(report.attempted_nodes.len() >= 2);
    let selected = execution
        .node(report.selected_node.as_ref().unwrap())
        .unwrap();
    assert_eq!(selected.shots_observed, 200);
    assert!(selected
        .target
        .as_ref()
        .map(|target| target.engine.starts_with("local-"))
        .unwrap_or(false));
}

#[test]
fn single_counts_graph_is_equivalent_and_keeps_legacy_selection() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Single, 300);
    request.backend = BackendSelection::Auto;
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.requested_shots, 300);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::Single { outcome } = &execution.outcome else {
        panic!("expected single outcome");
    };
    assert_eq!(outcome.provenance.completed_shots, 300);
}

#[test]
fn invalid_constraints_fail_before_dispatch() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Split, 100);
    request.graph.min_distinct_targets = Some(9);
    let error = runtime.plan_graph(&circuit, &request).unwrap_err();
    assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);
    let mut weights = request.clone();
    weights.policy.allocation = AllocationPolicy::NoiseAwareSplit;
    weights.graph.mixture_weights = BTreeMap::from([("local-statevector".to_string(), 1.0)]);
    weights.graph.min_distinct_targets = Some(2);
    let error = runtime.plan_graph(&circuit, &weights).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MIN_DISTINCT_UNSATISFIED")
    );
}

#[test]
fn graph_contract_roundtrip_and_tamper_rejection() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Split, 500);
    request.graph.min_distinct_targets = Some(2);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    let encoded = serde_json::to_string(&graph).unwrap();
    let decoded: qrt_engine::ExecutionGraph = serde_json::from_str(&encoded).unwrap();
    assert_eq!(graph.hash().unwrap(), decoded.hash().unwrap());
    assert_eq!(graph.schema_version, 1);
    let mut tampered = graph.clone();
    tampered.nodes[0].shots += 1;
    assert!(tampered.validate().is_err());
    let mut future = graph.clone();
    future.schema_version = 99;
    assert!(future.validate().is_err());
}
