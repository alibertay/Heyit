//! HR212 graph cost/latency calibration from actual local traces.

use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::adaptive_cost::{CalibratedCostModel, CostQuery, CostStatus, CostTraceSet};
use qrt_engine::backend::{LocalStateVectorBackend, Registry};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::DatasetSplit;
use qrt_engine::{ExecutionRequest, QrtRuntime};

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn runtime(limits: Limits) -> QrtRuntime {
    QrtRuntime::from_parts(
        limits,
        Registry::new(vec![Arc::new(
            LocalStateVectorBackend::new(limits, qrt_engine::now_unix()).unwrap(),
        ) as Arc<dyn qrt_engine::Backend>])
        .unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    )
}

#[test]
fn actual_graph_traces_fit_a_versioned_calibration_model_with_holdout() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let circuit = bell();
    let mut traces = Vec::new();
    for (index, shots) in [64u64, 96, 128, 160, 192, 256].into_iter().enumerate() {
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
        request.policy.allocation = AllocationPolicy::Split;
        request.policy.backend_allowlist = vec!["local-statevector".to_string()];
        request.graph.min_distinct_targets = Some(1);
        request.graph.max_distinct_targets = Some(1);
        request.seed = Some(100 + index as u64);
        let execution = runtime.run_graph(&circuit, &request).unwrap();
        let split = match index {
            0..=2 => DatasetSplit::Train,
            3..=4 => DatasetSplit::Validation,
            _ => DatasetSplit::Holdout,
        };
        let mut produced = qrt_engine::graph_cost_traces(&circuit, &execution, split).unwrap();
        assert!(!produced.is_empty());
        traces.append(&mut produced);
    }
    assert!(traces.iter().all(|trace| trace.measured_seconds >= 0.0));
    assert!(traces.iter().all(|trace| trace.shots > 0));
    assert!(traces
        .iter()
        .all(|trace| trace.source == qrt_engine::CostSource::ActualLocal));

    let observed = qrt_engine::now_unix();
    let set = CostTraceSet {
        schema_version: qrt_engine::COST_TRACE_SCHEMA_VERSION,
        generated_utc: qrt_engine::unix_to_rfc3339(observed),
        provenance: "hr2 graph execution local traces".to_string(),
        environment: serde_json::json!({"host": "local", "provider_calls": 0}),
        skipped: Vec::new(),
        traces: traces.clone(),
    };
    let (model, report) = CalibratedCostModel::fit(&set, 86_400 * 365, observed).unwrap();
    assert_eq!(report.model_version, qrt_engine::COST_MODEL_VERSION);
    assert!(!report.groups.is_empty());

    let sample = traces
        .iter()
        .find(|trace| trace.split == DatasetSplit::Train)
        .unwrap();
    let prediction = model
        .predict(&CostQuery {
            workload_family: sample.workload_family.clone(),
            backend: sample.backend.clone(),
            method: sample.method.clone(),
            qubits: sample.qubits,
            gates: sample.gates,
            terms: 1,
            shots: sample.shots,
            now_unix: observed,
        })
        .unwrap();
    assert!(matches!(
        prediction.status,
        CostStatus::Measured | CostStatus::Calibrated | CostStatus::CalibrationInsufficient
    ));
    assert!(prediction
        .seconds
        .map(|seconds| seconds.is_finite())
        .unwrap_or(true));

    let ood = model
        .predict(&CostQuery {
            workload_family: "unknown/family".to_string(),
            backend: "not-a-backend".to_string(),
            method: "not-a-method".to_string(),
            qubits: 30,
            gates: 10_000,
            terms: 1,
            shots: 100,
            now_unix: observed,
        })
        .unwrap();
    assert!(matches!(
        ood.status,
        CostStatus::OutOfDistribution | CostStatus::Unknown | CostStatus::Unsupported
    ));
}
