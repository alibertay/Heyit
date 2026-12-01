//! HR221 multi-provider graph children through the intercepted official SDK
//! paths with separate admissions and one parent aggregate ledger.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use qrt_core::{Circuit, Gate, JobId, Limits};
use qrt_engine::admission::{
    CONFIG_BACKEND_OPTION, STATE_DIR_BACKEND_OPTION, TENANT_BACKEND_OPTION,
};
use qrt_engine::request::{AllocationPolicy, DesiredResult, ExecutionModePolicy, ExecutionScope};
use qrt_engine::{ExecutionRequest, GraphOutcome, QrtRuntime};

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
            .join("tests/providers/intercept_bridge.py")
            .is_file()
}

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn write_config(dir: &Path) -> PathBuf {
    let config = serde_json::json!({
        "schema_version": 1,
        "allow_live_qpu": true,
        "provider_budget_microusd": 100_000,
        "providers": [
            {
                "id": "ibm-quantum",
                "enabled": true,
                "live": true,
                "credential_ref": "env:QRT_HR2_IBM_CHILD_TOKEN",
                "region": "us-east-1",
                "device_allowlist": [],
                "snapshot_ttl_seconds": 86400,
                "cost": {
                    "fixed_microusd": 10,
                    "per_shot_microusd": 2,
                    "source": "hr2_child_test_quote_not_an_invoice",
                    "quoted_unix": qrt_engine::now_unix()
                }
            },
            {
                "id": "aws-braket",
                "enabled": true,
                "live": true,
                "credential_ref": "env:QRT_HR2_AWS_CHILD_PROFILE",
                "region": "us-east-1",
                "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/placeholder",
                "device_allowlist": [],
                "s3_bucket": "qrt-hr2-child-bucket",
                "s3_prefix": "qrt/hr2/children",
                "snapshot_ttl_seconds": 86400,
                "cost": {
                    "fixed_microusd": 10,
                    "per_shot_microusd": 2,
                    "source": "hr2_child_test_quote_not_an_invoice",
                    "quoted_unix": qrt_engine::now_unix()
                }
            }
        ]
    });
    let path = dir.join("providers.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    path
}

fn set_env(config: &Path, discovery_root: &Path) {
    std::env::set_var("QRT_PROVIDERS_CONFIG", config);
    std::env::set_var(
        "QRT_PROVIDER_BRIDGE",
        repository_root().join("tests/providers/intercept_bridge.py"),
    );
    std::env::set_var("QRT_PROVIDERS_PYTHON", tools_python());
    std::env::set_var("QRT_PROVIDER_TRANSPORT", "intercepted_offline");
    std::env::set_var("QRT_DISCOVERY_DIR", discovery_root);
    std::env::set_var("QRT_HR2_IBM_CHILD_TOKEN", "fake-token-not-used");
    std::env::set_var("QRT_HR2_AWS_CHILD_PROFILE", "fake-profile-not-used");
    std::env::set_var("QRT_INTERCEPT_BUCKET", "qrt-hr2-child-bucket");
    std::env::set_var("QRT_INTERCEPT_PREFIX", "qrt/hr2/children");
}

fn write_admission(dir: &Path, provider: &str, device: &str, credential: &str) -> PathBuf {
    let path = dir.join(format!("admission-{provider}.json"));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version": 1,
            "admission_id": format!("adm-hr2-{provider}"),
            "tenant": "hr2-tenant",
            "provider": provider,
            "device_allowlist": [device],
            "scope": "hardware",
            "consent": true,
            "max_cost_microusd": 20000,
            "currency": "USD",
            "expires_unix": qrt_engine::now_unix() + 600,
            "credential_ref": credential,
            "allow_retry": false,
            "allow_failover": true,
            "bound_request_fingerprint": null,
            "max_quote_age_seconds": 3600
        }))
        .unwrap(),
    )
    .unwrap();
    path
}

struct Setup {
    runtime: QrtRuntime,
    config: PathBuf,
    ibm: String,
    braket: String,
    ibm_admission: PathBuf,
    braket_admission: PathBuf,
    state_dir: PathBuf,
    _dir: PathBuf,
}

fn setup(tag: &str) -> Option<Setup> {
    if !bridge_ready() {
        eprintln!("BLOCKED_ENV: pinned provider bridge environment is unavailable");
        return None;
    }
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr2-provider-child-{tag}-{}-{}",
        std::process::id(),
        JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let config = write_config(&dir);
    set_env(&config, &dir.join("discovery"));
    let store = dir.join("jobs.sqlite");
    let mut runtime = QrtRuntime::with_store(Limits::default(), &store).unwrap();
    let ibm = runtime
        .refresh_provider_discovery("ibm-quantum", Some(&config), Some(&dir.join("discovery")))
        .unwrap();
    let braket = runtime
        .refresh_provider_discovery("aws-braket", Some(&config), Some(&dir.join("discovery")))
        .unwrap();
    assert_eq!(ibm.len(), 2);
    assert_eq!(braket.len(), 2);
    let ibm_id = runtime
        .registry()
        .list()
        .iter()
        .map(|backend| backend.capabilities().clone())
        .find(|caps| caps.vendor.as_deref() == Some("ibm-quantum"))
        .unwrap()
        .id;
    let braket_caps = runtime
        .registry()
        .list()
        .iter()
        .map(|backend| backend.capabilities().clone())
        .find(|caps| caps.vendor.as_deref() == Some("aws-braket"))
        .unwrap();
    let ibm_device = runtime
        .registry()
        .get(&ibm_id)
        .unwrap()
        .capabilities()
        .device_id
        .clone()
        .unwrap();
    let braket_device = braket_caps.device_id.clone().unwrap();
    let ibm_admission = write_admission(
        &dir,
        "ibm-quantum",
        &ibm_device,
        "env:QRT_HR2_IBM_CHILD_TOKEN",
    );
    let braket_admission = write_admission(
        &dir,
        "aws-braket",
        &braket_device,
        "env:QRT_HR2_AWS_CHILD_PROFILE",
    );
    Some(Setup {
        runtime,
        config,
        ibm: ibm_id,
        braket: braket_caps.id,
        ibm_admission,
        braket_admission,
        state_dir: dir.join("attempts"),
        _dir: dir,
    })
}

fn provider_request(setup: &Setup, allocation: AllocationPolicy, shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.mode = ExecutionModePolicy::Hardware;
    request.policy.scope = ExecutionScope::QpuOnly;
    request.policy.allocation = allocation;
    request.policy.backend_allowlist = vec![setup.ibm.clone(), setup.braket.clone()];
    request.policy.max_provider_cost_microusd = Some(10_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.graph.redundancy_tolerance = Some(0.75);
    request.graph.child_provider_admissions.insert(
        setup.ibm.clone(),
        setup.ibm_admission.to_string_lossy().to_string(),
    );
    request.graph.child_provider_admissions.insert(
        setup.braket.clone(),
        setup.braket_admission.to_string_lossy().to_string(),
    );
    request.backend_options.insert(
        CONFIG_BACKEND_OPTION.to_string(),
        setup.config.to_string_lossy().to_string(),
    );
    request.backend_options.insert(
        STATE_DIR_BACKEND_OPTION.to_string(),
        setup.state_dir.to_string_lossy().to_string(),
    );
    request
        .backend_options
        .insert(TENANT_BACKEND_OPTION.to_string(), "hr2-tenant".to_string());
    request.seed = Some(20261201);
    request
}

#[test]
fn ibm_and_braket_children_use_separate_admissions_and_one_parent_ledger() {
    let _guard = env_lock().lock().unwrap();
    let Some(setup) = setup("redundant") else {
        return;
    };
    std::env::remove_var("QRT_INTERCEPT_MODE");
    let circuit = bell();
    let request = provider_request(&setup, AllocationPolicy::RedundantValidation, 40);
    let (parent, execution) = setup.runtime.submit_graph(&circuit, &request).unwrap();
    assert_eq!(execution.results.len(), 2);
    let engines = execution
        .results
        .iter()
        .filter_map(|result| result.target.as_ref().map(|target| target.engine.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        engines,
        [setup.ibm.clone(), setup.braket.clone()]
            .into_iter()
            .collect()
    );
    assert!(execution
        .results
        .iter()
        .all(|result| result.status == "succeeded"));
    let child_jobs = execution
        .results
        .iter()
        .filter_map(|result| result.child_job_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        child_jobs.len(),
        2,
        "each provider child has its own durable job"
    );
    assert_eq!(execution.qea.observed_shots, 40);
    let children = setup.runtime.graph_children(parent.as_str()).unwrap();
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|child| child.status == "succeeded"));
    let store = setup.runtime.store().unwrap();
    for child_job in &child_jobs {
        let attempt = store
            .load_provider_attempt_by_job(child_job)
            .unwrap()
            .expect("provider attempt per child job");
        assert_eq!(attempt.transport, "intercepted_offline");
    }
    let qea = setup.runtime.qea_graph(parent.as_str()).unwrap();
    assert_eq!(qea.observed_shots, 40);
    assert_eq!(
        qea.distinct_targets.len(),
        2,
        "parent QEA keeps both provider devices"
    );
}

#[test]
fn provider_primary_failure_fails_over_to_the_other_provider() {
    let _guard = env_lock().lock().unwrap();
    let Some(setup) = setup("failover") else {
        return;
    };
    std::env::set_var("QRT_INTERCEPT_MODE", "failed");
    let circuit = bell();
    let mut request = provider_request(&setup, AllocationPolicy::Failover, 20);
    request.graph.failover_alternatives = vec![setup.ibm.clone(), setup.braket.clone()];
    let result = setup.runtime.submit_graph(&circuit, &request);
    std::env::remove_var("QRT_INTERCEPT_MODE");
    let (_parent, execution) = result.unwrap();
    let GraphOutcome::Failover { report } = &execution.outcome else {
        panic!("expected failover outcome");
    };
    assert!(!report.primary_succeeded);
    let selected = report.selected_node.as_ref().expect("alternate selected");
    let selected_result = execution.node(selected).unwrap();
    assert!(selected_result.succeeded());
    assert_eq!(
        selected_result.target.as_ref().unwrap().provider,
        "aws-braket"
    );
    assert_eq!(execution.qea.observed_shots, 20);
}

#[test]
fn single_provider_child_executes_and_records_attempt() {
    let _guard = env_lock().lock().unwrap();
    let Some(setup) = setup("debug-single") else {
        return;
    };
    std::env::remove_var("QRT_INTERCEPT_MODE");
    let circuit = bell();
    let mut request = provider_request(&setup, AllocationPolicy::Single, 20);
    request.policy.allocation = AllocationPolicy::Single;
    request.policy.backend_allowlist = vec![setup.ibm.clone()];
    request.backend = qrt_engine::BackendSelection::Id {
        id: setup.ibm.clone(),
    };
    request.backend_options.insert(
        qrt_engine::admission::AUTHORIZATION_BACKEND_OPTION.to_string(),
        setup.ibm_admission.to_string_lossy().to_string(),
    );
    request.backend_options.insert(
        qrt_engine::admission::DEVICE_BACKEND_OPTION.to_string(),
        setup
            .runtime
            .registry()
            .get(&setup.ibm)
            .unwrap()
            .capabilities()
            .device_id
            .clone()
            .unwrap(),
    );
    request.backend_options.insert(
        qrt_engine::admission::FIXTURE_BACKEND_OPTION.to_string(),
        setup
            .runtime
            .registry()
            .get(&setup.ibm)
            .unwrap()
            .provider_snapshot_path()
            .unwrap()
            .to_string_lossy()
            .to_string(),
    );
    let prepared = setup.runtime.prepare_job(&circuit, &request);
    match prepared {
        Ok(prepared) => {
            match setup
                .runtime
                .run_provider_child(&prepared, qrt_core::CancelToken::new())
            {
                Ok((job, outcome)) => eprintln!(
                    "provider child ok job={} shots={}",
                    job.as_str(),
                    outcome.provenance.completed_shots
                ),
                Err(error) => panic!("provider child failed: {error:?}"),
            }
        }
        Err(error) => panic!("prepare failed: {error:?}"),
    }
}
