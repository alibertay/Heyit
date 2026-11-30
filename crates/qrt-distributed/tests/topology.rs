mod common;

use std::time::Duration;

use common::*;
use qrt_core::{ExecutionResult, Limits};
use qrt_distributed::error::DistErrorKind;
use qrt_distributed::job::JobState;
use qrt_distributed::placement::PlacementPolicy;
use qrt_engine::request::{BackendSelection, ExecutionRequest};
use qrt_engine::QrtRuntime;

fn local_counts(
    payload: &qrt_distributed::job::JobPayload,
) -> std::collections::BTreeMap<String, u64> {
    let runtime = QrtRuntime::new(Limits::default()).unwrap();
    let mut request: ExecutionRequest = payload.request.clone();
    request.backend = BackendSelection::Id {
        id: "local-statevector".to_string(),
    };
    let report = runtime.run(&payload.circuit, &request).unwrap();
    match report.outcome.result {
        ExecutionResult::Counts { counts } => counts.counts,
        other => panic!("expected counts, got {other:?}"),
    }
}

fn node_from_notes(outcome: &qrt_core::ExecutionOutcome) -> Option<String> {
    for note in &outcome.provenance.notes {
        for part in note.split(';') {
            if let Some(node) = part.strip_prefix("distributed_node=") {
                return Some(node.to_string());
            }
        }
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_independent_nodes_execute_and_verify_results() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    let health = topology.wait_nodes(2, Duration::from_secs(30)).await;
    let pids: std::collections::BTreeSet<u32> = health.nodes.iter().map(|n| n.pid).collect();
    assert_eq!(pids.len(), 2, "workers must be separate OS processes");
    assert!(health.nodes.iter().all(|node| node.gpu_backend.is_none()));

    let mut client = topology.connect().await.unwrap();
    let mut submitted = Vec::new();
    for index in 0..6u64 {
        let payload = bell_payload(1000 + index, 200);
        let ack = client.submit(&payload).await.unwrap();
        assert!(!ack.duplicate);
        submitted.push((payload, ack.job_id));
    }
    let mut nodes = std::collections::BTreeSet::new();
    for (payload, job_id) in &submitted {
        let outcome = topology.wait_outcome(job_id, Duration::from_secs(30)).await;
        let local = local_counts(payload);
        match &outcome.result {
            ExecutionResult::Counts { counts } => {
                assert_eq!(
                    counts.counts, local,
                    "remote result must match local reference"
                );
                assert_eq!(counts.shots, 200);
                assert!(counts.counts.keys().all(|key| key == "00" || key == "11"));
            }
            other => panic!("expected counts, got {other:?}"),
        }
        assert_eq!(outcome.provenance.seed, Some(payload.seed().unwrap()));
        assert!(outcome
            .provenance
            .notes
            .iter()
            .any(|note| note.contains("transport=mtls")));
        if let Some(node) = node_from_notes(&outcome) {
            nodes.insert(node);
        }
    }
    assert!(
        nodes.len() >= 2,
        "jobs should be distributed across both nodes, saw {nodes:?}"
    );

    let first = &submitted[0];
    let duplicate = client.submit(&first.0).await.unwrap();
    assert_eq!(duplicate.job_id, first.1);
    assert!(duplicate.duplicate);

    let health = topology.health().await.unwrap();
    assert_eq!(health.queue.terminal, 6);
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    let metrics = client.metrics().await.unwrap();
    assert_eq!(metrics.counters.get("store_result_commits"), Some(&6));
    assert!(
        metrics
            .counters
            .get("duplicate_submissions")
            .copied()
            .unwrap_or(0)
            >= 1
    );

    let secret = std::fs::read_to_string(&topology.pki.client.key).unwrap();
    let logs = topology.worker_logs().join("\n");
    assert!(!logs.contains("PRIVATE KEY"));
    assert!(!logs.contains(secret.trim()));
    assert!(!logs.contains("BEGIN CERTIFICATE"));

    client.close().await.unwrap();
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_job_cancellation_propagates_and_releases_reservation() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let payload = heavy_payload(77, 18, 120, 100);
    let ack = client.submit(&payload).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let running = loop {
        let reply = client.result(&ack.job_id).await.unwrap();
        if reply.state == JobState::Running || reply.state == JobState::Leased {
            break reply;
        }
        if reply.state.is_terminal() {
            panic!("job finished before cancellation: {reply:?}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job never started running"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(matches!(
        running.state,
        JobState::Running | JobState::Leased
    ));
    let cancel = client.cancel(&ack.job_id).await.unwrap();
    assert!(cancel.cancel_requested || cancel.state == JobState::Cancelled);
    let reply = topology
        .wait_terminal(&ack.job_id, Duration::from_secs(30))
        .await;
    assert_eq!(reply.state, JobState::Cancelled);
    let health = topology.health().await.unwrap();
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    client.close().await.unwrap();
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_kill_isolated_and_job_recovered_on_survivor() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    let health = topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let payload = heavy_payload(91, 18, 150, 100);
    let ack = client.submit(&payload).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let node_id = loop {
        let status = client.status(&ack.job_id).await.unwrap();
        if let Some(node) = status.last_node_id {
            break node;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job was never assigned to a node"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let pid = health
        .nodes
        .iter()
        .find(|node| node.node_id == node_id)
        .map(|node| node.pid)
        .expect("assigned worker pid");
    kill_pid(pid);
    let reply = topology
        .wait_terminal(&ack.job_id, Duration::from_secs(60))
        .await;
    assert_eq!(reply.state, JobState::Succeeded);
    let health = topology.wait_nodes(2, Duration::from_secs(30)).await;
    assert!(health.nodes.iter().any(|node| node.pid != pid));
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    let metrics = client.metrics().await.unwrap();
    assert_eq!(metrics.counters.get("store_result_commits"), Some(&1));
    client.close().await.unwrap();
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn coordinator_restart_resumes_job_and_preserves_terminal_result() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let done = bell_payload(501, 100);
    let done_ack = client.submit(&done).await.unwrap();
    topology
        .wait_outcome(&done_ack.job_id, Duration::from_secs(30))
        .await;

    let heavy = heavy_payload(502, 18, 150, 100);
    let heavy_ack = client.submit(&heavy).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let reply = client.result(&heavy_ack.job_id).await.unwrap();
        if matches!(reply.state, JobState::Running | JobState::Leased) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "heavy job never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client.close().await.unwrap();
    topology.restart_coordinator();
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let reply = topology
        .wait_terminal(&heavy_ack.job_id, Duration::from_secs(90))
        .await;
    assert_eq!(reply.state, JobState::Succeeded);
    let preserved = topology
        .wait_outcome(&done_ack.job_id, Duration::from_secs(30))
        .await;
    assert_eq!(preserved.provenance.seed, Some(501));

    let mut client = topology.connect().await.unwrap();
    let health = client.health().await.unwrap();
    assert!(health.coordinator_epoch >= 2);
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    let jobs = health.queue;
    assert_eq!(jobs.terminal, 2);
    client.close().await.unwrap();
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_gpu_is_typed_and_never_downgraded() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let mut payload = bell_payload(600, 50);
    payload.placement = PlacementPolicy {
        require_gpu: true,
        ..PlacementPolicy::default()
    };
    let error = client.submit(&payload).await.unwrap_err();
    assert_eq!(error.kind, DistErrorKind::Unavailable);
    assert!(error.message.to_lowercase().contains("gpu"), "{error}");

    let mut explicit = bell_payload(601, 50);
    explicit.request.backend = BackendSelection::Id {
        id: "local-gpu-statevector".to_string(),
    };
    explicit.placement.backend = Some("local-gpu-statevector".to_string());
    let error = client.submit(&explicit).await.unwrap_err();
    assert_eq!(error.kind, DistErrorKind::Unavailable);
    let health = client.health().await.unwrap();
    assert_eq!(health.queue.total, 0);
    client.close().await.unwrap();
    topology.shutdown();
}
