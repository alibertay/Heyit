//! Canonical feature discovery shared by the CLI and HTTP entry points.
//!
//! The Python SDK builds the same shape from the same engine primitives. The
//! report is descriptive only: it never probes hardware, never reads credential
//! values and never enables external execution.

use serde_json::{json, Value};

use qrt_engine::QrtRuntime;

use crate::qir;

pub const API_VERSION: &str = "1.0.0";
pub const CLI_ENVELOPE_SCHEMA: &str = "qrt-cli/1";
pub const HTTP_ENVELOPE_SCHEMA: &str = "qrt-server/1";
pub const FEATURE_SCHEMA: &str = "qrt-features/1";

pub fn version_report() -> Value {
    json!({
        "schema": "qrt-version/1",
        "api_version": API_VERSION,
        "runtime_version": qrt_core::RUNTIME_VERSION,
        "ir_version": qrt_core::IR_VERSION,
        "cli_envelope_schema": CLI_ENVELOPE_SCHEMA,
        "http_envelope_schema": HTTP_ENVELOPE_SCHEMA,
        "feature_schema": FEATURE_SCHEMA,
    })
}

fn method_available(backends: &[Value], method: &str) -> bool {
    backends.iter().any(|backend| {
        backend
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && backend
                .get("methods")
                .and_then(Value::as_array)
                .map(|methods| methods.iter().any(|item| item.as_str() == Some(method)))
                .unwrap_or(false)
    })
}

pub fn feature_report(runtime: &QrtRuntime) -> Value {
    let doctor = runtime.doctor();
    let backends: Vec<Value> = runtime
        .backends()
        .into_iter()
        .map(|entry| {
            let caps = entry.capabilities;
            json!({
                "id": caps.id,
                "kind": caps.kind,
                "available": entry.available,
                "reason": entry.availability_reason,
                "methods": caps.methods.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
                "results": caps.results.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                "max_qubits": caps.max_qubits,
                "max_shots": caps.max_shots,
                "precision": caps.precision,
                "supports_mid_circuit": caps.supports_mid_circuit,
                "supports_reset": caps.supports_reset,
                "supports_conditionals": caps.supports_conditionals,
                "live": caps.live,
            })
        })
        .collect();
    let provider_statuses = qrt_engine::providers::provider_statuses(None)
        .unwrap_or_default()
        .into_iter()
        .map(|status| {
            json!({
                "id": status.id,
                "state": status.state,
                "sdk_installed": status.sdk_installed,
                "configured": status.configured,
                "enabled": status.enabled,
                "offline_contract_verified": status.offline_contract_verified,
                "live_configured": status.live_configured,
                "live_verified": status.live_verified,
                "authorization_required": status.authorization_required,
                "credential_present": status.credential_present,
            })
        })
        .collect::<Vec<_>>();
    let optional_capabilities: Vec<Value> = [
        ("noise", "aer-noise", "local-aer-noise"),
        ("mps", "aer-mps", "local-aer-mps"),
        (
            "aer_statevector",
            "aer-statevector",
            "local-aer-statevector",
        ),
        ("gpu", "cuda-statevector", "local-gpu-statevector"),
    ]
    .into_iter()
    .map(|(kind, method, id)| {
        let backend = backends
            .iter()
            .find(|backend| backend["id"].as_str() == Some(id));
        json!({
            "id": id,
            "kind": kind,
            "available": backend
                .and_then(|backend| backend["available"].as_bool())
                .unwrap_or(false),
            "detail": backend
                .and_then(|backend| backend["reason"].as_str())
                .unwrap_or("backend is not registered in this build"),
            "method": method,
        })
    })
    .chain(provider_statuses.iter().map(|status| {
        json!({
            "id": status["id"],
            "kind": "provider",
            "available": status["offline_contract_verified"].as_bool().unwrap_or(false)
                && status["enabled"].as_bool().unwrap_or(true),
            "detail": status["state"],
            "live_verified": status["live_verified"],
            "credential_present": status["credential_present"],
        })
    }))
    .chain({
        let cudaq = qrt_engine::advanced::cudaq_status();
        let available = cudaq
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        [
            json!({
                "id": "local-cudaq",
                "kind": "external_engine",
                "available": available,
                "detail": cudaq.get("reason").cloned().unwrap_or(Value::Null),
                "method": "cudaq-statevector",
                "claim": cudaq.get("claim").cloned().unwrap_or(Value::Null),
            }),
            json!({
                "id": "local-stim-clifford",
                "kind": "external_engine",
                "available": false,
                "detail": "no parity-certified Stim execution backend is registered; pinned Stim remains an oracle/benchmark dependency",
                "method": "stim-clifford",
            }),
        ]
    })
    .collect();
    let qir_available = qir::importer_available();
    json!({
        "schema": FEATURE_SCHEMA,
        "api_version": API_VERSION,
        "runtime_version": qrt_core::RUNTIME_VERSION,
        "ir_version": qrt_core::IR_VERSION,
        "envelopes": {
            "cli": CLI_ENVELOPE_SCHEMA,
            "http": HTTP_ENVELOPE_SCHEMA,
        },
        "inputs": {
            "qasm": {
                "supported": true,
                "schema": "qrt-qasm/1",
                "dialect": "OpenQASM 3.0 documented subset",
            },
            "qir": {
                "supported": qir_available,
                "schema": "qrt-qir/1",
                "formats": ["ll", "bc"],
                "detail": if qir_available {
                    "pinned PyQIR bridge detected; static Base-style subset only, no JIT"
                } else {
                    "QIR importer tool environment not detected; install optional pinned tools"
                },
            },
            "json_ir": {"supported": true, "schema": "qrt-ir/1"},
            "qiskit": {"supported": true, "mode": "optional Python conversion; pip install qiskit", "validation": "logical qubit/clbit index and measurement mapping"},
        },
        "methods": {
            "statevector": true,
            "stabilizer": true,
            "noise": method_available(&backends, "aer-noise"),
            "mps": method_available(&backends, "aer-mps"),
            "aer_statevector": method_available(&backends, "aer-statevector"),
            "gpu": method_available(&backends, "cuda-statevector"),
            "cudaq": method_available(&backends, "cudaq-statevector"),
        },
        "backends": backends,
        "optional_capabilities": optional_capabilities,
        "providers": provider_statuses,
        "jobs": {
            "durable_store_configured": doctor.store_configured,
            "durable_jobs": true,
            "cancellation": true,
            "asynchronous_service": true,
            "result_retrieval": true,
        },
        "server": {
            "default_bind": "loopback-single-user",
            "tls_mode_compiled": true,
            "multi_user_auth_compiled": true,
            "non_loopback_requires_tls_and_auth": true,
        },
        "policy": {
            "schema_version": qrt_engine::request::POLICY_SCHEMA_VERSION,
            "default_mode": "simulation",
            "modes": ["simulation", "hardware", "either"],
            "default_max_provider_cost_microusd": 0,
            "default_objective": "balanced",
            "default_allocation": "single",
            "objectives": ["balanced", "max-performance", "min-cost", "max-accuracy", "custom", "min-time"],
            "allocations": ["single", "split", "noise-aware-split", "redundant-validation", "adaptive", "hybrid", "failover"],
            "scopes": ["any", "local-only", "qpu-only"],
            "config_file_supported": true,
        },
        "external_execution": {
            "enabled_by_default": false,
            "live_provider_submit_default": "dry_run",
            "requires_explicit_authorization": true,
            "no_network_in_local_default": true,
        },
        "limits": doctor.limits,
        "notes": [
            "Feature discovery is descriptive; unavailable capabilities fail closed.",
            "No credentials, environment dumps or hardware results are included."
        ],
    })
}
