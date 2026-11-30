//! QRT execution engine: analysis, compilation, capabilities, backends, planner,
//! lifecycle, durable store, runtime orchestration, workflow and local workers.

pub mod adaptive;
pub mod adaptive_cost;
pub mod adaptive_eval;
pub mod adaptive_planner;
pub mod adaptive_workflow;
pub mod advanced;
pub mod analyze;
pub mod backend;
pub mod capabilities;
pub mod compiler;
pub mod cost;
pub mod executor;
pub mod gpu;
pub mod lifecycle;
pub mod noise_proxy;
pub mod planner;
pub mod providers;
pub mod request;
pub mod runtime;
pub mod store;
pub mod time;
pub mod workflow;

pub use adaptive::{
    estimate_pauli_statevector, run_adaptive, AdaptiveEngineConfig, AdaptiveEngineReport,
    AllocationPolicy, StopRule,
};
pub use adaptive_cost::{
    CalibratedCostModel, CostPrediction, CostQuery, CostStatus, CostTrace, CostTraceSet,
};
pub use adaptive_eval::{
    evaluate_statevector_holdout, evaluate_synthetic_holdout, CalibrationReport,
    EvaluationProtocol, StatevectorWorkload, SyntheticWorkload,
};
pub use adaptive_planner::{
    plan_pareto, AdaptivePlanOutcome, BanditConfig, OnlineBandit, ParetoPlan, PlanCandidate,
    PlanConstraints, PlanObjective as ParetoObjective,
};
pub use adaptive_workflow::{
    run_hybrid, AdaptiveEvaluator, ExactEvaluator, GradientDescentOptimizer, HybridBudget,
    HybridOutcome, HybridSpec, OptimizerCallback, SweepOptimizer,
};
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
pub use noise_proxy::{
    estimate_with_mps_proxy, estimate_with_noise_proxy, rank_calibrations, CalibrationSnapshot,
    NoiseAwareRanking, NoiseProxyEstimate, NoiseProxyOptions,
};
pub use planner::{CandidateEvaluation, ExecutionPlan, PlanReservation, Planner};
pub use providers::{
    configured_registry, plan_provider, provider_status, provider_statuses, run_offline_provider,
    submit_provider, ProviderAuthorization, ProviderOfflineRun, ProviderRunOptions, ProviderStatus,
    RegistryWithProviders,
};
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
