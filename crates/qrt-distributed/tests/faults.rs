mod common;

use std::time::Duration;

use common::*;
use qrt_distributed::job::JobState;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_result_after_lease_expiry_is_fenced_and_job_completes_once() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        hang_after_assign_ms: Some(1_900),
        lease_ttl_ms: 800,
        heartbeat_ms: 100,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let payload = bell_payload(7001, 100);
    let ack = client.submit(&payload).await.unwrap();
    let reply = topology
        .wait_terminal(&ack.job_id, Duration::from_secs(60))
        .await;
    assert_eq!(reply.state, JobState::Succeeded);
    assert!(reply.outcome.is_some());
    let events = topology.job_events(&ack.job_id);
    let commits = events
        .iter()
        .filter(|event| event.kind == "result_committed")
        .count();
    assert_eq!(commits, 1, "exactly one terminal result may commit");
    let stale = events
        .iter()
        .filter(|event| {
            matches!(
                event.kind.as_str(),
                "stale_result_rejected" | "lease_expired" | "attempt_fenced"
            )
        })
        .count();
    assert!(
        stale >= 1,
        "expected lease/fencing evidence, events={events:?}"
    );
    let health = client.health().await.unwrap();
    assert_eq!(health.queue.reserved_memory_bytes, 0);
    client.close().await.unwrap();
    topology.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_result_delivery_is_idempotent() {
    let mut topology = Topology::start(TopologyOptions {
        workers: 2,
        cpu_only: true,
        duplicate_result: true,
        ..TopologyOptions::default()
    });
    topology.wait_nodes(2, Duration::from_secs(30)).await;
    let mut client = topology.connect().await.unwrap();
    let payload = bell_payload(7002, 100);
    let ack = client.submit(&payload).await.unwrap();
    let reply = topology
        .wait_terminal(&ack.job_id, Duration::from_secs(30))
        .await;
    assert_eq!(reply.state, JobState::Succeeded);
    let events = topology.job_events(&ack.job_id);
    let commits = events
        .iter()
        .filter(|event| event.kind == "result_committed")
        .count();
    assert_eq!(commits, 1);
    let duplicates = events
        .iter()
        .filter(|event| event.kind == "duplicate_result_ignored")
        .count();
    assert!(duplicates >= 1, "events={events:?}");
    let metrics = client.metrics().await.unwrap();
    assert!(
        metrics
            .counters
            .get("results_duplicate")
            .copied()
            .unwrap_or(0)
            >= 1
    );
    client.close().await.unwrap();
    topology.shutdown();
}
