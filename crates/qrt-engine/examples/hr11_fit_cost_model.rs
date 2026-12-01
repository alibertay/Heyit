//! HR11 conformal cost-model fit over the measured local HR11 traces. Prints a
//! JSON report with holdout coverage, Wilson bounds, OOD/stale probes and model
//! provenance. The holdout split is read but never used for fitting or
//! calibration.

use std::path::PathBuf;

use qrt_engine::{CalibratedCostModel, CostQuery, CostTraceSet};
use serde_json::json;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .map(PathBuf::from)
        .expect("usage: hr11_fit_cost_model <trace-set.json>");
    let text = std::fs::read_to_string(&path).expect("read trace set");
    let traces: CostTraceSet = serde_json::from_str(&text).expect("parse trace set");
    traces.validate().expect("valid trace set");
    let observed_unix = traces
        .traces
        .iter()
        .map(|trace| trace.timestamp_unix)
        .max()
        .unwrap_or(0)
        .saturating_add(60);
    let max_age_seconds = 86_400 * 30;
    let (model, report) =
        CalibratedCostModel::fit(&traces, max_age_seconds, observed_unix).expect("fit");

    let mut holdout_probes = Vec::new();
    for trace in traces
        .traces
        .iter()
        .filter(|trace| trace.split == qrt_engine::adaptive_eval::DatasetSplit::Holdout)
    {
        let prediction = model
            .predict(&CostQuery {
                workload_family: trace.workload_family.clone(),
                backend: trace.backend.clone(),
                method: trace.method.clone(),
                qubits: trace.qubits,
                gates: trace.gates,
                terms: trace.terms,
                shots: trace.shots,
                now_unix: observed_unix,
            })
            .expect("predict");
        holdout_probes.push(json!({
            "family": trace.workload_family,
            "status": prediction.status,
            "measured_seconds": trace.measured_seconds,
            "predicted_seconds": prediction.seconds,
            "interval_seconds": prediction.interval_seconds,
            "interval_method": prediction.interval_method,
            "calibration_samples": prediction.calibration_samples,
            "cost_microusd": prediction.cost_microusd,
        }));
    }

    let representative = traces
        .traces
        .iter()
        .find(|trace| trace.split == qrt_engine::adaptive_eval::DatasetSplit::Train)
        .expect("a training trace");
    let base_query = CostQuery {
        workload_family: representative.workload_family.clone(),
        backend: representative.backend.clone(),
        method: representative.method.clone(),
        qubits: representative.qubits,
        gates: representative.gates,
        terms: representative.terms,
        shots: representative.shots,
        now_unix: observed_unix,
    };
    let ood = model
        .predict(&CostQuery {
            qubits: 40,
            workload_family: "unseen-ood-family".to_string(),
            ..base_query.clone()
        })
        .expect("ood");
    let clock_skew = model
        .predict(&CostQuery {
            now_unix: observed_unix.saturating_sub(10),
            ..base_query.clone()
        })
        .expect("skew");
    let unknown = model
        .predict(&CostQuery {
            method: "quantum-teleportation".to_string(),
            ..base_query
        })
        .expect("unknown");

    let output = json!({
        "schema": "qrt-hr11-calibration/1",
        "trace_set_sha256": qrt_core::hash_bytes(text.as_bytes()),
        "trace_path": path.file_name().and_then(|value| value.to_str()).unwrap_or("trace-set.json"),
        "trace_counts": {
            "train": report.train_samples,
            "calibration_validation": report.validation_samples,
            "holdout": report.holdout_samples,
            "non_actual": report.non_actual_traces,
        },
        "report": report,
        "supported_methods": model.supported_methods(),
        "holdout_probes": holdout_probes,
        "probes": {
            "ood": {
                "status": ood.status,
                "seconds": ood.seconds,
                "interval_seconds": ood.interval_seconds,
                "notes": ood.notes,
            },
            "clock_skew": {
                "status": clock_skew.status,
                "seconds": clock_skew.seconds,
                "notes": clock_skew.notes,
            },
            "unknown_method": {
                "status": unknown.status,
                "seconds": unknown.seconds,
                "notes": unknown.notes,
            }
        },
        "limitations": [
            "This model predicts warm local job wall time, not provider queue or hardware latency.",
            "Conformal marginal coverage requires exchangeability between calibration and holdout; family/time shift is reported and OOD queries are refused.",
            "No calibrated hardware-fidelity claim is made."
        ]
    });
    println!("{}", serde_json::to_string_pretty(&output).expect("json"));
}
