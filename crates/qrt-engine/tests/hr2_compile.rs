//! HR210 candidate-specific compile/layout and measurement mapping.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{LocalStateVectorBackend, MockBackend, MockFaults, Registry};
use qrt_engine::capabilities::{BackendCapabilities, Connectivity};
use qrt_engine::compiler::{compile_for_target, invert_layout};
use qrt_engine::request::{AllocationPolicy, BackendSelection, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn ghz_line() -> Circuit {
    let mut circuit = Circuit::new(3, 3);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 2]).unwrap();
    circuit.measure(0, 0).unwrap();
    circuit.measure(2, 2).unwrap();
    circuit.measure(1, 1).unwrap();
    circuit
}

#[test]
fn nonadjacent_directed_topology_and_reversed_measurements_are_preserved() {
    let limits = Limits::default();
    let circuit = ghz_line();
    let lowered = compile_for_target(&circuit, Connectivity::LineDirectional, &limits).unwrap();
    assert_eq!(lowered.logical_to_physical.len(), 3);
    let mut seen = lowered.logical_to_physical.clone();
    seen.sort_unstable();
    assert_eq!(seen, vec![0, 1, 2]);
    assert_eq!(invert_layout(&lowered.physical_to_logical).len(), 3);
    assert!(lowered
        .steps
        .iter()
        .any(|step| step.contains("routed") || step.contains("direction")));
    let clbits = lowered
        .circuit
        .instructions
        .iter()
        .filter_map(|instruction| match &instruction.op {
            qrt_core::Op::Measure { clbit, .. } => Some(*clbit),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(clbits, [0usize, 1, 2].into_iter().collect());

    let now = qrt_engine::now_unix();
    let registry = Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(limits, now).unwrap())
            as Arc<dyn qrt_engine::Backend>,
    ])
    .unwrap();
    let runtime = QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock));
    let original = run_counts(&runtime, &circuit, 2000);
    let routed = run_counts(&runtime, &lowered.circuit, 2000);
    for counts in [original, routed] {
        assert!(counts.keys().all(|bits| bits == "000" || bits == "111"));
    }
}

fn run_counts(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    shots: u64,
) -> std::collections::BTreeMap<String, u64> {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.seed = Some(20261201);
    let prepared = runtime.prepare_job(circuit, &request).unwrap();
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    match outcome.result {
        qrt_core::ExecutionResult::Counts { counts } => counts.counts,
        other => panic!("expected counts, got {}", other.kind()),
    }
}

#[test]
fn graph_child_stores_candidate_specific_layout_and_hash() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let mut caps = BackendCapabilities::mock_with_id("mock-line", now, 0, 0.0, 8, 10_000);
    caps.connectivity = Connectivity::LineDirectional;
    let mock = Arc::new(MockBackend::new(caps, limits, MockFaults::default()).unwrap())
        as Arc<dyn qrt_engine::Backend>;
    let runtime = QrtRuntime::from_parts(
        limits,
        Registry::new(vec![mock]).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let circuit = ghz_line();
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
    request.policy.allocation = AllocationPolicy::Adaptive;
    request.policy.backend_allowlist = vec!["mock-line".to_string()];
    request.graph.adaptive_epsilon = Some(0.5);
    request.graph.adaptive_max_shots = Some(100);
    request.graph.adaptive_min_shots = Some(20);
    request.graph.max_distinct_targets = Some(1);
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(20261201);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    let node = &graph.nodes[0];
    assert_eq!(node.logical_to_physical.len(), 3);
    assert!(node
        .compile_steps
        .iter()
        .any(|step| step.contains("routed")));
    let lowered = compile_for_target(&circuit, Connectivity::LineDirectional, &limits).unwrap();
    assert_eq!(node.compiled_hash, qrt_core::hash_circuit(&lowered.circuit));
    let execution = runtime.run_graph(&circuit, &request).unwrap();
    assert!(!execution.results.is_empty());
}

#[test]
fn explicit_backend_override_still_uses_candidate_compile() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let mut caps = BackendCapabilities::mock_with_id("mock-line", now, 0, 0.0, 8, 10_000);
    caps.connectivity = Connectivity::Line;
    let mock = Arc::new(MockBackend::new(caps, limits, MockFaults::default()).unwrap())
        as Arc<dyn qrt_engine::Backend>;
    let runtime = QrtRuntime::from_parts(
        limits,
        Registry::new(vec![mock]).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let circuit = ghz_line();
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 50 });
    request.backend = BackendSelection::Id {
        id: "mock-line".to_string(),
    };
    request.policy.backend_allowlist = vec!["mock-line".to_string()];
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(7);
    let prepared = runtime.prepare_job(&circuit, &request).unwrap();
    let lowered = compile_for_target(&circuit, Connectivity::Line, &limits).unwrap();
    assert_eq!(
        prepared.plan.compiled_hash,
        qrt_core::hash_circuit(&lowered.circuit)
    );
    assert_eq!(prepared.compiled.circuit, lowered.circuit);
}
