//! HR13-HR15 integration tests through the common runtime with the real
//! provider bridge and an intercepted, offline-only SDK transport.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

use qrt_core::{Circuit, ErrorKind, ExecutionMode, Gate, JobId, Limits};
use qrt_engine::admission::ProviderAttemptRecord;
use qrt_engine::lifecycle::{JobState, NewJob};
use qrt_engine::request::{BackendSelection, DesiredResult, ExecutionModePolicy, ExecutionRequest};
use qrt_engine::{QrtRuntime, Store};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .to_path_buf()
}

fn tools_python() -> PathBuf {
    let candidate = repository_root().join(".venv-tools/Scripts/python.exe");
    if candidate.is_file() {
        candidate
    } else {
        repository_root().join(".venv-tools/bin/python")
    }
}

fn bridge_ready() -> bool {
    tools_python().is_file()
        && repository_root()
            .join("python/qrt_providers/bridge.py")
            .is_file()
}

macro_rules! require_bridge {
    () => {
        if !bridge_ready() {
            eprintln!("BLOCKED_ENV: pinned provider bridge environment is unavailable");
            return;
        }
    };
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr14-{tag}-{}-{}",
        std::process::id(),
        JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn write_ibm_fixture(dir: &Path, cost_known: bool, quoted_unix: u64) -> PathBuf {
    let mut fixture: Value = serde_json::from_slice(
        &std::fs::read(repository_root().join("tests/providers/fixtures/ibm_target_5q.json"))
            .unwrap(),
    )
    .unwrap();
    if cost_known {
        fixture["cost"] = json!({
            "fixed_microusd": 10,
            "per_shot_microusd": 2,
            "source": "hr14_dated_offline_test_quote",
            "quoted_unix": quoted_unix,
        });
        fixture["queue"] = json!({
            "known": true,
            "estimate_seconds": 0.5,
            "source": "hr14_offline_test_queue",
        });
    }
    let path = dir.join(format!("ibm_fixture-{}.json", JobId::generate()));
    std::fs::write(&path, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();
    path
}

fn write_braket_fixture(dir: &Path, cost_known: bool, quoted_unix: u64) -> PathBuf {
    let mut fixture: Value = serde_json::from_slice(
        &std::fs::read(repository_root().join("tests/providers/fixtures/braket_qpu_device.json"))
            .unwrap(),
    )
    .unwrap();
    if cost_known {
        fixture["cost"] = json!({
            "fixed_microusd": 10,
            "per_shot_microusd": 2,
            "source": "hr14_dated_offline_test_quote",
            "quoted_unix": quoted_unix,
        });
        fixture["queue"] = json!({
            "known": true,
            "estimate_seconds": 0.5,
            "source": "hr14_offline_test_queue",
        });
    }
    let path = dir.join(format!("braket_fixture-{}.json", JobId::generate()));
    std::fs::write(&path, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();
    path
}

fn write_config(dir: &Path, provider: &str, fixture: &Path, budget_microusd: u64) -> PathBuf {
    let entry = if provider == "ibm-quantum" {
        json!({
            "id": "ibm-quantum",
            "enabled": true,
            "live": true,
            "credential_ref": "env:QRT_HR14_IBM_TOKEN",
            "device": "offline-ibm-5q-line-fixture",
            "device_allowlist": ["offline-ibm-5q-line-fixture"],
            "offline_fixture": fixture.to_string_lossy(),
            "snapshot_ttl_seconds": 86400,
        })
    } else {
        json!({
            "id": "aws-braket",
            "enabled": true,
            "live": true,
            "credential_ref": "env:QRT_HR14_AWS_PROFILE",
            "region": "us-east-1",
            "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
            "device_allowlist": ["arn:aws:braket:us-east-1::device/qpu/fixture/offline"],
            "s3_bucket": "qrt-hr14-test-bucket",
            "s3_prefix": "qrt/hr14",
            "offline_fixture": fixture.to_string_lossy(),
            "snapshot_ttl_seconds": 86400,
        })
    };
    let path = dir.join(format!("providers-{}.json", JobId::generate()));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "allow_live_qpu": true,
            "provider_budget_microusd": budget_microusd,
            "providers": [entry],
        }))
        .unwrap(),
    )
    .unwrap();
    path
}

fn write_admission(
    dir: &Path,
    provider: &str,
    tenant: &str,
    device: &str,
    ceiling: u64,
    expires_unix: u64,
    bound_fingerprint: Option<&str>,
) -> PathBuf {
    let credential = if provider == "ibm-quantum" {
        "env:QRT_HR14_IBM_TOKEN"
    } else {
        "env:QRT_HR14_AWS_PROFILE"
    };
    let path = dir.join(format!(
        "admission-{provider}-{tenant}-{}.json",
        JobId::generate()
    ));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "admission_id": format!("adm-hr14-{provider}"),
            "tenant": tenant,
            "provider": provider,
            "device_allowlist": [device],
            "scope": "hardware",
            "consent": true,
            "max_cost_microusd": ceiling,
            "currency": "USD",
            "expires_unix": expires_unix,
            "credential_ref": credential,
            "allow_retry": false,
            "allow_failover": false,
            "bound_request_fingerprint": bound_fingerprint,
            "max_quote_age_seconds": 3600,
        }))
        .unwrap(),
    )
    .unwrap();
    path
}

fn set_provider_env(config: &Path, admission: &Path, state_dir: &Path, tenant: &str) {
    std::env::set_var("QRT_PROVIDERS_CONFIG", config);
    std::env::set_var(
        "QRT_PROVIDER_BRIDGE",
        repository_root().join("tests/providers/intercept_bridge.py"),
    );
    std::env::set_var("QRT_PROVIDERS_PYTHON", tools_python());
    std::env::set_var("QRT_HR14_IBM_TOKEN", "dummy-not-a-secret");
    std::env::set_var("QRT_HR14_AWS_PROFILE", "dummy-profile-not-a-secret");
    std::env::set_var("QRT_INTERCEPT_BUCKET", "qrt-hr14-test-bucket");
    std::env::set_var("QRT_INTERCEPT_PREFIX", "qrt/hr14");
    std::env::set_var("QRT_INTERCEPT_MODE", "success");
    std::env::set_var("QRT_INTERCEPT_SHOTS", "20");
    std::env::set_var("QRT_INTERCEPT_CLBITS", "2");
    std::env::set_var("QRT_INTERCEPT_QUBITS", "2");
    std::env::set_var("QRT_INTERCEPT_REGISTER", "c");
    std::env::set_var("QRT_INTERCEPT_USAGE_MICROUSD", "50");
    std::env::set_var("QRT_INTERCEPT_STATUS", "DONE");
    std::env::set_var("QRT_PROVIDER_TRANSPORT", "intercepted_offline");
    let _ = admission;
    let _ = state_dir;
    let _ = tenant;
}

fn provider_request(
    provider: &str,
    admission: &Path,
    config: &Path,
    state_dir: &Path,
    tenant: &str,
    shots: u64,
    cap: u64,
) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.mode = ExecutionModePolicy::Hardware;
    request.policy.max_provider_cost_microusd = Some(cap);
    request.policy.backend_allowlist = vec![format!("provider-{provider}")];
    request.backend = BackendSelection::Id {
        id: format!("provider-{provider}"),
    };
    request.seed = Some(7);
    request.backend_options.insert(
        "provider_authorization".to_string(),
        admission.to_string_lossy().to_string(),
    );
    request.backend_options.insert(
        "provider_config".to_string(),
        config.to_string_lossy().to_string(),
    );
    request.backend_options.insert(
        "provider_state_dir".to_string(),
        state_dir.to_string_lossy().to_string(),
    );
    request
        .backend_options
        .insert("provider_tenant".to_string(), tenant.to_string());
    request
}

fn store_path(dir: &Path) -> PathBuf {
    dir.join("jobs.sqlite")
}

#[test]
fn ibm_generic_run_submits_polls_results_and_late_reconcile_is_fenced() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("ibm-success");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-5q-line-fixture",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let report = runtime.run(&bell(), &request).unwrap();
    let job_id = report.job_id.clone().unwrap();
    assert_eq!(
        report.outcome.provenance.mode,
        ExecutionMode::IdealSimulation
    );
    assert_eq!(
        report.outcome.provenance.backend_kind,
        qrt_core::BackendKind::Simulator
    );
    assert!(report
        .outcome
        .provenance
        .notes
        .iter()
        .any(|note| note.contains("intercepted SDK")));
    match &report.outcome.result {
        qrt_core::ExecutionResult::Counts { counts } => {
            assert_eq!(counts.shots, 20);
            assert!(counts.counts.keys().all(|key| key == "00" || key == "11"));
        }
        _ => panic!("expected counts"),
    }
    let record = runtime.get_job(&job_id).unwrap();
    assert_eq!(record.state, JobState::Succeeded);
    let store = runtime.store().unwrap();
    let budget = store.provider_budget_entry(&job_id).unwrap().unwrap();
    assert_eq!(budget.state, "settled");
    assert_eq!(budget.actual_microusd, Some(50));
    let attempt = store
        .load_provider_attempt_by_job(&job_id)
        .unwrap()
        .unwrap();
    assert!(attempt.external_id.is_some());
    assert_eq!(attempt.transport, "intercepted_offline");
    let incidents = store.provider_incidents(&job_id, 50).unwrap();
    assert!(incidents
        .iter()
        .any(|incident| incident.kind == "provider_external_identity"));

    let late = runtime.reconcile_job(&job_id).unwrap();
    assert!(late.late_result);
    assert!(late.terminal);
    let record = runtime.get_job(&job_id).unwrap();
    assert_eq!(record.state, JobState::Succeeded);
    assert_eq!(
        record
            .events
            .iter()
            .filter(|event| event.reason == "result_committed")
            .count(),
        1
    );
    assert!(record
        .events
        .iter()
        .any(|event| event.reason == "late_provider_result_observed"));
    let repeated = runtime.reconcile_job(&job_id).unwrap();
    assert!(repeated.late_result);
    let record = runtime.get_job(&job_id).unwrap();
    assert_eq!(
        record
            .events
            .iter()
            .filter(|event| event.reason == "result_committed")
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn braket_generic_run_reports_unknown_usage_and_late_billing_incident() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("braket-success");
    let now = qrt_engine::now_unix();
    let fixture = write_braket_fixture(&dir, true, now);
    let config = write_config(&dir, "aws-braket", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "aws-braket",
        "tenant-hr14",
        "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_STATUS", "COMPLETED");
    std::env::remove_var("QRT_INTERCEPT_USAGE_MICROUSD");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "aws-braket",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let report = runtime.run(&bell(), &request).unwrap();
    let job_id = report.job_id.clone().unwrap();
    match &report.outcome.result {
        qrt_core::ExecutionResult::Counts { counts } => {
            assert_eq!(counts.shots, 20);
            assert!(counts.counts.keys().all(|key| key == "00" || key == "11"));
        }
        _ => panic!("expected counts"),
    }
    let record = runtime.get_job(&job_id).unwrap();
    let attempt = runtime
        .provider_attempt(&job_id)
        .unwrap()
        .expect("provider attempt persisted");
    assert!(attempt
        .external_id
        .as_deref()
        .unwrap()
        .contains("quantum-task"));
    let store = runtime.store().unwrap();
    let budget = store.provider_budget_entry(&job_id).unwrap().unwrap();
    assert_eq!(budget.state, "uncertain");
    assert_eq!(budget.reserved_microusd, 50);
    store
        .settle_provider_budget(
            &job_id,
            Some(51),
            qrt_engine::now_unix(),
            "late_provider_bill",
        )
        .unwrap();
    let budget = store.provider_budget_entry(&job_id).unwrap().unwrap();
    assert_eq!(budget.state, "settled");
    assert_eq!(budget.actual_microusd, Some(51));
    assert!(store
        .provider_incidents(&job_id, 50)
        .unwrap()
        .iter()
        .any(|incident| incident.kind == "provider_overspend"));
    assert_eq!(record.state, JobState::Succeeded);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn admission_and_budget_refusals_have_no_provider_side_effects() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("refusals");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let device = "offline-ibm-5q-line-fixture";
    set_provider_env(
        &config,
        &admission_path_placeholder(&dir),
        &state_dir,
        "tenant-hr14",
    );
    let store = Arc::new(Store::open(&store_path(&dir)).unwrap());
    // Missing admission: preserve the default refusal.
    let mut no_admission = provider_request(
        "ibm-quantum",
        Path::new("missing.json"),
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    no_admission
        .backend_options
        .remove("provider_authorization");
    let configured_runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    // No admission at all: planner sees the provider but execution refuses.
    let error = configured_runtime.run(&bell(), &no_admission).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert_eq!(
        error.details.get("provider_code").map(String::as_str),
        Some("PROVIDER_REQUIRES_EXPLICIT_PATH")
    );
    assert!(store
        .load_provider_attempt_by_job("job-missing")
        .unwrap()
        .is_none());
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);

    // Expired admission.
    let expired = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        device,
        50_000,
        now - 10,
        None,
    );
    let request = provider_request(
        "ibm-quantum",
        &expired,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = configured_runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Security);
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);

    // Wrong tenant.
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        device,
        50_000,
        now + 3600,
        None,
    );
    let mut wrong_tenant = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-other",
        20,
        50_000,
    );
    wrong_tenant
        .backend_options
        .insert("provider_tenant".to_string(), "tenant-other".to_string());
    let error = configured_runtime.run(&bell(), &wrong_tenant).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Security);
    assert_eq!(
        error.details.get("provider_code").map(String::as_str),
        Some("TENANT_MISMATCH")
    );

    // Wrong device.
    let wrong_device = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-other-device",
        50_000,
        now + 3600,
        None,
    );
    let request = provider_request(
        "ibm-quantum",
        &wrong_device,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = configured_runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Security);
    assert_eq!(
        error.details.get("provider_code").map(String::as_str),
        Some("DEVICE_NOT_ALLOWED")
    );

    // Unsupported provider feature: refused before any reservation/provider write.
    let mut unsupported = bell();
    unsupported.reset(0).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = configured_runtime.run(&unsupported, &request).unwrap_err();
    assert!(matches!(
        error.kind,
        ErrorKind::Unsupported | ErrorKind::BackendUnavailable
    ));
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);
    assert!(store
        .load_provider_attempt_by_job("job-missing")
        .unwrap()
        .is_none());

    // Unknown/stale quote: no reservation and no attempt.
    let stale_fixture = write_ibm_fixture(&dir, true, now - 100_000);
    let stale_config = write_config(&dir, "ibm-quantum", &stale_fixture, 100_000);
    set_provider_env(&stale_config, &admission, &state_dir, "tenant-hr14");
    let stale_runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &stale_config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = stale_runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(
        error.kind,
        ErrorKind::Budget,
        "stale quote error: {error:?}"
    );
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);
    assert!(store
        .load_provider_attempt_by_job("job-missing")
        .unwrap()
        .is_none());

    // Disabled spend cap.
    let free_config = write_config(&dir, "ibm-quantum", &fixture, 0);
    set_provider_env(&free_config, &admission, &state_dir, "tenant-hr14");
    let free_runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &free_config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = free_runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Budget);
    assert_eq!(
        error.details.get("provider_code").map(String::as_str),
        Some("UNBOUNDED_SPEND")
    );

    // Exhausted global budget: reservation is refused before submit.
    let tight_config = write_config(&dir, "ibm-quantum", &fixture, 1);
    set_provider_env(&tight_config, &admission, &state_dir, "tenant-hr14");
    let tight_runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &tight_config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = tight_runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Budget);
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);
    assert!(store
        .load_provider_attempt_by_job("job-missing")
        .unwrap()
        .is_none());

    // Missing credential: refused before any SDK sampler is reached; the
    // reservation is explicitly released.
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::remove_var("QRT_HR14_IBM_TOKEN");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = runtime.run(&bell(), &request).unwrap_err();
    assert!(
        matches!(
            error.kind,
            ErrorKind::Security | ErrorKind::BackendUnavailable
        ),
        "missing credential error: {error:?}"
    );
    assert_eq!(
        error.details.get("provider_code").map(String::as_str),
        Some("AUTH_REQUIRED"),
        "missing credential error: {error:?}"
    );
    assert_eq!(store.provider_budget_total_reserved().unwrap(), 0);
    std::env::set_var("QRT_HR14_IBM_TOKEN", "dummy-not-a-secret");

    // Tampered plan binding.
    let unbound = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        device,
        50_000,
        now + 3600,
        None,
    );
    let request = provider_request(
        "ibm-quantum",
        &unbound,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let prepared = runtime.prepare_job(&bell(), &request).unwrap();
    let bound = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        device,
        50_000,
        now + 3600,
        Some(&"f".repeat(64)),
    );
    let mut tampered = request.clone();
    tampered.backend_options.insert(
        "provider_authorization".to_string(),
        bound.to_string_lossy().to_string(),
    );
    let error = runtime.run(&bell(), &tampered).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Security);
    let _ = prepared;
    let _ = std::fs::remove_dir_all(dir);
}

fn admission_path_placeholder(dir: &Path) -> PathBuf {
    dir.join("missing-admission.json")
}

#[test]
fn ambiguous_submission_survives_restart_and_is_never_resubmitted() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("ambiguous");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-5q-line-fixture",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_MODE", "lost_ack");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = runtime.run(&bell(), &request).unwrap_err();
    assert_eq!(error.kind, ErrorKind::UnknownSubmission);
    let job_id = runtime.list_jobs(10).unwrap()[0].id.clone();
    let record = runtime.get_job(&job_id).unwrap();
    assert_eq!(record.state, JobState::SubmissionUnknown);
    let store = runtime.store().unwrap();
    let attempt = store
        .load_provider_attempt_by_job(&job_id)
        .unwrap()
        .expect("attempt persisted before submission");
    assert!(attempt.external_id.is_none());
    assert_eq!(
        store.provider_budget_entry(&job_id).unwrap().unwrap().state,
        "uncertain"
    );
    let unresolved = runtime.reconcile_job(&job_id).unwrap();
    assert!(unresolved.unresolved);
    assert_eq!(unresolved.status, "SUBMISSION_UNKNOWN");
    assert!(store
        .load_provider_attempt_by_job(&job_id)
        .unwrap()
        .unwrap()
        .external_id
        .is_none());

    // Simulate an operator obtaining the external identity out-of-band and a
    // restart. The same durable attempt reconciles exactly once.
    drop(runtime);
    let journal_path = state_dir.join("provider_attempts.json");
    let mut journal: Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    journal["attempts"][&attempt.attempt_id]["external_id"] = json!("intercept-ibm-job-0001");
    journal["attempts"][&attempt.attempt_id]["state"] = json!("submitted");
    std::fs::write(&journal_path, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
    store
        .set_provider_external_id(
            &attempt.attempt_id,
            "intercept-ibm-job-0001",
            qrt_engine::now_unix(),
        )
        .unwrap();
    std::env::set_var("QRT_INTERCEPT_MODE", "success");
    let restarted = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let report = restarted.reconcile_job(&job_id).unwrap();
    assert_eq!(report.status, "RECONCILED");
    assert!(report.outcome.is_some());
    let record = restarted.get_job(&job_id).unwrap();
    assert_eq!(record.state, JobState::Reconciled);
    assert_eq!(
        record
            .events
            .iter()
            .filter(|event| event.reason == "result_reconciled")
            .count(),
        1
    );
    let repeated = restarted.reconcile_job(&job_id).unwrap();
    assert!(repeated.late_result);
    let record = restarted.get_job(&job_id).unwrap();
    assert_eq!(
        record
            .events
            .iter()
            .filter(|event| reason_is_result(event.reason.as_str()))
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn reason_is_result(reason: &str) -> bool {
    reason == "result_committed" || reason == "result_reconciled"
}

#[test]
fn cancellation_is_requested_but_never_treated_as_no_bill() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("cancel");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-5q-line-fixture",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_MODE", "running");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let store = runtime.store().unwrap();
    // Exercise the common provider cancel path on a durable running job with a
    // known external identity.
    let job_id = JobId::generate();
    store
        .create_job(&NewJob {
            id: job_id.clone(),
            request_fingerprint: "a".repeat(64),
            input_hash: qrt_core::hash_circuit(&bell()),
            created_unix: now,
            reserved_cost_microusd: 50,
            seed: Some(7),
        })
        .unwrap();
    store
        .transition(job_id.as_str(), JobState::Validated, now, "v", None)
        .unwrap();
    store
        .attach_plan(
            job_id.as_str(),
            &"b".repeat(64),
            "provider-ibm-quantum",
            50,
            now,
        )
        .unwrap();
    store.enqueue(job_id.as_str(), now).unwrap();
    store
        .begin_attempt(job_id.as_str(), "att-cancel-1", None, now)
        .unwrap();
    store.mark_running(job_id.as_str(), now).unwrap();
    let canonical = qrt_engine::providers::canonical_circuit_for_test(&bell()).unwrap();
    let attempt = ProviderAttemptRecord {
        schema_version: qrt_engine::admission::PROVIDER_ATTEMPT_SCHEMA_VERSION,
        job_id: job_id.as_str().to_string(),
        attempt_id: "att-cancel-1".to_string(),
        provider: "ibm-quantum".to_string(),
        device: "offline-ibm-5q-line-fixture".to_string(),
        config_path: config.to_string_lossy().to_string(),
        fixture_path: fixture.to_string_lossy().to_string(),
        state_dir: state_dir.to_string_lossy().to_string(),
        credential_env: "QRT_HR14_IBM_TOKEN".to_string(),
        shots: 20,
        seed: 7,
        request_fingerprint: "a".repeat(64),
        plan_hash: "b".repeat(64),
        canonical_circuit: canonical,
        external_id: Some("intercept-ibm-job-0001".to_string()),
        transport: "intercepted_offline".to_string(),
    };
    store.save_provider_attempt(&attempt, now).unwrap();
    store
        .try_reserve_provider_budget(job_id.as_str(), 50, 100_000, now, "test")
        .unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("provider_attempts.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "attempts": {
                "att-cancel-1": {
                    "attempt_id": "att-cancel-1",
                    "provider": "ibm-quantum",
                    "request_fingerprint": "a".repeat(64),
                    "client_token": null,
                    "external_id": "intercept-ibm-job-0001",
                    "state": "submitted",
                    "status": "SUBMITTED",
                    "usage": null,
                    "updated_unix": now,
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let report = runtime.cancel_provider_job(job_id.as_str()).unwrap();
    assert_eq!(report.status, "CANCELLED");
    let record = runtime.get_job(job_id.as_str()).unwrap();
    assert_eq!(record.state, JobState::CancellationRequested);
    let budget = store
        .provider_budget_entry(job_id.as_str())
        .unwrap()
        .unwrap();
    assert_eq!(budget.state, "reserved");
    assert!(store
        .provider_incidents(job_id.as_str(), 10)
        .unwrap()
        .iter()
        .any(|incident| incident.kind == "provider_cancel_requested"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn braket_cancellation_uses_the_real_task_boundary_and_retains_funds() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("braket-cancel");
    let now = qrt_engine::now_unix();
    let fixture = write_braket_fixture(&dir, true, now);
    let config = write_config(&dir, "aws-braket", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "aws-braket",
        "tenant-hr14",
        "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_MODE", "running");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let store = runtime.store().unwrap();
    let job_id = JobId::generate();
    store
        .create_job(&NewJob {
            id: job_id.clone(),
            request_fingerprint: "a".repeat(64),
            input_hash: qrt_core::hash_circuit(&bell()),
            created_unix: now,
            reserved_cost_microusd: 50,
            seed: Some(7),
        })
        .unwrap();
    store
        .transition(job_id.as_str(), JobState::Validated, now, "v", None)
        .unwrap();
    store
        .attach_plan(
            job_id.as_str(),
            &"b".repeat(64),
            "provider-aws-braket",
            50,
            now,
        )
        .unwrap();
    store.enqueue(job_id.as_str(), now).unwrap();
    store
        .begin_attempt(job_id.as_str(), "att-braket-cancel-1", None, now)
        .unwrap();
    store.mark_running(job_id.as_str(), now).unwrap();
    let canonical = qrt_engine::providers::canonical_circuit_for_test(&bell()).unwrap();
    let task_arn = "arn:aws:braket:us-east-1:000000000000:quantum-task/intercept-offline-1";
    let attempt = ProviderAttemptRecord {
        schema_version: qrt_engine::admission::PROVIDER_ATTEMPT_SCHEMA_VERSION,
        job_id: job_id.as_str().to_string(),
        attempt_id: "att-braket-cancel-1".to_string(),
        provider: "aws-braket".to_string(),
        device: "arn:aws:braket:us-east-1::device/qpu/fixture/offline".to_string(),
        config_path: config.to_string_lossy().to_string(),
        fixture_path: fixture.to_string_lossy().to_string(),
        state_dir: state_dir.to_string_lossy().to_string(),
        credential_env: "QRT_HR14_AWS_PROFILE".to_string(),
        shots: 20,
        seed: 7,
        request_fingerprint: "a".repeat(64),
        plan_hash: "b".repeat(64),
        canonical_circuit: canonical,
        external_id: Some(task_arn.to_string()),
        transport: "intercepted_offline".to_string(),
    };
    store.save_provider_attempt(&attempt, now).unwrap();
    store
        .try_reserve_provider_budget(job_id.as_str(), 50, 100_000, now, "test")
        .unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("provider_attempts.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "attempts": {
                "att-braket-cancel-1": {
                    "attempt_id": "att-braket-cancel-1",
                    "provider": "aws-braket",
                    "request_fingerprint": "a".repeat(64),
                    "client_token": "qrt-offline-token-1",
                    "external_id": task_arn,
                    "state": "submitted",
                    "status": "SUBMITTED",
                    "usage": null,
                    "updated_unix": now,
                    "device": "arn:aws:braket:us-east-1::device/qpu/fixture/offline",
                    "region": "us-east-1",
                    "s3_bucket": "qrt-hr14-test-bucket",
                    "s3_prefix": "qrt/hr14",
                    "shots": 20,
                    "seed": 7,
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let report = runtime.cancel_provider_job(job_id.as_str()).unwrap();
    assert_eq!(report.status, "CANCELLED");
    assert_eq!(
        runtime.get_job(job_id.as_str()).unwrap().state,
        JobState::CancellationRequested
    );
    assert_eq!(
        store
            .provider_budget_entry(job_id.as_str())
            .unwrap()
            .unwrap()
            .state,
        "reserved"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn malformed_result_does_not_commit_a_job() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("malformed");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-5q-line-fixture",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_MODE", "malformed_result");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    let error = runtime.run(&bell(), &request).unwrap_err();
    assert!(
        matches!(
            error.kind,
            ErrorKind::BackendUnavailable | ErrorKind::InvalidInput
        ),
        "unexpected error: {:?}",
        error
    );
    let jobs = runtime.list_jobs(10).unwrap();
    assert_eq!(jobs.len(), 1);
    assert!(jobs[0].state == "submission_unknown" || jobs[0].state == "failed");
    assert!(!jobs[0].has_result);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn split_children_use_intercepted_provider_lifecycle_and_pool_verified_counts() {
    require_bridge!();
    let _guard = env_lock().lock().unwrap();
    let dir = temp_dir("split-provider");
    let now = qrt_engine::now_unix();
    let fixture = write_ibm_fixture(&dir, true, now);
    let config = write_config(&dir, "ibm-quantum", &fixture, 100_000);
    let state_dir = dir.join("attempts");
    let admission = write_admission(
        &dir,
        "ibm-quantum",
        "tenant-hr14",
        "offline-ibm-5q-line-fixture",
        50_000,
        now + 3600,
        None,
    );
    set_provider_env(&config, &admission, &state_dir, "tenant-hr14");
    std::env::set_var("QRT_INTERCEPT_SHOTS", "10");
    let runtime = QrtRuntime::with_store(Limits::default(), &store_path(&dir)).unwrap();
    let mut request = provider_request(
        "ibm-quantum",
        &admission,
        &config,
        &state_dir,
        "tenant-hr14",
        20,
        50_000,
    );
    request.policy.allocation = qrt_engine::request::AllocationPolicy::Split;
    let execution = runtime.run_split(&bell(), &request, &[10, 10]).unwrap();
    assert_eq!(execution.children.len(), 2);
    assert_eq!(execution.pooled.counts.shots, 20);
    assert_eq!(execution.pooled.requested_shots, 20);
    assert_eq!(execution.target.backend_id, "provider-ibm-quantum");
    assert_eq!(execution.target.evidence_class, "configured_live");
    assert!(execution
        .target
        .noise_semantics
        .contains("hardware_stratum"));
    assert!(execution
        .children
        .iter()
        .all(|child| child.outcome.provenance.mode == ExecutionMode::IdealSimulation));
    assert!(execution
        .children
        .iter()
        .all(|child| child.outcome.provenance.selected_backend == "provider-ibm-quantum"));
    let jobs = runtime.list_jobs(10).unwrap();
    assert_eq!(jobs.len(), 2);
    let store = runtime.store().unwrap();
    let mut total_actual = 0u64;
    for job in &jobs {
        assert_eq!(job.state, "succeeded");
        let budget = store.provider_budget_entry(&job.id).unwrap().unwrap();
        assert_eq!(budget.state, "settled");
        total_actual += budget.actual_microusd.unwrap_or(0);
    }
    assert_eq!(total_actual, 100);
    let late = runtime.reconcile_job(&jobs[0].id).unwrap();
    assert!(late.late_result);
    assert!(late.terminal);
    assert_eq!(
        runtime
            .get_job(&jobs[0].id)
            .unwrap()
            .events
            .iter()
            .filter(|event| event.reason == "result_committed")
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(dir);
}
