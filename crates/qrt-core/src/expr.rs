//! Bounded, typed parameter expressions. Expressions are evaluated only during
//! validation/binding; no untrusted code is executed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Result, RuntimeError};
use crate::limits::Limits;
use crate::util::format_float;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FnKind {
    Sin,
    Cos,
    Tan,
    Exp,
    Ln,
    Sqrt,
}

impl FnKind {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sin" => Some(Self::Sin),
            "cos" => Some(Self::Cos),
            "tan" => Some(Self::Tan),
            "exp" => Some(Self::Exp),
            "ln" => Some(Self::Ln),
            "sqrt" => Some(Self::Sqrt),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Exp => "exp",
            Self::Ln => "ln",
            Self::Sqrt => "sqrt",
        }
    }

    fn eval(self, x: f64) -> Result<f64> {
        let value = match self {
            Self::Sin => x.sin(),
            Self::Cos => x.cos(),
            Self::Tan => x.tan(),
            Self::Exp => x.exp(),
            Self::Ln => {
                if x <= 0.0 {
                    return Err(RuntimeError::invalid(
                        "ln is undefined for non-positive values",
                    ));
                }
                x.ln()
            }
            Self::Sqrt => {
                if x < 0.0 {
                    return Err(RuntimeError::invalid(
                        "sqrt is undefined for negative values",
                    ));
                }
                x.sqrt()
            }
        };
        if value.is_finite() {
            Ok(if value == 0.0 { 0.0 } else { value })
        } else {
            Err(RuntimeError::invalid(format!(
                "{} produced a non-finite value",
                self.name()
            )))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "expr", deny_unknown_fields)]
pub enum Expr {
    Const { value: f64 },
    Param { name: String },
    Neg { arg: Box<Expr> },
    Add { left: Box<Expr>, right: Box<Expr> },
    Sub { left: Box<Expr>, right: Box<Expr> },
    Mul { left: Box<Expr>, right: Box<Expr> },
    Div { left: Box<Expr>, right: Box<Expr> },
    Pow { left: Box<Expr>, right: Box<Expr> },
    Func { func: FnKind, arg: Box<Expr> },
}

#[allow(clippy::should_implement_trait)]
impl Expr {
    pub fn constant(value: f64) -> Result<Self> {
        if !value.is_finite() {
            return Err(RuntimeError::invalid("constant expression must be finite"));
        }
        Ok(Expr::Const {
            value: if value == 0.0 { 0.0 } else { value },
        })
    }

    pub fn param(name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        validate_identifier(&name)?;
        Ok(Expr::Param { name })
    }

    pub fn is_const(&self) -> bool {
        matches!(self, Expr::Const { .. })
    }

    pub fn as_const(&self) -> Option<f64> {
        match self {
            Expr::Const { value } => Some(*value),
            _ => None,
        }
    }

    pub fn neg(self) -> Result<Self> {
        if let Some(v) = self.as_const() {
            return Expr::constant(-v);
        }
        Ok(Expr::Neg {
            arg: Box::new(self),
        })
    }

    pub fn add(self, other: Self) -> Result<Self> {
        fold2(
            self,
            other,
            |a, b| a + b,
            |left, right| Expr::Add { left, right },
        )
    }

    pub fn sub(self, other: Self) -> Result<Self> {
        fold2(
            self,
            other,
            |a, b| a - b,
            |left, right| Expr::Sub { left, right },
        )
    }

    pub fn mul(self, other: Self) -> Result<Self> {
        fold2(
            self,
            other,
            |a, b| a * b,
            |left, right| Expr::Mul { left, right },
        )
    }

    pub fn div(self, other: Self) -> Result<Self> {
        if let Some(v) = other.as_const() {
            if v == 0.0 {
                return Err(RuntimeError::invalid("division by zero in expression"));
            }
        }
        fold2(
            self,
            other,
            |a, b| a / b,
            |left, right| Expr::Div { left, right },
        )
    }

    pub fn pow(self, other: Self) -> Result<Self> {
        fold2(
            self,
            other,
            |a, b| a.powf(b),
            |left, right| Expr::Pow { left, right },
        )
    }

    pub fn func(func: FnKind, arg: Self) -> Result<Self> {
        if let Some(v) = arg.as_const() {
            return Expr::constant(func.eval(v)?);
        }
        Ok(Expr::Func {
            func,
            arg: Box::new(arg),
        })
    }

    pub fn eval(&self, params: &BTreeMap<String, f64>) -> Result<f64> {
        let value = match self {
            Expr::Const { value } => *value,
            Expr::Param { name } => *params.get(name).ok_or_else(|| {
                RuntimeError::invalid(format!("parameter '{name}' has no bound value"))
                    .with_detail("parameter", name.clone())
            })?,
            Expr::Neg { arg } => -arg.eval(params)?,
            Expr::Add { left, right } => left.eval(params)? + right.eval(params)?,
            Expr::Sub { left, right } => left.eval(params)? - right.eval(params)?,
            Expr::Mul { left, right } => left.eval(params)? * right.eval(params)?,
            Expr::Div { left, right } => {
                let d = right.eval(params)?;
                if d == 0.0 {
                    return Err(RuntimeError::invalid("division by zero in expression"));
                }
                left.eval(params)? / d
            }
            Expr::Pow { left, right } => left.eval(params)?.powf(right.eval(params)?),
            Expr::Func { func, arg } => func.eval(arg.eval(params)?)?,
        };
        if value.is_finite() {
            Ok(if value == 0.0 { 0.0 } else { value })
        } else {
            Err(RuntimeError::invalid(
                "expression evaluation produced a non-finite value",
            ))
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Expr::Const { .. } | Expr::Param { .. } => 1,
            Expr::Neg { arg } => 1 + arg.depth(),
            Expr::Add { left, right }
            | Expr::Sub { left, right }
            | Expr::Mul { left, right }
            | Expr::Div { left, right }
            | Expr::Pow { left, right } => 1 + left.depth().max(right.depth()),
            Expr::Func { arg, .. } => 1 + arg.depth(),
        }
    }

    /// Substitute named parameters with expression values, folding constants.
    /// Used by bounded custom-gate expansion; unknown names are preserved.
    pub fn substitute(&self, bindings: &BTreeMap<String, Expr>) -> Result<Expr> {
        match self {
            Expr::Const { .. } => Ok(self.clone()),
            Expr::Param { name } => Ok(bindings.get(name).cloned().unwrap_or_else(|| self.clone())),
            Expr::Neg { arg } => arg.substitute(bindings)?.neg(),
            Expr::Add { left, right } => {
                left.substitute(bindings)?.add(right.substitute(bindings)?)
            }
            Expr::Sub { left, right } => {
                left.substitute(bindings)?.sub(right.substitute(bindings)?)
            }
            Expr::Mul { left, right } => {
                left.substitute(bindings)?.mul(right.substitute(bindings)?)
            }
            Expr::Div { left, right } => {
                left.substitute(bindings)?.div(right.substitute(bindings)?)
            }
            Expr::Pow { left, right } => {
                left.substitute(bindings)?.pow(right.substitute(bindings)?)
            }
            Expr::Func { func, arg } => Expr::func(*func, arg.substitute(bindings)?),
        }
    }

    pub fn validate(&self, declared: &BTreeSet<String>, limits: &Limits) -> Result<()> {
        if self.depth() > limits.max_expr_depth {
            return Err(RuntimeError::invalid(format!(
                "expression depth {} exceeds limit {}",
                self.depth(),
                limits.max_expr_depth
            )));
        }
        self.validate_node(declared)
    }

    fn validate_node(&self, declared: &BTreeSet<String>) -> Result<()> {
        match self {
            Expr::Const { value } => {
                if !value.is_finite() {
                    return Err(RuntimeError::invalid("non-finite constant in expression"));
                }
                Ok(())
            }
            Expr::Param { name } => {
                if declared.contains(name) {
                    Ok(())
                } else {
                    Err(RuntimeError::invalid(format!(
                        "expression references undeclared parameter '{name}'"
                    ))
                    .with_detail("parameter", name.clone()))
                }
            }
            Expr::Neg { arg } | Expr::Func { arg, .. } => arg.validate_node(declared),
            Expr::Add { left, right }
            | Expr::Sub { left, right }
            | Expr::Mul { left, right }
            | Expr::Div { left, right }
            | Expr::Pow { left, right } => {
                left.validate_node(declared)?;
                right.validate_node(declared)
            }
        }
    }

    fn fmt_prec(&self, f: &mut fmt::Formatter<'_>, parent: u8) -> fmt::Result {
        let (text, prec) = match self {
            Expr::Const { value } => (format_float(*value), 100u8),
            Expr::Param { name } => (name.clone(), 100),
            Expr::Neg { arg } => (format!("-{}", paren(arg, 90)), 90),
            Expr::Add { left, right } => {
                (format!("{} + {}", paren(left, 10), paren(right, 11)), 10)
            }
            Expr::Sub { left, right } => {
                (format!("{} - {}", paren(left, 10), paren(right, 11)), 10)
            }
            Expr::Mul { left, right } => {
                (format!("{} * {}", paren(left, 20), paren(right, 21)), 20)
            }
            Expr::Div { left, right } => {
                (format!("{} / {}", paren(left, 20), paren(right, 21)), 20)
            }
            Expr::Pow { left, right } => {
                (format!("{} ^ {}", paren(left, 40), paren(right, 40)), 40)
            }
            Expr::Func { func, arg } => (format!("{}({})", func.name(), arg), 100),
        };
        if prec < parent {
            write!(f, "({text})")
        } else {
            f.write_str(&text)
        }
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_prec(f, 0)
    }
}

fn paren(expr: &Expr, parent: u8) -> String {
    let mut out = String::new();
    // Display is infallible for String.
    use fmt::Write;
    let _ = write!(out, "{}", Wrapper { expr, parent });
    out
}

struct Wrapper<'a> {
    expr: &'a Expr,
    parent: u8,
}

impl fmt::Display for Wrapper<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.expr.fmt_prec(f, self.parent)
    }
}

fn fold2(
    left: Expr,
    right: Expr,
    eval: impl Fn(f64, f64) -> f64,
    build: impl FnOnce(Box<Expr>, Box<Expr>) -> Expr,
) -> Result<Expr> {
    if let (Some(a), Some(b)) = (left.as_const(), right.as_const()) {
        Expr::constant(eval(a, b))
    } else {
        Ok(build(Box::new(left), Box::new(right)))
    }
}

pub fn validate_identifier(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 128 {
        return Err(RuntimeError::invalid(
            "identifier must contain 1..=128 characters",
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or('_');
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(RuntimeError::invalid(
            "identifier must start with an ASCII letter or underscore",
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(RuntimeError::invalid(
            "identifier may contain only ASCII alphanumerics and underscore",
        ));
    }
    if matches!(
        name,
        "OPENQASM"
            | "include"
            | "qubit"
            | "bit"
            | "input"
            | "output"
            | "float"
            | "angle"
            | "measure"
            | "reset"
            | "barrier"
            | "if"
            | "gate"
            | "pi"
            | "sin"
            | "cos"
            | "tan"
            | "exp"
            | "ln"
            | "sqrt"
            | "x"
            | "y"
            | "z"
            | "h"
            | "s"
            | "sdg"
            | "t"
            | "tdg"
            | "rx"
            | "ry"
            | "rz"
            | "cx"
            | "cz"
            | "swap"
            | "id"
    ) {
        return Err(RuntimeError::invalid(format!(
            "'{name}' is a reserved identifier"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str) -> Expr {
        Expr::param(name).unwrap()
    }

    #[test]
    fn constant_folding_and_format() {
        let e = p("theta")
            .mul(Expr::constant(2.0).unwrap())
            .unwrap()
            .add(Expr::constant(std::f64::consts::PI).unwrap())
            .unwrap();
        assert!(!e.is_const());
        let mut params = BTreeMap::new();
        params.insert("theta".to_string(), 0.5);
        let v = e.eval(&params).unwrap();
        assert!((v - (1.0 + std::f64::consts::PI)).abs() < 1e-12);
        assert_eq!(e.to_string(), "theta * 2 + 3.141592653589793");
    }

    #[test]
    fn folding_rejects_non_finite() {
        let huge = Expr::constant(1e308).unwrap();
        assert!(huge.mul(Expr::constant(10.0).unwrap()).is_err());
        assert!(Expr::constant(f64::INFINITY).is_err());
        assert!(Expr::constant(f64::NAN).is_err());
    }

    #[test]
    fn division_by_zero_is_rejected() {
        let one = Expr::constant(1.0).unwrap();
        let zero = Expr::constant(0.0).unwrap();
        assert!(one.clone().div(zero).is_err());
        let e = one.div(p("a")).unwrap();
        let mut params = BTreeMap::new();
        params.insert("a".to_string(), 0.0);
        assert!(e.eval(&params).is_err());
    }

    #[test]
    fn precedence_display() {
        let a = p("a");
        let b = p("b");
        let c = p("c");
        let e = a.add(b).unwrap().mul(c).unwrap();
        assert_eq!(e.to_string(), "(a + b) * c");
    }

    #[test]
    fn undeclared_parameters_are_rejected() {
        let limits = Limits::default();
        let mut declared = BTreeSet::new();
        declared.insert("a".to_string());
        assert!(p("a").validate(&declared, &limits).is_ok());
        assert!(p("b").validate(&declared, &limits).is_err());
    }

    #[test]
    fn depth_limit_is_enforced() {
        let mut e = p("a");
        for _ in 0..5 {
            e = e.neg().unwrap();
        }
        let limits = Limits {
            max_expr_depth: 3,
            ..Limits::default()
        };
        let mut declared = BTreeSet::new();
        declared.insert("a".to_string());
        assert!(e.validate(&declared, &limits).is_err());
    }
}
