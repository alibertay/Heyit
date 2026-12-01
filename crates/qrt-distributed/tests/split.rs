//! HR22 split dispatch through real loopback-TLS coordinator/worker processes.

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::*;
use qrt_distributed::split::{dispatch_split_batch, local_identity, SplitBatch, SplitChild};
use qrt_engine::request::ExecutionModePolicy;

fn plan_hash(tag: &str) -> String {
    qrt_core::hash_bytes(tag.as_bytes())
}

fn child(seed: u64, shots: u64) -> SplitChild {
    let payload = bell_payload(seed, shots);
    let identity = local_identity(
        &payload,
        "local-statevector",
        Some("local-cpu".to_string()),
        "ideal_simulation:optimized-statevector",
        "measured_local",
    )
    .unwrap();
    SplitChild::new(payload, identity, true, 0).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_real_tls_workers_execute_whole_children_and_duplicate_results_are_idempotent() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        duplicate_result: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let children = vec![child(11, 400), child(12, 500), child(13, 100)];
    let batch = SplitBatch::new(plan_hash("hr22-tls-batch"), children, 1_000, 0, 2, 60).unwrap();
    let outcome = dispatch_split_batch(&batch, topology.client_config("control-client"), 1)
        .await
        .unwrap();
    assert!(outcome.complete, "outcome={outcome:?}");
    assert_eq!(outcome.target_shots, 1_000);
    assert_eq!(outcome.observed_shots, 1_000);
    assert_eq!(outcome.children.len(), 3);
    let pooled = outcome.pooled.as_ref().unwrap();
    assert_eq!(pooled.counts.shots, 1_000);
    assert!(pooled
        .counts
        .counts
        .keys()
        .all(|bits| bits == "00" || bits == "11"));
    assert_eq!(pooled.strata.len(), 3);
    for dispatch in &outcome.children {
        let job_id = dispatch.job_id.as_ref().unwrap();
        let events = topology.job_events(job_id);
        let commits = events
            .iter()
            .filter(|event| event.kind == "result_committed")
            .count();
        assert_eq!(commits, 1, "job {job_id} committed more than once");
        assert!(
            events
                .iter()
                .any(|event| event.kind == "duplicate_result_ignored"),
            "expected duplicate-result evidence for {job_id}"
        );
    }
    let health = topology.health().await.unwrap();
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_failure_requeues_split_child_and_batch_completes() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 3,
        cpu_only: true,
        lease_ttl_ms: 1_200,
        heartbeat_ms: 100,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(3, Duration::from_secs(30)).await;
    let payload = heavy_payload(20, 16, 800, 1_000);
    let identity = local_identity(
        &payload,
        "local-statevector",
        Some("local-cpu".to_string()),
        "ideal_simulation:optimized-statevector",
        "measured_local",
    )
    .unwrap();
    let child = SplitChild::new(payload, identity, true, 0).unwrap();
    let job_id = child.child_id.clone();
    let batch = SplitBatch::new(
        plan_hash("hr22-failover-batch"),
        vec![child],
        1_000,
        0,
        1,
        120,
    )
    .unwrap();
    let batch_for_task = batch.clone();
    let config = topology.client_config("control-client");
    let dispatch =
        tokio::spawn(async move { dispatch_split_batch(&batch_for_task, config, 0).await });
    let mut victim_node = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let events = topology.job_events(&job_id);
        if events.iter().any(|event| event.kind == "job_running") {
            if let Some(node) = events
                .iter()
                .rev()
                .find(|event| event.kind == "job_leased")
                .and_then(|event| event.node_id.clone())
            {
                victim_node = Some(node);
                break;
            }
        }
    }
    let victim_node = victim_node.expect("job was not leased to a worker in time");
    let health = topology.health().await.unwrap();
    let victim_pid = health
        .nodes
        .iter()
        .find(|node| node.node_id == victim_node)
        .map(|node| node.pid)
        .expect("leased node pid");
    topology.kill_worker_by_pid(victim_pid).await;
    let outcome = dispatch.await.unwrap().unwrap();
    assert!(outcome.complete, "outcome={outcome:?}");
    assert_eq!(outcome.observed_shots, 1_000);
    let events = topology.job_events(&job_id);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "result_committed")
            .count(),
        1
    );
    assert!(events.iter().any(|event| matches!(
        event.kind.as_str(),
        "attempt_fenced" | "stale_result_rejected" | "lease_expired"
    )));
    let health = topology.health().await.unwrap();
    assert!(health.nodes.iter().all(|node| node.pid != victim_pid));
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deadline_target_unmet_is_visible_and_not_pooled() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let payload = heavy_payload(77, 20, 4_000, 100);
    let identity = local_identity(
        &payload,
        "local-statevector",
        Some("local-cpu".to_string()),
        "ideal_simulation:optimized-statevector",
        "measured_local",
    )
    .unwrap();
    let child = SplitChild::new(payload, identity, true, 0).unwrap();
    let job_id = child.child_id.clone();
    let batch =
        SplitBatch::new(plan_hash("hr22-deadline-batch"), vec![child], 100, 0, 1, 1).unwrap();
    let outcome = dispatch_split_batch(&batch, topology.client_config("control-client"), 0)
        .await
        .unwrap();
    assert!(!outcome.complete);
    assert!(outcome.pooled.is_none());
    assert_eq!(outcome.target_shots, 100);
    assert_eq!(outcome.observed_shots, 0);
    assert!(outcome
        .unresolved_children
        .iter()
        .any(|entry| entry.contains(&job_id)));
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn coordinator_restart_mid_batch_reconstructs_durable_children() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut job_ids = Vec::new();
    {
        let mut client = topology.connect().await.unwrap();
        for index in 0..4u64 {
            let payload = heavy_payload(40 + index, 12, 400, 1_000);
            let ack = client.submit(&payload).await.unwrap();
            job_ids.push(ack.job_id);
        }
        client.close().await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    topology.restart_coordinator();
    topology.wait_nodes(2, Duration::from_secs(40)).await;
    let mut client = topology.connect().await.unwrap();
    let mut total_shots = 0u64;
    for job_id in &job_ids {
        let reply = topology
            .wait_terminal(job_id, Duration::from_secs(120))
            .await;
        assert_eq!(reply.state, qrt_distributed::job::JobState::Succeeded);
        let outcome = reply.outcome.expect("durable restart must preserve result");
        if let qrt_core::ExecutionResult::Counts { counts } = outcome.result {
            total_shots += counts.shots;
        }
        let events = topology.job_events(job_id);
        let commits = events
            .iter()
            .filter(|event| event.kind == "result_committed")
            .count();
        assert_eq!(commits, 1, "job {job_id} committed more than once");
    }
    assert_eq!(total_shots, 4_000);
    let health = client.health().await.unwrap();
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    client.close().await.unwrap();
    topology.shutdown();
}

#[test]
fn undispatched_only_replan_and_provider_children_are_rejected() {
    let children = vec![child(61, 10), child(62, 20)];
    let batch = SplitBatch::new(plan_hash("hr22-replan"), children.clone(), 100, 0, 2, 30).unwrap();
    let replacement = vec![child(63, 30)];
    let revision = batch
        .replan_undispatched(&BTreeSet::new(), replacement, "adjust undispatched work")
        .unwrap();
    assert_eq!(revision.revision, 2);
    assert_eq!(revision.total_shots, 30);
    assert_eq!(revision.history.len(), 2);
    let dispatched = BTreeSet::from([children[0].child_id.clone()]);
    let error = batch
        .replan_undispatched(&dispatched, vec![child(64, 30)], "too late")
        .unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("DISPATCHED_CHILD_REPLAN_REJECTED")
    );

    let mut payload = bell_payload(65, 10);
    payload.request.policy.mode = ExecutionModePolicy::Hardware;
    let identity = local_identity(
        &payload,
        "provider-ibm-quantum",
        Some("fixture".to_string()),
        "hardware_stratum",
        "offline_fixture",
    )
    .unwrap();
    let error = SplitChild::new(payload, identity, false, 0).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("PROVIDER_CHILD_NOT_DISTRIBUTED")
    );
}
