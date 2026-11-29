//! Explicit job lifecycle transitions. Terminal states are monotonic; ambiguous
//! submission is a first-class state and must be reconciled, never blindly
//! retried.

use serde::{Deserialize, Serialize};

use qrt_core::{ExecutionOutcome, JobId, Result, RuntimeError, TerminationReason};

pub const LIFECYCLE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Created,
    Validated,
    Planned,
    Queued,
    Submitting,
    Running,
    CancellationRequested,
    SubmissionUnknown,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Reconciled,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Validated => "validated",
            Self::Planned => "planned",
            Self::Queued => "queued",
            Self::Submitting => "submitting",
            Self::Running => "running",
            Self::CancellationRequested => "cancellation_requested",
            Self::SubmissionUnknown => "submission_unknown",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Reconciled => "reconciled",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "created" => Self::Created,
            "validated" => Self::Validated,
            "planned" => Self::Planned,
            "queued" => Self::Queued,
            "submitting" => Self::Submitting,
            "running" => Self::Running,
            "cancellation_requested" => Self::CancellationRequested,
            "submission_unknown" => Self::SubmissionUnknown,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "timed_out" => Self::TimedOut,
            "reconciled" => Self::Reconciled,
            _ => {
                return Err(RuntimeError::storage(format!(
                    "unknown persisted job state '{value}'"
                )))
            }
        })
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::TimedOut | Self::Reconciled
        )
    }

    pub fn can_cancel(self) -> bool {
        matches!(
            self,
            Self::Created
                | Self::Validated
                | Self::Planned
                | Self::Queued
                | Self::Submitting
                | Self::Running
                | Self::CancellationRequested
        )
    }

    #[allow(clippy::match_like_matches_macro)]
    pub fn can_transition(self, to: Self) -> bool {
        if self == to {
            return false;
        }
        use JobState::*;
        match (self, to) {
            (Created, Validated) | (Created, Failed) | (Created, Cancelled) => true,
            (Validated, Planned) | (Validated, Failed) | (Validated, Cancelled) => true,
            (Planned, Queued) | (Planned, Failed) | (Planned, Cancelled) | (Planned, TimedOut) => {
                true
            }
            (Queued, Submitting)
            | (Queued, CancellationRequested)
            | (Queued, Failed)
            | (Queued, TimedOut) => true,
            (Submitting, Running)
            | (Submitting, CancellationRequested)
            | (Submitting, SubmissionUnknown)
            | (Submitting, Failed)
            | (Submitting, TimedOut) => true,
            (Running, Succeeded)
            | (Running, Failed)
            | (Running, Cancelled)
            | (Running, TimedOut)
            | (Running, CancellationRequested)
            | (Running, SubmissionUnknown) => true,
            (CancellationRequested, Cancelled)
            | (CancellationRequested, Succeeded)
            | (CancellationRequested, Failed)
            | (CancellationRequested, SubmissionUnknown)
            | (CancellationRequested, TimedOut) => true,
            (SubmissionUnknown, Reconciled)
            | (SubmissionUnknown, Failed)
            | (SubmissionUnknown, TimedOut) => true,
            _ => false,
        }
    }

    pub fn is_success_like(self) -> bool {
        matches!(self, Self::Succeeded | Self::Reconciled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobEvent {
    pub seq: u64,
    pub at_unix: u64,
    pub from: Option<JobState>,
    pub to: JobState,
    pub reason: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewJob {
    pub id: JobId,
    pub request_fingerprint: String,
    pub input_hash: String,
    pub created_unix: u64,
    pub reserved_cost_microusd: u64,
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecord {
    pub schema_version: u32,
    pub id: JobId,
    pub request_fingerprint: String,
    pub input_hash: String,
    pub plan_hash: Option<String>,
    pub backend: Option<String>,
    pub state: JobState,
    pub seed: Option<u64>,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub reserved_cost_microusd: u64,
    pub actual_cost_microusd: Option<u64>,
    pub external_id: Option<String>,
    pub attempt_ids: Vec<String>,
    pub cancel_requested: bool,
    pub result: Option<ExecutionOutcome>,
    pub error: Option<RuntimeError>,
    pub events: Vec<JobEvent>,
}

impl JobRecord {
    pub fn current_attempt(&self) -> Option<&str> {
        self.attempt_ids.last().map(String::as_str)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != LIFECYCLE_SCHEMA_VERSION {
            return Err(RuntimeError::storage("unsupported job schema version"));
        }
        if let Some(outcome) = &self.result {
            outcome.validate()?;
            let success = matches!(
                outcome.provenance.termination,
                TerminationReason::Completed | TerminationReason::Partial
            );
            match self.state {
                JobState::Succeeded | JobState::Reconciled if !success => {
                    return Err(RuntimeError::storage(
                        "job state claims success with a non-success termination reason",
                    ))
                }
                JobState::Cancelled
                    if !matches!(outcome.provenance.termination, TerminationReason::Cancelled) =>
                {
                    return Err(RuntimeError::storage(
                        "cancelled job carries a non-cancelled result",
                    ))
                }
                JobState::TimedOut
                    if !matches!(outcome.provenance.termination, TerminationReason::TimedOut) =>
                {
                    return Err(RuntimeError::storage(
                        "timed-out job carries a non-timeout result",
                    ))
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Outcome of an idempotent result commit attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitDisposition {
    Committed,
    AlreadyCommitted,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_transitions() {
        let states = [
            JobState::Created,
            JobState::Validated,
            JobState::Planned,
            JobState::Queued,
            JobState::Submitting,
            JobState::Running,
            JobState::Succeeded,
        ];
        for pair in states.windows(2) {
            assert!(pair[0].can_transition(pair[1]));
        }
        assert!(JobState::Succeeded.is_terminal());
        assert!(!JobState::Succeeded.can_transition(JobState::Running));
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        assert!(!JobState::Created.can_transition(JobState::Running));
        assert!(!JobState::Queued.can_transition(JobState::Succeeded));
        assert!(!JobState::Succeeded.can_transition(JobState::Cancelled));
        assert!(!JobState::Failed.can_transition(JobState::Reconciled));
        assert!(!JobState::Cancelled.can_transition(JobState::Succeeded));
        assert!(!JobState::Created.can_transition(JobState::Created));
    }

    #[test]
    fn cancellation_races_are_explicit() {
        assert!(JobState::Queued.can_transition(JobState::CancellationRequested));
        assert!(JobState::Running.can_transition(JobState::CancellationRequested));
        assert!(JobState::CancellationRequested.can_transition(JobState::Succeeded));
        assert!(JobState::CancellationRequested.can_transition(JobState::Cancelled));
    }

    #[test]
    fn submission_unknown_only_reconciles_or_fails() {
        assert!(JobState::SubmissionUnknown.can_transition(JobState::Reconciled));
        assert!(JobState::SubmissionUnknown.can_transition(JobState::Failed));
        assert!(!JobState::SubmissionUnknown.can_transition(JobState::Succeeded));
        assert!(!JobState::SubmissionUnknown.can_transition(JobState::Running));
    }
}
