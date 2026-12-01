use std::collections::BTreeMap;
use std::path::Path;

use qrt_core::{CancelToken, Counts};
use qrt_engine::adaptive::{
    run_adaptive, AdaptiveEngineConfig, AllocationPolicy, BoundedTermSource, StopRule,
};
use qrt_engine::aggregation::{
    estimate_weighted_observable, BiasStatus, CountStratum, MitigationStatus, OutcomeObservable,
    ResultIdentity, StratifiedEstimateRequest, TargetIdentity,
};
use qrt_engine::request::{DesiredResult, ExecutionRequest};

const REPLICATIONS: usize = 2_000;
const CONFIDENCE: f64 = 0.95;
const WILSON_Z: f64 = 1.959_963_984_540_054;

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn bernoulli(&mut self, p: f64) -> u64 {
        u64::from(self.uniform() < p)
    }
}

struct BernoulliSource {
    probabilities: Vec<f64>,
    rng: Lcg,
}

impl BoundedTermSource for BernoulliSource {
    fn num_terms(&self) -> usize {
        self.probabilities.len()
    }

    fn draw(&mut self, term: usize, count: usize) -> qrt_core::Result<Vec<f64>> {
        let p = *self
            .probabilities
            .get(term)
            .ok_or_else(|| qrt_core::RuntimeError::internal("term out of range"))?;
        Ok((0..count)
            .map(|_| {
                if self.rng.bernoulli(p) == 0 {
                    1.0
                } else {
                    -1.0
                }
            })
            .collect())
    }
}

fn wilson_lower(successes: usize, total: usize, z: f64) -> f64 {
    let n = total as f64;
    let p = successes as f64 / n;
    let denominator = 1.0 + z * z / n;
    let centre = p + z * z / (2.0 * n);
    let margin = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
    ((centre - margin) / denominator).max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn coverage_entry(
    family: &str,
    method: &str,
    covered: usize,
    total: usize,
    mean_half_width: f64,
    mean_shots: f64,
    truth: f64,
    notes: Vec<String>,
) -> serde_json::Value {
    let coverage = covered as f64 / total as f64;
    serde_json::json!({
        "family": family,
        "method": method,
        "replications": total,
        "covered": covered,
        "coverage": coverage,
        "nominal_confidence": CONFIDENCE,
        "wilson_lower_95": wilson_lower(covered, total, WILSON_Z),
        "mean_half_width": mean_half_width,
        "mean_shots": mean_shots,
        "truth": truth,
        "notes": notes,
    })
}

fn build_stratum(index: usize, zeros: u64, ones: u64, epoch: &str) -> CountStratum {
    let mut counts = BTreeMap::new();
    if zeros > 0 {
        counts.insert("0".to_string(), zeros);
    }
    if ones > 0 {
        counts.insert("1".to_string(), ones);
    }
    let shots = zeros + ones;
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
                backend_id: format!("local-device-{index}"),
                device_id: Some(format!("device-{index}")),
                result_semantics: "counts/z-basis".to_string(),
                noise_semantics: "ideal_simulation".to_string(),
                calibration_epoch: Some(epoch.to_string()),
                evidence_class: "measured_local".to_string(),
            },
        },
        batch_id: format!("batch-{index}"),
        requested_shots: shots,
        counts: Counts::new(1, shots, counts).unwrap(),
        verified: true,
        independent: true,
        bias: BiasStatus::AssumedZero {
            justification:
                "ideal-local statistical fixture; sampling coverage only, no hardware-bias claim"
                    .to_string(),
        },
        mitigation: MitigationStatus::None,
    }
}

#[test]
fn bounded_statistical_promotion_gate() {
    let cancel = CancelToken::new();
    let mut rows = Vec::new();

    let fixed_config = AdaptiveEngineConfig {
        epsilon: 1.0,
        confidence: CONFIDENCE,
        min_shots: 512,
        max_shots: 512,
        max_looks: 1,
        stop_rule: StopRule::FixedN,
        allocation: AllocationPolicy::Uniform,
        pilot_shots: 0,
        min_term_shots: 1,
    };
    let truth = 1.0 - 2.0 * 0.7;
    let mut rng = Lcg::new(0x0051_5254_4658_0001);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for _ in 0..REPLICATIONS {
        let mut source = BernoulliSource {
            probabilities: vec![0.7],
            rng: Lcg::new(rng.next_u64()),
        };
        let report = run_adaptive(&mut source, &[1.0], &fixed_config, None, &cancel).unwrap();
        if report.lower <= truth && truth <= report.upper {
            covered += 1;
        }
        half_sum += report.half_width;
        shots_sum += report.total_shots;
    }
    rows.push(coverage_entry(
        "fixed_n_one_term",
        "hoeffding_fixed_n_weighted_pauli_per_term",
        covered,
        REPLICATIONS,
        half_sum / REPLICATIONS as f64,
        shots_sum as f64 / REPLICATIONS as f64,
        truth,
        vec![
            "independent Bernoulli(+/-1) draws, fixed N=512".to_string(),
            "Hoeffding interval is conservative, not exact".to_string(),
        ],
    ));

    let anytime_config = AdaptiveEngineConfig {
        epsilon: 0.06,
        confidence: CONFIDENCE,
        min_shots: 64,
        max_shots: 1_024,
        max_looks: 8,
        stop_rule: StopRule::AnytimeConfidenceSequence,
        allocation: AllocationPolicy::Uniform,
        pilot_shots: 0,
        min_term_shots: 1,
    };
    let mut rng = Lcg::new(0x0051_5254_4658_0002);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    let mut early = 0usize;
    for _ in 0..REPLICATIONS {
        let mut source = BernoulliSource {
            probabilities: vec![0.7],
            rng: Lcg::new(rng.next_u64()),
        };
        let report = run_adaptive(&mut source, &[1.0], &anytime_config, None, &cancel).unwrap();
        if report.lower <= truth && truth <= report.upper {
            covered += 1;
        }
        if report.stop_reason == "target_reached" {
            early += 1;
        }
        half_sum += report.half_width;
        shots_sum += report.total_shots;
    }
    rows.push(coverage_entry(
        "adaptive_anytime_one_term",
        "hoeffding_mixture_anytime_confidence_sequence_weighted_pauli_per_term",
        covered,
        REPLICATIONS,
        half_sum / REPLICATIONS as f64,
        shots_sum as f64 / REPLICATIONS as f64,
        truth,
        vec![
            format!("early stop in {early}/{REPLICATIONS} replications"),
            "valid anytime confidence sequence over declared looks".to_string(),
            "no finite-Monte-Carlo proof of exact coverage".to_string(),
        ],
    ));

    let observable_config = AdaptiveEngineConfig {
        epsilon: 0.08,
        confidence: CONFIDENCE,
        min_shots: 512,
        max_shots: 512,
        max_looks: 1,
        stop_rule: StopRule::FixedN,
        allocation: AllocationPolicy::Uniform,
        pilot_shots: 0,
        min_term_shots: 1,
    };
    let weights = [0.5, -0.25, 0.25];
    let probabilities = [0.8, 0.3, 0.6];
    let truth: f64 = weights
        .iter()
        .zip(probabilities.iter())
        .map(|(weight, p)| weight * (1.0 - 2.0 * p))
        .sum();
    let mut rng = Lcg::new(0x0051_5254_4658_0003);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for _ in 0..REPLICATIONS {
        let mut source = BernoulliSource {
            probabilities: probabilities.to_vec(),
            rng: Lcg::new(rng.next_u64()),
        };
        let report =
            run_adaptive(&mut source, &weights, &observable_config, None, &cancel).unwrap();
        if report.lower <= truth && truth <= report.upper {
            covered += 1;
        }
        half_sum += report.half_width;
        shots_sum += report.total_shots;
    }
    rows.push(coverage_entry(
        "weighted_pauli_three_terms",
        "hoeffding_fixed_n_weighted_pauli_per_term",
        covered,
        REPLICATIONS,
        half_sum / REPLICATIONS as f64,
        shots_sum as f64 / REPLICATIONS as f64,
        truth,
        vec![
            "three weighted bounded terms with sign-carrying weights".to_string(),
            "per-term union alpha and absolute-weight composition".to_string(),
        ],
    ));

    let mixture_weights = [0.4, 0.5, 0.1];
    let mixture_p = [0.9, 0.98, 0.7];
    let truth: f64 = mixture_weights
        .iter()
        .zip(mixture_p.iter())
        .map(|(weight, p)| weight * (1.0 - 2.0 * p))
        .sum();
    let mut rng = Lcg::new(0x0051_5254_4658_0004);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for _ in 0..REPLICATIONS {
        let mut strata = Vec::new();
        let mut target_weights = BTreeMap::new();
        for index in 0..3 {
            let zeros = (0..400)
                .map(|_| {
                    if rng.bernoulli(mixture_p[index]) == 0 {
                        1
                    } else {
                        0
                    }
                })
                .sum::<u64>();
            let stratum = build_stratum(index, zeros, 400 - zeros, "epoch-2026-12");
            target_weights.insert(stratum.identity.stratum_id(), mixture_weights[index]);
            strata.push(stratum);
        }
        let estimate = estimate_weighted_observable(&StratifiedEstimateRequest {
            strata,
            target_weights,
            observable: OutcomeObservable::parity(&[0], 1).unwrap(),
            confidence: CONFIDENCE,
            purpose: qrt_engine::aggregation::AggregationPurpose::Target,
            required_total_error_bound: None,
        })
        .unwrap();
        if estimate.lower <= truth && truth <= estimate.upper {
            covered += 1;
        }
        half_sum += estimate.sampling_half_width;
        shots_sum += estimate
            .strata
            .iter()
            .map(|stratum| stratum.shots)
            .sum::<u64>();
    }
    rows.push(coverage_entry(
        "fixed_mixture_three_strata",
        "independent-hoeFFding-union-bound/1",
        covered,
        REPLICATIONS,
        half_sum / REPLICATIONS as f64,
        shots_sum as f64 / REPLICATIONS as f64,
        truth,
        vec![
            "fixed predeclared weights 0.4/0.5/0.1".to_string(),
            "separate independent strata; sampling statement only".to_string(),
            "assumed-zero bias for this statistical fixture, not a hardware claim".to_string(),
        ],
    ));

    let mut eligible = 0usize;
    let mut failures = Vec::new();
    for row in &rows {
        let coverage = row["coverage"].as_f64().unwrap();
        let lower = row["wilson_lower_95"].as_f64().unwrap();
        if lower >= 0.92 {
            eligible += 1;
        } else {
            failures.push(format!(
                "{} coverage {coverage:.4} Wilson lower {lower:.4}",
                row["family"]
            ));
        }
    }
    let report = serde_json::json!({
        "schema": "qrt-hr2-statistics/1",
        "generated_utc": qrt_engine::time::unix_to_rfc3339(qrt_engine::now_unix()),
        "protocol": {
            "replications_per_family": REPLICATIONS,
            "confidence": CONFIDENCE,
            "binomial_interval": "Wilson 95% two-sided on the Monte-Carlo coverage",
            "acceptance": "Wilson lower bound >= 0.92 for every family; this is empirical evidence, not a universal guarantee",
            "synthetic": "The Bernoulli streams are synthetic statistical fixtures; the tested estimators are the engine's production Ho-effding/union implementations.",
        },
        "rows": rows,
        "eligible_families": eligible,
        "failures": failures,
        "limitations": [
            "Finite Monte-Carlo coverage does not prove exact or universal coverage.",
            "No hardware-bias, QPU, provider or paid-resource claim is made.",
            "Promotion of a scientific default still requires the preregistered gate and safe-baseline retention.",
        ],
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("artifacts")
        .join("reports")
        .join("hr2_statistics.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    assert!(
        failures.is_empty(),
        "statistical families below the preregistered empirical floor: {failures:?}"
    );
    assert_eq!(eligible, 4);
}

#[test]
fn estimator_requests_and_partial_strata_are_not_misrepresented() {
    let mut strata = Vec::new();
    let mut target_weights = BTreeMap::new();
    for (index, p) in [0.9f64, 0.8].iter().enumerate() {
        let zeros = (0..100)
            .map(|value| if (value as f64) / 100.0 < *p { 1 } else { 0 })
            .sum::<u64>();
        let stratum = build_stratum(index, zeros, 100 - zeros, "epoch-a");
        target_weights.insert(stratum.identity.stratum_id(), 0.5);
        strata.push(stratum);
    }
    let request = StratifiedEstimateRequest {
        strata: strata.clone(),
        target_weights: target_weights.clone(),
        observable: OutcomeObservable::parity(&[0], 1).unwrap(),
        confidence: CONFIDENCE,
        purpose: qrt_engine::aggregation::AggregationPurpose::Target,
        required_total_error_bound: None,
    };
    assert!(estimate_weighted_observable(&request).is_ok());
    let mut partial = request.clone();
    partial.strata[0].counts = Counts::new(1, 10, BTreeMap::from([("0".to_string(), 10)])).unwrap();
    partial.strata[0].requested_shots = 100;
    let error = estimate_weighted_observable(&partial).unwrap_err();
    assert!(error.message.contains("partial"), "{error:?}");
    let mut unknown = request.clone();
    unknown.strata[1].bias = BiasStatus::Unknown;
    unknown.required_total_error_bound = Some(0.5);
    let error = estimate_weighted_observable(&unknown).unwrap_err();
    assert!(error.message.contains("unknown"), "{error:?}");
    let mut cross = request;
    cross.purpose = qrt_engine::aggregation::AggregationPurpose::CrossValidation;
    assert!(estimate_weighted_observable(&cross).is_err());
}

#[test]
fn adaptive_estimator_respects_caps_and_returns_target_unmet() {
    let cancel = CancelToken::new();
    let mut source = BernoulliSource {
        probabilities: vec![0.5],
        rng: Lcg::new(7),
    };
    let config = AdaptiveEngineConfig {
        epsilon: 0.000_001,
        confidence: CONFIDENCE,
        min_shots: 32,
        max_shots: 256,
        max_looks: 4,
        stop_rule: StopRule::AnytimeConfidenceSequence,
        allocation: AllocationPolicy::Uniform,
        pilot_shots: 0,
        min_term_shots: 1,
    };
    let report = run_adaptive(&mut source, &[1.0], &config, None, &cancel).unwrap();
    assert!(!report.target_met);
    assert!(report.total_shots <= config.max_shots);
    assert_eq!(report.stop_reason, "max_shots_reached");
    let _ = DesiredResult::Counts { shots: 1 };
    let _ = ExecutionRequest::new(DesiredResult::Counts { shots: 1 });
}
