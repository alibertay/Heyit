//! Noise-aware adaptive proxy built on the existing pinned Aer noise/MPS bridge.
//!
//! Everything here is a *proxy*: it runs a local noisy simulator with an explicit
//! channel model, never a QPU. Result methods and assumptions say so. A missing
//! bridge fails closed with `BackendUnavailable`; nothing falls back to an ideal
//! simulation. Calibration snapshots are ranked only when fresh and have known
//! error fields; stale or unknown snapshots are rejected. The ranking score is a
//! dimensionless error proxy, not a fidelity guarantee.

use serde::{Deserialize, Serialize};

use qrt_core::{Circuit, Expectation, Interval, Limits, Pauli, PauliSum, Result, RuntimeError};

use crate::advanced::{AdvancedBackend, AdvancedKind};
use crate::backend::{Backend, ExecuteContext};
use crate::request::{BackendSelection, DesiredResult, ExecutionModePolicy, ExecutionRequest};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseProxyOptions {
    pub noise_model: String,
    pub parameter: f64,
    pub shots_per_term: u64,
    pub confidence: f64,
    pub seed: u64,
}

impl NoiseProxyOptions {
    fn validate(&self) -> Result<()> {
        if !matches!(
            self.noise_model.as_str(),
            "bit_flip" | "phase_flip" | "depolarizing" | "amplitude_damping"
        ) {
            return Err(RuntimeError::unsupported(format!(
                "unknown proxy noise model '{}'",
                self.noise_model
            )));
        }
        if !self.parameter.is_finite() || !(0.0..=1.0).contains(&self.parameter) {
            return Err(RuntimeError::invalid(
                "noise proxy parameter must be in [0, 1]",
            ));
        }
        if self.shots_per_term == 0 {
            return Err(RuntimeError::invalid(
                "noise proxy shots_per_term must be positive",
            ));
        }
        if !(self.confidence > 0.0 && self.confidence < 1.0) {
            return Err(RuntimeError::invalid(
                "noise proxy confidence must be in (0, 1)",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyTermEstimate {
    pub index: usize,
    pub weight: f64,
    pub mean: f64,
    pub half_width: f64,
    pub shots: u64,
    pub exact_identity: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseProxyEstimate {
    pub expectation: Expectation,
    pub backend: String,
    pub label: String,
    pub is_proxy: bool,
    pub is_exact: bool,
    pub approximate: bool,
    pub noise_model: Option<String>,
    pub parameter: Option<f64>,
    pub shots_per_term: u64,
    pub total_shots: u64,
    pub terms: Vec<ProxyTermEstimate>,
    pub metadata: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyBackendKind {
    Noise,
    Mps,
}

fn proxy_circuit(
    circuit: &Circuit,
    observable: &PauliSum,
    term: usize,
    limits: &Limits,
) -> Result<Circuit> {
    let pauli_term = observable
        .terms
        .get(term)
        .ok_or_else(|| RuntimeError::internal("proxy term index out of range"))?;
    let mut proxy = Circuit::new(circuit.qubits, circuit.qubits.max(1));
    for instruction in &circuit.instructions {
        proxy.push_op(instruction.op.clone())?;
    }
    for (qubit, pauli) in pauli_term.support() {
        match pauli {
            Pauli::I | Pauli::Z => {}
            Pauli::X => proxy.add_gate(qrt_core::Gate::H, &[qubit])?,
            Pauli::Y => {
                proxy.add_gate(qrt_core::Gate::Sdg, &[qubit])?;
                proxy.add_gate(qrt_core::Gate::H, &[qubit])?;
            }
        }
    }
    proxy.measure_all()?;
    proxy.validate(limits)?;
    Ok(proxy)
}

fn parity_expectation(counts: &qrt_core::Counts, support: &[usize]) -> Result<f64> {
    if counts.shots == 0 {
        return Err(RuntimeError::internal("proxy counts have zero shots"));
    }
    let mut parity_sum = 0i128;
    for (bits, count) in &counts.counts {
        let mut parity = 0usize;
        for qubit in support {
            let index = bits
                .len()
                .checked_sub(1 + *qubit)
                .ok_or_else(|| RuntimeError::internal("proxy counts width is inconsistent"))?;
            if bits.as_bytes()[index] == b'1' {
                parity ^= 1;
            }
        }
        let sign = if parity == 0 { 1i128 } else { -1i128 };
        parity_sum += sign * (*count as i128);
    }
    Ok(parity_sum as f64 / counts.shots as f64)
}

#[allow(clippy::too_many_arguments)]
fn run_counts(
    kind: ProxyBackendKind,
    circuit: &Circuit,
    observable: &PauliSum,
    shots: u64,
    confidence: f64,
    seed: u64,
    limits: &Limits,
    options: &NoiseProxyOptions,
) -> Result<NoiseProxyEstimate> {
    let (backend_id, method) = match kind {
        ProxyBackendKind::Noise => ("local-aer-noise", "aer_noise_proxy_not_hardware"),
        ProxyBackendKind::Mps => ("local-aer-mps", "aer_mps_proxy_approximate"),
    };
    let snapshot_unix = crate::time::now_unix();
    let advanced_kind = match kind {
        ProxyBackendKind::Noise => AdvancedKind::Noise,
        ProxyBackendKind::Mps => AdvancedKind::Mps,
    };
    let backend = AdvancedBackend::new(advanced_kind, *limits, snapshot_unix);
    let availability = backend.availability();
    if !availability.available {
        return Err(RuntimeError::backend_unavailable(format!(
            "noise proxy backend '{backend_id}' is unavailable: {}",
            availability.reason
        ))
        .with_detail("proxy_backend", backend_id));
    }
    if shots > limits.max_shots {
        return Err(RuntimeError::budget(
            "noise proxy shots exceed the runtime shot limit",
        ));
    }
    let terms = observable.terms.len();
    let alpha = 1.0 - confidence;
    let alpha_term = alpha / terms as f64;
    let mut estimate_sum = 0.0f64;
    let mut total_lower = 0.0f64;
    let mut total_upper = 0.0f64;
    let mut term_records = Vec::with_capacity(terms);
    let mut total_shots = 0u64;
    let mut identity_only = true;
    for (index, term) in observable.terms.iter().enumerate() {
        let support: Vec<usize> = term.support().map(|(qubit, _)| qubit).collect();
        if support.is_empty() {
            estimate_sum += term.coefficient;
            total_lower += term.coefficient;
            total_upper += term.coefficient;
            term_records.push(ProxyTermEstimate {
                index,
                weight: term.coefficient,
                mean: 1.0,
                half_width: 0.0,
                shots: 0,
                exact_identity: true,
            });
            continue;
        }
        identity_only = false;
        let proxy = proxy_circuit(circuit, observable, index, limits)?;
        let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
        request.policy.mode = ExecutionModePolicy::Simulation;
        request.policy.allow_approximation = true;
        request.policy.backend_allowlist = vec![backend_id.to_string()];
        request.backend = BackendSelection::Id {
            id: backend_id.to_string(),
        };
        request.seed = Some(seed.wrapping_add(index as u64 * 7919));
        match kind {
            ProxyBackendKind::Noise => {
                request
                    .backend_options
                    .insert("noise_model".to_string(), options.noise_model.clone());
                request
                    .backend_options
                    .insert("p".to_string(), options.parameter.to_string());
            }
            ProxyBackendKind::Mps => {
                request
                    .backend_options
                    .insert("max_bond_dimension".to_string(), "64".to_string());
                request
                    .backend_options
                    .insert("truncation_threshold".to_string(), "1e-10".to_string());
            }
        }
        let context = ExecuteContext::new(
            seed.wrapping_add(index as u64 * 104_729),
            format!("adaptive-noise-proxy-{index}"),
            format!("adaptive-noise-proxy-{seed}-{index}"),
        );
        let outcome = backend.execute(&proxy, &request, &context)?;
        let counts = match &outcome.result {
            qrt_core::ExecutionResult::Counts { counts } => counts.clone(),
            _ => {
                return Err(RuntimeError::internal(
                    "noise proxy backend returned a non-counts result",
                ))
            }
        };
        let mean = parity_expectation(&counts, &support)?;
        if !mean.is_finite() || mean.abs() > 1.0 + 1e-12 {
            return Err(RuntimeError::internal(
                "noise proxy produced an invalid term expectation",
            ));
        }
        let radius = if alpha_term > 0.0 && alpha_term < 1.0 {
            (2.0 * (2.0 / alpha_term).ln() / shots as f64).sqrt()
        } else {
            return Err(RuntimeError::internal(
                "noise proxy per-term alpha is invalid",
            ));
        };
        estimate_sum += term.coefficient * mean;
        let a = term.coefficient * (mean - radius).max(-1.0);
        let b = term.coefficient * (mean + radius).min(1.0);
        total_lower += a.min(b);
        total_upper += a.max(b);
        total_shots = total_shots
            .checked_add(counts.shots)
            .ok_or_else(|| RuntimeError::budget("noise proxy shot count overflow"))?;
        term_records.push(ProxyTermEstimate {
            index,
            weight: term.coefficient,
            mean,
            half_width: radius.min(1.0),
            shots: counts.shots,
            exact_identity: false,
        });
    }
    if identity_only {
        let exact = Expectation::exact(estimate_sum, terms)?;
        return Ok(NoiseProxyEstimate {
            expectation: exact,
            backend: backend_id.to_string(),
            label: "proxy_simulated_noise_not_hardware".to_string(),
            is_proxy: true,
            is_exact: true,
            approximate: false,
            noise_model: matches!(kind, ProxyBackendKind::Noise)
                .then(|| options.noise_model.clone()),
            parameter: matches!(kind, ProxyBackendKind::Noise).then_some(options.parameter),
            shots_per_term: 0,
            total_shots: 0,
            terms: term_records,
            metadata: format!("backend={backend_id}; identity-only observable; no shots"),
        });
    }
    let weight_bound = observable.max_abs_weight_sum();
    let lower = total_lower.max(-weight_bound);
    let upper = total_upper.min(weight_bound);
    if !estimate_sum.is_finite() || !lower.is_finite() || !upper.is_finite() || lower > upper {
        return Err(RuntimeError::internal(
            "noise proxy produced invalid composed bounds",
        ));
    }
    let interval = Interval::new(lower, upper, confidence)?;
    let assumptions = format!(
        "Proxy noisy simulation with explicit model '{}' (parameter {:.6}); local Aer, not calibrated hardware. \
         Independent shots per term, joint Hoeffding composition over {} terms; identity terms are exact.",
        options.noise_model, options.parameter, terms
    );
    let mut expectation = Expectation::sampled(
        estimate_sum,
        interval,
        method,
        total_shots,
        terms,
        assumptions,
    )?;
    if weight_bound.is_finite() && weight_bound > 0.0 {
        expectation = expectation.with_observable_range(
            [-weight_bound, weight_bound],
            observable
                .terms
                .iter()
                .map(|term| term.coefficient)
                .collect(),
        )?;
    }
    Ok(NoiseProxyEstimate {
        expectation,
        backend: backend_id.to_string(),
        label: "proxy_simulated_noise_not_hardware".to_string(),
        is_proxy: true,
        is_exact: identity_only,
        approximate: matches!(kind, ProxyBackendKind::Mps),
        noise_model: matches!(kind, ProxyBackendKind::Noise).then(|| options.noise_model.clone()),
        parameter: matches!(kind, ProxyBackendKind::Noise).then_some(options.parameter),
        shots_per_term: shots,
        total_shots,
        terms: term_records,
        metadata: format!(
            "backend={backend_id}; kind={}; model={}; parameter={:.6}",
            match kind {
                ProxyBackendKind::Noise => "noise",
                ProxyBackendKind::Mps => "mps",
            },
            options.noise_model,
            options.parameter
        ),
    })
}

pub fn estimate_with_noise_proxy(
    circuit: &Circuit,
    observable: &PauliSum,
    options: &NoiseProxyOptions,
    limits: &Limits,
) -> Result<NoiseProxyEstimate> {
    options.validate()?;
    validate_unitary_observable(circuit, observable, limits)?;
    run_counts(
        ProxyBackendKind::Noise,
        circuit,
        observable,
        options.shots_per_term,
        options.confidence,
        options.seed,
        limits,
        options,
    )
}

pub fn estimate_with_mps_proxy(
    circuit: &Circuit,
    observable: &PauliSum,
    options: &NoiseProxyOptions,
    limits: &Limits,
) -> Result<NoiseProxyEstimate> {
    options.validate()?;
    validate_unitary_observable(circuit, observable, limits)?;
    run_counts(
        ProxyBackendKind::Mps,
        circuit,
        observable,
        options.shots_per_term,
        options.confidence,
        options.seed,
        limits,
        options,
    )
}

fn validate_unitary_observable(
    circuit: &Circuit,
    observable: &PauliSum,
    limits: &Limits,
) -> Result<()> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "noise proxy requires a fully bound circuit",
        ));
    }
    if observable.num_qubits != circuit.qubits {
        return Err(RuntimeError::invalid(
            "observable width does not match proxy circuit width",
        ));
    }
    for instruction in &circuit.instructions {
        match instruction.op {
            qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
            _ => {
                return Err(RuntimeError::unsupported(
                    "noise proxy requires a unitary preparation circuit without measurements",
                ))
            }
        }
    }
    Ok(())
}

/// Analytic reference for the pinned Aer/Qiskit `depolarizing_error(p, 1)`
/// convention: the channel applies the maximally mixed state with probability
/// `p`, so every non-identity Pauli expectation is multiplied by `(1 - p)` per
/// noisy gate. This reference exists to validate the proxy against a known
/// model, not to predict hardware.
pub fn depolarizing_reference_single_qubit(p: f64, basis_rotation_gates: u64) -> Result<f64> {
    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
        return Err(RuntimeError::invalid("depolarizing p must be in [0, 1]"));
    }
    if basis_rotation_gates > 64 {
        return Err(RuntimeError::invalid(
            "reference gate count is unreasonably large",
        ));
    }
    let factor = 1.0 - p;
    Ok(factor.powi(basis_rotation_gates as i32))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationSnapshot {
    pub backend: String,
    pub source: String,
    pub captured_unix: u64,
    pub ttl_seconds: u64,
    pub readout_error: Option<f64>,
    pub two_qubit_error: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationStatus {
    Estimated,
    Unknown,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseProxyCandidate {
    pub backend: String,
    pub proxy_error: f64,
    pub age_seconds: u64,
    pub source: String,
    pub uncertainty: Option<f64>,
    pub status: CalibrationStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseAwareRanking {
    pub schema_version: u32,
    pub support_weight: usize,
    pub ranked: Vec<NoiseProxyCandidate>,
    pub rejected: Vec<(String, String)>,
    pub notes: Vec<String>,
}

pub fn rank_calibrations(
    snapshots: &[CalibrationSnapshot],
    support_weight: usize,
    now_unix: u64,
    max_age_seconds: u64,
) -> Result<NoiseAwareRanking> {
    if support_weight == 0 {
        return Err(RuntimeError::invalid(
            "noise proxy support weight must be positive",
        ));
    }
    let mut ranked = Vec::new();
    let mut rejected = Vec::new();
    for snapshot in snapshots {
        if snapshot.backend.is_empty() {
            return Err(RuntimeError::invalid("calibration backend is empty"));
        }
        let age = now_unix.saturating_sub(snapshot.captured_unix);
        let allowed_age = snapshot.ttl_seconds.min(max_age_seconds);
        if age > allowed_age {
            rejected.push((
                snapshot.backend.clone(),
                format!("stale calibration snapshot: age {age}s exceeds {allowed_age}s"),
            ));
            continue;
        }
        let (readout, two_qubit) = match (snapshot.readout_error, snapshot.two_qubit_error) {
            (Some(readout), Some(two_qubit))
                if readout.is_finite()
                    && two_qubit.is_finite()
                    && (0.0..=1.0).contains(&readout)
                    && (0.0..=1.0).contains(&two_qubit) =>
            {
                (readout, two_qubit)
            }
            _ => {
                rejected.push((
                    snapshot.backend.clone(),
                    "calibration error fields are missing or invalid; fidelity is unknown"
                        .to_string(),
                ));
                continue;
            }
        };
        let weighted = support_weight as f64;
        let proxy_error = readout * weighted + two_qubit * (weighted - 1.0).max(0.0);
        ranked.push(NoiseProxyCandidate {
            backend: snapshot.backend.clone(),
            proxy_error,
            age_seconds: age,
            source: snapshot.source.clone(),
            uncertainty: None,
            status: CalibrationStatus::Estimated,
        });
    }
    ranked.sort_by(|a, b| {
        a.proxy_error
            .partial_cmp(&b.proxy_error)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.age_seconds.cmp(&b.age_seconds))
            .then_with(|| a.backend.cmp(&b.backend))
    });
    rejected.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if ranked.is_empty() {
        return Err(RuntimeError::backend_unavailable(
            "no fresh calibration snapshot with known error fields",
        )
        .with_detail("rejected", rejected.len().to_string()));
    }
    Ok(NoiseAwareRanking {
        schema_version: 1,
        support_weight,
        ranked,
        rejected,
        notes: vec![
            "proxy_error is a dimensionless readout/gate-error score, not a fidelity guarantee"
                .to_string(),
            "unknown calibration fields are rejected; unknown is never treated as zero error"
                .to_string(),
            "no QPU validation is claimed by this local proxy".to_string(),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::Gate;

    fn limits() -> Limits {
        Limits::default()
    }

    fn ry_circuit() -> Circuit {
        let mut circuit = Circuit::new(1, 0);
        circuit
            .add_rotation(
                Gate::Ry,
                0,
                qrt_core::Expr::constant(std::f64::consts::FRAC_PI_2).unwrap(),
            )
            .unwrap();
        circuit
    }

    fn advanced_python() -> Option<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())?;
        let candidates = if cfg!(windows) {
            vec![root.join(".venv-tools").join("Scripts").join("python.exe")]
        } else {
            vec![root.join(".venv-tools").join("bin").join("python")]
        };
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .filter(|path| {
                std::process::Command::new(path)
                    .args(["-c", "import qiskit_aer, numpy"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false)
            })
    }

    #[test]
    fn proxy_rejects_invalid_models_and_unknown_snapshots() {
        let circuit = Circuit::new(1, 0);
        let observable = PauliSum::parse("Z", 1, None).unwrap();
        let options = NoiseProxyOptions {
            noise_model: "made_up".to_string(),
            parameter: 0.1,
            shots_per_term: 10,
            confidence: 0.95,
            seed: 1,
        };
        let err =
            estimate_with_noise_proxy(&circuit, &observable, &options, &limits()).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Unsupported);
        let snapshot = CalibrationSnapshot {
            backend: "device-x".to_string(),
            source: "synthetic".to_string(),
            captured_unix: 100,
            ttl_seconds: 10,
            readout_error: None,
            two_qubit_error: Some(0.01),
        };
        let err = rank_calibrations(&[snapshot.clone()], 2, 105, 100).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::BackendUnavailable);
        let stale = CalibrationSnapshot {
            captured_unix: 1,
            readout_error: Some(0.01),
            ..snapshot
        };
        assert!(rank_calibrations(&[stale], 2, 100, 10).is_err());
    }

    #[test]
    fn calibration_ranking_is_deterministic_and_ignores_unknown_fidelity() {
        let snapshots = vec![
            CalibrationSnapshot {
                backend: "b".to_string(),
                source: "fixture".to_string(),
                captured_unix: 100,
                ttl_seconds: 100,
                readout_error: Some(0.02),
                two_qubit_error: Some(0.03),
            },
            CalibrationSnapshot {
                backend: "a".to_string(),
                source: "fixture".to_string(),
                captured_unix: 100,
                ttl_seconds: 100,
                readout_error: Some(0.02),
                two_qubit_error: Some(0.03),
            },
        ];
        let first = rank_calibrations(&snapshots, 2, 110, 100).unwrap();
        let second = rank_calibrations(&snapshots, 2, 110, 100).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.ranked[0].backend, "a");
        assert!(first.ranked[0].proxy_error > 0.0);
    }

    #[test]
    fn analytic_depolarizing_reference_matches_known_factor() {
        let p = 0.12;
        let value = depolarizing_reference_single_qubit(p, 1).unwrap();
        assert!((value - (1.0 - p)).abs() < 1e-15);
        assert!((depolarizing_reference_single_qubit(0.0, 3).unwrap() - 1.0).abs() < 1e-15);
        assert!(depolarizing_reference_single_qubit(1.5, 1).is_err());
    }

    #[test]
    fn aer_depolarizing_proxy_matches_reference_when_bridge_is_available() {
        let Some(python) = advanced_python() else {
            return;
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."));
        let worker = root
            .join("python")
            .join("qrt_advanced")
            .join("advanced_worker.py");
        if !worker.exists() {
            return;
        }
        std::env::set_var("QRT_ADVANCED_PYTHON", &python);
        std::env::set_var("QRT_ADVANCED_WORKER", &worker);
        let backend = AdvancedBackend::new(AdvancedKind::Noise, limits(), crate::time::now_unix());
        if !backend.availability().available {
            return;
        }
        let circuit = ry_circuit();
        let observable = PauliSum::parse("X", 1, None).unwrap();
        let options = NoiseProxyOptions {
            noise_model: "depolarizing".to_string(),
            parameter: 0.1,
            shots_per_term: 20_000,
            confidence: 0.95,
            seed: 2026,
        };
        let estimate =
            estimate_with_noise_proxy(&circuit, &observable, &options, &limits()).unwrap();
        assert!(estimate.is_proxy);
        assert_eq!(estimate.backend, "local-aer-noise");
        assert!(estimate.expectation.method.contains("proxy"));
        let expected = depolarizing_reference_single_qubit(0.1, 2).unwrap();
        assert!(
            (estimate.expectation.value - expected).abs() < 0.02,
            "proxy {} vs reference {}",
            estimate.expectation.value,
            expected
        );
        let interval = estimate.expectation.interval.unwrap();
        assert!(interval.lower <= expected + 0.02 && interval.upper >= expected - 0.02);
        let payload = serde_json::json!({
            "schema": "qrt-research/noise-proxy/1",
            "status": "measured_local_proxy",
            "backend": estimate.backend,
            "label": estimate.label,
            "is_proxy": estimate.is_proxy,
            "noise_model": estimate.noise_model,
            "parameter": estimate.parameter,
            "shots_per_term": estimate.shots_per_term,
            "total_shots": estimate.total_shots,
            "seed": options.seed,
            "proxy_value": estimate.expectation.value,
            "interval": {"lower": interval.lower, "upper": interval.upper, "confidence": interval.confidence},
            "analytic_reference": expected,
            "absolute_difference": (estimate.expectation.value - expected).abs(),
            "tolerance": 0.02,
            "scope": "single-qubit Ry(pi/2) with X basis rotation under Aer depolarizing_error(p=0.1,1); not hardware"
        });
        let output = root
            .join("artifacts")
            .join("reports")
            .join("adaptive_noise_proxy.json");
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&output, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
    }

    #[test]
    fn mps_proxy_is_labelled_approximate_or_typed_unavailable() {
        let Some(python) = advanced_python() else {
            return;
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| std::path::Path::new("."));
        let worker = root
            .join("python")
            .join("qrt_advanced")
            .join("advanced_worker.py");
        if !worker.exists() {
            return;
        }
        std::env::set_var("QRT_ADVANCED_PYTHON", &python);
        std::env::set_var("QRT_ADVANCED_WORKER", &worker);
        let backend = AdvancedBackend::new(AdvancedKind::Mps, limits(), crate::time::now_unix());
        if !backend.availability().available {
            let err = estimate_with_mps_proxy(
                &Circuit::new(1, 0),
                &PauliSum::parse("Z", 1, None).unwrap(),
                &NoiseProxyOptions {
                    noise_model: "depolarizing".to_string(),
                    parameter: 0.0,
                    shots_per_term: 10,
                    confidence: 0.95,
                    seed: 1,
                },
                &limits(),
            )
            .unwrap_err();
            assert_eq!(err.kind, qrt_core::ErrorKind::BackendUnavailable);
            return;
        }
        let mut circuit = Circuit::new(4, 0);
        circuit.add_gate(Gate::H, &[0]).unwrap();
        for qubit in 1..4 {
            circuit.add_gate(Gate::Cx, &[qubit - 1, qubit]).unwrap();
        }
        let observable = PauliSum::parse("ZZZZ", 4, None).unwrap();
        let estimate = estimate_with_mps_proxy(
            &circuit,
            &observable,
            &NoiseProxyOptions {
                noise_model: "depolarizing".to_string(),
                parameter: 0.0,
                shots_per_term: 2_000,
                confidence: 0.95,
                seed: 42,
            },
            &limits(),
        )
        .unwrap();
        assert!(estimate.is_proxy);
        assert!(estimate.approximate);
        assert_eq!(estimate.backend, "local-aer-mps");
        assert!(estimate.expectation.method.contains("mps"));
        assert!(
            (estimate.expectation.value - 1.0).abs() < 0.1,
            "MPS GHZ ZZ expectation {} should be near 1",
            estimate.expectation.value
        );
    }
}
