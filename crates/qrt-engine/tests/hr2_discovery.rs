//! HR205-HR208 bounded discovery tests.
//!
//! These use the real pinned Python SDK objects behind the intercepted bridge
//! transport. No socket is opened and no credential value is required for the
//! fake SDK; only the configured credential *reference* must exist.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use qrt_core::{Circuit, Gate, JobId, Limits};
use qrt_engine::request::{AllocationPolicy, DesiredResult, ExecutionModePolicy, ExecutionScope};
use qrt_engine::QrtRuntime;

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
        "provider_budget_microusd": 0,
        "providers": [
            {
                "id": "ibm-quantum",
                "enabled": true,
                "live": true,
                "credential_ref": "env:QRT_HR2_IBM_DISCOVERY_TOKEN",
                "region": "us-east-1",
                "device_allowlist": [],
                "snapshot_ttl_seconds": 86400,
                "cost": {
                    "fixed_microusd": 10,
                    "per_shot_microusd": 2,
                    "source": "hr2_configured_discovery_quote_not_a_provider_invoice",
                    "quoted_unix": qrt_engine::now_unix()
                }
            },
            {
                "id": "aws-braket",
                "enabled": true,
                "live": true,
                "credential_ref": "env:QRT_HR2_AWS_PROFILE",
                "region": "us-east-1",
                "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/placeholder",
                "device_allowlist": [],
                "s3_bucket": "qrt-hr2-discovery-bucket",
                "s3_prefix": "qrt/hr2/discovery",
                "snapshot_ttl_seconds": 86400,
                "cost": {
                    "fixed_microusd": 10,
                    "per_shot_microusd": 2,
                    "source": "hr2_configured_discovery_quote_not_a_provider_invoice",
                    "quoted_unix": qrt_engine::now_unix()
                }
            }
        ]
    });
    let path = dir.join(format!("providers-{}.json", JobId::generate()));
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
    std::env::set_var("QRT_HR2_IBM_DISCOVERY_TOKEN", "fake-token-not-used");
    std::env::set_var("QRT_HR2_AWS_PROFILE", "fake-profile-not-used");
}

#[test]
fn intercepted_sdk_discovery_refreshes_device_keyed_registry_and_plans() {
    if !bridge_ready() {
        eprintln!("BLOCKED_ENV: pinned provider bridge environment is unavailable");
        return;
    }
    let _guard = env_lock().lock().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr2-discovery-{}-{}",
        std::process::id(),
        JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let config = write_config(&dir);
    set_env(&config, &dir.join("snapshots"));
    let limits = Limits::default();
    let mut runtime = QrtRuntime::new(limits).unwrap();

    let ibm = runtime
        .refresh_provider_discovery("ibm-quantum", None, Some(&dir.join("snapshots")))
        .unwrap();
    assert_eq!(ibm.len(), 2, "two IBM devices must be discovered");
    let braket = runtime
        .refresh_provider_discovery("aws-braket", None, Some(&dir.join("snapshots")))
        .unwrap();
    assert_eq!(braket.len(), 2, "two Braket devices must be discovered");

    let catalog = runtime.device_catalog();
    assert_eq!(catalog.snapshots.len(), 4);
    let provider_devices = runtime
        .registry()
        .devices()
        .into_iter()
        .filter(|(_, engines)| engines.iter().all(|engine| engine.starts_with("provider-")))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        provider_devices.len(),
        4,
        "four distinct physical provider device keys"
    );
    for engines in provider_devices.values() {
        assert_eq!(engines.len(), 1);
    }
    assert_eq!(catalog.available(qrt_engine::now_unix()).len(), 4);

    let provider_ids = runtime
        .registry()
        .list()
        .iter()
        .filter(|backend| backend.capabilities().id.starts_with("provider-"))
        .map(|backend| backend.capabilities().id.clone())
        .collect::<Vec<_>>();
    assert_eq!(provider_ids.len(), 4);

    let circuit = bell();
    let mut request = qrt_engine::ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
    request.policy.mode = ExecutionModePolicy::Hardware;
    request.policy.scope = ExecutionScope::QpuOnly;
    request.policy.allocation = AllocationPolicy::Failover;
    request.policy.backend_allowlist = provider_ids.clone();
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.graph.min_distinct_targets = Some(2);
    request.graph.max_distinct_targets = Some(2);
    request.seed = Some(20261201);
    let graph = runtime.plan_graph(&circuit, &request).unwrap();
    assert_eq!(graph.mode, AllocationPolicy::Failover);
    assert_eq!(graph.distinct_resource_keys().len(), 2);
    assert!(graph
        .quantum_nodes()
        .all(|node| node.target.as_ref().unwrap().provider != "local"));
    let snapshots = graph
        .quantum_nodes()
        .filter_map(|node| node.target.as_ref())
        .map(|target| target.snapshot_source.clone().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(snapshots
        .iter()
        .all(|source| source == "provider_sdk_read_only_discovery"));
    qrt_engine::revalidate_execution_graph(&runtime, &circuit, &graph, &request).unwrap();
}

#[test]
fn malformed_discovery_payload_is_typed_and_does_not_register() {
    if !bridge_ready() {
        eprintln!("BLOCKED_ENV: pinned provider bridge environment is unavailable");
        return;
    }
    let _guard = env_lock().lock().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "qrt-hr2-discovery-bad-{}-{}",
        std::process::id(),
        JobId::generate()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let config = write_config(&dir);
    set_env(&config, &dir.join("snapshots"));
    std::env::set_var("QRT_INTERCEPT_MALFORMED_DISCOVERY", "1");
    let mut runtime = QrtRuntime::new(Limits::default()).unwrap();
    let before = runtime.registry().list().len();
    let result =
        runtime.refresh_provider_discovery("aws-braket", None, Some(&dir.join("snapshots")));
    std::env::remove_var("QRT_INTERCEPT_MALFORMED_DISCOVERY");
    match result {
        Ok(snapshots) => assert!(snapshots.is_empty(), "malformed devices must not register"),
        Err(error) => assert!(
            error.message.to_ascii_lowercase().contains("malformed")
                || error.message.to_ascii_lowercase().contains("missing")
                || error.message.to_ascii_lowercase().contains("device")
        ),
    }
    assert_eq!(runtime.registry().list().len(), before);
}
