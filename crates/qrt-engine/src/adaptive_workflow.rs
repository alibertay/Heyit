//! Typed hybrid quantum/classical workflows: VQE, bounded parameter sweeps and
//! a small QAOA example. The optimizer is a callback abstraction; quantum
//! evaluations go through an explicit exact or adaptive runner with checked
//! evaluation/shot/term budgets. Checkpoints are deterministic and resumable at
//! evaluation boundaries. No shell/Python/eval callback is exposed.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use qrt_core::{
    hash_bytes, CancelToken, Circuit, Expr, Gate, Interval, Limits, PauliSum, Result, RuntimeError,
};

use crate::adaptive::{
    estimate_pauli_statevector, AdaptiveEngineConfig, AllocationPolicy, StopRule,
};

pub const HYBRID_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterizedAnsatz {
    pub circuit: Circuit,
    pub observable: PauliSum,
    pub parameter_names: Vec<String>,
}

impl ParameterizedAnsatz {
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        self.circuit.validate(limits)?;
        if self.observable.num_qubits != self.circuit.qubits {
            return Err(RuntimeError::invalid(
                "workflow observable width does not match its circuit",
            ));
        }
        if self.parameter_names.is_empty() {
            return Err(RuntimeError::invalid("workflow ansatz has no parameters"));
        }
        if self.parameter_names.len() != self.circuit.parameters.len() {
            return Err(RuntimeError::invalid(
                "workflow parameter name list does not match circuit parameters",
            ));
        }
        for name in &self.parameter_names {
            if !self.circuit.parameters.contains_key(name) {
                return Err(RuntimeError::invalid(format!(
                    "workflow references undeclared parameter '{name}'"
                )));
            }
        }
        for instruction in &self.circuit.instructions {
            match instruction.op {
                qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                _ => {
                    return Err(RuntimeError::invalid(
                        "hybrid workflows require unitary preparation circuits",
                    ))
                }
            }
        }
        Ok(())
    }

    pub fn bind(&self, parameters: &[f64]) -> Result<Circuit> {
        if parameters.len() != self.parameter_names.len() {
            return Err(RuntimeError::invalid(
                "parameter vector length does not match ansatz",
            ));
        }
        let mut bindings = BTreeMap::new();
        for (name, value) in self.parameter_names.iter().zip(parameters) {
            if !value.is_finite() {
                return Err(RuntimeError::invalid(
                    "hybrid parameter value must be finite",
                ));
            }
            bindings.insert(name.clone(), *value);
        }
        self.circuit.bind(&bindings)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridKind {
    Vqe,
    ParameterSweep,
    Qaoa,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridSpec {
    pub name: String,
    pub kind: HybridKind,
    pub ansatz: ParameterizedAnsatz,
    pub initial_parameters: Vec<f64>,
}

impl HybridSpec {
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        if self.name.is_empty() {
            return Err(RuntimeError::invalid("hybrid spec name is empty"));
        }
        self.ansatz.validate(limits)?;
        if self.initial_parameters.len() != self.ansatz.parameter_names.len() {
            return Err(RuntimeError::invalid(
                "initial parameter vector has a wrong length",
            ));
        }
        if self
            .initial_parameters
            .iter()
            .any(|value| !value.is_finite())
        {
            return Err(RuntimeError::invalid("initial parameters must be finite"));
        }
        Ok(())
    }

    pub fn hash(&self) -> Result<String> {
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridBudget {
    pub max_evaluations: u64,
    pub max_total_shots: u64,
    pub max_terms_per_evaluation: u64,
}

impl Default for HybridBudget {
    fn default() -> Self {
        Self {
            max_evaluations: 2048,
            max_total_shots: 2_000_000,
            max_terms_per_evaluation: 4096,
        }
    }
}

impl HybridBudget {
    fn validate(&self) -> Result<()> {
        if self.max_evaluations == 0
            || self.max_total_shots > 1_000_000_000
            || self.max_terms_per_evaluation == 0
        {
            return Err(RuntimeError::invalid("hybrid budget is invalid"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationSample {
    pub value: f64,
    pub interval: Option<Interval>,
    pub shots: u64,
    pub exact: bool,
    pub proxy: bool,
    pub method: String,
}

pub trait QuantumExpectationEvaluator {
    fn evaluate(
        &mut self,
        circuit: &Circuit,
        observable: &PauliSum,
        evaluation_index: u64,
        remaining_shots: u64,
    ) -> Result<EvaluationSample>;

    fn min_shots_per_evaluation(&self) -> u64;

    fn is_exact(&self) -> bool;
}

#[derive(Debug, Clone)]
pub struct ExactEvaluator {
    pub limits: Limits,
    pub kernel: qrt_sim::KernelMode,
}

impl ExactEvaluator {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            kernel: qrt_sim::KernelMode::Reference,
        }
    }
}

impl QuantumExpectationEvaluator for ExactEvaluator {
    fn evaluate(
        &mut self,
        circuit: &Circuit,
        observable: &PauliSum,
        _evaluation_index: u64,
        _remaining_shots: u64,
    ) -> Result<EvaluationSample> {
        let value = qrt_sim::exact_expectation(
            circuit,
            observable,
            self.kernel,
            &self.limits,
            &CancelToken::new(),
        )?;
        Ok(EvaluationSample {
            value,
            interval: None,
            shots: 0,
            exact: true,
            proxy: false,
            method: "exact_state_vector".to_string(),
        })
    }

    fn min_shots_per_evaluation(&self) -> u64 {
        0
    }

    fn is_exact(&self) -> bool {
        true
    }
}

pub struct AdaptiveEvaluator {
    pub config: AdaptiveEngineConfig,
    pub seed: u64,
    pub kernel: qrt_sim::KernelMode,
    pub limits: Limits,
}

impl AdaptiveEvaluator {
    pub fn new(config: AdaptiveEngineConfig, seed: u64, limits: Limits) -> Self {
        Self {
            config,
            seed,
            kernel: qrt_sim::KernelMode::Reference,
            limits,
        }
    }
}

impl QuantumExpectationEvaluator for AdaptiveEvaluator {
    fn evaluate(
        &mut self,
        circuit: &Circuit,
        observable: &PauliSum,
        evaluation_index: u64,
        remaining_shots: u64,
    ) -> Result<EvaluationSample> {
        let mut config = self.config.clone();
        if remaining_shots < self.min_shots_per_evaluation() {
            return Err(RuntimeError::budget(
                "hybrid workflow shot budget is exhausted",
            ));
        }
        config.max_shots = config.max_shots.min(remaining_shots);
        config.min_shots = config.min_shots.min(config.max_shots);
        let seed = self
            .seed
            .wrapping_add(evaluation_index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let report = estimate_pauli_statevector(
            circuit,
            observable,
            &config,
            seed,
            self.kernel,
            &self.limits,
            &CancelToken::new(),
        )?;
        Ok(EvaluationSample {
            value: report.value,
            interval: Some(Interval::new(
                report.lower,
                report.upper,
                report.confidence,
            )?),
            shots: report.total_shots,
            exact: false,
            proxy: false,
            method: report.method,
        })
    }

    fn min_shots_per_evaluation(&self) -> u64 {
        self.config.min_shots.max(2)
    }

    fn is_exact(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum OptimizerDecision {
    Evaluate {
        parameters: Vec<f64>,
        reason: String,
    },
    Stop {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationRecord {
    pub evaluation_index: u64,
    pub parameters: Vec<f64>,
    pub value: f64,
    pub lower: Option<f64>,
    pub upper: Option<f64>,
    pub shots: u64,
    pub exact: bool,
    pub proxy: bool,
    pub method: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizerContext {
    pub evaluation_index: u64,
    pub parameters: Vec<f64>,
    pub sample: EvaluationSample,
    pub reason: String,
}

pub trait OptimizerCallback {
    fn start(&mut self, spec: &HybridSpec) -> Result<OptimizerDecision>;
    fn observe(&mut self, context: &OptimizerContext) -> Result<OptimizerDecision>;
    fn snapshot(&self) -> Result<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }
    fn restore(&mut self, _value: &serde_json::Value) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridCheckpoint {
    pub schema_version: u32,
    pub spec_hash: String,
    pub evaluations: u64,
    pub shots_used: u64,
    pub best_parameters: Option<Vec<f64>>,
    pub best_energy: Option<f64>,
    pub best_interval: Option<Interval>,
    pub history: Vec<EvaluationRecord>,
    pub completed: bool,
    pub stop_reason: Option<String>,
    pub pending: Option<OptimizerDecision>,
    pub optimizer_state: serde_json::Value,
}

impl HybridCheckpoint {
    pub fn validate(&self, spec: &HybridSpec) -> Result<()> {
        if self.schema_version != HYBRID_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported hybrid checkpoint schema",
            ));
        }
        if self.spec_hash != spec.hash()? {
            return Err(RuntimeError::invalid(
                "hybrid checkpoint belongs to a different spec",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridReport {
    pub schema_version: u32,
    pub spec_hash: String,
    pub spec_name: String,
    pub kind: HybridKind,
    pub evaluations: u64,
    pub shots_used: u64,
    pub history: Vec<EvaluationRecord>,
    pub best_parameters: Option<Vec<f64>>,
    pub best_energy: Option<f64>,
    pub best_interval: Option<Interval>,
    pub exact_reference_at_best: Option<f64>,
    pub exact_reference_method: String,
    pub completed: bool,
    pub stop_reason: Option<String>,
    pub parameter_provenance: Vec<String>,
    pub budget: HybridBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridRunStatus {
    Completed,
    BudgetExhausted,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridOutcome {
    pub schema_version: u32,
    pub status: HybridRunStatus,
    pub report: HybridReport,
    pub checkpoint: HybridCheckpoint,
}

impl HybridOutcome {
    pub fn write_artifact(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                RuntimeError::io(format!("cannot create artifact dir: {error}"))
            })?;
        }
        let bytes = serde_json::to_vec_pretty(self)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, bytes)
            .map_err(|error| RuntimeError::io(format!("cannot write artifact: {error}")))?;
        fs::rename(&temporary, path)
            .map_err(|error| RuntimeError::io(format!("cannot finalize artifact: {error}")))?;
        Ok(())
    }
}

pub fn write_checkpoint(checkpoint: &HybridCheckpoint, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| RuntimeError::io(format!("cannot create checkpoint dir: {error}")))?;
    }
    let bytes = serde_json::to_vec_pretty(checkpoint)?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, bytes)
        .map_err(|error| RuntimeError::io(format!("cannot write checkpoint: {error}")))?;
    fs::rename(&temporary, path)
        .map_err(|error| RuntimeError::io(format!("cannot finalize checkpoint: {error}")))?;
    Ok(())
}

pub fn read_checkpoint(path: &Path) -> Result<HybridCheckpoint> {
    let text = fs::read_to_string(path)
        .map_err(|error| RuntimeError::io(format!("cannot read checkpoint: {error}")))?;
    let checkpoint: HybridCheckpoint = serde_json::from_str(&text)?;
    checkpoint.validate_schema()?;
    Ok(checkpoint)
}

impl HybridCheckpoint {
    fn validate_schema(&self) -> Result<()> {
        if self.schema_version != HYBRID_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported hybrid checkpoint schema",
            ));
        }
        Ok(())
    }
}

pub fn run_hybrid(
    spec: &HybridSpec,
    budget: &HybridBudget,
    evaluator: &mut dyn QuantumExpectationEvaluator,
    optimizer: &mut dyn OptimizerCallback,
    checkpoint: Option<HybridCheckpoint>,
    cancel: &CancelToken,
) -> Result<HybridOutcome> {
    spec.validate(&Limits::default())?;
    budget.validate()?;
    let spec_hash = spec.hash()?;
    let terms = spec.ansatz.observable.terms.len() as u64;
    if terms > budget.max_terms_per_evaluation {
        return Err(RuntimeError::budget(
            "workflow observable term count exceeds the per-evaluation budget",
        ));
    }
    let mut state = match checkpoint {
        Some(checkpoint) => {
            checkpoint.validate(spec)?;
            if checkpoint.completed {
                let report = build_report(spec, budget, &checkpoint)?;
                return Ok(HybridOutcome {
                    schema_version: HYBRID_SCHEMA_VERSION,
                    status: HybridRunStatus::Completed,
                    report,
                    checkpoint,
                });
            }
            optimizer.restore(&checkpoint.optimizer_state)?;
            checkpoint
        }
        None => HybridCheckpoint {
            schema_version: HYBRID_SCHEMA_VERSION,
            spec_hash: spec_hash.clone(),
            evaluations: 0,
            shots_used: 0,
            best_parameters: None,
            best_energy: None,
            best_interval: None,
            history: Vec::new(),
            completed: false,
            stop_reason: None,
            pending: None,
            optimizer_state: serde_json::Value::Null,
        },
    };
    let mut status = HybridRunStatus::Completed;
    loop {
        if cancel.is_cancelled() {
            status = HybridRunStatus::Cancelled;
            state.stop_reason = Some("cancelled".to_string());
            break;
        }
        let decision = match state.pending.take() {
            Some(decision) => decision,
            None => optimizer.start(spec)?,
        };
        match decision {
            OptimizerDecision::Stop { reason } => {
                state.completed = true;
                state.stop_reason = Some(reason);
                break;
            }
            OptimizerDecision::Evaluate { parameters, reason } => {
                if parameters.len() != spec.ansatz.parameter_names.len()
                    || parameters.iter().any(|value| !value.is_finite())
                {
                    return Err(RuntimeError::invalid(
                        "optimizer proposed an invalid parameter vector",
                    ));
                }
                if state.evaluations >= budget.max_evaluations {
                    status = HybridRunStatus::BudgetExhausted;
                    state.pending = Some(OptimizerDecision::Evaluate { parameters, reason });
                    state.stop_reason = Some("evaluation_budget_exhausted".to_string());
                    break;
                }
                let remaining = budget.max_total_shots.saturating_sub(state.shots_used);
                if !evaluator.is_exact() && remaining < evaluator.min_shots_per_evaluation() {
                    status = HybridRunStatus::BudgetExhausted;
                    state.pending = Some(OptimizerDecision::Evaluate { parameters, reason });
                    state.stop_reason = Some("shot_budget_exhausted".to_string());
                    break;
                }
                let bound_circuit = spec.ansatz.bind(&parameters)?;
                if !bound_circuit.is_fully_bound() {
                    return Err(RuntimeError::internal(
                        "workflow binding did not produce a fully bound circuit",
                    ));
                }
                let sample = evaluator.evaluate(
                    &bound_circuit,
                    &spec.ansatz.observable,
                    state.evaluations,
                    remaining,
                )?;
                if !sample.value.is_finite() {
                    return Err(RuntimeError::internal(
                        "workflow evaluator returned a non-finite expectation",
                    ));
                }
                let record = EvaluationRecord {
                    evaluation_index: state.evaluations,
                    parameters: parameters.clone(),
                    value: sample.value,
                    lower: sample.interval.map(|interval| interval.lower),
                    upper: sample.interval.map(|interval| interval.upper),
                    shots: sample.shots,
                    exact: sample.exact,
                    proxy: sample.proxy,
                    method: sample.method.clone(),
                    reason: reason.clone(),
                };
                state.shots_used = state
                    .shots_used
                    .checked_add(sample.shots)
                    .ok_or_else(|| RuntimeError::budget("workflow shot count overflow"))?;
                if state
                    .best_energy
                    .map(|best| sample.value < best)
                    .unwrap_or(true)
                {
                    state.best_energy = Some(sample.value);
                    state.best_parameters = Some(parameters.clone());
                    state.best_interval = sample.interval;
                }
                state.history.push(record);
                state.evaluations = state
                    .evaluations
                    .checked_add(1)
                    .ok_or_else(|| RuntimeError::budget("workflow evaluation overflow"))?;
                let context = OptimizerContext {
                    evaluation_index: state.evaluations - 1,
                    parameters,
                    sample,
                    reason,
                };
                state.pending = Some(optimizer.observe(&context)?);
                state.optimizer_state = optimizer.snapshot()?;
            }
        }
    }
    if state.completed {
        status = HybridRunStatus::Completed;
    }
    let report = build_report(spec, budget, &state)?;
    Ok(HybridOutcome {
        schema_version: HYBRID_SCHEMA_VERSION,
        status,
        report,
        checkpoint: state,
    })
}

fn build_report(
    spec: &HybridSpec,
    budget: &HybridBudget,
    state: &HybridCheckpoint,
) -> Result<HybridReport> {
    let mut exact_reference = None;
    let mut exact_method = "not_computed".to_string();
    if let Some(parameters) = &state.best_parameters {
        let circuit = spec.ansatz.bind(parameters)?;
        let value = qrt_sim::exact_expectation(
            &circuit,
            &spec.ansatz.observable,
            qrt_sim::KernelMode::Reference,
            &Limits::default(),
            &CancelToken::new(),
        )?;
        exact_reference = Some(value);
        exact_method = "exact_state_vector_reference".to_string();
    }
    Ok(HybridReport {
        schema_version: HYBRID_SCHEMA_VERSION,
        spec_hash: state.spec_hash.clone(),
        spec_name: spec.name.clone(),
        kind: spec.kind,
        evaluations: state.evaluations,
        shots_used: state.shots_used,
        history: state.history.clone(),
        best_parameters: state.best_parameters.clone(),
        best_energy: state.best_energy,
        best_interval: state.best_interval,
        exact_reference_at_best: exact_reference,
        exact_reference_method: exact_method,
        completed: state.completed,
        stop_reason: state.stop_reason.clone(),
        parameter_provenance: spec.ansatz.parameter_names.clone(),
        budget: budget.clone(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GradientState {
    current: Vec<f64>,
    plus_energies: Vec<f64>,
    minus_energies: Vec<f64>,
    parameter_index: usize,
    iteration: u64,
    phase: String,
    central: Vec<f64>,
}

pub struct GradientDescentOptimizer {
    learning_rate: f64,
    max_iterations: u64,
    tolerance: f64,
    state: GradientState,
}

impl GradientDescentOptimizer {
    pub fn new(learning_rate: f64, max_iterations: u64, tolerance: f64) -> Result<Self> {
        if !learning_rate.is_finite() || learning_rate <= 0.0 {
            return Err(RuntimeError::invalid(
                "gradient learning rate must be finite and positive",
            ));
        }
        if max_iterations == 0 || max_iterations > 100_000 {
            return Err(RuntimeError::invalid(
                "gradient iteration count is outside a safe range",
            ));
        }
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err(RuntimeError::invalid(
                "gradient tolerance must be finite and nonnegative",
            ));
        }
        Ok(Self {
            learning_rate,
            max_iterations,
            tolerance,
            state: GradientState {
                current: Vec::new(),
                plus_energies: Vec::new(),
                minus_energies: Vec::new(),
                parameter_index: 0,
                iteration: 0,
                phase: "start".to_string(),
                central: Vec::new(),
            },
        })
    }

    fn shift(parameters: &[f64], index: usize, delta: f64) -> Result<Vec<f64>> {
        let mut out = parameters.to_vec();
        let value = out
            .get_mut(index)
            .ok_or_else(|| RuntimeError::internal("gradient shift index out of range"))?;
        *value += delta;
        if out.iter().any(|value| !value.is_finite()) {
            return Err(RuntimeError::invalid(
                "gradient parameter shift is not finite",
            ));
        }
        Ok(out)
    }
}

impl OptimizerCallback for GradientDescentOptimizer {
    fn start(&mut self, spec: &HybridSpec) -> Result<OptimizerDecision> {
        self.state.current = spec.initial_parameters.clone();
        self.state.phase = "central".to_string();
        Ok(OptimizerDecision::Evaluate {
            parameters: self.state.current.clone(),
            reason: "gradient central evaluation".to_string(),
        })
    }

    fn observe(&mut self, context: &OptimizerContext) -> Result<OptimizerDecision> {
        match self.state.phase.as_str() {
            "central" => {
                self.state.central = context.parameters.clone();
                self.state.plus_energies.clear();
                self.state.minus_energies.clear();
                self.state.parameter_index = 0;
                self.state.phase = "plus".to_string();
                Ok(OptimizerDecision::Evaluate {
                    parameters: Self::shift(
                        &self.state.central,
                        self.state.parameter_index,
                        std::f64::consts::FRAC_PI_2,
                    )?,
                    reason: format!("parameter-shift plus {}", self.state.parameter_index),
                })
            }
            "plus" => {
                self.state.plus_energies.push(context.sample.value);
                self.state.parameter_index += 1;
                if self.state.parameter_index < self.state.central.len() {
                    Ok(OptimizerDecision::Evaluate {
                        parameters: Self::shift(
                            &self.state.central,
                            self.state.parameter_index,
                            std::f64::consts::FRAC_PI_2,
                        )?,
                        reason: format!("parameter-shift plus {}", self.state.parameter_index),
                    })
                } else {
                    self.state.parameter_index = 0;
                    self.state.minus_energies.clear();
                    self.state.phase = "minus".to_string();
                    Ok(OptimizerDecision::Evaluate {
                        parameters: Self::shift(
                            &self.state.central,
                            self.state.parameter_index,
                            -std::f64::consts::FRAC_PI_2,
                        )?,
                        reason: "parameter-shift minus 0".to_string(),
                    })
                }
            }
            "minus" => {
                self.state.minus_energies.push(context.sample.value);
                self.state.parameter_index += 1;
                if self.state.parameter_index < self.state.central.len() {
                    return Ok(OptimizerDecision::Evaluate {
                        parameters: Self::shift(
                            &self.state.central,
                            self.state.parameter_index,
                            -std::f64::consts::FRAC_PI_2,
                        )?,
                        reason: format!("parameter-shift minus {}", self.state.parameter_index),
                    });
                }
                if self.state.minus_energies.len() != self.state.plus_energies.len() {
                    return Err(RuntimeError::internal(
                        "gradient state lost a minus-shift energy",
                    ));
                }
                let mut next = self.state.central.clone();
                let mut gradient_norm = 0.0f64;
                for (index, value) in next.iter_mut().enumerate() {
                    let gradient =
                        (self.state.plus_energies[index] - self.state.minus_energies[index]) / 2.0;
                    gradient_norm += gradient * gradient;
                    *value -= self.learning_rate * gradient;
                }
                gradient_norm = gradient_norm.sqrt();
                self.state.iteration += 1;
                if self.state.iteration >= self.max_iterations || gradient_norm <= self.tolerance {
                    self.state.phase = "done".to_string();
                    return Ok(OptimizerDecision::Stop {
                        reason: "gradient_converged_or_iteration_limit".to_string(),
                    });
                }
                self.state.current = next.clone();
                self.state.phase = "central".to_string();
                Ok(OptimizerDecision::Evaluate {
                    parameters: next,
                    reason: format!("gradient iteration {}", self.state.iteration),
                })
            }
            _ => Ok(OptimizerDecision::Stop {
                reason: "gradient_already_stopped".to_string(),
            }),
        }
    }

    fn snapshot(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.state)?)
    }

    fn restore(&mut self, value: &serde_json::Value) -> Result<()> {
        if value.is_null() {
            return Ok(());
        }
        self.state = serde_json::from_value(value.clone())?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweepState {
    index: usize,
}

pub struct SweepOptimizer {
    points: Vec<Vec<f64>>,
    state: SweepState,
}

impl SweepOptimizer {
    pub fn new(points: Vec<Vec<f64>>) -> Result<Self> {
        if points.is_empty() || points.len() > 100_000 {
            return Err(RuntimeError::invalid(
                "sweep point count is outside a safe range",
            ));
        }
        if points
            .iter()
            .any(|point| point.is_empty() || point.iter().any(|value| !value.is_finite()))
        {
            return Err(RuntimeError::invalid(
                "sweep contains an invalid parameter point",
            ));
        }
        Ok(Self {
            points,
            state: SweepState { index: 0 },
        })
    }

    pub fn grid_1d(values: Vec<f64>) -> Result<Self> {
        Self::new(values.into_iter().map(|value| vec![value]).collect())
    }

    pub fn grid_2d(gamma_values: &[f64], beta_values: &[f64]) -> Result<Self> {
        let mut points = Vec::with_capacity(gamma_values.len() * beta_values.len());
        for gamma in gamma_values {
            for beta in beta_values {
                points.push(vec![*gamma, *beta]);
            }
        }
        Self::new(points)
    }
}

impl OptimizerCallback for SweepOptimizer {
    fn start(&mut self, _spec: &HybridSpec) -> Result<OptimizerDecision> {
        self.state.index = 0;
        Ok(OptimizerDecision::Evaluate {
            parameters: self.points[0].clone(),
            reason: "sweep point 0".to_string(),
        })
    }

    fn observe(&mut self, _context: &OptimizerContext) -> Result<OptimizerDecision> {
        self.state.index = self
            .state
            .index
            .checked_add(1)
            .ok_or_else(|| RuntimeError::budget("sweep index overflow"))?;
        if self.state.index >= self.points.len() {
            Ok(OptimizerDecision::Stop {
                reason: "sweep_complete".to_string(),
            })
        } else {
            Ok(OptimizerDecision::Evaluate {
                parameters: self.points[self.state.index].clone(),
                reason: format!("sweep point {}", self.state.index),
            })
        }
    }

    fn snapshot(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.state)?)
    }

    fn restore(&mut self, value: &serde_json::Value) -> Result<()> {
        if value.is_null() {
            return Ok(());
        }
        let state: SweepState = serde_json::from_value(value.clone())?;
        if state.index > self.points.len() {
            return Err(RuntimeError::invalid(
                "checkpoint sweep index exceeds the supplied grid",
            ));
        }
        self.state = state;
        Ok(())
    }
}

pub fn vqe_ry_spec(initial_theta: f64) -> Result<HybridSpec> {
    let mut circuit = Circuit::new(1, 0);
    circuit.declare_parameter("theta")?;
    circuit.add_rotation(Gate::Ry, 0, Expr::param("theta")?)?;
    let observable = PauliSum::parse("0.5*Z+0.5*X", 1, None)?;
    Ok(HybridSpec {
        name: "vqe-ry-h0.5z0.5x".to_string(),
        kind: HybridKind::Vqe,
        ansatz: ParameterizedAnsatz {
            circuit,
            observable,
            parameter_names: vec!["theta".to_string()],
        },
        initial_parameters: vec![initial_theta],
    })
}

pub fn qaoa_maxcut_two_node_spec(initial_gamma: f64, initial_beta: f64) -> Result<HybridSpec> {
    let mut circuit = Circuit::new(2, 0);
    circuit.declare_parameter("gamma")?;
    circuit.declare_parameter("beta")?;
    circuit.add_gate(Gate::H, &[0])?;
    circuit.add_gate(Gate::H, &[1])?;
    circuit.add_gate(Gate::Cx, &[0, 1])?;
    circuit.add_rotation(Gate::Rz, 1, Expr::param("gamma")?)?;
    circuit.add_gate(Gate::Cx, &[0, 1])?;
    circuit.add_rotation(Gate::Rx, 0, Expr::param("beta")?)?;
    circuit.add_rotation(Gate::Rx, 1, Expr::param("beta")?)?;
    // Cost Hamiltonian for two-node MaxCut: minimizing it maximizes the cut.
    let observable = PauliSum::parse("0.5*ZZ-0.5*II", 2, None)?;
    Ok(HybridSpec {
        name: "qaoa-maxcut-2node-p1".to_string(),
        kind: HybridKind::Qaoa,
        ansatz: ParameterizedAnsatz {
            circuit,
            observable,
            parameter_names: vec!["gamma".to_string(), "beta".to_string()],
        },
        initial_parameters: vec![initial_gamma, initial_beta],
    })
}

pub fn parameter_sweep_spec(
    name: &str,
    initial_parameters: Vec<f64>,
    observable: PauliSum,
    circuit: Circuit,
    parameter_names: Vec<String>,
) -> Result<HybridSpec> {
    Ok(HybridSpec {
        name: name.to_string(),
        kind: HybridKind::ParameterSweep,
        ansatz: ParameterizedAnsatz {
            circuit,
            observable,
            parameter_names,
        },
        initial_parameters,
    })
}

/// Default adaptive configuration suitable for the small hybrid examples.
pub fn example_adaptive_config(shots: u64) -> AdaptiveEngineConfig {
    AdaptiveEngineConfig {
        epsilon: 0.05,
        confidence: 0.95,
        min_shots: 32,
        max_shots: shots,
        max_looks: 8,
        stop_rule: StopRule::AnytimeConfidenceSequence,
        allocation: AllocationPolicy::VarianceAware,
        pilot_shots: 8,
        min_term_shots: 8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    #[test]
    fn exact_vqe_gradient_matches_reference_and_improves() {
        let spec = vqe_ry_spec(0.0).unwrap();
        let mut evaluator = ExactEvaluator::new(limits());
        let mut optimizer = GradientDescentOptimizer::new(0.2, 20, 1e-10).unwrap();
        let outcome = run_hybrid(
            &spec,
            &HybridBudget::default(),
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(outcome.status, HybridRunStatus::Completed);
        let report = &outcome.report;
        let best = report.best_energy.unwrap();
        assert!(best < report.history[0].value - 0.4);
        let reference = report.exact_reference_at_best.unwrap();
        assert!((best - reference).abs() < 1e-10);
        assert!(report.best_parameters.is_some());
        assert_eq!(report.parameter_provenance, vec!["theta".to_string()]);
    }

    #[test]
    fn adaptive_sweep_vqe_agrees_with_exact_reference_within_interval() {
        let spec = vqe_ry_spec(0.0).unwrap();
        let theta_values = (0..=12)
            .map(|index| index as f64 * std::f64::consts::PI / 12.0)
            .collect::<Vec<_>>();
        let mut evaluator = AdaptiveEvaluator::new(example_adaptive_config(512), 2026, limits());
        let mut optimizer = SweepOptimizer::grid_1d(theta_values).unwrap();
        let budget = HybridBudget {
            max_evaluations: 32,
            max_total_shots: 32 * 512,
            max_terms_per_evaluation: 16,
        };
        let outcome = run_hybrid(
            &spec,
            &budget,
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(outcome.status, HybridRunStatus::Completed);
        let report = &outcome.report;
        let best = report.best_energy.unwrap();
        let exact = report.exact_reference_at_best.unwrap();
        let interval = report.best_interval.unwrap();
        assert!(
            interval.lower <= exact && exact <= interval.upper,
            "exact {exact} not in interval {interval:?} around {best}"
        );
        assert!((best - exact).abs() <= 0.1);
        assert_eq!(report.history.len(), 13);
        assert!(report.history.iter().all(|record| !record.exact));
    }

    #[test]
    fn qaoa_sweep_reaches_a_positive_cut_and_is_typed() {
        let spec = qaoa_maxcut_two_node_spec(0.0, 0.0).unwrap();
        let gammas: Vec<f64> = (0..=8)
            .map(|index| index as f64 * std::f64::consts::PI / 8.0)
            .collect();
        let betas: Vec<f64> = (0..=16)
            .map(|index| index as f64 * std::f64::consts::PI / 16.0)
            .collect();
        let mut evaluator = ExactEvaluator::new(limits());
        let mut optimizer = SweepOptimizer::grid_2d(&gammas, &betas).unwrap();
        let budget = HybridBudget {
            max_evaluations: 256,
            max_total_shots: 1_000_000,
            max_terms_per_evaluation: 8,
        };
        let outcome = run_hybrid(
            &spec,
            &budget,
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(outcome.status, HybridRunStatus::Completed);
        let best = outcome.report.best_energy.unwrap();
        assert!(
            best < -0.99,
            "QAOA best cost {best} did not reach a near-optimal cut"
        );
        assert_eq!(outcome.report.history.len(), 153);
        assert_eq!(outcome.report.kind, HybridKind::Qaoa);
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_hybrid_qaoa.json");
        outcome.write_artifact(&output).unwrap();
    }

    #[test]
    fn checkpoint_resume_reproduces_uninterrupted_result() {
        let spec = vqe_ry_spec(0.0).unwrap();
        let theta_values = (0..=10)
            .map(|index| index as f64 * std::f64::consts::PI / 10.0)
            .collect::<Vec<_>>();
        let full_config = example_adaptive_config(256);
        let mut full_evaluator = AdaptiveEvaluator::new(full_config.clone(), 77, limits());
        let mut full_optimizer = SweepOptimizer::grid_1d(theta_values.clone()).unwrap();
        let full_budget = HybridBudget {
            max_evaluations: 64,
            max_total_shots: 64 * 256,
            max_terms_per_evaluation: 8,
        };
        let full = run_hybrid(
            &spec,
            &full_budget,
            &mut full_evaluator,
            &mut full_optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();

        let interrupted_budget = HybridBudget {
            max_evaluations: 4,
            ..full_budget.clone()
        };
        let mut first_evaluator = AdaptiveEvaluator::new(full_config.clone(), 77, limits());
        let mut first_optimizer = SweepOptimizer::grid_1d(theta_values.clone()).unwrap();
        let first = run_hybrid(
            &spec,
            &interrupted_budget,
            &mut first_evaluator,
            &mut first_optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(first.status, HybridRunStatus::BudgetExhausted);
        assert!(!first.checkpoint.completed);
        let mut second_evaluator = AdaptiveEvaluator::new(full_config, 77, limits());
        let mut second_optimizer = SweepOptimizer::grid_1d(theta_values).unwrap();
        let resumed = run_hybrid(
            &spec,
            &full_budget,
            &mut second_evaluator,
            &mut second_optimizer,
            Some(first.checkpoint),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(resumed.status, HybridRunStatus::Completed);
        assert_eq!(resumed.report.history, full.report.history);
        assert_eq!(resumed.report.best_energy, full.report.best_energy);
        assert_eq!(resumed.report.shots_used, full.report.shots_used);
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_hybrid_vqe.json");
        resumed.write_artifact(&output).unwrap();
        let checkpoint_path = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_hybrid_vqe_checkpoint.json");
        write_checkpoint(&resumed.checkpoint, &checkpoint_path).unwrap();
        assert_eq!(
            read_checkpoint(&checkpoint_path).unwrap().best_energy,
            resumed.checkpoint.best_energy
        );
    }

    #[test]
    fn budgets_cancellation_and_checkpoint_mismatch_fail_closed() {
        let spec = vqe_ry_spec(0.0).unwrap();
        let mut evaluator = ExactEvaluator::new(limits());
        let mut optimizer = SweepOptimizer::grid_1d(vec![0.0, 0.1]).unwrap();
        let zero_budget = HybridBudget {
            max_evaluations: 0,
            ..HybridBudget::default()
        };
        assert!(run_hybrid(
            &spec,
            &zero_budget,
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new()
        )
        .is_err());
        let token = CancelToken::new();
        token.cancel();
        let mut optimizer = SweepOptimizer::grid_1d(vec![0.0, 0.1]).unwrap();
        let cancelled = run_hybrid(
            &spec,
            &HybridBudget::default(),
            &mut evaluator,
            &mut optimizer,
            None,
            &token,
        )
        .unwrap();
        assert_eq!(cancelled.status, HybridRunStatus::Cancelled);
        let mut different = vqe_ry_spec(0.5).unwrap();
        different.name = "different-spec".to_string();
        let checkpoint = cancelled.checkpoint;
        assert!(checkpoint.validate(&different).is_err());
        let mut optimizer = SweepOptimizer::grid_1d(vec![0.0, 0.1]).unwrap();
        let mut evaluator = ExactEvaluator::new(limits());
        assert!(run_hybrid(
            &different,
            &HybridBudget::default(),
            &mut evaluator,
            &mut optimizer,
            Some(HybridCheckpoint {
                spec_hash: spec.hash().unwrap(),
                ..checkpoint
            }),
            &CancelToken::new()
        )
        .is_err());
    }

    #[test]
    fn artifact_roundtrip_is_atomic_and_valid_json() {
        let spec = vqe_ry_spec(0.0).unwrap();
        let mut evaluator = ExactEvaluator::new(limits());
        let mut optimizer = SweepOptimizer::grid_1d(vec![0.0]).unwrap();
        let outcome = run_hybrid(
            &spec,
            &HybridBudget::default(),
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        let directory =
            std::env::temp_dir().join(format!("qrt-hybrid-test-{}", std::process::id()));
        let path = directory.join("outcome.json");
        outcome.write_artifact(&path).unwrap();
        let parsed: HybridOutcome =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.report.spec_name, outcome.report.spec_name);
        let checkpoint_path = directory.join("checkpoint.json");
        write_checkpoint(&outcome.checkpoint, &checkpoint_path).unwrap();
        let loaded = read_checkpoint(&checkpoint_path).unwrap();
        assert_eq!(loaded.evaluations, outcome.checkpoint.evaluations);
        let _ = fs::remove_dir_all(directory);
    }
}
