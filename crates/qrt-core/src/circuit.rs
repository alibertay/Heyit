//! Typed circuit IR: gates, measurement, reset, barrier and one-bit classical
//! control. All untrusted inputs are validated against `Limits` before use.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::{Result, RuntimeError, Span};
use crate::expr::{validate_identifier, Expr};
use crate::limits::Limits;

pub const IR_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gate {
    Id,
    X,
    Y,
    Z,
    H,
    S,
    Sdg,
    T,
    Tdg,
    Rx,
    Ry,
    Rz,
    Cx,
    Cz,
    Swap,
    Cp,
}

impl Gate {
    pub fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::H => "h",
            Self::S => "s",
            Self::Sdg => "sdg",
            Self::T => "t",
            Self::Tdg => "tdg",
            Self::Rx => "rx",
            Self::Ry => "ry",
            Self::Rz => "rz",
            Self::Cx => "cx",
            Self::Cz => "cz",
            Self::Swap => "swap",
            Self::Cp => "cp",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "id" => Self::Id,
            "x" => Self::X,
            "y" => Self::Y,
            "z" => Self::Z,
            "h" => Self::H,
            "s" => Self::S,
            "sdg" => Self::Sdg,
            "t" => Self::T,
            "tdg" => Self::Tdg,
            "rx" => Self::Rx,
            "ry" => Self::Ry,
            "rz" => Self::Rz,
            "cx" => Self::Cx,
            "cz" => Self::Cz,
            "swap" => Self::Swap,
            "cp" => Self::Cp,
            _ => return None,
        })
    }

    pub fn arity(self) -> usize {
        match self {
            Self::Cx | Self::Cz | Self::Swap | Self::Cp => 2,
            _ => 1,
        }
    }

    pub fn num_params(self) -> usize {
        match self {
            Self::Rx | Self::Ry | Self::Rz | Self::Cp => 1,
            _ => 0,
        }
    }

    /// Conservative Clifford classification: a Clifford gate is accepted by the
    /// stabilizer backend. Rotations are never approximated as Clifford, even when
    /// an angle happens to be a multiple of pi/2.
    pub fn is_clifford(self) -> bool {
        !matches!(
            self,
            Self::T | Self::Tdg | Self::Rx | Self::Ry | Self::Rz | Self::Cp
        )
    }

    pub fn is_two_qubit(self) -> bool {
        self.arity() == 2
    }
}

/// A typed operation in program order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Gate {
        gate: Gate,
        targets: Vec<usize>,
        #[serde(default)]
        params: Vec<Expr>,
    },
    Measure {
        qubit: usize,
        clbit: usize,
    },
    Reset {
        qubit: usize,
    },
    Barrier {
        qubits: Vec<usize>,
    },
    If {
        clbit: usize,
        value: bool,
        then: Box<Op>,
    },
}

impl Op {
    pub fn gate(gate: Gate, targets: &[usize], params: Vec<Expr>) -> Self {
        Self::Gate {
            gate,
            targets: targets.to_vec(),
            params,
        }
    }

    pub fn measure(qubit: usize, clbit: usize) -> Self {
        Self::Measure { qubit, clbit }
    }

    pub fn reset(qubit: usize) -> Self {
        Self::Reset { qubit }
    }

    pub fn barrier(qubits: &[usize]) -> Self {
        Self::Barrier {
            qubits: qubits.to_vec(),
        }
    }

    pub fn conditional(clbit: usize, value: bool, then: Op) -> Self {
        Self::If {
            clbit,
            value,
            then: Box::new(then),
        }
    }

    pub fn is_measurement(&self) -> bool {
        matches!(self, Op::Measure { .. })
    }

    pub fn is_quantum_or_classical(&self) -> bool {
        !matches!(self, Op::Barrier { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instruction {
    pub op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<f64>,
}

/// Versioned, typed circuit. Qubit indexing is little-endian: qubit `k` is bit
/// `k` of the state-vector amplitude index and clbit `k` is character
/// `len-1-k` in display order (`c[n-1]...c[0]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Circuit {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub qubits: usize,
    pub clbits: usize,
    #[serde(default)]
    pub parameters: BTreeMap<String, ParameterDef>,
    #[serde(default)]
    pub instructions: Vec<Instruction>,
}

impl Circuit {
    pub fn new(qubits: usize, clbits: usize) -> Self {
        Self {
            version: IR_VERSION,
            name: None,
            qubits,
            clbits,
            parameters: BTreeMap::new(),
            instructions: Vec::new(),
        }
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn declare_parameter(&mut self, name: &str) -> Result<()> {
        validate_identifier(name)?;
        if self.parameters.len() >= 1024 {
            return Err(RuntimeError::invalid(
                "at most 1024 declared parameters are supported",
            ));
        }
        if self.parameters.contains_key(name) {
            return Err(RuntimeError::invalid(format!(
                "parameter '{name}' is already declared"
            )));
        }
        self.parameters
            .insert(name.to_string(), ParameterDef { default: None });
        Ok(())
    }

    pub fn push_op(&mut self, op: Op) -> Result<()> {
        self.push_instruction(Instruction { op, span: None })
    }

    pub fn push_instruction(&mut self, instruction: Instruction) -> Result<()> {
        self.validate_op_basic(&instruction.op)?;
        self.validate_op_dimensions(&instruction.op)?;
        self.instructions.push(instruction);
        Ok(())
    }

    fn validate_op_dimensions(&self, op: &Op) -> Result<()> {
        match op {
            Op::Gate { gate, targets, .. } => {
                let mut seen = BTreeSet::new();
                for target in targets {
                    if *target >= self.qubits {
                        return Err(RuntimeError::invalid(format!(
                            "qubit index {target} out of range for {} qubits",
                            self.qubits
                        )));
                    }
                    if !seen.insert(*target) {
                        return Err(RuntimeError::invalid(format!(
                            "gate {} has repeated operand q[{target}]",
                            gate.name()
                        )));
                    }
                }
            }
            Op::Measure { qubit, clbit } => {
                if *qubit >= self.qubits {
                    return Err(RuntimeError::invalid(format!(
                        "measurement qubit index {qubit} out of range"
                    )));
                }
                if *clbit >= self.clbits {
                    return Err(RuntimeError::invalid(format!(
                        "measurement clbit index {clbit} out of range"
                    )));
                }
            }
            Op::Reset { qubit } => {
                if *qubit >= self.qubits {
                    return Err(RuntimeError::invalid(format!(
                        "reset qubit index {qubit} out of range"
                    )));
                }
            }
            Op::Barrier { qubits } => {
                let mut seen = BTreeSet::new();
                for q in qubits {
                    if *q >= self.qubits {
                        return Err(RuntimeError::invalid(format!(
                            "barrier qubit index {q} out of range"
                        )));
                    }
                    if !seen.insert(*q) {
                        return Err(RuntimeError::invalid(format!(
                            "barrier lists q[{q}] more than once"
                        )));
                    }
                }
            }
            Op::If { clbit, then, .. } => {
                if *clbit >= self.clbits {
                    return Err(RuntimeError::invalid(format!(
                        "condition clbit index {clbit} out of range"
                    )));
                }
                self.validate_op_dimensions(then)?;
            }
        }
        Ok(())
    }

    pub fn add_gate_expr(
        &mut self,
        gate: Gate,
        targets: &[usize],
        params: Vec<Expr>,
    ) -> Result<()> {
        self.push_op(Op::gate(gate, targets, params))
    }

    pub fn add_gate(&mut self, gate: Gate, targets: &[usize]) -> Result<()> {
        self.push_op(Op::gate(gate, targets, Vec::new()))
    }

    pub fn add_rotation(&mut self, gate: Gate, target: usize, angle: Expr) -> Result<()> {
        if gate.num_params() != 1 {
            return Err(RuntimeError::invalid(format!(
                "gate {} is not a rotation",
                gate.name()
            )));
        }
        self.push_op(Op::gate(gate, &[target], vec![angle]))
    }

    pub fn measure(&mut self, qubit: usize, clbit: usize) -> Result<()> {
        self.push_op(Op::measure(qubit, clbit))
    }

    pub fn reset(&mut self, qubit: usize) -> Result<()> {
        self.push_op(Op::reset(qubit))
    }

    /// Append explicit terminal measurements of every qubit into clbits
    /// `0..qubits`. This is an explicit, documented helper; it never happens
    /// silently.
    pub fn measure_all(&mut self) -> Result<()> {
        if self.clbits < self.qubits {
            return Err(RuntimeError::invalid(format!(
                "measure_all requires at least {} classical bits, found {}",
                self.qubits, self.clbits
            )));
        }
        for q in 0..self.qubits {
            self.measure(q, q)?;
        }
        Ok(())
    }

    pub fn has_measurements(&self) -> bool {
        self.instructions.iter().any(|i| contains_measure(&i.op))
    }

    pub fn declared_param_names(&self) -> BTreeSet<String> {
        self.parameters.keys().cloned().collect()
    }

    pub fn is_fully_bound(&self) -> bool {
        self.parameters.is_empty() && self.instructions.iter().all(|i| op_is_bound(&i.op))
    }

    pub fn validate(&self, limits: &Limits) -> Result<()> {
        if self.version != IR_VERSION {
            return Err(RuntimeError::unsupported(format!(
                "unsupported IR version {}; supported version is {}",
                self.version, IR_VERSION
            ))
            .with_detail("supported_version", IR_VERSION.to_string()));
        }
        if self.qubits > limits.max_qubits {
            return Err(RuntimeError::budget(format!(
                "{} qubits exceed the limit of {}",
                self.qubits, limits.max_qubits
            )));
        }
        if self.clbits > limits.max_clbits {
            return Err(RuntimeError::budget(format!(
                "{} classical bits exceed the limit of {}",
                self.clbits, limits.max_clbits
            )));
        }
        if self.instructions.len() > limits.max_instructions {
            return Err(RuntimeError::budget(format!(
                "{} instructions exceed the limit of {}",
                self.instructions.len(),
                limits.max_instructions
            )));
        }
        if self.parameters.len() > 1024 {
            return Err(RuntimeError::invalid("too many declared parameters"));
        }
        if let Some(name) = &self.name {
            if name.is_empty() || name.len() > 256 || name.chars().any(|c| c.is_control()) {
                return Err(RuntimeError::invalid(
                    "circuit name must be 1..=256 printable, non-control characters",
                ));
            }
        }
        let declared = self.declared_param_names();
        for (name, def) in &self.parameters {
            validate_identifier(name)?;
            if let Some(v) = def.default {
                if !v.is_finite() {
                    return Err(RuntimeError::invalid(format!(
                        "default for parameter '{name}' is not finite"
                    )));
                }
            }
        }
        for (index, instruction) in self.instructions.iter().enumerate() {
            self.validate_op(&instruction.op, &declared, limits)
                .map_err(|e| {
                    let mut e = e.with_detail("instruction_index", index.to_string());
                    if let Some(span) = instruction.span {
                        e = e.with_span(span);
                    }
                    e
                })?;
        }
        Ok(())
    }

    fn validate_op(&self, op: &Op, declared: &BTreeSet<String>, limits: &Limits) -> Result<()> {
        match op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                if targets.len() != gate.arity() {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects {} target(s), found {}",
                        gate.name(),
                        gate.arity(),
                        targets.len()
                    )));
                }
                if params.len() != gate.num_params() {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects {} parameter(s), found {}",
                        gate.name(),
                        gate.num_params(),
                        params.len()
                    )));
                }
                let mut seen = BTreeSet::new();
                for t in targets {
                    if *t >= self.qubits {
                        return Err(RuntimeError::invalid(format!(
                            "qubit index {t} out of range for {} qubits",
                            self.qubits
                        )));
                    }
                    if !seen.insert(*t) {
                        return Err(RuntimeError::invalid(format!(
                            "gate {} has repeated operand q[{t}]",
                            gate.name()
                        )));
                    }
                }
                for expr in params {
                    expr.validate(declared, limits)?;
                }
            }
            Op::Measure { qubit, clbit } => {
                if *qubit >= self.qubits {
                    return Err(RuntimeError::invalid(format!(
                        "measurement qubit index {qubit} out of range"
                    )));
                }
                if *clbit >= self.clbits {
                    return Err(RuntimeError::invalid(format!(
                        "measurement clbit index {clbit} out of range"
                    )));
                }
            }
            Op::Reset { qubit } => {
                if *qubit >= self.qubits {
                    return Err(RuntimeError::invalid(format!(
                        "reset qubit index {qubit} out of range"
                    )));
                }
            }
            Op::Barrier { qubits } => {
                if qubits.is_empty() {
                    return Err(RuntimeError::invalid("barrier must reference a qubit"));
                }
                let mut seen = BTreeSet::new();
                for q in qubits {
                    if *q >= self.qubits {
                        return Err(RuntimeError::invalid(format!(
                            "barrier qubit index {q} out of range"
                        )));
                    }
                    if !seen.insert(*q) {
                        return Err(RuntimeError::invalid(format!(
                            "barrier lists q[{q}] more than once"
                        )));
                    }
                }
            }
            Op::If {
                clbit,
                value: _,
                then,
            } => {
                if *clbit >= self.clbits {
                    return Err(RuntimeError::invalid(format!(
                        "condition clbit index {clbit} out of range"
                    )));
                }
                match then.as_ref() {
                    Op::Gate { .. } | Op::Measure { .. } | Op::Reset { .. } => {}
                    Op::Barrier { .. } => {
                        return Err(RuntimeError::unsupported(
                            "conditional barrier is not supported",
                        ))
                    }
                    Op::If { .. } => {
                        return Err(RuntimeError::unsupported(
                            "nested conditionals are not supported",
                        ))
                    }
                }
                self.validate_op(then, declared, limits)?;
            }
        }
        Ok(())
    }

    fn validate_op_basic(&self, op: &Op) -> Result<()> {
        match op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                if targets.len() != gate.arity() {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects {} target(s), found {}",
                        gate.name(),
                        gate.arity(),
                        targets.len()
                    )));
                }
                if params.len() != gate.num_params() {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects {} parameter(s), found {}",
                        gate.name(),
                        gate.num_params(),
                        params.len()
                    )));
                }
            }
            Op::Barrier { qubits } if qubits.is_empty() => {
                return Err(RuntimeError::invalid("barrier must reference a qubit"));
            }
            Op::If { then, .. } => {
                if matches!(then.as_ref(), Op::Barrier { .. } | Op::If { .. }) {
                    return Err(RuntimeError::unsupported(
                        "conditional barrier or nested conditional is not supported",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Bind all declared parameters to concrete values. Missing parameters use
    /// their declared default; missing-without-default and extra bindings are
    /// errors. The result has no parameter declarations and constant angles.
    pub fn bind(&self, values: &BTreeMap<String, f64>) -> Result<Circuit> {
        for (name, value) in values {
            if !self.parameters.contains_key(name) {
                return Err(RuntimeError::invalid(format!(
                    "binding supplied for undeclared parameter '{name}'"
                ))
                .with_detail("parameter", name.clone()));
            }
            if !value.is_finite() {
                return Err(RuntimeError::invalid(format!(
                    "binding for '{name}' is not finite"
                )));
            }
        }
        let mut resolved = BTreeMap::new();
        for (name, def) in &self.parameters {
            let value = match (values.get(name), def.default) {
                (Some(v), _) => *v,
                (None, Some(v)) => v,
                (None, None) => {
                    return Err(RuntimeError::invalid(format!(
                        "parameter '{name}' is not bound and has no default"
                    ))
                    .with_detail("parameter", name.clone()))
                }
            };
            resolved.insert(name.clone(), value);
        }
        let mut out = self.clone();
        out.parameters.clear();
        for instruction in &mut out.instructions {
            bind_op(&mut instruction.op, &resolved)?;
        }
        out.validate(&Limits::default())?;
        Ok(out)
    }
}

fn bind_op(op: &mut Op, values: &BTreeMap<String, f64>) -> Result<()> {
    match op {
        Op::Gate { params, .. } => {
            for expr in params {
                let v = expr.eval(values)?;
                *expr = Expr::constant(v)?;
            }
            Ok(())
        }
        Op::If { then, .. } => bind_op(then, values),
        _ => Ok(()),
    }
}

fn op_is_bound(op: &Op) -> bool {
    match op {
        Op::Gate { params, .. } => params.iter().all(Expr::is_const),
        Op::If { then, .. } => op_is_bound(then),
        _ => true,
    }
}

fn contains_measure(op: &Op) -> bool {
    match op {
        Op::Measure { .. } => true,
        Op::If { then, .. } => contains_measure(then),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(v: f64) -> Expr {
        Expr::constant(v).unwrap()
    }

    #[test]
    fn gate_metadata_is_consistent() {
        for gate in [
            Gate::Id,
            Gate::X,
            Gate::Y,
            Gate::Z,
            Gate::H,
            Gate::S,
            Gate::Sdg,
            Gate::T,
            Gate::Tdg,
            Gate::Rx,
            Gate::Ry,
            Gate::Rz,
            Gate::Cx,
            Gate::Cz,
            Gate::Swap,
            Gate::Cp,
        ] {
            assert_eq!(Gate::parse(gate.name()), Some(gate));
        }
        assert!(Gate::H.is_clifford());
        assert!(!Gate::T.is_clifford());
        assert!(!Gate::Rx.is_clifford());
        assert!(!Gate::Cp.is_clifford());
    }

    #[test]
    fn invalid_operands_are_rejected() {
        let mut c = Circuit::new(2, 2);
        assert!(c.add_gate(Gate::Cx, &[0, 0]).is_err());
        assert!(c.add_gate(Gate::Cx, &[0]).is_err());
        assert!(c.add_gate(Gate::H, &[2]).is_err());
        assert!(c.measure(0, 2).is_err());
        assert!(c.reset(2).is_err());
        assert!(c.add_rotation(Gate::H, 0, r(1.0)).is_err());
        assert!(c.add_rotation(Gate::Rx, 0, r(1.0)).is_ok());
    }

    #[test]
    fn asymmetric_bit_order_fixture_builds() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::X, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure(0, 0).unwrap();
        c.measure(1, 1).unwrap();
        c.validate(&Limits::default()).unwrap();
        assert!(c.is_fully_bound());
    }

    #[test]
    fn binding_rules() {
        let mut c = Circuit::new(1, 1);
        c.declare_parameter("theta").unwrap();
        c.add_rotation(Gate::Rx, 0, Expr::param("theta").unwrap())
            .unwrap();
        let empty = BTreeMap::new();
        assert!(c.bind(&empty).is_err());
        let mut good = BTreeMap::new();
        good.insert("theta".to_string(), std::f64::consts::PI);
        let bound = c.bind(&good).unwrap();
        assert!(bound.parameters.is_empty());
        assert!(bound.is_fully_bound());
        let mut extra = BTreeMap::new();
        extra.insert("other".to_string(), 1.0);
        assert!(c.bind(&extra).is_err());
    }

    #[test]
    fn defaults_are_used_when_binding() {
        let mut c = Circuit::new(1, 1);
        c.declare_parameter("theta").unwrap();
        c.parameters.get_mut("theta").unwrap().default = Some(0.25);
        c.add_rotation(Gate::Ry, 0, Expr::param("theta").unwrap())
            .unwrap();
        let bound = c.bind(&BTreeMap::new()).unwrap();
        match &bound.instructions[0].op {
            Op::Gate { params, .. } => assert_eq!(params[0].as_const(), Some(0.25)),
            _ => panic!("expected gate"),
        }
    }

    #[test]
    fn measure_all_requires_clbits() {
        let mut c = Circuit::new(2, 1);
        assert!(c.measure_all().is_err());
        let mut c = Circuit::new(2, 2);
        c.measure_all().unwrap();
        assert_eq!(c.instructions.len(), 2);
    }

    #[test]
    fn unknown_version_and_limits_rejected() {
        let mut c = Circuit::new(1, 0);
        c.version = 99;
        assert!(c.validate(&Limits::default()).is_err());
        let c = Circuit::new(1000, 0);
        assert!(c.validate(&Limits::default()).is_err());
    }

    #[test]
    fn conditional_validation() {
        let mut c = Circuit::new(1, 1);
        let op = Op::conditional(0, true, Op::gate(Gate::X, &[0], vec![]));
        c.push_op(op).unwrap();
        c.validate(&Limits::default()).unwrap();
        let mut bad = Circuit::new(1, 1);
        let op = Op::conditional(0, true, Op::barrier(&[0]));
        assert!(bad.push_op(op).is_err());
    }

    #[test]
    fn empty_circuit_policy() {
        let c = Circuit::new(0, 0);
        c.validate(&Limits::default()).unwrap();
        assert!(c.instructions.is_empty());
    }
}
