//! HR308/HR309/HR310/HR311/HR312/HR313 focused scientific and mode checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use qrt_core::{Circuit, Expr, Gate, Limits};
use qrt_engine::backend::{
    LocalStabilizerBackend, LocalStateVectorBackend, MockBackend, MockFaults, Registry,
};
use qrt_engine::capabilities::BackendCapabilities;
use qrt_engine::request::{AllocationPolicy, DesiredResult, HybridStageSpec};
use qrt_engine::{ExecutionGraph, ExecutionRequest, GraphOutcome, GraphTarget, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn parameterized() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.declare_parameter("theta").unwrap();
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit
        .add_rotation(Gate::Rx, 0, Expr::param("theta").unwrap())
        .unwrap();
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

fn runtime_with(registry: Registry, limits: Limits) -> QrtRuntime {
    QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock))
}

fn base_request(allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = allocation;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(424242);
    request
}

fn mock_registry(limits: &Limits, mocks: Vec<(&str, f64)>) -> Registry {
    let now = qrt_engine::now_unix();
    let mut backends: Vec<Arc<dyn qrt_engine::Backend>> = vec![Arc::new(
        LocalStateVectorBackend::new(*limits, now).unwrap(),
    )];
    for (id, flip) in mocks {
        let caps = BackendCapabilities::mock_with_id(id, now, 0, 0.0, 8, 100_000);
        backends.push(Arc::new(
            MockBackend::new(
                caps,
                *limits,
                MockFaults {
                    bit_flip_probability: flip,
                    ..MockFaults::default()
                },
            )
            .unwrap(),
        ));
    }
    Registry::new(backends).unwrap()
}

#[test]
fn redundant_validation_reports_three_way_verdict() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::RedundantValidation, 4_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.redundancy_tolerance = Some(0.25);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::RedundantValidation { report } = &execution.outcome else {
        panic!("expected redundant validation");
    };
    assert_eq!(report.verdict, "AGREE");
    assert_eq!(report.comparisons.len(), 1);
    let comparison = &report.comparisons[0];
    assert!(comparison.difference_lower >= -report.tolerance);
    assert!(comparison.difference_upper <= report.tolerance);

    let disagree_limits = Limits::default();
    let now = qrt_engine::now_unix();
    let caps = BackendCapabilities::mock_with_id("mock-noisy", now, 0, 0.0, 8, 100_000);
    let noisy = Arc::new(
        MockBackend::new(
            caps,
            disagree_limits,
            MockFaults {
                bit_flip_probability: 0.5,
                ..MockFaults::default()
            },
        )
        .unwrap(),
    );
    let registry = Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(disagree_limits, now).unwrap()),
        noisy,
    ])
    .unwrap();
    let runtime = runtime_with(registry, disagree_limits);
    let mut request = base_request(AllocationPolicy::RedundantValidation, 4_000);
    request.policy.backend_allowlist =
        vec!["local-statevector".to_string(), "mock-noisy".to_string()];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.redundancy_tolerance = Some(0.2);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::RedundantValidation { report } = &execution.outcome else {
        panic!("expected redundant validation");
    };
    assert_eq!(report.verdict, "DISAGREE");
    assert!(!report.comparisons[0].within_tolerance);
}

#[test]
fn noise_aware_fixed_mixture_keeps_weights_and_reports_separate_strata() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::NoiseAwareSplit, 1_000);
    request
        .graph
        .mixture_weights
        .insert("local-statevector".to_string(), 0.4);
    request
        .graph
        .mixture_weights
        .insert("local-stabilizer".to_string(), 0.6);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::ExplicitMixture { mixture } = &execution.outcome else {
        panic!("expected explicit mixture");
    };
    let fixed = mixture.fixed_target_weights.as_ref().unwrap();
    assert_eq!(fixed.len(), 2);
    let mut weights = fixed.values().copied().collect::<Vec<_>>();
    weights.sort_by(|left, right| left.partial_cmp(right).unwrap());
    assert!((weights[0] - 0.4).abs() < 1e-12);
    assert!((weights[1] - 0.6).abs() < 1e-12);
    assert_eq!(mixture.total_shots, 1_000);
    assert_eq!(mixture.strata.len(), 2);
    assert!(!mixture.fidelity_claimed);
    assert!(matches!(mixture.bias, qrt_engine::BiasStatus::Unknown));

    let mut missing = request.clone();
    missing
        .graph
        .mixture_weights
        .insert("missing-engine".to_string(), 0.0);
    let error = runtime.plan_graph(&bell(), &missing).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MIXTURE_STRATUM_UNAVAILABLE")
    );
}

#[test]
fn automatic_separate_strata_does_not_invent_a_mixture_estimand() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::NoiseAwareSplit, 1_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::SeparateStrata { report } = &execution.outcome else {
        panic!("expected separate strata");
    };
    assert_eq!(report.strata.len(), 2);
    assert!(!report.mixture_declared);
    assert!(report.strata.iter().all(|stratum| stratum.shots > 0));
}

#[test]
fn adaptive_pilot_outcome_changes_the_future_target() {
    let limits = Limits::default();
    let scenario_a = mock_registry(&limits, vec![("mock-ideal-a", 0.0), ("mock-noisy-a", 0.5)]);
    let runtime = runtime_with(scenario_a, limits);
    let mut request = base_request(AllocationPolicy::Adaptive, 400);
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "mock-ideal-a".to_string(),
        "mock-noisy-a".to_string(),
    ];
    request.graph.min_distinct_targets = Some(3);
    request.graph.max_distinct_targets = Some(3);
    request.graph.adaptive_epsilon = Some(0.5);
    request.graph.adaptive_confidence = Some(0.9);
    request.graph.adaptive_max_shots = Some(400);
    request.graph.adaptive_max_batches = Some(3);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::Adaptive { report } = &execution.outcome else {
        panic!("expected adaptive outcome");
    };
    let first = report
        .selected_target
        .clone()
        .expect("pilot must select a production target");
    assert!(report.candidate_pool.len() >= 2);
    assert!(report.plan_revision >= 2);
    assert!(report.alpha_spent <= 0.1 + 1e-12);
    assert!(!report.unselected_nodes.is_empty());
    assert!(execution
        .results
        .iter()
        .any(|result| result.status == "skipped_adaptive"));

    let limits = Limits::default();
    let scenario_b = mock_registry(&limits, vec![("mock-ideal-b", 0.0), ("mock-noisy-b", 0.5)]);
    let runtime = runtime_with(scenario_b, limits);
    let mut request = base_request(AllocationPolicy::Adaptive, 400);
    request.policy.backend_allowlist = vec!["mock-ideal-b".to_string(), "mock-noisy-b".to_string()];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.adaptive_epsilon = Some(0.5);
    request.graph.adaptive_confidence = Some(0.9);
    request.graph.adaptive_max_shots = Some(400);
    request.graph.adaptive_max_batches = Some(3);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::Adaptive { report } = &execution.outcome else {
        panic!("expected adaptive outcome");
    };
    let second = report.selected_target.clone().unwrap();
    assert_ne!(first, second);
    assert!(second.starts_with("mock-ideal-b"));
}

#[test]
fn hybrid_stages_use_stage_specific_bindings_and_topo_ids() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = parameterized();
    let mut request = base_request(AllocationPolicy::Hybrid, 600);
    let stage_a = HybridStageSpec {
        id: 10,
        depends_on: Vec::new(),
        bindings: BTreeMap::from([("theta".to_string(), 0.35)]),
        shots: Some(300),
        label: "prepare".to_string(),
        classical: None,
    };
    let stage_b = HybridStageSpec {
        id: 5,
        depends_on: vec![10],
        bindings: BTreeMap::from([("theta".to_string(), 1.25)]),
        shots: Some(300),
        label: "finish".to_string(),
        classical: None,
    };
    request.graph.hybrid_stages = vec![stage_a, stage_b];
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    let stage_nodes = graph
        .nodes
        .iter()
        .filter(|node| node.role == qrt_engine::GraphNodeRole::Stage)
        .collect::<Vec<_>>();
    assert_eq!(stage_nodes.len(), 2);
    assert_ne!(stage_nodes[0].compiled_hash, stage_nodes[1].compiled_hash);
    let finish = graph
        .nodes
        .iter()
        .find(|node| node.stage == "stage-5")
        .unwrap();
    assert_eq!(finish.depends_on.len(), 1);
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    let GraphOutcome::Hybrid { report } = &execution.outcome else {
        panic!("expected hybrid outcome");
    };
    assert!(report.checkpoint_committed);
    assert!(report.stages.iter().all(|stage| stage.completed));
    assert_eq!(report.stages.len(), 2);

    let mut missing = request.clone();
    missing.graph.hybrid_stages[1].depends_on = vec![99];
    let error = runtime.plan_graph(&circuit, &missing).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MISSING_STAGE_DEPENDENCY")
    );
    let mut cycle = request.clone();
    cycle.graph.hybrid_stages[0].depends_on = vec![5];
    let error = runtime.plan_graph(&circuit, &cycle).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("STAGE_CYCLE")
    );
}

#[test]
fn unavailable_unused_failover_alternative_does_not_block_primary() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let full = Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(limits, now).unwrap()),
        Arc::new(LocalStabilizerBackend::new(limits, now).unwrap()),
    ])
    .unwrap();
    let planner_runtime = runtime_with(full, limits);
    let mut request = base_request(AllocationPolicy::Failover, 400);
    request.graph.failover_alternatives = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    let graph = planner_runtime.plan_graph(&bell(), &request).unwrap();
    assert!(graph
        .nodes
        .iter()
        .any(|node| node.role == qrt_engine::GraphNodeRole::Fallback));

    let primary_only = Registry::new(vec![Arc::new(
        LocalStateVectorBackend::new(limits, now).unwrap(),
    )])
    .unwrap();
    let runtime = runtime_with(primary_only, limits);
    runtime
        .execute_graph(&bell(), &request, &graph, qrt_core::CancelToken::new())
        .expect("unused missing fallback must not block a valid primary");
}

#[test]
fn graph_statistics_use_the_declared_parity_width() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::Adaptive, 300);
    request.graph.adaptive_epsilon = Some(1e-6);
    request.graph.adaptive_confidence = Some(0.9);
    request.graph.adaptive_max_shots = Some(300);
    request.graph.adaptive_max_batches = Some(3);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::Adaptive { report } = &execution.outcome else {
        panic!("expected adaptive outcome");
    };
    let alpha = 0.1;
    let expected = qrt_core::inference::parity_half_width(report.production_shots, {
        let mut cumulative = 0.0;
        for look in 1..=report.looks {
            cumulative = qrt_core::inference::alpha_spending_alpha(alpha, look).unwrap();
        }
        cumulative
    })
    .unwrap();
    assert!((report.half_width - expected).abs() < 1e-12);
    assert_eq!(report.method, "hoeffding_alpha_spending_p_series");
    assert!(report.alpha_spent <= alpha);
}

#[test]
fn graph_target_identity_separates_resource_from_engine_alias() {
    let target = GraphTarget {
        provider: "local".to_string(),
        device: "cpu".to_string(),
        region: "local".to_string(),
        engine: "local-statevector".to_string(),
        method: "reference".to_string(),
        backend_id: "local-statevector".to_string(),
        result_semantics: "counts/z-basis".to_string(),
        noise_semantics: "ideal_simulation:reference".to_string(),
        calibration_epoch: None,
        evidence_class: "measured_local".to_string(),
        sdk_version: None,
        snapshot_source: Some("test".to_string()),
        expires_unix: None,
        fixture_path: None,
    };
    let mut alias = target.clone();
    alias.engine = "other-engine".to_string();
    alias.backend_id = "other-engine".to_string();
    assert_eq!(target.resource_key(), alias.resource_key());
    assert_ne!(target.identity_key(), alias.identity_key());
}

#[test]
fn hybrid_execution_plan_is_deterministic_for_frozen_inputs() {
    let limits = Limits::default();
    let runtime = runtime_with(ideal_registry(&limits), limits);
    let circuit = bell();
    let mut request = base_request(AllocationPolicy::Split, 1_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let first = runtime.plan_graph(&circuit, &request).unwrap();
    let second = runtime.plan_graph(&circuit, &request).unwrap();
    assert_eq!(first.hash().unwrap(), second.hash().unwrap());
    assert_eq!(
        first.nodes.iter().map(|node| node.shots).sum::<u64>(),
        1_000
    );
    let encoded = serde_json::to_string(&first).unwrap();
    let decoded: ExecutionGraph = serde_json::from_str(&encoded).unwrap();
    assert_eq!(first.hash().unwrap(), decoded.hash().unwrap());
}
