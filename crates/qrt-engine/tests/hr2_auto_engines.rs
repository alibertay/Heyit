//! HR209: automatic local external-engine selection under explicit policy
//! opt-in. Uses the real pinned Aer bridge and the real local GPU worker when
//! available; no provider call or network egress.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::advanced::AdvancedBackend;
use qrt_engine::advanced::AdvancedKind;
use qrt_engine::backend::Registry;
use qrt_engine::request::{BackendSelection, DesiredResult};
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf()
}

fn tools_python_ready() -> bool {
    repository_root()
        .join(".venv-tools/Scripts/python.exe")
        .is_file()
        || repository_root().join(".venv-tools/bin/python").is_file()
}

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn runtime(limits: Limits, backends: Vec<Arc<dyn qrt_engine::Backend>>) -> QrtRuntime {
    QrtRuntime::from_parts(
        limits,
        Registry::new(backends).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    )
}

fn request(allowlist: Vec<&str>, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.backend_allowlist = allowlist.into_iter().map(str::to_string).collect();
    request.policy.max_provider_cost_microusd = Some(0);
    request.seed = Some(20261201);
    request
}

#[test]
fn external_engine_requires_policy_opt_in_then_runs_real_aer_auto() {
    if !tools_python_ready() {
        eprintln!("BLOCKED_ENV: pinned Aer tool environment is unavailable");
        return;
    }
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let external = Arc::new(AdvancedBackend::new(AdvancedKind::StateVector, limits, now))
        as Arc<dyn qrt_engine::Backend>;
    let runtime = runtime(limits, vec![external]);
    let circuit = bell();

    let no_opt_in = request(Vec::new(), 64);
    let error = runtime.prepare_job(&circuit, &no_opt_in).unwrap_err();
    assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);
    assert!(error
        .details
        .get("rejected")
        .map(|text| text.contains("allow_external_engines") || text.contains("explicit"))
        .unwrap_or(false));

    let mut opted_in = request(vec!["local-aer-statevector"], 200);
    opted_in.policy.allow_external_engines = true;
    assert_eq!(opted_in.backend, BackendSelection::Auto);
    let prepared = runtime.prepare_job(&circuit, &opted_in).unwrap();
    assert_eq!(prepared.plan.backend, "local-aer-statevector");
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    match outcome.result {
        qrt_core::ExecutionResult::Counts { counts } => {
            assert_eq!(counts.shots, 200);
            assert!(counts
                .counts
                .keys()
                .all(|bits| bits == "00" || bits == "11"));
        }
        other => panic!("expected counts, got {}", other.kind()),
    }
}

#[test]
fn approximation_still_requires_explicit_opt_in_separately() {
    if !tools_python_ready() {
        eprintln!("BLOCKED_ENV: pinned Aer tool environment is unavailable");
        return;
    }
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let noise = Arc::new(AdvancedBackend::new(AdvancedKind::Noise, limits, now))
        as Arc<dyn qrt_engine::Backend>;
    let runtime = runtime(limits, vec![noise]);
    let circuit = bell();

    let mut request = request(vec!["local-aer-noise"], 64);
    request.policy.allow_external_engines = true;
    let error = runtime.prepare_job(&circuit, &request).unwrap_err();
    assert_eq!(error.kind, qrt_core::ErrorKind::BackendUnavailable);

    request.policy.allow_approximation = true;
    request
        .backend_options
        .insert("noise_model".to_string(), "depolarizing".to_string());
    let prepared = runtime.prepare_job(&circuit, &request).unwrap();
    assert_eq!(prepared.plan.backend, "local-aer-noise");
    assert_eq!(prepared.plan.mode, qrt_core::ExecutionMode::NoisySimulation);
}

#[test]
fn gpu_auto_after_measured_probe_executes_real_worker_when_available() {
    let limits = Limits::default();
    let runtime = QrtRuntime::new(limits).unwrap();
    let gpu = runtime
        .registry()
        .get("local-gpu-statevector")
        .expect("local GPU backend is registered");
    if !gpu.availability().available {
        eprintln!("BLOCKED_ENV: local GPU worker is not available on this host");
        return;
    }
    let circuit = bell();
    let mut explicit = request(Vec::new(), 64);
    explicit.backend = BackendSelection::Id {
        id: "local-gpu-statevector".to_string(),
    };
    let probe = runtime.prepare_job(&circuit, &explicit).unwrap();
    let outcome = runtime
        .run_prepared(&probe, qrt_core::CancelToken::new())
        .unwrap();
    assert_eq!(outcome.provenance.selected_backend, "local-gpu-statevector");

    let mut automatic = request(vec!["local-gpu-statevector"], 64);
    automatic.policy.allow_external_engines = true;
    assert_eq!(automatic.backend, BackendSelection::Auto);
    let prepared = runtime.prepare_job(&circuit, &automatic).unwrap();
    assert_eq!(prepared.plan.backend, "local-gpu-statevector");
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    assert_eq!(outcome.provenance.selected_backend, "local-gpu-statevector");
}
