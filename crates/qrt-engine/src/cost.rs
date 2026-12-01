//! Transparent heuristic resource and cost estimation. Estimates are labeled
//! as heuristic, use explicit units, and never invent provider prices. Cost
//! information comes only from the capability snapshot.

use serde::{Deserialize, Serialize};

use qrt_core::{CancelToken, Circuit, Limits, Result, RuntimeError};

use crate::capabilities::{BackendCapabilities, BackendMethod};
use crate::request::{DesiredResult, ExecutionRequest};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceEstimate {
    pub model_version: String,
    pub method: BackendMethod,
    pub qubits: usize,
    pub state_bytes: Option<u64>,
    pub tableau_bytes: Option<u64>,
    pub shots_reserved: u64,
    pub estimated_queue_seconds: Option<f64>,
    pub estimated_cpu_seconds: f64,
    pub estimated_cost_microusd: Option<u64>,
    pub uncertainty: String,
}

#[derive(Debug, Clone)]
pub struct CostModel {
    pub ns_per_statevector_amplitude_gate: f64,
    pub ns_per_sampled_bit: f64,
    pub ns_per_stabilizer_gate_qubit_sq: f64,
    pub ns_per_stabilizer_measurement_qubit_sq: f64,
    pub fixed_overhead_seconds: f64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            ns_per_statevector_amplitude_gate: 6.0,
            ns_per_sampled_bit: 12.0,
            ns_per_stabilizer_gate_qubit_sq: 2.5,
            ns_per_stabilizer_measurement_qubit_sq: 5.0,
            fixed_overhead_seconds: 0.001,
        }
    }
}

impl CostModel {
    pub fn version(&self) -> &'static str {
        "qrt-heuristic-cost-v1"
    }

    /// Semantic fingerprint of the tunable coefficients. The planner cache
    /// includes this so mutating `Planner::model` can never reuse estimates
    /// produced by a different model.
    pub fn fingerprint(&self) -> String {
        let payload = serde_json::json!({
            "version": self.version(),
            "ns_per_statevector_amplitude_gate": self.ns_per_statevector_amplitude_gate,
            "ns_per_sampled_bit": self.ns_per_sampled_bit,
            "ns_per_stabilizer_gate_qubit_sq": self.ns_per_stabilizer_gate_qubit_sq,
            "ns_per_stabilizer_measurement_qubit_sq": self.ns_per_stabilizer_measurement_qubit_sq,
            "fixed_overhead_seconds": self.fixed_overhead_seconds,
        });
        qrt_core::hash_bytes(payload.to_string().as_bytes())
    }

    pub fn estimate(
        &self,
        circuit: &Circuit,
        request: &ExecutionRequest,
        caps: &BackendCapabilities,
        limits: &Limits,
    ) -> Result<ResourceEstimate> {
        circuit.validate(limits)?;
        request.validate(limits)?;
        caps.validate()?;
        let method = caps
            .methods
            .first()
            .copied()
            .ok_or_else(|| RuntimeError::internal("capability has no method"))?;
        let n = circuit.qubits;
        let shots = request.reserved_shots();
        let instructions = circuit.instructions.len() as f64;
        let terms = match &request.desired {
            DesiredResult::Expectation { observable, .. } => observable.terms.len(),
            _ => 1,
        };
        let is_expectation = matches!(request.desired, DesiredResult::Expectation { .. });
        let exact = matches!(
            request.desired,
            DesiredResult::Expectation {
                estimation: crate::request::EstimationMode::Exact,
                ..
            }
        );

        let (state_bytes, tableau_bytes, cpu_seconds) = match method {
            BackendMethod::Stabilizer => {
                let tableau = (n as u64)
                    .checked_mul(n as u64)
                    .and_then(|v| v.checked_mul(2))
                    .and_then(|v| v.checked_add(n as u64 * 8));
                let gate_per_shot =
                    instructions * (n as f64).powi(2) * self.ns_per_stabilizer_gate_qubit_sq;
                let measurement_per_shot = circuit
                    .instructions
                    .iter()
                    .filter(|i| matches!(i.op, qrt_core::Op::Measure { .. }))
                    .count() as f64
                    * (n as f64).powi(2)
                    * self.ns_per_stabilizer_measurement_qubit_sq;
                let total_ns = gate_per_shot * shots.max(1) as f64
                    + measurement_per_shot * shots.max(1) as f64;
                (None, tableau, self.fixed_overhead_seconds + total_ns / 1e9)
            }
            BackendMethod::ReferenceStateVector
            | BackendMethod::OptimizedStateVector
            | BackendMethod::MockStateVector
            | BackendMethod::ProviderStateVector
            | BackendMethod::AerNoise
            | BackendMethod::AerMps
            | BackendMethod::AerStateVector
            | BackendMethod::CudaStateVector
            | BackendMethod::CudaqStateVector => {
                let state = limits.state_vector_bytes(n);
                let factor = if matches!(method, BackendMethod::ReferenceStateVector) {
                    2.5
                } else {
                    1.0
                };
                let amplitudes = if n < 63 {
                    2f64.powi(n as i32)
                } else {
                    f64::INFINITY
                };
                let preparations = if is_expectation { terms as f64 } else { 1.0 };
                let gate_ns = preparations
                    * instructions
                    * amplitudes
                    * self.ns_per_statevector_amplitude_gate
                    * factor;
                let sampling_events = if exact {
                    0.0
                } else if is_expectation {
                    shots as f64 * terms as f64
                } else {
                    shots as f64
                };
                let sampling_ns = sampling_events * n.max(1) as f64 * self.ns_per_sampled_bit;
                (
                    state,
                    None,
                    self.fixed_overhead_seconds + (gate_ns + sampling_ns) / 1e9,
                )
            }
        };
        let queue = if caps.queue.known {
            caps.queue.estimate_seconds
        } else {
            None
        };
        let cost = caps.estimated_cost(shots);
        Ok(ResourceEstimate {
            model_version: self.version().to_string(),
            method,
            qubits: n,
            state_bytes,
            tableau_bytes,
            shots_reserved: shots,
            estimated_queue_seconds: queue,
            estimated_cpu_seconds: cpu_seconds,
            estimated_cost_microusd: cost.map(|c| c.0),
            uncertainty:
                "Heuristic model, uncalibrated v1: expect up to ~3x error for CPU time; memory estimates are conservative; provider cost is taken only from the dated capability snapshot."
                    .to_string(),
        })
    }
}

/// Small helper for callers that want to abort a long estimate/planning loop.
pub fn cancelled(cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(RuntimeError::cancelled("operation cancelled"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::BackendCapabilities;
    use crate::request::{DesiredResult, EstimationMode, ExecutionRequest};
    use qrt_core::{Gate, PauliSum};

    fn circuit(n: usize, gates: usize) -> Circuit {
        let mut c = Circuit::new(n, n);
        for i in 0..gates {
            c.add_gate(Gate::H, &[i % n]).unwrap();
        }
        c.measure_all().unwrap();
        c
    }

    #[test]
    fn statevector_estimates_scale_with_shots_and_qubits() {
        let model = CostModel::default();
        let caps = BackendCapabilities::local_statevector(1, &Limits::default(), true);
        let small = ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
        let c4 = circuit(4, 8);
        let c8 = circuit(8, 8);
        let a = model
            .estimate(&c4, &small, &caps, &Limits::default())
            .unwrap();
        let b = model
            .estimate(&c8, &small, &caps, &Limits::default())
            .unwrap();
        assert!(b.estimated_cpu_seconds > a.estimated_cpu_seconds);
        assert_eq!(a.state_bytes, Limits::default().state_vector_bytes(4));
        let mut more_shots = small.clone();
        more_shots.desired = DesiredResult::Counts { shots: 10_000 };
        let d = model
            .estimate(&c4, &more_shots, &caps, &Limits::default())
            .unwrap();
        assert!(d.estimated_cpu_seconds > a.estimated_cpu_seconds);
        assert_eq!(a.estimated_cost_microusd, Some(0));
    }

    #[test]
    fn unknown_provider_cost_stays_unknown() {
        let model = CostModel::default();
        let mut caps = BackendCapabilities::mock(1, 5, 0.0, 8, 1000);
        caps.cost.per_shot_microusd = None;
        let req = ExecutionRequest::new(DesiredResult::Counts { shots: 100 });
        let est = model
            .estimate(&circuit(2, 2), &req, &caps, &Limits::default())
            .unwrap();
        assert_eq!(est.estimated_cost_microusd, None);
    }

    #[test]
    fn adaptive_reservation_uses_max_shots() {
        let model = CostModel::default();
        let caps = BackendCapabilities::local_statevector(1, &Limits::default(), true);
        let req = ExecutionRequest::new(DesiredResult::Expectation {
            observable: PauliSum::parse("Z", 1, None).unwrap(),
            estimation: EstimationMode::Adaptive {
                epsilon: 0.05,
                confidence: 0.95,
                max_shots: 5000,
                min_shots: 100,
                max_looks: 8,
            },
        });
        let est = model
            .estimate(&Circuit::new(1, 0), &req, &caps, &Limits::default())
            .unwrap();
        assert_eq!(est.shots_reserved, 5000);
    }

    #[test]
    fn stabilizer_method_is_selected_from_capabilities() {
        let model = CostModel::default();
        let caps = BackendCapabilities::local_stabilizer(1, &Limits::default());
        let req = ExecutionRequest::new(DesiredResult::Counts { shots: 10 });
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        let est = model.estimate(&c, &req, &caps, &Limits::default()).unwrap();
        assert_eq!(est.method, BackendMethod::Stabilizer);
        assert!(est.tableau_bytes.is_some());
    }
}
