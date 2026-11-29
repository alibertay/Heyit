//! Small shared value types and validation helpers.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Result, RuntimeError};

/// Stable, opaque job identifier. Only a restricted character set is accepted so
/// identifiers can be embedded in paths and URLs safely.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(String);

impl JobId {
    pub fn parse(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.is_empty() || value.len() > 128 {
            return Err(RuntimeError::invalid(
                "job id must contain 1..=128 characters",
            ));
        }
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(RuntimeError::invalid(
                "job id may contain only ASCII alphanumerics, '-', '_' and '.'",
            ));
        }
        if value == "." || value == ".." {
            return Err(RuntimeError::invalid("job id may not be a path segment"));
        }
        Ok(Self(value))
    }

    /// Generate a unique-enough local job id without external dependencies.
    pub fn generate() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let pid = std::process::id() as u64;
        let mixed = mix64(now ^ mix64(pid) ^ mix64(n).rotate_left(17));
        Self(format!("job-{mixed:016x}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Money is represented as integer micro-USD. Floating point money is never used.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
pub struct MicroUsd(pub u64);

impl MicroUsd {
    pub const ZERO: MicroUsd = MicroUsd(0);
    pub const ONE_USD: MicroUsd = MicroUsd(1_000_000);

    pub fn checked_add(self, other: MicroUsd) -> Result<MicroUsd> {
        self.0
            .checked_add(other.0)
            .map(MicroUsd)
            .ok_or_else(|| RuntimeError::budget("micro-USD budget overflow"))
    }

    pub fn checked_mul_u64(self, n: u64) -> Result<MicroUsd> {
        self.0
            .checked_mul(n)
            .map(MicroUsd)
            .ok_or_else(|| RuntimeError::budget("micro-USD budget overflow"))
    }
}

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_ids_are_safe() {
        assert!(JobId::parse("job-abc_123").is_ok());
        assert!(JobId::parse("").is_err());
        assert!(JobId::parse("../escape").is_err());
        assert!(JobId::parse("a/b").is_err());
        assert!(JobId::parse("a b").is_err());
    }

    #[test]
    fn job_ids_are_unique_in_process() {
        let a = JobId::generate();
        let b = JobId::generate();
        assert_ne!(a, b);
        assert!(JobId::parse(a.as_str()).is_ok());
    }

    #[test]
    fn money_overflow_is_checked() {
        assert!(MicroUsd(u64::MAX).checked_add(MicroUsd(1)).is_err());
        assert_eq!(MicroUsd(2).checked_mul_u64(3).unwrap(), MicroUsd(6));
    }
}
