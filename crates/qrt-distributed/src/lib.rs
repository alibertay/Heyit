//! QRT distributed runtime: durable queue, mTLS worker protocol, supervisor,
//! capability-aware CPU/GPU placement and fault-tolerant recovery.

pub mod certs;
pub mod client;
pub mod coordinator;
pub mod error;
pub mod job;
pub mod placement;
pub mod protocol;
pub mod split;
pub mod store;
pub mod supervisor;
pub mod tls;
pub mod worker;

pub(crate) fn time_now() -> u64 {
    qrt_engine::time::now_unix()
}

pub use error::{DistError, DistErrorKind, DistResult};
pub use job::{
    AttemptState, CommitDecision, JobAssignment, JobPayload, JobState, JobSummary, RecoveryStatus,
    StoredJob, SubmitOutcome, WorkerResult,
};
pub use placement::{
    route, BackendAdvertisement, GpuAdvertisement, NodeCapabilities, NodeView, PlacementCandidate,
    PlacementPolicy, RouteRequest,
};
pub use protocol::{HealthReport, Message, MetricsReport, Role, PROTOCOL_VERSION};
pub use split::{
    child_status, dispatch_split_batch, local_identity, ChildDispatchOutcome, SplitBatch,
    SplitChild, SplitDispatchOutcome, SplitRevision,
};
pub use store::{DurableEvent, NodeRecord, QueueCounts, Store, StoreConfig, StoreCounters};
pub use tls::{ClientTls, ServerTls, TlsPaths, TrustFile, TrustPolicy};
