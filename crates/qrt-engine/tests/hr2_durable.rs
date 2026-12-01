//! HR218/HR219/HR223/HR224 durable graph children, atomic aggregate admission,
//! resume from receipts and QEA reconciliation.

use std::path::PathBuf;
use std::sync::Arc;

use qrt_core::{Circuit, Gate, JobId, Limits};
use qrt_engine::lifecycle::{JobState, NewJob};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime, Store};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn temp_store(tag: &str) -> (PathBuf, QrtRuntime) {
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr2-{tag}-{}-{}",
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

fn seed_parent(
    store: &Store,
    circuit: &Circuit,
    request: &ExecutionRequest,
    runtime: &QrtRuntime,
) -> (String, qrt_engine::ExecutionGraph, ExecutionRequest) {
    let graph = runtime.plan_graph(circuit, request).unwrap();
    let graph_hash = graph.hash().unwrap();
    let id = JobId::generate();
    let now = qrt_engine::now_unix();
    let mut effective = request.clone();
    effective.seed = Some(graph.parent_seed);
    store
        .create_job(&NewJob {
            id: id.clone(),
            request_fingerprint: graph.request_fingerprint.clone(),
            input_hash: graph.circuit_hash.clone(),
            created_unix: now,
            reserved_cost_microusd: 0,
            seed: effective.seed,
        })
        .unwrap();
    store
        .transition(id.as_str(), JobState::Validated, now, "validated", None)
        .unwrap();
    store
        .attach_plan(id.as_str(), &graph_hash, "graph-split", 0, now)
        .unwrap();
    store
        .transition(id.as_str(), JobState::Queued, now, "queued", None)
        .unwrap();
    store
        .save_execution_graph(
            id.as_str(),
            &graph.graph_id,
            &graph_hash,
            &serde_json::to_string(&graph).unwrap(),
            now,
        )
        .unwrap();
    store.save_graph_children(id.as_str(), &graph, now).unwrap();
    (id.as_str().to_string(), graph, effective)
}

#[test]
fn submit_persists_parent_children_receipts_and_qea_totals() {
    let (_path, runtime) = temp_store("durable-submit");
    let circuit = bell();
    let request = split_request(400, 20261201);
    let (id, execution) = runtime.submit_graph(&circuit, &request).unwrap();
    let children = runtime.graph_children(id.as_str()).unwrap();
    assert_eq!(children.len(), execution.results.len());
    assert_eq!(
        children.iter().map(|child| child.shots).sum::<u64>(),
        execution.graph.reserved_shots
    );
    assert!(children
        .iter()
        .all(|child| child.status == "succeeded" && child.receipt_hash.is_some()));
    let qea = runtime.qea_graph(id.as_str()).unwrap();
    assert_eq!(qea.observed_shots, execution.qea.observed_shots);
    assert_eq!(qea.node_timeline.len(), execution.qea.node_timeline.len());
    let admission = runtime.graph_admission(id.as_str()).unwrap().unwrap();
    assert_eq!(admission.state, "released");

    let store = runtime.store().unwrap();
    let first = &execution.results[0];
    assert_eq!(
        store
            .commit_graph_child(
                id.as_str(),
                &first.node_id,
                &first.attempt_id,
                first,
                qrt_engine::now_unix()
            )
            .unwrap(),
        qrt_engine::CommitDisposition::AlreadyCommitted
    );
    let error = store
        .commit_graph_child(
            id.as_str(),
            &first.node_id,
            "stale-attempt",
            first,
            qrt_engine::now_unix(),
        )
        .unwrap_err();
    assert!(error.message.contains("stale"));
}

#[test]
fn queued_and_partially_completed_parents_resume_from_receipts() {
    let (_path, runtime) = temp_store("durable-resume");
    let store = runtime.store().unwrap();
    let circuit = bell();
    let request = split_request(400, 20261202);

    let (queued_id, queued_graph, queued_request) =
        seed_parent(&store, &circuit, &request, &runtime);
    let resumed = runtime
        .resume_graph(&queued_id, &circuit, &queued_request)
        .unwrap();
    assert_eq!(resumed.results.len(), 2);
    assert_eq!(resumed.graph.graph_id, queued_graph.graph_id);
    assert!(resumed.results.iter().all(|result| result.succeeded()));
    let reloaded = runtime.graph_execution(&queued_id).unwrap().unwrap();
    assert_eq!(reloaded.graph_hash, resumed.graph_hash);

    let (partial_id, partial_graph, partial_request) =
        seed_parent(&store, &circuit, &request, &runtime);
    let seed_execution = runtime.run_graph(&circuit, &partial_request).unwrap();
    let kept = &seed_execution.results[0];
    store
        .commit_graph_child(
            &partial_id,
            &kept.node_id,
            &kept.attempt_id,
            kept,
            qrt_engine::now_unix(),
        )
        .unwrap();
    let resumed = runtime
        .resume_graph(&partial_id, &circuit, &partial_request)
        .unwrap();
    assert_eq!(resumed.results.len(), partial_graph.nodes.len());
    let children = runtime.graph_children(&partial_id).unwrap();
    assert_eq!(children.len(), partial_graph.nodes.len());
    assert!(children
        .iter()
        .all(|child| child.status == "succeeded" && child.receipt_hash.is_some()));
    let receipt_count = children
        .iter()
        .filter(|child| child.node_id == kept.node_id)
        .count();
    assert_eq!(
        receipt_count, 1,
        "resume must not duplicate the kept receipt"
    );
    assert_eq!(resumed.qea.observed_shots, 400);
}

#[test]
fn atomic_aggregate_admission_serializes_concurrent_parents() {
    let (_path, runtime) = temp_store("durable-admission");
    let store: Arc<Store> = runtime.store().unwrap();
    let mut handles = Vec::new();
    for index in 0..2 {
        let store = store.clone();
        handles.push(std::thread::spawn(move || {
            store.admit_graph_budget(&format!("job-admission-{index}"), "tenant-shared", 80, 100)
        }));
    }
    let results = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    let accepted = results.iter().filter(|result| result.is_ok()).count();
    let rejected = results.iter().filter(|result| result.is_err()).count();
    assert_eq!(accepted, 1);
    assert_eq!(rejected, 1);
    let rejected_error = results
        .iter()
        .find_map(|result| result.as_ref().err())
        .unwrap();
    assert_eq!(
        rejected_error.details.get("code").map(String::as_str),
        Some("AGGREGATE_BUDGET_EXCEEDED")
    );
    store
        .release_graph_budget("job-admission-0", "released")
        .unwrap();
    store
        .admit_graph_budget("job-admission-1", "tenant-shared", 80, 100)
        .unwrap();
}
