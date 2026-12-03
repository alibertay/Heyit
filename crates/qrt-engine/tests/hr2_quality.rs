//! HR211 result-specific numerical quality evidence.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{LocalStateVectorBackend, MockBackend, MockFaults, Registry};
use qrt_engine::capabilities::{BackendCapabilities, EvidenceClass};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn local_runtime(limits: Limits) -> QrtRuntime {
    QrtRuntime::from_parts(
        limits,
        Registry::new(vec![Arc::new(
            LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap(),
        ) as Arc<dyn qrt_engine::Backend>])
        .unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    )
}

fn run_counts(runtime: &QrtRuntime, shots: u64) -> qrt_core::ExecutionOutcome {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.seed = Some(11);
    let prepared = runtime.prepare_job(&bell(), &request).unwrap();
    runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap()
}

#[test]
fn exact_local_quality_has_declared_numerical_tolerance_and_separate_sampling() {
    let limits = Limits::default();
    let runtime = local_runtime(limits);
    let outcome = run_counts(&runtime, 400);
    let caps = runtime
        .registry()
        .get("local-statevector")
        .unwrap()
        .capabilities()
        .clone();
    let analysis = runtime.analyze(&bell()).unwrap();
    let evidence =
        qrt_engine::evidence_for(&caps, &analysis, &outcome, 0.95, qrt_engine::now_unix());
    evidence.validate().unwrap();
    assert_eq!(evidence.numerical_error, Some(1e-12));
    assert!(evidence.sampling_half_width.unwrap() > 0.0);
    assert_eq!(evidence.systematic_bias, Some(0.0));
    assert!(!evidence.hard_bound);
    assert!(evidence.total_error_bound.unwrap() > evidence.sampling_half_width.unwrap() - 1e-12);
    assert_eq!(evidence.evidence_class, "measured_local");
    assert!(evidence.calibration_age_seconds.is_some());
    assert!(evidence
        .notes
        .iter()
        .any(|note| note.contains("not a proven hard upper bound")));
}

#[test]
fn shot_change_only_changes_sampling_component() {
    let limits = Limits::default();
    let runtime = local_runtime(limits);
    let caps = runtime
        .registry()
        .get("local-statevector")
        .unwrap()
        .capabilities()
        .clone();
    let analysis = runtime.analyze(&bell()).unwrap();
    let few = qrt_engine::evidence_for(
        &caps,
        &analysis,
        &run_counts(&runtime, 100),
        0.95,
        qrt_engine::now_unix(),
    );
    let many = qrt_engine::evidence_for(
        &caps,
        &analysis,
        &run_counts(&runtime, 1600),
        0.95,
        qrt_engine::now_unix(),
    );
    assert_eq!(few.numerical_error, many.numerical_error);
    assert!(few.sampling_half_width.unwrap() > many.sampling_half_width.unwrap());
    assert!(few.total_error_bound.unwrap() > many.total_error_bound.unwrap());
}

#[test]
fn unknown_bias_never_certifies_a_hard_total_error() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let caps = BackendCapabilities::mock_with_id("mock-unknown", now, 0, 0.0, 8, 1000);
    let mock = Arc::new(MockBackend::new(caps.clone(), limits, MockFaults::default()).unwrap())
        as Arc<dyn qrt_engine::Backend>;
    let runtime = QrtRuntime::from_parts(
        limits,
        Registry::new(vec![mock]).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
    request.policy.backend_allowlist = vec!["mock-unknown".to_string()];
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(3);
    let prepared = runtime.prepare_job(&bell(), &request).unwrap();
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    let evidence = qrt_engine::evidence_for(
        &caps,
        &runtime.analyze(&bell()).unwrap(),
        &outcome,
        0.95,
        now,
    );
    assert_eq!(evidence.systematic_bias, None);
    assert_eq!(evidence.total_error_bound, None);
    assert!(!evidence.hard_bound);
    assert_eq!(caps.evidence_class, EvidenceClass::SyntheticReplay);
}

#[test]
fn graph_children_carry_result_specific_quality() {
    let limits = Limits::default();
    let runtime = local_runtime(limits);
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 500 });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.graph.min_distinct_targets = Some(1);
    request.graph.max_distinct_targets = Some(1);
    request.seed = Some(5);
    let execution = runtime.run_graph(&bell(), &request).unwrap();
    assert!(!execution.results.is_empty());
    for result in &execution.results {
        let quality = result.quality.as_ref().expect("child quality evidence");
        quality.validate().unwrap();
        assert_eq!(quality.completed_shots, result.shots_observed);
        assert_eq!(quality.domain, "counts");
    }
}
