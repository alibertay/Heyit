//! QRT execution engine: analysis, compilation, capabilities, backends, planner,
//! lifecycle, durable store, runtime orchestration, workflow and local workers.

pub mod advanced;
pub mod analyze;
pub mod backend;
pub mod capabilities;
pub mod compiler;
pub mod cost;
pub mod executor;
pub mod gpu;
pub mod lifecycle;
pub mod planner;
pub mod request;
pub mod runtime;
pub mod store;
pub mod time;
pub mod workflow;

pub use analyze::{analyze, Analysis};
pub use backend::{
    check_support, discover_optional, Backend, BackendAvailability, DiscoveryEntry, ExecuteContext,
    LocalStabilizerBackend, LocalStateVectorBackend, MockBackend, MockFaults, Registry,
};
pub use capabilities::{
    BackendCapabilities, BackendMethod, Connectivity, CostDescriptor, QueueDescriptor,
    ResultCapability,
};
pub use compiler::{lower_to, optimize, Compiled, ConnectivityTarget, Lowered, COMPILER_VERSION};
pub use cost::{CostModel, ResourceEstimate};
pub use executor::{JobService, ServiceConfig};
pub use lifecycle::{CommitDisposition, JobEvent, JobRecord, JobState, NewJob};
pub use planner::{CandidateEvaluation, ExecutionPlan, PlanReservation, Planner};
pub use request::{
    BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionPolicy,
    ExecutionRequest, PlanObjective,
};
pub use runtime::{BackendInfo, DoctorReport, PreparedJob, QrtRuntime, RunReport};
pub use store::{JobSummary, RecoveryReport, Store};
pub use time::{now_unix, unix_to_rfc3339, Clock, SystemClock};
pub use workflow::{
    run_vqe_example, ClassicalTask, NodeValue, VqeIteration, VqeReport, Workflow, WorkflowNode,
    WorkflowNodeKind,
};
