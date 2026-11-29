//! Deterministic float formatting and parsing helpers.

/// Format a finite f64 in a shortest-roundtrip, platform-stable form.
/// Negative zero is normalized to "0".
pub fn format_float(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let s = format!("{value}");
    s
}

/// Parse a float and reject non-finite results.
pub fn parse_float(text: &str) -> Option<f64> {
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() => Some(if v == 0.0 { 0.0 } else { v }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_zero_normalizes() {
        assert_eq!(format_float(-0.0), "0");
        assert_eq!(format_float(0.0), "0");
        assert_eq!(format_float(1.5), "1.5");
    }

    #[test]
    fn roundtrip_holds_for_representative_values() {
        for v in [
            std::f64::consts::PI,
            -1.25e-17,
            1.0 / 3.0,
            f64::MIN_POSITIVE,
            1e300,
        ] {
            let text = format_float(v);
            assert_eq!(parse_float(&text), Some(v), "value {v} text {text}");
        }
    }

    #[test]
    fn non_finite_is_rejected() {
        assert!(parse_float("NaN").is_none());
        assert!(parse_float("inf").is_none());
        assert!(parse_float("not-a-number").is_none());
    }
}
