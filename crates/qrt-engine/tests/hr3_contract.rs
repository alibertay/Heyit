//! HR303 common graph invariants and public compatibility checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{LocalStabilizerBackend, LocalStateVectorBackend, Registry};
use qrt_engine::request::{AllocationPolicy, ClassicalStageSpec, DesiredResult, HybridStageSpec};
use qrt_engine::{ExecutionGraph, ExecutionRequest, QrtRuntime};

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

fn request(allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = allocation;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.policy.max_provider_cost_microusd = Some(0);
    request.seed = Some(20261202);
    request
}

#[test]
fn graph_hash_covers_seed_policy_targets_and_bindings() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();
    let base = request(AllocationPolicy::Split, 1_000);
    let mut request = base.clone();
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    let first = runtime.plan_graph(&circuit, &request).unwrap();

    let mut changed_seed = request.clone();
    changed_seed.seed = Some(99);
    let changed = runtime.plan_graph(&circuit, &changed_seed).unwrap();
    assert_ne!(first.hash().unwrap(), changed.hash().unwrap());

    let mut changed_budget = request.clone();
    changed_budget.policy.max_wall_seconds = Some(1);
    let changed = runtime.plan_graph(&circuit, &changed_budget).unwrap();
    assert_ne!(first.request_fingerprint, changed.request_fingerprint);
    assert_ne!(first.hash().unwrap(), changed.hash().unwrap());

    let mut changed_targets = request.clone();
    changed_targets.graph.max_distinct_targets = Some(1);
    changed_targets.graph.min_distinct_targets = Some(1);
    let changed = runtime.plan_graph(&circuit, &changed_targets).unwrap();
    assert_ne!(first.hash().unwrap(), changed.hash().unwrap());
}

#[test]
fn graph_json_rejects_unknown_fields_and_tampering() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Split, 500);
    request.graph.min_distinct_targets = Some(2);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    let mut value: serde_json::Value = serde_json::to_value(&graph).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("unexpected".to_string(), serde_json::json!(true));
    assert!(serde_json::from_value::<ExecutionGraph>(value).is_err());

    let mut tampered = graph.clone();
    tampered.nodes[0].shots += 1;
    assert!(tampered.validate().is_err());
    let mut tampered = graph.clone();
    tampered.nodes[0].attempt_id = tampered.nodes[1].attempt_id.clone();
    assert!(tampered.validate().is_err());
    let mut tampered = graph.clone();
    tampered.nodes[0].seed = tampered.nodes[1].seed;
    assert!(tampered.validate().is_err());
    let mut expired = graph.clone();
    expired.expires_unix = 1;
    assert!(expired.is_expired(qrt_engine::now_unix()));
}

#[test]
fn refusal_matrix_is_typed_not_blanket_unsupported() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();

    let mut statevector = request(AllocationPolicy::Single, 10);
    statevector.desired = DesiredResult::StateVector;
    let error = runtime.plan_graph(&circuit, &statevector).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("GRAPH_SINGLE_NON_COUNTS")
    );

    let mut classical = request(AllocationPolicy::Hybrid, 100);
    classical.graph.hybrid_stages = vec![HybridStageSpec {
        id: 0,
        depends_on: Vec::new(),
        bindings: BTreeMap::new(),
        shots: Some(100),
        label: "classical".to_string(),
        classical: Some(ClassicalStageSpec::ParameterUpdate {
            parameter: "theta".to_string(),
            source: "parity".to_string(),
            scale: 0.5,
            offset: 0.0,
        }),
    }];
    let error = runtime.plan_graph(&circuit, &classical).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("CLASSICAL_STAGE_UNSUPPORTED")
    );

    let mut bad_mode = request(AllocationPolicy::Split, 100);
    bad_mode.graph.min_distinct_targets = Some(9);
    let error = runtime.plan_graph(&circuit, &bad_mode).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("MIN_DISTINCT_UNSATISFIED")
    );
}

#[test]
fn all_seven_modes_are_advertised_and_graph_roundtrip_is_stable() {
    let modes = qrt_engine::supported_graph_modes();
    assert_eq!(modes.len(), 7);
    for mode in [
        "single",
        "split",
        "noise_aware_split",
        "redundant_validation",
        "adaptive",
        "hybrid",
        "failover",
    ] {
        assert!(modes.contains(&mode), "missing mode {mode}");
    }
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();
    let mut request = request(AllocationPolicy::Split, 400);
    request.graph.min_distinct_targets = Some(2);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    let json = serde_json::to_string(&graph).unwrap();
    let decoded: ExecutionGraph = serde_json::from_str(&json).unwrap();
    assert_eq!(graph.hash().unwrap(), decoded.hash().unwrap());
    assert_eq!(graph.schema_version, 1);
    assert_eq!(graph.graph_version, "execution-graph/1");
    assert_eq!(graph.request_fingerprint, decoded.request_fingerprint);
}
