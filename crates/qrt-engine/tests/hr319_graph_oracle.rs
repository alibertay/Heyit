//! HR319 graph-specific analytic counterexamples on the production graph.
//!
//! These tests deliberately compute the expected values from the published
//! formulas and from the actual child receipts rather than comparing a graph
//! report against a second copy of the same production helper.

use std::collections::BTreeMap;
use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{
    LocalStabilizerBackend, LocalStateVectorBackend, MockBackend, MockFaults, Registry,
};
use qrt_engine::capabilities::BackendCapabilities;
use qrt_engine::request::{AllocationPolicy, DesiredResult, PlanObjective};
use qrt_engine::{ExecutionRequest, GraphOutcome, GraphTarget, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn runtime_with(registry: Registry, limits: Limits) -> QrtRuntime {
    QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock))
}

fn base_request(allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = allocation;
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(20261202);
    request
}

fn local_registry(limits: &Limits) -> Registry {
    let now = qrt_engine::now_unix();
    Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(*limits, now).unwrap()),
        Arc::new(LocalStabilizerBackend::new(*limits, now).unwrap()),
    ])
    .unwrap()
}

fn mock_registry(limits: &Limits) -> Registry {
    let now = qrt_engine::now_unix();
    let cheap = BackendCapabilities::mock_with_id("mock-cheap-slow", now, 1, 2.0, 8, 100_000);
    let fast = BackendCapabilities::mock_with_id("mock-expensive-fast", now, 40, 0.0, 8, 100_000);
    Registry::new(vec![
        Arc::new(MockBackend::new(cheap, *limits, MockFaults::default()).unwrap()),
        Arc::new(MockBackend::new(fast, *limits, MockFaults::default()).unwrap()),
    ])
    .unwrap()
}

fn selected_targets(graph: &qrt_engine::ExecutionGraph) -> Vec<String> {
    graph
        .quantum_nodes()
        .filter_map(|node| node.target.as_ref())
        .map(|target: &GraphTarget| target.backend_id.clone())
        .collect()
}

#[test]
fn objective_conflict_is_not_an_implicit_makespan_alias() {
    let limits = Limits::default();
    let runtime = runtime_with(mock_registry(&limits), limits);
    let circuit = bell();

    let mut cheap = base_request(AllocationPolicy::Single, 1_000);
    cheap.policy.objective = PlanObjective::MinCost;
    cheap.policy.backend_allowlist = vec!["mock-cheap-slow".into(), "mock-expensive-fast".into()];
    let cheap_plan = runtime.plan_graph(&circuit, &cheap).unwrap();

    let mut fast = cheap.clone();
    fast.policy.objective = PlanObjective::MaxPerformance;
    let fast_plan = runtime.plan_graph(&circuit, &fast).unwrap();

    assert_eq!(selected_targets(&cheap_plan), vec!["mock-cheap-slow"]);
    assert_eq!(
        selected_targets(&fast_plan),
        vec!["mock-expensive-fast"],
        "MAX_PERFORMANCE must not alias MIN_COST"
    );
    assert_ne!(cheap_plan.hash().unwrap(), fast_plan.hash().unwrap());
}

#[test]
fn parity_half_width_counterexample_rejects_the_narrow_formula() {
    let narrow_old_formula = (2.0f64 / 0.05).ln().sqrt() / (1000.0f64).sqrt();
    let correct = qrt_core::inference::parity_half_width(1000, 0.05).unwrap();
    assert!((correct - 0.085_893_88).abs() < 1e-8, "{correct}");
    assert!(
        (narrow_old_formula - 0.060_736_146).abs() < 1e-6,
        "independent old-formula reference changed: {narrow_old_formula}"
    );
    assert!(correct > narrow_old_formula * 1.4);
    assert!(
        (qrt_core::inference::indicator_half_width(1000, 0.05).unwrap() - 0.042_946_94).abs()
            < 1e-8
    );
}

#[test]
fn weighted_pauli_coefficients_are_not_forced_into_the_unit_interval() {
    let coefficients = [0.5, -0.25, 2.0];
    assert_eq!(
        qrt_core::inference::weighted_pauli_range(&coefficients).unwrap(),
        [-2.75, 2.75]
    );
    let bounds = [(0.5, 0.1), (-0.25, 0.2), (2.0, 0.05)];
    let expected = 0.5 * 0.1 + 0.25 * 0.2 + 2.0 * 0.05;
    let actual = qrt_core::inference::weighted_sum_half_width(&bounds).unwrap();
    assert!((actual - expected).abs() < 1e-15, "{actual} != {expected}");
}

#[test]
fn fixed_mixture_keeps_weights_and_uses_unequal_shot_decisions() {
    let limits = Limits::default();
    let runtime = runtime_with(local_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::NoiseAwareSplit, 1_001);
    request.policy.backend_allowlist = vec!["local-statevector".into(), "local-stabilizer".into()];
    request
        .graph
        .mixture_weights
        .insert("local-statevector".into(), 0.4);
    request
        .graph
        .mixture_weights
        .insert("local-stabilizer".into(), 0.6);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::ExplicitMixture { mixture } = &execution.outcome else {
        panic!("expected explicit mixture");
    };
    let fixed = mixture.fixed_target_weights.as_ref().unwrap();
    assert_eq!(fixed.len(), 2);
    let mut fixed_values = fixed.values().copied().collect::<Vec<_>>();
    fixed_values.sort_by(|left, right| left.partial_cmp(right).unwrap());
    assert!((fixed_values[0] - 0.4).abs() < 1e-12);
    assert!((fixed_values[1] - 0.6).abs() < 1e-12);
    assert_eq!(mixture.total_shots, 1_001);
    assert_eq!(mixture.strata.len(), 2);
    assert!(matches!(mixture.bias, qrt_engine::BiasStatus::Unknown));
    assert!(!mixture.fidelity_claimed);

    let node_shots = execution
        .results
        .iter()
        .filter(|result| result.succeeded())
        .map(|result| result.shots_observed)
        .collect::<Vec<_>>();
    assert_eq!(node_shots.iter().sum::<u64>(), 1_001);
    assert!(
        node_shots.iter().any(|shots| *shots != node_shots[0]),
        "mixture allocation was not allowed to make unequal shot decisions: {node_shots:?}"
    );

    let expected = mixture
        .outcome_probabilities
        .keys()
        .map(|outcome| {
            let weighted = mixture
                .strata
                .iter()
                .map(|stratum| {
                    let counts = execution
                        .results
                        .iter()
                        .find(|result| result.node_id == stratum.batch_id)
                        .and_then(|result| result.counts())
                        .unwrap();
                    let total = counts.shots as f64;
                    let observed = counts.counts.get(outcome).copied().unwrap_or(0) as f64 / total;
                    fixed.get(&stratum.stratum_id).copied().unwrap_or(0.0) * observed
                })
                .sum::<f64>();
            (outcome.clone(), weighted)
        })
        .collect::<BTreeMap<_, _>>();
    for (outcome, probability) in &expected {
        let reported = mixture.outcome_probabilities[outcome];
        assert!(
            (reported - probability).abs() < 1e-12,
            "fixed-weight mixture mismatch for {outcome}: {reported} != {probability}"
        );
    }
}

#[test]
fn adaptive_report_uses_the_actually_spent_alpha_and_width() {
    let limits = Limits::default();
    let runtime = runtime_with(local_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::Adaptive, 400);
    request.policy.backend_allowlist = vec!["local-statevector".into()];
    request.graph.adaptive_epsilon = Some(1e-6);
    request.graph.adaptive_confidence = Some(0.9);
    request.graph.adaptive_max_shots = Some(400);
    request.graph.adaptive_max_batches = Some(4);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::Adaptive { report } = &execution.outcome else {
        panic!("expected adaptive");
    };
    let alpha = 0.1;
    let expected_alpha = qrt_core::inference::alpha_spending_alpha(alpha, report.looks).unwrap();
    let expected_width =
        qrt_core::inference::parity_half_width(report.production_shots, expected_alpha).unwrap();
    assert!((report.half_width - expected_width).abs() < 1e-12);
    assert!(report.alpha_spent <= alpha + 1e-12);
    assert!(report.alpha_spent > 0.0);
    assert_eq!(report.method, "hoeffding_alpha_spending_p_series");
    assert!(report.lower <= report.value && report.value <= report.upper);
}

#[test]
fn redundant_equivalence_uses_the_full_difference_interval() {
    let limits = Limits::default();
    let runtime = runtime_with(local_registry(&limits), limits);
    let mut request = base_request(AllocationPolicy::RedundantValidation, 2_000);
    request.policy.backend_allowlist = vec!["local-statevector".into(), "local-stabilizer".into()];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.redundancy_tolerance = Some(0.2);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    let GraphOutcome::RedundantValidation { report } = &execution.outcome else {
        panic!("expected redundant validation");
    };
    assert_eq!(report.verdict, "AGREE");
    assert_eq!(report.comparisons.len(), 1);
    let comparison = &report.comparisons[0];
    let shots = execution
        .results
        .iter()
        .filter(|result| result.succeeded())
        .map(|result| result.shots_observed)
        .collect::<Vec<_>>();
    assert_eq!(shots.len(), 2);
    let alpha_per_side = qrt_core::inference::bonferroni_alpha(0.05, 1).unwrap() / 2.0;
    let independent_half = qrt_core::inference::parity_half_width(shots[0], alpha_per_side)
        .unwrap()
        + qrt_core::inference::parity_half_width(shots[1], alpha_per_side).unwrap();
    assert!(
        (comparison.combined_half_width - independent_half).abs() < 1e-12,
        "{} != {independent_half}",
        comparison.combined_half_width
    );
    assert!(comparison.difference_lower >= -report.tolerance);
    assert!(comparison.difference_upper <= report.tolerance);
}
