//! Distributed placement: worker capability advertisement, hard constraints and
//! deterministic routing through the shared engine cost/planner model.
//!
//! All available distributed backends are local simulators (or explicitly
//! labelled mocks). Hardware/mock capabilities are rejected for remote
//! dispatch; only replay-safe local compute is ever retried.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use qrt_core::{BackendKind, Circuit, Limits, Result as CoreResult, RuntimeError};
use qrt_engine::backend::check_support;
use qrt_engine::capabilities::{BackendCapabilities, BackendMethod};
use qrt_engine::cost::CostModel;
use qrt_engine::request::{ExecutionModePolicy, ExecutionRequest, PlanObjective};

use crate::error::{DistError, DistResult};

pub const NODE_SCHEMA_VERSION: u32 = 1;
pub const MAX_NODE_ID_LEN: usize = 96;

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn is_safe_identifier(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && value != "."
        && value != ".."
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PlacementPolicy {
    #[serde(default)]
    pub require_gpu: bool,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub node_allowlist: Vec<String>,
    #[serde(default)]
    pub max_transfer_bytes: Option<u64>,
}

impl PlacementPolicy {
    pub fn validate(&self) -> DistResult<()> {
        if let Some(backend) = &self.backend {
            if !is_safe_identifier(backend, 128) {
                return Err(DistError::config("placement backend id is invalid"));
            }
        }
        if self.node_allowlist.len() > 64 {
            return Err(DistError::config("node allowlist is too large"));
        }
        let mut seen = BTreeSet::new();
        for node in &self.node_allowlist {
            if !is_safe_identifier(node, MAX_NODE_ID_LEN) {
                return Err(DistError::config("node allowlist entry is invalid"));
            }
            if !seen.insert(node.clone()) {
                return Err(DistError::config("node allowlist has duplicates"));
            }
        }
        if self.max_transfer_bytes == Some(0) {
            return Err(DistError::config("max_transfer_bytes must be positive"));
        }
        Ok(())
    }

    pub fn fingerprint_material(&self) -> DistResult<String> {
        Ok(serde_json::to_string(self)?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuAdvertisement {
    pub backend_id: String,
    pub method: BackendMethod,
    pub vendor: Option<String>,
    pub precision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendAdvertisement {
    pub capabilities: BackendCapabilities,
    pub available: bool,
    pub availability_reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeCapabilities {
    pub schema_version: u32,
    pub node_id: String,
    pub pid: u32,
    pub protocol_version: u32,
    pub runtime_version: String,
    pub cpu_threads: usize,
    pub max_concurrent: usize,
    pub limits: Limits,
    pub backends: Vec<BackendAdvertisement>,
    pub gpu: Option<GpuAdvertisement>,
    pub snapshot_unix: u64,
}

impl NodeCapabilities {
    pub fn validate(&self) -> DistResult<()> {
        if self.schema_version != NODE_SCHEMA_VERSION {
            return Err(DistError::capability(format!(
                "unsupported node capability schema {}",
                self.schema_version
            )));
        }
        if !is_safe_identifier(&self.node_id, MAX_NODE_ID_LEN) {
            return Err(DistError::capability("node id is invalid"));
        }
        if self.pid == 0 {
            return Err(DistError::capability("node pid must be positive"));
        }
        if self.max_concurrent == 0 || self.max_concurrent > 64 {
            return Err(DistError::capability(
                "node max_concurrent is outside 1..=64",
            ));
        }
        if self.backends.is_empty() {
            return Err(DistError::capability("node advertises no backends"));
        }
        let mut ids = BTreeSet::new();
        for backend in &self.backends {
            backend.capabilities.validate()?;
            if !ids.insert(backend.capabilities.id.clone()) {
                return Err(DistError::capability("duplicate backend advertisement"));
            }
            match backend.capabilities.kind {
                BackendKind::Simulator => {}
                BackendKind::Mock | BackendKind::Hardware => {
                    return Err(DistError::capability(
                        "distributed dispatch only accepts replay-safe local simulator backends",
                    ))
                }
            }
        }
        if let Some(gpu) = &self.gpu {
            let matches = self.backends.iter().any(|b| {
                b.available
                    && b.capabilities.id == gpu.backend_id
                    && b.capabilities
                        .methods
                        .contains(&BackendMethod::CudaStateVector)
            });
            if !matches {
                return Err(DistError::capability(
                    "GPU advertisement does not match an available CUDA backend",
                ));
            }
        }
        Ok(())
    }

    pub fn capabilities_sha256(&self) -> DistResult<String> {
        Ok(sha256_hex(&serde_json::to_vec(self)?))
    }

    pub fn available_backends(&self) -> Vec<&BackendAdvertisement> {
        self.backends.iter().filter(|b| b.available).collect()
    }

    pub fn find_backend(&self, id: &str) -> Option<&BackendAdvertisement> {
        self.backends.iter().find(|b| b.capabilities.id == id)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    pub capabilities: NodeCapabilities,
    pub online: bool,
    pub last_seen_unix: u64,
    pub inflight: usize,
    pub last_dispatch_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementCandidate {
    pub node_id: String,
    pub backend: String,
    pub method: BackendMethod,
    pub memory_bytes: u64,
    pub estimated_cpu_seconds: f64,
    pub estimated_queue_seconds: Option<f64>,
    pub estimated_cost_microusd: Option<u64>,
    pub transfer_bytes: u64,
    pub score: f64,
    pub reason: String,
}

pub struct RouteRequest<'a> {
    pub policy: &'a PlacementPolicy,
    pub circuit: &'a Circuit,
    pub request: &'a ExecutionRequest,
    pub nodes: &'a [NodeView],
    pub now_unix: u64,
    pub payload_bytes: u64,
    pub preferred_node: Option<&'a str>,
}

pub fn route(req: RouteRequest<'_>) -> DistResult<PlacementCandidate> {
    req.policy.validate()?;
    if req.request.policy.mode == ExecutionModePolicy::Hardware {
        return Err(DistError::capability(
            "distributed execution refuses hardware mode; no provider dispatch exists",
        ));
    }
    let bound = req.circuit.bind(&req.request.bindings)?;
    let explicit_request_backend = req.request.backend.id().map(str::to_string);
    if let (Some(forced), Some(policy_backend)) = (
        explicit_request_backend.as_deref(),
        req.policy.backend.as_deref(),
    ) {
        if forced != policy_backend {
            return Err(DistError::config(
                "placement backend conflicts with the request backend selection",
            ));
        }
    }
    let explicit_backend = req
        .policy
        .backend
        .clone()
        .or_else(|| explicit_request_backend.clone());
    let mut candidates: Vec<PlacementCandidate> = Vec::new();
    let mut rejections: Vec<String> = Vec::new();
    let model = CostModel::default();
    for node in req.nodes {
        if !node.online {
            rejections.push(format!("{}: offline", node.capabilities.node_id));
            continue;
        }
        if node.capabilities.snapshot_unix == 0 {
            rejections.push(format!(
                "{}: missing capability snapshot",
                node.capabilities.node_id
            ));
            continue;
        }
        if !req.policy.node_allowlist.is_empty()
            && !req
                .policy
                .node_allowlist
                .iter()
                .any(|id| id == &node.capabilities.node_id)
        {
            rejections.push(format!(
                "{}: not in node allowlist",
                node.capabilities.node_id
            ));
            continue;
        }
        if let Some(max) = req.policy.max_transfer_bytes {
            if req.payload_bytes > max {
                rejections.push(format!(
                    "{}: payload {} exceeds transfer cap {}",
                    node.capabilities.node_id, req.payload_bytes, max
                ));
                continue;
            }
        }
        for backend in node.capabilities.available_backends() {
            let caps = &backend.capabilities;
            if let Some(forced) = &explicit_backend {
                if &caps.id != forced {
                    continue;
                }
            }
            if req.policy.require_gpu && !caps.methods.contains(&BackendMethod::CudaStateVector) {
                continue;
            }
            if req.policy.require_gpu && node.capabilities.gpu.is_none() {
                continue;
            }
            if caps.is_stale(req.now_unix) {
                rejections.push(format!(
                    "{}:{}: stale capability snapshot",
                    node.capabilities.node_id, caps.id
                ));
                continue;
            }
            match check_support(caps, &bound, req.request, &req.node_limits(node)) {
                Ok(()) => {}
                Err(e) => {
                    rejections.push(format!(
                        "{}:{}: {}",
                        node.capabilities.node_id, caps.id, e.message
                    ));
                    continue;
                }
            }
            let estimate = match model.estimate(&bound, req.request, caps, &req.node_limits(node)) {
                Ok(estimate) => estimate,
                Err(e) => {
                    rejections.push(format!(
                        "{}:{}: {}",
                        node.capabilities.node_id, caps.id, e.message
                    ));
                    continue;
                }
            };
            let memory = estimate.state_bytes.or(estimate.tableau_bytes).unwrap_or(0);
            if memory > req.request.policy.memory_budget(&req.node_limits(node)) {
                rejections.push(format!(
                    "{}:{}: memory estimate {} exceeds request budget",
                    node.capabilities.node_id, caps.id, memory
                ));
                continue;
            }
            if let Some(cost_cap) = req.request.policy.max_provider_cost_microusd {
                if estimate.estimated_cost_microusd.unwrap_or(u64::MAX) > cost_cap {
                    rejections.push(format!(
                        "{}:{}: cost estimate exceeds cap",
                        node.capabilities.node_id, caps.id
                    ));
                    continue;
                }
            }
            if let Some(deadline) = req.request.policy.max_wall_seconds {
                let total = estimate.estimated_queue_seconds.unwrap_or(0.0)
                    + estimate.estimated_cpu_seconds;
                if total > deadline as f64 {
                    rejections.push(format!(
                        "{}:{}: estimated wall time exceeds deadline",
                        node.capabilities.node_id, caps.id
                    ));
                    continue;
                }
            }
            let transfer_penalty = req.payload_bytes as f64 / (1024.0 * 1024.0) * 0.01;
            let load_penalty = node.inflight as f64 * 0.05;
            let base = match req.request.policy.objective {
                PlanObjective::MinTime
                | PlanObjective::MaxPerformance
                | PlanObjective::Balanced
                | PlanObjective::MaxAccuracy
                | PlanObjective::Custom => {
                    // Distributed placement retains the legacy single-node
                    // latency heuristic. The engine Smart Router owns the full
                    // multi-objective policy; only cost-primary requests use a
                    // different distributed scoring dimension.
                    estimate.estimated_queue_seconds.unwrap_or(0.0) + estimate.estimated_cpu_seconds
                }
                PlanObjective::MinCost => {
                    estimate.estimated_cost_microusd.unwrap_or(0) as f64 / 1_000_000.0
                }
            };
            let preference_penalty =
                if req.preferred_node == Some(node.capabilities.node_id.as_str()) {
                    0.0
                } else {
                    0.002
                };
            let fair_penalty = node.last_dispatch_seq as f64 * 1e-9;
            candidates.push(PlacementCandidate {
                node_id: node.capabilities.node_id.clone(),
                backend: caps.id.clone(),
                method: estimate.method,
                memory_bytes: memory,
                estimated_cpu_seconds: estimate.estimated_cpu_seconds,
                estimated_queue_seconds: estimate.estimated_queue_seconds,
                estimated_cost_microusd: estimate.estimated_cost_microusd,
                transfer_bytes: req.payload_bytes,
                score: base + transfer_penalty + load_penalty + preference_penalty + fair_penalty,
                reason: format!(
                    "hard constraints satisfied; objective={:?}; inflight={}; transfer_bytes={}",
                    req.request.policy.objective, node.inflight, req.payload_bytes
                ),
            });
        }
    }
    candidates
        .into_iter()
        .min_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.node_id.cmp(&b.node_id))
                .then_with(|| a.backend.cmp(&b.backend))
        })
        .ok_or_else(|| {
            let detail = if rejections.is_empty() {
                "no online node advertises a usable backend".to_string()
            } else {
                rejections.join("; ")
            };
            let kind_hint = if req.policy.require_gpu
                || explicit_backend
                    .as_deref()
                    .is_some_and(|b| b.contains("gpu"))
            {
                "no node advertises the required real GPU backend; refusing silent CPU downgrade"
            } else {
                "no eligible distributed node"
            };
            DistError::unavailable(kind_hint)
                .with_detail("placement", detail.chars().take(2000).collect::<String>())
        })
}

impl RouteRequest<'_> {
    fn node_limits(&self, node: &NodeView) -> Limits {
        node.capabilities.limits
    }
}

pub fn sha256_hex_str(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

pub fn core_error_to_dist(error: RuntimeError) -> DistError {
    error.into()
}

pub fn check_payload_checksum(expected: &str, bytes: &[u8]) -> DistResult<String> {
    let actual = sha256_hex(bytes);
    if actual != expected {
        return Err(DistError::corruption("payload checksum mismatch")
            .with_detail("expected", expected.to_string())
            .with_detail("actual", actual));
    }
    Ok(actual)
}

pub fn core_support(
    caps: &BackendCapabilities,
    circuit: &Circuit,
    request: &ExecutionRequest,
    limits: &Limits,
) -> CoreResult<()> {
    check_support(caps, circuit, request, limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::DistErrorKind;
    use qrt_core::Gate;
    use qrt_engine::capabilities::BackendCapabilities;
    use qrt_engine::request::DesiredResult;

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    fn node(node_id: &str, caps: BackendCapabilities, gpu: bool) -> NodeView {
        NodeView {
            capabilities: NodeCapabilities {
                schema_version: NODE_SCHEMA_VERSION,
                node_id: node_id.to_string(),
                pid: 100,
                protocol_version: crate::protocol::PROTOCOL_VERSION,
                runtime_version: "test".to_string(),
                cpu_threads: 4,
                max_concurrent: 1,
                limits: Limits::small_for_tests(),
                backends: vec![BackendAdvertisement {
                    capabilities: caps,
                    available: true,
                    availability_reason: "available".to_string(),
                }],
                gpu: gpu.then(|| GpuAdvertisement {
                    backend_id: "local-gpu-statevector".to_string(),
                    method: BackendMethod::CudaStateVector,
                    vendor: Some("nvidia".to_string()),
                    precision: "f64".to_string(),
                }),
                snapshot_unix: 1,
            },
            online: true,
            last_seen_unix: 1,
            inflight: 0,
            last_dispatch_seq: 0,
        }
    }

    fn cpu_node(node_id: &str) -> NodeView {
        node(
            node_id,
            BackendCapabilities::local_statevector(1, &Limits::small_for_tests(), false),
            false,
        )
    }

    fn gpu_node(node_id: &str) -> NodeView {
        let mut caps = BackendCapabilities::local_statevector(1, &Limits::small_for_tests(), false);
        caps.id = "local-gpu-statevector".to_string();
        caps.methods = vec![BackendMethod::CudaStateVector];
        node(node_id, caps, true)
    }

    fn request() -> ExecutionRequest {
        ExecutionRequest::new(DesiredResult::Counts { shots: 64 })
    }

    #[test]
    fn gpu_requirement_never_downgrades_to_cpu() {
        let nodes = vec![cpu_node("cpu-1")];
        let err = route(RouteRequest {
            policy: &PlacementPolicy {
                require_gpu: true,
                ..PlacementPolicy::default()
            },
            circuit: &bell(),
            request: &request(),
            nodes: &nodes,
            now_unix: 2,
            payload_bytes: 100,
            preferred_node: None,
        })
        .unwrap_err();
        assert_eq!(err.kind, DistErrorKind::Unavailable);
        assert!(err.message.contains("GPU"));
    }

    #[test]
    fn gpu_requirement_selects_only_real_gpu_advertisement() {
        let nodes = vec![cpu_node("cpu-1"), gpu_node("gpu-1")];
        let candidate = route(RouteRequest {
            policy: &PlacementPolicy {
                require_gpu: true,
                ..PlacementPolicy::default()
            },
            circuit: &bell(),
            request: &request(),
            nodes: &nodes,
            now_unix: 2,
            payload_bytes: 100,
            preferred_node: None,
        })
        .unwrap();
        assert_eq!(candidate.node_id, "gpu-1");
        assert_eq!(candidate.backend, "local-gpu-statevector");
        assert_eq!(candidate.method, BackendMethod::CudaStateVector);
    }

    #[test]
    fn explicit_missing_backend_is_typed_failure_not_fallback() {
        let nodes = vec![cpu_node("cpu-1")];
        let mut req = request();
        req.backend = qrt_engine::BackendSelection::Id {
            id: "local-gpu-statevector".to_string(),
        };
        let err = route(RouteRequest {
            policy: &PlacementPolicy::default(),
            circuit: &bell(),
            request: &req,
            nodes: &nodes,
            now_unix: 2,
            payload_bytes: 100,
            preferred_node: None,
        })
        .unwrap_err();
        assert_eq!(err.kind, DistErrorKind::Unavailable);
    }

    #[test]
    fn node_allowlist_is_a_hard_constraint() {
        let nodes = vec![cpu_node("cpu-1"), cpu_node("cpu-2")];
        let candidate = route(RouteRequest {
            policy: &PlacementPolicy {
                node_allowlist: vec!["cpu-2".to_string()],
                ..PlacementPolicy::default()
            },
            circuit: &bell(),
            request: &request(),
            nodes: &nodes,
            now_unix: 2,
            payload_bytes: 100,
            preferred_node: None,
        })
        .unwrap();
        assert_eq!(candidate.node_id, "cpu-2");
    }
}
