//! Typed provider execution authorization/admission and durable provider
//! attempt records.
//!
//! Authorization is deliberately separate from planning. A plan may *reference*
//! a versioned admission document (a local path in `backend_options`), but no
//! credential value, network call, reservation or provider job is created until
//! the common runtime revalidates the admission at execution time. Only
//! `env:NAME` credential references are accepted; values never cross this
//! boundary.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use qrt_core::{ExecutionOutcome, Result, RuntimeError};

use crate::request::{ExecutionModePolicy, ExecutionRequest};
use crate::store::Store;

pub const ADMISSION_SCHEMA_VERSION: u32 = 1;
pub const PROVIDER_ATTEMPT_SCHEMA_VERSION: u32 = 1;
pub const MAX_ADMISSION_BYTES: u64 = 256 * 1024;
pub const AUTHORIZATION_BACKEND_OPTION: &str = "provider_authorization";
pub const CONFIG_BACKEND_OPTION: &str = "provider_config";
pub const FIXTURE_BACKEND_OPTION: &str = "provider_fixture";
pub const STATE_DIR_BACKEND_OPTION: &str = "provider_state_dir";
pub const DEVICE_BACKEND_OPTION: &str = "provider_device";
pub const TENANT_BACKEND_OPTION: &str = "provider_tenant";
pub const QUOTE_AGE_BACKEND_OPTION: &str = "provider_quote_max_age_seconds";

fn security(message: impl Into<String>) -> RuntimeError {
    RuntimeError::security(message).with_detail("provider_code", "ADMISSION_REQUIRED")
}

fn safe_token(text: &str, max_len: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_len
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

fn safe_device(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && !text.chars().any(char::is_whitespace)
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '+'))
}

pub fn validate_credential_reference(reference: &str) -> Result<()> {
    let name = reference.strip_prefix("env:").ok_or_else(|| {
        RuntimeError::invalid("credential references must use the 'env:NAME' form")
    })?;
    if name.is_empty()
        || name.len() > 64
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        || name
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(true)
    {
        return Err(RuntimeError::invalid(
            "credential reference is not a safe environment variable name",
        ));
    }
    Ok(())
}

/// One typed authorization/admission object. Bound to a tenant, provider,
/// device allowlist, execution scope, explicit consent, a positive integer
/// micro-USD ceiling, a currency, an expiry and the permitted retry/failover
/// flags. It stores secret references only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAdmission {
    pub schema_version: u32,
    pub admission_id: String,
    pub tenant: String,
    pub provider: String,
    pub device_allowlist: Vec<String>,
    pub scope: ExecutionModePolicy,
    pub consent: bool,
    pub max_cost_microusd: u64,
    pub currency: String,
    pub expires_unix: u64,
    pub credential_ref: String,
    #[serde(default)]
    pub allow_retry: bool,
    #[serde(default)]
    pub allow_failover: bool,
    #[serde(default)]
    pub bound_request_fingerprint: Option<String>,
    #[serde(default)]
    pub max_quote_age_seconds: Option<u64>,
}

impl ProviderAdmission {
    pub fn load(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path)
            .map_err(|_| security("provider admission document is missing"))?;
        if metadata.len() > MAX_ADMISSION_BYTES {
            return Err(RuntimeError::budget(
                "provider admission document exceeds the size limit",
            ));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|_| security("provider admission document is unreadable"))?;
        let admission: Self = serde_json::from_str(&text).map_err(|_| {
            security("provider admission document is malformed or contains unknown fields")
        })?;
        admission.validate(crate::time::now_unix())?;
        Ok(admission)
    }

    pub fn validate(&self, now_unix: u64) -> Result<()> {
        if self.schema_version != ADMISSION_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported provider admission schema version",
            ));
        }
        if !safe_token(&self.admission_id, 128) {
            return Err(security("provider admission id is invalid"));
        }
        if !safe_token(&self.tenant, 128) {
            return Err(security("provider admission tenant is invalid"));
        }
        if !crate::providers::PROVIDER_IDS.contains(&self.provider.as_str()) {
            return Err(security("provider admission names an unknown provider"));
        }
        if self.device_allowlist.is_empty() || self.device_allowlist.len() > 64 {
            return Err(security("provider admission device allowlist is invalid"));
        }
        for device in &self.device_allowlist {
            if !safe_device(device) {
                return Err(security(
                    "provider admission device allowlist contains an invalid entry",
                ));
            }
        }
        if self.scope == ExecutionModePolicy::Simulation {
            return Err(security(
                "provider admission scope must allow hardware execution",
            ));
        }
        if !self.consent {
            return Err(security(
                "provider admission requires explicit user consent/arming",
            ));
        }
        if self.max_cost_microusd == 0 {
            return Err(RuntimeError::budget(
                "provider admission cost ceiling must be positive; unbounded spend is rejected",
            )
            .with_detail("provider_code", "UNBOUNDED_SPEND"));
        }
        if self.currency != "USD" {
            return Err(security("provider admission currency must be USD"));
        }
        if self.expires_unix <= now_unix {
            return Err(security("provider admission document has expired"));
        }
        validate_credential_reference(&self.credential_ref)?;
        if let Some(fingerprint) = &self.bound_request_fingerprint {
            if fingerprint.len() != 64 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(security(
                    "provider admission request binding must be a 64-character hex digest",
                ));
            }
        }
        if let Some(age) = self.max_quote_age_seconds {
            if age == 0 || age > 31_536_000 {
                return Err(security(
                    "provider admission quote age is outside a safe range",
                ));
            }
        }
        Ok(())
    }

    pub fn allows_device(&self, device: &str) -> bool {
        self.device_allowlist
            .iter()
            .any(|allowed| allowed == device)
    }

    pub fn permits_retry(&self) -> bool {
        self.allow_retry
    }

    pub fn permits_failover(&self) -> bool {
        self.allow_failover
    }
}

/// Load and validate the admission referenced by an execution request. A plan
/// can carry only the path; this function is called at execution time. The path
/// itself is part of the request fingerprint, so a plan cannot be repointed.
pub fn admission_from_request(
    request: &ExecutionRequest,
    request_fingerprint: &str,
    now_unix: u64,
) -> Result<Option<ProviderAdmission>> {
    let path = match request.backend_options.get(AUTHORIZATION_BACKEND_OPTION) {
        Some(path) => path,
        None => return Ok(None),
    };
    if path.is_empty() || path.len() > 1024 || path.contains('\0') {
        return Err(security("provider admission path is invalid"));
    }
    let admission = ProviderAdmission::load(Path::new(path))?;
    admission.validate(now_unix)?;
    if let Some(bound) = &admission.bound_request_fingerprint {
        if bound != request_fingerprint {
            return Err(security(
                "provider admission is bound to a different request/plan fingerprint",
            )
            .with_detail("provider_code", "ADMISSION_BINDING_MISMATCH"));
        }
    }
    if request.policy.max_provider_cost_microusd.unwrap_or(0) > admission.max_cost_microusd {
        return Err(RuntimeError::budget(
            "request provider cost cap exceeds the admission ceiling",
        )
        .with_detail("provider_code", "COST_CEILING"));
    }
    if request.policy.max_provider_cost_microusd.unwrap_or(0) == 0 {
        return Err(RuntimeError::budget(
            "provider execution requires a positive request cost cap",
        )
        .with_detail("provider_code", "UNBOUNDED_SPEND"));
    }
    Ok(Some(admission))
}

/// Resolved admission plus runtime-local references needed by the generic
/// provider backend. Contains no credential values.
#[derive(Clone)]
pub struct ProviderExecutionData {
    pub admission: ProviderAdmission,
    pub config_path: PathBuf,
    pub state_dir: PathBuf,
    pub fixture: Option<PathBuf>,
    pub device: String,
    pub tenant: String,
    pub budget_cap_microusd: u64,
    pub store: Option<Arc<Store>>,
    pub job_id: Option<String>,
    pub request_fingerprint: String,
    pub max_quote_age_seconds: u64,
}

impl std::fmt::Debug for ProviderExecutionData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderExecutionData")
            .field("admission_id", &self.admission.admission_id)
            .field("provider", &self.admission.provider)
            .field("tenant", &self.tenant)
            .field("device", &self.device)
            .field("job_id", &self.job_id)
            .finish_non_exhaustive()
    }
}

/// Persisted, secret-free provider attempt context used by the common
/// reconcile path after restart. The canonical bridge circuit and addressing
/// metadata are retained so a late result can be decoded without resubmission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAttemptRecord {
    pub schema_version: u32,
    pub job_id: String,
    pub attempt_id: String,
    pub provider: String,
    pub device: String,
    pub config_path: String,
    pub fixture_path: String,
    pub state_dir: String,
    pub credential_env: String,
    pub shots: u64,
    pub seed: u64,
    pub request_fingerprint: String,
    pub plan_hash: String,
    pub canonical_circuit: Value,
    pub external_id: Option<String>,
    pub transport: String,
}

impl ProviderAttemptRecord {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != PROVIDER_ATTEMPT_SCHEMA_VERSION {
            return Err(RuntimeError::storage(
                "unsupported provider attempt schema version",
            ));
        }
        if self.job_id.is_empty() || self.attempt_id.is_empty() {
            return Err(RuntimeError::storage(
                "provider attempt record is missing its logical identity",
            ));
        }
        if !crate::providers::PROVIDER_IDS.contains(&self.provider.as_str()) {
            return Err(RuntimeError::storage(
                "provider attempt record names an unknown provider",
            ));
        }
        if self.shots == 0 {
            return Err(RuntimeError::storage(
                "provider attempt record has no shot count",
            ));
        }
        if let Some(external) = &self.external_id {
            if external.is_empty() || external.len() > 512 {
                return Err(RuntimeError::storage(
                    "provider attempt external handle is malformed",
                ));
            }
        }
        Ok(())
    }
}

/// Context passed to the common reconcile path. A local backend may ignore it.
pub struct ReconcileContext {
    pub store: Option<Arc<Store>>,
    pub provider_attempt: Option<ProviderAttemptRecord>,
    pub budget_cap_microusd: u64,
}

impl ReconcileContext {
    pub fn empty() -> Self {
        Self {
            store: None,
            provider_attempt: None,
            budget_cap_microusd: 0,
        }
    }
}

pub const PROVIDER_RECONCILE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderReconcileReport {
    pub schema_version: u32,
    pub job_id: Option<String>,
    pub provider: Option<String>,
    pub attempt_id: Option<String>,
    pub external_id: Option<String>,
    pub status: String,
    pub terminal: bool,
    pub late_result: bool,
    pub unresolved: bool,
    pub outcome: Option<ExecutionOutcome>,
    pub usage: Option<Value>,
    pub budget_reserved_microusd: Option<u64>,
    pub notes: Vec<String>,
}

impl ProviderReconcileReport {
    pub fn new(status: impl Into<String>) -> Self {
        Self {
            schema_version: PROVIDER_RECONCILE_SCHEMA_VERSION,
            job_id: None,
            provider: None,
            attempt_id: None,
            external_id: None,
            status: status.into(),
            terminal: false,
            late_result: false,
            unresolved: false,
            outcome: None,
            usage: None,
            budget_reserved_microusd: None,
            notes: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{DesiredResult, ExecutionRequest};

    fn admission() -> ProviderAdmission {
        ProviderAdmission {
            schema_version: ADMISSION_SCHEMA_VERSION,
            admission_id: "adm-test-1".to_string(),
            tenant: "tenant-a".to_string(),
            provider: "ibm-quantum".to_string(),
            device_allowlist: vec!["offline-ibm-5q-line-fixture".to_string()],
            scope: ExecutionModePolicy::Hardware,
            consent: true,
            max_cost_microusd: 1000,
            currency: "USD".to_string(),
            expires_unix: crate::time::now_unix() + 600,
            credential_ref: "env:QRT_TEST_IBM_TOKEN".to_string(),
            allow_retry: false,
            allow_failover: false,
            bound_request_fingerprint: None,
            max_quote_age_seconds: Some(3600),
        }
    }

    #[test]
    fn admission_requires_consent_ceiling_currency_and_expiry() {
        let baseline = admission();
        baseline.validate(crate::time::now_unix()).unwrap();
        let mut no_consent = baseline.clone();
        no_consent.consent = false;
        assert!(no_consent.validate(crate::time::now_unix()).is_err());
        let mut zero = baseline.clone();
        zero.max_cost_microusd = 0;
        let error = zero.validate(crate::time::now_unix()).unwrap_err();
        assert_eq!(
            error.details.get("provider_code").map(String::as_str),
            Some("UNBOUNDED_SPEND")
        );
        let mut eur = baseline.clone();
        eur.currency = "EUR".to_string();
        assert!(eur.validate(crate::time::now_unix()).is_err());
        let mut expired = baseline.clone();
        expired.expires_unix = crate::time::now_unix();
        assert!(expired.validate(crate::time::now_unix()).is_err());
        let mut secret = baseline.clone();
        secret.credential_ref = "token-value".to_string();
        assert!(secret.validate(crate::time::now_unix()).is_err());
    }

    #[test]
    fn admission_binds_to_request_fingerprint_and_positive_cap() {
        let temp = std::env::temp_dir().join(format!(
            "qrt-admission-{}-{}",
            std::process::id(),
            crate::time::now_unix()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let path = temp.join("admission.json");
        let mut document = admission();
        document.bound_request_fingerprint = Some("a".repeat(64));
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        request.policy.max_provider_cost_microusd = Some(100);
        request.backend_options.insert(
            AUTHORIZATION_BACKEND_OPTION.to_string(),
            path.to_string_lossy().to_string(),
        );
        let mismatch = admission_from_request(&request, &"b".repeat(64), crate::time::now_unix());
        assert!(mismatch.is_err());
        let matched = admission_from_request(&request, &"a".repeat(64), crate::time::now_unix())
            .unwrap()
            .unwrap();
        assert_eq!(matched.tenant, "tenant-a");
        request.policy.max_provider_cost_microusd = Some(0);
        let free = admission_from_request(&request, &"a".repeat(64), crate::time::now_unix());
        assert!(free.is_err());
        let _ = std::fs::remove_dir_all(temp);
    }
}
