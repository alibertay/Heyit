//! HR320 preregistered empirical coverage on the actual graph estimators.
//!
//! Synthetic observation streams are injected through the production
//! `estimate_weighted_observable` helper and through the actual adaptive and
//! redundant graph scheduler. The test records empirical coverage, Wilson
//! intervals, shot consumption and the theoretical intervals. Monte Carlo is a
//! screen; the theoretical Hoeffding/union/alpha-spending bounds are the actual
//! guarantees under the documented independence assumptions.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use qrt_core::{Circuit, Counts, Gate, Limits};
use qrt_engine::aggregation::{
    estimate_weighted_observable, AggregationPurpose, BiasStatus, CountStratum, MitigationStatus,
    OutcomeObservable, ResultIdentity, StratifiedEstimateRequest, TargetIdentity,
};
use qrt_engine::backend::{LocalStateVectorBackend, MockBackend, MockFaults, Registry};
use qrt_engine::request::{AllocationPolicy, DesiredResult};
use qrt_engine::{ExecutionRequest, GraphOutcome, QrtRuntime};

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

fn wilson_lower(successes: usize, total: usize, z: f64) -> f64 {
    let n = total as f64;
    let p = successes as f64 / n;
    let denominator = 1.0 + z * z / n;
    let centre = p + z * z / (2.0 * n);
    let margin = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
    ((centre - margin) / denominator).max(0.0)
}

fn identity(index: usize, bits: usize) -> ResultIdentity {
    ResultIdentity {
        circuit_hash: "a".repeat(64),
        parameter_binding_hash: "b".repeat(64),
        semantic_request_hash: "c".repeat(64),
        logical_qubits: bits,
        logical_clbits: bits,
        measurement_basis: "z".to_string(),
        output_bit_order: qrt_core::BIT_ORDER.to_string(),
        output_mapping_hash: "d".repeat(64),
        result_kind: "counts".to_string(),
        postselection: None,
        mitigation: "none".to_string(),
        target: TargetIdentity {
            backend_id: format!("coverage-device-{index}"),
            device_id: Some(format!("coverage-device-{index}")),
            result_semantics: "counts/z-basis".to_string(),
            noise_semantics: if index == 0 {
                "ideal_simulation".to_string()
            } else {
                "synthetic_bernoulli_stream".to_string()
            },
            calibration_epoch: Some("2026-12-02".to_string()),
            evidence_class: "synthetic_test_fixture".to_string(),
        },
    }
}

fn stratum(
    index: usize,
    bits: usize,
    counts: BTreeMap<String, u64>,
    shots: u64,
    bias: BiasStatus,
) -> CountStratum {
    CountStratum {
        identity: identity(index, bits),
        batch_id: format!("batch-{index}-{shots}"),
        requested_shots: shots,
        counts: Counts::new(bits, shots, counts).unwrap(),
        verified: true,
        independent: true,
        bias,
        mitigation: MitigationStatus::None,
    }
}

fn estimate(
    strata: Vec<CountStratum>,
    weights: BTreeMap<String, f64>,
    observable: OutcomeObservable,
) -> qrt_engine::aggregation::StratifiedEstimate {
    estimate_weighted_observable(&StratifiedEstimateRequest {
        strata,
        target_weights: weights,
        observable,
        confidence: CONFIDENCE,
        purpose: AggregationPurpose::Target,
        required_total_error_bound: None,
    })
    .unwrap()
}

fn coverage_row(
    family: &str,
    covered: usize,
    half_sum: f64,
    shots_sum: u64,
    truth: f64,
    notes: &[&str],
) -> serde_json::Value {
    let coverage = covered as f64 / REPLICATIONS as f64;
    serde_json::json!({
        "family": family,
        "method": "hoeffding_fixed_or_anytime_union/1",
        "replications": REPLICATIONS,
        "covered": covered,
        "coverage": coverage,
        "nominal_confidence": CONFIDENCE,
        "wilson_lower_95": wilson_lower(covered, REPLICATIONS, WILSON_Z),
        "mean_half_width": half_sum / REPLICATIONS as f64,
        "mean_shots": shots_sum as f64 / REPLICATIONS as f64,
        "truth": truth,
        "notes": notes,
    })
}

fn one_bit_counts(zeros: u64, ones: u64) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    if zeros > 0 {
        counts.insert("0".to_string(), zeros);
    }
    if ones > 0 {
        counts.insert("1".to_string(), ones);
    }
    counts
}

fn bell() -> Circuit {
    let mut circuit = Circuit::new(2, 2);
    circuit.add_gate(Gate::H, &[0]).unwrap();
    circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.measure_all().unwrap();
    circuit
}

fn mock_runtime(limits: Limits, targets: usize) -> QrtRuntime {
    let now = qrt_engine::now_unix();
    let mut backends: Vec<Arc<dyn qrt_engine::Backend>> = Vec::new();
    for index in 0..targets {
        let mut caps = qrt_engine::capabilities::BackendCapabilities::mock_with_id(
            format!("coverage-mock-{index}"),
            now,
            0,
            0.0,
            8,
            100_000,
        );
        caps.device_id = Some(format!("coverage-device-{index}"));
        backends.push(Arc::new(
            MockBackend::new(
                caps,
                limits,
                MockFaults {
                    bit_flip_probability: 0.5,
                    ..MockFaults::default()
                },
            )
            .unwrap(),
        ));
    }
    let registry = Registry::new(backends).unwrap();
    QrtRuntime::from_parts(limits, registry, None, Arc::new(qrt_engine::SystemClock))
}

fn adaptive_request(seed: u64, allowlist: &[&str]) -> ExecutionRequest {
    adaptive_request_with(seed, allowlist, 0.08, 400, 4)
}

fn adaptive_request_with(
    seed: u64,
    allowlist: &[&str],
    epsilon: f64,
    max_shots: u64,
    max_batches: usize,
) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: max_shots });
    request.policy.allocation = AllocationPolicy::Adaptive;
    request.policy.backend_allowlist = allowlist.iter().map(|id| id.to_string()).collect();
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(seed);
    request.graph.adaptive_epsilon = Some(epsilon);
    request.graph.adaptive_confidence = Some(CONFIDENCE);
    request.graph.adaptive_max_shots = Some(max_shots);
    request.graph.adaptive_max_batches = Some(max_batches);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    request
}

fn redundant_request(seed: u64, allowlist: &[&str]) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 600 });
    request.policy.allocation = AllocationPolicy::RedundantValidation;
    request.policy.backend_allowlist = allowlist.iter().map(|id| id.to_string()).collect();
    request.policy.max_provider_cost_microusd = Some(1_000_000);
    request.seed = Some(seed);
    request.graph.min_distinct_targets = Some(3);
    request.graph.max_distinct_targets = Some(3);
    request.graph.redundancy_tolerance = Some(0.2);
    request.graph.redundancy_confidence = Some(CONFIDENCE);
    request.graph.adaptive_parity_qubits = vec![0, 1];
    request
}

#[test]
fn preregistered_graph_coverage_families() {
    let mut rows = Vec::new();
    let mut failures = Vec::new();

    // 1. Fixed-N parity independent Bernoulli stream.
    let truth = 1.0 - 2.0 * 0.7;
    let mut rng = Lcg::new(0x0051_5254_4832_0001);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let ones = (0..512).map(|_| rng.bernoulli(0.7)).sum::<u64>();
        let item = stratum(
            index,
            1,
            one_bit_counts(512 - ones, ones),
            512,
            BiasStatus::AssumedZero {
                justification: "ideal synthetic statistical fixture".to_string(),
            },
        );
        let id = item.identity.stratum_id();
        let result = estimate(
            vec![item],
            BTreeMap::from([(id, 1.0)]),
            OutcomeObservable::parity(&[0], 1).unwrap(),
        );
        if result.lower <= truth && truth <= result.upper {
            covered += 1;
        }
        half_sum += result.sampling_half_width;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_fixed_parity",
        covered,
        half_sum,
        shots_sum,
        truth,
        &["independent Bernoulli(+/-1), fixed N=512"],
    ));

    // 1b. Boundary probability with low count.
    let truth = 1.0 - 2.0 * 0.9;
    let mut rng = Lcg::new(0x0051_5254_4832_0009);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let ones = (0..32).map(|_| rng.bernoulli(0.9)).sum::<u64>();
        let item = stratum(
            index,
            1,
            one_bit_counts(32 - ones, ones),
            32,
            BiasStatus::AssumedZero {
                justification: "ideal synthetic statistical fixture".to_string(),
            },
        );
        let id = item.identity.stratum_id();
        let result = estimate(
            vec![item],
            BTreeMap::from([(id, 1.0)]),
            OutcomeObservable::parity(&[0], 1).unwrap(),
        );
        if result.lower <= truth && truth <= result.upper {
            covered += 1;
        }
        half_sum += result.sampling_half_width;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_fixed_parity_boundary_low_count",
        covered,
        half_sum,
        shots_sum,
        truth,
        &["p=0.9 boundary, N=32 low-count regime"],
    ));

    // 2. Single outcome probability (indicator rather than parity).
    let p = 0.37;
    let mut rng = Lcg::new(0x0051_5254_4832_0002);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let ones = (0..512).map(|_| rng.bernoulli(p)).sum::<u64>();
        let item = stratum(
            index,
            1,
            one_bit_counts(512 - ones, ones),
            512,
            BiasStatus::AssumedZero {
                justification: "ideal synthetic statistical fixture".to_string(),
            },
        );
        let id = item.identity.stratum_id();
        let observable = OutcomeObservable {
            weights: BTreeMap::from([("0".to_string(), 0.0), ("1".to_string(), 1.0)]),
            description: "indicator of outcome 1".to_string(),
        };
        let result = estimate(vec![item], BTreeMap::from([(id, 1.0)]), observable);
        if result.lower <= p && p <= result.upper {
            covered += 1;
        }
        half_sum += result.sampling_half_width;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_indicator_probability",
        covered,
        half_sum,
        shots_sum,
        p,
        &["[0,1] indicator observable, fixed N=512"],
    ));

    // 3. Weighted Pauli sum with a deliberately non-unit coefficient sum.
    let coefficients = [0.5, -0.25, 2.0];
    let probabilities = [0.8, 0.3, 0.6];
    let truth = coefficients
        .iter()
        .zip(probabilities.iter())
        .map(|(c, p)| c * (1.0 - 2.0 * p))
        .sum::<f64>();
    let mut weights = BTreeMap::new();
    for value in 0usize..8 {
        let mut weight = 0.0;
        for (term, coefficient) in coefficients.iter().enumerate() {
            let sign = if (value >> term) & 1 == 0 { 1.0 } else { -1.0 };
            weight += coefficient * sign;
        }
        weights.insert(format!("{value:03b}"), weight);
    }
    let observable = OutcomeObservable {
        weights,
        description: "weighted Z_0 + Z_1 + Z_2 sum with coefficients 0.5/-0.25/2.0".to_string(),
    };
    let mut rng = Lcg::new(0x0051_5254_4832_0003);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let mut counts = BTreeMap::new();
        for _ in 0..512 {
            let mut value = 0usize;
            for (term, probability) in probabilities.iter().enumerate() {
                if rng.bernoulli(*probability) == 1 {
                    value |= 1 << term;
                }
            }
            *counts.entry(format!("{value:03b}")).or_insert(0) += 1;
        }
        let item = stratum(
            index,
            3,
            counts,
            512,
            BiasStatus::AssumedZero {
                justification: "ideal synthetic statistical fixture".to_string(),
            },
        );
        let id = item.identity.stratum_id();
        let result = estimate(vec![item], BTreeMap::from([(id, 1.0)]), observable.clone());
        if result.lower <= truth && truth <= result.upper {
            covered += 1;
        }
        half_sum += result.sampling_half_width;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_weighted_pauli",
        covered,
        half_sum,
        shots_sum,
        truth,
        &["three Z terms, coefficient sum 2.25, declared outcome weights"],
    ));

    // 4. Fixed mixture with unequal shot decisions.
    let mixture_weights = [0.4, 0.6];
    let mixture_p = [0.2, 0.5];
    let truth = mixture_weights
        .iter()
        .zip(mixture_p.iter())
        .map(|(weight, p)| weight * (1.0 - 2.0 * p))
        .sum::<f64>();
    let mut rng = Lcg::new(0x0051_5254_4832_0004);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let mut strata = Vec::new();
        let mut target_weights = BTreeMap::new();
        for (stratum_index, probability) in mixture_p.iter().enumerate() {
            let shots = if stratum_index == 0 { 320 } else { 480 };
            let ones = (0..shots).map(|_| rng.bernoulli(*probability)).sum::<u64>();
            let item = stratum(
                index * 2 + stratum_index,
                1,
                one_bit_counts(shots - ones, ones),
                shots,
                BiasStatus::AssumedZero {
                    justification: "ideal synthetic statistical fixture".to_string(),
                },
            );
            target_weights.insert(item.identity.stratum_id(), mixture_weights[stratum_index]);
            strata.push(item);
        }
        let result = estimate(
            strata,
            target_weights,
            OutcomeObservable::parity(&[0], 1).unwrap(),
        );
        if result.lower <= truth && truth <= result.upper {
            covered += 1;
        }
        half_sum += result.sampling_half_width;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_fixed_mixture_unequal_shots",
        covered,
        half_sum,
        shots_sum,
        truth,
        &["fixed weights 0.4/0.6 with actual shots 320/480"],
    ));

    // 5. Declared bounded bias is composed into the total-error interval.
    let p = 0.6;
    let bias_bound = 0.03;
    let bias_source = "synthetic declared bias for coverage test";
    let mut rng = Lcg::new(0x0051_5254_4832_0005);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let ones = (0..512).map(|_| rng.bernoulli(p)).sum::<u64>();
        let item = stratum(
            index,
            1,
            one_bit_counts(512 - ones, ones),
            512,
            BiasStatus::Bounded {
                abs_bound: bias_bound,
                source: bias_source.to_string(),
            },
        );
        let id = item.identity.stratum_id();
        let result = estimate(
            vec![item],
            BTreeMap::from([(id, 1.0)]),
            OutcomeObservable::parity(&[0], 1).unwrap(),
        );
        let truth = 1.0 - 2.0 * p;
        let bound = result.total_error_bound.unwrap();
        if result.value - bound <= truth && truth <= result.value + bound {
            covered += 1;
        }
        half_sum += bound;
        shots_sum += result.strata.iter().map(|s| s.shots).sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_bounded_bias",
        covered,
        half_sum,
        shots_sum,
        1.0 - 2.0 * p,
        &["declared bias bound 0.03 composed with sampling width"],
    ));

    // 6. Actual adaptive graph scheduler with a controlled noisy stream.
    let limits = Limits::default();
    let adaptive_runtime = mock_runtime(limits, 1);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    let mut early = 0usize;
    for index in 0..REPLICATIONS {
        let request = adaptive_request(0x3200_0000 + index as u64, &["coverage-mock-0"]);
        let execution = adaptive_runtime.run_graph(&bell(), &request).unwrap();
        let GraphOutcome::Adaptive { report } = &execution.outcome else {
            panic!("expected adaptive graph outcome");
        };
        if report.lower <= 0.0 && 0.0 <= report.upper {
            covered += 1;
        }
        if report.target_met {
            early += 1;
        }
        half_sum += report.half_width;
        shots_sum += report.total_shots;
    }
    rows.push(coverage_row(
        "graph_adaptive_stopped",
        covered,
        half_sum,
        shots_sum,
        0.0,
        &[&format!(
            "actual graph scheduler; target met in {early}/{REPLICATIONS}"
        )],
    ));

    // 6b. The same adaptive scheduler with an achievable target, exercising
    // early stopping and a variable number of production batches.
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    let mut early = 0usize;
    let mut unmet = 0usize;
    for index in 0..REPLICATIONS {
        let request = adaptive_request_with(
            0x3400_0000 + index as u64,
            &["coverage-mock-0"],
            0.25,
            400,
            8,
        );
        let execution = adaptive_runtime.run_graph(&bell(), &request).unwrap();
        let GraphOutcome::Adaptive { report } = &execution.outcome else {
            panic!("expected adaptive graph outcome");
        };
        if report.lower <= 0.0 && 0.0 <= report.upper {
            covered += 1;
        }
        if report.target_met {
            early += 1;
        } else {
            unmet += 1;
        }
        half_sum += report.half_width;
        shots_sum += report.total_shots;
    }
    assert!(
        early > 0,
        "the early-stop adaptive family never reached its target"
    );
    rows.push(coverage_row(
        "graph_adaptive_early_stop",
        covered,
        half_sum,
        shots_sum,
        0.0,
        &[
            &format!("target met {early}/{REPLICATIONS}"),
            &format!("target unmet {unmet}/{REPLICATIONS}"),
            "actual graph scheduler; the target-unmet path is the separate epsilon=0.08 family",
        ],
    ));

    // 7. Actual redundant graph scheduler with simultaneous pairwise intervals.
    let redundant_runtime = mock_runtime(limits, 3);
    let mut covered = 0usize;
    let mut half_sum = 0.0;
    let mut shots_sum = 0u64;
    for index in 0..REPLICATIONS {
        let request = redundant_request(
            0x3300_0000 + index as u64,
            &["coverage-mock-0", "coverage-mock-1", "coverage-mock-2"],
        );
        let execution = redundant_runtime.run_graph(&bell(), &request).unwrap();
        let GraphOutcome::RedundantValidation { report } = &execution.outcome else {
            panic!("expected redundant graph outcome");
        };
        let all_cover = report.comparisons.iter().all(|comparison| {
            comparison.difference_lower <= 0.0 && 0.0 <= comparison.difference_upper
        });
        if all_cover {
            covered += 1;
        }
        half_sum += report
            .comparisons
            .iter()
            .map(|comparison| comparison.combined_half_width)
            .sum::<f64>();
        shots_sum += execution
            .results
            .iter()
            .filter(|result| result.succeeded())
            .map(|result| result.shots_observed)
            .sum::<u64>();
    }
    rows.push(coverage_row(
        "graph_redundant_simultaneous",
        covered,
        half_sum / 3.0,
        shots_sum,
        0.0,
        &["three independent targets, all pairwise differences must cover 0"],
    ));

    for row in &rows {
        let lower = row["wilson_lower_95"].as_f64().unwrap();
        if lower < 0.92 {
            failures.push(format!(
                "{} coverage {:.4} Wilson lower {:.4}",
                row["family"].as_str().unwrap(),
                row["coverage"].as_f64().unwrap(),
                lower
            ));
        }
    }

    // Representative real local engine execution through the same adaptive
    // graph scheduler. This is not a coverage sample size claim; it proves the
    // scheduler path is not only exercised with the synthetic mock backend.
    let local_limits = Limits::default();
    let local_backend =
        Arc::new(LocalStateVectorBackend::new(local_limits, qrt_engine::now_unix()).unwrap());
    let local_runtime = QrtRuntime::from_parts(
        local_limits,
        Registry::new(vec![local_backend]).unwrap(),
        None,
        Arc::new(qrt_engine::SystemClock),
    );
    let mut real_runs = 0usize;
    let mut real_covered = 0usize;
    let mut real_shots = 0u64;
    let mut real_target_met = 0usize;
    for index in 0..20 {
        let request = adaptive_request_with(
            0x3500_0000 + index as u64,
            &["local-statevector"],
            0.2,
            400,
            6,
        );
        let execution = local_runtime.run_graph(&bell(), &request).unwrap();
        let GraphOutcome::Adaptive { report } = &execution.outcome else {
            panic!("expected adaptive graph outcome from the real local engine");
        };
        real_runs += 1;
        if report.lower <= 0.0 && 0.0 <= report.upper {
            real_covered += 1;
        }
        if report.target_met {
            real_target_met += 1;
        }
        real_shots += report.total_shots;
    }
    assert_eq!(real_runs, 20);
    assert!(
        real_shots > 0,
        "real local-engine adaptive smoke consumed no shots"
    );
    let real_local_engine = serde_json::json!({
        "engine": "local-statevector",
        "runs": real_runs,
        "covered": real_covered,
        "total_shots": real_shots,
        "target_met": real_target_met,
        "note": "representative actual local-engine execution through the adaptive graph scheduler; not a primary-family sample-size claim",
    });

    let report = serde_json::json!({
        "schema": "qrt-hr320-graph-coverage/1",
        "generated_utc": qrt_engine::time::unix_to_rfc3339(qrt_engine::now_unix()),
        "protocol": {
            "replications_per_family": REPLICATIONS,
            "confidence": CONFIDENCE,
            "seed_domain": "0x5152544832xxxx deterministic LCG streams",
            "acceptance": "Wilson lower >= 0.92 for every family; theoretical Hoeffding/alpha-spending bound remains primary",
            "synthetic": "Bernoulli streams are synthetic; adaptive/redundant families execute the production graph scheduler with mock bit-flip noise.",
        },
        "rows": rows,
        "real_local_engine": real_local_engine,
        "failures": failures,
        "limitations": [
            "Finite Monte Carlo does not prove exact or universal coverage.",
            "The mock bit-flip engine is a controlled synthetic stream, not hardware calibration.",
            "The fixed-N families call the production weighted-observable estimator directly; adaptive and redundant calls use the full graph scheduler.",
            "A 20-run local-engine adaptive smoke proves the real scheduler path but is not a primary-family sample size.",
            "No QPU, provider, paid-resource or hardware-bias claim is made.",
        ],
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("artifacts")
        .join("reports")
        .join("hr320_coverage_raw.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    assert!(
        failures.is_empty(),
        "coverage families below the preregistered floor: {failures:?}"
    );
    assert_eq!(rows.len(), 9);
}
