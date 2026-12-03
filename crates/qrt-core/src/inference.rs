//! Shared bounded-inference helpers (HR309).
//!
//! Every confidence statement in the runtime is derived here so the graph
//! scheduler, aggregation layer, quality evidence and simulators cannot drift
//! into inconsistent formulas. The baseline is the two-sided fixed-sample
//! Hoeffding half-width for independent observations in `[a, b]`:
//!
//! ```text
//! half_width = (b - a) * sqrt(ln(2 / alpha) / (2 * n))
//! ```
//!
//! For parity observations in `[-1, 1]` the range is 2, and for a single
//! Bernoulli indicator in `[0, 1]` the range is 1. These are sampling
//! statements: they do not bound systematic hardware bias or prove fidelity.
//!
//! Repeated looks must not reuse a fixed-N interval at full alpha. The
//! `alpha_spending_alpha` helper implements a deterministic harmonic/p-series
//! schedule (`alpha_t = alpha / (t * (t + 1))`) whose infinite sum is exactly
//! `alpha`; a finite prefix therefore spends strictly less than `alpha`.

use std::f64::consts::PI;

use crate::{Result, RuntimeError};

/// Validate a requested confidence level. Endpoints are refused because the
/// Hoeffding logarithm is undefined or non-positive there.
pub fn validate_confidence(confidence: f64, label: &str) -> Result<f64> {
    if !confidence.is_finite() || confidence <= 0.0 || confidence >= 1.0 {
        return Err(RuntimeError::invalid(format!(
            "{label} confidence must be finite and strictly between 0 and 1"
        )));
    }
    Ok(confidence)
}

/// Validate a sample count for an inference claim.
pub fn validate_sample_count(n: u64, label: &str) -> Result<u64> {
    if n == 0 {
        return Err(RuntimeError::invalid(format!(
            "{label} requires a positive sample count"
        )));
    }
    Ok(n)
}

/// Two-sided fixed-sample Hoeffding half-width for bounded observations.
///
/// `range = b - a` must be finite and positive; `alpha = 1 - confidence` must
/// be in `(0, 1)`.
pub fn hoeffding_half_width(range: f64, n: u64, alpha: f64) -> Result<f64> {
    if !range.is_finite() || range <= 0.0 {
        return Err(RuntimeError::invalid(
            "Hoeffding observable range must be finite and positive",
        ));
    }
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return Err(RuntimeError::invalid(
            "Hoeffding alpha must be finite and strictly between 0 and 1",
        ));
    }
    if n == 0 {
        return Err(RuntimeError::invalid(
            "Hoeffding sample count must be positive",
        ));
    }
    let value = range * ((2.0 / alpha).ln() / (2.0 * n as f64)).sqrt();
    if !value.is_finite() || value < 0.0 {
        return Err(RuntimeError::internal("Hoeffding half-width is not finite"));
    }
    Ok(value)
}

/// Fixed-sample half-width for a `[-1, 1]` parity observable (range 2).
pub fn parity_half_width(n: u64, alpha: f64) -> Result<f64> {
    hoeffding_half_width(2.0, n, alpha)
}

/// Fixed-sample half-width for a `[0, 1]` indicator/probability observable.
pub fn indicator_half_width(n: u64, alpha: f64) -> Result<f64> {
    hoeffding_half_width(1.0, n, alpha)
}

/// Bonferroni family-wise allocation. The caller must pass the number of
/// simultaneous tests/terms/comparisons.
pub fn bonferroni_alpha(alpha: f64, family_size: usize) -> Result<f64> {
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return Err(RuntimeError::invalid(
            "family-wise alpha must be finite and strictly between 0 and 1",
        ));
    }
    if family_size == 0 {
        return Err(RuntimeError::invalid(
            "family size must be positive for a simultaneous claim",
        ));
    }
    let allocated = alpha / family_size as f64;
    if !allocated.is_finite() || allocated <= 0.0 {
        return Err(RuntimeError::invalid(
            "family-wise alpha allocation underflowed",
        ));
    }
    Ok(allocated)
}

/// P-series alpha-spending weight for look `look >= 1`.
///
/// `w_t = 6 / (pi^2 * t^2)` sums to one over all positive integers. A finite
/// prefix `t = 1..looks` spends strictly less than `alpha`, so the actual
/// stopping path never exceeds the requested error budget.
pub fn alpha_spending_weight(look: usize) -> Result<f64> {
    if look == 0 {
        return Err(RuntimeError::invalid(
            "alpha-spending look index is one-based",
        ));
    }
    let weight = 6.0 / (PI * PI * (look * look) as f64);
    if !weight.is_finite() || weight <= 0.0 {
        return Err(RuntimeError::internal("alpha-spending weight is invalid"));
    }
    Ok(weight)
}

/// Error budget for one look under the p-series schedule.
pub fn alpha_spending_alpha(alpha: f64, look: usize) -> Result<f64> {
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return Err(RuntimeError::invalid(
            "alpha must be finite and strictly between 0 and 1",
        ));
    }
    Ok(alpha * alpha_spending_weight(look)?)
}

/// Cumulative alpha spent through `looks` predeclared looks.
pub fn alpha_spending_cumulative(alpha: f64, looks: usize) -> Result<f64> {
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return Err(RuntimeError::invalid(
            "alpha must be finite and strictly between 0 and 1",
        ));
    }
    let mut total = 0.0f64;
    for look in 1..=looks {
        total += alpha_spending_alpha(alpha, look)?;
    }
    if !total.is_finite() || total > alpha * (1.0 + 1e-12) {
        return Err(RuntimeError::internal(
            "alpha-spending schedule exceeded the requested alpha",
        ));
    }
    Ok(total)
}

/// Conservative union-bound half-width for a weighted sum of independently
/// estimated terms. Coefficients may be negative; only absolute magnitudes
/// enter the error composition.
pub fn weighted_sum_half_width(terms: &[(f64, f64)]) -> Result<f64> {
    let mut total = 0.0f64;
    for (coefficient, half_width) in terms {
        if !coefficient.is_finite() || !half_width.is_finite() || *half_width < 0.0 {
            return Err(RuntimeError::invalid(
                "weighted observable coefficient/half-width is invalid",
            ));
        }
        total += coefficient.abs() * half_width;
    }
    if !total.is_finite() {
        return Err(RuntimeError::internal(
            "weighted observable error composition is not finite",
        ));
    }
    Ok(total)
}

/// Conservative range of a weighted Pauli sum whose individual expectations
/// lie in `[-1, 1]`: `[-sum |c_i|, sum |c_i|]`. This is not generally `[-1, 1]`.
pub fn weighted_pauli_range(coefficients: &[f64]) -> Result<[f64; 2]> {
    let mut bound = 0.0f64;
    for coefficient in coefficients {
        if !coefficient.is_finite() {
            return Err(RuntimeError::invalid(
                "Pauli coefficient must be finite for a range claim",
            ));
        }
        bound += coefficient.abs();
    }
    if !bound.is_finite() || bound <= 0.0 {
        return Err(RuntimeError::invalid(
            "weighted Pauli observable must have a finite positive range",
        ));
    }
    Ok([-bound, bound])
}

/// Per-term Bonferroni-weighted half-widths for a weighted Pauli sum under
/// independent fixed-N strata. The returned total divides `alpha` across the
/// terms and uses the declared per-term range.
pub fn weighted_pauli_half_width(
    coefficients: &[f64],
    n: u64,
    alpha: f64,
    per_term_range: f64,
) -> Result<f64> {
    if coefficients.is_empty() {
        return Err(RuntimeError::invalid(
            "weighted Pauli observable has no terms",
        ));
    }
    let term_alpha = bonferroni_alpha(alpha, coefficients.len())?;
    let mut terms = Vec::with_capacity(coefficients.len());
    for coefficient in coefficients {
        terms.push((
            *coefficient,
            hoeffding_half_width(per_term_range, n, term_alpha)?,
        ));
    }
    weighted_sum_half_width(&terms)
}

/// Three-way equivalence verdict for a difference interval `[d-h, d+h]` and a
/// nonnegative absolute tolerance. Agreement requires the whole interval inside
/// `[-tol, tol]`; disagreement requires the whole interval outside it.
pub fn difference_verdict(
    difference: f64,
    half_width: f64,
    tolerance: f64,
) -> Result<&'static str> {
    if !difference.is_finite()
        || !half_width.is_finite()
        || half_width < 0.0
        || !tolerance.is_finite()
        || tolerance < 0.0
    {
        return Err(RuntimeError::invalid(
            "difference verdict inputs must be finite with nonnegative half-width/tolerance",
        ));
    }
    let lower = difference - half_width;
    let upper = difference + half_width;
    if lower >= -tolerance && upper <= tolerance {
        Ok("AGREE")
    } else if lower > tolerance || upper < -tolerance {
        Ok("DISAGREE")
    } else {
        Ok("INCONCLUSIVE")
    }
}

/// Exact analytical check values used in acceptance tests and documentation.
pub fn known_parity_half_width_n1000_alpha05() -> Result<f64> {
    parity_half_width(1000, 0.05)
}

pub fn known_indicator_half_width_n1000_alpha05() -> Result<f64> {
    indicator_half_width(1000, 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytical_parity_value_matches_the_contract() {
        let value = parity_half_width(1000, 0.05).unwrap();
        assert!((value - 0.085_893_88).abs() < 1e-8, "{value}");
        assert!((known_parity_half_width_n1000_alpha05().unwrap() - value).abs() < 1e-15);
    }

    #[test]
    fn analytical_indicator_value_matches_the_contract() {
        let value = indicator_half_width(1000, 0.05).unwrap();
        assert!((value - 0.042_946_94).abs() < 1e-8, "{value}");
        assert!((known_indicator_half_width_n1000_alpha05().unwrap() - value).abs() < 1e-15);
    }

    #[test]
    fn parity_width_is_sqrt_two_times_indicator_width() {
        let parity = parity_half_width(137, 0.01).unwrap();
        let indicator = indicator_half_width(137, 0.01).unwrap();
        assert!((parity - indicator * 2.0).abs() < 1e-12);
    }

    #[test]
    fn endpoints_and_zero_samples_are_refused() {
        assert!(parity_half_width(0, 0.05).is_err());
        assert!(parity_half_width(10, 0.0).is_err());
        assert!(parity_half_width(10, 1.0).is_err());
        assert!(validate_confidence(1.0, "test").is_err());
        assert!(validate_confidence(0.0, "test").is_err());
        assert!(validate_confidence(f64::NAN, "test").is_err());
    }

    #[test]
    fn alpha_spending_prefix_never_exceeds_alpha() {
        let alpha = 0.05;
        let mut previous = 0.0;
        for looks in 1..512 {
            let total = alpha_spending_cumulative(alpha, looks).unwrap();
            assert!(total <= alpha);
            assert!(total >= previous);
            previous = total;
        }
        assert!((previous - alpha).abs() > 1e-6);
    }

    #[test]
    fn weighted_pauli_range_is_not_unit_interval() {
        let range = weighted_pauli_range(&[2.0, -0.5, 0.25]).unwrap();
        assert_eq!(range, [-2.75, 2.75]);
        let coefficients = [2.0, -0.5];
        let width = weighted_pauli_half_width(&coefficients, 1000, 0.05, 2.0).unwrap();
        let term_alpha = bonferroni_alpha(0.05, 2).unwrap();
        let per_term = parity_half_width(1000, term_alpha).unwrap();
        assert!((width - 2.5 * per_term).abs() < 1e-12);
    }

    #[test]
    fn difference_verdict_is_three_way_and_not_abs_le_tolerance_plus_half() {
        assert_eq!(difference_verdict(0.0, 0.1, 0.2).unwrap(), "AGREE");
        assert_eq!(difference_verdict(0.35, 0.1, 0.2).unwrap(), "DISAGREE");
        assert_eq!(difference_verdict(0.2, 0.1, 0.15).unwrap(), "INCONCLUSIVE");
        // The old `abs(diff) <= tol + half` rule would call this agreement.
        assert_eq!(difference_verdict(0.24, 0.2, 0.1).unwrap(), "INCONCLUSIVE");
        assert_eq!(difference_verdict(0.0, 0.0, 0.0).unwrap(), "AGREE");
        assert!(difference_verdict(f64::NAN, 0.1, 0.1).is_err());
    }

    #[test]
    fn weighted_sum_uses_absolute_coefficients() {
        let width = weighted_sum_half_width(&[(2.0, 0.1), (-3.0, 0.2)]).unwrap();
        assert!((width - 0.8).abs() < 1e-15);
    }
}
