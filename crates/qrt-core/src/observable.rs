//! Pauli observables and weighted Pauli sums.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Result, RuntimeError, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pauli {
    I,
    X,
    Y,
    Z,
}

impl Pauli {
    pub fn parse(c: char) -> Result<Self> {
        match c.to_ascii_uppercase() {
            'I' => Ok(Self::I),
            'X' => Ok(Self::X),
            'Y' => Ok(Self::Y),
            'Z' => Ok(Self::Z),
            other => Err(RuntimeError::invalid(format!(
                "invalid Pauli character '{other}'; expected I, X, Y or Z"
            ))),
        }
    }

    pub fn as_char(self) -> char {
        match self {
            Self::I => 'I',
            Self::X => 'X',
            Self::Y => 'Y',
            Self::Z => 'Z',
        }
    }

    pub fn is_identity(self) -> bool {
        matches!(self, Self::I)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauliTerm {
    pub coefficient: f64,
    pub paulis: Vec<Pauli>,
}

impl PauliTerm {
    pub fn new(coefficient: f64, paulis: Vec<Pauli>) -> Result<Self> {
        if !coefficient.is_finite() {
            return Err(RuntimeError::invalid("Pauli coefficient must be finite"));
        }
        if paulis.is_empty() {
            return Err(RuntimeError::invalid("Pauli term must not be empty"));
        }
        Ok(Self {
            coefficient: if coefficient == 0.0 { 0.0 } else { coefficient },
            paulis,
        })
    }

    pub fn support(&self) -> impl Iterator<Item = (usize, Pauli)> + '_ {
        self.paulis
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, p)| !p.is_identity())
    }

    pub fn label(&self) -> String {
        self.paulis.iter().map(|p| p.as_char()).collect()
    }
}

impl fmt::Display for PauliTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let magnitude = self.coefficient.abs();
        if magnitude == 1.0 {
            write!(f, "{}", self.label())
        } else {
            write!(
                f,
                "{}*{}",
                crate::util::format_float(magnitude),
                self.label()
            )
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PauliSum {
    pub num_qubits: usize,
    pub terms: Vec<PauliTerm>,
}

impl PauliSum {
    pub fn new(num_qubits: usize, terms: Vec<PauliTerm>) -> Result<Self> {
        if terms.is_empty() {
            return Err(RuntimeError::invalid(
                "observable must contain at least one Pauli term",
            ));
        }
        for term in &terms {
            if term.paulis.len() != num_qubits {
                return Err(RuntimeError::invalid(format!(
                    "observable term width {} does not match circuit width {}",
                    term.paulis.len(),
                    num_qubits
                )));
            }
        }
        Ok(Self { num_qubits, terms })
    }

    pub fn parse(text: &str, num_qubits: usize, span: Option<Span>) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Err(RuntimeError::invalid("observable expression is empty"));
        }
        let raw_terms = split_signed_terms(text).map_err(|e| match span {
            Some(s) => e.with_span(s),
            None => e,
        })?;
        let mut terms = Vec::new();
        for (sign, raw) in raw_terms {
            let raw = raw.trim();
            if raw.is_empty() {
                return Err(RuntimeError::invalid("observable contains an empty term"));
            }
            let (coefficient, label) = match raw.split_once('*') {
                Some((coef, label)) => {
                    let coef = crate::util::parse_float(coef.trim()).ok_or_else(|| {
                        RuntimeError::invalid(format!(
                            "invalid Pauli coefficient '{}'",
                            coef.trim()
                        ))
                    })?;
                    (coef, label.trim())
                }
                None => (1.0, raw),
            };
            if label.is_empty() {
                return Err(RuntimeError::invalid("Pauli term has no factors"));
            }
            let mut paulis = Vec::with_capacity(label.len());
            for ch in label.chars() {
                paulis.push(Pauli::parse(ch)?);
            }
            if paulis.len() != num_qubits {
                return Err(RuntimeError::invalid(format!(
                    "observable term '{label}' has width {}, circuit has {} qubits",
                    paulis.len(),
                    num_qubits
                )));
            }
            terms.push(PauliTerm::new(sign * coefficient, paulis)?);
        }
        Self::new(num_qubits, terms).map_err(|e| match span {
            Some(s) => e.with_span(s),
            None => e,
        })
    }

    pub fn max_abs_weight_sum(&self) -> f64 {
        self.terms.iter().map(|t| t.coefficient.abs()).sum()
    }

    pub fn is_identity(&self) -> bool {
        self.terms
            .iter()
            .all(|t| t.paulis.iter().all(|p| p.is_identity()))
    }
}

impl fmt::Display for PauliSum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, term) in self.terms.iter().enumerate() {
            if i == 0 {
                if term.coefficient < 0.0 {
                    write!(f, "-")?;
                }
            } else if term.coefficient < 0.0 {
                write!(f, "-")?;
            } else {
                write!(f, "+")?;
            }
            write!(f, "{term}")?;
        }
        Ok(())
    }
}

/// Split a Pauli-sum expression into signed terms. A '-' inside a decimal
/// exponent (for example `1e-3*ZZ`) is not treated as a term separator.
fn split_signed_terms(text: &str) -> Result<Vec<(f64, String)>> {
    let mut terms = Vec::new();
    let mut sign = 1.0f64;
    let mut start = 0usize;
    let mut previous_nonspace: Option<char> = None;
    let chars = text.char_indices().peekable();
    for (idx, ch) in chars {
        let is_separator = (ch == '+' || ch == '-')
            && previous_nonspace
                .map(|p| p != 'e' && p != 'E' && p != '*')
                .unwrap_or(false);
        if is_separator {
            let slice = text[start..idx].trim();
            if !slice.is_empty() {
                terms.push((sign, slice.to_string()));
            }
            sign = if ch == '-' { -1.0 } else { 1.0 };
            start = idx + ch.len_utf8();
        } else if ch == '-' && previous_nonspace.is_none() && text[start..idx].trim().is_empty() {
            sign = -1.0;
            start = idx + ch.len_utf8();
        } else if ch == '+' && previous_nonspace.is_none() && text[start..idx].trim().is_empty() {
            sign = 1.0;
            start = idx + ch.len_utf8();
        }
        if !ch.is_whitespace() {
            previous_nonspace = Some(ch);
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        terms.push((sign, tail.to_string()));
    }
    if terms.is_empty() {
        return Err(RuntimeError::invalid("observable contains no terms"));
    }
    Ok(terms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_and_weighted_terms() {
        let z = PauliSum::parse("ZZ", 2, None).unwrap();
        assert_eq!(z.terms.len(), 1);
        assert_eq!(z.terms[0].coefficient, 1.0);
        let sum = PauliSum::parse("0.5 * XX + 0.5*ZZ - 2*YI", 2, None).unwrap();
        assert_eq!(sum.terms.len(), 3);
        assert_eq!(sum.terms[2].coefficient, -2.0);
        assert_eq!(sum.to_string(), "0.5*XX+0.5*ZZ-2*YI");
        let sci = PauliSum::parse("1e-3*ZZ", 2, None).unwrap();
        assert_eq!(sci.terms[0].coefficient, 0.001);
        let neg = PauliSum::parse("-ZZ", 2, None).unwrap();
        assert_eq!(neg.to_string(), "-ZZ");
        let multi = PauliSum::parse("ZZ-XX+2*YY", 2, None).unwrap();
        assert_eq!(multi.to_string(), "ZZ-XX+2*YY");
    }

    #[test]
    fn rejects_bad_observables() {
        assert!(PauliSum::parse("", 2, None).is_err());
        assert!(PauliSum::parse("Z", 2, None).is_err());
        assert!(PauliSum::parse("QQ", 2, None).is_err());
        assert!(PauliSum::parse("1e999*ZZ", 2, None).is_err());
        assert!(PauliSum::parse("0.5*", 2, None).is_err());
    }

    #[test]
    fn case_insensitive_input() {
        let sum = PauliSum::parse("zz", 2, None).unwrap();
        assert_eq!(sum.terms[0].label(), "ZZ");
    }
}
