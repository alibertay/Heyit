//! HR304 result-specific quality evidence checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use qrt_core::{Circuit, Expectation, Gate, Interval, Limits};
use qrt_engine::backend::{LocalStateVectorBackend, Registry};
use qrt_engine::capabilities::BackendMethod;
use qrt_engine::request::DesiredResult;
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
        )])
        .unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    )
}

#[test]
fn counts_sampling_uses_the_indicator_hoeffding_width() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 1_000 });
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.seed = Some(9);
    let prepared = runtime.prepare_job(&bell(), &request).unwrap();
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    let caps = runtime
        .registry()
        .get("local-statevector")
        .unwrap()
        .capabilities()
        .clone();
    let evidence = qrt_engine::evidence_for(
        &caps,
        &runtime.analyze(&bell()).unwrap(),
        &outcome,
        0.95,
        qrt_engine::now_unix(),
    );
    let expected = qrt_core::inference::indicator_half_width(1_000, 0.05).unwrap();
    assert!((evidence.sampling_half_width.unwrap() - expected).abs() < 1e-12);
    assert_eq!(evidence.sampling_method, "hoeffding_indicator_fixed_n");
    assert_eq!(evidence.value_range, Some([0.0, 1.0]));
    assert!(!evidence.hard_bound);
}

#[test]
fn weighted_pauli_range_and_sampling_are_not_forced_into_unit_interval() {
    let interval = Interval::new(0.5, 1.5, 0.95).unwrap();
    let expectation = Expectation::sampled(
        1.0,
        interval,
        "test_weighted_pauli",
        1_000,
        2,
        "independent weighted Pauli terms",
    )
    .unwrap()
    .with_observable_range([-3.0, 3.0], vec![2.0, -1.0])
    .unwrap();
    assert_eq!(expectation.observable_range, Some([-3.0, 3.0]));
    assert_eq!(expectation.term_coefficients, vec![2.0, -1.0]);
    let range = qrt_core::inference::weighted_pauli_range(&[2.0, -1.0]).unwrap();
    assert_eq!(range, [-3.0, 3.0]);
    let half =
        qrt_core::inference::weighted_pauli_half_width(&[2.0, -1.0], 1_000, 0.05, 2.0).unwrap();
    let parity = qrt_core::inference::parity_half_width(
        1_000,
        qrt_core::inference::bonferroni_alpha(0.05, 2).unwrap(),
    )
    .unwrap();
    assert!((half - 3.0 * parity).abs() < 1e-12);
}

#[test]
fn unknown_systematic_bias_never_becomes_a_hard_bound() {
    let limits = Limits::default();
    let runtime = runtime(limits);
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 200 });
    request.policy.backend_allowlist = vec!["local-statevector".to_string()];
    request.seed = Some(3);
    let prepared = runtime.prepare_job(&bell(), &request).unwrap();
    let outcome = runtime
        .run_prepared(&prepared, qrt_core::CancelToken::new())
        .unwrap();
    let mut caps = runtime
        .registry()
        .get("local-statevector")
        .unwrap()
        .capabilities()
        .clone();
    caps.methods = vec![BackendMethod::AerNoise];
    let evidence = qrt_engine::evidence_for(
        &caps,
        &runtime.analyze(&bell()).unwrap(),
        &outcome,
        0.95,
        qrt_engine::now_unix(),
    );
    assert_eq!(evidence.systematic_bias, None);
    assert_eq!(evidence.total_error_bound, None);
    assert!(!evidence.hard_bound);
    assert!(evidence
        .notes
        .iter()
        .any(|note| note.contains("not calibrated hardware")));
}

#[test]
fn heterogeneous_strata_use_their_declared_weights_and_keep_bias_unknown() {
    use qrt_engine::aggregation::{
        estimate_weighted_observable, BiasStatus, CountStratum, MitigationStatus,
        OutcomeObservable, ResultIdentity, StratifiedEstimateRequest, TargetIdentity,
    };
    let counts = |ones: u64, zeros: u64| {
        let mut map = BTreeMap::new();
        map.insert("0".to_string(), zeros);
        map.insert("1".to_string(), ones);
        qrt_core::Counts::new(1, ones + zeros, map).unwrap()
    };
    let stratum = |id: &str, backend: &str, shots: u64, p: f64, bias: BiasStatus| {
        let count = (p * shots as f64).round() as u64;
        CountStratum {
            identity: ResultIdentity {
                circuit_hash: "a".repeat(64),
                parameter_binding_hash: "b".repeat(64),
                semantic_request_hash: "c".repeat(64),
                logical_qubits: 1,
                logical_clbits: 1,
                measurement_basis: "z".to_string(),
                output_bit_order: qrt_core::BIT_ORDER.to_string(),
                output_mapping_hash: "d".repeat(64),
                result_kind: "counts".to_string(),
                postselection: None,
                mitigation: "none".to_string(),
                target: TargetIdentity {
                    backend_id: backend.to_string(),
                    device_id: Some(backend.to_string()),
                    result_semantics: "counts/z-basis".to_string(),
                    noise_semantics: if backend.contains("noise") {
                        "noisy_simulation".to_string()
                    } else {
                        "ideal_simulation".to_string()
                    },
                    calibration_epoch: Some("epoch".to_string()),
                    evidence_class: "measured_local".to_string(),
                },
            },
            batch_id: id.to_string(),
            requested_shots: shots,
            counts: counts(count, shots - count),
            verified: true,
            independent: true,
            bias,
            mitigation: MitigationStatus::None,
        }
    };
    let strata = vec![
        stratum("s1", "ideal", 400, 0.9, BiasStatus::Unknown),
        stratum("s2", "noise", 600, 0.5, BiasStatus::Unknown),
    ];
    let observable = OutcomeObservable {
        weights: BTreeMap::from([("0".to_string(), 1.0), ("1".to_string(), -1.0)]),
        description: "z parity".to_string(),
    };
    let weights = BTreeMap::from([
        (strata[0].identity.stratum_id(), 0.4),
        (strata[1].identity.stratum_id(), 0.6),
    ]);
    let request = StratifiedEstimateRequest {
        strata,
        target_weights: weights.clone(),
        observable,
        confidence: 0.95,
        purpose: qrt_engine::aggregation::AggregationPurpose::Target,
        required_total_error_bound: None,
    };
    let estimate = estimate_weighted_observable(&request).unwrap();
    assert_eq!(estimate.target_weights, weights);
    assert!(matches!(estimate.bias, BiasStatus::Unknown));
    assert_eq!(estimate.total_error_bound, None);
    assert!((estimate.value - (0.4 * -0.8 + 0.6 * 0.0)).abs() < 0.05);

    let mut hard = request;
    hard.required_total_error_bound = Some(0.01);
    let error = estimate_weighted_observable(&hard).unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("UNKNOWN_BIAS")
    );
}
