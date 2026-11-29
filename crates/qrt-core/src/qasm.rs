//! Supported OpenQASM 3.0 subset: lexer, bounded recursive-descent parser,
//! semantic lowering into the typed IR, and canonical exporter.
//!
//! Explicitly unsupported constructs fail with a source diagnostic instead of
//! being approximated: custom gate definitions, loops, dynamic indices, file
//! includes other than `stdgates.inc`, and full-expression declarations.

use std::collections::{BTreeMap, BTreeSet};

use crate::circuit::{Circuit, Gate, Instruction, Op, ParameterDef, IR_VERSION};
use crate::error::{Result, RuntimeError, Span};
use crate::expr::{Expr, FnKind};
use crate::limits::Limits;
use crate::util::{format_float, parse_float};

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Ident(String),
    Number(f64),
    Str(String),
    Punct(char),
    Arrow,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    span: Span,
}

fn lex(source: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = source.char_indices().peekable();
    let mut line = 1usize;
    let mut column = 1usize;

    while let Some((offset, c)) = chars.next() {
        let span = Span::new(line, column, offset);
        if c == '\n' {
            line += 1;
            column = 1;
            continue;
        }
        if c.is_whitespace() {
            column += 1;
            continue;
        }
        if c == '/' {
            if let Some((_, '/')) = chars.peek() {
                chars.next();
                column += 2;
                while let Some((_, ch)) = chars.peek() {
                    if *ch == '\n' {
                        break;
                    }
                    chars.next();
                    column += 1;
                }
                continue;
            }
            if let Some((_, '*')) = chars.peek() {
                chars.next();
                column += 2;
                let mut closed = false;
                while let Some((_, ch)) = chars.next() {
                    if ch == '\n' {
                        line += 1;
                        column = 1;
                    } else {
                        column += 1;
                    }
                    if ch == '*' {
                        if let Some((_, '/')) = chars.peek() {
                            chars.next();
                            column += 1;
                            closed = true;
                            break;
                        }
                    }
                }
                if !closed {
                    return Err(RuntimeError::invalid("unterminated block comment").with_span(span));
                }
                continue;
            }
            tokens.push(Token {
                kind: TokKind::Punct('/'),
                span,
            });
            column += 1;
            continue;
        }
        if c == '-' {
            if let Some((_, '>')) = chars.peek() {
                chars.next();
                column += 2;
                tokens.push(Token {
                    kind: TokKind::Arrow,
                    span,
                });
                continue;
            }
            tokens.push(Token {
                kind: TokKind::Punct('-'),
                span,
            });
            column += 1;
            continue;
        }
        if c.is_ascii_digit()
            || (c == '.' && matches!(chars.peek(), Some((_, d)) if d.is_ascii_digit()))
        {
            let mut text = String::new();
            text.push(c);
            column += 1;
            let mut last_was_exp = false;
            while let Some((_, ch)) = chars.peek().copied() {
                if ch.is_ascii_digit() || ch == '.' {
                    text.push(ch);
                    chars.next();
                    column += 1;
                    last_was_exp = false;
                } else if (ch == 'e' || ch == 'E') && !last_was_exp {
                    text.push(ch);
                    chars.next();
                    column += 1;
                    last_was_exp = true;
                    if let Some((_, sign)) = chars.peek().copied() {
                        if sign == '+' || sign == '-' {
                            text.push(sign);
                            chars.next();
                            column += 1;
                        }
                    }
                } else {
                    break;
                }
            }
            let value = parse_float(&text).ok_or_else(|| {
                RuntimeError::invalid(format!("invalid numeric literal '{text}'")).with_span(span)
            })?;
            tokens.push(Token {
                kind: TokKind::Number(value),
                span,
            });
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut text = String::new();
            text.push(c);
            column += 1;
            while let Some((_, ch)) = chars.peek().copied() {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    text.push(ch);
                    chars.next();
                    column += 1;
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokKind::Ident(text),
                span,
            });
            continue;
        }
        if c == '"' {
            let mut text = String::new();
            column += 1;
            let mut closed = false;
            while let Some((_, ch)) = chars.next() {
                column += 1;
                if ch == '"' {
                    closed = true;
                    break;
                }
                if ch == '\n' {
                    return Err(RuntimeError::invalid("newline in string literal").with_span(span));
                }
                if ch == '\\' {
                    let Some((_, escape)) = chars.next() else {
                        break;
                    };
                    column += 1;
                    match escape {
                        '"' => text.push('"'),
                        '\\' => text.push('\\'),
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        other => {
                            return Err(RuntimeError::invalid(format!(
                                "unsupported string escape '\\{other}'"
                            ))
                            .with_span(span))
                        }
                    }
                } else {
                    text.push(ch);
                }
            }
            if !closed {
                return Err(RuntimeError::invalid("unterminated string literal").with_span(span));
            }
            tokens.push(Token {
                kind: TokKind::Str(text),
                span,
            });
            continue;
        }
        if "[](){},;=+*/^<>!:{}".contains(c) {
            tokens.push(Token {
                kind: TokKind::Punct(c),
                span,
            });
            column += 1;
            continue;
        }
        return Err(RuntimeError::invalid(format!("unexpected character '{c}'")).with_span(span));
    }
    tokens.push(Token {
        kind: TokKind::Eof,
        span: Span::new(line, column, source.len()),
    });
    Ok(tokens)
}

#[derive(Debug, Clone)]
struct Operand {
    register: String,
    index: Option<usize>,
    span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegKind {
    Qubit,
    Clbit,
}

struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    limits: &'a Limits,
    qubit_regs: BTreeMap<String, (usize, usize)>,
    clbit_regs: BTreeMap<String, (usize, usize)>,
    parameters: BTreeMap<String, ParameterDef>,
    instructions: Vec<Instruction>,
    qubits: usize,
    clbits: usize,
    expr_depth: usize,
}

/// Parse the supported OpenQASM 3.0 subset with default resource limits.
pub fn parse_qasm(source: &str) -> Result<Circuit> {
    parse_qasm_with_limits(source, &Limits::default())
}

pub fn parse_qasm_with_limits(source: &str, limits: &Limits) -> Result<Circuit> {
    if source.len() > limits.max_source_bytes {
        return Err(RuntimeError::budget(format!(
            "QASM source is {} bytes; limit is {}",
            source.len(),
            limits.max_source_bytes
        )));
    }
    let tokens = lex(source)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        limits,
        qubit_regs: BTreeMap::new(),
        clbit_regs: BTreeMap::new(),
        parameters: BTreeMap::new(),
        instructions: Vec::new(),
        qubits: 0,
        clbits: 0,
        expr_depth: 0,
    };
    parser.parse_program()
}

/// Export a circuit in the supported QASM subset. Parameter declarations are
/// emitted as `input float name;` (with a documented default extension when a
/// default exists). The output re-parses to a semantically equivalent circuit.
pub fn export_qasm(circuit: &Circuit) -> Result<String> {
    circuit.validate(&Limits::default())?;
    let mut out = String::new();
    out.push_str("OPENQASM 3.0;\n");
    out.push_str("include \"stdgates.inc\";\n");
    for (name, def) in &circuit.parameters {
        match def.default {
            Some(v) => out.push_str(&format!("input float {name} = {};\n", format_float(v))),
            None => out.push_str(&format!("input float {name};\n")),
        }
    }
    if circuit.qubits > 0 {
        out.push_str(&format!("qubit[{}] q;\n", circuit.qubits));
    }
    if circuit.clbits > 0 {
        out.push_str(&format!("bit[{}] c;\n", circuit.clbits));
    }
    for instruction in &circuit.instructions {
        out.push_str(&render_op(&instruction.op));
        out.push('\n');
    }
    Ok(out)
}

fn render_op(op: &Op) -> String {
    match op {
        Op::Gate {
            gate,
            targets,
            params,
        } => {
            let mut s = String::from(gate.name());
            if !params.is_empty() {
                s.push('(');
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    s.push_str(&p.to_string());
                }
                s.push(')');
            }
            s.push(' ');
            s.push_str(&render_qubits(targets));
            format!("{s};")
        }
        Op::Measure { qubit, clbit } => format!("c[{clbit}] = measure q[{qubit}];"),
        Op::Reset { qubit } => format!("reset q[{qubit}];"),
        Op::Barrier { qubits } => format!("barrier {};", render_qubits(qubits)),
        Op::If { clbit, value, then } => {
            format!(
                "if (c[{clbit}] == {}) {}",
                u8::from(*value),
                render_op(then)
            )
        }
    }
}

fn render_qubits(qubits: &[usize]) -> String {
    let mut s = String::new();
    for (i, q) in qubits.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&format!("q[{q}]"));
    }
    s
}

impl Parser<'_> {
    fn parse_program(&mut self) -> Result<Circuit> {
        let start = self.peek().span;
        let version_ident = self.expect_ident()?;
        if version_ident != "OPENQASM" {
            return Err(
                RuntimeError::invalid("program must start with 'OPENQASM 3.0;'").with_span(start),
            );
        }
        let version_tok = self.bump();
        match version_tok.kind {
            TokKind::Number(v) => {
                if v != 3.0 {
                    return Err(RuntimeError::unsupported(format!(
                        "OpenQASM version {v} is not supported; only 3.0 is supported"
                    ))
                    .with_span(version_tok.span));
                }
            }
            _ => {
                return Err(RuntimeError::invalid("expected OpenQASM version 3.0")
                    .with_span(version_tok.span))
            }
        }
        self.expect_punct(';')?;

        while !matches!(self.peek().kind, TokKind::Eof) {
            self.parse_top_level()?;
        }

        let circuit = Circuit {
            version: IR_VERSION,
            name: None,
            qubits: self.qubits,
            clbits: self.clbits,
            parameters: self.parameters.clone(),
            instructions: self.instructions.clone(),
        };
        circuit.validate(self.limits)?;
        Ok(circuit)
    }

    fn parse_top_level(&mut self) -> Result<()> {
        let token = self.peek().clone();
        let TokKind::Ident(name) = token.kind.clone() else {
            return Err(
                RuntimeError::invalid("expected a declaration or statement").with_span(token.span)
            );
        };
        match name.as_str() {
            "include" => {
                self.bump();
                let path = self.parse_string()?;
                if path != "stdgates.inc" {
                    return Err(RuntimeError::unsupported(format!(
                        "include '{path}' is not supported; only 'stdgates.inc' may be included"
                    ))
                    .with_span(token.span));
                }
                self.expect_punct(';')
            }
            "input" => self.parse_input(),
            "qubit" => self.parse_declaration(RegKind::Qubit),
            "bit" => self.parse_declaration(RegKind::Clbit),
            "gate" | "def" | "for" | "while" | "switch" | "box" | "let" | "const" | "extern"
            | "pragma" | "cal" | "output" => Err(RuntimeError::unsupported(format!(
                "{name} declarations are outside the supported QASM subset"
            ))
            .with_span(token.span)),
            "reset" => self.parse_reset(None),
            "measure" => self.parse_measure_statement(),
            "barrier" => self.parse_barrier(None),
            "if" => self.parse_if(),
            _ => {
                if Gate::parse(&name).is_some() {
                    self.parse_gate_statement()
                } else if self.clbit_regs.contains_key(&name) {
                    self.parse_measure_assignment()
                } else {
                    Err(RuntimeError::invalid(format!("unknown statement '{name}'"))
                        .with_span(token.span))
                }
            }
        }
    }

    fn parse_input(&mut self) -> Result<()> {
        let start = self.bump().span;
        let ty = self.expect_ident()?;
        if !matches!(ty.as_str(), "float" | "angle") {
            return Err(RuntimeError::unsupported(format!(
                "input type '{ty}' is not supported; use float or angle"
            ))
            .with_span(start));
        }
        let name = self.expect_ident()?;
        if !is_identifier(&name) {
            return Err(
                RuntimeError::invalid(format!("invalid parameter name '{name}'")).with_span(start),
            );
        }
        if self.parameters.contains_key(&name)
            || self.qubit_regs.contains_key(&name)
            || self.clbit_regs.contains_key(&name)
        {
            return Err(
                RuntimeError::invalid(format!("identifier '{name}' is already declared"))
                    .with_span(start),
            );
        }
        if self.parameters.len() >= 1024 {
            return Err(RuntimeError::invalid("too many parameters").with_span(start));
        }
        let default = if self.peek_is_punct('=') {
            self.bump();
            let expr = self.parse_expr(0)?;
            Some(
                expr.eval(&BTreeMap::new())
                    .map_err(|e| e.with_span(start))?,
            )
        } else {
            None
        };
        self.expect_punct(';')?;
        self.parameters.insert(name, ParameterDef { default });
        Ok(())
    }

    fn parse_declaration(&mut self, kind: RegKind) -> Result<()> {
        let start = self.bump().span;
        let width = if self.peek_is_punct('[') {
            self.bump();
            let width = match self.bump().kind {
                TokKind::Number(v) if v >= 1.0 && v.fract() == 0.0 && v <= usize::MAX as f64 => {
                    v as usize
                }
                _ => {
                    return Err(RuntimeError::invalid(
                        "register width must be a positive integer literal",
                    )
                    .with_span(start))
                }
            };
            self.expect_punct(']')?;
            width
        } else {
            1
        };
        let name = self.expect_ident()?;
        if !is_identifier(&name) {
            return Err(
                RuntimeError::invalid(format!("invalid register name '{name}'")).with_span(start),
            );
        }
        if self.qubit_regs.contains_key(&name)
            || self.clbit_regs.contains_key(&name)
            || self.parameters.contains_key(&name)
        {
            return Err(
                RuntimeError::invalid(format!("identifier '{name}' is already declared"))
                    .with_span(start),
            );
        }
        match kind {
            RegKind::Qubit => {
                let new_total = self
                    .qubits
                    .checked_add(width)
                    .ok_or_else(|| RuntimeError::budget("qubit count overflow").with_span(start))?;
                if new_total > self.limits.max_qubits {
                    return Err(RuntimeError::budget(format!(
                        "{} qubits exceed the limit of {}",
                        new_total, self.limits.max_qubits
                    ))
                    .with_span(start));
                }
                self.qubit_regs.insert(name, (self.qubits, width));
                self.qubits = new_total;
            }
            RegKind::Clbit => {
                let new_total = self
                    .clbits
                    .checked_add(width)
                    .ok_or_else(|| RuntimeError::budget("clbit count overflow").with_span(start))?;
                if new_total > self.limits.max_clbits {
                    return Err(RuntimeError::budget(format!(
                        "{} classical bits exceed the limit of {}",
                        new_total, self.limits.max_clbits
                    ))
                    .with_span(start));
                }
                self.clbit_regs.insert(name, (self.clbits, width));
                self.clbits = new_total;
            }
        }
        self.expect_punct(';')
    }

    fn parse_gate_statement(&mut self) -> Result<()> {
        let start = self.peek().span;
        let name = self.expect_ident()?;
        let gate = Gate::parse(&name).ok_or_else(|| {
            RuntimeError::unsupported(format!("gate '{name}' is not supported")).with_span(start)
        })?;
        let params = if self.peek_is_punct('(') {
            self.bump();
            let mut params = Vec::new();
            if !self.peek_is_punct(')') {
                loop {
                    params.push(self.parse_expr(0)?);
                    if self.peek_is_punct(',') {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
            self.expect_punct(')')?;
            params
        } else {
            Vec::new()
        };
        if params.len() != gate.num_params() {
            return Err(RuntimeError::invalid(format!(
                "gate {} expects {} parameter(s), found {}",
                gate.name(),
                gate.num_params(),
                params.len()
            ))
            .with_span(start));
        }
        let operands = self.parse_operand_list(RegKind::Qubit)?;
        self.expect_punct(';')?;
        self.emit_gate(gate, params, operands, start)
    }

    fn emit_gate(
        &mut self,
        gate: Gate,
        params: Vec<Expr>,
        operands: Vec<Operand>,
        span: Span,
    ) -> Result<()> {
        match gate.arity() {
            1 => {
                if operands.len() != 1 {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects exactly one qubit operand",
                        gate.name()
                    ))
                    .with_span(span));
                }
                for q in self.expand_operand(&operands[0], RegKind::Qubit)? {
                    self.push_inst(Op::gate(gate, &[q], params.clone()), span)?;
                }
            }
            2 => {
                if operands.len() != 2 {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects exactly two qubit operands",
                        gate.name()
                    ))
                    .with_span(span));
                }
                match (&operands[0].index, &operands[1].index) {
                    (Some(_), Some(_)) => {
                        let a = self.expand_operand(&operands[0], RegKind::Qubit)?[0];
                        let b = self.expand_operand(&operands[1], RegKind::Qubit)?[0];
                        self.push_inst(Op::gate(gate, &[a, b], params), span)?;
                    }
                    (None, None) => {
                        let a = self.expand_operand(&operands[0], RegKind::Qubit)?;
                        let b = self.expand_operand(&operands[1], RegKind::Qubit)?;
                        if a.len() != b.len() {
                            return Err(RuntimeError::invalid(
                                "two-qubit register broadcast requires equal widths",
                            )
                            .with_span(span));
                        }
                        for (x, y) in a.into_iter().zip(b) {
                            self.push_inst(Op::gate(gate, &[x, y], params.clone()), span)?;
                        }
                    }
                    _ => {
                        return Err(RuntimeError::unsupported(
                            "mixed scalar/register operands for two-qubit gates are not supported",
                        )
                        .with_span(span))
                    }
                }
            }
            _ => unreachable!("gate arity is at most 2"),
        }
        Ok(())
    }

    fn parse_measure_statement(&mut self) -> Result<()> {
        let start = self.bump().span;
        let qubit = self.parse_operand(RegKind::Qubit)?;
        if !self.peek_is_arrow() {
            return Err(RuntimeError::invalid(
                "measurement requires an explicit '->' classical destination",
            )
            .with_span(start));
        }
        self.bump();
        let clbit = self.parse_operand(RegKind::Clbit)?;
        self.expect_punct(';')?;
        let qubits = self.expand_operand(&qubit, RegKind::Qubit)?;
        let clbits = self.expand_operand(&clbit, RegKind::Clbit)?;
        if qubits.len() != clbits.len() {
            return Err(RuntimeError::invalid(
                "measurement source and destination widths must match",
            )
            .with_span(start));
        }
        for (q, c) in qubits.into_iter().zip(clbits) {
            self.push_inst(Op::measure(q, c), start)?;
        }
        Ok(())
    }

    fn parse_measure_assignment(&mut self) -> Result<()> {
        let start = self.peek().span;
        let lhs = self.parse_operand(RegKind::Clbit)?;
        self.expect_punct('=')?;
        let measure = self.expect_ident()?;
        if measure != "measure" {
            return Err(RuntimeError::invalid("expected 'measure' after '='").with_span(start));
        }
        let rhs = self.parse_operand(RegKind::Qubit)?;
        self.expect_punct(';')?;
        let clbits = self.expand_operand(&lhs, RegKind::Clbit)?;
        let qubits = self.expand_operand(&rhs, RegKind::Qubit)?;
        if qubits.len() != clbits.len() {
            return Err(RuntimeError::invalid(
                "measurement source and destination widths must match",
            )
            .with_span(start));
        }
        for (q, c) in qubits.into_iter().zip(clbits) {
            self.push_inst(Op::measure(q, c), start)?;
        }
        Ok(())
    }

    fn parse_reset(&mut self, condition: Option<(usize, bool)>) -> Result<()> {
        let start = self.bump().span;
        let operand = self.parse_operand(RegKind::Qubit)?;
        self.expect_punct(';')?;
        for q in self.expand_operand(&operand, RegKind::Qubit)? {
            let op = Op::reset(q);
            let op = wrap_condition(condition, op);
            self.push_inst(op, start)?;
        }
        Ok(())
    }

    fn parse_barrier(&mut self, condition: Option<(usize, bool)>) -> Result<()> {
        let start = self.bump().span;
        if condition.is_some() {
            return Err(
                RuntimeError::unsupported("conditional barrier is not supported").with_span(start),
            );
        }
        let operands = self.parse_operand_list(RegKind::Qubit)?;
        self.expect_punct(';')?;
        let mut qubits = Vec::new();
        let mut seen = BTreeSet::new();
        for operand in &operands {
            for q in self.expand_operand(operand, RegKind::Qubit)? {
                if !seen.insert(q) {
                    return Err(
                        RuntimeError::invalid("barrier lists a qubit twice").with_span(start)
                    );
                }
                qubits.push(q);
            }
        }
        self.push_inst(Op::barrier(&qubits), start)
    }

    fn parse_if(&mut self) -> Result<()> {
        let start = self.bump().span;
        self.expect_punct('(')?;
        let operand = self.parse_operand(RegKind::Clbit)?;
        let clbits = self.expand_operand(&operand, RegKind::Clbit)?;
        if clbits.len() != 1 {
            return Err(RuntimeError::unsupported(
                "conditions may reference exactly one classical bit",
            )
            .with_span(start));
        }
        let negate = if self.peek_is_punct('=') {
            self.bump();
            self.expect_punct('=')?;
            false
        } else if self.peek_is_punct('!') {
            self.bump();
            self.expect_punct('=')?;
            true
        } else {
            return Err(
                RuntimeError::invalid("expected '==' or '!=' in condition").with_span(start)
            );
        };
        let value = match self.bump().kind {
            TokKind::Number(v) if v == 0.0 || v == 1.0 => (v == 1.0) ^ negate,
            _ => {
                return Err(
                    RuntimeError::invalid("condition value must be the integer 0 or 1")
                        .with_span(start),
                )
            }
        };
        self.expect_punct(')')?;
        let condition = Some((clbits[0], value));
        let inner = self.peek().clone();
        let TokKind::Ident(name) = inner.kind else {
            return Err(
                RuntimeError::invalid("expected a conditional statement").with_span(inner.span)
            );
        };
        match name.as_str() {
            "reset" => self.parse_reset(condition),
            "barrier" | "if" => Err(RuntimeError::unsupported(format!(
                "conditional {name} is not supported"
            ))
            .with_span(inner.span)),
            "measure" => {
                let span = self.bump().span;
                let qubit = self.parse_operand(RegKind::Qubit)?;
                if !self.peek_is_arrow() {
                    return Err(RuntimeError::invalid(
                        "measurement requires an explicit '->' destination",
                    )
                    .with_span(span));
                }
                self.bump();
                let clbit = self.parse_operand(RegKind::Clbit)?;
                self.expect_punct(';')?;
                let qs = self.expand_operand(&qubit, RegKind::Qubit)?;
                let cs = self.expand_operand(&clbit, RegKind::Clbit)?;
                if qs.len() != cs.len() {
                    return Err(RuntimeError::invalid(
                        "measurement source and destination widths must match",
                    )
                    .with_span(span));
                }
                for (q, c) in qs.into_iter().zip(cs) {
                    self.push_inst(wrap_condition(condition, Op::measure(q, c)), span)?;
                }
                Ok(())
            }
            _ => {
                if Gate::parse(&name).is_none() {
                    return Err(RuntimeError::invalid(format!(
                        "unknown conditional statement '{name}'"
                    ))
                    .with_span(inner.span));
                }
                let span = self.bump().span;
                let gate = Gate::parse(&name).expect("checked");
                let params = if self.peek_is_punct('(') {
                    self.bump();
                    let mut params = Vec::new();
                    if !self.peek_is_punct(')') {
                        loop {
                            params.push(self.parse_expr(0)?);
                            if self.peek_is_punct(',') {
                                self.bump();
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect_punct(')')?;
                    params
                } else {
                    Vec::new()
                };
                if params.len() != gate.num_params() {
                    return Err(RuntimeError::invalid(format!(
                        "gate {} expects {} parameter(s)",
                        gate.name(),
                        gate.num_params()
                    ))
                    .with_span(span));
                }
                let operands = self.parse_operand_list(RegKind::Qubit)?;
                self.expect_punct(';')?;
                if gate.arity() != operands.len() {
                    return Err(
                        RuntimeError::invalid("gate operand count mismatch").with_span(span)
                    );
                }
                match gate.arity() {
                    1 => {
                        for q in self.expand_operand(&operands[0], RegKind::Qubit)? {
                            self.push_inst(
                                wrap_condition(condition, Op::gate(gate, &[q], params.clone())),
                                span,
                            )?;
                        }
                    }
                    2 => {
                        let first = self.expand_operand(&operands[0], RegKind::Qubit)?;
                        let second = self.expand_operand(&operands[1], RegKind::Qubit)?;
                        if first.len() != second.len() {
                            return Err(RuntimeError::unsupported(
                                "mixed or unequal-width conditional two-qubit operands are not supported",
                            )
                            .with_span(span));
                        }
                        for (a, b) in first.into_iter().zip(second) {
                            self.push_inst(
                                wrap_condition(condition, Op::gate(gate, &[a, b], params.clone())),
                                span,
                            )?;
                        }
                    }
                    _ => unreachable!(),
                }
                Ok(())
            }
        }
    }

    fn parse_operand_list(&mut self, kind: RegKind) -> Result<Vec<Operand>> {
        let mut operands = Vec::new();
        loop {
            operands.push(self.parse_operand(kind)?);
            if self.peek_is_punct(',') {
                self.bump();
            } else {
                break;
            }
        }
        Ok(operands)
    }

    fn parse_operand(&mut self, kind: RegKind) -> Result<Operand> {
        let span = self.peek().span;
        let register = self.expect_ident()?;
        let index = if self.peek_is_punct('[') {
            self.bump();
            let index = match self.bump().kind {
                TokKind::Number(v) if v >= 0.0 && v.fract() == 0.0 && v <= usize::MAX as f64 => {
                    v as usize
                }
                _ => {
                    return Err(RuntimeError::invalid(
                        "qubit/clbit index must be a non-negative integer literal",
                    )
                    .with_span(span))
                }
            };
            self.expect_punct(']')?;
            Some(index)
        } else {
            None
        };
        let map = match kind {
            RegKind::Qubit => &self.qubit_regs,
            RegKind::Clbit => &self.clbit_regs,
        };
        if !map.contains_key(&register) {
            let label = match kind {
                RegKind::Qubit => "qubit",
                RegKind::Clbit => "classical-bit",
            };
            return Err(
                RuntimeError::invalid(format!("unknown {label} register '{register}'"))
                    .with_span(span),
            );
        }
        Ok(Operand {
            register,
            index,
            span,
        })
    }

    fn expand_operand(&self, operand: &Operand, kind: RegKind) -> Result<Vec<usize>> {
        let (offset, width) = match kind {
            RegKind::Qubit => self.qubit_regs[&operand.register],
            RegKind::Clbit => self.clbit_regs[&operand.register],
        };
        match operand.index {
            Some(index) => {
                if index >= width {
                    return Err(RuntimeError::invalid(format!(
                        "index {index} out of range for register '{}' of width {width}",
                        operand.register
                    ))
                    .with_span(operand.span));
                }
                Ok(vec![offset + index])
            }
            None => Ok((offset..offset + width).collect()),
        }
    }

    fn parse_expr(&mut self, min_prec: u8) -> Result<Expr> {
        self.expr_depth += 1;
        if self.expr_depth > self.limits.max_expr_depth + 8 {
            return Err(RuntimeError::invalid("expression nesting is too deep"));
        }
        let result = self.parse_expr_inner(min_prec);
        self.expr_depth -= 1;
        result
    }

    fn parse_expr_inner(&mut self, min_prec: u8) -> Result<Expr> {
        let mut lhs = self.parse_primary()?;
        loop {
            let (prec, right_assoc, op) = match &self.peek().kind {
                TokKind::Punct('+') => (10u8, false, '+'),
                TokKind::Punct('-') => (10, false, '-'),
                TokKind::Punct('*') => (20, false, '*'),
                TokKind::Punct('/') => (20, false, '/'),
                TokKind::Punct('^') => (40, true, '^'),
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.bump();
            let next_min = if right_assoc { prec } else { prec + 1 };
            let rhs = self.parse_expr(next_min)?;
            lhs = match op {
                '+' => lhs.add(rhs)?,
                '-' => lhs.sub(rhs)?,
                '*' => lhs.mul(rhs)?,
                '/' => lhs.div(rhs)?,
                '^' => lhs.pow(rhs)?,
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let token = self.bump();
        match token.kind {
            TokKind::Number(v) => Expr::constant(v).map_err(|e| e.with_span(token.span)),
            TokKind::Punct('(') => {
                let expr = self.parse_expr(0)?;
                self.expect_punct(')')?;
                Ok(expr)
            }
            TokKind::Punct('-') => {
                let expr = self.parse_expr(90)?;
                expr.neg().map_err(|e| e.with_span(token.span))
            }
            TokKind::Punct('+') => self.parse_expr(90),
            TokKind::Ident(name) => {
                if name == "pi" {
                    return Expr::constant(std::f64::consts::PI)
                        .map_err(|e| e.with_span(token.span));
                }
                if let Some(func) = FnKind::parse(&name) {
                    self.expect_punct('(')?;
                    let arg = self.parse_expr(0)?;
                    self.expect_punct(')')?;
                    return Expr::func(func, arg).map_err(|e| e.with_span(token.span));
                }
                if self.parameters.contains_key(&name) {
                    return Expr::param(name).map_err(|e| e.with_span(token.span));
                }
                Err(
                    RuntimeError::invalid(format!("unknown identifier '{name}' in expression"))
                        .with_span(token.span),
                )
            }
            _ => Err(RuntimeError::invalid("expected an expression").with_span(token.span)),
        }
    }

    fn push_inst(&mut self, op: Op, span: Span) -> Result<()> {
        if self.instructions.len() >= self.limits.max_instructions {
            return Err(RuntimeError::budget(format!(
                "instruction count exceeds limit {}",
                self.limits.max_instructions
            ))
            .with_span(span));
        }
        self.instructions.push(Instruction {
            op,
            span: Some(span),
        });
        Ok(())
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("lexer always emits EOF"))
    }

    fn bump(&mut self) -> Token {
        let token = self.peek().clone();
        if !matches!(token.kind, TokKind::Eof) {
            self.pos += 1;
        }
        token
    }

    fn peek_is_punct(&self, c: char) -> bool {
        matches!(self.peek().kind, TokKind::Punct(x) if x == c)
    }

    fn peek_is_arrow(&self) -> bool {
        matches!(self.peek().kind, TokKind::Arrow)
    }

    fn expect_punct(&mut self, c: char) -> Result<()> {
        let token = self.bump();
        match token.kind {
            TokKind::Punct(x) if x == c => Ok(()),
            _ => Err(RuntimeError::invalid(format!("expected '{c}'")).with_span(token.span)),
        }
    }

    fn expect_ident(&mut self) -> Result<String> {
        let token = self.bump();
        match token.kind {
            TokKind::Ident(s) => Ok(s),
            _ => Err(RuntimeError::invalid("expected an identifier").with_span(token.span)),
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        let token = self.bump();
        match token.kind {
            TokKind::Str(s) => Ok(s),
            _ => Err(RuntimeError::invalid("expected a string literal").with_span(token.span)),
        }
    }
}

fn wrap_condition(condition: Option<(usize, bool)>, op: Op) -> Op {
    match condition {
        Some((clbit, value)) => Op::conditional(clbit, value, op),
        None => op,
    }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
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
            | "def"
            | "for"
            | "while"
            | "switch"
            | "box"
            | "let"
            | "const"
            | "extern"
            | "pragma"
            | "cal"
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
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::hash_circuit;

    const BELL: &str = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
cx q[0], q[1];
c = measure q;
"#;

    #[test]
    fn parses_bell_and_measure_assignment() {
        let c = parse_qasm(BELL).unwrap();
        assert_eq!(c.qubits, 2);
        assert_eq!(c.clbits, 2);
        assert_eq!(c.instructions.len(), 4);
        assert!(matches!(
            c.instructions[2].op,
            Op::Measure { qubit: 0, clbit: 0 }
        ));
        assert!(matches!(
            c.instructions[3].op,
            Op::Measure { qubit: 1, clbit: 1 }
        ));
        assert!(c.has_measurements());
        assert_eq!(c.instructions[0].span.unwrap().line, 5);
    }

    #[test]
    fn export_roundtrip_preserves_hash() {
        let c = parse_qasm(BELL).unwrap();
        let text = export_qasm(&c).unwrap();
        let c2 = parse_qasm(&text).unwrap();
        assert_eq!(hash_circuit(&c), hash_circuit(&c2));
    }

    #[test]
    fn rotation_expressions_and_unitaries() {
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
input float theta;
input angle phi = pi / 4;
qubit[2] q;
rx(pi/2) q[0];
ry(theta) q[1];
cz q[0], q[1];
rz(phi + 0.25) q[0];
"#;
        let c = parse_qasm(src).unwrap();
        assert_eq!(c.parameters.len(), 2);
        assert!(c.parameters["phi"].default.is_some());
        let text = export_qasm(&c).unwrap();
        let c2 = parse_qasm(&text).unwrap();
        assert_eq!(hash_circuit(&c), hash_circuit(&c2));
    }

    #[test]
    fn broadcasting_rules() {
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q;
cx q, q;
barrier q;
reset q;
c = measure q;
"#;
        assert!(parse_qasm(src).is_err(), "cx q, q pairs q with itself");
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
qubit[2] r;
bit[2] c;
h q;
cx q, r;
barrier q, r;
reset q;
c = measure q;
"#;
        let c = parse_qasm(src).unwrap();
        assert_eq!(
            c.instructions
                .iter()
                .filter(|i| matches!(i.op, Op::Gate { .. }))
                .count(),
            4
        );
        assert_eq!(
            c.instructions
                .iter()
                .filter(|i| matches!(i.op, Op::Barrier { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn conditionals_and_mid_circuit_measure() {
        let src = r#"OPENQASM 3.0;
include "stdgates.inc";
qubit[2] q;
bit[2] c;
h q[0];
c[0] = measure q[0];
if (c[0] == 1) x q[1];
if (c[1] != 1) z q[0];
reset q[1];
"#;
        let c = parse_qasm(src).unwrap();
        assert_eq!(
            c.instructions
                .iter()
                .filter(|i| matches!(i.op, Op::If { .. }))
                .count(),
            2
        );
        let text = export_qasm(&c).unwrap();
        let c2 = parse_qasm(&text).unwrap();
        assert_eq!(hash_circuit(&c), hash_circuit(&c2));
    }

    #[test]
    fn unsupported_constructs_fail_with_spans() {
        let src = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nfor i in [0:1] { x q[0]; }\n";
        let err = parse_qasm(src).unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::Unsupported);
        assert_eq!(err.span.unwrap().line, 3);
        let src = "OPENQASM 3.0;\ninclude \"/etc/passwd\";\n";
        let err = parse_qasm(src).unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::Unsupported);
        let src = "OPENQASM 3.0;\ngate foo a { x a; }\n";
        assert!(parse_qasm(src).is_err());
        let src = "OPENQASM 3.1;\n";
        assert!(parse_qasm(src).is_err());
    }

    #[test]
    fn malformed_input_is_rejected_not_panicked() {
        for src in [
            "",
            "OPENQASM 3.0; qubit[2] q",
            "OPENQASM 3.0; qubit q; h q[2];",
            "OPENQASM 3.0; qubit q; rx q[0];",
            "OPENQASM 3.0; qubit q; h(1) q[0];",
            "OPENQASM 3.0; qubit q; measure q;",
            "OPENQASM 3.0; qubit q; bit c; measure q -> c[1];",
            "OPENQASM 3.0; qubit q; c = measure q;",
            "OPENQASM 3.0; qubit q; bit c; c[0] = x q[0];",
            "/* unterminated",
        ] {
            assert!(parse_qasm(src).is_err(), "source should fail: {src:?}");
        }
    }

    #[test]
    fn limits_are_enforced_before_parse() {
        let limits = Limits {
            max_source_bytes: 16,
            ..Limits::default()
        };
        assert!(parse_qasm_with_limits(BELL, &limits).is_err());
        let limits = Limits::small_for_tests();
        let src = "OPENQASM 3.0; qubit[9] q;";
        assert!(parse_qasm_with_limits(src, &limits).is_err());
    }

    #[test]
    fn empty_quantum_program_is_allowed_but_meaningless_execution_is_rejected_elsewhere() {
        let c = parse_qasm("OPENQASM 3.0;\n").unwrap();
        assert_eq!(c.qubits, 0);
        assert_eq!(c.instructions.len(), 0);
    }

    #[test]
    fn no_dynamic_indices() {
        let src = "OPENQASM 3.0; qubit[2] q; int i; h q[i];";
        assert!(parse_qasm(src).is_err());
    }
}
