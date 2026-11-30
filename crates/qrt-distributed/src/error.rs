//! Typed distributed-runtime errors. Every optional or security-sensitive path
//! fails closed with a stable machine code; no error message contains secrets.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistErrorKind {
    Config,
    Protocol,
    Tls,
    Security,
    Storage,
    Corruption,
    Lease,
    Fenced,
    Unavailable,
    Capability,
    Budget,
    Cancelled,
    Timeout,
    Io,
    Internal,
}

impl DistErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Config => "QRTD-E-CONFIG",
            Self::Protocol => "QRTD-E-PROTOCOL",
            Self::Tls => "QRTD-E-TLS",
            Self::Security => "QRTD-E-SECURITY",
            Self::Storage => "QRTD-E-STORAGE",
            Self::Corruption => "QRTD-E-CORRUPTION",
            Self::Lease => "QRTD-E-LEASE",
            Self::Fenced => "QRTD-E-FENCED",
            Self::Unavailable => "QRTD-E-UNAVAILABLE",
            Self::Capability => "QRTD-E-CAPABILITY",
            Self::Budget => "QRTD-E-BUDGET",
            Self::Cancelled => "QRTD-E-CANCELLED",
            Self::Timeout => "QRTD-E-TIMEOUT",
            Self::Io => "QRTD-E-IO",
            Self::Internal => "QRTD-E-INTERNAL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistError {
    pub kind: DistErrorKind,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, String>,
}

impl DistError {
    pub fn new(kind: DistErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: kind.code().to_string(),
            message: message.into(),
            details: BTreeMap::new(),
        }
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Config, message)
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Protocol, message)
    }

    pub fn tls(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Tls, message)
    }

    pub fn security(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Security, message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Storage, message)
    }

    pub fn corruption(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Corruption, message)
    }

    pub fn lease(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Lease, message)
    }

    pub fn fenced(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Fenced, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Unavailable, message)
    }

    pub fn capability(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Capability, message)
    }

    pub fn budget(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Budget, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Cancelled, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Timeout, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Io, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(DistErrorKind::Internal, message)
    }

    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            DistErrorKind::Io | DistErrorKind::Tls | DistErrorKind::Unavailable
        )
    }
}

impl fmt::Display for DistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}]: {}", self.kind.code(), self.code, self.message)?;
        for (k, v) in &self.details {
            write!(f, "; {k}={v}")?;
        }
        Ok(())
    }
}

impl std::error::Error for DistError {}

impl From<std::io::Error> for DistError {
    fn from(e: std::io::Error) -> Self {
        DistError::io(format!("I/O failure: {}", e.kind()))
    }
}

impl From<serde_json::Error> for DistError {
    fn from(e: serde_json::Error) -> Self {
        DistError::protocol(format!(
            "JSON failure at line {}, column {}",
            e.line(),
            e.column()
        ))
    }
}

impl From<rusqlite::Error> for DistError {
    fn from(e: rusqlite::Error) -> Self {
        DistError::storage(format!("SQLite failure: {e}"))
    }
}

impl From<rcgen::Error> for DistError {
    fn from(e: rcgen::Error) -> Self {
        DistError::internal(format!("certificate generation failure: {e}"))
    }
}

impl From<qrt_core::RuntimeError> for DistError {
    fn from(e: qrt_core::RuntimeError) -> Self {
        let kind = match e.kind {
            qrt_core::ErrorKind::InvalidInput => DistErrorKind::Config,
            qrt_core::ErrorKind::Unsupported => DistErrorKind::Capability,
            qrt_core::ErrorKind::Budget => DistErrorKind::Budget,
            qrt_core::ErrorKind::Timeout => DistErrorKind::Timeout,
            qrt_core::ErrorKind::Cancelled => DistErrorKind::Cancelled,
            qrt_core::ErrorKind::UnknownSubmission => DistErrorKind::Unavailable,
            qrt_core::ErrorKind::BackendUnavailable => DistErrorKind::Unavailable,
            qrt_core::ErrorKind::Storage => DistErrorKind::Storage,
            qrt_core::ErrorKind::Io => DistErrorKind::Io,
            qrt_core::ErrorKind::Security => DistErrorKind::Security,
            qrt_core::ErrorKind::Internal => DistErrorKind::Internal,
        };
        let mut mapped = DistError::new(kind, e.message);
        mapped.code = e.code;
        mapped.details = e.details;
        mapped
    }
}

pub type DistResult<T> = std::result::Result<T, DistError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_and_distinct() {
        let kinds = [
            DistErrorKind::Config,
            DistErrorKind::Protocol,
            DistErrorKind::Tls,
            DistErrorKind::Security,
            DistErrorKind::Storage,
            DistErrorKind::Corruption,
            DistErrorKind::Lease,
            DistErrorKind::Fenced,
            DistErrorKind::Unavailable,
            DistErrorKind::Capability,
            DistErrorKind::Budget,
            DistErrorKind::Cancelled,
            DistErrorKind::Timeout,
            DistErrorKind::Io,
            DistErrorKind::Internal,
        ];
        let mut codes = std::collections::BTreeSet::new();
        for kind in kinds {
            assert!(codes.insert(kind.code()));
        }
    }

    #[test]
    fn engine_errors_map_to_typed_fail_closed_errors() {
        let err: DistError = qrt_core::RuntimeError::backend_unavailable("no gpu").into();
        assert_eq!(err.kind, DistErrorKind::Unavailable);
        assert_eq!(err.code, "QRT-E-BACKEND-UNAVAILABLE");
    }
}
