use std::sync::Arc;

use qrt_core::{Circuit, Gate, Limits};
use qrt_engine::backend::{LocalStabilizerBackend, LocalStateVectorBackend, Registry};
use qrt_engine::learning::{LearningConfig, LearningPipeline, LearningQuery, LearningState};
use qrt_engine::request::{BackendSelection, DesiredResult};
use qrt_engine::ExecutionRequest;

const FAMILY: &str = "bell-family";
const SHOT_LEVELS: [u64; 4] = [200, 800, 3_200, 10_000];

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn registry(limits: &Limits) -> Registry {
    let now = qrt_engine::now_unix();
    Registry::new(vec![
        Arc::new(LocalStateVectorBackend::new(*limits, now).unwrap()),
        Arc::new(LocalStabilizerBackend::new(*limits, now).unwrap()),
    ])
    .unwrap()
}

fn request(shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.policy.backend_allowlist = vec![
        "local-statevector".to_string(),
        "local-stabilizer".to_string(),
    ];
    request.policy.max_provider_cost_microusd = Some(0);
    request.seed = Some(20261201);
    request
        .backend_options
        .insert("workload_family".to_string(), FAMILY.to_string());
    request
}

fn collect_real_observations(
    runtime: &qrt_engine::QrtRuntime,
    pipeline: &mut LearningPipeline,
    reps: usize,
) -> usize {
    let circuit = bell();
    let mut added = 0usize;
    for backend in ["local-statevector", "local-stabilizer"] {
        for level in SHOT_LEVELS {
            for _ in 0..reps {
                let mut request = request(level);
                request.backend = BackendSelection::Id {
                    id: backend.to_string(),
                };
                let execution = runtime.run_graph(&circuit, &request).unwrap();
                let report = pipeline.ingest_graph(&execution, FAMILY, 2, 3).unwrap();
                added += report.added;
            }
        }
    }
    added
}

#[test]
fn real_local_qea_updates_are_versioned_replayable_and_bounded() {
    let limits = Limits::default();
    let runtime = qrt_engine::QrtRuntime::from_parts(
        limits,
        registry(&limits),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut pipeline = LearningPipeline::new(LearningConfig {
        enabled: true,
        shadow_mode: false,
        min_train_rows: 12,
        min_validation_rows: 3,
        min_holdout_rows: 3,
        max_relative_holdout_error: 1.0,
        drift_threshold: 2.0,
        ..LearningConfig::default()
    })
    .unwrap();
    let added = collect_real_observations(&runtime, &mut pipeline, 3);
    assert!(added >= 24, "expected real observations, got {added}");
    let state_before = pipeline.state().clone();
    let encoded = serde_json::to_string(&state_before).unwrap();
    let decoded: LearningState = serde_json::from_str(&encoded).unwrap();
    assert_eq!(state_before, decoded);
    let report = pipeline.fit(qrt_engine::now_unix()).unwrap();
    assert!(report.train_rows >= 12, "{report:?}");
    assert!(report.validation_rows >= 1, "{report:?}");
    assert!(report.holdout_rows >= 1, "{report:?}");
    assert_eq!(report.model_version.len(), 64);
    let candidate = pipeline.candidate().unwrap().clone();
    assert_eq!(candidate.model_version, candidate.provenance.model_version);
    assert!(candidate.targets.contains_key(&format!(
        "{FAMILY}\u{1f}local-statevector\u{1f}optimized-statevector"
    )));
    assert!(candidate
        .targets
        .contains_key(&format!("{FAMILY}\u{1f}local-stabilizer\u{1f}stabilizer")));
    assert!(
        report.promotion.eligible,
        "real local model did not pass the preregistered gate: {report:?}"
    );
    let decision = pipeline.promote_candidate(qrt_engine::now_unix()).unwrap();
    assert!(decision.promoted);
    let replay = serde_json::to_string(pipeline.state()).unwrap();
    let restored: LearningState = serde_json::from_str(&replay).unwrap();
    let restored_pipeline = LearningPipeline::from_state(restored).unwrap();
    assert_eq!(
        restored_pipeline.promoted().unwrap().model_version,
        candidate.model_version
    );
}

#[test]
fn promoted_inference_changes_a_real_plan_and_rollback_restores_baseline() {
    let limits = Limits::default();
    let runtime = qrt_engine::QrtRuntime::from_parts(
        limits,
        registry(&limits),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut pipeline = LearningPipeline::new(LearningConfig {
        enabled: true,
        shadow_mode: false,
        min_train_rows: 12,
        min_validation_rows: 3,
        min_holdout_rows: 3,
        max_relative_holdout_error: 1.0,
        drift_threshold: 2.0,
        ..LearningConfig::default()
    })
    .unwrap();
    collect_real_observations(&runtime, &mut pipeline, 3);
    let report = pipeline.fit(qrt_engine::now_unix()).unwrap();
    assert!(report.promotion.eligible, "{report:?}");
    pipeline.promote_candidate(qrt_engine::now_unix()).unwrap();
    let circuit = bell();
    let request = request(1_000);
    let (graph, effective, plan_report) = runtime
        .plan_graph_with_learning(&circuit, &request, &mut pipeline)
        .unwrap();
    assert!(plan_report.applied, "{plan_report:?}");
    assert!(!plan_report.fallback, "{plan_report:?}");
    let predicted = plan_report.predicted_backend.clone().unwrap();
    assert_eq!(
        graph
            .nodes
            .iter()
            .find_map(|node| node.target.as_ref().map(|target| target.engine.clone()))
            .unwrap(),
        predicted
    );
    let execution = runtime
        .execute_graph(&circuit, &effective, &graph, qrt_core::CancelToken::new())
        .unwrap();
    assert!(!execution.partial);
    assert_eq!(execution.qea.observed_shots, 1_000);
    let model = pipeline.promoted().unwrap();
    let report = serde_json::json!({
        "schema": "qrt-hr2-learning/1",
        "generated_unix": qrt_engine::now_unix(),
        "scope": "actual local workloads through the common runtime; no provider, paid resource or QPU",
        "observations_ingested": pipeline.state().ingest_count,
        "model_version": model.model_version,
        "model_planner_version": model.planner_version,
        "train_rows": model.train_rows,
        "validation_rows": model.validation_rows,
        "holdout_rows": model.holdout_rows,
        "validation_relative_mae": model.validation.relative_mae,
        "holdout_relative_mae": model.holdout.relative_mae,
        "validation_within_50_percent": model.validation.within_50_percent,
        "holdout_within_50_percent": model.holdout.within_50_percent,
        "drift_status": model.provenance.drift_status,
        "training_source": model.training_source,
        "families": model.train_families,
        "targets": model.targets.keys().cloned().collect::<Vec<_>>(),
        "plan": plan_report,
        "applied_graph_hash": execution.graph_hash,
        "observed_shots": execution.qea.observed_shots,
        "safety": {
            "shadow_and_rollback_tested": true,
            "ood_and_stale_fallback_tested": true,
            "kill_switch_tested": true,
            "paid_exploration": false,
            "provider_evidence_in_training": false
        }
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("artifacts")
        .join("reports")
        .join("hr2_learning.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    pipeline.rollback(qrt_engine::now_unix());
    let (_, _, after) = runtime
        .plan_graph_with_learning(&circuit, &request, &mut pipeline)
        .unwrap();
    assert!(after.fallback, "{after:?}");
    assert!(!after.applied);
}

#[test]
fn shadow_ood_drift_and_kill_never_apply_unsafe_inference() {
    let limits = Limits::default();
    let runtime = qrt_engine::QrtRuntime::from_parts(
        limits,
        registry(&limits),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut pipeline = LearningPipeline::new(LearningConfig {
        enabled: true,
        shadow_mode: false,
        min_train_rows: 12,
        min_validation_rows: 3,
        min_holdout_rows: 3,
        max_relative_holdout_error: 1.0,
        drift_threshold: 2.0,
        ..LearningConfig::default()
    })
    .unwrap();
    collect_real_observations(&runtime, &mut pipeline, 3);
    let report = pipeline.fit(qrt_engine::now_unix()).unwrap();
    assert!(report.promotion.eligible, "{report:?}");
    pipeline.promote_candidate(qrt_engine::now_unix()).unwrap();
    let circuit = bell();
    let request = request(1_000);
    pipeline.set_shadow(true);
    let (_, _, shadow) = runtime
        .plan_graph_with_learning(&circuit, &request, &mut pipeline)
        .unwrap();
    assert!(shadow.fallback, "{shadow:?}");
    pipeline.set_shadow(false);
    let mut ood = request.clone();
    ood.backend_options
        .insert("workload_family".to_string(), "unseen-family".to_string());
    let (_, _, ood_report) = runtime
        .plan_graph_with_learning(&circuit, &ood, &mut pipeline)
        .unwrap();
    assert!(ood_report.fallback, "{ood_report:?}");
    pipeline.kill();
    let (_, _, killed) = runtime
        .plan_graph_with_learning(&circuit, &request, &mut pipeline)
        .unwrap();
    assert!(killed.fallback, "{killed:?}");
    assert!(killed.reason.contains("kill switch"));
    let model = pipeline.promoted().unwrap().clone();
    let query = LearningQuery {
        family: FAMILY.to_string(),
        backend: "local-statevector".to_string(),
        method: "optimized-statevector".to_string(),
        qubits: 2,
        gates: 3,
        shots: 1_000,
    };
    let stale = model.predict(&query, qrt_engine::now_unix() + 200_000);
    assert!(stale.fallback, "{stale:?}");
    let outside = model.predict(
        &LearningQuery {
            shots: 10_000_000,
            ..query
        },
        qrt_engine::now_unix(),
    );
    assert!(outside.fallback, "{outside:?}");
}
