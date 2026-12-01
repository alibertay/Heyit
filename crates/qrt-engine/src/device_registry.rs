//! Device-keyed capability catalog (HR205).
//!
//! A target identity is the stable tuple `(provider, device, region, engine,
//! method)`. Physical resources are keyed by `(provider, device, region)` so two
//! methods or engines on one physical device never masquerade as two devices.
//! Snapshots carry explicit provenance, SDK version, expiry and disabled/stale
//! state; alias resolution refuses ambiguity instead of guessing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use qrt_core::{Result, RuntimeError};

use crate::capabilities::{BackendCapabilities, BackendMethod, EvidenceClass};

pub const DEVICE_CATALOG_SCHEMA_VERSION: u32 = 1;
pub const MAX_CATALOG_ENTRIES: usize = 4096;

/// Stable physical-resource key. The engine is deliberately excluded.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceKey {
    pub provider: String,
    pub device: String,
    pub region: String,
}

impl DeviceKey {
    pub fn new(
        provider: impl Into<String>,
        device: impl Into<String>,
        region: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            device: device.into(),
            region: region.into(),
        }
    }

    pub fn from_capabilities(caps: &BackendCapabilities) -> Self {
        Self::new(
            caps.vendor.clone().unwrap_or_else(|| "local".to_string()),
            caps.device_id.clone().unwrap_or_else(|| caps.id.clone()),
            caps.region.clone().unwrap_or_else(|| "local".to_string()),
        )
    }

    pub fn as_string(&self) -> String {
        format!("{}|{}|{}", self.provider, self.device, self.region)
    }

    fn validate(&self) -> Result<()> {
        for (label, value) in [
            ("provider", &self.provider),
            ("device", &self.device),
            ("region", &self.region),
        ] {
            if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
                return Err(RuntimeError::invalid(format!(
                    "device catalog {label} is invalid"
                )));
            }
        }
        Ok(())
    }
}

/// Versioned discovery/registry record for one physical device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSnapshot {
    pub schema_version: u32,
    pub key: DeviceKey,
    pub device_kind: String,
    pub status: String,
    pub disabled: bool,
    pub max_qubits: usize,
    pub max_shots: u64,
    pub gates: Vec<String>,
    pub connectivity: String,
    pub queue_seconds: Option<f64>,
    pub price_known: bool,
    pub calibration_epoch: Option<String>,
    pub sdk_version: Option<String>,
    pub source: String,
    pub evidence_class: String,
    pub captured_unix: u64,
    pub expires_unix: u64,
    /// Raw provider wire capabilities retained for candidate-specific compile
    /// and provider execution. Contains no credentials.
    #[serde(default)]
    pub wire_capabilities: Option<serde_json::Value>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl DeviceSnapshot {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != DEVICE_CATALOG_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported device snapshot schema version",
            ));
        }
        self.key.validate()?;
        if self.device_kind != "qpu" && self.device_kind != "simulator" {
            return Err(RuntimeError::invalid("device snapshot kind is invalid"));
        }
        if self.status.is_empty() || self.status.len() > 64 {
            return Err(RuntimeError::invalid("device snapshot status is invalid"));
        }
        if self.max_qubits == 0 || self.max_qubits > 4096 || self.max_shots == 0 {
            return Err(RuntimeError::invalid(
                "device snapshot qubit/shot limits are invalid",
            ));
        }
        if self.gates.is_empty() {
            return Err(RuntimeError::invalid("device snapshot has no gate set"));
        }
        if self.source.is_empty() || self.source.len() > 512 {
            return Err(RuntimeError::invalid("device snapshot source is invalid"));
        }
        if let Some(queue) = self.queue_seconds {
            if !queue.is_finite() || queue < 0.0 {
                return Err(RuntimeError::invalid(
                    "device snapshot queue time is invalid",
                ));
            }
        }
        if self.expires_unix < self.captured_unix {
            return Err(RuntimeError::invalid(
                "device snapshot expiry precedes capture time",
            ));
        }
        for alias in &self.aliases {
            if alias.is_empty() || alias.len() > 256 || alias.chars().any(char::is_control) {
                return Err(RuntimeError::invalid("device snapshot alias is invalid"));
            }
        }
        Ok(())
    }

    pub fn is_expired(&self, now_unix: u64) -> bool {
        now_unix > self.expires_unix
    }

    pub fn is_available(&self, now_unix: u64) -> bool {
        !self.disabled && self.status == "online" && !self.is_expired(now_unix)
    }

    pub fn state(&self, now_unix: u64) -> &'static str {
        if self.disabled {
            "disabled"
        } else if self.is_expired(now_unix) {
            "expired"
        } else if self.status != "online" {
            "unavailable"
        } else {
            "available"
        }
    }

    pub fn methods(&self) -> Vec<BackendMethod> {
        if let Some(methods) = self
            .wire_capabilities
            .as_ref()
            .and_then(|value| value.get("methods"))
            .and_then(serde_json::Value::as_array)
        {
            let parsed = methods
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter_map(parse_method)
                .collect::<Vec<_>>();
            if !parsed.is_empty() {
                return parsed;
            }
        }
        vec![BackendMethod::ProviderStateVector]
    }
}

fn parse_method(value: &str) -> Option<BackendMethod> {
    [
        BackendMethod::ReferenceStateVector,
        BackendMethod::OptimizedStateVector,
        BackendMethod::Stabilizer,
        BackendMethod::MockStateVector,
        BackendMethod::ProviderStateVector,
        BackendMethod::AerNoise,
        BackendMethod::AerMps,
        BackendMethod::AerStateVector,
        BackendMethod::CudaStateVector,
        BackendMethod::CudaqStateVector,
    ]
    .into_iter()
    .find(|method| method.as_str() == value)
}

/// Bounded, device-keyed catalog with atomic refresh and alias ambiguity checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DeviceCatalog {
    pub schema_version: u32,
    pub snapshots: BTreeMap<String, DeviceSnapshot>,
    #[serde(default)]
    pub aliases: BTreeMap<String, BTreeSet<String>>,
}

impl DeviceCatalog {
    pub fn new() -> Self {
        Self {
            schema_version: DEVICE_CATALOG_SCHEMA_VERSION,
            snapshots: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }

    /// Validate and atomically install a refreshed snapshot set. The previous
    /// catalog is untouched when any entry is invalid or ambiguous.
    pub fn refresh(&mut self, mut snapshots: Vec<DeviceSnapshot>) -> Result<()> {
        if snapshots.len() > MAX_CATALOG_ENTRIES {
            return Err(RuntimeError::budget(
                "device catalog exceeds the bounded entry count",
            ));
        }
        snapshots.sort_by(|left, right| left.key.as_string().cmp(&right.key.as_string()));
        let mut next = BTreeMap::new();
        let mut aliases: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for snapshot in snapshots {
            snapshot.validate()?;
            let key = snapshot.key.as_string();
            if next.insert(key.clone(), snapshot.clone()).is_some() {
                return Err(RuntimeError::invalid(format!(
                    "duplicate device snapshot for '{key}'"
                ))
                .with_detail("code", "DUPLICATE_DEVICE"));
            }
            for alias in snapshot.keys_for_alias() {
                aliases.entry(alias).or_default().insert(key.clone());
            }
        }
        for (alias, keys) in &aliases {
            if keys.len() > 1 {
                return Err(RuntimeError::invalid(format!(
                    "device alias '{alias}' is ambiguous across {} devices",
                    keys.len()
                ))
                .with_detail("code", "AMBIGUOUS_DEVICE_ALIAS"));
            }
        }
        self.snapshots = next;
        self.aliases = aliases;
        self.schema_version = DEVICE_CATALOG_SCHEMA_VERSION;
        Ok(())
    }

    pub fn get(&self, key: &DeviceKey) -> Option<&DeviceSnapshot> {
        self.snapshots.get(&key.as_string())
    }

    pub fn resolve_alias(&self, alias: &str) -> Result<&DeviceSnapshot> {
        let keys = self.aliases.get(alias).ok_or_else(|| {
            RuntimeError::backend_unavailable(format!("unknown device alias '{alias}'"))
                .with_detail("code", "UNKNOWN_DEVICE_ALIAS")
        })?;
        if keys.len() != 1 {
            return Err(RuntimeError::backend_unavailable(format!(
                "device alias '{alias}' is ambiguous"
            ))
            .with_detail("code", "AMBIGUOUS_DEVICE_ALIAS"));
        }
        let key = keys.iter().next().expect("non-empty alias set");
        self.snapshots
            .get(key)
            .ok_or_else(|| RuntimeError::internal("device alias points to a missing snapshot"))
    }

    pub fn available(&self, now_unix: u64) -> Vec<&DeviceSnapshot> {
        self.snapshots
            .values()
            .filter(|snapshot| snapshot.is_available(now_unix))
            .collect()
    }

    pub fn stale_or_disabled(&self, now_unix: u64) -> Vec<&DeviceSnapshot> {
        self.snapshots
            .values()
            .filter(|snapshot| !snapshot.is_available(now_unix))
            .collect()
    }

    pub fn insert_legacy_alias(&mut self, alias: &str, device: &str) -> Result<()> {
        if alias.is_empty() || alias.len() > 256 || alias.chars().any(char::is_control) {
            return Err(RuntimeError::invalid("legacy device alias is invalid"));
        }
        let matching = self
            .snapshots
            .iter()
            .filter(|(_, snapshot)| snapshot.key.device == device)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        if matching.len() > 1 {
            return Err(RuntimeError::invalid(format!(
                "legacy alias target '{device}' names multiple devices"
            ))
            .with_detail("code", "AMBIGUOUS_DEVICE_ALIAS"));
        }
        let key = matching.into_iter().next().ok_or_else(|| {
            RuntimeError::backend_unavailable(format!("unknown device '{device}'"))
        })?;
        if let Some(existing) = self.aliases.get(alias) {
            if existing.len() == 1 && existing.contains(&key) {
                return Ok(());
            }
            return Err(RuntimeError::invalid(format!(
                "legacy device alias '{alias}' collides with an existing alias"
            ))
            .with_detail("code", "AMBIGUOUS_DEVICE_ALIAS"));
        }
        self.aliases
            .entry(alias.to_string())
            .or_default()
            .insert(key);
        Ok(())
    }

    pub fn evidence_classes(&self) -> BTreeSet<String> {
        self.snapshots
            .values()
            .map(|snapshot| snapshot.evidence_class.clone())
            .collect()
    }
}

impl DeviceSnapshot {
    fn keys_for_alias(&self) -> Vec<String> {
        let mut keys = vec![self.key.as_string()];
        keys.push(format!("{}|{}", self.key.provider, self.key.device));
        keys.push(self.key.device.clone());
        keys.extend(self.aliases.iter().cloned());
        keys.sort();
        keys.dedup();
        keys
    }

    pub fn alias_for_engine(&self, engine: &str) -> String {
        format!("{}::{}", self.key.as_string(), engine)
    }

    pub fn evidence_class_typed(&self) -> EvidenceClass {
        match self.evidence_class.as_str() {
            "measured_local" => EvidenceClass::MeasuredLocal,
            "offline_fixture" => EvidenceClass::OfflineFixture,
            "synthetic_replay" => EvidenceClass::SyntheticReplay,
            "provider_replay" => EvidenceClass::ProviderReplay,
            "configured_live" => EvidenceClass::ConfiguredLive,
            _ => EvidenceClass::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(provider: &str, device: &str, region: &str, source: &str) -> DeviceSnapshot {
        DeviceSnapshot {
            schema_version: DEVICE_CATALOG_SCHEMA_VERSION,
            key: DeviceKey::new(provider, device, region),
            device_kind: "qpu".to_string(),
            status: "online".to_string(),
            disabled: false,
            max_qubits: 5,
            max_shots: 100_000,
            gates: vec!["cx".to_string(), "h".to_string(), "rz".to_string()],
            connectivity: "line".to_string(),
            queue_seconds: Some(1.0),
            price_known: false,
            calibration_epoch: Some("2026-12-01".to_string()),
            sdk_version: Some("pinned-test".to_string()),
            source: source.to_string(),
            evidence_class: "configured_live".to_string(),
            captured_unix: 100,
            expires_unix: 10_000,
            wire_capabilities: None,
            aliases: Vec::new(),
        }
    }

    #[test]
    fn two_ibm_and_two_braket_devices_are_distinct_and_bounded() {
        let mut catalog = DeviceCatalog::new();
        catalog
            .refresh(vec![
                snapshot("ibm-quantum", "ibm-a", "us-east", "sdk_discovery"),
                snapshot("ibm-quantum", "ibm-b", "us-east", "sdk_discovery"),
                snapshot("aws-braket", "arn:a", "us-east-1", "sdk_discovery"),
                snapshot("aws-braket", "arn:b", "us-west-2", "sdk_discovery"),
            ])
            .unwrap();
        assert_eq!(catalog.snapshots.len(), 4);
        assert_eq!(catalog.available(200).len(), 4);
    }

    #[test]
    fn alias_collision_is_refused_and_catalog_unchanged() {
        let mut catalog = DeviceCatalog::new();
        catalog
            .refresh(vec![
                snapshot("ibm-quantum", "ibm-a", "us-east", "sdk"),
                snapshot("aws-braket", "braket-a", "us-east", "sdk"),
            ])
            .unwrap();
        let previous = catalog.clone();
        let mut first = snapshot("ibm-quantum", "ibm-b", "us-east", "sdk");
        first.aliases = vec!["shared-alias".to_string()];
        let mut second = snapshot("aws-braket", "braket-b", "us-east", "sdk");
        second.aliases = vec!["shared-alias".to_string()];
        let error = catalog.refresh(vec![first, second]).unwrap_err();
        assert_eq!(catalog, previous);
        assert!(error
            .details
            .get("code")
            .map(|code| code == "AMBIGUOUS_DEVICE_ALIAS")
            .unwrap_or(false));
    }

    #[test]
    fn stale_disabled_and_unknown_states_are_typed() {
        let mut catalog = DeviceCatalog::new();
        let mut stale = snapshot("ibm-quantum", "old", "us-east", "sdk");
        stale.expires_unix = 150;
        let mut disabled = snapshot("ibm-quantum", "off", "us-east", "sdk");
        disabled.disabled = true;
        catalog.refresh(vec![stale, disabled]).unwrap();
        assert_eq!(
            catalog
                .get(&DeviceKey::new("ibm-quantum", "old", "us-east"))
                .unwrap()
                .state(200),
            "expired"
        );
        assert_eq!(
            catalog
                .get(&DeviceKey::new("ibm-quantum", "off", "us-east"))
                .unwrap()
                .state(200),
            "disabled"
        );
        assert_eq!(
            catalog
                .resolve_alias("missing")
                .unwrap_err()
                .details
                .get("code")
                .map(String::as_str),
            Some("UNKNOWN_DEVICE_ALIAS")
        );
    }

    #[test]
    fn legacy_alias_migration_refuses_device_collisions() {
        let mut catalog = DeviceCatalog::new();
        catalog
            .refresh(vec![snapshot("ibm-quantum", "ibm-a", "us-east", "sdk")])
            .unwrap();
        catalog
            .insert_legacy_alias("provider-ibm-quantum", "ibm-a")
            .unwrap();
        assert_eq!(
            catalog
                .resolve_alias("provider-ibm-quantum")
                .unwrap()
                .key
                .device,
            "ibm-a"
        );
        let error = catalog
            .insert_legacy_alias("provider-ibm-quantum", "missing")
            .unwrap_err();
        assert!(error.message.contains("unknown device"));
    }
}
