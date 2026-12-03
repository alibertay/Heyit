//! HR314/HR315/HR317 focused durable lifecycle checks.

use std::path::PathBuf;
use std::sync::Arc;

use qrt_core::{Circuit, Gate, JobId, Limits};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn temp_store(tag: &str) -> (PathBuf, QrtRuntime) {
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr3-{tag}-{}-{}",
        std::process::id(),
        JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("jobs.sqlite");
    let runtime = QrtRuntime::with_store(Limits::default(), &path).unwrap();
    (path, runtime)
}

fn split_request(shots: u64, seed: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.seed = Some(seed);
    request
}

#[test]
fn durable_parent_reconciles_children_ledger_and_qea_without_replay_dispatch() {
    let (_path, runtime) = temp_store("qea");
    let circuit = bell();
    let request = split_request(400, 42);
    let (job_id, execution) = runtime.submit_graph(&circuit, &request).unwrap();
    let children = runtime.graph_children(job_id.as_str()).unwrap();
    assert_eq!(children.len(), execution.results.len());
    assert_eq!(
        children.iter().map(|child| child.shots).sum::<u64>(),
        execution.graph.reserved_shots
    );
    assert!(children
        .iter()
        .all(|child| child.status == "succeeded" && child.receipt_hash.is_some()));
    let qea = runtime.qea_graph(job_id.as_str()).unwrap();
    assert_eq!(qea.observed_shots, execution.qea.observed_shots);
    assert_eq!(qea.node_timeline.len(), execution.qea.node_timeline.len());
    assert_eq!(qea.distinct_targets.len(), 2);
    let admission = runtime.graph_admission(job_id.as_str()).unwrap().unwrap();
    assert_eq!(admission.state, "released");

    // Reading a stored result must not create or dispatch another child.
    let fresh = runtime.graph_execution(job_id.as_str()).unwrap().unwrap();
    assert_eq!(fresh.results.len(), execution.results.len());
    let children_after = runtime.graph_children(job_id.as_str()).unwrap();
    assert_eq!(children_after.len(), children.len());
    assert!(runtime
        .graph_job(job_id.as_str())
        .unwrap()
        .unwrap()
        .result_json
        .is_some());
}

#[test]
fn cancellation_before_dispatch_leaves_no_successful_children() {
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        qrt_engine::Registry::local(&limits, qrt_engine::now_unix()).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let circuit = bell();
    let request = split_request(100, 5);
    let cancel = qrt_core::CancelToken::new();
    cancel.cancel();
    let execution = runtime
        .run_graph_with_cancel(&circuit, &request, cancel)
        .unwrap();
    assert!(execution.cancelled);
    assert!(execution
        .results
        .iter()
        .all(|result| result.status == "cancelled"));
    assert_eq!(execution.qea.observed_shots, 0);
}
