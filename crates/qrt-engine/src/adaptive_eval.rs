//! Held-out evaluation and interval calibration for the adaptive estimator.
//!
//! The protocol is frozen before execution: configuration parameters, seeds and
//! scenario definitions are serialized into a configuration hash. The holdout
//! runner never selects thresholds, pilot sizes or scenarios from observed
//! holdout outcomes. Ground truth for small circuits comes from the exact native
//! state vector, not from a sampled reference.

use serde::{Deserialize, Serialize};

use qrt_core::{CancelToken, Circuit, Interval, Limits, PauliSum, Result, RuntimeError};

use crate::adaptive::{
    estimate_pauli_statevector, run_adaptive, AdaptiveEngineConfig, AllocationPolicy,
    BoundedTermSource, StopRule,
};

pub const EVALUATION_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatasetSplit {
    Train,
    Validation,
    Holdout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaluationStrategy {
    OriginalPrespecifiedHoeffding,
    FixedNPerTerm,
    PrespecifiedLooksPerTerm,
    AnytimeConfidenceSequence,
    VarianceAwareAnytimeConfidenceSequence,
}

impl EvaluationStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OriginalPrespecifiedHoeffding => "original_prespecified_hoeffding",
            Self::FixedNPerTerm => "fixed_n_per_term",
            Self::PrespecifiedLooksPerTerm => "prespecified_looks_per_term",
            Self::AnytimeConfidenceSequence => "anytime_confidence_sequence",
            Self::VarianceAwareAnytimeConfidenceSequence => {
                "variance_aware_anytime_confidence_sequence"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationProtocol {
    pub epsilon: f64,
    pub confidence: f64,
    pub min_shots: u64,
    pub max_shots: u64,
    pub max_looks: usize,
    pub pilot_shots: u64,
    pub min_term_shots: u64,
    pub fixed_n_shots: u64,
    pub seed: u64,
    pub replications: u64,
    pub config_hash: String,
}

impl EvaluationProtocol {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        epsilon: f64,
        confidence: f64,
        min_shots: u64,
        max_shots: u64,
        max_looks: usize,
        pilot_shots: u64,
        min_term_shots: u64,
        fixed_n_shots: u64,
        seed: u64,
        replications: u64,
    ) -> Result<Self> {
        if !epsilon.is_finite() || epsilon <= 0.0 {
            return Err(RuntimeError::invalid("evaluation epsilon must be positive"));
        }
        if !(confidence > 0.0 && confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "evaluation confidence must be in (0, 1)",
            ));
        }
        if min_shots == 0 || max_shots < min_shots || max_shots < 1 {
            return Err(RuntimeError::invalid("evaluation shot bounds are invalid"));
        }
        if max_looks == 0 || pilot_shots < 2 || min_term_shots == 0 || fixed_n_shots == 0 {
            return Err(RuntimeError::invalid(
                "evaluation look/pilot/floor configuration is invalid",
            ));
        }
        if replications < 30 {
            return Err(RuntimeError::invalid(
                "evaluation requires at least 30 replications",
            ));
        }
        let mut protocol = Self {
            epsilon,
            confidence,
            min_shots,
            max_shots,
            max_looks,
            pilot_shots,
            min_term_shots,
            fixed_n_shots,
            seed,
            replications,
            config_hash: String::new(),
        };
        protocol.config_hash = protocol.compute_hash()?;
        Ok(protocol)
    }

    fn compute_hash(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.config_hash.clear();
        Ok(qrt_core::hash_bytes(&serde_json::to_vec(&copy)?))
    }

    pub fn verify(&self) -> Result<()> {
        if self.config_hash.is_empty() || self.compute_hash()? != self.config_hash {
            return Err(RuntimeError::invalid(
                "evaluation protocol hash does not match its parameters",
            ));
        }
        Ok(())
    }

    fn engine_config(&self, strategy: EvaluationStrategy, terms: usize) -> AdaptiveEngineConfig {
        let mut config = AdaptiveEngineConfig {
            epsilon: self.epsilon,
            confidence: self.confidence,
            min_shots: self.min_shots,
            max_shots: self.max_shots,
            max_looks: self.max_looks,
            stop_rule: StopRule::AnytimeConfidenceSequence,
            allocation: AllocationPolicy::Uniform,
            pilot_shots: self.pilot_shots,
            min_term_shots: self.min_term_shots,
        };
        match strategy {
            EvaluationStrategy::OriginalPrespecifiedHoeffding => {}
            EvaluationStrategy::FixedNPerTerm => {
                config.stop_rule = StopRule::FixedN;
                config.max_shots = self.fixed_n_shots.saturating_mul(terms as u64).max(1);
                config.min_shots = config.max_shots;
            }
            EvaluationStrategy::PrespecifiedLooksPerTerm => {
                config.stop_rule = StopRule::PrespecifiedLooks;
            }
            EvaluationStrategy::AnytimeConfidenceSequence => {
                config.stop_rule = StopRule::AnytimeConfidenceSequence;
            }
            EvaluationStrategy::VarianceAwareAnytimeConfidenceSequence => {
                config.allocation = AllocationPolicy::VarianceAware;
            }
        }
        config
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunObservation {
    pub value: f64,
    pub lower: f64,
    pub upper: f64,
    pub shots: u64,
    pub target_met: bool,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategySummary {
    pub strategy: EvaluationStrategy,
    pub replications: u64,
    pub coverage: f64,
    pub coverage_wilson_lower_99: f64,
    pub mean_shots: f64,
    pub median_shots: f64,
    pub max_shots: u64,
    pub target_attainment: f64,
    pub mean_interval_width: f64,
    pub mean_absolute_error: f64,
    pub mean_bias: f64,
    pub unmet_targets: u64,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkloadResult {
    pub workload: String,
    pub truth: f64,
    pub truth_source: String,
    pub strategies: Vec<StrategySummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationReport {
    pub schema_version: u32,
    pub split: DatasetSplit,
    pub protocol: EvaluationProtocol,
    pub environments: Vec<String>,
    pub workloads: Vec<WorkloadResult>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StatevectorWorkload {
    pub name: String,
    pub circuit: Circuit,
    pub observable: PauliSum,
}

#[derive(Debug, Clone)]
pub struct SyntheticWorkload {
    pub name: String,
    pub probabilities: Vec<f64>,
    pub weights: Vec<f64>,
}

struct SyntheticSource {
    probabilities: Vec<f64>,
    rng: qrt_sim::Rng,
}

impl BoundedTermSource for SyntheticSource {
    fn num_terms(&self) -> usize {
        self.probabilities.len()
    }

    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
        let p = self.probabilities[term];
        Ok((0..count)
            .map(|_| if self.rng.next_f64() < p { 1.0 } else { -1.0 })
            .collect())
    }
}

impl qrt_sim::PauliOutcomeSource for SyntheticSource {
    fn num_terms(&self) -> usize {
        self.probabilities.len()
    }

    fn draw(&mut self, term: usize, count: usize) -> Result<Vec<f64>> {
        <Self as BoundedTermSource>::draw(self, term, count)
    }
}

fn synthetic_truth(probabilities: &[f64], weights: &[f64]) -> f64 {
    weights
        .iter()
        .zip(probabilities)
        .map(|(weight, probability)| weight * (2.0 * probability - 1.0))
        .sum()
}

fn original_hoeffding_synthetic(
    probabilities: &[f64],
    weights: &[f64],
    protocol: &EvaluationProtocol,
    seed: u64,
) -> Result<RunObservation> {
    let mut source = SyntheticSource {
        probabilities: probabilities.to_vec(),
        rng: qrt_sim::Rng::from_seed(seed),
    };
    let config = qrt_sim::AdaptiveConfig {
        epsilon: protocol.epsilon,
        confidence: protocol.confidence,
        max_shots: protocol.max_shots,
        min_shots: protocol.min_shots,
        max_looks: protocol.max_looks,
    };
    let report = qrt_sim::estimate_adaptive(&mut source, weights, &config)?;
    let interval = report
        .expectation
        .interval
        .ok_or_else(|| RuntimeError::internal("baseline run returned no interval"))?;
    Ok(RunObservation {
        value: report.expectation.value,
        lower: interval.lower,
        upper: interval.upper,
        shots: report.expectation.effective_shots,
        target_met: report.target_met,
        method: report.expectation.method,
    })
}

fn engine_synthetic(
    probabilities: &[f64],
    weights: &[f64],
    protocol: &EvaluationProtocol,
    strategy: EvaluationStrategy,
    seed: u64,
) -> Result<RunObservation> {
    let config = protocol.engine_config(strategy, weights.len());
    let mut source = SyntheticSource {
        probabilities: probabilities.to_vec(),
        rng: qrt_sim::Rng::from_seed(seed),
    };
    let report = run_adaptive(
        &mut source,
        weights,
        &config,
        Some(seed),
        &CancelToken::new(),
    )?;
    Ok(RunObservation {
        value: report.value,
        lower: report.lower,
        upper: report.upper,
        shots: report.total_shots,
        target_met: report.target_met,
        method: report.method,
    })
}

fn original_hoeffding_statevector(
    workload: &StatevectorWorkload,
    protocol: &EvaluationProtocol,
    seed: u64,
    limits: &Limits,
) -> Result<RunObservation> {
    let config = qrt_sim::AdaptiveConfig {
        epsilon: protocol.epsilon,
        confidence: protocol.confidence,
        max_shots: protocol.max_shots,
        min_shots: protocol.min_shots,
        max_looks: protocol.max_looks,
    };
    let report = qrt_sim::adaptive_expectation_statevector(
        &workload.circuit,
        &workload.observable,
        &config,
        seed,
        qrt_sim::KernelMode::Reference,
        limits,
        &CancelToken::new(),
    )?;
    let interval = report
        .expectation
        .interval
        .ok_or_else(|| RuntimeError::internal("baseline run returned no interval"))?;
    Ok(RunObservation {
        value: report.expectation.value,
        lower: interval.lower,
        upper: interval.upper,
        shots: report.expectation.effective_shots,
        target_met: report.target_met,
        method: report.expectation.method,
    })
}

fn engine_statevector(
    workload: &StatevectorWorkload,
    protocol: &EvaluationProtocol,
    strategy: EvaluationStrategy,
    seed: u64,
    limits: &Limits,
) -> Result<RunObservation> {
    let config = protocol.engine_config(strategy, workload.observable.terms.len());
    let report = estimate_pauli_statevector(
        &workload.circuit,
        &workload.observable,
        &config,
        seed,
        qrt_sim::KernelMode::Reference,
        limits,
        &CancelToken::new(),
    )?;
    Ok(RunObservation {
        value: report.value,
        lower: report.lower,
        upper: report.upper,
        shots: report.total_shots,
        target_met: report.target_met,
        method: report.method,
    })
}

fn summarize(
    strategy: EvaluationStrategy,
    truth: f64,
    observations: &[RunObservation],
) -> Result<StrategySummary> {
    if observations.is_empty() {
        return Err(RuntimeError::internal("evaluation has no observations"));
    }
    let reps = observations.len() as f64;
    // The exact statevector truth can differ from a mathematically exact bound
    // by a few ulps; use a stated floating-point tolerance, not a statistical
    // relaxation. Interval endpoints themselves are already clipped to [-W, W].
    let covered = observations
        .iter()
        .filter(|obs| obs.lower - 1e-12 <= truth && truth <= obs.upper + 1e-12)
        .count() as f64;
    let cover_fraction = covered / reps;
    let mut shots: Vec<u64> = observations.iter().map(|obs| obs.shots).collect();
    shots.sort_unstable();
    let median = if shots.len() % 2 == 0 {
        (shots[shots.len() / 2 - 1] as f64 + shots[shots.len() / 2] as f64) / 2.0
    } else {
        shots[shots.len() / 2] as f64
    };
    let mean_shots = observations.iter().map(|obs| obs.shots as f64).sum::<f64>() / reps;
    let target_attainment = observations.iter().filter(|obs| obs.target_met).count() as f64 / reps;
    let mean_width = observations
        .iter()
        .map(|obs| obs.upper - obs.lower)
        .sum::<f64>()
        / reps;
    let mean_abs_error = observations
        .iter()
        .map(|obs| (obs.value - truth).abs())
        .sum::<f64>()
        / reps;
    let mean_bias = observations
        .iter()
        .map(|obs| obs.value - truth)
        .sum::<f64>()
        / reps;
    let unmet_targets = observations.iter().filter(|obs| !obs.target_met).count() as u64;
    let mut methods: Vec<String> = observations
        .iter()
        .map(|obs| obs.method.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    methods.sort();
    Ok(StrategySummary {
        strategy,
        replications: observations.len() as u64,
        coverage: cover_fraction,
        coverage_wilson_lower_99: wilson_lower(covered as u64, observations.len() as u64, 2.326),
        mean_shots,
        median_shots: median,
        max_shots: *shots.last().unwrap_or(&0),
        target_attainment,
        mean_interval_width: mean_width,
        mean_absolute_error: mean_abs_error,
        mean_bias,
        unmet_targets,
        methods,
    })
}

/// One-sided Wilson lower bound; used only for reporting Monte Carlo error.
fn wilson_lower(successes: u64, trials: u64, z: f64) -> f64 {
    if trials == 0 {
        return 0.0;
    }
    let n = trials as f64;
    let phat = successes as f64 / n;
    let z2 = z * z;
    let denominator = 1.0 + z2 / n;
    let center = phat + z2 / (2.0 * n);
    let margin = z * ((phat * (1.0 - phat) / n + z2 / (4.0 * n * n)).sqrt());
    ((center - margin) / denominator).max(0.0)
}

fn strategy_list() -> [EvaluationStrategy; 5] {
    [
        EvaluationStrategy::OriginalPrespecifiedHoeffding,
        EvaluationStrategy::FixedNPerTerm,
        EvaluationStrategy::PrespecifiedLooksPerTerm,
        EvaluationStrategy::AnytimeConfidenceSequence,
        EvaluationStrategy::VarianceAwareAnytimeConfidenceSequence,
    ]
}

pub fn evaluate_synthetic_holdout(
    protocol: &EvaluationProtocol,
    workloads: &[SyntheticWorkload],
) -> Result<CalibrationReport> {
    protocol.verify()?;
    if workloads.is_empty() {
        return Err(RuntimeError::invalid("evaluation has no workloads"));
    }
    let mut results = Vec::with_capacity(workloads.len());
    for workload in workloads {
        let truth = synthetic_truth(&workload.probabilities, &workload.weights);
        if !truth.is_finite() {
            return Err(RuntimeError::invalid("synthetic truth is not finite"));
        }
        if workload.probabilities.len() != workload.weights.len() {
            return Err(RuntimeError::invalid(
                "synthetic probability/weight vectors have different lengths",
            ));
        }
        let mut summaries = Vec::new();
        for (strategy_index, strategy) in strategy_list().into_iter().enumerate() {
            let mut observations = Vec::with_capacity(protocol.replications as usize);
            for rep in 0..protocol.replications {
                let seed = protocol
                    .seed
                    .wrapping_add(rep.wrapping_mul(7919))
                    .wrapping_add((strategy_index as u64).wrapping_mul(104_729));
                let observation = if strategy == EvaluationStrategy::OriginalPrespecifiedHoeffding {
                    original_hoeffding_synthetic(
                        &workload.probabilities,
                        &workload.weights,
                        protocol,
                        seed,
                    )?
                } else {
                    engine_synthetic(
                        &workload.probabilities,
                        &workload.weights,
                        protocol,
                        strategy,
                        seed,
                    )?
                };
                observations.push(observation);
            }
            summaries.push(summarize(strategy, truth, &observations)?);
        }
        results.push(WorkloadResult {
            workload: workload.name.clone(),
            truth,
            truth_source: "analytic independent Bernoulli model".to_string(),
            strategies: summaries,
        });
    }
    Ok(CalibrationReport {
        schema_version: EVALUATION_SCHEMA_VERSION,
        split: DatasetSplit::Holdout,
        protocol: protocol.clone(),
        environments: vec![
            format!("rustc {}", env!("CARGO_PKG_RUST_VERSION")),
            "native qrt-core/qrt-sim statevector".to_string(),
        ],
        workloads: results,
        notes: vec![
            "Holdout parameters were frozen before any replay; no threshold or scenario was selected from holdout outcomes."
                .to_string(),
            "Coverage lower bounds use a one-sided Wilson interval at z=2.326 and describe Monte Carlo uncertainty only."
                .to_string(),
            "Synthetic Bernoulli outcomes are a statistical protocol check, not a hardware experiment."
                .to_string(),
        ],
    })
}

pub fn evaluate_statevector_holdout(
    protocol: &EvaluationProtocol,
    workloads: &[StatevectorWorkload],
    limits: &Limits,
) -> Result<CalibrationReport> {
    protocol.verify()?;
    if workloads.is_empty() {
        return Err(RuntimeError::invalid("evaluation has no workloads"));
    }
    let mut results = Vec::with_capacity(workloads.len());
    for workload in workloads {
        workload.circuit.validate(limits)?;
        let truth = qrt_sim::exact_expectation(
            &workload.circuit,
            &workload.observable,
            qrt_sim::KernelMode::Reference,
            limits,
            &CancelToken::new(),
        )?;
        let mut summaries = Vec::new();
        for (strategy_index, strategy) in strategy_list().into_iter().enumerate() {
            let mut observations = Vec::with_capacity(protocol.replications as usize);
            for rep in 0..protocol.replications {
                let seed = protocol
                    .seed
                    .wrapping_add(rep.wrapping_mul(7919))
                    .wrapping_add((strategy_index as u64).wrapping_mul(104_729));
                let observation = if strategy == EvaluationStrategy::OriginalPrespecifiedHoeffding {
                    original_hoeffding_statevector(workload, protocol, seed, limits)?
                } else {
                    engine_statevector(workload, protocol, strategy, seed, limits)?
                };
                observations.push(observation);
            }
            summaries.push(summarize(strategy, truth, &observations)?);
        }
        results.push(WorkloadResult {
            workload: workload.name.clone(),
            truth,
            truth_source: "exact native statevector expectation".to_string(),
            strategies: summaries,
        });
    }
    Ok(CalibrationReport {
        schema_version: EVALUATION_SCHEMA_VERSION,
        split: DatasetSplit::Holdout,
        protocol: protocol.clone(),
        environments: vec![
            format!("rustc {}", env!("CARGO_PKG_RUST_VERSION")),
            "native qrt-sim reference kernel; f64".to_string(),
        ],
        workloads: results,
        notes: vec![
            "Ground truth is the exact statevector expectation of the same bound unitary circuit; sampling uncertainty is therefore separated from simulator error."
                .to_string(),
            "Holdout parameters were frozen before execution; no parameter was tuned on these outcomes."
                .to_string(),
            "This is local simulation, not a physical QPU and not an ideal hardware target."
                .to_string(),
        ],
    })
}

/// Interval calibration details retained for the research report.
pub fn interval_summary(report: &CalibrationReport) -> Result<Vec<(String, f64, f64)>> {
    let mut out = Vec::new();
    for workload in &report.workloads {
        for strategy in &workload.strategies {
            let _ = Interval::new(0.0, 1.0, report.protocol.confidence)?;
            out.push((
                format!("{}:{}", workload.workload, strategy.strategy.as_str()),
                strategy.coverage,
                strategy.mean_interval_width,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{Expr, Gate};

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    fn protocol(reps: u64) -> EvaluationProtocol {
        EvaluationProtocol::new(0.3, 0.95, 32, 512, 6, 8, 4, 128, 20261129, reps).unwrap()
    }

    fn bell() -> Circuit {
        let mut circuit = Circuit::new(2, 0);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit
    }

    fn h_circuit() -> Circuit {
        let mut circuit = Circuit::new(1, 0);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit
    }

    fn p99_circuit() -> Circuit {
        let theta = 2.0 * (0.99f64).sqrt().acos();
        let mut circuit = Circuit::new(1, 0);
        circuit
            .add_rotation(Gate::Ry, 0, Expr::constant(theta).unwrap())
            .unwrap();
        circuit
    }

    #[test]
    fn synthetic_holdout_protocol_calibrates_and_writes_artifact() {
        let workloads = vec![
            SyntheticWorkload {
                name: "p=0.5".to_string(),
                probabilities: vec![0.5],
                weights: vec![1.0],
            },
            SyntheticWorkload {
                name: "p=0.99".to_string(),
                probabilities: vec![0.99],
                weights: vec![1.0],
            },
            SyntheticWorkload {
                name: "weighted-disparate".to_string(),
                probabilities: vec![0.5, 0.1, 1.0],
                weights: vec![0.7, 0.2, 0.1],
            },
            SyntheticWorkload {
                name: "deterministic".to_string(),
                probabilities: vec![0.0],
                weights: vec![1.0],
            },
        ];
        let report = evaluate_synthetic_holdout(&protocol(2000), &workloads).unwrap();
        assert_eq!(report.workloads.len(), 4);
        assert!(report.workloads.iter().all(|workload| workload
            .strategies
            .iter()
            .all(|strategy| strategy.coverage >= 0.92)));
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_synthetic_calibration.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }

    #[test]
    fn statevector_holdout_calibration_writes_artifact() {
        let workloads = vec![
            StatevectorWorkload {
                name: "bell-zz".to_string(),
                circuit: bell(),
                observable: PauliSum::parse("ZZ", 2, None).unwrap(),
            },
            StatevectorWorkload {
                name: "bell-weighted-xx-zz".to_string(),
                circuit: bell(),
                observable: PauliSum::parse("0.5*ZZ+0.5*XX", 2, None).unwrap(),
            },
            StatevectorWorkload {
                name: "h-z".to_string(),
                circuit: h_circuit(),
                observable: PauliSum::parse("Z", 1, None).unwrap(),
            },
            StatevectorWorkload {
                name: "ry-p99-z".to_string(),
                circuit: p99_circuit(),
                observable: PauliSum::parse("Z", 1, None).unwrap(),
            },
        ];
        let report =
            evaluate_statevector_holdout(&protocol(2000), &workloads, &Limits::default()).unwrap();
        assert_eq!(report.workloads.len(), 4);
        for workload in &report.workloads {
            assert!(
                workload
                    .strategies
                    .iter()
                    .all(|strategy| strategy.coverage >= 0.92),
                "coverage failure in {}: {:?}",
                workload.workload,
                workload
                    .strategies
                    .iter()
                    .map(|strategy| (strategy.strategy, strategy.coverage))
                    .collect::<Vec<_>>()
            );
        }
        // Bell ZZ and the near-deterministic case have analytic checks.
        let bell_truth = report.workloads[0].truth;
        assert!((bell_truth - 1.0).abs() < 1e-12);
        let p99_truth = report.workloads[3].truth;
        assert!((p99_truth - 0.98).abs() < 1e-12);
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_statevector_calibration.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }

    #[test]
    fn protocol_hash_detects_tuned_parameters() {
        let protocol = protocol(100);
        protocol.verify().unwrap();
        let mut tampered = protocol.clone();
        tampered.epsilon = 0.25;
        assert!(tampered.verify().is_err());
    }
}
