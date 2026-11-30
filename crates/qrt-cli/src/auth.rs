//! Multi-user HTTP authentication, replay protection and tenant ownership.
//!
//! Authentication uses opaque bearer tokens and SHA-256 digests with a
//! constant-time comparison. No custom cipher, password scheme or hand-written
//! MAC is used; TLS (Rustls) protects transport credentials. The config file is
//! re-read atomically when its modification time changes, which is the supported
//! token-rotation mechanism. Config files contain only digests, never token
//! values, and are never logged.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use qrt_core::{Result, RuntimeError};

pub const AUTH_SCHEMA_VERSION: u32 = 1;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_TOKENS: usize = 256;
const MAX_TENANTS: usize = 128;
const MAX_OWNERSHIP_ENTRIES: usize = 100_000;

fn default_replay_window() -> u64 {
    300
}
fn default_nonce_capacity() -> usize {
    16_384
}
fn default_jobs_per_minute() -> u64 {
    60
}
fn default_concurrent_jobs() -> u64 {
    4
}
fn default_shots() -> u64 {
    100_000
}
fn default_memory() -> u64 {
    256 * 1024 * 1024
}
fn default_body() -> u64 {
    1024 * 1024
}
fn default_queue() -> u64 {
    16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Admin,
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quota {
    #[serde(default = "default_jobs_per_minute")]
    pub max_jobs_per_minute: u64,
    #[serde(default = "default_concurrent_jobs")]
    pub max_concurrent_jobs: u64,
    #[serde(default = "default_shots")]
    pub max_shots: u64,
    #[serde(default = "default_memory")]
    pub max_memory_bytes: u64,
    #[serde(default = "default_body")]
    pub max_body_bytes: u64,
    #[serde(default = "default_queue")]
    pub max_queued_jobs: u64,
}

impl Default for Quota {
    fn default() -> Self {
        Self {
            max_jobs_per_minute: default_jobs_per_minute(),
            max_concurrent_jobs: default_concurrent_jobs(),
            max_shots: default_shots(),
            max_memory_bytes: default_memory(),
            max_body_bytes: default_body(),
            max_queued_jobs: default_queue(),
        }
    }
}

impl Quota {
    fn validate(&self, label: &str) -> Result<()> {
        if self.max_jobs_per_minute == 0 || self.max_jobs_per_minute > 1_000_000 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_jobs_per_minute is outside a safe range"
            )));
        }
        if self.max_concurrent_jobs == 0 || self.max_concurrent_jobs > 100_000 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_concurrent_jobs is outside a safe range"
            )));
        }
        if self.max_queued_jobs == 0 || self.max_queued_jobs > 1_000_000 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_queued_jobs is outside a safe range"
            )));
        }
        if self.max_shots == 0 || self.max_shots > 1_000_000_000 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_shots is outside a safe range"
            )));
        }
        if self.max_memory_bytes == 0 || self.max_memory_bytes > 64 * 1024 * 1024 * 1024 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_memory_bytes is outside a safe range"
            )));
        }
        if self.max_body_bytes == 0 || self.max_body_bytes > 16 * 1024 * 1024 {
            return Err(RuntimeError::invalid(format!(
                "quota {label}.max_body_bytes is outside a safe range"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantConfig {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub quota: Option<Quota>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenConfig {
    pub id: String,
    pub tenant: String,
    pub role: Role,
    pub token_sha256: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub not_before_unix: Option<u64>,
    #[serde(default)]
    pub not_after_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    pub schema_version: u32,
    #[serde(default = "default_replay_window")]
    pub replay_window_seconds: u64,
    #[serde(default = "default_nonce_capacity")]
    pub nonce_cache_capacity: usize,
    #[serde(default)]
    pub defaults: Quota,
    #[serde(default)]
    pub tenants: Vec<TenantConfig>,
    pub tokens: Vec<TokenConfig>,
}

#[derive(Debug, Clone)]
struct CompiledToken {
    tenant: String,
    role: Role,
    digest: [u8; 32],
    enabled: bool,
    not_before_unix: Option<u64>,
    not_after_unix: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub tenant: String,
    pub role: Role,
    pub quota: Quota,
}

struct Loaded {
    config: AuthConfig,
    tokens: Vec<CompiledToken>,
    tenants: BTreeMap<String, Quota>,
    mtime: Option<SystemTime>,
    nonces: BTreeMap<String, u64>,
    submit_windows: BTreeMap<String, VecDeque<u64>>,
}

pub struct AuthManager {
    path: PathBuf,
    state: Mutex<Loaded>,
}

fn safe_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn parse_digest(text: &str) -> Result<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(RuntimeError::security(
            "token_sha256 must be exactly 64 hexadecimal characters",
        ));
    }
    let mut digest = [0u8; 32];
    for (index, chunk) in text.as_bytes().chunks(2).enumerate() {
        let pair = std::str::from_utf8(chunk)
            .map_err(|_| RuntimeError::security("token_sha256 is not valid ASCII"))?;
        digest[index] = u8::from_str_radix(pair, 16)
            .map_err(|_| RuntimeError::security("token_sha256 contains invalid hex"))?;
    }
    Ok(digest)
}

pub fn token_digest_bytes(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
pub fn digest_token(token: &str) -> String {
    let digest = token_digest_bytes(token);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

impl AuthConfig {
    pub fn load(path: &Path) -> Result<(Self, Option<SystemTime>)> {
        let metadata = std::fs::metadata(path)?;
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(RuntimeError::budget(
                "auth config exceeds the 1 MiB configuration limit",
            ));
        }
        let mtime = metadata.modified().ok();
        let text = std::fs::read_to_string(path)?;
        let config: AuthConfig = serde_json::from_str(&text)?;
        config.validate()?;
        Ok((config, mtime))
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != AUTH_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported auth config schema version {}",
                self.schema_version
            )));
        }
        if self.replay_window_seconds == 0 || self.replay_window_seconds > 3600 {
            return Err(RuntimeError::invalid(
                "replay_window_seconds must be in 1..=3600",
            ));
        }
        if self.nonce_cache_capacity < 64 || self.nonce_cache_capacity > 1_000_000 {
            return Err(RuntimeError::invalid(
                "nonce_cache_capacity must be in 64..=1000000",
            ));
        }
        self.defaults.validate("defaults")?;
        if self.tenants.is_empty() || self.tenants.len() > MAX_TENANTS {
            return Err(RuntimeError::invalid(
                "auth config must declare at least one tenant",
            ));
        }
        let mut tenants = std::collections::BTreeSet::new();
        for tenant in &self.tenants {
            if !safe_identifier(&tenant.id) {
                return Err(RuntimeError::invalid("tenant id is invalid"));
            }
            if !tenants.insert(tenant.id.clone()) {
                return Err(RuntimeError::invalid("duplicate tenant id"));
            }
            if let Some(quota) = &tenant.quota {
                quota.validate(&format!("tenants.{}", tenant.id))?;
            }
        }
        if self.tokens.is_empty() || self.tokens.len() > MAX_TOKENS {
            return Err(RuntimeError::invalid(
                "auth config must declare at least one token",
            ));
        }
        let mut token_ids = std::collections::BTreeSet::new();
        let mut digests = std::collections::BTreeSet::new();
        for token in &self.tokens {
            if !safe_identifier(&token.id) {
                return Err(RuntimeError::invalid("token id is invalid"));
            }
            if !token_ids.insert(token.id.clone()) {
                return Err(RuntimeError::invalid("duplicate token id"));
            }
            if !tenants.contains(&token.tenant) {
                return Err(RuntimeError::invalid(
                    "token references an undeclared tenant",
                ));
            }
            let digest = parse_digest(&token.token_sha256)?;
            if !digests.insert(digest) {
                return Err(RuntimeError::invalid("duplicate token digest"));
            }
            if let (Some(before), Some(after)) = (token.not_before_unix, token.not_after_unix) {
                if before >= after {
                    return Err(RuntimeError::invalid(
                        "token not_before_unix must be earlier than not_after_unix",
                    ));
                }
            }
            if token.tenant == "system" && token.role != Role::Worker {
                return Err(RuntimeError::security(
                    "the reserved 'system' tenant is worker-only",
                ));
            }
        }
        Ok(())
    }
}

impl AuthManager {
    pub fn load(path: &Path) -> Result<Self> {
        let (config, mtime) = AuthConfig::load(path)?;
        let loaded = compile(config, mtime)?;
        Ok(Self {
            path: path.to_path_buf(),
            state: Mutex::new(loaded),
        })
    }

    fn reload_if_changed(&self, state: &mut Loaded) -> Result<()> {
        let metadata = std::fs::metadata(&self.path)?;
        let current = metadata.modified().ok();
        if current == state.mtime {
            return Ok(());
        }
        let (config, mtime) = AuthConfig::load(&self.path)?;
        let mut replacement = compile(config, mtime)?;
        // Preserve replay state across rotations so a token removed by rotation
        // cannot be replayed after the reload, and nonces stay bounded.
        replacement.nonces = std::mem::take(&mut state.nonces);
        replacement.submit_windows = std::mem::take(&mut state.submit_windows);
        *state = replacement;
        Ok(())
    }

    pub fn authenticate(&self, authorization: Option<&str>, now_unix: u64) -> Result<Principal> {
        let raw =
            authorization.ok_or_else(|| RuntimeError::security("missing Authorization header"))?;
        let token = raw
            .strip_prefix("Bearer ")
            .ok_or_else(|| RuntimeError::security("Authorization must use the Bearer scheme"))?;
        if !(16..=512).contains(&token.len()) || !token.chars().all(|c| c.is_ascii_graphic()) {
            return Err(RuntimeError::security("bearer token is malformed"));
        }
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut state = self
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("auth state poisoned"))?;
        self.reload_if_changed(&mut state)?;
        let mut matched: Option<&CompiledToken> = None;
        for candidate in &state.tokens {
            let equal: bool = candidate.digest.ct_eq(&digest).into();
            if equal {
                matched = Some(candidate);
            }
        }
        let token = matched.ok_or_else(|| RuntimeError::security("invalid bearer token"))?;
        if !token.enabled {
            return Err(RuntimeError::security("bearer token is disabled"));
        }
        if let Some(before) = token.not_before_unix {
            if now_unix < before {
                return Err(RuntimeError::security("bearer token is not valid yet"));
            }
        }
        if let Some(after) = token.not_after_unix {
            if now_unix >= after {
                return Err(RuntimeError::security("bearer token has expired"));
            }
        }
        let quota = state
            .tenants
            .get(&token.tenant)
            .cloned()
            .ok_or_else(|| RuntimeError::security("token tenant is not enabled"))?;
        Ok(Principal {
            tenant: token.tenant.clone(),
            role: token.role,
            quota,
        })
    }

    /// Require a timestamped, non-repeating request in multi-user mode. The
    /// nonce cache is per tenant and bounded by `nonce_cache_capacity`.
    pub fn verify_replay(
        &self,
        principal: &Principal,
        timestamp: Option<&str>,
        nonce: Option<&str>,
        now_unix: u64,
    ) -> Result<()> {
        let stamp: u64 = timestamp
            .ok_or_else(|| {
                RuntimeError::security("X-QRT-Timestamp header is required")
                    .with_detail("replay", "missing_timestamp")
            })?
            .parse()
            .map_err(|_| {
                RuntimeError::security("X-QRT-Timestamp must be integer Unix seconds")
                    .with_detail("replay", "invalid_timestamp")
            })?;
        let nonce = nonce.ok_or_else(|| {
            RuntimeError::security("X-QRT-Nonce header is required")
                .with_detail("replay", "missing_nonce")
        })?;
        if !(8..=128).contains(&nonce.len()) || !nonce.chars().all(|c| c.is_ascii_graphic()) {
            return Err(RuntimeError::security("X-QRT-Nonce is malformed")
                .with_detail("replay", "invalid_nonce"));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("auth state poisoned"))?;
        self.reload_if_changed(&mut state)?;
        let window = state.config.replay_window_seconds;
        let skew = now_unix.abs_diff(stamp);
        if skew > window {
            return Err(
                RuntimeError::security("request timestamp is outside the replay window")
                    .with_detail("replay", "stale_timestamp"),
            );
        }
        let cutoff = now_unix.saturating_sub(window);
        state.nonces.retain(|_, expires| *expires >= cutoff);
        let key = format!("{}\u{1f}{}", principal.tenant, nonce);
        if state.nonces.contains_key(&key) {
            return Err(RuntimeError::security("request nonce was already used")
                .with_detail("replay", "nonce_reused"));
        }
        if state.nonces.len() >= state.config.nonce_cache_capacity {
            return Err(
                RuntimeError::budget("replay nonce cache is full; retry later")
                    .with_detail("replay", "cache_full"),
            );
        }
        state.nonces.insert(key, now_unix.saturating_add(window));
        Ok(())
    }

    pub fn check_rate(&self, principal: &Principal, now_unix: u64) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("auth state poisoned"))?;
        self.reload_if_changed(&mut state)?;
        let window = state
            .submit_windows
            .entry(principal.tenant.clone())
            .or_default();
        let cutoff = now_unix.saturating_sub(60);
        while window.front().is_some_and(|stamp| *stamp < cutoff) {
            window.pop_front();
        }
        if window.len() as u64 >= principal.quota.max_jobs_per_minute {
            return Err(
                RuntimeError::budget("tenant submission rate limit exceeded")
                    .with_detail("quota", "jobs_per_minute"),
            );
        }
        Ok(())
    }

    pub fn record_submission(&self, tenant: &str, now_unix: u64) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("auth state poisoned"))?;
        state
            .submit_windows
            .entry(tenant.to_string())
            .or_default()
            .push_back(now_unix);
        Ok(())
    }
}

fn compile(config: AuthConfig, mtime: Option<SystemTime>) -> Result<Loaded> {
    let mut tokens = Vec::with_capacity(config.tokens.len());
    for token in &config.tokens {
        tokens.push(CompiledToken {
            tenant: token.tenant.clone(),
            role: token.role,
            digest: parse_digest(&token.token_sha256)?,
            enabled: token.enabled,
            not_before_unix: token.not_before_unix,
            not_after_unix: token.not_after_unix,
        });
    }
    let mut tenants = BTreeMap::new();
    for tenant in &config.tenants {
        if !tenant.enabled {
            continue;
        }
        tenants.insert(
            tenant.id.clone(),
            tenant
                .quota
                .clone()
                .unwrap_or_else(|| config.defaults.clone()),
        );
    }
    Ok(Loaded {
        config,
        tokens,
        tenants,
        mtime,
        nonces: BTreeMap::new(),
        submit_windows: BTreeMap::new(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipEntry {
    pub job_id: String,
    pub tenant: String,
    pub submitted_unix: u64,
}

/// Append-only tenant ownership sidecar. The engine job store remains the
/// authoritative result store; this map decides which tenant may observe a job.
pub struct Ownership {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, OwnershipEntry>>,
}

impl Ownership {
    pub fn open(directory: &Path) -> Result<Self> {
        std::fs::create_dir_all(directory)?;
        let path = directory.join("tenant-ownership.jsonl");
        let mut entries = BTreeMap::new();
        if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            for (index, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let entry: OwnershipEntry = serde_json::from_str(line).map_err(|_| {
                    RuntimeError::storage(format!(
                        "tenant ownership sidecar is corrupt at line {}",
                        index + 1
                    ))
                })?;
                if !safe_identifier(&entry.tenant) {
                    return Err(RuntimeError::storage(
                        "tenant ownership sidecar contains an invalid tenant",
                    ));
                }
                entries.insert(entry.job_id.clone(), entry);
            }
        }
        Ok(Self {
            path,
            entries: Mutex::new(entries),
        })
    }

    pub fn record(&self, job_id: &str, tenant: &str, now_unix: u64) -> Result<()> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| RuntimeError::internal("ownership state poisoned"))?;
        if entries.len() >= MAX_OWNERSHIP_ENTRIES && !entries.contains_key(job_id) {
            return Err(RuntimeError::budget(
                "tenant ownership sidecar is full; rotate server state",
            ));
        }
        let entry = OwnershipEntry {
            job_id: job_id.to_string(),
            tenant: tenant.to_string(),
            submitted_unix: now_unix,
        };
        let line = serde_json::to_string(&entry)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_data()?;
        entries.insert(job_id.to_string(), entry);
        Ok(())
    }

    pub fn owner(&self, job_id: &str) -> Result<Option<String>> {
        let entries = self
            .entries
            .lock()
            .map_err(|_| RuntimeError::internal("ownership state poisoned"))?;
        Ok(entries.get(job_id).map(|entry| entry.tenant.clone()))
    }

    pub fn tenant_jobs(&self, tenant: &str) -> Result<Vec<String>> {
        let entries = self
            .entries
            .lock()
            .map_err(|_| RuntimeError::internal("ownership state poisoned"))?;
        Ok(entries
            .values()
            .filter(|entry| entry.tenant == tenant)
            .map(|entry| entry.job_id.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_text(token_hash: &str, tenant: &str) -> String {
        format!(
            r#"{{"schema_version":1,"replay_window_seconds":60,"nonce_cache_capacity":128,
            "defaults":{{}},"tenants":[{{"id":"{tenant}"}}],
            "tokens":[{{"id":"t1","tenant":"{tenant}","role":"user","token_sha256":"{token_hash}"}}]}}"#
        )
    }

    #[test]
    fn token_digest_is_standard_sha256() {
        assert_eq!(
            digest_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn auth_validation_and_replay_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let hash = digest_token("0123456789abcdef0123456789abcdef");
        std::fs::write(&path, config_text(&hash, "alice")).unwrap();
        let manager = AuthManager::load(&path).unwrap();
        let principal = manager
            .authenticate(Some("Bearer 0123456789abcdef0123456789abcdef"), 1_000)
            .unwrap();
        assert_eq!(principal.tenant, "alice");
        assert!(manager
            .authenticate(Some("Bearer wrong-token-wrong-token"), 1_000)
            .is_err());
        manager
            .verify_replay(&principal, Some("1000"), Some("nonce-0001"), 1_000)
            .unwrap();
        assert!(manager
            .verify_replay(&principal, Some("1000"), Some("nonce-0001"), 1_000)
            .is_err());
        assert!(manager
            .verify_replay(&principal, Some("1"), Some("nonce-0002"), 1_000)
            .is_err());
    }

    #[test]
    fn ownership_sidecar_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let ownership = Ownership::open(dir.path()).unwrap();
        ownership.record("job-1", "alice", 5).unwrap();
        assert_eq!(ownership.owner("job-1").unwrap().as_deref(), Some("alice"));
        drop(ownership);
        let reopened = Ownership::open(dir.path()).unwrap();
        assert_eq!(reopened.tenant_jobs("alice").unwrap(), vec!["job-1"]);
    }
}
