//! QRT execution engine: analysis, compilation, capabilities, backends, planner,
//! lifecycle, durable store, runtime orchestration, workflow and local workers.

pub mod adaptive;
pub mod adaptive_controller;
pub mod adaptive_cost;
pub mod adaptive_eval;
pub mod adaptive_planner;
pub mod adaptive_research;
pub mod adaptive_workflow;
pub mod admission;
pub mod advanced;
pub mod aggregation;
pub mod allocation;
pub mod analyze;
pub mod backend;
pub mod capabilities;
pub mod compiler;
pub mod cost;
pub mod device_registry;
pub mod execution_graph;
pub mod executor;
pub mod gpu;
pub mod learning;
pub mod lifecycle;
pub mod noise_proxy;
pub mod planner;
pub mod providers;
pub mod qea;
pub mod quality;
pub mod request;
pub mod runtime;
pub mod split;
pub mod store;
pub mod time;
pub mod workflow;

pub use adaptive::{
    estimate_pauli_statevector, run_adaptive, AdaptiveEngineConfig, AdaptiveEngineReport,
    AllocationPolicy as AdaptiveAllocationPolicy, StopRule,
};
pub use adaptive_controller::{
    controller_config_from_options, run_controlled, AttainmentStatus, ControllerBatch,
    ControllerConfig, ControllerReport, ControllerTerm, SystematicBiasStatus,
    CONTROLLER_SCHEMA_VERSION, CONTROLLER_VERSION,
};
pub use adaptive_cost::{
    CalibratedCostModel, CostPrediction, CostQuery, CostSource, CostStatus, CostTrace,
    CostTraceSet, COST_MODEL_VERSION, COST_TRACE_SCHEMA_VERSION,
};
pub use adaptive_eval::{
    evaluate_statevector_holdout, evaluate_synthetic_holdout, CalibrationReport, DatasetSplit,
    EvaluationProtocol, EvaluationStrategy, StatevectorWorkload, SyntheticWorkload,
};
pub use adaptive_planner::{
    plan_pareto, AdaptivePlanOutcome, BanditConfig, OnlineBandit, ParetoPlan, PlanCandidate,
    PlanConstraints, PlanObjective as ParetoObjective,
};
pub use adaptive_research::{
    compare_strategies, ArmStats, ContextFeatures, ContextState, ContextualPolicy, ResearchArm,
    ResearchConfig, ResearchDecision, ResearchScenario, ResearchState, StrategyComparison,
    StrategyMetrics, RESEARCH_PROTOCOL_VERSION, RESEARCH_SCHEMA_VERSION,
};
pub use adaptive_workflow::{
    run_hybrid, AdaptiveEvaluator, ExactEvaluator, GradientDescentOptimizer, HybridBudget,
    HybridOutcome, HybridSpec, OptimizerCallback, SweepOptimizer,
};
pub use admission::{
    ProviderAdmission, ProviderAttemptRecord, ProviderExecutionData, ProviderReconcileReport,
    ReconcileContext,
};
pub use aggregation::{
    analyze_mixture, estimate_weighted_observable, pool_equivalent_counts, semantic_request_hash,
    BiasStatus, CountStratum, MixtureEstimate, OutcomeObservable, PooledCounts, ResultIdentity,
    StratifiedEstimate, StratifiedEstimateRequest, TargetIdentity,
};
pub use allocation::{
    solve_allocation, AllocationBackend, AllocationObjective, AllocationRequest,
    AllocationSolution, AllocationWeights, OptimalityDisclosure, OptimalityStatus,
};
pub use analyze::{analyze, Analysis};
pub use backend::{
    check_support, discover_optional, Backend, BackendAvailability, BackendAvailabilitySnapshot,
    DiscoveryEntry, ExecuteContext, LocalStabilizerBackend, LocalStateVectorBackend, MockBackend,
    MockFaults, Registry,
};
pub use capabilities::{
    BackendCapabilities, BackendMethod, BackendProfile, CalibrationDescriptor, CandidateFeatures,
    ConcurrencyDescriptor, Connectivity, CostDescriptor, CostQuote, EvidenceClass, QueueDescriptor,
    ResultCapability,
};
pub use compiler::{lower_to, optimize, Compiled, ConnectivityTarget, Lowered, COMPILER_VERSION};
pub use cost::{CostModel, ResourceEstimate};
pub use device_registry::{
    DeviceCatalog, DeviceKey, DeviceSnapshot, DEVICE_CATALOG_SCHEMA_VERSION,
};
pub use execution_graph::{
    execute_execution_graph, graph_cost_traces, graph_uses_targets, plan_execution_graph,
    redundant_stratified_estimate, revalidate_execution_graph,
    revalidate_execution_graph_against_hash, supported_graph_modes, validation_strata,
    AdaptiveGraphBatch, AdaptiveGraphReport, ExecutionGraph, FailoverGraphReport,
    GraphAggregationPlan, GraphExecution, GraphNode, GraphNodeResult, GraphNodeRole, GraphOutcome,
    GraphQea, GraphTarget, HybridGraphReport, HybridStageReport, RedundantValidationReport,
    ValidationComparison, GRAPH_SCHEMA_VERSION, GRAPH_VERSION,
};
pub use executor::{JobService, ServiceConfig};
pub use learning::{
    LearnedModel, LearnedTarget, LearningConfig, LearningDataset, LearningFitReport,
    LearningIngestReport, LearningObservation, LearningPipeline, LearningPlanReport,
    LearningPrediction, LearningQuery, LearningState, ModelMetrics, PromotionDecision,
    LEARNING_MODEL_VERSION, LEARNING_PROTOCOL_VERSION, LEARNING_SCHEMA_VERSION,
};
pub use lifecycle::{CommitDisposition, JobEvent, JobRecord, JobState, NewJob};
pub use noise_proxy::{
    estimate_with_mps_proxy, estimate_with_noise_proxy, rank_calibrations, CalibrationSnapshot,
    NoiseAwareRanking, NoiseProxyEstimate, NoiseProxyOptions,
};
pub use planner::{
    CandidateEvaluation, ExecutionPlan, PlanCounters, PlanProfile, PlanReservation,
    PlanStageProfile, Planner, PlannerCacheConfig, PlannerCacheStats,
};
pub use providers::{
    configured_registry, plan_provider, provider_status, provider_statuses, run_offline_provider,
    submit_provider, ProviderAuthorization, ProviderOfflineRun, ProviderRunOptions, ProviderStatus,
    RegistryWithProviders,
};
pub use qea::{
    build_qea, build_split_child_qea, classify_training_sources, reconcile_money, replay,
    InsertOutcome, ModelGate, ModelProvenance, ObservationStoreConfig, QeaAlternative, QeaDecision,
    QeaDriftStatus, QeaEvidenceSource, QeaInput, QeaMoney, QeaObservationStore, QeaProvenance,
    QeaQuality, QeaRecord, QeaReplay, QeaStage, QeaTimelineEvent, TrainingSetClassification,
    QEA_PROTOCOL_VERSION, QEA_SCHEMA_VERSION,
};
pub use quality::{evidence_for, QualityEvidence, QUALITY_SCHEMA_VERSION};
pub use request::{
    AllocationPolicy, BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy,
    ExecutionPolicy, ExecutionRequest, ExecutionScope, GraphOptions, HybridStageSpec,
    ObjectiveWeights, PlanObjective, POLICY_SCHEMA_VERSION,
};
pub use runtime::{BackendInfo, DoctorReport, PreparedJob, QrtRuntime, RunReport};
pub use split::{
    execute_split, plan_whole_shot_split, ChildExecution, ChildPlan, CompiledLayout,
    ParentSplitPlan, SplitExecution, SplitPlanInput,
};
pub use store::{JobSummary, RecoveryReport, Store};
pub use time::{now_unix, unix_to_rfc3339, Clock, SystemClock};
pub use workflow::{
    run_vqe_example, ClassicalTask, NodeValue, VqeIteration, VqeReport, Workflow, WorkflowNode,
    WorkflowNodeKind,
};
