//! HR19/HR21 public-path split execution tests: real whole-circuit children,
//! exact shot conservation and validated aggregation.

use std::collections::BTreeSet;

use std::sync::Arc;

use qrt_core::{Circuit, ExecutionResult, Gate, Limits, Op};
use qrt_engine::backend::{MockBackend, MockFaults, Registry};
use qrt_engine::capabilities::BackendCapabilities;
use qrt_engine::request::{AllocationPolicy, DesiredResult, ExecutionRequest};
use qrt_engine::store::Store;
use qrt_engine::time::SystemClock;
use qrt_engine::QrtRuntime;

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn request(shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = AllocationPolicy::Split;
    request.seed = Some(2026);
    request
}

#[test]
fn hundred_thousand_shot_bell_split_executes_whole_children_and_conserves_shots() {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let circuit = bell();
    let request = request(100_000);
    let execution = runtime
        .run_split(&circuit, &request, &[40_000, 50_000, 10_000])
        .unwrap();
    assert_eq!(execution.plan.requested_shots, 100_000);
    assert_eq!(execution.pooled.counts.shots, 100_000);
    assert_eq!(
        execution
            .children
            .iter()
            .map(|child| child.observed_shots)
            .sum::<u64>(),
        100_000
    );
    assert_eq!(execution.children.len(), 3);
    let seeds: BTreeSet<u64> = execution
        .children
        .iter()
        .map(|child| child.child.seed)
        .collect();
    assert_eq!(seeds.len(), 3);
    assert!(execution
        .pooled
        .counts
        .counts
        .keys()
        .all(|bits| bits == "00" || bits == "11"));
    assert_eq!(execution.pooled.strata.len(), 3);
    assert_eq!(execution.pooled.observed_weights.values().sum::<f64>(), 1.0);
    assert!(execution
        .children
        .iter()
        .all(|child| child.outcome.provenance.seed == Some(child.child.seed)));
    assert_eq!(execution.plan_hash.len(), 64);
}

#[test]
fn dynamic_feed_forward_remains_inside_each_shot() {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.measure(0, 0).unwrap();
    circuit
        .push_op(Op::conditional(0, true, Op::gate(Gate::X, &[1], vec![])))
        .unwrap();
    circuit.measure(1, 1).unwrap();
    let request = request(300);
    let execution = runtime.run_split(&circuit, &request, &[120, 180]).unwrap();
    assert_eq!(execution.pooled.counts.shots, 300);
    assert!(execution
        .pooled
        .counts
        .counts
        .keys()
        .all(|bits| bits == "00" || bits == "11"));
}

#[test]
fn exact_statevector_and_wrong_totals_are_typed_rejections() {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let circuit = bell();
    let mut state = ExecutionRequest::new(DesiredResult::StateVector);
    state.policy.allocation = AllocationPolicy::Split;
    let error = runtime.plan_split(&circuit, &state, &[10]).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("STATEEVECTOR_SPLIT_REJECTED")
    );
    let error = runtime
        .run_split(&circuit, &request(100), &[40, 50])
        .unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("SHOT_CONSERVATION")
    );
    let error = runtime
        .run_split(&circuit, &request(100), &[40, 61])
        .unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("SHOT_CONSERVATION")
    );
}

#[test]
fn split_results_keep_code_metadata_out_of_aggregation() {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let circuit = bell();
    let req = request(20);
    let execution = runtime.run_split(&circuit, &req, &[7, 13]).unwrap();
    match &execution.children[0].outcome.result {
        ExecutionResult::Counts { counts } => {
            assert_eq!(counts.shots, 7);
            assert_eq!(counts.num_bits, 2);
        }
        _ => panic!("expected counts"),
    }
    assert_eq!(execution.plan.identity.logical_clbits, 2);
    assert_eq!(execution.plan.identity.measurement_basis, "z");
    assert_eq!(execution.plan.identity.mitigation, "none");
}

#[test]
fn lost_acknowledgement_is_reconciled_before_pooling() {
    let dir = std::env::temp_dir().join(format!(
        "qrt-split-lost-ack-{}-{}",
        std::process::id(),
        qrt_core::JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let limits = Limits::small_for_tests();
    let caps = BackendCapabilities::mock_with_id(
        "mock-split-lost-ack",
        qrt_engine::now_unix(),
        0,
        0.0,
        8,
        10_000,
    );
    let backend = MockBackend::new(
        caps,
        limits,
        MockFaults {
            lost_acknowledgement: true,
            ..MockFaults::default()
        },
    )
    .unwrap();
    let store = Arc::new(Store::open(&dir.join("jobs.sqlite")).unwrap());
    let runtime = QrtRuntime::from_parts(
        limits,
        Registry::new(vec![Arc::new(backend)]).unwrap(),
        Some(store),
        Arc::new(SystemClock),
    );
    let mut req = request(10);
    req.policy.backend_allowlist = vec!["mock-split-lost-ack".to_string()];
    req.policy.max_provider_cost_microusd = Some(100_000);
    let execution = runtime.run_split(&bell(), &req, &[4, 6]).unwrap();
    assert_eq!(execution.children.len(), 2);
    assert_eq!(execution.pooled.counts.shots, 10);
    let jobs = runtime.list_jobs(10).unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.state == "reconciled"));
    let _ = std::fs::remove_dir_all(dir);
}
