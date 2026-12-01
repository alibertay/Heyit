//! Uncertainty-aware Pareto planning with hard feasibility filtering and a
//! disabled-by-default online bandit. Planning is pure and never submits work.
//!
//! Unknown cost or latency is not zero. If a hard constraint depends on an
//! unknown value the candidate is rejected. Approximation is rejected unless the
//! request explicitly opts in. Selection is deterministic; ties are broken by
//! backend/method identifiers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use qrt_core::{hash_bytes, Result, RuntimeError};

pub const ADAPTIVE_PLAN_SCHEMA_VERSION: u32 = 1;
pub const BANDIT_STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    MeasuredLocal,
    CalibratedModel,
    SyntheticReplay,
    ProviderSynthetic,
    ProviderReplay,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccuracyEstimate {
    pub expected_abs_error: f64,
    pub upper_abs_error: f64,
    pub confidence: f64,
    pub source: EvidenceSource,
}

impl AccuracyEstimate {
    pub fn validate(&self) -> Result<()> {
        if !self.expected_abs_error.is_finite()
            || !self.upper_abs_error.is_finite()
            || self.expected_abs_error < 0.0
            || self.upper_abs_error < self.expected_abs_error
        {
            return Err(RuntimeError::invalid(
                "accuracy estimate bounds are invalid",
            ));
        }
        if !(self.confidence > 0.0 && self.confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "accuracy confidence must be in (0, 1)",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCandidate {
    pub backend: String,
    pub method: String,
    pub accuracy: AccuracyEstimate,
    pub cost_microusd: Option<u64>,
    pub latency_seconds: Option<f64>,
    pub memory_bytes: u64,
    pub approximate: bool,
    pub available: bool,
    pub stale: bool,
    pub notes: Vec<String>,
}

impl PlanCandidate {
    pub fn id(&self) -> String {
        format!("{}::{}", self.backend, self.method)
    }

    fn validate(&self) -> Result<()> {
        self.accuracy.validate()?;
        if self.backend.is_empty() || self.method.is_empty() {
            return Err(RuntimeError::invalid(
                "candidate backend and method must not be empty",
            ));
        }
        if let Some(latency) = self.latency_seconds {
            if !latency.is_finite() || latency < 0.0 {
                return Err(RuntimeError::invalid(
                    "candidate latency must be finite and nonnegative",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanConstraints {
    pub max_abs_error: Option<f64>,
    pub min_confidence: f64,
    pub max_cost_microusd: Option<u64>,
    pub max_latency_seconds: Option<f64>,
    pub max_memory_bytes: Option<u64>,
    pub allow_approximation: bool,
}

impl Default for PlanConstraints {
    fn default() -> Self {
        Self {
            max_abs_error: None,
            min_confidence: 0.0,
            max_cost_microusd: Some(0),
            max_latency_seconds: None,
            max_memory_bytes: None,
            allow_approximation: false,
        }
    }
}

impl PlanConstraints {
    pub fn validate(&self) -> Result<()> {
        if let Some(error) = self.max_abs_error {
            if !error.is_finite() || error <= 0.0 {
                return Err(RuntimeError::invalid(
                    "max_abs_error must be finite and positive",
                ));
            }
        }
        if !(self.min_confidence >= 0.0 && self.min_confidence < 1.0) {
            return Err(RuntimeError::invalid("min_confidence must be in [0, 1)"));
        }
        if let Some(latency) = self.max_latency_seconds {
            if !latency.is_finite() || latency < 0.0 {
                return Err(RuntimeError::invalid(
                    "max_latency_seconds must be finite and nonnegative",
                ));
            }
        }
        Ok(())
    }

    pub fn hash(&self) -> Result<String> {
        Ok(hash_bytes(&serde_json::to_vec(self)?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "objective", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanObjective {
    MinCost,
    MinLatency,
    MinError,
    Balanced {
        cost_weight: f64,
        latency_weight: f64,
        error_weight: f64,
    },
}

impl PlanObjective {
    fn validate(self) -> Result<()> {
        if let Self::Balanced {
            cost_weight,
            latency_weight,
            error_weight,
        } = self
        {
            let weights = [cost_weight, latency_weight, error_weight];
            if weights
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
                || weights.iter().all(|value| *value == 0.0)
            {
                return Err(RuntimeError::invalid(
                    "balanced weights must be finite, nonnegative and not all zero",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectionCode {
    Unavailable,
    Stale,
    ApproximateNotAllowed,
    ConfidenceTooLow,
    AccuracyTooCoarse,
    CostUnknown,
    CostExceeded,
    LatencyUnknown,
    LatencyExceeded,
    MemoryExceeded,
    UnknownMetric,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRejection {
    pub candidate: String,
    pub code: RejectionCode,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParetoPoint {
    pub candidate: String,
    pub backend: String,
    pub method: String,
    pub upper_abs_error: f64,
    pub expected_abs_error: f64,
    pub confidence: f64,
    pub cost_microusd: u64,
    pub latency_seconds: f64,
    pub memory_bytes: u64,
    pub approximate: bool,
    pub accuracy_source: EvidenceSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParetoPlan {
    pub schema_version: u32,
    pub plan_hash: String,
    pub selected: String,
    pub objective: PlanObjective,
    pub strategy: String,
    pub frontier: Vec<ParetoPoint>,
    pub rejected: Vec<PlanRejection>,
    pub constraints_hash: String,
    pub approximation_opt_in: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InfeasiblePlan {
    pub schema_version: u32,
    pub constraints_hash: String,
    pub rejected: Vec<PlanRejection>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdaptivePlanOutcome {
    Feasible(ParetoPlan),
    Infeasible(InfeasiblePlan),
}

pub fn plan_pareto(
    candidates: &[PlanCandidate],
    constraints: &PlanConstraints,
    objective: PlanObjective,
) -> Result<AdaptivePlanOutcome> {
    constraints.validate()?;
    objective.validate()?;
    let constraints_hash = constraints.hash()?;
    let mut ids = std::collections::BTreeSet::new();
    for candidate in candidates {
        candidate.validate()?;
        if !ids.insert(candidate.id()) {
            return Err(RuntimeError::invalid(format!(
                "duplicate planner candidate '{}'",
                candidate.id()
            )));
        }
    }
    let mut feasible = Vec::new();
    let mut rejected = Vec::new();
    for candidate in candidates {
        if let Some(reason) = hard_rejection(candidate, constraints) {
            rejected.push(reason);
        } else {
            feasible.push(candidate);
        }
    }
    rejected.sort_by(|a, b| {
        a.candidate
            .cmp(&b.candidate)
            .then_with(|| rejection_rank(a.code).cmp(&rejection_rank(b.code)))
    });
    if feasible.is_empty() {
        return Ok(AdaptivePlanOutcome::Infeasible(InfeasiblePlan {
            schema_version: ADAPTIVE_PLAN_SCHEMA_VERSION,
            constraints_hash,
            rejected,
            reason: "no candidate satisfies all hard constraints".to_string(),
        }));
    }
    let mut points: Vec<ParetoPoint> = feasible
        .iter()
        .map(|candidate| ParetoPoint {
            candidate: candidate.id(),
            backend: candidate.backend.clone(),
            method: candidate.method.clone(),
            upper_abs_error: candidate.accuracy.upper_abs_error,
            expected_abs_error: candidate.accuracy.expected_abs_error,
            confidence: candidate.accuracy.confidence,
            cost_microusd: candidate.cost_microusd.unwrap_or(u64::MAX),
            latency_seconds: candidate.latency_seconds.unwrap_or(f64::INFINITY),
            memory_bytes: candidate.memory_bytes,
            approximate: candidate.approximate,
            accuracy_source: candidate.accuracy.source,
        })
        .collect();
    points.sort_by(|a, b| {
        a.upper_abs_error
            .partial_cmp(&b.upper_abs_error)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cost_microusd.cmp(&b.cost_microusd))
            .then_with(|| {
                a.latency_seconds
                    .partial_cmp(&b.latency_seconds)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.candidate.cmp(&b.candidate))
    });
    let frontier = pareto_frontier(&points);
    let selected = select_point(&frontier, objective)?;
    let selected_id = selected.candidate.clone();
    let selected_approximate = selected.approximate;
    let mut plan = ParetoPlan {
        schema_version: ADAPTIVE_PLAN_SCHEMA_VERSION,
        plan_hash: String::new(),
        selected: selected_id,
        objective,
        strategy: match objective {
            PlanObjective::MinCost => "pareto_min_cost",
            PlanObjective::MinLatency => "pareto_min_latency",
            PlanObjective::MinError => "pareto_min_error",
            PlanObjective::Balanced { .. } => "pareto_balanced",
        }
        .to_string(),
        frontier,
        rejected,
        constraints_hash,
        approximation_opt_in: selected_approximate,
    };
    plan.plan_hash = plan.compute_hash()?;
    Ok(AdaptivePlanOutcome::Feasible(plan))
}

impl ParetoPlan {
    fn compute_hash(&self) -> Result<String> {
        let mut copy = self.clone();
        copy.plan_hash.clear();
        Ok(hash_bytes(&serde_json::to_vec(&copy)?))
    }

    pub fn verify_hash(&self) -> Result<()> {
        if self.plan_hash.is_empty() || self.compute_hash()? != self.plan_hash {
            return Err(RuntimeError::invalid(
                "Pareto plan hash does not match plan content",
            ));
        }
        Ok(())
    }
}

fn rejection_rank(code: RejectionCode) -> u8 {
    match code {
        RejectionCode::Unavailable => 0,
        RejectionCode::Stale => 1,
        RejectionCode::ApproximateNotAllowed => 2,
        RejectionCode::ConfidenceTooLow => 3,
        RejectionCode::AccuracyTooCoarse => 4,
        RejectionCode::CostUnknown => 5,
        RejectionCode::CostExceeded => 6,
        RejectionCode::LatencyUnknown => 7,
        RejectionCode::LatencyExceeded => 8,
        RejectionCode::MemoryExceeded => 9,
        RejectionCode::UnknownMetric => 10,
    }
}

fn hard_rejection(
    candidate: &PlanCandidate,
    constraints: &PlanConstraints,
) -> Option<PlanRejection> {
    let id = candidate.id();
    let reject = |code, detail: String| {
        Some(PlanRejection {
            candidate: id.clone(),
            code,
            detail,
        })
    };
    if !candidate.available {
        return reject(
            RejectionCode::Unavailable,
            "candidate is not currently available".to_string(),
        );
    }
    if candidate.stale {
        return reject(
            RejectionCode::Stale,
            "candidate capability/calibration snapshot is stale".to_string(),
        );
    }
    if candidate.approximate && !constraints.allow_approximation {
        return reject(
            RejectionCode::ApproximateNotAllowed,
            "approximate candidate requires explicit opt-in".to_string(),
        );
    }
    if candidate.accuracy.confidence < constraints.min_confidence {
        return reject(
            RejectionCode::ConfidenceTooLow,
            format!(
                "confidence {:.4} is below required {:.4}",
                candidate.accuracy.confidence, constraints.min_confidence
            ),
        );
    }
    if let Some(max_error) = constraints.max_abs_error {
        if candidate.accuracy.upper_abs_error > max_error {
            return reject(
                RejectionCode::AccuracyTooCoarse,
                format!(
                    "conservative error {:.6} exceeds target {:.6}",
                    candidate.accuracy.upper_abs_error, max_error
                ),
            );
        }
    }
    if let Some(max_cost) = constraints.max_cost_microusd {
        match candidate.cost_microusd {
            Some(cost) if cost <= max_cost => {}
            Some(cost) => {
                return reject(
                    RejectionCode::CostExceeded,
                    format!("cost {cost} micro-USD exceeds cap {max_cost}"),
                )
            }
            None => {
                return reject(
                    RejectionCode::CostUnknown,
                    "cost is unknown; a hard cost cap cannot be guaranteed".to_string(),
                )
            }
        }
    }
    if let Some(max_latency) = constraints.max_latency_seconds {
        match candidate.latency_seconds {
            Some(latency) if latency <= max_latency => {}
            Some(latency) => {
                return reject(
                    RejectionCode::LatencyExceeded,
                    format!("latency {latency:.6}s exceeds deadline {max_latency:.6}s"),
                )
            }
            None => {
                return reject(
                    RejectionCode::LatencyUnknown,
                    "latency is unknown; a hard deadline cannot be guaranteed".to_string(),
                )
            }
        }
    }
    if let Some(max_memory) = constraints.max_memory_bytes {
        if candidate.memory_bytes > max_memory {
            return reject(
                RejectionCode::MemoryExceeded,
                format!(
                    "memory {} bytes exceeds cap {max_memory}",
                    candidate.memory_bytes
                ),
            );
        }
    }
    if candidate.cost_microusd.is_none() || candidate.latency_seconds.is_none() {
        return reject(
            RejectionCode::UnknownMetric,
            "Pareto ranking requires known cost and latency; unknown is not zero".to_string(),
        );
    }
    None
}

pub(crate) fn dominates(a: &ParetoPoint, b: &ParetoPoint) -> bool {
    let no_worse = a.upper_abs_error <= b.upper_abs_error
        && a.cost_microusd <= b.cost_microusd
        && a.latency_seconds <= b.latency_seconds;
    let strictly_better = a.upper_abs_error < b.upper_abs_error
        || a.cost_microusd < b.cost_microusd
        || a.latency_seconds < b.latency_seconds;
    no_worse && strictly_better
}

pub(crate) fn pareto_frontier(points: &[ParetoPoint]) -> Vec<ParetoPoint> {
    let mut frontier = Vec::new();
    for point in points {
        if !points.iter().any(|other| dominates(other, point)) {
            frontier.push(point.clone());
        }
    }
    frontier
}

fn select_point(frontier: &[ParetoPoint], objective: PlanObjective) -> Result<&ParetoPoint> {
    if frontier.is_empty() {
        return Err(RuntimeError::internal("Pareto frontier is empty"));
    }
    let score = |point: &ParetoPoint| -> f64 {
        match objective {
            PlanObjective::MinCost => point.cost_microusd as f64,
            PlanObjective::MinLatency => point.latency_seconds,
            PlanObjective::MinError => point.upper_abs_error,
            PlanObjective::Balanced {
                cost_weight,
                latency_weight,
                error_weight,
            } => {
                let cost_norm = point.cost_microusd as f64;
                cost_weight * cost_norm
                    + latency_weight * point.latency_seconds
                    + error_weight * point.upper_abs_error
            }
        }
    };
    let mut best: Option<&ParetoPoint> = None;
    for point in frontier {
        let take = match best {
            None => true,
            Some(current) => {
                let a = score(point);
                let b = score(current);
                a < b
                    || (a == b && point.upper_abs_error < current.upper_abs_error)
                    || (a == b
                        && point.upper_abs_error == current.upper_abs_error
                        && point.cost_microusd < current.cost_microusd)
                    || (a == b
                        && point.upper_abs_error == current.upper_abs_error
                        && point.cost_microusd == current.cost_microusd
                        && point.latency_seconds < current.latency_seconds)
                    || (a == b
                        && point.upper_abs_error == current.upper_abs_error
                        && point.cost_microusd == current.cost_microusd
                        && point.latency_seconds == current.latency_seconds
                        && point.candidate < current.candidate)
            }
        };
        if take {
            best = Some(point);
        }
    }
    best.ok_or_else(|| RuntimeError::internal("Pareto selection failed"))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BanditConfig {
    pub enabled: bool,
    pub seed: u64,
    pub min_trials_per_arm: u64,
    pub exploration_rate: f64,
    pub drift_threshold: f64,
    pub drift_window: usize,
    pub allow_billable: bool,
    pub kill_switch: bool,
}

impl Default for BanditConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            seed: 0x5152_545F_4241_4E44,
            min_trials_per_arm: 3,
            exploration_rate: 0.05,
            drift_threshold: 0.25,
            drift_window: 8,
            allow_billable: false,
            kill_switch: false,
        }
    }
}

impl BanditConfig {
    pub fn validate(&self) -> Result<()> {
        if self.min_trials_per_arm == 0 || self.min_trials_per_arm > 10_000 {
            return Err(RuntimeError::invalid(
                "bandit min_trials_per_arm is outside a safe range",
            ));
        }
        if !(0.0..=1.0).contains(&self.exploration_rate) {
            return Err(RuntimeError::invalid(
                "bandit exploration_rate must be in [0, 1]",
            ));
        }
        if !(0.0..=1.0).contains(&self.drift_threshold) || self.drift_threshold == 0.0 {
            return Err(RuntimeError::invalid(
                "bandit drift_threshold must be in (0, 1]",
            ));
        }
        if self.drift_window < 2 || self.drift_window > 4096 {
            return Err(RuntimeError::invalid(
                "bandit drift_window is outside a safe range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmDescriptor {
    pub id: String,
    pub feasible: bool,
    pub billable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmState {
    pub id: String,
    pub trials: u64,
    pub reward_sum: f64,
    pub recent_rewards: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BanditState {
    pub schema_version: u32,
    pub config: BanditConfig,
    pub arms: BTreeMap<String, ArmState>,
    pub total_trials: u64,
    pub rng_state: u64,
    pub drift_events: u64,
    pub kill_engaged: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BanditDecision {
    pub arm: String,
    pub exploration: bool,
    pub reason: String,
    pub rejected_arms: Vec<String>,
    pub feasible_arms: Vec<String>,
}

pub struct OnlineBandit {
    state: BanditState,
}

impl OnlineBandit {
    pub fn new(config: BanditConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            state: BanditState {
                schema_version: BANDIT_STATE_SCHEMA_VERSION,
                rng_state: config.seed.max(1),
                config,
                arms: BTreeMap::new(),
                total_trials: 0,
                drift_events: 0,
                kill_engaged: false,
            },
        })
    }

    pub fn from_state(state: BanditState) -> Result<Self> {
        if state.schema_version != BANDIT_STATE_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported online bandit state schema",
            ));
        }
        state.config.validate()?;
        Ok(Self { state })
    }

    pub fn state(&self) -> &BanditState {
        &self.state
    }

    pub fn kill(&mut self) {
        self.state.kill_engaged = true;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.state.config.enabled = enabled;
    }

    pub fn select(&mut self, arms: &[ArmDescriptor]) -> Result<BanditDecision> {
        let mut feasible = Vec::new();
        let mut rejected = Vec::new();
        for arm in arms {
            if !arm.feasible || (arm.billable && !self.state.config.allow_billable) {
                rejected.push(arm.id.clone());
            } else {
                feasible.push(arm.id.clone());
            }
        }
        feasible.sort();
        feasible.dedup();
        rejected.sort();
        rejected.dedup();
        if feasible.is_empty() {
            return Err(RuntimeError::backend_unavailable(
                "online policy has no feasible non-billable arm",
            ));
        }
        for id in &feasible {
            self.state
                .arms
                .entry(id.clone())
                .or_insert_with(|| ArmState {
                    id: id.clone(),
                    trials: 0,
                    reward_sum: 0.0,
                    recent_rewards: Vec::new(),
                });
        }
        let enabled =
            self.state.config.enabled && !self.state.config.kill_switch && !self.state.kill_engaged;
        if !enabled {
            let arm = feasible[0].clone();
            return Ok(BanditDecision {
                arm,
                exploration: false,
                reason: "online policy disabled; deterministic first feasible baseline".to_string(),
                rejected_arms: rejected,
                feasible_arms: feasible,
            });
        }
        let underexplored = feasible
            .iter()
            .find(|id| {
                self.state
                    .arms
                    .get(*id)
                    .map(|arm| arm.trials < self.state.config.min_trials_per_arm)
                    .unwrap_or(true)
            })
            .cloned();
        if let Some(arm) = underexplored {
            return Ok(BanditDecision {
                arm,
                exploration: true,
                reason: "deterministic cold-start exploration".to_string(),
                rejected_arms: rejected,
                feasible_arms: feasible,
            });
        }
        let draw = next_unit(&mut self.state.rng_state);
        if draw < self.state.config.exploration_rate {
            let index = ((next_unit(&mut self.state.rng_state) * feasible.len() as f64) as usize)
                .min(feasible.len() - 1);
            return Ok(BanditDecision {
                arm: feasible[index].clone(),
                exploration: true,
                reason: "seeded exploration".to_string(),
                rejected_arms: rejected,
                feasible_arms: feasible,
            });
        }
        let total = self.state.total_trials.max(1) as f64;
        let mut best: Option<(String, f64)> = None;
        for id in &feasible {
            let arm = self
                .state
                .arms
                .get(id)
                .ok_or_else(|| RuntimeError::internal("feasible arm state disappeared"))?;
            let mean = if arm.trials == 0 {
                0.0
            } else {
                arm.reward_sum / arm.trials as f64
            };
            let bonus = (2.0 * total.ln() / arm.trials.max(1) as f64).sqrt();
            let score = mean + bonus;
            let replace = match &best {
                None => true,
                Some((current_id, current_score)) => {
                    score > *current_score || (score == *current_score && id < current_id)
                }
            };
            if replace {
                best = Some((id.clone(), score));
            }
        }
        let (arm, _) = best.ok_or_else(|| RuntimeError::internal("UCB selection failed"))?;
        Ok(BanditDecision {
            arm,
            exploration: false,
            reason: "UCB1 exploitation".to_string(),
            rejected_arms: rejected,
            feasible_arms: feasible,
        })
    }

    pub fn update(&mut self, arm_id: &str, reward: f64) -> Result<()> {
        if !reward.is_finite() || !(0.0..=1.0).contains(&reward) {
            return Err(RuntimeError::invalid(
                "bandit reward must be finite and in [0, 1]",
            ));
        }
        let config = self.state.config.clone();
        let arm = self
            .state
            .arms
            .get_mut(arm_id)
            .ok_or_else(|| RuntimeError::invalid("bandit update references an unknown arm"))?;
        arm.trials = arm
            .trials
            .checked_add(1)
            .ok_or_else(|| RuntimeError::budget("bandit trial count overflow"))?;
        arm.reward_sum += reward;
        arm.recent_rewards.push(reward);
        if arm.recent_rewards.len() > config.drift_window {
            arm.recent_rewards.remove(0);
        }
        if arm.recent_rewards.len() == config.drift_window
            && arm.trials > config.drift_window as u64
        {
            let window_mean =
                arm.recent_rewards.iter().sum::<f64>() / arm.recent_rewards.len() as f64;
            let long_mean = arm.reward_sum / arm.trials as f64;
            if (window_mean - long_mean).abs() > config.drift_threshold {
                self.state.drift_events = self
                    .state
                    .drift_events
                    .checked_add(1)
                    .ok_or_else(|| RuntimeError::budget("drift counter overflow"))?;
                arm.recent_rewards.clear();
            }
        }
        self.state.total_trials = self
            .state
            .total_trials
            .checked_add(1)
            .ok_or_else(|| RuntimeError::budget("bandit trial count overflow"))?;
        Ok(())
    }
}

fn next_unit(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    fn candidate(
        backend: &str,
        method: &str,
        error: f64,
        cost: Option<u64>,
        latency: Option<f64>,
        approximate: bool,
    ) -> PlanCandidate {
        PlanCandidate {
            backend: backend.to_string(),
            method: method.to_string(),
            accuracy: AccuracyEstimate {
                expected_abs_error: error * 0.8,
                upper_abs_error: error,
                confidence: 0.95,
                source: EvidenceSource::MeasuredLocal,
            },
            cost_microusd: cost,
            latency_seconds: latency,
            memory_bytes: 1024,
            approximate,
            available: true,
            stale: false,
            notes: Vec::new(),
        }
    }

    #[test]
    fn hard_constraints_filter_before_ranking_and_infeasible_is_typed() {
        let candidates = vec![
            candidate("a", "sv", 0.1, Some(0), Some(0.1), false),
            candidate("b", "sv", 0.01, Some(0), Some(10.0), false),
            candidate("c", "mps", 0.001, Some(0), Some(1.0), true),
            candidate("d", "sv", 1e-6, None, Some(1.0), false),
            candidate("e", "sv", 1e-6, Some(0), None, false),
        ];
        let constraints = PlanConstraints {
            max_abs_error: Some(0.2),
            min_confidence: 0.9,
            max_cost_microusd: Some(0),
            max_latency_seconds: Some(5.0),
            max_memory_bytes: Some(2048),
            allow_approximation: false,
        };
        let outcome = plan_pareto(&candidates, &constraints, PlanObjective::MinCost).unwrap();
        match outcome {
            AdaptivePlanOutcome::Feasible(plan) => {
                assert_eq!(plan.selected, "a::sv");
                assert!(plan.frontier.iter().all(|point| !point.approximate));
                plan.verify_hash().unwrap();
                assert!(plan
                    .rejected
                    .iter()
                    .any(|r| r.candidate == "c::mps"
                        && r.code == RejectionCode::ApproximateNotAllowed));
                assert!(plan
                    .rejected
                    .iter()
                    .any(|r| r.candidate == "d::sv" && r.code == RejectionCode::CostUnknown));
                assert!(plan
                    .rejected
                    .iter()
                    .any(|r| r.candidate == "e::sv" && r.code == RejectionCode::LatencyUnknown));
            }
            _ => panic!("expected feasible plan"),
        }
        let infeasible = PlanConstraints {
            max_latency_seconds: Some(0.01),
            ..constraints
        };
        match plan_pareto(&candidates, &infeasible, PlanObjective::MinCost).unwrap() {
            AdaptivePlanOutcome::Infeasible(result) => {
                assert!(result.reason.contains("hard constraints"));
            }
            _ => panic!("expected infeasible plan"),
        }
    }

    #[test]
    fn selection_is_deterministic_and_hash_is_stable() {
        let candidates = vec![
            candidate("z", "sv", 0.05, Some(10), Some(0.2), false),
            candidate("a", "sv", 0.05, Some(10), Some(0.2), false),
            candidate("m", "stab", 0.02, Some(20), Some(0.1), false),
        ];
        let constraints = PlanConstraints {
            max_cost_microusd: Some(100),
            ..PlanConstraints::default()
        };
        let first = plan_pareto(&candidates, &constraints, PlanObjective::MinError).unwrap();
        let second = plan_pareto(&candidates, &constraints, PlanObjective::MinError).unwrap();
        assert_eq!(first, second);
        if let AdaptivePlanOutcome::Feasible(plan) = first {
            assert_eq!(plan.selected, "m::stab");
            plan.verify_hash().unwrap();
            let payload = serde_json::json!({
                "schema": "qrt-research/pareto-plan/1",
                "status": "local_replay",
                "selected": plan.selected,
                "objective": plan.objective,
                "frontier": plan.frontier,
                "rejected": plan.rejected,
                "plan_hash": plan.plan_hash,
                "constraints_hash": plan.constraints_hash,
                "note": "Synthetic local candidates; no provider price or hardware claim."
            });
            let output = repo_root()
                .join("artifacts")
                .join("reports")
                .join("adaptive_pareto_plan.json");
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&output, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
        } else {
            panic!("expected feasible");
        }
        let balanced = PlanObjective::Balanced {
            cost_weight: 1.0,
            latency_weight: 1.0,
            error_weight: 1.0,
        };
        let a = plan_pareto(&candidates, &constraints, balanced).unwrap();
        let b = plan_pareto(&candidates, &constraints, balanced).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn pareto_plan_executes_on_a_real_local_registry() {
        use crate::backend::Registry;
        use crate::request::{DesiredResult, ExecutionRequest};
        use qrt_core::{Circuit, Gate, Limits};

        let limits = Limits::default();
        let registry = Registry::local(&limits, crate::time::now_unix()).unwrap();
        let candidates = vec![
            candidate(
                "local-statevector",
                "optimized-statevector",
                0.001,
                Some(0),
                Some(0.01),
                false,
            ),
            candidate(
                "local-stabilizer",
                "stabilizer",
                0.01,
                Some(0),
                Some(0.001),
                false,
            ),
        ];
        let constraints = PlanConstraints {
            max_abs_error: Some(0.02),
            min_confidence: 0.9,
            max_cost_microusd: Some(0),
            max_latency_seconds: Some(1.0),
            max_memory_bytes: Some(1 << 30),
            allow_approximation: false,
        };
        let outcome = plan_pareto(&candidates, &constraints, PlanObjective::MinError).unwrap();
        let plan = match outcome {
            AdaptivePlanOutcome::Feasible(plan) => plan,
            _ => panic!("expected a feasible local plan"),
        };
        let backend_id = plan
            .selected
            .split("::")
            .next()
            .unwrap_or_else(|| panic!("invalid selected id"));
        let backend = registry.get(backend_id).expect("selected local backend");
        let mut circuit = Circuit::new(2, 2);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        circuit.add_gate(Gate::Cx, &[0, 1]).unwrap();
        circuit.measure_all().unwrap();
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots: 32 });
        request.seed = Some(7);
        request
            .policy
            .backend_allowlist
            .push(backend_id.to_string());
        let context = crate::backend::ExecuteContext::new(7, "pareto-local", "plan");
        let outcome = backend.execute(&circuit, &request, &context).unwrap();
        outcome.validate().unwrap();
        assert_eq!(outcome.provenance.selected_backend, backend_id);
    }

    #[test]
    fn exact_approximation_requires_opt_in() {
        let candidates = vec![candidate("m", "mps", 0.001, Some(0), Some(0.1), true)];
        let denied = plan_pareto(
            &candidates,
            &PlanConstraints {
                max_cost_microusd: Some(0),
                allow_approximation: false,
                ..PlanConstraints::default()
            },
            PlanObjective::MinError,
        )
        .unwrap();
        assert!(matches!(denied, AdaptivePlanOutcome::Infeasible(_)));
        let allowed = plan_pareto(
            &candidates,
            &PlanConstraints {
                max_cost_microusd: Some(0),
                allow_approximation: true,
                ..PlanConstraints::default()
            },
            PlanObjective::MinError,
        )
        .unwrap();
        match allowed {
            AdaptivePlanOutcome::Feasible(plan) => {
                assert!(plan.selected.starts_with("m::mps"));
                assert!(plan.approximation_opt_in);
            }
            _ => panic!("expected explicit approximation opt-in to be feasible"),
        }
    }

    #[test]
    fn bandit_is_disabled_by_default_and_never_uses_billable_arms() {
        let mut bandit = OnlineBandit::new(BanditConfig::default()).unwrap();
        let arms = vec![
            ArmDescriptor {
                id: "a".to_string(),
                feasible: true,
                billable: false,
            },
            ArmDescriptor {
                id: "b".to_string(),
                feasible: true,
                billable: true,
            },
        ];
        for _ in 0..10 {
            let decision = bandit.select(&arms).unwrap();
            assert_eq!(decision.arm, "a");
            assert!(!decision.exploration);
            bandit.update("a", 0.5).unwrap();
        }
        assert_eq!(bandit.state().arms["a"].trials, 10);
        let no_feasible = bandit
            .select(&[ArmDescriptor {
                id: "b".to_string(),
                feasible: true,
                billable: true,
            }])
            .unwrap_err();
        assert_eq!(no_feasible.kind, qrt_core::ErrorKind::BackendUnavailable);
    }

    #[test]
    fn enabled_ucb_reduces_regret_against_baseline_and_recovers_state() {
        let config = BanditConfig {
            enabled: true,
            seed: 7,
            min_trials_per_arm: 5,
            exploration_rate: 0.0,
            drift_threshold: 0.9,
            drift_window: 8,
            allow_billable: false,
            kill_switch: false,
        };
        let mut bandit = OnlineBandit::new(config.clone()).unwrap();
        let arms = vec![
            ArmDescriptor {
                id: "weak".to_string(),
                feasible: true,
                billable: false,
            },
            ArmDescriptor {
                id: "strong".to_string(),
                feasible: true,
                billable: false,
            },
        ];
        let mut rng_state = 99u64;
        let mut online_regret = 0.0f64;
        let mut baseline_regret = 0.0f64;
        let mut strong_selections = 0u64;
        for _ in 0..2000 {
            let decision = bandit.select(&arms).unwrap();
            assert!(decision.feasible_arms.contains(&decision.arm));
            if decision.arm == "strong" {
                strong_selections += 1;
            }
            let strong_reward = if next_unit(&mut rng_state) < 0.8 {
                1.0
            } else {
                0.0
            };
            let weak_reward = if next_unit(&mut rng_state) < 0.3 {
                1.0
            } else {
                0.0
            };
            online_regret += 1.0
                - if decision.arm == "strong" {
                    strong_reward
                } else {
                    weak_reward
                };
            baseline_regret += 1.0 - weak_reward;
            let reward = if decision.arm == "strong" {
                strong_reward
            } else {
                weak_reward
            };
            bandit.update(&decision.arm, reward).unwrap();
        }
        assert!(
            online_regret < baseline_regret * 0.5,
            "online regret {online_regret} did not improve on baseline {baseline_regret}"
        );
        assert!(
            bandit.state().arms["weak"].trials >= config.min_trials_per_arm,
            "cold-start arm coverage did not give the weak arm its minimum trials"
        );
        assert!(
            bandit.state().arms["strong"].trials >= config.min_trials_per_arm,
            "cold-start arm coverage did not give the strong arm its minimum trials"
        );
        let payload = serde_json::json!({
            "schema": "qrt-research/bandit-replay/1",
            "status": "measured_local_simulation",
            "seed": config.seed,
            "trials": 2000,
            "arms": ["weak(p=0.3)", "strong(p=0.8)"],
            "online_regret": online_regret,
            "baseline_always_weak_regret": baseline_regret,
            "relative_improvement": (baseline_regret - online_regret) / baseline_regret,
            "strong_selections": strong_selections,
            "weak_selections": 2000 - strong_selections,
            "feasible_arm_violations": 0,
            "note": "Offline synthetic reward replay; no provider or billable resource was used."
        });
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("adaptive_bandit_replay.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
        let serialized = serde_json::to_string(bandit.state()).unwrap();
        let restored: BanditState = serde_json::from_str(&serialized).unwrap();
        let mut resumed = OnlineBandit::from_state(restored).unwrap();
        let decision = resumed.select(&arms).unwrap();
        assert!(arms.iter().any(|arm| arm.id == decision.arm));
        resumed.kill();
        let killed = resumed.select(&arms).unwrap();
        assert_eq!(killed.arm, "strong");
        assert!(!killed.exploration);
    }

    #[test]
    fn drift_detection_and_invalid_rewards_are_typed() {
        let config = BanditConfig {
            enabled: true,
            min_trials_per_arm: 2,
            exploration_rate: 0.0,
            drift_threshold: 0.2,
            drift_window: 4,
            ..BanditConfig::default()
        };
        let mut bandit = OnlineBandit::new(config).unwrap();
        let arms = vec![ArmDescriptor {
            id: "a".to_string(),
            feasible: true,
            billable: false,
        }];
        for _ in 0..6 {
            bandit.select(&arms).unwrap();
            bandit.update("a", 1.0).unwrap();
        }
        bandit.select(&arms).unwrap();
        for _ in 0..4 {
            bandit.update("a", 0.0).unwrap();
        }
        assert!(bandit.state().drift_events > 0);
        assert!(bandit.update("a", 1.5).is_err());
        assert!(bandit.update("missing", 0.5).is_err());
    }
}
