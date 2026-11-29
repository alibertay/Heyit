//! Typed runtime errors with stable machine codes and safe diagnostics.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Stable error taxonomy used by the CLI, SDK, HTTP API and harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    InvalidInput,
    Unsupported,
    Budget,
    Timeout,
    Cancelled,
    UnknownSubmission,
    BackendUnavailable,
    Storage,
    Io,
    Security,
    Internal,
}

impl ErrorKind {
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorKind::Internal => 1,
            ErrorKind::InvalidInput => 2,
            ErrorKind::Unsupported => 3,
            ErrorKind::Budget => 4,
            ErrorKind::Timeout => 5,
            ErrorKind::Cancelled => 6,
            ErrorKind::UnknownSubmission => 7,
            ErrorKind::BackendUnavailable => 8,
            ErrorKind::Storage => 9,
            ErrorKind::Io => 10,
            ErrorKind::Security => 11,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::InvalidInput => "QRT-E-INVALID-INPUT",
            ErrorKind::Unsupported => "QRT-E-UNSUPPORTED",
            ErrorKind::Budget => "QRT-E-BUDGET",
            ErrorKind::Timeout => "QRT-E-TIMEOUT",
            ErrorKind::Cancelled => "QRT-E-CANCELLED",
            ErrorKind::UnknownSubmission => "QRT-E-UNKNOWN-SUBMISSION",
            ErrorKind::BackendUnavailable => "QRT-E-BACKEND-UNAVAILABLE",
            ErrorKind::Storage => "QRT-E-STORAGE",
            ErrorKind::Io => "QRT-E-IO",
            ErrorKind::Security => "QRT-E-SECURITY",
            ErrorKind::Internal => "QRT-E-INTERNAL",
        }
    }
}

/// Source location in an input document (1-based line and column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}

impl Span {
    pub fn new(line: usize, column: usize, offset: usize) -> Self {
        Self {
            line,
            column,
            offset,
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// A runtime failure. Messages never include credentials, environment dumps or
/// raw secret material; callers construct details from validated values only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeError {
    pub kind: ErrorKind,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, String>,
}

impl RuntimeError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: kind.code().to_string(),
            message: message.into(),
            span: None,
            details: BTreeMap::new(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, message)
    }

    pub fn budget(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Budget, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Cancelled, message)
    }

    pub fn unknown_submission(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::UnknownSubmission, message)
    }

    pub fn backend_unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::BackendUnavailable, message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Storage, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Io, message)
    }

    pub fn security(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Security, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }

    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    pub fn exit_code(&self) -> i32 {
        self.kind.exit_code()
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}]: {}", self.kind.code(), self.code, self.message)?;
        if let Some(span) = self.span {
            write!(f, " (at {span})")?;
        }
        for (k, v) in &self.details {
            write!(f, "; {k}={v}")?;
        }
        Ok(())
    }
}

impl std::error::Error for RuntimeError {}

impl From<std::io::Error> for RuntimeError {
    fn from(e: std::io::Error) -> Self {
        // Only the kind and OS error code are retained; paths may be sensitive.
        RuntimeError::io(format!("I/O failure: {}", e.kind()))
    }
}

impl From<serde_json::Error> for RuntimeError {
    fn from(e: serde_json::Error) -> Self {
        RuntimeError::invalid(format!(
            "JSON decode failure at line {}, column {}",
            e.line(),
            e.column()
        ))
    }
}

pub type Result<T> = std::result::Result<T, RuntimeError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable_and_distinct() {
        let kinds = [
            ErrorKind::InvalidInput,
            ErrorKind::Unsupported,
            ErrorKind::Budget,
            ErrorKind::Timeout,
            ErrorKind::Cancelled,
            ErrorKind::UnknownSubmission,
            ErrorKind::BackendUnavailable,
            ErrorKind::Storage,
            ErrorKind::Io,
            ErrorKind::Security,
            ErrorKind::Internal,
        ];
        let mut codes = std::collections::BTreeSet::new();
        let mut exits = std::collections::BTreeSet::new();
        for k in kinds {
            assert!(codes.insert(k.code()));
            assert!(exits.insert(k.exit_code()));
        }
    }

    #[test]
    fn span_and_details_render_safely() {
        let e = RuntimeError::invalid("bad gate arity")
            .with_span(Span::new(3, 7, 99))
            .with_detail("gate", "cx");
        let s = e.to_string();
        assert!(s.contains("line 3, column 7"));
        assert!(s.contains("gate=cx"));
        assert_eq!(e.exit_code(), 2);
    }
}
