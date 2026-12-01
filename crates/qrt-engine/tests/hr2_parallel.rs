//! HR220 real bounded parallel coordinator: CPU and GPU child intervals overlap
//! only when the scheduler has independent slots; no fake sleeps are involved.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf()
}

fn gpu_ready() -> bool {
    repository_root()
        .join("python/qrt_gpu/gpu_daemon.py")
        .is_file()
}

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn request(shots: u64, parallelism: usize) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.allocation = AllocationPolicy::Split;
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-gpu-statevector".to_string(),
    ];
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.max_parallelism = Some(parallelism);
    request.seed = Some(20261201);
    request
}

#[test]
fn cpu_and_gpu_children_overlap_with_independent_slots_and_serialize_with_one() {
    if !gpu_ready() {
        eprintln!("BLOCKED_ENV: local GPU worker script is unavailable");
        return;
    }
    let limits = Limits::default();
    let runtime = QrtRuntime::from_parts(
        limits,
        qrt_engine::Registry::local_v2(&limits, qrt_engine::now_unix()).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let gpu = runtime.registry().get("local-gpu-statevector").unwrap();
    if !gpu.availability().available {
        eprintln!("BLOCKED_ENV: local GPU worker is not available");
        return;
    }
    let circuit = bell();

    let sequential = runtime.run_graph(&circuit, &request(200, 1)).unwrap();
    assert_eq!(sequential.results.len(), 2);
    assert!(sequential.results.iter().all(|result| result.succeeded()));
    let a = &sequential.results[0];
    let b = &sequential.results[1];
    assert!(
        !a.interval_overlaps(b),
        "max_parallelism=1 must serialize independent child dispatch"
    );

    let parallel = runtime.run_graph(&circuit, &request(200, 2)).unwrap();
    assert_eq!(parallel.results.len(), 2);
    assert!(parallel.results.iter().all(|result| result.succeeded()));
    let engines = parallel
        .results
        .iter()
        .filter_map(|result| result.target.as_ref().map(|target| target.engine.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    assert!(engines.contains("local-statevector"));
    assert!(engines.contains("local-gpu-statevector"));
    let a = &parallel.results[0];
    let b = &parallel.results[1];
    assert!(
        a.interval_overlaps(b),
        "independent CPU/GPU child intervals must overlap: {:?} vs {:?}",
        (a.started_unix_micros, a.finished_unix_micros),
        (b.started_unix_micros, b.finished_unix_micros)
    );
    assert_eq!(parallel.qea.observed_shots, 200);
}
