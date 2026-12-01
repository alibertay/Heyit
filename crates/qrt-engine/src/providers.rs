//! Configured provider adapters (IBM Quantum and AWS Braket).
//!
//! This module is the only Rust-side path to the isolated provider bridge in
//! `python/qrt_providers`. Offline discovery/planning/execution use local
//! fixtures and never read credentials or open provider connections. Live
//! submission is reachable only through an explicitly armed authorization and
//! a configured, installed SDK; it is never selected by the generic planner or
//! by default commands.
//!
//! Configuration stores credential *references* (environment variable names)
//! only. Missing configuration is a typed `NOT_CONFIGURED` failure.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use qrt_core::{
    BackendKind, Circuit, Counts, ErrorKind, ExecutionMode, ExecutionOutcome, ExecutionResult,
    Gate, Limits, Op, Provenance, Result, RuntimeError,
};

use crate::admission::{
    self, validate_credential_reference, ProviderAdmission, ProviderAttemptRecord,
    ProviderExecutionData, ReconcileContext, AUTHORIZATION_BACKEND_OPTION, CONFIG_BACKEND_OPTION,
    DEVICE_BACKEND_OPTION, FIXTURE_BACKEND_OPTION, QUOTE_AGE_BACKEND_OPTION,
    STATE_DIR_BACKEND_OPTION, TENANT_BACKEND_OPTION,
};
use crate::backend::{Backend, BackendAvailability, ExecuteContext};
use crate::capabilities::{
    BackendCapabilities, BackendMethod, Connectivity, CostDescriptor, EvidenceClass,
    QueueDescriptor, ResultCapability, CAPABILITY_SCHEMA_VERSION,
};
use crate::cost::{CostModel, ResourceEstimate};
use crate::request::{DesiredResult, ExecutionModePolicy, ExecutionRequest};
use crate::store::Store;
use crate::time::unix_to_rfc3339;

pub const PROVIDERS_CONFIG_SCHEMA_VERSION: u32 = 1;
pub const BRIDGE_PROTOCOL_VERSION: u32 = 1;
pub const PROVIDER_IDS: [&str; 2] = ["ibm-quantum", "aws-braket"];
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_BRIDGE_REPLY_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_CONFIG_PATH: &str = ".qrt/providers.json";

fn default_true() -> bool {
    true
}

fn default_snapshot_ttl() -> u64 {
    86_400
}

fn default_budget() -> u64 {
    0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCostConfig {
    pub fixed_microusd: Option<u64>,
    pub per_shot_microusd: Option<u64>,
    pub source: String,
    pub quoted_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub credential_ref: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub instance: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub device_arn: Option<String>,
    #[serde(default)]
    pub device_allowlist: Vec<String>,
    #[serde(default)]
    pub s3_bucket: Option<String>,
    #[serde(default)]
    pub s3_prefix: Option<String>,
    #[serde(default)]
    pub offline_fixture: Option<PathBuf>,
    #[serde(default)]
    pub cost: Option<ProviderCostConfig>,
    #[serde(default)]
    pub live: bool,
    #[serde(default = "default_snapshot_ttl")]
    pub snapshot_ttl_seconds: u64,
}

impl ProviderConfig {
    pub fn credential_env(&self) -> Option<String> {
        self.credential_ref
            .as_deref()
            .and_then(|text| text.strip_prefix("env:"))
            .map(str::to_string)
    }

    fn validate(&self) -> Result<()> {
        if !PROVIDER_IDS.contains(&self.id.as_str()) {
            return Err(RuntimeError::invalid(format!(
                "unknown provider id '{}'",
                self.id
            )));
        }
        if self.snapshot_ttl_seconds == 0 {
            return Err(RuntimeError::invalid(
                "provider capability snapshot TTL must be positive",
            ));
        }
        if let Some(reference) = &self.credential_ref {
            validate_credential_reference(reference)?;
        }
        if let Some(region) = &self.region {
            if !is_safe_token(region, 64) {
                return Err(RuntimeError::invalid("provider region is invalid"));
            }
        }
        if let Some(arn) = &self.device_arn {
            if !arn.starts_with("arn:aws:braket:")
                || arn.len() > 256
                || arn.chars().any(char::is_whitespace)
            {
                return Err(RuntimeError::invalid("provider device ARN is invalid"));
            }
        }
        if let Some(bucket) = &self.s3_bucket {
            validate_bucket(bucket)?;
        }
        if let Some(prefix) = &self.s3_prefix {
            validate_s3_prefix(prefix)?;
        }
        for device in &self.device_allowlist {
            if device.is_empty() || device.len() > 256 || device.chars().any(char::is_whitespace) {
                return Err(RuntimeError::invalid(
                    "provider device allowlist contains an invalid entry",
                ));
            }
        }
        if let Some(cost) = &self.cost {
            if cost.source.is_empty() || cost.source.len() > 256 {
                return Err(RuntimeError::invalid(
                    "provider cost descriptor must document its source",
                ));
            }
        }
        if self.live {
            if self.credential_env().is_none() {
                return Err(RuntimeError::invalid(
                    "live provider configuration requires a credential reference",
                ));
            }
            if self.id == "aws-braket"
                && (self.region.is_none()
                    || self.device_arn.is_none()
                    || self.s3_bucket.is_none()
                    || self.s3_prefix.is_none())
            {
                return Err(RuntimeError::invalid(
                    "live Braket configuration requires region, device ARN and S3 destination",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvidersConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub allow_live_qpu: bool,
    /// Global durable provider spend cap in micro-USD. Zero keeps the default
    /// zero-spend policy; positive values must also be explicitly admitted per
    /// execution. The cap applies across all active jobs and children.
    #[serde(default = "default_budget")]
    pub provider_budget_microusd: u64,
    pub providers: Vec<ProviderConfig>,
}

impl ProvidersConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path).map_err(|_| not_configured_error())?;
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(RuntimeError::budget(
                "provider configuration exceeds the size limit",
            ));
        }
        let text = std::fs::read_to_string(path).map_err(|_| not_configured_error())?;
        let config: Self = serde_json::from_str(&text).map_err(|error| {
            RuntimeError::invalid(format!(
                "provider configuration JSON is invalid at line {}, column {}",
                error.line(),
                error.column()
            ))
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != PROVIDERS_CONFIG_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported provider configuration schema version",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for provider in &self.providers {
            provider.validate()?;
            if !seen.insert(provider.id.clone()) {
                return Err(RuntimeError::invalid(format!(
                    "duplicate provider configuration '{}'",
                    provider.id
                )));
            }
            if provider.live && !self.allow_live_qpu {
                return Err(RuntimeError::security(
                    "live provider access is configured but allow_live_qpu is false",
                ));
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    pub fn enabled(&self) -> impl Iterator<Item = &ProviderConfig> {
        self.providers.iter().filter(|provider| provider.enabled)
    }
}

fn not_configured_error() -> RuntimeError {
    RuntimeError::backend_unavailable(
        "provider configuration is missing; create a versioned providers.json with credential references only",
    )
    .with_detail("provider_code", "NOT_CONFIGURED")
}

fn provider_backend_option<'a>(request: &'a ExecutionRequest, key: &str) -> Option<&'a str> {
    request
        .backend_options
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

fn is_safe_token(text: &str, max_len: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_len
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

fn validate_bucket(bucket: &str) -> Result<()> {
    if bucket.len() < 3
        || bucket.len() > 63
        || !bucket
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        || bucket.starts_with('.')
        || bucket.ends_with('.')
        || bucket.starts_with('-')
        || bucket.ends_with('-')
    {
        return Err(RuntimeError::invalid("S3 bucket name is invalid"));
    }
    Ok(())
}

fn validate_s3_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty()
        || prefix.len() > 512
        || prefix.starts_with('/')
        || prefix.contains('\\')
        || prefix.split('/').any(|segment| segment == "..")
    {
        return Err(RuntimeError::invalid("S3 key prefix is unsafe"));
    }
    Ok(())
}

/// Resolve the provider configuration path, if any. An explicitly configured
/// path (argument or `QRT_PROVIDERS_CONFIG`) that does not exist is an error.
pub fn resolve_config_path(explicit: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(
                not_configured_error().with_detail("path", path.to_string_lossy().to_string())
            );
        }
        return Ok(Some(path.to_path_buf()));
    }
    if let Some(value) = std::env::var_os("QRT_PROVIDERS_CONFIG") {
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if !path.is_file() {
                return Err(
                    not_configured_error().with_detail("path", path.to_string_lossy().to_string())
                );
            }
            return Ok(Some(path));
        }
    }
    let default = PathBuf::from(DEFAULT_CONFIG_PATH);
    Ok(default.is_file().then_some(default))
}

fn resolve_relative(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.parent()
            .map(|parent| parent.join(path))
            .unwrap_or_else(|| path.to_path_buf())
    }
}

fn bridge_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_PROVIDER_BRIDGE") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    let candidates = [
        PathBuf::from("python/qrt_providers/bridge.py"),
        PathBuf::from("../python/qrt_providers/bridge.py"),
        PathBuf::from("../../python/qrt_providers/bridge.py"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../python/qrt_providers/bridge.py"),
    ];
    if let Some(candidate) = candidates.into_iter().find(|candidate| candidate.is_file()) {
        return Some(candidate);
    }
    // Installed wheel fallback: ask the bridge interpreter where the packaged
    // module lives. No provider import/auth occurs; only the stdlib-only bridge
    // package is imported in a subprocess.
    let output = Command::new(bridge_python())
        .args(["-c", "import qrt_providers.bridge as b; print(b.__file__)"])
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    path.is_file().then_some(path)
}

fn bridge_python() -> PathBuf {
    for name in [
        "QRT_PROVIDERS_PYTHON",
        "QRT_PROVIDER_PYTHON",
        "QRT_TOOLS_PYTHON",
    ] {
        if let Some(value) = std::env::var_os(name) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    let candidates = if cfg!(windows) {
        vec![
            PathBuf::from(".venv-tools")
                .join("Scripts")
                .join("python.exe"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv-tools/Scripts/python.exe"),
        ]
    } else {
        vec![
            PathBuf::from(".venv-tools").join("bin").join("python"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv-tools/bin/python"),
        ]
    };
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from("python"))
}

fn next_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let millis = crate::time::now_unix().saturating_mul(1000) + count % 1000;
    format!("qrt-{millis}-{count}")
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BridgeError {
    code: String,
    message: String,
    retryable: bool,
    #[serde(default)]
    details: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BridgeReply {
    protocol_version: u32,
    request_id: String,
    ok: bool,
    provider: String,
    command: String,
    data: Option<Value>,
    error: Option<BridgeError>,
}

fn bridge_error_to_runtime(error: BridgeError) -> RuntimeError {
    let kind = match error.code.as_str() {
        "INVALID_REQUEST" => ErrorKind::InvalidInput,
        "UNSUPPORTED" => ErrorKind::Unsupported,
        "SDK_NOT_INSTALLED" | "NOT_CONFIGURED" | "NO_FIXTURE" | "NO_SIMULATION" => {
            ErrorKind::BackendUnavailable
        }
        "DEVICE_NOT_ALLOWED" => ErrorKind::BackendUnavailable,
        "AUTH_REQUIRED" | "AUTHORIZATION_REQUIRED" | "LIVE_REFUSED" | "PROVIDER_AUTH_FAILED" => {
            ErrorKind::Security
        }
        "COST_EXCEEDED" | "COST_UNKNOWN" | "COST_STALE" => ErrorKind::Budget,
        "PROVIDER_THROTTLED" | "PROVIDER_TIMEOUT" => ErrorKind::BackendUnavailable,
        "SUBMISSION_UNKNOWN" | "JOB_LOST" => ErrorKind::UnknownSubmission,
        "CANCELLED" => ErrorKind::Cancelled,
        "RESULT_MALFORMED" => ErrorKind::BackendUnavailable,
        "PROTOCOL_VIOLATION" => ErrorKind::Internal,
        _ => ErrorKind::Internal,
    };
    let mut runtime =
        RuntimeError::new(kind, error.message).with_detail("provider_code", error.code);
    if error.retryable {
        runtime = runtime.with_detail("retryable", "true");
    }
    for (key, value) in error.details {
        if runtime.details.len() >= 16 {
            break;
        }
        if key.len() <= 64
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        {
            runtime = runtime.with_detail(key, value.chars().take(256).collect::<String>());
        }
    }
    runtime
}

fn is_banned_bridge_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        normalized.as_str(),
        "token"
            | "secret"
            | "password"
            | "passwd"
            | "apikey"
            | "accesskey"
            | "secretkey"
            | "privatekey"
            | "credentialvalue"
            | "sessiontoken"
            | "bearertoken"
            | "authorizationtoken"
            | "secretaccesskey"
    )
}

fn validate_bridge_data(value: &Value) -> Result<()> {
    fn walk(value: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
        *nodes += 1;
        if *nodes > 200_000 {
            return Err(RuntimeError::budget(
                "provider bridge reply has too many values",
            ));
        }
        if depth > 12 {
            return Err(RuntimeError::backend_unavailable(
                "provider bridge reply nesting is too deep",
            ));
        }
        match value {
            Value::Object(map) => {
                if map.len() > 1_000 {
                    return Err(RuntimeError::budget(
                        "provider bridge reply object has too many fields",
                    ));
                }
                for (key, item) in map {
                    if key.len() > 128 {
                        return Err(RuntimeError::backend_unavailable(
                            "provider bridge reply key is too long",
                        ));
                    }
                    if is_banned_bridge_key(key) {
                        return Err(RuntimeError::security(
                            "provider bridge reply contains a forbidden secret-bearing field",
                        )
                        .with_detail("provider_code", "BRIDGE_SECRET_FIELD"));
                    }
                    walk(item, depth + 1, nodes)?;
                }
            }
            Value::Array(items) => {
                if items.len() > 200_000 {
                    return Err(RuntimeError::budget(
                        "provider bridge reply array is too large",
                    ));
                }
                for item in items {
                    walk(item, depth + 1, nodes)?;
                }
            }
            Value::String(text) => {
                if text.len() > 4 * 1024 * 1024 {
                    return Err(RuntimeError::budget(
                        "provider bridge reply string exceeds the size limit",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut nodes = 0;
    walk(value, 0, &mut nodes)
}

fn invoke_bridge(request: Value, timeout_seconds: u64) -> Result<Value> {
    let script = bridge_script().ok_or_else(|| {
        RuntimeError::backend_unavailable("provider bridge script is missing")
            .with_detail("provider_code", "BRIDGE_MISSING")
    })?;
    let python = bridge_python();
    let payload = serde_json::to_vec(&request)?;
    let mut child = Command::new(&python)
        .arg(&script)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| {
            RuntimeError::backend_unavailable("failed to start the provider bridge process")
                .with_detail("provider_code", "BRIDGE_START_FAILED")
        })?;
    child
        .stdin
        .take()
        .ok_or_else(|| RuntimeError::internal("provider bridge stdin unavailable"))?
        .write_all(&payload)
        .map_err(|_| RuntimeError::io("failed to send the provider bridge request"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RuntimeError::internal("provider bridge stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RuntimeError::internal("provider bridge stderr unavailable"))?;
    let stdout_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut reader = stdout;
        let _ = reader.read_to_end(&mut buffer);
        buffer
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut reader = stderr;
        let _ = reader.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + Duration::from_secs(timeout_seconds.clamp(1, 3600) + 30);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                return Err(RuntimeError::io("provider bridge process wait failed")
                    .with_detail("provider_code", "BRIDGE_WAIT_FAILED"));
            }
        }
    }
    let output = stdout_reader.join().unwrap_or_default();
    let _stderr_output = stderr_reader.join().unwrap_or_default();
    if timed_out {
        return Err(RuntimeError::timeout("provider bridge process timed out")
            .with_detail("provider_code", "BRIDGE_TIMEOUT"));
    }
    if output.len() > MAX_BRIDGE_REPLY_BYTES {
        return Err(RuntimeError::budget(
            "provider bridge reply exceeds the size limit",
        ));
    }
    if output.is_empty() {
        return Err(
            RuntimeError::backend_unavailable("provider bridge returned no reply")
                .with_detail("provider_code", "BRIDGE_EMPTY_REPLY"),
        );
    }
    let reply: BridgeReply = serde_json::from_slice(&output).map_err(|_| {
        RuntimeError::backend_unavailable("provider bridge reply is malformed")
            .with_detail("provider_code", "BRIDGE_MALFORMED_REPLY")
    })?;
    if reply.protocol_version != BRIDGE_PROTOCOL_VERSION {
        return Err(RuntimeError::unsupported(
            "provider bridge reply uses an unsupported protocol version",
        )
        .with_detail("provider_code", "BRIDGE_PROTOCOL_VERSION"));
    }
    let expected_request_id = request
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if reply.request_id != expected_request_id {
        return Err(
            RuntimeError::internal("provider bridge reply request id does not match")
                .with_detail("provider_code", "BRIDGE_REQUEST_ID_MISMATCH")
                .with_detail("expected_request_id", expected_request_id.to_string())
                .with_detail("actual_request_id", reply.request_id.clone())
                .with_detail(
                    "bridge_error",
                    reply
                        .error
                        .as_ref()
                        .map(|error| format!("{}: {}", error.code, error.message))
                        .unwrap_or_else(|| "none".to_string()),
                ),
        );
    }
    let expected_provider = request
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let expected_command = request
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if reply.provider != expected_provider || reply.command != expected_command {
        return Err(RuntimeError::internal(
            "provider bridge reply does not match the requested provider/command",
        )
        .with_detail("provider_code", "BRIDGE_REPLY_CONTEXT_MISMATCH"));
    }
    if reply.ok {
        if reply.error.is_some() {
            return Err(
                RuntimeError::internal("provider bridge success reply carries an error")
                    .with_detail("provider_code", "BRIDGE_REPLY_INCONSISTENT"),
            );
        }
        let data = reply.data.ok_or_else(|| {
            RuntimeError::internal("provider bridge success reply carries no data")
                .with_detail("provider_code", "BRIDGE_REPLY_INCONSISTENT")
        })?;
        validate_bridge_data(&data)?;
        return Ok(data);
    }
    if reply.data.is_some() {
        return Err(
            RuntimeError::internal("provider bridge failure reply carries data")
                .with_detail("provider_code", "BRIDGE_REPLY_INCONSISTENT"),
        );
    }
    Err(bridge_error_to_runtime(reply.error.ok_or_else(|| {
        RuntimeError::internal("provider bridge failure reply carries no error")
            .with_detail("provider_code", "BRIDGE_REPLY_INCONSISTENT")
    })?))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderStatus {
    pub id: String,
    pub state: String,
    pub detail: String,
    pub configured: bool,
    pub enabled: bool,
    pub sdk_installed: bool,
    pub sdk_versions: BTreeMap<String, String>,
    pub credential_reference: Option<String>,
    pub credential_present: bool,
    pub authorization_required: bool,
    pub offline_fixture: Option<String>,
    pub offline_contract_verified: bool,
    pub fixture_present: bool,
    pub live_configured: bool,
    pub live_armed: bool,
    pub live_verified: bool,
    pub discoverable: bool,
    pub capability_source: String,
    pub execution_permission: String,
    pub result_kinds: Vec<String>,
    pub unavailable_reason: Option<String>,
    pub capabilities: Option<Value>,
}

fn doctor_bridge(
    provider: &str,
    config: Option<&ProviderConfig>,
    config_path: Option<&Path>,
) -> Result<Value> {
    let request_id = next_request_id();
    let fixture = config
        .and_then(|entry| entry.offline_fixture.as_ref())
        .map(|path| {
            let resolved = config_path
                .map(|base| resolve_relative(base, path))
                .unwrap_or_else(|| path.to_path_buf());
            let kind = if provider == "ibm-quantum" {
                "ibm-target"
            } else {
                "braket-device"
            };
            json!({"path": resolved.to_string_lossy(), "kind": kind})
        });
    let credential = config
        .and_then(ProviderConfig::credential_env)
        .map(|name| json!({"env_var": name}));
    invoke_bridge(
        json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": request_id,
            "command": "doctor",
            "provider": provider,
            "credential": credential,
            "fixture": fixture,
            "timeout_seconds": 120,
        }),
        120,
    )
}

fn status_for_provider(
    id: &str,
    config: Option<&ProviderConfig>,
    config_path: Option<&Path>,
) -> ProviderStatus {
    let configured = config.is_some();
    let enabled = config.map(|entry| entry.enabled).unwrap_or(false);
    let offline_fixture = config
        .and_then(|entry| entry.offline_fixture.as_ref())
        .map(|path| {
            config_path
                .map(|base| resolve_relative(base, path))
                .unwrap_or_else(|| path.to_path_buf())
                .to_string_lossy()
                .to_string()
        });
    let live_configured = config
        .map(|entry| {
            entry.live
                && entry.credential_env().is_some()
                && (entry.id != "aws-braket"
                    || (entry.region.is_some()
                        && entry.device_arn.is_some()
                        && entry.s3_bucket.is_some()
                        && entry.s3_prefix.is_some()))
        })
        .unwrap_or(false);
    let fixture_present = offline_fixture
        .as_ref()
        .map(|path| Path::new(path).is_file())
        .unwrap_or(false);
    let mut status = ProviderStatus {
        id: id.to_string(),
        state: "NOT_CONFIGURED".to_string(),
        detail: "provider configuration is missing".to_string(),
        configured,
        enabled,
        sdk_installed: false,
        sdk_versions: BTreeMap::new(),
        credential_reference: config.and_then(|entry| entry.credential_ref.clone()),
        credential_present: false,
        authorization_required: true,
        offline_fixture,
        offline_contract_verified: false,
        fixture_present,
        live_configured,
        live_armed: false,
        live_verified: false,
        discoverable: false,
        capability_source: "none".to_string(),
        execution_permission: "unavailable".to_string(),
        result_kinds: vec!["counts".to_string()],
        unavailable_reason: None,
        capabilities: None,
    };
    let doctor = match doctor_bridge(id, config, config_path) {
        Ok(value) => value,
        Err(error) => {
            let code = error
                .details
                .get("provider_code")
                .map(String::as_str)
                .unwrap_or("NOT_VERIFIED");
            status.state = if code == "BRIDGE_MISSING" {
                "BRIDGE_MISSING".to_string()
            } else {
                "NOT_VERIFIED".to_string()
            };
            status.detail = error.message;
            status.execution_permission = "unavailable".to_string();
            status.unavailable_reason = Some(code.to_string());
            return status;
        }
    };
    status.sdk_installed = doctor
        .get("sdk_installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    status.credential_present = doctor
        .get("credential_present")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(versions) = doctor.get("sdk").and_then(|sdk| sdk.get("versions")) {
        if let Some(map) = versions.as_object() {
            for (key, value) in map {
                if let Some(text) = value.as_str() {
                    status.sdk_versions.insert(key.clone(), text.to_string());
                }
            }
        }
    }
    let offline_verified = doctor
        .get("offline_contract_verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    status.offline_contract_verified = offline_verified;
    status.discoverable = fixture_present && status.sdk_installed;
    status.live_armed = live_configured
        && doctor
            .get("credential_present")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    status.capabilities = doctor.get("capabilities").cloned();
    if offline_verified {
        status.capability_source = "offline_fixture_snapshot".to_string();
    }
    if !status.sdk_installed {
        status.state = "SDK_MISSING".to_string();
        status.detail =
            "pinned provider SDK is not installed in the configured bridge interpreter".to_string();
        status.execution_permission = "unavailable".to_string();
        status.unavailable_reason = Some("SDK_MISSING".to_string());
    } else if !configured || !enabled {
        status.state = "NOT_CONFIGURED".to_string();
        status.detail = "provider is not configured or explicitly disabled".to_string();
        status.execution_permission = "unavailable".to_string();
        status.unavailable_reason = Some("NOT_CONFIGURED".to_string());
    } else if offline_verified {
        status.state = "OFFLINE_CONTRACT_VERIFIED".to_string();
        status.detail =
            "offline fixture target/device contracts verified; no account/device authentication performed"
                .to_string();
        status.authorization_required = !status.credential_present;
        status.execution_permission = if live_configured {
            "live_configured_requires_explicit_admission".to_string()
        } else {
            "offline_fixture_simulation_only".to_string()
        };
        if live_configured {
            status
                .detail
                .push_str("; live configuration is present but unverified");
        }
    } else if live_configured {
        status.state = "CONFIGURED_NOT_VERIFIED".to_string();
        status.detail =
            "configuration is complete but no offline fixture or authenticated discovery evidence exists"
                .to_string();
        status.authorization_required = !status.credential_present;
        status.execution_permission = "live_configured_requires_explicit_admission".to_string();
    } else if fixture_present {
        status.state = "FIXTURE_ONLY_CAPABILITY_SNAPSHOT".to_string();
        status.detail =
            "an offline capability fixture exists but its target contract was not verified with the pinned SDK"
                .to_string();
        status.execution_permission = "offline_fixture_simulation_only".to_string();
    } else {
        status.state = "NOT_CONFIGURED".to_string();
        status.detail =
            "configuration is incomplete; add an offline fixture or a complete live provider section"
                .to_string();
        status.execution_permission = "unavailable".to_string();
        status.unavailable_reason = Some("NOT_CONFIGURED".to_string());
    }
    status
}

/// Doctor/status for all known providers. Missing configuration is reported as
/// typed `NOT_CONFIGURED` data rather than requiring credentials or network.
pub fn provider_statuses(explicit_config: Option<&Path>) -> Result<Vec<ProviderStatus>> {
    let config_path = resolve_config_path(explicit_config)?;
    let config = match &config_path {
        Some(path) => Some(ProvidersConfig::load(path)?),
        None => None,
    };
    let mut statuses = Vec::new();
    for id in PROVIDER_IDS {
        let entry = config.as_ref().and_then(|document| document.get(id));
        statuses.push(status_for_provider(id, entry, config_path.as_deref()));
    }
    Ok(statuses)
}

/// Typed, opt-in offline capability discovery. Uses only the configured local
/// fixture and the pinned SDK compilers; never authenticates and never opens a
/// provider connection. A caller asking for discovery outside a fixture gets a
/// typed NOT_CONFIGURED/NO_FIXTURE error instead of an implicit network call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDiscoverySnapshot {
    pub schema_version: u32,
    pub provider: String,
    pub source: String,
    pub evidence_class: String,
    pub network_used: bool,
    pub auth_used: bool,
    pub live: bool,
    pub result_kinds: Vec<String>,
    pub capabilities: Value,
    pub notes: Vec<String>,
}

pub fn discover_provider(
    provider_id: &str,
    explicit_config: Option<&Path>,
    fixture_override: Option<&Path>,
) -> Result<ProviderDiscoverySnapshot> {
    if !PROVIDER_IDS.contains(&provider_id) {
        return Err(RuntimeError::invalid(format!(
            "unknown provider '{provider_id}'; expected ibm-quantum or aws-braket"
        )));
    }
    let config_path = resolve_config_path(explicit_config)?;
    let config = match &config_path {
        Some(path) => Some(ProvidersConfig::load(path)?),
        None => None,
    };
    let entry = config
        .as_ref()
        .and_then(|document| document.get(provider_id));
    let fixture = match fixture_override {
        Some(path) => path.to_path_buf(),
        None => {
            let provider = entry.ok_or_else(not_configured_error)?;
            let configured = provider.offline_fixture.as_ref().ok_or_else(|| {
                RuntimeError::backend_unavailable(
                    "offline discovery requires a configured capability fixture; no implicit network discovery is allowed",
                )
                .with_detail("provider_code", "NO_FIXTURE")
            })?;
            match &config_path {
                Some(base) => resolve_relative(base, configured),
                None => configured.clone(),
            }
        }
    };
    if !fixture.is_file() {
        return Err(
            RuntimeError::backend_unavailable("provider offline fixture does not exist")
                .with_detail("provider_code", "NO_FIXTURE"),
        );
    }
    let provider = entry.cloned().unwrap_or(ProviderConfig {
        id: provider_id.to_string(),
        enabled: true,
        credential_ref: None,
        channel: None,
        instance: None,
        region: None,
        device: None,
        device_arn: None,
        device_allowlist: Vec::new(),
        s3_bucket: None,
        s3_prefix: None,
        offline_fixture: Some(fixture.clone()),
        cost: None,
        live: false,
        snapshot_ttl_seconds: 86_400,
    });
    let capabilities = provider_capabilities(&provider, Some(fixture.as_path()), None)?;
    Ok(ProviderDiscoverySnapshot {
        schema_version: 1,
        provider: provider_id.to_string(),
        source: "offline_fixture_snapshot".to_string(),
        evidence_class: "offline_fixture_not_live".to_string(),
        network_used: false,
        auth_used: false,
        live: provider.live,
        result_kinds: vec!["counts".to_string()],
        capabilities,
        notes: vec![
            "opt-in offline discovery used the local capability fixture and pinned SDK compilers"
                .to_string(),
            "this snapshot is not an authenticated live device listing and implies no execution permission"
                .to_string(),
        ],
    })
}

/// Public typed access used by the runtime's explicit refresh path.
pub fn not_configured_public() -> RuntimeError {
    not_configured_error()
}

/// Local discovery snapshot cache root. Override with `QRT_DISCOVERY_DIR`.
pub fn default_discovery_root() -> PathBuf {
    std::env::var_os("QRT_DISCOVERY_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".qrt").join("discovery"))
}

/// Convert a provider discovery record into the common device-keyed snapshot.
pub fn device_snapshot_from_discovery(
    device: &DiscoveredDevice,
    now_unix: u64,
) -> Result<crate::device_registry::DeviceSnapshot> {
    let wire = &device.wire_capabilities;
    let device_id = wire
        .get("device_arn")
        .and_then(Value::as_str)
        .or_else(|| wire.get("device").and_then(Value::as_str))
        .unwrap_or(&device.device)
        .to_string();
    let region = wire
        .get("region")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let max_qubits = wire
        .get("max_qubits")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| {
            RuntimeError::backend_unavailable("discovery snapshot is missing max_qubits")
        })?;
    let max_shots = wire
        .get("max_shots")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            RuntimeError::backend_unavailable("discovery snapshot is missing max_shots")
        })?;
    let gates = wire
        .get("gates")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if gates.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "discovery snapshot has no supported gates",
        ));
    }
    let connectivity = wire
        .get("connectivity")
        .and_then(Value::as_str)
        .unwrap_or("full")
        .to_string();
    let queue_seconds = wire
        .get("queue")
        .and_then(|queue| queue.get("estimate_seconds"))
        .and_then(Value::as_f64);
    let cost = wire.get("cost");
    let price_known = cost
        .and_then(|cost| cost.get("fixed_microusd"))
        .map(|value| !value.is_null())
        .unwrap_or(false)
        && cost
            .and_then(|cost| cost.get("per_shot_microusd"))
            .map(|value| !value.is_null())
            .unwrap_or(false);
    let calibration_epoch = wire
        .get("target_summary")
        .and_then(|summary| summary.get("calibration_epoch"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(crate::device_registry::DeviceSnapshot {
        schema_version: crate::device_registry::DEVICE_CATALOG_SCHEMA_VERSION,
        key: crate::device_registry::DeviceKey::new(device.provider.clone(), device_id, region),
        device_kind: device.device_kind.clone(),
        status: device.status.clone(),
        disabled: device.disabled,
        max_qubits,
        max_shots,
        gates,
        connectivity,
        queue_seconds,
        price_known,
        calibration_epoch,
        sdk_version: device.sdk_version.clone(),
        source: device.source.clone(),
        evidence_class: device.evidence_class.clone(),
        captured_unix: now_unix,
        expires_unix: now_unix.saturating_add(86_400),
        wire_capabilities: Some(device.wire_capabilities.clone()),
        aliases: vec![device.device.clone()],
    })
}

/// One device returned by opt-in read-only SDK discovery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredDevice {
    pub provider: String,
    pub device: String,
    #[serde(default)]
    pub device_name: Option<String>,
    pub device_kind: String,
    pub status: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub sdk_version: Option<String>,
    pub source: String,
    pub evidence_class: String,
    /// Explicit fixture-format snapshot (no credentials) usable by the pinned
    /// SDK compiler path without any hand-authored fixture prerequisite.
    pub fixture: Value,
    pub wire_capabilities: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryBatch {
    #[serde(default = "discovery_schema_version")]
    pub schema_version: u32,
    pub provider: String,
    pub devices: Vec<DiscoveredDevice>,
    #[serde(default)]
    pub errors: Vec<Value>,
    pub auth_attempted: bool,
    pub network_attempted: bool,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub credential_reference: Option<String>,
    #[serde(default)]
    pub sdk: Option<Value>,
    #[serde(default)]
    pub notes: Vec<String>,
}

fn discovery_schema_version() -> u32 {
    1
}

impl DiscoveryBatch {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            return Err(RuntimeError::unsupported(
                "unsupported provider discovery schema version",
            ));
        }
        if !PROVIDER_IDS.contains(&self.provider.as_str()) {
            return Err(RuntimeError::invalid(
                "provider discovery batch has an unknown provider",
            ));
        }
        if self.devices.len() > 256 {
            return Err(RuntimeError::budget(
                "provider discovery batch exceeds the device bound",
            ));
        }
        for device in &self.devices {
            if device.provider != self.provider {
                return Err(RuntimeError::invalid(
                    "provider discovery device provider mismatch",
                ));
            }
            if device.device.is_empty() || device.device.len() > 256 {
                return Err(RuntimeError::invalid(
                    "provider discovery device id is invalid",
                ));
            }
            if device.device_kind != "qpu" && device.device_kind != "simulator" {
                return Err(RuntimeError::invalid(
                    "provider discovery device kind is invalid",
                ));
            }
            if device.source.is_empty() || device.source.len() > 512 {
                return Err(RuntimeError::invalid(
                    "provider discovery device source is invalid",
                ));
            }
        }
        Ok(())
    }
}

/// Opt-in read-only live device discovery through the pinned official SDKs.
/// This is the only function that asks the bridge to authenticate; planning and
/// execution never call it implicitly.
pub fn discover_live_provider(
    provider_id: &str,
    explicit_config: Option<&Path>,
) -> Result<DiscoveryBatch> {
    if !PROVIDER_IDS.contains(&provider_id) {
        return Err(RuntimeError::invalid(format!(
            "unknown provider '{provider_id}'; expected ibm-quantum or aws-braket"
        )));
    }
    let config_path = resolve_config_path(explicit_config)?.ok_or_else(not_configured_error)?;
    let config = ProvidersConfig::load(&config_path)?;
    let provider = config.get(provider_id).ok_or_else(|| {
        not_configured_error()
            .with_detail("provider", provider_id.to_string())
            .with_detail("reason", "provider is not configured")
    })?;
    if !provider.enabled {
        return Err(RuntimeError::backend_unavailable(format!(
            "provider '{provider_id}' is disabled by configuration"
        )));
    }
    let credential_env = provider.credential_env().ok_or_else(|| {
        RuntimeError::security(
            "live discovery requires a configured credential environment reference",
        )
        .with_detail("provider_code", "AUTH_REQUIRED")
    })?;
    let mut device = serde_json::Map::new();
    if let Some(region) = &provider.region {
        device.insert("region".to_string(), json!(region));
    }
    let request = json!({
        "protocol_version": BRIDGE_PROTOCOL_VERSION,
        "request_id": next_request_id(),
        "command": "discover",
        "provider": provider_id,
        "credential": {"env_var": credential_env},
        "device": Value::Object(device),
        "provider_options": {
            "channel": provider.channel.clone(),
            "instance": provider.instance.clone(),
        },
        "timeout_seconds": 180,
    });
    let payload = invoke_bridge(request, 180)?;
    let batch: DiscoveryBatch = serde_json::from_value(payload).map_err(|_| {
        RuntimeError::backend_unavailable("provider discovery reply is malformed")
            .with_detail("provider_code", "DISCOVERY_SCHEMA")
    })?;
    batch.validate()?;
    Ok(batch)
}

/// Sanitize a device identifier for use in a local snapshot file name.
fn discovery_file_stem(provider: &str, device: &str) -> String {
    let mut stem = String::new();
    for character in device.chars().take(96) {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            stem.push(character);
        } else {
            stem.push('_');
        }
    }
    format!("{provider}-{stem}")
}

/// Apply an explicit operator-configured price quote to a discovered device.
/// Without this, discovered provider prices stay unknown and hardware planning
/// legitimately refuses external spend.
pub fn apply_configured_cost(device: &mut DiscoveredDevice, cost: &ProviderCostConfig) {
    let quote = json!({
        "fixed_microusd": cost.fixed_microusd,
        "per_shot_microusd": cost.per_shot_microusd,
        "minimum_microusd": 0,
        "shot_granularity": 1,
        "source": cost.source,
        "quoted_unix": cost.quoted_unix,
    });
    if let Some(object) = device.fixture.as_object_mut() {
        object.insert("cost".to_string(), quote.clone());
    }
    if let Some(object) = device.wire_capabilities.as_object_mut() {
        object.insert("cost".to_string(), quote);
    }
}

/// Persist a discovered fixture atomically under the local discovery cache.
/// Returns the stable path used by the provider compile/execute path.
pub fn persist_discovered_fixture(root: &Path, device: &DiscoveredDevice) -> Result<PathBuf> {
    let provider_dir = root.join(&device.provider);
    std::fs::create_dir_all(&provider_dir)
        .map_err(|_| RuntimeError::io("cannot create the provider discovery directory"))?;
    let path = provider_dir.join(format!(
        "{}.json",
        discovery_file_stem(&device.provider, &device.device)
    ));
    let temp = provider_dir.join(format!(
        ".{}.tmp",
        discovery_file_stem(&device.provider, &device.device)
    ));
    let mut fixture = device.fixture.clone();
    if let Some(object) = fixture.as_object_mut() {
        object.insert(
            "qrt_discovery".to_string(),
            json!({
                "schema_version": 1,
                "provider": device.provider,
                "device": device.device,
                "source": device.source,
                "evidence_class": device.evidence_class,
                "sdk_version": device.sdk_version,
                "captured_unix": crate::time::now_unix(),
            }),
        );
    }
    let bytes = serde_json::to_vec_pretty(&fixture)?;
    std::fs::write(&temp, bytes)
        .map_err(|_| RuntimeError::io("cannot write the provider discovery snapshot"))?;
    std::fs::rename(&temp, &path)
        .map_err(|_| RuntimeError::io("cannot publish the provider discovery snapshot"))?;
    Ok(path)
}

pub fn provider_status(id: &str, explicit_config: Option<&Path>) -> Result<ProviderStatus> {
    if !PROVIDER_IDS.contains(&id) {
        return Err(RuntimeError::invalid(format!(
            "unknown provider '{id}'; expected ibm-quantum or aws-braket"
        )));
    }
    Ok(provider_statuses(explicit_config)?
        .into_iter()
        .find(|status| status.id == id)
        .expect("status list contains each known provider"))
}

fn gate_from_name(name: &str) -> Result<Gate> {
    Gate::parse(name).ok_or_else(|| {
        RuntimeError::unsupported(format!(
            "provider capability gate '{name}' is not in the QRT IR"
        ))
    })
}

fn connectivity_from_wire(value: &str) -> Result<Connectivity> {
    match value {
        "full" => Ok(Connectivity::Full),
        "line" => Ok(Connectivity::Line),
        "line_directional" => Ok(Connectivity::LineDirectional),
        "graph" => Ok(Connectivity::Graph),
        _ => Err(RuntimeError::backend_unavailable(
            "provider bridge returned an unknown connectivity kind",
        )),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCostDescriptor {
    fixed_microusd: Option<u64>,
    per_shot_microusd: Option<u64>,
    #[serde(default)]
    minimum_microusd: Option<u64>,
    #[serde(default)]
    shot_granularity: Option<u64>,
    source: String,
    quoted_unix: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireQueueDescriptor {
    known: bool,
    estimate_seconds: Option<f64>,
    source: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCapabilities {
    provider: String,
    device: String,
    #[serde(default)]
    device_arn: Option<String>,
    device_kind: String,
    max_qubits: usize,
    max_shots: u64,
    gates: Vec<String>,
    #[serde(default)]
    basis_gates: Vec<String>,
    connectivity: String,
    #[serde(default)]
    edges: Vec<[usize; 2]>,
    #[serde(default)]
    supports_mid_circuit: bool,
    #[serde(default)]
    supports_reset: bool,
    #[serde(default)]
    supports_conditionals: bool,
    precision: String,
    cost: WireCostDescriptor,
    queue: WireQueueDescriptor,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    sdk: Option<Value>,
    #[serde(default)]
    target_summary: Option<Value>,
}

fn parse_wire_capabilities(value: &Value) -> Result<WireCapabilities> {
    let wire: WireCapabilities = serde_json::from_value(value.clone()).map_err(|_| {
        RuntimeError::backend_unavailable("provider capability snapshot is malformed")
            .with_detail("provider_code", "CAPABILITY_SCHEMA")
    })?;
    if !PROVIDER_IDS.contains(&wire.provider.as_str()) {
        return Err(RuntimeError::backend_unavailable(
            "provider capability snapshot has an unknown provider id",
        ));
    }
    if wire.device_kind != "qpu" && wire.device_kind != "simulator" {
        return Err(RuntimeError::backend_unavailable(
            "provider capability snapshot has an unknown device kind",
        ));
    }
    if wire.gates.is_empty() || wire.max_qubits == 0 || wire.max_shots == 0 {
        return Err(RuntimeError::backend_unavailable(
            "provider capability snapshot is incomplete",
        ));
    }
    Ok(wire)
}

fn capabilities_to_backend(
    provider: &ProviderConfig,
    wire: &WireCapabilities,
    snapshot_unix: u64,
) -> Result<BackendCapabilities> {
    let mut gates = Vec::new();
    for name in &wire.gates {
        gates.push(gate_from_name(name)?);
    }
    gates.sort();
    gates.dedup();
    let kind = if wire.device_kind == "qpu" {
        BackendKind::Hardware
    } else {
        BackendKind::Simulator
    };
    let caps = BackendCapabilities {
        schema_version: CAPABILITY_SCHEMA_VERSION,
        id: format!("provider-{}", provider.id),
        vendor: Some(wire.provider.clone()),
        kind,
        methods: vec![BackendMethod::ProviderStateVector],
        results: vec![ResultCapability::Counts],
        gates,
        connectivity: connectivity_from_wire(&wire.connectivity)?,
        max_qubits: wire.max_qubits,
        max_shots: wire.max_shots,
        supports_mid_circuit: wire.supports_mid_circuit,
        supports_reset: wire.supports_reset,
        supports_conditionals: wire.supports_conditionals,
        precision: wire.precision.clone(),
        live: matches!(kind, BackendKind::Hardware),
        cost: CostDescriptor {
            fixed_microusd: wire.cost.fixed_microusd,
            per_shot_microusd: wire.cost.per_shot_microusd,
            minimum_microusd: wire.cost.minimum_microusd,
            shot_granularity: wire.cost.shot_granularity,
            source: wire.cost.source.clone(),
            quoted_unix: wire.cost.quoted_unix,
        },
        queue: QueueDescriptor {
            known: wire.queue.known,
            estimate_seconds: wire.queue.estimate_seconds,
            source: wire.queue.source.clone(),
        },
        snapshot_unix,
        snapshot_ttl_seconds: provider.snapshot_ttl_seconds,
        region: wire.region.clone(),
        snapshot_source: if provider.live {
            "provider_configured_metadata".to_string()
        } else {
            "provider_offline_capability_fixture".to_string()
        },
        evidence_class: if provider.live {
            EvidenceClass::ConfiguredLive
        } else {
            EvidenceClass::OfflineFixture
        },
        calibration: crate::capabilities::CalibrationDescriptor {
            epoch: wire
                .target_summary
                .as_ref()
                .and_then(|summary| summary.get("calibration_epoch"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            source: Some("provider offline fixture metadata".to_string()),
            updated_unix: wire.cost.quoted_unix,
            ttl_seconds: Some(provider.snapshot_ttl_seconds),
        },
        concurrency: crate::capabilities::ConcurrencyDescriptor::default(),
        max_memory_bytes: None,
        device_id: Some(wire.device.clone()),
    };
    caps.validate()?;
    Ok(caps)
}

pub struct ProviderBackend {
    caps: BackendCapabilities,
    config: ProviderConfig,
    fixture: PathBuf,
}

impl ProviderBackend {
    pub fn from_config(
        config: &ProviderConfig,
        config_path: &Path,
        _limits: Limits,
        snapshot_unix: u64,
    ) -> Result<Self> {
        config.validate()?;
        let fixture = config.offline_fixture.as_ref().ok_or_else(|| {
            not_configured_error()
                .with_detail("provider", config.id.clone())
                .with_detail("reason", "offline fixture is not configured")
        })?;
        let fixture = resolve_relative(config_path, fixture);
        let value = provider_capabilities(config, Some(fixture.as_path()), None)?;
        let wire = parse_wire_capabilities(&value)?;
        let caps = capabilities_to_backend(config, &wire, snapshot_unix)?;
        Ok(Self {
            caps,
            config: config.clone(),
            fixture,
        })
    }

    /// Build a provider backend from an explicit discovery snapshot (not a
    /// hand-authored fixture). The snapshot path is the durable, validated
    /// source used for candidate-specific compilation.
    pub fn from_discovered(
        config: &ProviderConfig,
        fixture: &Path,
        snapshot_unix: u64,
    ) -> Result<Self> {
        config.validate()?;
        if !fixture.is_file() {
            return Err(RuntimeError::backend_unavailable(
                "discovered provider snapshot does not exist",
            )
            .with_detail("provider_code", "NO_SNAPSHOT"));
        }
        let value = provider_capabilities(config, Some(fixture), None)?;
        let wire = parse_wire_capabilities(&value)?;
        let mut caps = capabilities_to_backend(config, &wire, snapshot_unix)?;
        if let Some(arn) = &wire.device_arn {
            caps.device_id = Some(arn.clone());
        }
        let mut device_stem = String::new();
        for character in wire.device.chars().take(64) {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                device_stem.push(character);
            } else {
                device_stem.push('_');
            }
        }
        caps.id = format!("provider-{}-{device_stem}", config.id);
        caps.snapshot_source = "provider_sdk_read_only_discovery".to_string();
        caps.evidence_class = EvidenceClass::ConfiguredLive;
        caps.validate()?;
        Ok(Self {
            caps,
            config: config.clone(),
            fixture: fixture.to_path_buf(),
        })
    }

    pub fn provider_id(&self) -> &str {
        &self.config.id
    }

    pub fn snapshot_path(&self) -> &Path {
        &self.fixture
    }
}

fn provider_capabilities(
    provider: &ProviderConfig,
    fixture: Option<&Path>,
    config_path: Option<&Path>,
) -> Result<Value> {
    let fixture_path = match fixture {
        Some(path) => path.to_path_buf(),
        None => {
            let configured = provider.offline_fixture.as_ref().ok_or_else(|| {
                not_configured_error()
                    .with_detail("provider", provider.id.clone())
                    .with_detail("reason", "offline fixture is not configured")
            })?;
            match config_path {
                Some(base) => resolve_relative(base, configured),
                None => configured.clone(),
            }
        }
    };
    if !fixture_path.is_file() {
        return Err(
            RuntimeError::backend_unavailable("provider offline fixture does not exist")
                .with_detail("provider_code", "NO_FIXTURE"),
        );
    }
    let kind = if provider.id == "ibm-quantum" {
        "ibm-target"
    } else {
        "braket-device"
    };
    invoke_bridge(
        json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "capabilities",
            "provider": provider.id,
            "fixture": {"path": fixture_path.to_string_lossy(), "kind": kind},
            "timeout_seconds": 180,
        }),
        180,
    )
}

fn provider_support(
    caps: &BackendCapabilities,
    circuit: &Circuit,
    request: &ExecutionRequest,
    limits: &Limits,
) -> Result<()> {
    caps.validate()?;
    circuit.validate(limits)?;
    request.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before provider planning/execution",
        ));
    }
    match request.policy.mode {
        ExecutionModePolicy::Simulation => {
            if matches!(caps.kind, BackendKind::Hardware) {
                return Err(RuntimeError::unsupported(
                    "simulation mode cannot target a provider QPU; use offline fixtures explicitly",
                ));
            }
        }
        ExecutionModePolicy::Hardware => {
            if !matches!(caps.kind, BackendKind::Hardware) {
                return Err(RuntimeError::unsupported(
                    "hardware mode cannot target a provider simulator",
                ));
            }
        }
        ExecutionModePolicy::Either => {}
    }
    if circuit.qubits > caps.max_qubits {
        return Err(RuntimeError::budget("circuit exceeds provider qubit limit"));
    }
    if request.reserved_shots() > caps.max_shots {
        return Err(RuntimeError::budget("shots exceed provider limit"));
    }
    if request.reserved_shots() > request.policy.shot_budget(limits) {
        return Err(RuntimeError::budget(
            "requested shots exceed the policy shot budget",
        ));
    }
    if !matches!(request.desired, DesiredResult::Counts { .. }) {
        return Err(RuntimeError::unsupported(
            "provider adapters expose counts only; expectation/state-vector are not mapped",
        ));
    }
    if circuit.clbits == 0 || !circuit.has_measurements() {
        return Err(RuntimeError::invalid(
            "provider counts require explicit terminal measurements",
        ));
    }
    let mut measurement_seen = false;
    let mut measured_qubits = std::collections::BTreeSet::new();
    let mut measured_clbits = std::collections::BTreeSet::new();
    for instruction in &circuit.instructions {
        match &instruction.op {
            Op::Gate { gate, .. } => {
                if measurement_seen {
                    return Err(RuntimeError::unsupported(
                        "mid-circuit gates after measurement are not mapped by provider adapters",
                    ));
                }
                if !caps.supports_gate(*gate) {
                    return Err(RuntimeError::unsupported(format!(
                        "provider {} does not support gate {}",
                        caps.id,
                        gate.name()
                    )));
                }
            }
            Op::Measure { qubit, clbit } => {
                measurement_seen = true;
                if !measured_qubits.insert(*qubit) {
                    return Err(RuntimeError::unsupported(
                        "measuring the same qubit into multiple classical bits is unsupported",
                    ));
                }
                if !measured_clbits.insert(*clbit) {
                    return Err(RuntimeError::invalid(
                        "duplicate classical bit measurement is invalid",
                    ));
                }
            }
            Op::Barrier { .. } => {}
            Op::Reset { .. } => {
                return Err(RuntimeError::unsupported(
                    "reset is not mapped by the v1 provider contract",
                ))
            }
            Op::If { .. } => {
                return Err(RuntimeError::unsupported(
                    "classical conditionals are not mapped by the v1 provider contract",
                ))
            }
        }
    }
    if measured_clbits.len() != circuit.clbits {
        return Err(RuntimeError::unsupported(
            "provider counts require every classical bit to be measured exactly once",
        ));
    }
    Ok(())
}

impl Backend for ProviderBackend {
    fn capabilities(&self) -> &BackendCapabilities {
        &self.caps
    }

    fn provider_snapshot_path(&self) -> Option<std::path::PathBuf> {
        Some(self.fixture.clone())
    }

    fn availability(&self) -> BackendAvailability {
        if self.fixture.is_file() {
            BackendAvailability::available()
        } else {
            BackendAvailability::unavailable(
                "provider offline capability fixture is missing; no live metadata is fetched automatically",
            )
        }
    }

    fn supports(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
    ) -> Result<()> {
        provider_support(&self.caps, circuit, request, limits)
    }

    fn estimate(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        limits: &Limits,
        model: &CostModel,
    ) -> Result<ResourceEstimate> {
        model.estimate(circuit, request, &self.caps, limits)
    }

    fn execute(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        context: &ExecuteContext,
    ) -> Result<ExecutionOutcome> {
        let data = match context.provider.as_ref() {
            Some(data) => data,
            None => return Err(default_provider_refusal(&self.config.id)),
        };
        if data.admission.provider != self.config.id {
            return Err(RuntimeError::security(
                "provider admission targets a different provider than the selected backend",
            )
            .with_detail("provider_code", "ADMISSION_PROVIDER"));
        }
        data.admission.validate(crate::time::now_unix())?;
        if !self.config.live {
            return Err(RuntimeError::security(
                "provider is not configured for live access; fixture execution stays on the explicit run-offline path",
            )
            .with_detail("provider_code", "LIVE_REFUSED"));
        }
        if !matches!(self.caps.kind, BackendKind::Hardware) {
            return Err(RuntimeError::unsupported(
                "provider admission requires a physical QPU capability snapshot",
            ));
        }
        if request.policy.mode == ExecutionModePolicy::Simulation {
            return Err(RuntimeError::security(
                "provider admission cannot be used with simulation mode",
            )
            .with_detail("provider_code", "ADMISSION_SCOPE"));
        }
        provider_support(&self.caps, circuit, request, &Limits::default())?;
        let store = data.store.clone().ok_or_else(|| {
            RuntimeError::storage("provider execution requires the durable runtime store")
        })?;
        let job_id = data.job_id.clone().ok_or_else(|| {
            RuntimeError::storage("provider execution requires a durable logical job id")
        })?;
        let canonical = canonical_circuit(circuit)?;
        let fixture = data.fixture.clone().ok_or_else(|| {
            RuntimeError::backend_unavailable(
                "provider execution requires the configured target/device fixture",
            )
            .with_detail("provider_code", "NO_FIXTURE")
        })?;
        let kind = if self.config.id == "ibm-quantum" {
            "ibm-target"
        } else {
            "braket-device"
        };
        let shots = match &request.desired {
            DesiredResult::Counts { shots } => *shots,
            _ => {
                return Err(RuntimeError::unsupported(
                    "provider adapters expose counts only",
                ))
            }
        };
        let seed = context.seed;
        let admission = &data.admission;
        let request_cap = request.policy.max_provider_cost_microusd.ok_or_else(|| {
            RuntimeError::budget("provider request has no cost cap")
                .with_detail("provider_code", "UNBOUNDED_SPEND")
        })?;
        let quote = invoke_bridge(
            json!({
                "protocol_version": BRIDGE_PROTOCOL_VERSION,
                "request_id": next_request_id(),
                "command": "plan",
                "provider": self.config.id,
                "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
                "circuit": canonical,
                "shots": shots,
                "seed": seed,
                "timeout_seconds": 600,
                "cost": {
                    "max_cost_microusd": admission.max_cost_microusd.min(request_cap),
                    "allow_unknown": false,
                    "max_quote_age_seconds": data.max_quote_age_seconds,
                },
                "credential": {"env_var": credential_env_name(admission)?},
            }),
            600,
        )?;
        let cost_status = quote
            .get("cost")
            .and_then(|cost| cost.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        if cost_status != "KNOWN" {
            return Err(RuntimeError::budget(format!(
                "provider quote is {cost_status}; a hard spend bound is required"
            ))
            .with_detail("provider_code", "COST_UNKNOWN"));
        }
        let reservation = quote
            .get("cost")
            .and_then(|cost| cost.get("reservation_microusd"))
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                RuntimeError::budget("provider quote has no integer reservation")
                    .with_detail("provider_code", "COST_UNKNOWN")
            })?;
        if reservation > admission.max_cost_microusd || reservation > request_cap {
            return Err(RuntimeError::budget(
                "provider reservation exceeds the admission or request cap",
            )
            .with_detail("provider_code", "COST_EXCEEDED"));
        }
        store.try_reserve_provider_budget(
            &job_id,
            reservation,
            data.budget_cap_microusd,
            context.started_unix,
            "provider_admission",
        )?;
        let attempt_record = ProviderAttemptRecord {
            schema_version: admission::PROVIDER_ATTEMPT_SCHEMA_VERSION,
            job_id: job_id.clone(),
            attempt_id: context.attempt_id.clone(),
            provider: self.config.id.clone(),
            device: data.device.clone(),
            config_path: data.config_path.to_string_lossy().to_string(),
            fixture_path: fixture.to_string_lossy().to_string(),
            state_dir: data.state_dir.to_string_lossy().to_string(),
            credential_env: credential_env_name(admission)?.to_string(),
            shots,
            seed,
            request_fingerprint: data.request_fingerprint.clone(),
            plan_hash: context.plan_hash.clone(),
            canonical_circuit: canonical.clone(),
            external_id: None,
            transport: "pending".to_string(),
        };
        attempt_record.validate()?;
        if let Err(error) = store.save_provider_attempt(&attempt_record, context.started_unix) {
            let _ = store.release_provider_budget(
                &job_id,
                context.started_unix,
                "attempt_persist_failed_before_send",
            );
            return Err(error);
        }
        store.record_provider_incident(
            &job_id,
            "provider_admission_committed",
            &format!(
                "attempt={} provider={} device={} reserved_microusd={reservation}",
                context.attempt_id, self.config.id, data.device
            ),
            context.started_unix,
        )?;
        let submit_request = json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "submit",
            "provider": self.config.id,
            "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
            "circuit": canonical,
            "shots": shots,
            "seed": seed,
            "timeout_seconds": 900,
            "authorization": {
                "armed": true,
                "owner": admission.admission_id,
                "allow_live": true,
                "device_allowlist": admission.device_allowlist,
                "max_cost_microusd": admission.max_cost_microusd,
            },
            "cost": {
                "max_cost_microusd": admission.max_cost_microusd.min(request_cap),
                "allow_unknown": false,
                "max_quote_age_seconds": data.max_quote_age_seconds,
            },
            "credential": {"env_var": credential_env_name(admission)?},
            "device": provider_device_wire(&self.config, &data.device),
            "state_dir": data.state_dir.to_string_lossy(),
            "attempt": {"attempt_id": context.attempt_id},
            "provider_options": {
                "channel": self.config.channel.clone(),
                "instance": self.config.instance.clone(),
            },
        });
        let submitted = match invoke_bridge(submit_request, 900) {
            Ok(value) => value,
            Err(error) => {
                let code = error
                    .details
                    .get("provider_code")
                    .map(String::as_str)
                    .unwrap_or_default();
                if provider_refusal_before_send(code) {
                    let _ = store.release_provider_budget(
                        &job_id,
                        crate::time::now_unix(),
                        "provider_refused_before_send",
                    );
                } else {
                    let _ = store.settle_provider_budget(
                        &job_id,
                        None,
                        crate::time::now_unix(),
                        "provider_submission_uncertain",
                    );
                    let _ = store.record_provider_incident(
                        &job_id,
                        "provider_submission_uncertain",
                        code,
                        crate::time::now_unix(),
                    );
                }
                return Err(error);
            }
        };
        let external_id = provider_external_id(&self.config.id, &submitted).ok_or_else(|| {
            RuntimeError::unknown_submission(
                "provider reply carried no externally reconcilable job identity",
            )
            .with_detail("provider_code", "SUBMISSION_UNKNOWN")
        })?;
        if let Err(error) = store.set_provider_external_id(
            &context.attempt_id,
            &external_id,
            crate::time::now_unix(),
        ) {
            let _ = store.settle_provider_budget(
                &job_id,
                None,
                crate::time::now_unix(),
                "external_id_persist_failed",
            );
            return Err(error);
        }
        store.record_provider_incident(
            &job_id,
            "provider_external_identity",
            &external_id,
            crate::time::now_unix(),
        )?;
        let transport = submitted
            .get("transport")
            .and_then(Value::as_str)
            .unwrap_or("live_sdk");
        let _ =
            store.set_provider_transport(&context.attempt_id, transport, crate::time::now_unix());
        let mut cancel_sent = false;
        let poll_deadline = context
            .deadline_unix
            .unwrap_or_else(|| crate::time::now_unix().saturating_add(900));
        loop {
            if context.cancel.is_cancelled() && !cancel_sent {
                let cancel = json!({
                    "protocol_version": BRIDGE_PROTOCOL_VERSION,
                    "request_id": next_request_id(),
                    "command": "cancel",
                    "provider": self.config.id,
                    "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
                    "timeout_seconds": 120,
                    "credential": {"env_var": credential_env_name(admission)?},
                    "device": provider_device_wire(&self.config, &data.device),
                    "state_dir": data.state_dir.to_string_lossy(),
                    "attempt": {"attempt_id": context.attempt_id},
                    "provider_options": {
                        "channel": self.config.channel.clone(),
                        "instance": self.config.instance.clone(),
                    },
                });
                let _ = invoke_bridge(cancel, 120);
                cancel_sent = true;
                store.record_provider_incident(
                    &job_id,
                    "provider_cancel_requested",
                    "cancellation is not proof of no execution or charge",
                    crate::time::now_unix(),
                )?;
            }
            let status_request = json!({
                "protocol_version": BRIDGE_PROTOCOL_VERSION,
                "request_id": next_request_id(),
                "command": "reconcile",
                "provider": self.config.id,
                "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
                "timeout_seconds": 120,
                "credential": {"env_var": credential_env_name(admission)?},
                "device": provider_device_wire(&self.config, &data.device),
                "state_dir": data.state_dir.to_string_lossy(),
                "attempt": {"attempt_id": context.attempt_id},
                "provider_options": {
                    "channel": self.config.channel.clone(),
                    "instance": self.config.instance.clone(),
                },
            });
            let status = match invoke_bridge(status_request, 120) {
                Ok(value) => value,
                Err(error) => {
                    let _ = store.settle_provider_budget(
                        &job_id,
                        None,
                        crate::time::now_unix(),
                        "provider_status_unavailable_after_submission",
                    );
                    let _ = store.record_provider_incident(
                        &job_id,
                        "provider_status_unavailable_after_submission",
                        &error.message,
                        crate::time::now_unix(),
                    );
                    return Err(RuntimeError::unknown_submission(format!(
                        "provider status is unavailable after submission: {}",
                        error.message
                    ))
                    .with_detail("provider_code", "SUBMISSION_UNKNOWN")
                    .with_detail("cause", "status_poll_failed")
                    .with_detail("external_id", external_id.clone()));
                }
            };
            let mapped = status
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("UNKNOWN");
            let terminal = status
                .get("terminal")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if terminal {
                if mapped == "COMPLETED" || mapped == "PARTIAL" {
                    let result_request = json!({
                        "protocol_version": BRIDGE_PROTOCOL_VERSION,
                        "request_id": next_request_id(),
                        "command": "result",
                        "provider": self.config.id,
                        "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
                        "circuit": canonical,
                        "shots": shots,
                        "seed": seed,
                        "timeout_seconds": 300,
                        "credential": {"env_var": credential_env_name(admission)?},
                        "device": provider_device_wire(&self.config, &data.device),
                        "state_dir": data.state_dir.to_string_lossy(),
                        "attempt": {"attempt_id": context.attempt_id},
                        "provider_options": {
                            "channel": self.config.channel.clone(),
                            "instance": self.config.instance.clone(),
                        },
                    });
                    let result = match invoke_bridge(result_request, 300) {
                        Ok(value) => value,
                        Err(error) => {
                            let code = error
                                .details
                                .get("provider_code")
                                .map(String::as_str)
                                .unwrap_or_default();
                            if matches!(code, "RESULT_MALFORMED" | "UNSUPPORTED") {
                                let _ = store.settle_provider_budget(
                                    &job_id,
                                    None,
                                    crate::time::now_unix(),
                                    "provider_result_unusable",
                                );
                                return Err(error);
                            }
                            let _ = store.settle_provider_budget(
                                &job_id,
                                None,
                                crate::time::now_unix(),
                                "provider_result_fetch_failed_after_submission",
                            );
                            return Err(RuntimeError::unknown_submission(format!(
                                "provider result could not be fetched after a terminal status: {}",
                                error.message
                            ))
                            .with_detail("provider_code", "SUBMISSION_UNKNOWN")
                            .with_detail("cause", "result_fetch_failed")
                            .with_detail("external_id", external_id.clone()));
                        }
                    };
                    let mut outcome = provider_outcome(
                        circuit,
                        request,
                        context,
                        &self.config.id,
                        &data.device,
                        &external_id,
                        &result,
                        reservation,
                        &data.state_dir,
                    )?;
                    outcome.provenance.selected_backend = self.caps.id.clone();
                    settle_provider_usage(&store, &job_id, &outcome, context.started_unix)?;
                    return Ok(outcome);
                }
                let _ = store.settle_provider_budget(
                    &job_id,
                    None,
                    crate::time::now_unix(),
                    "provider_terminal_without_known_usage",
                );
                return Err(if mapped == "CANCELLED" {
                    RuntimeError::cancelled("provider reported the job as cancelled")
                } else {
                    RuntimeError::backend_unavailable(
                        "provider reported the job as failed; usage remains unresolved",
                    )
                    .with_detail("provider_code", "JOB_FAILED")
                });
            }
            if crate::time::now_unix() >= poll_deadline {
                let _ = store.settle_provider_budget(
                    &job_id,
                    None,
                    crate::time::now_unix(),
                    "provider_poll_timeout_after_submission",
                );
                let _ = store.record_provider_incident(
                    &job_id,
                    "provider_poll_timeout_after_submission",
                    &external_id,
                    crate::time::now_unix(),
                );
                return Err(RuntimeError::timeout(
                    "local provider poll deadline exceeded after submission; reconcile the durable attempt",
                )
                .with_detail("provider_code", "PROVIDER_POLL_TIMEOUT")
                .with_detail("external_id", external_id.clone()));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn reconcile(
        &self,
        attempt_id: &str,
        context: &ReconcileContext,
    ) -> Result<Option<ExecutionOutcome>> {
        let record =
            match (&context.provider_attempt, context.store.as_ref()) {
                (Some(record), _) => record.clone(),
                (None, Some(store)) => match store.load_provider_attempt(attempt_id)? {
                    Some(record) => record,
                    None => return Err(RuntimeError::storage(
                        "no durable provider attempt exists; refusing to invent provider identity",
                    )
                    .with_detail("provider_code", "JOB_LOST")),
                },
                (None, None) => {
                    return Err(RuntimeError::storage(
                        "provider reconciliation requires the durable store or a persisted attempt",
                    ))
                }
            };
        if record.provider != self.config.id {
            return Err(RuntimeError::invalid(
                "provider attempt belongs to a different provider",
            ));
        }
        if record.external_id.is_none() {
            return Err(RuntimeError::unknown_submission(
                "provider attempt has no external identity; blind resubmission is forbidden",
            )
            .with_detail("provider_code", "SUBMISSION_UNKNOWN"));
        }
        let kind = if self.config.id == "ibm-quantum" {
            "ibm-target"
        } else {
            "braket-device"
        };
        let reconcile_request = json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "reconcile",
            "provider": self.config.id,
            "fixture": {"path": record.fixture_path, "kind": kind},
            "timeout_seconds": 120,
            "credential": {"env_var": record.credential_env},
            "device": provider_device_wire(&self.config, &record.device),
            "state_dir": record.state_dir,
            "attempt": {"attempt_id": record.attempt_id},
            "provider_options": {
                "channel": self.config.channel.clone(),
                "instance": self.config.instance.clone(),
            },
        });
        let status = invoke_bridge(reconcile_request, 120)?;
        let mapped = status
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        let terminal = status
            .get("terminal")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !terminal || (mapped != "COMPLETED" && mapped != "PARTIAL") {
            return Ok(None);
        }
        let result_request = json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "result",
            "provider": self.config.id,
            "fixture": {"path": record.fixture_path, "kind": kind},
            "circuit": record.canonical_circuit,
            "shots": record.shots,
            "seed": record.seed,
            "timeout_seconds": 300,
            "credential": {"env_var": record.credential_env},
            "device": provider_device_wire(&self.config, &record.device),
            "state_dir": record.state_dir,
            "attempt": {"attempt_id": record.attempt_id},
            "provider_options": {
                "channel": self.config.channel.clone(),
                "instance": self.config.instance.clone(),
            },
        });
        let result = invoke_bridge(result_request, 300)?;
        let circuit = canonical_to_circuit(&record.canonical_circuit)?;
        let context_for_outcome = ExecuteContext::new(
            record.seed,
            record.attempt_id.clone(),
            record.plan_hash.clone(),
        );
        let request = ExecutionRequest::new(DesiredResult::Counts {
            shots: record.shots,
        });
        let mut outcome = provider_outcome(
            &circuit,
            &request,
            &context_for_outcome,
            &self.config.id,
            &record.device,
            record.external_id.as_deref().unwrap_or_default(),
            &result,
            0,
            Path::new(&record.state_dir),
        )?;
        outcome.provenance.selected_backend = self.caps.id.clone();
        Ok(Some(outcome))
    }
}

fn attempt_provider_options(record: &ProviderAttemptRecord) -> (Option<String>, Option<String>) {
    let config = ProvidersConfig::load(Path::new(&record.config_path)).ok();
    match config
        .as_ref()
        .and_then(|config| config.get(&record.provider))
    {
        Some(provider) => (provider.channel.clone(), provider.instance.clone()),
        None => (None, None),
    }
}

fn attempt_fixture_kind(provider: &str) -> &'static str {
    if provider == "ibm-quantum" {
        "ibm-target"
    } else {
        "braket-device"
    }
}

/// Reconcile status for a persisted provider attempt without resubmitting.
/// Uses only the durable external identity and the supported device/session.
pub fn poll_provider_attempt(record: &ProviderAttemptRecord) -> Result<Value> {
    record.validate()?;
    let external_id = record.external_id.as_ref().ok_or_else(|| {
        RuntimeError::unknown_submission(
            "provider attempt has no external identity; automatic resubmission is forbidden",
        )
        .with_detail("provider_code", "SUBMISSION_UNKNOWN")
    })?;
    let (channel, instance) = attempt_provider_options(record);
    let config = ProvidersConfig::load(Path::new(&record.config_path))?;
    let provider = config
        .get(&record.provider)
        .ok_or_else(|| not_configured_error().with_detail("provider", record.provider.clone()))?;
    let value = invoke_bridge(
        json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "reconcile",
            "provider": record.provider,
            "fixture": {"path": record.fixture_path, "kind": attempt_fixture_kind(&record.provider)},
            "timeout_seconds": 120,
            "credential": {"env_var": record.credential_env},
            "device": provider_device_wire(provider, &record.device),
            "state_dir": record.state_dir,
            "attempt": {"attempt_id": record.attempt_id},
            "provider_options": {"channel": channel, "instance": instance},
        }),
        120,
    )?;
    if let Some(value) = value.get("attempt_id") {
        let _ = value;
    }
    let _ = external_id;
    Ok(value)
}

pub fn result_provider_attempt(record: &ProviderAttemptRecord) -> Result<Value> {
    record.validate()?;
    if record.external_id.is_none() {
        return Err(RuntimeError::unknown_submission(
            "provider attempt has no external identity; results cannot be fetched",
        )
        .with_detail("provider_code", "SUBMISSION_UNKNOWN"));
    }
    let (channel, instance) = attempt_provider_options(record);
    let config = ProvidersConfig::load(Path::new(&record.config_path))?;
    let provider = config
        .get(&record.provider)
        .ok_or_else(|| not_configured_error().with_detail("provider", record.provider.clone()))?;
    invoke_bridge(
        json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "result",
            "provider": record.provider,
            "fixture": {"path": record.fixture_path, "kind": attempt_fixture_kind(&record.provider)},
            "circuit": record.canonical_circuit,
            "shots": record.shots,
            "seed": record.seed,
            "timeout_seconds": 300,
            "credential": {"env_var": record.credential_env},
            "device": provider_device_wire(provider, &record.device),
            "state_dir": record.state_dir,
            "attempt": {"attempt_id": record.attempt_id},
            "provider_options": {"channel": channel, "instance": instance},
        }),
        300,
    )
}

pub fn cancel_provider_attempt(record: &ProviderAttemptRecord) -> Result<Value> {
    record.validate()?;
    if record.external_id.is_none() {
        return Err(RuntimeError::unknown_submission(
            "provider attempt has no external identity; cancellation is not possible",
        )
        .with_detail("provider_code", "SUBMISSION_UNKNOWN"));
    }
    let (channel, instance) = attempt_provider_options(record);
    let config = ProvidersConfig::load(Path::new(&record.config_path))?;
    let provider = config
        .get(&record.provider)
        .ok_or_else(|| not_configured_error().with_detail("provider", record.provider.clone()))?;
    invoke_bridge(
        json!({
            "protocol_version": BRIDGE_PROTOCOL_VERSION,
            "request_id": next_request_id(),
            "command": "cancel",
            "provider": record.provider,
            "fixture": {"path": record.fixture_path, "kind": attempt_fixture_kind(&record.provider)},
            "timeout_seconds": 120,
            "credential": {"env_var": record.credential_env},
            "device": provider_device_wire(provider, &record.device),
            "state_dir": record.state_dir,
            "attempt": {"attempt_id": record.attempt_id},
            "provider_options": {"channel": channel, "instance": instance},
        }),
        120,
    )
}

/// Create a provider outcome from a raw normalized bridge result. Used by the
/// common reconcile path after a restart.
pub fn outcome_from_provider_result(
    record: &ProviderAttemptRecord,
    result: &Value,
) -> Result<ExecutionOutcome> {
    let circuit = canonical_to_circuit(&record.canonical_circuit)?;
    let request = ExecutionRequest::new(DesiredResult::Counts {
        shots: record.shots,
    });
    let context = ExecuteContext::new(
        record.seed,
        record.attempt_id.clone(),
        record.plan_hash.clone(),
    );
    provider_outcome(
        &circuit,
        &request,
        &context,
        &record.provider,
        &record.device,
        record.external_id.as_deref().unwrap_or_default(),
        result,
        0,
        Path::new(&record.state_dir),
    )
}

pub fn settle_provider_outcome(
    store: &Store,
    job_id: &str,
    outcome: &ExecutionOutcome,
    at_unix: u64,
) -> Result<()> {
    settle_provider_usage(store, job_id, outcome, at_unix)
}

fn credential_env_name(admission: &ProviderAdmission) -> Result<&str> {
    admission
        .credential_ref
        .strip_prefix("env:")
        .ok_or_else(|| RuntimeError::security("admission credential reference is invalid"))
}

fn default_provider_refusal(provider: &str) -> RuntimeError {
    RuntimeError::unsupported(
        "provider execution requires an explicit, armed provider admission on the durable job path; the generic runner never submits provider jobs by default",
    )
    .with_detail("provider_code", "PROVIDER_REQUIRES_EXPLICIT_PATH")
    .with_detail("provider", provider.to_string())
}

fn provider_refusal_before_send(code: &str) -> bool {
    matches!(
        code,
        "AUTH_REQUIRED"
            | "AUTHORIZATION_REQUIRED"
            | "LIVE_REFUSED"
            | "DEVICE_NOT_ALLOWED"
            | "COST_UNKNOWN"
            | "COST_STALE"
            | "COST_EXCEEDED"
            | "INVALID_REQUEST"
            | "UNSUPPORTED"
            | "NOT_CONFIGURED"
            | "NO_FIXTURE"
            | "SDK_NOT_INSTALLED"
    )
}

fn provider_external_id(provider: &str, value: &Value) -> Option<String> {
    let key = if provider == "aws-braket" {
        "task_arn"
    } else {
        "job_id"
    };
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= 512)
        .map(str::to_string)
}

fn provider_device_wire(config: &ProviderConfig, device: &str) -> Value {
    let mut wire = json!({"name": device, "arn": device});
    if let Some(region) = &config.region {
        wire["region"] = json!(region);
    }
    if let Some(bucket) = &config.s3_bucket {
        wire["s3_bucket"] = json!(bucket);
    }
    if let Some(prefix) = &config.s3_prefix {
        wire["s3_prefix"] = json!(prefix);
    }
    wire
}

fn canonical_to_circuit(value: &Value) -> Result<Circuit> {
    let qasm = value
        .get("qasm")
        .and_then(Value::as_str)
        .ok_or_else(|| RuntimeError::storage("persisted provider circuit has no QASM"))?;
    qrt_core::qasm::parse_qasm_with_limits(qasm, &Limits::default())
}

#[allow(clippy::too_many_arguments)]
fn provider_outcome(
    circuit: &Circuit,
    request: &ExecutionRequest,
    context: &ExecuteContext,
    provider: &str,
    device: &str,
    external_id: &str,
    result: &Value,
    estimated_cost_microusd: u64,
    _state_dir: &Path,
) -> Result<ExecutionOutcome> {
    let shots = match &request.desired {
        DesiredResult::Counts { shots } => *shots,
        _ => {
            return Err(RuntimeError::unsupported(
                "provider execution only supports counts",
            ))
        }
    };
    let counts_value = result
        .get("counts")
        .and_then(|counts| counts.get("counts"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            RuntimeError::backend_unavailable("provider result has no normalized counts")
                .with_detail("provider_code", "RESULT_MALFORMED")
        })?;
    let mut counts = BTreeMap::new();
    for (key, value) in counts_value {
        let count = value.as_u64().ok_or_else(|| {
            RuntimeError::backend_unavailable("provider result count is malformed")
                .with_detail("provider_code", "RESULT_MALFORMED")
        })?;
        counts.insert(key.clone(), count);
    }
    let counts = Counts::new(circuit.clbits, shots, counts)?;
    let transport = result
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("live_sdk");
    let (backend_kind, mode) = if matches!(transport, "intercepted_offline" | "fixture_simulation")
    {
        (BackendKind::Simulator, ExecutionMode::IdealSimulation)
    } else {
        (BackendKind::Hardware, ExecutionMode::Hardware)
    };
    let now = crate::time::now_unix();
    let mut provenance = Provenance::new(
        qrt_core::hash_circuit(circuit),
        format!("provider-{provider}"),
        backend_kind,
        mode,
        unix_to_rfc3339(context.started_unix),
        unix_to_rfc3339(now),
        shots,
    );
    provenance.seed = Some(context.seed);
    provenance.requested_shots = Some(shots);
    provenance.compiler_version = Some(crate::compiler::COMPILER_VERSION.to_string());
    provenance.plan_hash = Some(context.plan_hash.clone());
    provenance.estimated_cost_microusd = if estimated_cost_microusd > 0 {
        Some(estimated_cost_microusd)
    } else {
        None
    };
    provenance.actual_cost_microusd = provider_reported_cost(result);
    provenance.cost_source = Some(if provenance.actual_cost_microusd.is_some() {
        "provider_reported_usage".to_string()
    } else {
        "provider_usage_unknown_until_reconciled".to_string()
    });
    provenance.notes = vec![
        format!("provider={provider}; device={device}; external_id={external_id}"),
        format!("provider_transport={transport}"),
        format!(
            "provider result schema=normalized_counts; bit_order={}",
            qrt_core::BIT_ORDER
        ),
    ];
    if matches!(transport, "intercepted_offline" | "fixture_simulation") {
        provenance.notes.push(
            "offline intercepted SDK transport: labeled simulation, NOT a hardware measurement and NOT a provider charge"
                .to_string(),
        );
    }
    let outcome = ExecutionOutcome {
        result: ExecutionResult::Counts { counts },
        provenance,
    };
    outcome.validate()?;
    Ok(outcome)
}

fn provider_reported_cost(result: &Value) -> Option<u64> {
    let usage = result.get("usage")?;
    if usage.get("status").and_then(Value::as_str) != Some("REPORTED") {
        return None;
    }
    usage
        .get("usage")
        .and_then(|usage| usage.get("billing_microusd"))
        .and_then(Value::as_u64)
}

fn settle_provider_usage(
    store: &Store,
    job_id: &str,
    outcome: &ExecutionOutcome,
    at_unix: u64,
) -> Result<()> {
    if let Some(actual) = outcome.provenance.actual_cost_microusd {
        store.settle_provider_budget(job_id, Some(actual), at_unix, "provider_actual_usage")?;
    } else {
        store.settle_provider_budget(job_id, None, at_unix, "provider_usage_unknown")?;
        store.record_provider_incident(
            job_id,
            "provider_usage_unknown",
            "reserved funds retained until a late usage report is reconciled",
            at_unix,
        )?;
    }
    Ok(())
}

/// Build a registry containing local backends plus provider backends for
/// configured offline fixtures. A missing configuration leaves the local
/// registry untouched. Live authentication never occurs here.
pub fn configured_registry(
    limits: &Limits,
    snapshot_unix: u64,
    explicit_config: Option<&Path>,
) -> Result<RegistryWithProviders> {
    let config_path = resolve_config_path(explicit_config)?;
    let mut registry = crate::backend::Registry::local_v2(limits, snapshot_unix)?;
    let mut provider_count = 0usize;
    if let Some(path) = &config_path {
        let config = ProvidersConfig::load(path)?;
        for provider in config.enabled() {
            if provider.offline_fixture.is_none() {
                continue;
            }
            let backend = ProviderBackend::from_config(provider, path, *limits, snapshot_unix)?;
            registry.register(Arc::new(backend))?;
            provider_count += 1;
        }
        Ok(RegistryWithProviders {
            registry,
            config_path: Some(path.clone()),
            provider_count,
        })
    } else {
        Ok(RegistryWithProviders {
            registry,
            config_path: None,
            provider_count,
        })
    }
}

pub struct RegistryWithProviders {
    pub registry: crate::backend::Registry,
    pub config_path: Option<PathBuf>,
    pub provider_count: usize,
}

/// Resolve the explicit provider admission referenced by an execution request
/// and all runtime-local references needed by the common provider lifecycle.
///
/// Called only at execution time (never from the pure planner). It validates
/// the admission, configuration, live arming, tenant/device allowlists, quote
/// age and positive global budget before any reservation or provider write.
/// Global provider budget from the configured document, if one exists. Used by
/// the local job service so HTTP/SDK queued provider jobs can admit a bounded
/// reservation; the durable store still enforces the global cap atomically.
pub fn configured_provider_budget(explicit_config: Option<&Path>) -> Result<u64> {
    match resolve_config_path(explicit_config)? {
        Some(path) => Ok(ProvidersConfig::load(&path)?.provider_budget_microusd),
        None => Ok(0),
    }
}

pub fn execution_data_for_request(
    request: &ExecutionRequest,
    request_fingerprint: &str,
    store: Option<Arc<Store>>,
    job_id: Option<&str>,
) -> Result<Option<ProviderExecutionData>> {
    if provider_backend_option(request, AUTHORIZATION_BACKEND_OPTION).is_none() {
        return Ok(None);
    }
    let now = crate::time::now_unix();
    let admission = admission::admission_from_request(request, request_fingerprint, now)?
        .ok_or_else(|| {
            RuntimeError::security("provider admission reference disappeared during execution")
                .with_detail("provider_code", "ADMISSION_REQUIRED")
        })?;
    if request.policy.mode == ExecutionModePolicy::Simulation {
        return Err(RuntimeError::security(
            "provider admission cannot be used with simulation mode",
        )
        .with_detail("provider_code", "ADMISSION_SCOPE"));
    }
    if request.policy.mode == ExecutionModePolicy::Hardware
        && admission.scope == ExecutionModePolicy::Simulation
    {
        return Err(RuntimeError::security(
            "provider admission does not permit hardware execution",
        )
        .with_detail("provider_code", "ADMISSION_SCOPE"));
    }
    let config_path = match provider_backend_option(request, CONFIG_BACKEND_OPTION) {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_file() {
                return Err(not_configured_error()
                    .with_detail("provider_code", "NOT_CONFIGURED")
                    .with_detail("path", path.to_string_lossy().to_string()));
            }
            path
        }
        None => resolve_config_path(None)?.ok_or_else(not_configured_error)?,
    };
    let config = ProvidersConfig::load(&config_path)?;
    let provider = config.get(&admission.provider).ok_or_else(|| {
        not_configured_error()
            .with_detail("provider", admission.provider.clone())
            .with_detail("reason", "provider is not present in the configuration")
    })?;
    if !provider.enabled {
        return Err(not_configured_error()
            .with_detail("provider", provider.id.clone())
            .with_detail("reason", "provider is disabled"));
    }
    if !provider.live || !config.allow_live_qpu {
        return Err(RuntimeError::security(
            "provider live access is not configured and armed in providers.json",
        )
        .with_detail("provider_code", "LIVE_REFUSED")
        .with_detail("provider", provider.id.clone()));
    }
    let expected_ref = provider.credential_ref.clone().ok_or_else(|| {
        RuntimeError::security("live provider configuration has no credential reference")
            .with_detail("provider_code", "AUTH_REQUIRED")
    })?;
    if expected_ref != admission.credential_ref {
        return Err(RuntimeError::security(
            "admission credential reference does not match the provider configuration",
        )
        .with_detail("provider_code", "ADMISSION_CREDENTIAL"));
    }
    let fixture = match provider_backend_option(request, FIXTURE_BACKEND_OPTION) {
        Some(path) => PathBuf::from(path),
        None => provider
            .offline_fixture
            .as_ref()
            .map(|path| resolve_relative(&config_path, path))
            .unwrap_or_default(),
    };
    if fixture.as_os_str().is_empty() || !fixture.is_file() {
        return Err(RuntimeError::backend_unavailable(
            "provider execution requires a versioned target/device fixture for capability validation",
        )
        .with_detail("provider_code", "NO_FIXTURE"));
    }
    let device = provider_backend_option(request, DEVICE_BACKEND_OPTION)
        .map(str::to_string)
        .or_else(|| {
            if provider.id == "aws-braket" {
                provider.device_arn.clone()
            } else {
                provider.device.clone()
            }
        })
        .or_else(|| provider.device_arn.clone())
        .or_else(|| provider.device.clone())
        .ok_or_else(|| {
            RuntimeError::security("no provider device was selected for live execution")
                .with_detail("provider_code", "DEVICE_NOT_ALLOWED")
        })?;
    if !admission.allows_device(&device) {
        return Err(RuntimeError::security(
            "selected provider device is not in the admission allowlist",
        )
        .with_detail("provider_code", "DEVICE_NOT_ALLOWED"));
    }
    if !provider.device_allowlist.is_empty()
        && !provider
            .device_allowlist
            .iter()
            .any(|allowed| allowed == &device)
    {
        return Err(RuntimeError::security(
            "selected provider device is not in the provider configuration allowlist",
        )
        .with_detail("provider_code", "DEVICE_NOT_ALLOWED"));
    }
    let tenant = provider_backend_option(request, TENANT_BACKEND_OPTION)
        .map(str::to_string)
        .unwrap_or_else(|| admission.tenant.clone());
    if tenant != admission.tenant {
        return Err(RuntimeError::security(
            "request tenant does not match the provider admission tenant",
        )
        .with_detail("provider_code", "TENANT_MISMATCH"));
    }
    if config.provider_budget_microusd == 0 {
        return Err(RuntimeError::budget(
            "provider spend is disabled; configure a positive provider_budget_microusd and an explicit admission",
        )
        .with_detail("provider_code", "UNBOUNDED_SPEND"));
    }
    let state_dir = provider_backend_option(request, STATE_DIR_BACKEND_OPTION)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".qrt").join("provider-attempts"));
    let quote_age = match provider_backend_option(request, QUOTE_AGE_BACKEND_OPTION) {
        Some(value) => value.parse::<u64>().map_err(|_| {
            RuntimeError::invalid("provider quote age backend option is not an integer")
        })?,
        None => admission
            .max_quote_age_seconds
            .unwrap_or(provider.snapshot_ttl_seconds.max(1)),
    };
    let store = store.ok_or_else(|| {
        RuntimeError::storage(
            "provider execution requires the durable runtime store for budget and attempt records",
        )
    })?;
    let job_id = job_id.ok_or_else(|| {
        RuntimeError::storage(
            "provider execution requires a durable logical job id; use the recorded/HTTP/SDK job path",
        )
    })?;
    Ok(Some(ProviderExecutionData {
        admission,
        config_path,
        state_dir,
        fixture: Some(fixture),
        device,
        tenant,
        budget_cap_microusd: config.provider_budget_microusd,
        store: Some(store),
        job_id: Some(job_id.to_string()),
        request_fingerprint: request_fingerprint.to_string(),
        max_quote_age_seconds: quote_age,
    }))
}

/// Canonical wire form of a circuit for the provider bridge. Exposed for the
/// durable provider attempt/reconcile tests and operator tooling; never used by
/// the pure planner.
pub fn canonical_circuit_for_test(circuit: &Circuit) -> Result<Value> {
    canonical_circuit(circuit)
}

fn canonical_circuit(circuit: &Circuit) -> Result<Value> {
    circuit.validate(&Limits::default())?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "provider bridge requires a fully bound circuit",
        ));
    }
    if circuit.clbits == 0 || !circuit.has_measurements() {
        return Err(RuntimeError::invalid(
            "provider counts require explicit measurements",
        ));
    }
    let qasm = qrt_core::qasm::export_qasm(circuit)?;
    let mut operations = Vec::new();
    let mut measurements = Vec::new();
    let mut measured_qubits = std::collections::BTreeSet::new();
    let mut measured_clbits = std::collections::BTreeSet::new();
    let mut measurement_seen = false;
    for instruction in &circuit.instructions {
        match &instruction.op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                if measurement_seen {
                    return Err(RuntimeError::unsupported(
                        "mid-circuit gates after measurement are unsupported by provider adapters",
                    ));
                }
                let mut operation = json!({
                    "name": gate.name(),
                    "qubits": targets,
                });
                if gate.num_params() == 1 {
                    let angle = params
                        .first()
                        .and_then(qrt_core::Expr::as_const)
                        .ok_or_else(|| {
                            RuntimeError::invalid(
                                "provider bridge requires constant rotation parameters",
                            )
                        })?;
                    operation["angle"] = json!(angle);
                }
                operations.push(operation);
            }
            Op::Measure { qubit, clbit } => {
                measurement_seen = true;
                if !measured_qubits.insert(*qubit) {
                    return Err(RuntimeError::unsupported(
                        "measuring one qubit into multiple classical bits is unsupported",
                    ));
                }
                if !measured_clbits.insert(*clbit) {
                    return Err(RuntimeError::invalid(
                        "duplicate classical bit measurement is invalid",
                    ));
                }
                measurements.push(json!([qubit, clbit]));
            }
            Op::Barrier { .. } => {}
            Op::Reset { .. } => {
                return Err(RuntimeError::unsupported(
                    "reset is not mapped by the v1 provider contract",
                ))
            }
            Op::If { .. } => {
                return Err(RuntimeError::unsupported(
                    "classical conditionals are not mapped by the v1 provider contract",
                ))
            }
        }
    }
    if measured_clbits.len() != circuit.clbits {
        return Err(RuntimeError::unsupported(
            "provider counts require every classical bit to be measured exactly once",
        ));
    }
    Ok(json!({
        "qasm": qasm,
        "num_qubits": circuit.qubits,
        "num_clbits": circuit.clbits,
        "measurements": measurements,
        "operations": operations,
        "bindings": {},
    }))
}

#[derive(Debug, Clone, Default)]
pub struct ProviderRunOptions {
    pub fixture: Option<PathBuf>,
    pub max_cost_microusd: Option<u64>,
    pub allow_unknown_cost: bool,
    pub max_quote_age_seconds: Option<u64>,
}

fn provider_from_config(config_path: &Path, id: &str) -> Result<ProvidersConfig> {
    let config = ProvidersConfig::load(config_path)?;
    if config.get(id).is_none() {
        return Err(not_configured_error().with_detail("provider", id.to_string()));
    }
    Ok(config)
}

fn fixture_for(
    provider: &ProviderConfig,
    config_path: &Path,
    options: &ProviderRunOptions,
) -> Result<PathBuf> {
    let path = options
        .fixture
        .clone()
        .or_else(|| provider.offline_fixture.clone())
        .ok_or_else(|| {
            not_configured_error()
                .with_detail("provider", provider.id.clone())
                .with_detail("reason", "no offline fixture configured")
        })?;
    let resolved = if path.is_absolute() || options.fixture.is_some() {
        path
    } else {
        resolve_relative(config_path, &path)
    };
    if !resolved.is_file() {
        return Err(
            RuntimeError::backend_unavailable("provider offline fixture does not exist")
                .with_detail("provider_code", "NO_FIXTURE"),
        );
    }
    Ok(resolved)
}

fn provider_plan_request(
    provider: &ProviderConfig,
    fixture: &Path,
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    options: &ProviderRunOptions,
    command: &str,
) -> Result<Value> {
    if shots == 0 {
        return Err(RuntimeError::budget("provider shots must be positive"));
    }
    let kind = if provider.id == "ibm-quantum" {
        "ibm-target"
    } else {
        "braket-device"
    };
    let canonical = canonical_circuit(circuit)?;
    let mut cost = json!({
        "max_cost_microusd": options.max_cost_microusd.unwrap_or(0),
        "allow_unknown": options.allow_unknown_cost,
    });
    if let Some(age) = options.max_quote_age_seconds {
        cost["max_quote_age_seconds"] = json!(age);
    }
    Ok(json!({
        "protocol_version": BRIDGE_PROTOCOL_VERSION,
        "request_id": next_request_id(),
        "command": command,
        "provider": provider.id,
        "fixture": {"path": fixture.to_string_lossy(), "kind": kind},
        "circuit": canonical,
        "shots": shots,
        "seed": seed,
        "timeout_seconds": 600,
        "cost": cost,
        "credential": provider.credential_env().map(|name| json!({"env_var": name})),
    }))
}

pub fn plan_provider(
    config_path: &Path,
    provider_id: &str,
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    options: &ProviderRunOptions,
) -> Result<Value> {
    let config = provider_from_config(config_path, provider_id)?;
    let provider = config
        .get(provider_id)
        .ok_or_else(|| not_configured_error().with_detail("provider", provider_id.to_string()))?;
    if !provider.enabled {
        return Err(not_configured_error()
            .with_detail("provider", provider_id.to_string())
            .with_detail("reason", "provider is disabled"));
    }
    let fixture = fixture_for(provider, config_path, options)?;
    let request = provider_plan_request(provider, &fixture, circuit, shots, seed, options, "plan")?;
    invoke_bridge(request, 600)
}

pub struct ProviderOfflineRun {
    pub provider: String,
    pub device: String,
    pub device_kind: String,
    pub data: Value,
    pub outcome: ExecutionOutcome,
}

fn parse_counts(data: &Value, circuit: &Circuit, shots: u64) -> Result<Counts> {
    let counts_value = data
        .get("counts")
        .and_then(|counts| counts.get("counts"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            RuntimeError::backend_unavailable("provider bridge returned no normalized counts")
        })?;
    let mut map = BTreeMap::new();
    for (key, value) in counts_value {
        let count = value.as_u64().ok_or_else(|| {
            RuntimeError::backend_unavailable("provider bridge returned a malformed count")
        })?;
        map.insert(key.clone(), count);
    }
    Counts::new(circuit.clbits, shots, map)
}

pub fn run_offline_provider(
    config_path: &Path,
    provider_id: &str,
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    options: &ProviderRunOptions,
) -> Result<ProviderOfflineRun> {
    let config = provider_from_config(config_path, provider_id)?;
    let provider = config
        .get(provider_id)
        .ok_or_else(|| not_configured_error().with_detail("provider", provider_id.to_string()))?;
    if !provider.enabled {
        return Err(not_configured_error()
            .with_detail("provider", provider_id.to_string())
            .with_detail("reason", "provider is disabled"));
    }
    let fixture = fixture_for(provider, config_path, options)?;
    let request = provider_plan_request(
        provider,
        &fixture,
        circuit,
        shots,
        seed,
        options,
        "run-offline",
    )?;
    let data = invoke_bridge(request, 600)?;
    if data.get("execution").and_then(Value::as_str)
        != Some("offline_fixture_simulation_not_hardware")
    {
        return Err(RuntimeError::internal(
            "provider offline run did not label its simulated provenance",
        ));
    }
    let counts = parse_counts(&data, circuit, shots)?;
    let now = crate::time::now_unix();
    let device = data
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or(provider_id)
        .to_string();
    let device_kind = data
        .get("device_kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let mut provenance = Provenance::new(
        qrt_core::hash_circuit(circuit),
        format!("provider-{provider_id}-offline"),
        BackendKind::Simulator,
        ExecutionMode::IdealSimulation,
        unix_to_rfc3339(now),
        unix_to_rfc3339(now),
        shots,
    );
    provenance.seed = Some(seed);
    provenance.requested_shots = Some(shots);
    provenance.compiler_version = Some(crate::compiler::COMPILER_VERSION.to_string());
    provenance.estimated_cost_microusd = None;
    provenance.actual_cost_microusd = Some(0);
    provenance.cost_source =
        Some("offline_provider_fixture_simulation_no_provider_charge".to_string());
    provenance.notes = vec![
        format!("provider={provider_id}; device={device}; device_kind={device_kind}"),
        "offline fixture simulation; NOT a hardware measurement and NOT a provider charge"
            .to_string(),
        "generic planner dispatch never uses this path".to_string(),
    ];
    let outcome = ExecutionOutcome {
        result: ExecutionResult::Counts { counts },
        provenance,
    };
    outcome.validate()?;
    Ok(ProviderOfflineRun {
        provider: provider_id.to_string(),
        device,
        device_kind,
        data,
        outcome,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAuthorization {
    pub owner: String,
    pub credential_env: String,
    pub device_allowlist: Vec<String>,
    pub max_cost_microusd: u64,
    pub allow_live: bool,
    pub expires_unix: u64,
}

impl ProviderAuthorization {
    pub fn load(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path)
            .map_err(|_| RuntimeError::security("authorization document is missing"))?;
        if metadata.len() > 256 * 1024 {
            return Err(RuntimeError::budget(
                "authorization document exceeds the size limit",
            ));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|_| RuntimeError::security("authorization document is unreadable"))?;
        let authorization: Self = serde_json::from_str(&text).map_err(|_| {
            RuntimeError::security("authorization document is malformed or contains unknown fields")
        })?;
        authorization.validate()?;
        Ok(authorization)
    }

    pub fn validate(&self) -> Result<()> {
        if self.owner.is_empty() || self.owner.len() > 128 {
            return Err(RuntimeError::security("authorization owner is invalid"));
        }
        if self.credential_env.is_empty()
            || self.credential_env.len() > 64
            || !self
                .credential_env
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(RuntimeError::security(
                "authorization credential reference is invalid",
            ));
        }
        if !self.allow_live {
            return Err(RuntimeError::security(
                "authorization does not allow live access",
            ));
        }
        if self.device_allowlist.is_empty() || self.device_allowlist.len() > 64 {
            return Err(RuntimeError::security(
                "authorization device allowlist is invalid",
            ));
        }
        if self.max_cost_microusd == 0 {
            return Err(RuntimeError::budget(
                "authorization cost ceiling must be positive",
            ));
        }
        if self.expires_unix <= crate::time::now_unix() {
            return Err(RuntimeError::security("authorization document has expired"));
        }
        Ok(())
    }

    fn to_wire(&self, extra_s3: Option<(&str, &str)>) -> Value {
        let mut value = json!({
            "armed": true,
            "owner": self.owner,
            "allow_live": true,
            "device_allowlist": self.device_allowlist,
            "max_cost_microusd": self.max_cost_microusd,
        });
        if let Some((bucket, prefix)) = extra_s3 {
            value["s3_bucket"] = json!(bucket);
            value["s3_prefix"] = json!(prefix);
        }
        value
    }
}

#[allow(clippy::too_many_arguments)]
pub fn submit_provider(
    config_path: &Path,
    provider_id: &str,
    circuit: &Circuit,
    shots: u64,
    seed: u64,
    fixture: Option<&Path>,
    device: Option<&str>,
    authorization: &ProviderAuthorization,
    state_dir: &Path,
) -> Result<Value> {
    authorization.validate()?;
    let config = provider_from_config(config_path, provider_id)?;
    let provider = config
        .get(provider_id)
        .ok_or_else(|| not_configured_error().with_detail("provider", provider_id.to_string()))?;
    if !provider.enabled || !provider.live {
        return Err(not_configured_error()
            .with_detail("provider", provider_id.to_string())
            .with_detail("reason", "live provider access is not configured"));
    }
    if provider.credential_ref.as_deref() != Some(&format!("env:{}", authorization.credential_env))
    {
        return Err(RuntimeError::security(
            "authorization credential reference does not match provider configuration",
        ));
    }
    let options = ProviderRunOptions {
        fixture: fixture.map(Path::to_path_buf),
        max_cost_microusd: Some(authorization.max_cost_microusd),
        allow_unknown_cost: false,
        max_quote_age_seconds: None,
    };
    let fixture_path = fixture_for(provider, config_path, &options)?;
    let device_id = device
        .map(str::to_string)
        .or_else(|| provider.device.clone())
        .or_else(|| provider.device_arn.clone())
        .ok_or_else(|| {
            RuntimeError::security("no provider device was selected for live submission")
        })?;
    if !authorization
        .device_allowlist
        .iter()
        .any(|allowed| allowed == &device_id)
    {
        return Err(RuntimeError::security(
            "selected provider device is not in the authorization allowlist",
        ));
    }
    let kind = if provider_id == "ibm-quantum" {
        "ibm-target"
    } else {
        "braket-device"
    };
    let canonical = canonical_circuit(circuit)?;
    let mut device_wire = json!({"name": device_id, "arn": device_id});
    if let Some(region) = &provider.region {
        device_wire["region"] = json!(region);
    }
    if let Some(bucket) = &provider.s3_bucket {
        device_wire["s3_bucket"] = json!(bucket);
    }
    if let Some(prefix) = &provider.s3_prefix {
        device_wire["s3_prefix"] = json!(prefix);
    }
    let request_id = next_request_id();
    let attempt_id = format!(
        "att-{}",
        request_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
    );
    let request = json!({
        "protocol_version": BRIDGE_PROTOCOL_VERSION,
        "request_id": request_id,
        "command": "submit",
        "provider": provider_id,
        "fixture": {"path": fixture_path.to_string_lossy(), "kind": kind},
        "circuit": canonical,
        "shots": shots,
        "seed": seed,
        "timeout_seconds": 900,
        "authorization": authorization.to_wire(
            provider.s3_bucket.as_deref().zip(provider.s3_prefix.as_deref())
        ),
        "cost": {"max_cost_microusd": authorization.max_cost_microusd, "allow_unknown": false},
        "credential": {"env_var": authorization.credential_env},
        "device": device_wire,
        "state_dir": state_dir.to_string_lossy(),
        "attempt": {"attempt_id": attempt_id},
        "provider_options": {
            "channel": provider.channel.clone(),
            "instance": provider.instance.clone(),
        },
    });
    invoke_bridge(request, 900)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .to_path_buf()
    }

    fn ibm_fixture() -> PathBuf {
        repository_root().join("tests/providers/fixtures/ibm_target_5q.json")
    }

    fn braket_fixture() -> PathBuf {
        repository_root().join("tests/providers/fixtures/braket_qpu_device.json")
    }

    fn bridge_available() -> bool {
        if bridge_script().is_none() {
            return false;
        }
        // These are optional integration tests. The bridge itself is stdlib-only,
        // but offline IBM/Braket execution needs the pinned SDKs. Skip when the
        // selected interpreter cannot import both; the dedicated tools test job
        // exercises the full pinned environment.
        Command::new(bridge_python())
            .args([
                "-c",
                "import importlib.util,sys;sys.exit(0 if importlib.util.find_spec('qiskit') and importlib.util.find_spec('braket') else 1)",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn bell() -> Circuit {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        circuit
    }

    #[test]
    fn credential_references_store_names_only() {
        assert!(validate_credential_reference("env:QRT_IBM_TOKEN").is_ok());
        assert!(validate_credential_reference("QRT_IBM_TOKEN").is_err());
        assert!(validate_credential_reference("env:token=secret").is_err());
        assert!(validate_credential_reference("env:9TOKEN").is_err());
        assert!(validate_credential_reference("env:A B").is_err());
    }

    #[test]
    fn provider_config_rejects_secret_fields_and_unknown_schema() {
        let temp = std::env::temp_dir().join(format!(
            "qrt-provider-config-{}-{}",
            std::process::id(),
            next_request_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let path = temp.join("providers.json");
        std::fs::write(
            &path,
            r#"{"schema_version":1,"providers":[{"id":"ibm-quantum","enabled":true,"token":"secret-value"}]}"#,
        )
        .unwrap();
        assert!(ProvidersConfig::load(&path).is_err());
        std::fs::write(&path, r#"{"schema_version":99,"providers":[]}"#).unwrap();
        assert!(ProvidersConfig::load(&path).is_err());
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn missing_configuration_is_typed_not_configured() {
        let missing = std::env::temp_dir().join("qrt-definitely-missing-providers.json");
        let error = ProvidersConfig::load(&missing).unwrap_err();
        assert_eq!(error.kind, ErrorKind::BackendUnavailable);
        assert_eq!(
            error.details.get("provider_code").map(String::as_str),
            Some("NOT_CONFIGURED")
        );
        let error = resolve_config_path(Some(&missing)).unwrap_err();
        assert_eq!(
            error.details.get("provider_code").map(String::as_str),
            Some("NOT_CONFIGURED")
        );
    }

    #[test]
    fn canonical_circuit_rejects_unsupported_features() {
        let mut circuit = bell();
        circuit.reset(0).unwrap();
        assert!(canonical_circuit(&circuit).is_err());
        let mut unbound = Circuit::new(1, 1);
        unbound.declare_parameter("theta").unwrap();
        unbound
            .add_rotation(Gate::Ry, 0, qrt_core::Expr::param("theta").unwrap())
            .unwrap();
        unbound.measure(0, 0).unwrap();
        assert!(canonical_circuit(&unbound).is_err());
    }

    #[test]
    fn canonical_circuit_serializes_exact_measurement_mapping() {
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure(1, 0).unwrap();
        circuit.measure(0, 1).unwrap();
        let value = canonical_circuit(&circuit).unwrap();
        assert_eq!(value["measurements"], json!([[1, 0], [0, 1]]));
        assert_eq!(value["operations"][1]["name"], json!("cx"));
    }

    #[test]
    fn hostile_bridge_payloads_are_rejected() {
        assert!(validate_bridge_data(&json!({"ok": ["nested", 1, true]})).is_ok());
        assert!(validate_bridge_data(&json!({"token": "leak"})).is_err());
        assert!(validate_bridge_data(&json!({"client_token": "allowed-session-token"})).is_ok());
        let mut deep = json!(1);
        for _ in 0..20 {
            deep = json!({"x": deep});
        }
        assert!(validate_bridge_data(&deep).is_err());
        assert!(validate_bridge_data(&json!({"huge": "x".repeat(4 * 1024 * 1024 + 1)})).is_err());
    }

    #[test]
    fn provider_statuses_are_typed_without_configuration() {
        let missing = std::env::temp_dir().join("qrt-definitely-missing-providers.json");
        let error = provider_statuses(Some(&missing)).unwrap_err();
        assert_eq!(
            error.details.get("provider_code").map(String::as_str),
            Some("NOT_CONFIGURED")
        );
    }

    #[test]
    fn provider_offline_plan_and_run_when_bridge_is_available() {
        if !bridge_available() {
            return;
        }
        let temp = std::env::temp_dir().join(format!(
            "qrt-provider-run-{}-{}",
            std::process::id(),
            next_request_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let config_path = temp.join("providers.json");
        let config = json!({
            "schema_version": 1,
            "providers": [{
                "id": "ibm-quantum",
                "enabled": true,
                "offline_fixture": ibm_fixture().to_string_lossy(),
            }]
        });
        std::fs::write(&config_path, config.to_string()).unwrap();
        let options = ProviderRunOptions {
            fixture: Some(ibm_fixture()),
            max_cost_microusd: Some(0),
            allow_unknown_cost: true,
            max_quote_age_seconds: None,
        };
        let plan = plan_provider(&config_path, "ibm-quantum", &bell(), 50, 9, &options).unwrap();
        assert_eq!(plan["execution"], json!("dry_run_no_auth_no_network"));
        assert_eq!(plan["cost"]["status"], json!("UNKNOWN"));
        let run =
            run_offline_provider(&config_path, "ibm-quantum", &bell(), 50, 9, &options).unwrap();
        assert_eq!(run.outcome.provenance.mode, ExecutionMode::IdealSimulation);
        assert!(!run.outcome.provenance.mock);
        assert!(run.device_kind == "qpu");
        match &run.outcome.result {
            ExecutionResult::Counts { counts } => {
                assert_eq!(counts.shots, 50);
                assert!(counts.counts.keys().all(|key| key == "00" || key == "11"));
            }
            _ => panic!("expected counts"),
        }
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn provider_offline_run_for_braket_when_bridge_is_available() {
        if !bridge_available() {
            return;
        }
        let temp = std::env::temp_dir().join(format!(
            "qrt-provider-braket-{}-{}",
            std::process::id(),
            next_request_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let config_path = temp.join("providers.json");
        std::fs::write(
            &config_path,
            json!({
                "schema_version": 1,
                "providers": [{
                    "id": "aws-braket",
                    "enabled": true,
                    "offline_fixture": braket_fixture().to_string_lossy(),
                    "region": "us-east-1",
                    "device_arn": "arn:aws:braket:us-east-1::device/qpu/fixture/offline"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let options = ProviderRunOptions {
            fixture: Some(braket_fixture()),
            max_cost_microusd: Some(0),
            allow_unknown_cost: true,
            max_quote_age_seconds: None,
        };
        let run =
            run_offline_provider(&config_path, "aws-braket", &bell(), 40, 3, &options).unwrap();
        assert_eq!(run.device_kind, "qpu");
        assert_eq!(
            run.data["execution"],
            json!("offline_fixture_simulation_not_hardware")
        );
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn configured_registry_registers_provider_backend_only_with_fixture() {
        if !bridge_available() {
            return;
        }
        let temp = std::env::temp_dir().join(format!(
            "qrt-provider-registry-{}-{}",
            std::process::id(),
            next_request_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let config_path = temp.join("providers.json");
        std::fs::write(
            &config_path,
            json!({
                "schema_version": 1,
                "providers": [{
                    "id": "ibm-quantum",
                    "enabled": true,
                    "offline_fixture": ibm_fixture().to_string_lossy(),
                }]
            })
            .to_string(),
        )
        .unwrap();
        let limits = Limits::default();
        let with =
            configured_registry(&limits, crate::time::now_unix(), Some(&config_path)).unwrap();
        assert_eq!(with.provider_count, 1);
        let backend = with.registry.get("provider-ibm-quantum").unwrap();
        assert_eq!(backend.capabilities().kind, BackendKind::Hardware);
        assert_eq!(backend.capabilities().connectivity, Connectivity::Line);
        let request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let mut request = request;
        request.policy.mode = ExecutionModePolicy::Hardware;
        assert!(backend.supports(&bell(), &request, &limits).is_ok());
        let context = ExecuteContext::new(1, "attempt-provider", "plan-provider");
        let error = backend.execute(&bell(), &request, &context).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert_eq!(
            error.details.get("provider_code").map(String::as_str),
            Some("PROVIDER_REQUIRES_EXPLICIT_PATH")
        );
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn provider_authorization_requires_live_consent_and_cost_ceiling() {
        let expired = ProviderAuthorization {
            owner: "owner".to_string(),
            credential_env: "QRT_TEST_TOKEN".to_string(),
            device_allowlist: vec!["device".to_string()],
            max_cost_microusd: 100,
            allow_live: false,
            expires_unix: crate::time::now_unix() + 100,
        };
        assert!(expired.validate().is_err());
        let valid = ProviderAuthorization {
            allow_live: true,
            ..expired
        };
        assert!(valid.validate().is_ok());
        let free = ProviderAuthorization {
            max_cost_microusd: 0,
            ..valid
        };
        assert!(free.validate().is_err());
    }
}
