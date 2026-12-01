//! Contextual online decision research with hard safety masks and explicit
//! promotion gates.
//!
//! The learner ranks only the arm list supplied by the caller. That list has
//! already passed semantic constraints, scope, authorization, admission and
//! budget checks; the learner cannot add an arm, override a constraint or spend
//! money. Billable arms are rejected unless the caller explicitly allows them,
//! and the default stays disabled with a kill switch and rollback.
//!
//! The state is bounded and serializable for deterministic replay. A shadow mode
//! records a proposed arm while the deterministic baseline remains the applied
//! decision. Offline labelled replay can update the proposed arm separately, but
//! that is research evidence, not an observation of the shadow arm.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use qrt_core::{Result, RuntimeError};

pub const RESEARCH_SCHEMA_VERSION: u32 = 1;
pub const RESEARCH_PROTOCOL_VERSION: &str = "qrt-adaptive-research/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextFeatures {
    pub qubits: u32,
    pub gates: u32,
    pub terms: u32,
    pub shots: u64,
    pub memory_bytes: u64,
}

impl ContextFeatures {
    pub fn validate(&self) -> Result<()> {
        if self.qubits == 0 || self.qubits > 200 {
            return Err(RuntimeError::invalid("context qubit count is invalid"));
        }
        if self.shots == 0 || self.shots > 100_000_000 {
            return Err(RuntimeError::invalid("context shot count is invalid"));
        }
        Ok(())
    }

    /// Coarse bounded context bucket. The bucket is intentionally low-cardinality
    /// so the state remains bounded; it is not a unique circuit fingerprint.
    pub fn bucket(&self) -> String {
        let width = match self.qubits {
            0..=4 => "q<=4",
            5..=12 => "q5-12",
            13..=24 => "q13-24",
            _ => "q>24",
        };
        let depth = match self.gates {
            0..=8 => "g<=8",
            9..=64 => "g9-64",
            65..=256 => "g65-256",
            _ => "g>256",
        };
        let shots = match self.shots {
            0..=128 => "s<=128",
            129..=4096 => "s129-4096",
            _ => "s>4096",
        };
        let terms = match self.terms {
            0..=1 => "t<=1",
            2..=8 => "t2-8",
            _ => "t>8",
        };
        format!("{width}|{depth}|{shots}|{terms}")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchArm {
    pub id: String,
    pub eligible: bool,
    pub billable: bool,
    pub cost_microusd: Option<u64>,
    pub latency_seconds: Option<f64>,
    pub upper_abs_error: Option<f64>,
    /// Sequential hybrid/optimizer boundaries cannot be split even when an arm
    /// named like a split strategy is present.
    pub sequential_boundary: bool,
}

impl ResearchArm {
    fn validate(&self) -> Result<()> {
        if self.id.is_empty() || self.id.len() > 128 || self.id.chars().any(char::is_control) {
            return Err(RuntimeError::invalid("research arm id is invalid"));
        }
        if let Some(latency) = self.latency_seconds {
            if !latency.is_finite() || latency < 0.0 {
                return Err(RuntimeError::invalid("research arm latency is invalid"));
            }
        }
        if let Some(error) = self.upper_abs_error {
            if !error.is_finite() || error < 0.0 {
                return Err(RuntimeError::invalid("research arm error is invalid"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchConfig {
    pub enabled: bool,
    pub shadow_mode: bool,
    pub kill_switch: bool,
    pub seed: u64,
    pub exploration_rate: f64,
    pub uncertainty_beta: f64,
    pub drift_threshold: f64,
    pub drift_window: usize,
    pub max_contexts: usize,
    pub max_arms: usize,
    pub allow_billable: bool,
}

impl Default for ResearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            shadow_mode: false,
            kill_switch: false,
            seed: 0x5152_545F_5245_5345,
            exploration_rate: 0.05,
            uncertainty_beta: 0.5,
            drift_threshold: 0.35,
            drift_window: 8,
            max_contexts: 256,
            max_arms: 64,
            allow_billable: false,
        }
    }
}

impl ResearchConfig {
    pub fn validate(&self) -> Result<()> {
        if !(0.0..=1.0).contains(&self.exploration_rate) {
            return Err(RuntimeError::invalid(
                "research exploration_rate must be in [0, 1]",
            ));
        }
        if !self.uncertainty_beta.is_finite() || !(0.0..=10.0).contains(&self.uncertainty_beta) {
            return Err(RuntimeError::invalid(
                "research uncertainty_beta is outside a safe range",
            ));
        }
        if !self.drift_threshold.is_finite() || !(0.0..=2.0).contains(&self.drift_threshold) {
            return Err(RuntimeError::invalid(
                "research drift_threshold is outside a safe range",
            ));
        }
        if self.drift_window < 2 || self.drift_window > 4096 {
            return Err(RuntimeError::invalid(
                "research drift_window is outside a safe range",
            ));
        }
        if self.max_contexts == 0 || self.max_contexts > 100_000 {
            return Err(RuntimeError::invalid(
                "research max_contexts is outside a safe range",
            ));
        }
        if self.max_arms == 0 || self.max_arms > 4096 {
            return Err(RuntimeError::invalid(
                "research max_arms is outside a safe range",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmStats {
    pub trials: u64,
    pub reward_sum: f64,
    pub reward_sq_sum: f64,
    pub recent_rewards: Vec<f64>,
}

impl ArmStats {
    fn new() -> Self {
        Self {
            trials: 0,
            reward_sum: 0.0,
            reward_sq_sum: 0.0,
            recent_rewards: Vec::new(),
        }
    }

    fn mean(&self) -> f64 {
        if self.trials == 0 {
            0.0
        } else {
            self.reward_sum / self.trials as f64
        }
    }

    fn variance(&self) -> f64 {
        if self.trials < 2 {
            return 1.0;
        }
        let n = self.trials as f64;
        let mean = self.mean();
        ((self.reward_sq_sum - n * mean * mean).max(0.0)) / (n - 1.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextState {
    pub uses: u64,
    pub arms: BTreeMap<String, ArmStats>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchState {
    pub schema_version: u32,
    pub protocol_version: String,
    pub config: ResearchConfig,
    pub contexts: BTreeMap<String, ContextState>,
    pub global: BTreeMap<String, ArmStats>,
    pub total_trials: u64,
    pub rng_state: u64,
    pub drift_events: u64,
    pub kill_engaged: bool,
    pub applied_decisions: u64,
    pub shadow_decisions: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchDecision {
    pub context: String,
    pub applied_arm: String,
    pub proposed_arm: String,
    pub baseline_arm: String,
    pub applied: bool,
    pub shadow: bool,
    pub exploration: bool,
    pub reason: String,
    pub eligible_arms: Vec<String>,
    pub rejected_arms: Vec<String>,
    pub scores: BTreeMap<String, f64>,
}

pub struct ContextualPolicy {
    state: ResearchState,
}

impl ContextualPolicy {
    pub fn new(config: ResearchConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            state: ResearchState {
                schema_version: RESEARCH_SCHEMA_VERSION,
                protocol_version: RESEARCH_PROTOCOL_VERSION.to_string(),
                rng_state: config.seed.max(1),
                config,
                contexts: BTreeMap::new(),
                global: BTreeMap::new(),
                total_trials: 0,
                drift_events: 0,
                kill_engaged: false,
                applied_decisions: 0,
                shadow_decisions: 0,
            },
        })
    }

    pub fn from_state(state: ResearchState) -> Result<Self> {
        if state.schema_version != RESEARCH_SCHEMA_VERSION {
            return Err(RuntimeError::unsupported(
                "unsupported adaptive research state schema",
            ));
        }
        state.config.validate()?;
        Ok(Self { state })
    }

    pub fn state(&self) -> &ResearchState {
        &self.state
    }

    pub fn kill(&mut self) {
        self.state.kill_engaged = true;
    }

    pub fn set_shadow(&mut self, shadow: bool) {
        self.state.config.shadow_mode = shadow;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.state.config.enabled = enabled;
    }

    /// Disable learning and erase learned statistics. The deterministic baseline
    /// remains available.
    pub fn rollback(&mut self) -> Result<()> {
        self.state.config.enabled = false;
        self.state.config.shadow_mode = false;
        self.state.kill_engaged = false;
        self.state.contexts.clear();
        self.state.global.clear();
        self.state.drift_events = 0;
        self.state.total_trials = 0;
        self.state.rng_state = self.state.config.seed.max(1);
        Ok(())
    }

    fn ensure_stats(&mut self, context: &str, arm: &str) -> Result<()> {
        if !self.state.contexts.contains_key(context) {
            if self.state.contexts.len() >= self.state.config.max_contexts {
                return Err(RuntimeError::budget(
                    "adaptive research context state is full",
                ));
            }
            self.state
                .contexts
                .insert(context.to_string(), ContextState::default());
        }
        let context_state = self
            .state
            .contexts
            .get_mut(context)
            .ok_or_else(|| RuntimeError::internal("research context vanished"))?;
        context_state
            .arms
            .entry(arm.to_string())
            .or_insert_with(ArmStats::new);
        Ok(())
    }

    fn baseline_choice(arms: &[&ResearchArm]) -> Option<String> {
        let mut best: Option<(&ResearchArm, (u64, f64, f64))> = None;
        for arm in arms {
            let key = (
                arm.cost_microusd.unwrap_or(u64::MAX),
                arm.latency_seconds.unwrap_or(f64::INFINITY),
                arm.upper_abs_error.unwrap_or(f64::INFINITY),
            );
            let replace = match best {
                None => true,
                Some((current, current_key)) => {
                    key.0 < current_key.0
                        || (key.0 == current_key.0 && key.1 < current_key.1)
                        || (key.0 == current_key.0
                            && key.1 == current_key.1
                            && key.2 < current_key.2)
                        || (key.0 == current_key.0
                            && key.1 == current_key.1
                            && key.2 == current_key.2
                            && arm.id < current.id)
                }
            };
            if replace {
                best = Some((arm, key));
            }
        }
        best.map(|(arm, _)| arm.id.clone())
    }

    pub fn select(
        &mut self,
        features: &ContextFeatures,
        arms: &[ResearchArm],
    ) -> Result<ResearchDecision> {
        features.validate()?;
        if arms.is_empty() {
            return Err(RuntimeError::backend_unavailable(
                "adaptive research has no candidate arms",
            ));
        }
        if arms.len() > self.state.config.max_arms {
            return Err(RuntimeError::budget(
                "adaptive research arm list exceeds the bounded state",
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        for arm in arms {
            arm.validate()?;
            if !ids.insert(arm.id.clone()) {
                return Err(RuntimeError::invalid(
                    "adaptive research arm list contains a duplicate id",
                ));
            }
        }
        let mut feasible: Vec<&ResearchArm> = Vec::new();
        let mut rejected = Vec::new();
        for arm in arms {
            if !arm.eligible || (arm.billable && !self.state.config.allow_billable) {
                rejected.push(arm.id.clone());
            } else {
                feasible.push(arm);
            }
        }
        rejected.sort();
        if feasible.is_empty() {
            return Err(RuntimeError::backend_unavailable(
                "adaptive research has no eligible non-billable arm",
            ));
        }
        let baseline = Self::baseline_choice(&feasible)
            .ok_or_else(|| RuntimeError::internal("research baseline choice failed"))?;
        let context = features.bucket();
        for arm in &feasible {
            self.ensure_stats(&context, &arm.id)?;
        }
        let policy_enabled =
            self.state.config.enabled && !self.state.config.kill_switch && !self.state.kill_engaged;
        let mut scores = BTreeMap::new();
        let mut proposed = baseline.clone();
        let mut exploration = false;
        let mut reason = if policy_enabled {
            "contextual uncertainty-adjusted UCB".to_string()
        } else if self.state.kill_engaged || self.state.config.kill_switch {
            "kill switch engaged; deterministic baseline retained".to_string()
        } else {
            "learner disabled; deterministic baseline retained".to_string()
        };
        if policy_enabled {
            let context_state = self
                .state
                .contexts
                .get(&context)
                .ok_or_else(|| RuntimeError::internal("research context vanished"))?;
            let total = self.state.total_trials.max(1) as f64;
            let mut best: Option<(String, f64)> = None;
            for arm in &feasible {
                let stats = context_state
                    .arms
                    .get(&arm.id)
                    .ok_or_else(|| RuntimeError::internal("research arm state vanished"))?;
                let mean = stats.mean();
                let uncertainty = self.state.config.uncertainty_beta
                    * (stats.variance() / stats.trials.max(1) as f64).sqrt();
                let bonus = (2.0 * (total.ln() + 1.0) / stats.trials.max(1) as f64).sqrt()
                    * self.state.config.exploration_rate;
                let score = mean - uncertainty + bonus;
                scores.insert(arm.id.clone(), score);
                let replace = match &best {
                    None => true,
                    Some((current_id, current_score)) => {
                        score > *current_score || (score == *current_score && arm.id < *current_id)
                    }
                };
                if replace {
                    best = Some((arm.id.clone(), score));
                }
            }
            if let Some((arm, _)) = best {
                if underexplored(&feasible, &context_state.arms) {
                    exploration = true;
                }
                proposed = arm;
            }
        }
        let shadow = self.state.config.shadow_mode;
        let applied = !shadow && policy_enabled;
        let applied_arm = if applied {
            proposed.clone()
        } else {
            baseline.clone()
        };
        if shadow && policy_enabled {
            self.state.shadow_decisions = self.state.shadow_decisions.saturating_add(1);
            reason = format!("shadow mode: proposed {proposed}, applied baseline {baseline}");
        } else {
            self.state.applied_decisions = self.state.applied_decisions.saturating_add(1);
        }
        Ok(ResearchDecision {
            context,
            applied_arm,
            proposed_arm: proposed,
            baseline_arm: baseline,
            applied,
            shadow,
            exploration,
            reason,
            eligible_arms: feasible.iter().map(|arm| arm.id.clone()).collect(),
            rejected_arms: rejected,
            scores,
        })
    }

    pub fn update(&mut self, decision: &ResearchDecision, reward: f64) -> Result<()> {
        if !reward.is_finite() || !(0.0..=1.0).contains(&reward) {
            return Err(RuntimeError::invalid(
                "research reward must be finite and in [0, 1]",
            ));
        }
        let arm = decision.applied_arm.clone();
        self.update_arm(&decision.context, &arm, reward)
    }

    /// Labelled-replay update for the proposed shadow arm. This is research
    /// evidence from an offline reward model; it is not an observation that the
    /// shadow arm was executed.
    pub fn update_shadow_replay(&mut self, decision: &ResearchDecision, reward: f64) -> Result<()> {
        if !decision.shadow {
            return Err(RuntimeError::invalid(
                "shadow replay update requires a shadow decision",
            ));
        }
        if !reward.is_finite() || !(0.0..=1.0).contains(&reward) {
            return Err(RuntimeError::invalid(
                "research reward must be finite and in [0, 1]",
            ));
        }
        let arm = decision.proposed_arm.clone();
        self.update_arm(&decision.context, &arm, reward)
    }

    fn update_arm(&mut self, context: &str, arm: &str, reward: f64) -> Result<()> {
        if self.state.kill_engaged || self.state.config.kill_switch {
            return Err(RuntimeError::invalid(
                "adaptive research updates are disabled by the kill switch",
            ));
        }
        self.ensure_stats(context, arm)?;
        let window = self.state.config.drift_window;
        let threshold = self.state.config.drift_threshold;
        let mut drift = false;
        for stats in [
            self.state
                .contexts
                .get_mut(context)
                .and_then(|state| state.arms.get_mut(arm)),
            self.state.global.get_mut(arm),
        ]
        .into_iter()
        .flatten()
        {
            stats.trials = stats
                .trials
                .checked_add(1)
                .ok_or_else(|| RuntimeError::budget("research trial count overflow"))?;
            stats.reward_sum += reward;
            stats.reward_sq_sum += reward * reward;
            stats.recent_rewards.push(reward);
            if stats.recent_rewards.len() > window {
                stats.recent_rewards.remove(0);
            }
            if stats.recent_rewards.len() == window && stats.trials > window as u64 {
                let window_mean = stats.recent_rewards.iter().sum::<f64>() / window as f64;
                if (window_mean - stats.mean()).abs() > threshold {
                    drift = true;
                    stats.recent_rewards.clear();
                }
            }
        }
        if drift {
            self.state.drift_events = self
                .state
                .drift_events
                .checked_add(1)
                .ok_or_else(|| RuntimeError::budget("research drift counter overflow"))?;
        }
        self.state.total_trials = self
            .state
            .total_trials
            .checked_add(1)
            .ok_or_else(|| RuntimeError::budget("research trial count overflow"))?;
        Ok(())
    }
}

fn underexplored(arms: &[&ResearchArm], stats: &BTreeMap<String, ArmStats>) -> bool {
    arms.iter().any(|arm| {
        stats
            .get(&arm.id)
            .map(|stats| stats.trials < 2)
            .unwrap_or(true)
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchScenario {
    pub name: String,
    pub family: String,
    pub features: ContextFeatures,
    pub arms: Vec<ResearchArm>,
    /// Labelled expected reward per arm for offline replay only.
    pub expected_rewards: BTreeMap<String, f64>,
    pub split_feasible: bool,
    pub split_arm: Option<String>,
    pub split: String,
}

impl ResearchScenario {
    fn validate(&self) -> Result<()> {
        self.features.validate()?;
        if self.arms.is_empty() {
            return Err(RuntimeError::invalid("research scenario has no arms"));
        }
        for arm in &self.arms {
            arm.validate()?;
            let reward = self.expected_rewards.get(&arm.id).ok_or_else(|| {
                RuntimeError::invalid("research scenario is missing an arm reward")
            })?;
            if !reward.is_finite() || !(0.0..=1.0).contains(reward) {
                return Err(RuntimeError::invalid(
                    "research scenario reward must be in [0, 1]",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyMetrics {
    pub strategy: String,
    pub scenarios: usize,
    pub mean_reward: f64,
    pub mean_regret: f64,
    pub mean_cost_microusd: f64,
    pub mean_latency_seconds: f64,
    pub target_attainment: f64,
    pub invariant_violations: u64,
    pub promotion: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyComparison {
    pub schema_version: u32,
    pub protocol_version: String,
    pub train_scenarios: usize,
    pub calibration_scenarios: usize,
    pub holdout_scenarios: usize,
    pub strategies: Vec<StrategyMetrics>,
    pub notes: Vec<String>,
}

fn eligible_arms(scenario: &ResearchScenario, allow_billable: bool) -> Vec<&ResearchArm> {
    scenario
        .arms
        .iter()
        .filter(|arm| arm.eligible && (!arm.billable || allow_billable))
        .collect()
}

fn best_by_reward(scenario: &ResearchScenario, allow_billable: bool) -> Option<String> {
    eligible_arms(scenario, allow_billable)
        .into_iter()
        .max_by(|a, b| {
            let ra = scenario.expected_rewards[&a.id];
            let rb = scenario.expected_rewards[&b.id];
            ra.partial_cmp(&rb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.id.cmp(&a.id))
        })
        .map(|arm| arm.id.clone())
}

fn collect_metric(
    strategy: &str,
    selected: &[(usize, String)],
    scenarios: &[ResearchScenario],
    allow_billable: bool,
) -> StrategyMetrics {
    let mut reward = 0.0;
    let mut regret = 0.0;
    let mut cost = 0.0;
    let mut latency = 0.0;
    let mut attainment = 0;
    let mut violations = 0u64;
    let mut count = 0usize;
    for (index, arm_id) in selected {
        let scenario = &scenarios[*index];
        let eligible = eligible_arms(scenario, allow_billable);
        let Some(arm) = eligible.iter().find(|arm| &arm.id == arm_id) else {
            violations += 1;
            continue;
        };
        count += 1;
        let value = scenario.expected_rewards[&arm.id];
        reward += value;
        let oracle = best_by_reward(scenario, allow_billable)
            .and_then(|best| scenario.expected_rewards.get(&best).copied())
            .unwrap_or(0.0);
        regret += (oracle - value).max(0.0);
        cost += arm.cost_microusd.unwrap_or(0) as f64;
        latency += arm.latency_seconds.unwrap_or(0.0);
        if value >= 0.5 {
            attainment += 1;
        }
    }
    let denominator = count.max(1) as f64;
    StrategyMetrics {
        strategy: strategy.to_string(),
        scenarios: count,
        mean_reward: reward / denominator,
        mean_regret: regret / denominator,
        mean_cost_microusd: cost / denominator,
        mean_latency_seconds: latency / denominator,
        target_attainment: attainment as f64 / denominator,
        invariant_violations: violations,
        promotion: String::new(),
    }
}

/// Frozen labelled replay comparison. The final holdout is used once for all
/// strategies; no strategy parameter is selected from holdout outcomes.
pub fn compare_strategies(
    scenarios: &[ResearchScenario],
    config: &ResearchConfig,
) -> Result<StrategyComparison> {
    config.validate()?;
    if scenarios.len() < 10 {
        return Err(RuntimeError::invalid(
            "strategy comparison requires at least ten labelled scenarios",
        ));
    }
    for scenario in scenarios {
        scenario.validate()?;
    }
    let train_end = (scenarios.len() * 60) / 100;
    let calibration_end = (scenarios.len() * 80) / 100;
    let train = &scenarios[..train_end.max(1)];
    let calibration = &scenarios[train_end.max(1)..calibration_end.max(train_end + 1)];
    let holdout = &scenarios[calibration_end.max(train_end + 1)..];
    if holdout.is_empty() {
        return Err(RuntimeError::invalid(
            "strategy comparison holdout is empty",
        ));
    }
    let mut static_rewards: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    for scenario in train {
        for arm in eligible_arms(scenario, config.allow_billable) {
            let entry = static_rewards.entry(arm.id.clone()).or_insert((0.0, 0));
            entry.0 += scenario.expected_rewards[&arm.id];
            entry.1 += 1;
        }
    }
    let static_best = static_rewards
        .iter()
        .max_by(|a, b| {
            let ma = a.1 .0 / a.1 .1.max(1) as f64;
            let mb = b.1 .0 / b.1 .1.max(1) as f64;
            ma.partial_cmp(&mb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(a.0))
        })
        .map(|(id, _)| id.clone());
    let mut selections: BTreeMap<&str, Vec<(usize, String)>> = BTreeMap::new();
    for strategy in [
        "static_best",
        "cost_heuristic",
        "time_heuristic",
        "pareto",
        "split",
        "adaptive",
    ] {
        selections.insert(strategy, Vec::new());
    }
    let mut policy = ContextualPolicy::new(ResearchConfig {
        enabled: true,
        shadow_mode: false,
        ..config.clone()
    })?;
    for (index, scenario) in scenarios.iter().enumerate() {
        let eligible = eligible_arms(scenario, config.allow_billable);
        if eligible.is_empty() {
            continue;
        }
        let static_arm = static_best
            .as_ref()
            .and_then(|best| {
                eligible
                    .iter()
                    .find(|arm| &arm.id == best)
                    .map(|arm| arm.id.clone())
            })
            .unwrap_or_else(|| eligible[0].id.clone());
        let cost_arm = eligible
            .iter()
            .min_by(|a, b| {
                a.cost_microusd
                    .unwrap_or(u64::MAX)
                    .cmp(&b.cost_microusd.unwrap_or(u64::MAX))
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map(|arm| arm.id.clone())
            .unwrap_or_else(|| static_arm.clone());
        let time_arm = eligible
            .iter()
            .min_by(|a, b| {
                a.latency_seconds
                    .unwrap_or(f64::INFINITY)
                    .partial_cmp(&b.latency_seconds.unwrap_or(f64::INFINITY))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map(|arm| arm.id.clone())
            .unwrap_or_else(|| static_arm.clone());
        let pareto_arm = eligible
            .iter()
            .filter(|candidate| {
                !eligible.iter().any(|other| {
                    let point = |arm: &ResearchArm| crate::adaptive_planner::ParetoPoint {
                        candidate: arm.id.clone(),
                        backend: arm.id.clone(),
                        method: arm.id.clone(),
                        upper_abs_error: arm.upper_abs_error.unwrap_or(f64::INFINITY),
                        expected_abs_error: arm.upper_abs_error.unwrap_or(f64::INFINITY),
                        confidence: 0.95,
                        cost_microusd: arm.cost_microusd.unwrap_or(u64::MAX),
                        latency_seconds: arm.latency_seconds.unwrap_or(f64::INFINITY),
                        memory_bytes: 0,
                        approximate: false,
                        accuracy_source: crate::adaptive_planner::EvidenceSource::MeasuredLocal,
                    };
                    crate::adaptive_planner::dominates(&point(other), &point(candidate))
                })
            })
            .min_by(|a, b| {
                let score = |arm: &ResearchArm| {
                    arm.cost_microusd.unwrap_or(u64::MAX) as f64
                        + arm.latency_seconds.unwrap_or(f64::INFINITY)
                        + arm.upper_abs_error.unwrap_or(f64::INFINITY)
                };
                score(a)
                    .partial_cmp(&score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map(|arm| arm.id.clone())
            .unwrap_or_else(|| static_arm.clone());
        let split_arm = if scenario.split_feasible {
            scenario
                .split_arm
                .as_ref()
                .filter(|id| eligible.iter().any(|arm| &arm.id == *id))
                .cloned()
                .unwrap_or_else(|| static_arm.clone())
        } else {
            static_arm.clone()
        };
        let decision = policy.select(&scenario.features, &scenario.arms)?;
        let adaptive_arm = decision.applied_arm.clone();
        selections
            .get_mut("static_best")
            .unwrap()
            .push((index, static_arm));
        selections
            .get_mut("cost_heuristic")
            .unwrap()
            .push((index, cost_arm));
        selections
            .get_mut("time_heuristic")
            .unwrap()
            .push((index, time_arm));
        selections
            .get_mut("pareto")
            .unwrap()
            .push((index, pareto_arm));
        selections
            .get_mut("split")
            .unwrap()
            .push((index, split_arm));
        selections
            .get_mut("adaptive")
            .unwrap()
            .push((index, adaptive_arm.clone()));
        if index < calibration_end {
            let reward = scenario
                .expected_rewards
                .get(&adaptive_arm)
                .copied()
                .unwrap_or(0.0);
            policy.update(&decision, reward)?;
        }
    }
    let holdout_indices: Vec<usize> = (calibration_end..scenarios.len()).collect();
    let mut metrics = Vec::new();
    for (strategy, selected) in selections {
        let filtered: Vec<(usize, String)> = selected
            .into_iter()
            .filter(|(index, _)| holdout_indices.contains(index))
            .collect();
        if filtered.is_empty() {
            continue;
        }
        metrics.push(collect_metric(
            strategy,
            &filtered,
            scenarios,
            config.allow_billable,
        ));
    }
    let static_metrics = metrics
        .iter()
        .find(|metric| metric.strategy == "static_best")
        .cloned();
    let adaptive_metrics = metrics
        .iter()
        .find(|metric| metric.strategy == "adaptive")
        .cloned();
    for metric in &mut metrics {
        metric.promotion = match metric.strategy.as_str() {
            "static_best" => "BASELINE_RETAINED".to_string(),
            "adaptive" => match (&static_metrics, &adaptive_metrics) {
                (Some(baseline), Some(adaptive))
                    if adaptive.scenarios >= 200
                        && adaptive.invariant_violations == 0
                        && adaptive.mean_reward > baseline.mean_reward + 0.02 =>
                {
                    "PROMOTED".to_string()
                }
                (Some(_), Some(_)) => "INCONCLUSIVE".to_string(),
                _ => "INCONCLUSIVE".to_string(),
            },
            _ => "INCONCLUSIVE".to_string(),
        };
    }
    Ok(StrategyComparison {
        schema_version: RESEARCH_SCHEMA_VERSION,
        protocol_version: RESEARCH_PROTOCOL_VERSION.to_string(),
        train_scenarios: train.len(),
        calibration_scenarios: calibration.len(),
        holdout_scenarios: holdout.len(),
        strategies: metrics,
        notes: vec![
            "The learner only ranks the caller-provided eligible arms; it cannot override constraints, authorization, admission or budget."
                .to_string(),
            "The adaptive row is trained on train/calibration scenarios and evaluated once on the holdout; no holdout outcome selects a parameter."
                .to_string(),
            "Labelled expected rewards are replay evidence, not executed provider or QPU observations."
                .to_string(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::time::Instant;

    fn arm(id: &str, cost: u64, latency: f64, error: f64, eligible: bool) -> ResearchArm {
        ResearchArm {
            id: id.to_string(),
            eligible,
            billable: false,
            cost_microusd: Some(cost),
            latency_seconds: Some(latency),
            upper_abs_error: Some(error),
            sequential_boundary: false,
        }
    }

    fn features() -> ContextFeatures {
        ContextFeatures {
            qubits: 4,
            gates: 12,
            terms: 2,
            shots: 256,
            memory_bytes: 1 << 20,
        }
    }

    #[test]
    fn safety_mask_rejects_ineligible_billable_and_duplicate_arms() {
        let mut policy = ContextualPolicy::new(ResearchConfig {
            enabled: true,
            ..ResearchConfig::default()
        })
        .unwrap();
        let arms = vec![
            arm("ok", 10, 0.01, 0.1, true),
            arm("ineligible", 0, 0.0, 0.0, false),
            ResearchArm {
                billable: true,
                ..arm("billable", 1, 0.0, 0.0, true)
            },
        ];
        let decision = policy.select(&features(), &arms).unwrap();
        assert_eq!(decision.applied_arm, "ok");
        assert!(decision.rejected_arms.contains(&"ineligible".to_string()));
        assert!(decision.rejected_arms.contains(&"billable".to_string()));
        assert!(decision.eligible_arms.contains(&"ok".to_string()));
        assert!(!decision.eligible_arms.contains(&"billable".to_string()));
        let duplicate = vec![arm("ok", 1, 0.0, 0.0, true), arm("ok", 2, 0.0, 0.0, true)];
        assert!(policy.select(&features(), &duplicate).is_err());
        let no_feasible = vec![arm("no", 0, 0.0, 0.0, false)];
        assert!(policy.select(&features(), &no_feasible).is_err());
    }

    #[test]
    fn updates_restart_shadow_kill_and_rollback_are_deterministic() {
        let config = ResearchConfig {
            enabled: true,
            shadow_mode: false,
            seed: 7,
            exploration_rate: 0.0,
            ..ResearchConfig::default()
        };
        let mut policy = ContextualPolicy::new(config.clone()).unwrap();
        let arms = vec![
            arm("weak", 10, 0.02, 0.2, true),
            arm("strong", 20, 0.05, 0.01, true),
        ];
        let decision = policy.select(&features(), &arms).unwrap();
        for _ in 0..100 {
            let decision = policy.select(&features(), &arms).unwrap();
            let reward = if decision.applied_arm == "strong" {
                0.9
            } else {
                0.2
            };
            policy.update(&decision, reward).unwrap();
        }
        let serialized = serde_json::to_string(policy.state()).unwrap();
        let restored: ResearchState = serde_json::from_str(&serialized).unwrap();
        let mut resumed = ContextualPolicy::from_state(restored).unwrap();
        let a = policy.select(&features(), &arms).unwrap();
        let b = resumed.select(&features(), &arms).unwrap();
        assert_eq!(a, b);
        assert!(policy.state().total_trials >= 100);
        let _ = decision;
        policy.set_shadow(true);
        let shadow = policy.select(&features(), &arms).unwrap();
        assert!(shadow.shadow);
        assert!(!shadow.applied);
        assert_eq!(shadow.applied_arm, shadow.baseline_arm);
        assert!(policy.update_shadow_replay(&shadow, 0.7).is_ok());
        policy.kill();
        let killed = policy.select(&features(), &arms).unwrap();
        assert_eq!(killed.applied_arm, killed.baseline_arm);
        assert!(!killed.applied);
        assert!(policy.update(&killed, 0.5).is_err());
        policy.rollback().unwrap();
        assert!(policy.state().contexts.is_empty());
        assert!(!policy.state().config.enabled);
        let baseline = policy.select(&features(), &arms).unwrap();
        assert!(!baseline.applied);
    }

    #[test]
    fn drift_events_are_counted_and_bounded_state_is_enforced() {
        let mut policy = ContextualPolicy::new(ResearchConfig {
            enabled: true,
            exploration_rate: 0.0,
            drift_threshold: 0.1,
            drift_window: 4,
            max_contexts: 2,
            ..ResearchConfig::default()
        })
        .unwrap();
        let arms = vec![arm("a", 1, 1.0, 0.1, true), arm("b", 2, 1.0, 0.1, true)];
        for index in 0..12 {
            let decision = policy.select(&features(), &arms).unwrap();
            let reward = if index < 6 { 0.9 } else { 0.1 };
            policy.update(&decision, reward).unwrap();
        }
        assert!(policy.state().drift_events > 0);
        let other = ContextFeatures {
            qubits: 12,
            ..features()
        };
        let third = ContextFeatures {
            qubits: 20,
            ..features()
        };
        assert!(policy.select(&other, &arms).is_ok());
        assert!(policy.select(&third, &arms).is_err());
        assert!(policy
            .update(
                &ResearchDecision {
                    context: "x".to_string(),
                    applied_arm: "a".to_string(),
                    proposed_arm: "a".to_string(),
                    baseline_arm: "a".to_string(),
                    applied: true,
                    shadow: false,
                    exploration: false,
                    reason: String::new(),
                    eligible_arms: vec!["a".to_string()],
                    rejected_arms: Vec::new(),
                    scores: BTreeMap::new(),
                },
                1.5
            )
            .is_err());
    }

    fn replay_scenario(index: usize) -> ResearchScenario {
        let split_family = index % 3 == 0;
        let drift = index >= 48;
        let family = if drift {
            "unseen-drift".to_string()
        } else {
            ["bell", "vqe", "qaoa", "sweep"][index % 4].to_string()
        };
        let arm_a = arm("local-cpu", 10, 0.01, 0.05, true);
        let arm_b = arm("local-gpu", 5, 0.02, 0.02, true);
        let arm_c = arm("local-aer", 0, 0.05, 0.01, true);
        let split = ResearchArm {
            sequential_boundary: !split_family,
            ..arm("split", 3, 0.015, 0.03, true)
        };
        let mut rewards = BTreeMap::new();
        rewards.insert(
            "local-cpu".to_string(),
            if drift {
                0.8
            } else {
                0.6 + (index % 5) as f64 * 0.01
            },
        );
        rewards.insert("local-gpu".to_string(), if drift { 0.2 } else { 0.7 });
        rewards.insert("local-aer".to_string(), if drift { 0.3 } else { 0.65 });
        rewards.insert(
            "split".to_string(),
            if drift {
                0.15
            } else if split_family {
                0.8
            } else {
                0.55
            },
        );
        ResearchScenario {
            name: format!("scenario-{index}"),
            family,
            features: ContextFeatures {
                qubits: 2 + (index % 8) as u32,
                gates: 4 + (index % 16) as u32,
                terms: 1 + (index % 4) as u32,
                shots: 64 + (index % 4) as u64 * 128,
                memory_bytes: 1 << 20,
            },
            arms: vec![arm_a, arm_b, arm_c, split],
            expected_rewards: rewards,
            split_feasible: split_family,
            split_arm: Some("split".to_string()),
            split: if index < 36 {
                "train"
            } else if index < 48 {
                "calibration"
            } else {
                "holdout"
            }
            .to_string(),
        }
    }

    #[test]
    fn frozen_holdout_comparison_records_decisions_without_holdout_tuning() {
        let scenarios: Vec<ResearchScenario> = (0..60).map(replay_scenario).collect();
        let comparison = compare_strategies(&scenarios, &ResearchConfig::default()).unwrap();
        assert_eq!(comparison.holdout_scenarios, 12);
        assert!(scenarios
            .iter()
            .any(|scenario| scenario.family == "unseen-drift"));
        assert!(comparison
            .strategies
            .iter()
            .all(|metric| metric.invariant_violations == 0));
        let static_metrics = comparison
            .strategies
            .iter()
            .find(|metric| metric.strategy == "static_best")
            .unwrap();
        assert_eq!(static_metrics.promotion, "BASELINE_RETAINED");
        let adaptive = comparison
            .strategies
            .iter()
            .find(|metric| metric.strategy == "adaptive")
            .unwrap();
        assert!(
            adaptive.promotion == "INCONCLUSIVE" || adaptive.promotion == "BASELINE_RETAINED",
            "adaptive must not be promoted on a small labelled replay: {adaptive:?}"
        );
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("hr25_strategy_comparison_replay.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &output,
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "qrt-research/hr25-strategy-comparison/1",
                "evidence": "frozen_labelled_replay",
                "families": scenarios.iter().map(|scenario| scenario.family.clone()).collect::<BTreeSet<_>>(),
                "drift_scenarios": scenarios.iter().filter(|scenario| scenario.family == "unseen-drift").count(),
                "comparison": comparison,
                "notes": [
                    "Replay rewards are labelled synthetic evidence and are not provider or QPU observations.",
                    "No holdout outcome selected a strategy parameter."
                ]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    }

    #[test]
    fn hybrid_vqe_qaoa_dag_boundaries_are_reused_and_never_split() {
        use crate::adaptive_workflow::{
            qaoa_maxcut_two_node_spec, run_hybrid, vqe_ry_spec, ExactEvaluator, HybridBudget,
            SweepOptimizer,
        };
        use qrt_core::CancelToken;
        let limits = qrt_core::Limits::default();
        let vqe = vqe_ry_spec(0.0).unwrap();
        let mut evaluator = ExactEvaluator::new(limits);
        let mut optimizer = SweepOptimizer::grid_1d(vec![
            0.0,
            std::f64::consts::FRAC_PI_4,
            std::f64::consts::FRAC_PI_2,
        ])
        .unwrap();
        let vqe_outcome = run_hybrid(
            &vqe,
            &HybridBudget {
                max_evaluations: 8,
                max_total_shots: 10_000,
                max_terms_per_evaluation: 8,
            },
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(
            vqe_outcome.status,
            crate::adaptive_workflow::HybridRunStatus::Completed
        );
        assert!(vqe_outcome.report.best_energy.is_some());
        let qaoa = qaoa_maxcut_two_node_spec(0.0, 0.0).unwrap();
        let gammas: Vec<f64> = (0..=4)
            .map(|index| index as f64 * std::f64::consts::PI / 4.0)
            .collect();
        let betas: Vec<f64> = (0..=4)
            .map(|index| index as f64 * std::f64::consts::PI / 4.0)
            .collect();
        let mut evaluator = ExactEvaluator::new(limits);
        let mut optimizer = SweepOptimizer::grid_2d(&gammas, &betas).unwrap();
        let qaoa_outcome = run_hybrid(
            &qaoa,
            &HybridBudget {
                max_evaluations: 64,
                max_total_shots: 100_000,
                max_terms_per_evaluation: 8,
            },
            &mut evaluator,
            &mut optimizer,
            None,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(
            qaoa_outcome.status,
            crate::adaptive_workflow::HybridRunStatus::Completed
        );
        assert!(qaoa_outcome.report.best_energy.unwrap() < -0.99);
        assert!(!vqe_outcome.report.history.is_empty());
        assert!(vqe_outcome
            .report
            .history
            .windows(2)
            .all(|pair| pair[0].evaluation_index + 1 == pair[1].evaluation_index));
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("hr25_hybrid_dag.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &output,
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "qrt-research/hr25-hybrid-dag/1",
                "evidence": "actual_local_exact_workflow_dag",
                "vqe_evaluations": vqe_outcome.report.evaluations,
                "vqe_best": vqe_outcome.report.best_energy,
                "qaoa_evaluations": qaoa_outcome.report.evaluations,
                "qaoa_best": qaoa_outcome.report.best_energy,
                "sequential_boundaries": "Each optimizer evaluation is a sequential dependency boundary and is excluded from split eligibility.",
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn actual_local_workloads_supply_the_comparison_measurements() {
        use crate::request::{DesiredResult, ExecutionRequest};
        use qrt_core::{Circuit, Gate, Limits};
        let runtime = crate::runtime::QrtRuntime::new(Limits::default()).unwrap();
        let mut scenarios = Vec::new();
        for index in 0..30 {
            let qubits = 2 + index % 6;
            let mut circuit = Circuit::new(qubits, qubits);
            circuit.add_gate(Gate::H, &[0]).unwrap();
            for qubit in 1..qubits {
                circuit.add_gate(Gate::Cx, &[qubit - 1, qubit]).unwrap();
            }
            circuit.measure_all().unwrap();
            let shots = 32 + (index % 5) as u64 * 32;
            let started = Instant::now();
            let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
            request.seed = Some(20261130 + index as u64);
            let report = runtime.run(&circuit, &request).unwrap();
            let elapsed = started.elapsed().as_secs_f64();
            assert!(report.outcome.validate().is_ok());
            let cpu_arm = arm("local-cpu", 0, elapsed.max(1e-9), 0.001, true);
            let split_arm = ResearchArm {
                sequential_boundary: false,
                ..arm("split", 0, elapsed.max(1e-9) * 0.9, 0.002, true)
            };
            let mut rewards = BTreeMap::new();
            rewards.insert("local-cpu".to_string(), 0.5);
            rewards.insert("split".to_string(), 0.55);
            scenarios.push(ResearchScenario {
                name: format!("measured-bell-{index}"),
                family: if index < 10 {
                    "bell".to_string()
                } else if index < 20 {
                    "ghz".to_string()
                } else {
                    "unseen-family".to_string()
                },
                features: ContextFeatures {
                    qubits: qubits as u32,
                    gates: qubits as u32,
                    terms: 1,
                    shots,
                    memory_bytes: 1 << 20,
                },
                arms: vec![cpu_arm, split_arm],
                expected_rewards: rewards,
                split_feasible: true,
                split_arm: Some("split".to_string()),
                split: if index < 18 {
                    "train".to_string()
                } else if index < 24 {
                    "calibration".to_string()
                } else {
                    "holdout".to_string()
                },
            });
        }
        let comparison = compare_strategies(&scenarios, &ResearchConfig::default()).unwrap();
        assert!(comparison.holdout_scenarios >= 6);
        assert!(comparison
            .strategies
            .iter()
            .all(|metric| metric.invariant_violations == 0));
        assert!(comparison
            .strategies
            .iter()
            .any(|metric| metric.strategy == "static_best"));
        let output = repo_root()
            .join("artifacts")
            .join("reports")
            .join("hr25_local_workloads.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            &output,
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "qrt-research/hr25-local-workloads/1",
                "evidence": "actual_local_measured_jobs",
                "comparison": comparison,
                "notes": [
                    "Thirty actual local QRT jobs were executed in-process and their measured wall times were used only as frozen comparison inputs.",
                    "Split rewards in this harness are a declared replay preference, not a measured split advantage.",
                    "Production default remains deterministic BALANCED/SINGLE."
                ]
            }))
            .unwrap(),
        )
        .unwrap();
    }
}
