mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use qrt_core::{BackendKind, CancelToken, ExecutionResult, Limits};
use qrt_distributed::certs::generate_dev_pki;
use qrt_distributed::error::DistErrorKind;
use qrt_distributed::placement::PlacementPolicy;
use qrt_engine::request::{BackendSelection, ExecutionRequest};
use qrt_engine::QrtRuntime;

fn phase_aligned_l2(a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
    let mut dot = (0.0, 0.0);
    for (left, right) in a.iter().zip(b) {
        let ar = left[0];
        let ai = left[1];
        let br = right[0];
        let bi = right[1];
        dot.0 += ar * br + ai * bi;
        dot.1 += ar * bi - ai * br;
    }
    let magnitude = (dot.0 * dot.0 + dot.1 * dot.1).sqrt();
    if magnitude < 1e-15 {
        return f64::INFINITY;
    }
    let cos = dot.0 / magnitude;
    let sin = dot.1 / magnitude;
    let mut worst = 0.0f64;
    for (left, right) in a.iter().zip(b) {
        let re = right[0] * cos - right[1] * sin;
        let im = right[0] * sin + right[1] * cos;
        let dr = left[0] - re;
        let di = left[1] - im;
        worst = worst.max(dr * dr + di * di);
    }
    worst.sqrt()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn distributed_gpu_worker_executes_and_matches_cpu_reference() {
    let gpu_available = gpu_is_available();
    eprintln!("gpu_available={gpu_available}");
    let root = unique_root("gpu-routing");
    let pki = generate_dev_pki(&root.join("pki"), 2).unwrap();
    let options = TopologyOptions {
        workers: 1,
        cpu_only: true,
        ..TopologyOptions::default()
    };
    let (mut coordinator, port, _health_port) =
        start_coordinator(&root, &pki, &options, "127.0.0.1:0");
    let mut supervisor = start_supervisor(&root, &pki, &options, port, &root.join("cpu-workers"));
    let mut gpu_child = if gpu_available {
        let mut command = Command::new(qrtd_binary());
        command
            .arg("worker")
            .arg("--coordinator")
            .arg(format!("127.0.0.1:{port}"))
            .arg("--node-id")
            .arg("worker-1")
            .arg("--cert")
            .arg(&pki.workers[1].cert)
            .arg("--key")
            .arg(&pki.workers[1].key)
            .arg("--ca")
            .arg(&pki.ca_cert)
            .arg("--server-fingerprint")
            .arg(&pki.server_fingerprint)
            .arg("--require-gpu")
            .arg("--state-dir")
            .arg(root.join("gpu-worker"))
            .arg("--log-file")
            .arg(root.join("gpu-worker").join("worker.log"))
            .arg("--reconnect-ms")
            .arg("50")
            .arg("--max-reconnect-ms")
            .arg("500");
        Some(ChildGuard::spawn("gpu-worker", &mut command))
    } else {
        None
    };

    let connect_deadline = Instant::now() + Duration::from_secs(30);
    let mut client = loop {
        match qrt_distributed::client::DistributedClient::connect(
            &qrt_distributed::client::ClientConfig::new(
                format!("127.0.0.1:{port}"),
                qrt_distributed::tls::TlsPaths {
                    ca: pki.ca_cert.clone(),
                    cert: pki.client.cert.clone(),
                    key: pki.client.key.clone(),
                },
                pki.server_fingerprint.clone(),
            ),
        )
        .await
        {
            Ok(client) => break client,
            Err(error) => {
                assert!(
                    Instant::now() < connect_deadline,
                    "cannot connect to coordinator: {error}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    let expected_nodes = if gpu_available { 2 } else { 1 };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(health) = client.health().await {
            if health.node_count >= expected_nodes {
                break;
            }
        }
        assert!(Instant::now() < deadline, "nodes did not register");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let mut payload = statevector_payload(4242, 6);
    payload.request.backend = BackendSelection::Id {
        id: "local-gpu-statevector".to_string(),
    };
    payload.placement = PlacementPolicy {
        require_gpu: true,
        backend: Some("local-gpu-statevector".to_string()),
        node_allowlist: Vec::new(),
        max_transfer_bytes: None,
    };
    if gpu_available {
        let ack = client.submit(&payload).await.unwrap();
        let outcome = loop {
            let reply = client.result(&ack.job_id).await.unwrap();
            if let Some(outcome) = reply.outcome {
                break outcome;
            }
            if reply.state.is_terminal() {
                panic!("GPU job failed without outcome: {reply:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(outcome.provenance.selected_backend, "local-gpu-statevector");
        assert_eq!(outcome.provenance.backend_kind, BackendKind::Simulator);
        assert!(outcome
            .provenance
            .notes
            .iter()
            .any(|note| note.contains("distributed_node=worker-1")));
        let gpu_amplitudes = match &outcome.result {
            ExecutionResult::StateVector { state_vector } => state_vector.amplitudes.clone(),
            other => panic!("expected state vector, got {other:?}"),
        };

        let runtime = QrtRuntime::new(Limits::default()).unwrap();
        let mut request: ExecutionRequest = payload.request.clone();
        request.backend = BackendSelection::Id {
            id: "local-statevector".to_string(),
        };
        let prepared = runtime.prepare_job(&payload.circuit, &request).unwrap();
        let cpu = runtime
            .execute_direct(&prepared, CancelToken::new())
            .unwrap();
        let cpu_amplitudes = match &cpu.result {
            ExecutionResult::StateVector { state_vector } => state_vector.amplitudes.clone(),
            other => panic!("expected CPU state vector, got {other:?}"),
        };
        let l2 = phase_aligned_l2(&cpu_amplitudes, &gpu_amplitudes);
        eprintln!("gpu_cpu_phase_aligned_l2={l2:e}");
        assert!(l2 <= 1e-9, "GPU f64 parity failed: {l2:e}");
    } else {
        let error = client.submit(&payload).await.unwrap_err();
        assert_eq!(error.kind, DistErrorKind::Unavailable);
        assert!(error.message.to_lowercase().contains("gpu"));
    }

    let health = client.health().await.ok();
    drop(client);
    if let Some(child) = &mut gpu_child {
        child.stop();
    }
    supervisor.stop();
    if let Some(health) = health {
        for node in health.nodes {
            kill_pid(node.pid);
        }
    }
    coordinator.stop();
    let _ = std::fs::remove_dir_all(root);
}
