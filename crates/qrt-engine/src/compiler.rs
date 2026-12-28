//! Verified semantic-preserving compiler passes and line-topology lowering.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use qrt_core::{Circuit, Expr, Gate, Instruction, Limits, Op, Result, RuntimeError};

pub const COMPILER_VERSION: &str = "qrt-compiler-0.1.0";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compiled {
    pub circuit: Circuit,
    pub steps: Vec<String>,
}

/// Apply conservative peephole optimizations. No pass commutes gates across
/// measurement, reset, barrier, or classical control, and no transformation
/// discards per-branch phase.
pub fn optimize(circuit: &Circuit, limits: &Limits) -> Result<Compiled> {
    optimize_impl(circuit, limits, true, true, None)
}

#[derive(Debug, Serialize)]
pub struct OptimizationReport {
    pub before: crate::analyze::Analysis,
    pub after: crate::analyze::Analysis,
    pub profile: String,
    pub steps: Vec<String>,
    pub logical_to_physical: Vec<usize>,
    pub output_sources: Vec<Vec<usize>>,
    pub removed: Vec<usize>,
}
/// Index-preserving peephole report. Target routing remains a separate pass.
pub fn optimize_report(
    c: &Circuit,
    limits: &Limits,
    profile: &str,
    custom: Option<(bool, bool)>,
) -> Result<(Circuit, OptimizationReport)> {
    let before = crate::analyze::analyze(c, limits)?;
    let mut sources = Vec::new();
    let compiled = match profile {
        "disabled" => {
            sources = (0..c.instructions.len()).map(|i| vec![i]).collect();
            Compiled {
                circuit: c.clone(),
                steps: Vec::new(),
            }
        }
        "basic" | "standard" | "adaptive" | "advanced" | "custom" => {
            let (cancel, merge) = if profile == "custom" {
                custom.ok_or_else(|| {
                    RuntimeError::invalid("specify cancellation and rotation merging")
                })?
            } else {
                (true, profile != "basic")
            };
            let mut result = optimize_impl(c, limits, cancel, merge, Some(&mut sources))?;
            if profile == "advanced" {
                let mut again = Vec::new();
                let second = optimize_impl(&result.circuit, limits, true, true, Some(&mut again))?;
                sources = again
                    .iter()
                    .map(|v| v.iter().flat_map(|&i| sources[i].iter().copied()).collect())
                    .collect();
                result.steps.extend(second.steps);
                result.circuit = second.circuit;
            }
            result
        }
        _ => return Err(RuntimeError::invalid("unknown compiler profile")),
    };
    let mut used = vec![false; c.instructions.len()];
    for &id in sources.iter().flatten() {
        used[id] = true
    }
    let removed = (0..used.len()).filter(|&i| !used[i]).collect();
    let after = crate::analyze::analyze(&compiled.circuit, limits)?;
    Ok((
        compiled.circuit,
        OptimizationReport {
            before,
            after,
            profile: profile.into(),
            steps: compiled.steps,
            logical_to_physical: (0..c.qubits).collect(),
            output_sources: sources,
            removed,
        },
    ))
}
fn optimize_impl(
    circuit: &Circuit,
    limits: &Limits,
    cancel: bool,
    merge: bool,
    mut sources: Option<&mut Vec<Vec<usize>>>,
) -> Result<Compiled> {
    circuit.validate(limits)?;
    let mut out: Vec<Instruction> = Vec::with_capacity(circuit.instructions.len());
    let mut steps = Vec::new();
    let mut removed_noops = 0usize;
    let mut cancelled_pairs = 0usize;
    let mut fused_pairs = 0usize;
    let mut removed_conditionals = 0usize;

    for (index, instruction) in circuit.instructions.iter().enumerate() {
        if is_noop_op(&instruction.op) {
            removed_noops += 1;
            continue;
        }
        if let Op::If { then, .. } = &instruction.op {
            if is_noop_op(then) {
                removed_conditionals += 1;
                continue;
            }
        }
        if let Some(previous) = out.last() {
            if let Some(fused) = if merge {
                fuse_pair(&previous.op, &instruction.op)?
            } else {
                None
            } {
                if let Some(ref mut ids) = sources {
                    if is_noop_op(&fused) {
                        ids.pop();
                    } else if let Some(v) = ids.last_mut() {
                        v.push(index);
                    }
                }
                out.pop();
                fused_pairs += 1;
                if is_noop_op(&fused) {
                    removed_noops += 1;
                } else {
                    out.push(Instruction {
                        op: fused,
                        span: instruction.span,
                    });
                }
                continue;
            }
            if cancel && are_inverses(&previous.op, &instruction.op) {
                if let Some(ref mut ids) = sources {
                    ids.pop();
                }
                out.pop();
                cancelled_pairs += 1;
                continue;
            }
        }
        if let Some(ref mut ids) = sources {
            ids.push(vec![index]);
        }
        out.push(instruction.clone());
    }

    if removed_noops > 0 {
        steps.push(format!(
            "removed {removed_noops} identity/no-op instruction(s)"
        ));
    }
    if removed_conditionals > 0 {
        steps.push(format!(
            "removed {removed_conditionals} conditional no-op(s)"
        ));
    }
    if cancelled_pairs > 0 {
        steps.push(format!(
            "cancelled {cancelled_pairs} adjacent inverse gate pair(s)"
        ));
    }
    if fused_pairs > 0 {
        steps.push(format!("fused {fused_pairs} adjacent gate pair(s)"));
    }
    if steps.is_empty() {
        steps.push("no changes".to_string());
    }
    let mut optimized = circuit.clone();
    optimized.instructions = out;
    optimized.validate(limits)?;
    Ok(Compiled {
        circuit: optimized,
        steps,
    })
}

fn is_noop_op(op: &Op) -> bool {
    match op {
        Op::Gate { gate: Gate::Id, .. } => true,
        Op::Gate { gate, params, .. } => {
            gate.num_params() > 0 && params.iter().all(|p| p.as_const() == Some(0.0))
        }
        Op::If { then, .. } => is_noop_op(then),
        _ => false,
    }
}

/// Safe, exact adjacent-gate fusion. Only algebraically identical matrices are
/// combined; no single-qubit global phase is discarded.
fn fuse_pair(a: &Op, b: &Op) -> Result<Option<Op>> {
    let (
        Op::Gate {
            gate: ga,
            targets: ta,
            params: pa,
        },
        Op::Gate {
            gate: gb,
            targets: tb,
            params: pb,
        },
    ) = (a, b)
    else {
        return Ok(None);
    };
    if matches!(ga, Gate::Rx | Gate::Ry | Gate::Rz) && ga == gb && ta == tb {
        if let (Some(x), Some(y)) = (
            pa.first().and_then(Expr::as_const),
            pb.first().and_then(Expr::as_const),
        ) {
            let sum = x + y;
            if !sum.is_finite() {
                return Ok(None);
            }
            return Ok(Some(Op::gate(*ga, ta, vec![Expr::constant(sum)?])));
        }
    }
    if matches!(ga, Gate::Cp) && ga == gb && ta.len() == 2 && tb.len() == 2 {
        let same = (ta[0] == tb[0] && ta[1] == tb[1]) || (ta[0] == tb[1] && ta[1] == tb[0]);
        if same {
            if let (Some(x), Some(y)) = (
                pa.first().and_then(Expr::as_const),
                pb.first().and_then(Expr::as_const),
            ) {
                let sum = x + y;
                if !sum.is_finite() {
                    return Ok(None);
                }
                return Ok(Some(Op::gate(Gate::Cp, ta, vec![Expr::constant(sum)?])));
            }
        }
    }
    if ta == tb && ta.len() == 1 {
        let fused_gate = match (ga, gb) {
            (Gate::T, Gate::T) => Some(Gate::S),
            (Gate::Tdg, Gate::Tdg) => Some(Gate::Sdg),
            (Gate::S, Gate::S) => Some(Gate::Z),
            (Gate::Sdg, Gate::Sdg) => Some(Gate::Z),
            _ => None,
        };
        if let Some(gate) = fused_gate {
            return Ok(Some(Op::gate(gate, ta, Vec::new())));
        }
    }
    Ok(None)
}

/// Decompose every controlled-phase gate into CX/Rz gates. This is useful for
/// targets that do not expose CP natively; the decomposition is exact up to a
/// full-register global phase.
pub fn decompose_controlled_phase(circuit: &Circuit, limits: &Limits) -> Result<Compiled> {
    circuit.validate(limits)?;
    let mut out = Circuit::new(circuit.qubits, circuit.clbits);
    out.name = circuit.name.clone();
    out.parameters = circuit.parameters.clone();
    let mut count = 0usize;
    for instruction in &circuit.instructions {
        decompose_op_into(&instruction.op, None, &mut out, &mut count)?;
    }
    out.validate(limits)?;
    let mut steps = Vec::new();
    if count > 0 {
        steps.push(format!(
            "decomposed {count} controlled-phase gate(s) into CX/Rz"
        ));
    } else {
        steps.push("no controlled-phase gates present".to_string());
    }
    Ok(Compiled {
        circuit: out,
        steps,
    })
}

fn decompose_op_into(
    op: &Op,
    condition: Option<(usize, bool)>,
    out: &mut Circuit,
    count: &mut usize,
) -> Result<()> {
    fn wrap(op: Op, condition: Option<(usize, bool)>) -> Op {
        match condition {
            Some((clbit, value)) => Op::conditional(clbit, value, op),
            None => op,
        }
    }
    match op {
        Op::Gate {
            gate: Gate::Cp,
            targets,
            params,
        } if targets.len() == 2 && params.len() == 1 => {
            let half = params[0].clone().div(Expr::constant(2.0)?)?;
            let negative = half.clone().neg()?;
            out.push_op(wrap(
                Op::gate(Gate::Rz, &[targets[1]], vec![half.clone()]),
                condition,
            ))?;
            out.push_op(wrap(Op::gate(Gate::Cx, targets, Vec::new()), condition))?;
            out.push_op(wrap(
                Op::gate(Gate::Rz, &[targets[1]], vec![negative]),
                condition,
            ))?;
            out.push_op(wrap(Op::gate(Gate::Cx, targets, Vec::new()), condition))?;
            out.push_op(wrap(
                Op::gate(Gate::Rz, &[targets[0]], vec![half]),
                condition,
            ))?;
            *count += 1;
            Ok(())
        }
        Op::Gate { .. } | Op::Barrier { .. } => out.push_op(wrap(op.clone(), condition)),
        Op::If { clbit, value, then } => {
            if condition.is_some() {
                return Err(RuntimeError::unsupported(
                    "nested conditionals cannot be decomposed",
                ));
            }
            decompose_op_into(then, Some((*clbit, *value)), out, count)
        }
        Op::Measure { .. } | Op::Reset { .. } => out.push_op(wrap(op.clone(), condition)),
    }
}

fn are_inverses(a: &Op, b: &Op) -> bool {
    let (
        Op::Gate {
            gate: ga,
            targets: ta,
            params: pa,
        },
        Op::Gate {
            gate: gb,
            targets: tb,
            params: pb,
        },
    ) = (a, b)
    else {
        return false;
    };
    let same_targets = if matches!(ga, Gate::Cz | Gate::Swap | Gate::Cp) {
        (ta.len() == 2 && tb.len() == 2 && ta[0] == tb[0] && ta[1] == tb[1])
            || (ta.len() == 2 && tb.len() == 2 && ta[0] == tb[1] && ta[1] == tb[0])
    } else {
        ta == tb
    };
    if !same_targets {
        return false;
    }
    match (ga, gb) {
        (Gate::X, Gate::X)
        | (Gate::Y, Gate::Y)
        | (Gate::Z, Gate::Z)
        | (Gate::H, Gate::H)
        | (Gate::Cx, Gate::Cx)
        | (Gate::Cz, Gate::Cz)
        | (Gate::Swap, Gate::Swap) => ga == gb,
        (Gate::S, Gate::Sdg) | (Gate::Sdg, Gate::S) => true,
        (Gate::T, Gate::Tdg) | (Gate::Tdg, Gate::T) => true,
        (Gate::Cp, Gate::Cp) => {
            match (
                pa.first().and_then(Expr::as_const),
                pb.first().and_then(Expr::as_const),
            ) {
                (Some(x), Some(y)) => (x + y).abs() <= f64::EPSILON,
                _ => false,
            }
        }
        (Gate::Rx | Gate::Ry | Gate::Rz, _) if ga == gb => {
            match (
                pa.first().and_then(Expr::as_const),
                pb.first().and_then(Expr::as_const),
            ) {
                (Some(x), Some(y)) => (x + y).abs() <= f64::EPSILON,
                _ => false,
            }
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityTarget {
    Full,
    /// Line connectivity with bidirectional CX support.
    Line,
    /// Line connectivity where only CX(control < target) is native.
    LineDirectional,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lowered {
    pub circuit: Circuit,
    pub logical_to_physical: Vec<usize>,
    pub physical_to_logical: Vec<usize>,
    pub steps: Vec<String>,
}

/// Lower a circuit to a target connectivity. Single-qubit gates are remapped
/// through a virtual layout; CX/CZ are routed with inserted SWAPs; a logical
/// SWAP is implemented by exchanging layout labels (equivalent under the final
/// measurement remap). All measurement results stay attached to their original
/// logical clbits.
pub fn lower_to(circuit: &Circuit, target: ConnectivityTarget, limits: &Limits) -> Result<Lowered> {
    circuit.validate(limits)?;
    if matches!(target, ConnectivityTarget::Full) {
        return Ok(Lowered {
            circuit: circuit.clone(),
            logical_to_physical: (0..circuit.qubits).collect(),
            physical_to_logical: (0..circuit.qubits).collect(),
            steps: vec!["full connectivity: no routing required".to_string()],
        });
    }
    let n = circuit.qubits;
    let mut physical_to_logical: Vec<usize> = (0..n).collect();
    let mut logical_to_physical: Vec<usize> = (0..n).collect();
    let mut out = Circuit::new(n, circuit.clbits);
    out.name = circuit.name.clone();
    out.parameters = circuit.parameters.clone();
    let mut steps = Vec::new();
    let mut routed_cx = 0usize;
    let mut directional_fixes = 0usize;
    let mut swaps_inserted = 0usize;

    let swap_layout = |p: usize, q: usize, p2l: &mut Vec<usize>, l2p: &mut Vec<usize>| {
        let lp = p2l[p];
        let lq = p2l[q];
        p2l[p] = lq;
        p2l[q] = lp;
        l2p[lp] = q;
        l2p[lq] = p;
    };

    for instruction in &circuit.instructions {
        match &instruction.op {
            Op::Gate {
                gate,
                targets,
                params,
            } => {
                if gate.arity() == 1 {
                    let physical = logical_to_physical[targets[0]];
                    out.push_instruction(Instruction {
                        op: Op::gate(*gate, &[physical], params.clone()),
                        span: instruction.span,
                    })?;
                } else {
                    match gate {
                        Gate::Swap => {
                            let la = targets[0];
                            let lb = targets[1];
                            swap_layout(
                                logical_to_physical[la],
                                logical_to_physical[lb],
                                &mut physical_to_logical,
                                &mut logical_to_physical,
                            );
                            steps.push(format!(
                                "logical SWAP q{la},q{lb} realized by layout exchange"
                            ));
                        }
                        Gate::Cz => {
                            let la = targets[0];
                            let lb = targets[1];
                            let (pa, pb) = route_adjacent(
                                la,
                                lb,
                                &mut physical_to_logical,
                                &mut logical_to_physical,
                                &mut out,
                                &mut swaps_inserted,
                            )?;
                            routed_cx += 1;
                            match target {
                                ConnectivityTarget::LineDirectional => {
                                    // CZ = H(t) CX(c,t) H(t); direction is fixed
                                    // by the CX helper.
                                    out.add_gate(Gate::H, &[pb])?;
                                    emit_cx_directional(pa, pb, &mut out, &mut directional_fixes)?;
                                    out.add_gate(Gate::H, &[pb])?;
                                }
                                _ => out.add_gate(Gate::Cz, &[pa, pb])?,
                            }
                        }
                        Gate::Cp => {
                            let la = targets[0];
                            let lb = targets[1];
                            let (pa, pb) = route_adjacent(
                                la,
                                lb,
                                &mut physical_to_logical,
                                &mut logical_to_physical,
                                &mut out,
                                &mut swaps_inserted,
                            )?;
                            routed_cx += 1;
                            out.add_gate_expr(Gate::Cp, &[pa, pb], params.clone())?;
                        }
                        Gate::Cx => {
                            let la = targets[0];
                            let lb = targets[1];
                            let (pa, pb) = route_adjacent(
                                la,
                                lb,
                                &mut physical_to_logical,
                                &mut logical_to_physical,
                                &mut out,
                                &mut swaps_inserted,
                            )?;
                            routed_cx += 1;
                            match target {
                                ConnectivityTarget::LineDirectional => {
                                    emit_cx_directional(pa, pb, &mut out, &mut directional_fixes)?;
                                }
                                _ => out.add_gate(Gate::Cx, &[pa, pb])?,
                            }
                        }
                        _ => unreachable!("two-qubit gate set is CX/CZ/SWAP"),
                    }
                }
            }
            Op::Measure { qubit, clbit } => {
                out.measure(logical_to_physical[*qubit], *clbit)?;
            }
            Op::Reset { qubit } => {
                out.reset(logical_to_physical[*qubit])?;
            }
            Op::Barrier { qubits } => {
                let physical: Vec<usize> = qubits.iter().map(|q| logical_to_physical[*q]).collect();
                let mut sorted = physical.clone();
                sorted.sort_unstable();
                out.push_op(Op::barrier(&sorted))?;
            }
            Op::If { clbit, value, then } => {
                let remapped = remap_inner(then, &logical_to_physical)?;
                out.push_op(Op::conditional(*clbit, *value, remapped))?;
            }
        }
    }
    if routed_cx > 0 {
        steps.push(format!("routed {routed_cx} two-qubit gate(s)"));
    }
    if swaps_inserted > 0 {
        steps.push(format!("inserted {swaps_inserted} routing SWAP(s)"));
    }
    if directional_fixes > 0 {
        steps.push(format!(
            "applied {directional_fixes} H-conjugated CX direction fix(es)"
        ));
    }
    out.validate(limits)?;
    Ok(Lowered {
        circuit: out,
        logical_to_physical,
        physical_to_logical,
        steps,
    })
}

fn remap_inner(op: &Op, logical_to_physical: &[usize]) -> Result<Op> {
    Ok(match op {
        Op::Gate {
            gate,
            targets,
            params,
        } => Op::gate(
            *gate,
            &targets
                .iter()
                .map(|q| logical_to_physical[*q])
                .collect::<Vec<_>>(),
            params.clone(),
        ),
        Op::Measure { qubit, clbit } => Op::measure(logical_to_physical[*qubit], *clbit),
        Op::Reset { qubit } => Op::reset(logical_to_physical[*qubit]),
        Op::Barrier { .. } | Op::If { .. } => {
            return Err(RuntimeError::unsupported(
                "nested conditionals/barriers are not supported during lowering",
            ))
        }
    })
}

fn route_adjacent(
    logical_a: usize,
    logical_b: usize,
    physical_to_logical: &mut [usize],
    logical_to_physical: &mut [usize],
    out: &mut Circuit,
    swaps_inserted: &mut usize,
) -> Result<(usize, usize)> {
    let pa = logical_to_physical[logical_a];
    let mut pb = logical_to_physical[logical_b];
    if pa == pb {
        return Err(RuntimeError::internal(
            "distinct logical qubits mapped together",
        ));
    }
    if pa < pb {
        while pb > pa + 1 {
            out.add_gate(Gate::Swap, &[pb - 1, pb])?;
            *swaps_inserted += 1;
            let lp = physical_to_logical[pb - 1];
            let lq = physical_to_logical[pb];
            physical_to_logical[pb - 1] = lq;
            physical_to_logical[pb] = lp;
            logical_to_physical[lp] = pb;
            logical_to_physical[lq] = pb - 1;
            pb -= 1;
        }
    } else {
        while pb + 1 < pa {
            out.add_gate(Gate::Swap, &[pb, pb + 1])?;
            *swaps_inserted += 1;
            let lp = physical_to_logical[pb];
            let lq = physical_to_logical[pb + 1];
            physical_to_logical[pb] = lq;
            physical_to_logical[pb + 1] = lp;
            logical_to_physical[lp] = pb + 1;
            logical_to_physical[lq] = pb;
            pb += 1;
        }
    }
    Ok((pa, pb))
}

fn emit_cx_directional(
    pa: usize,
    pb: usize,
    out: &mut Circuit,
    directional_fixes: &mut usize,
) -> Result<()> {
    if pa < pb {
        out.add_gate(Gate::Cx, &[pa, pb])?;
    } else {
        out.add_gate(Gate::H, &[pa])?;
        out.add_gate(Gate::H, &[pb])?;
        out.add_gate(Gate::Cx, &[pb, pa])?;
        out.add_gate(Gate::H, &[pa])?;
        out.add_gate(Gate::H, &[pb])?;
        *directional_fixes += 1;
    }
    Ok(())
}

/// Compose layout changes to return a final logical->physical map. Useful for
/// state-vector result remapping documentation.
/// Candidate-specific compile: optimize once, then lower to the target's
/// declared connectivity. `Graph` targets currently use the full-connectivity
/// logical layout and rely on the provider SDK transpiler for device routing;
/// the step list records that limitation explicitly.
pub fn compile_for_target(
    circuit: &Circuit,
    connectivity: crate::capabilities::Connectivity,
    limits: &Limits,
) -> Result<Lowered> {
    use crate::capabilities::Connectivity;
    let optimized = optimize(circuit, limits)?;
    let target = match connectivity {
        Connectivity::Full => ConnectivityTarget::Full,
        Connectivity::Line => ConnectivityTarget::Line,
        Connectivity::LineDirectional => ConnectivityTarget::LineDirectional,
        Connectivity::Graph => ConnectivityTarget::Full,
    };
    let mut lowered = lower_to(&optimized.circuit, target, limits)?;
    lowered
        .steps
        .insert(0, format!("peephole: {}", optimized.steps.join("; ")));
    if matches!(connectivity, Connectivity::Graph) {
        lowered.steps.push(
            "graph topology: logical layout preserved; provider SDK performs native routing"
                .to_string(),
        );
    }
    Ok(lowered)
}

pub fn invert_layout(physical_to_logical: &[usize]) -> BTreeMap<usize, usize> {
    physical_to_logical
        .iter()
        .enumerate()
        .map(|(physical, logical)| (*logical, physical))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::CancelToken;
    use qrt_sim::{exact_terminal_distribution, KernelMode};

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn cancels_inverse_pairs_and_noops() {
        let mut c = Circuit::new(1, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::S, &[0]).unwrap();
        c.add_gate(Gate::Sdg, &[0]).unwrap();
        c.add_gate(Gate::Id, &[0]).unwrap();
        c.add_rotation(Gate::Rz, 0, Expr::constant(0.0).unwrap())
            .unwrap();
        let compiled = optimize(&c, &limits()).unwrap();
        assert!(compiled.circuit.instructions.is_empty());
        assert!(compiled.steps.iter().any(|s| s.contains("cancelled")));
    }

    #[test]
    fn does_not_cancel_phase_sensitive_or_controlled_mismatch() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::S, &[0]).unwrap();
        c.add_gate(Gate::Sdg, &[1]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        let compiled = optimize(&c, &limits()).unwrap();
        assert_eq!(compiled.circuit.instructions.len(), 4);
        assert!(compiled.steps.iter().any(|s| s == "no changes"));
    }

    #[test]
    fn does_not_cross_barrier_or_measurement() {
        let mut c = Circuit::new(1, 1);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.push_op(Op::barrier(&[0])).unwrap();
        c.add_gate(Gate::H, &[0]).unwrap();
        let compiled = optimize(&c, &limits()).unwrap();
        assert_eq!(compiled.circuit.instructions.len(), 3);
    }

    #[test]
    fn optimization_preserves_state_semantics() {
        let mut c = Circuit::new(3, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::S, &[1]).unwrap();
        c.add_gate(Gate::Sdg, &[1]).unwrap();
        c.add_rotation(Gate::Rx, 2, Expr::constant(0.4).unwrap())
            .unwrap();
        c.add_rotation(Gate::Rx, 2, Expr::constant(-0.4).unwrap())
            .unwrap();
        c.add_gate(Gate::Cx, &[0, 2]).unwrap();
        let compiled = optimize(&c, &limits()).unwrap();
        let original_state =
            qrt_sim::unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                .unwrap();
        let optimized_state = qrt_sim::unitary_state(
            &compiled.circuit,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        for (a, b) in original_state.data.iter().zip(&optimized_state.data) {
            assert!((a.re - b.re).abs() < 1e-14 && (a.im - b.im).abs() < 1e-14);
        }
    }

    #[test]
    fn line_lowering_preserves_count_distribution_and_adjacency() {
        let mut c = Circuit::new(3, 3);
        c.add_gate(Gate::X, &[0]).unwrap();
        c.add_gate(Gate::H, &[2]).unwrap();
        c.add_gate(Gate::Cx, &[0, 2]).unwrap();
        c.add_gate(Gate::Cz, &[2, 1]).unwrap();
        c.add_gate(Gate::Swap, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        let lowered = lower_to(&c, ConnectivityTarget::Line, &limits()).unwrap();
        for instruction in &lowered.circuit.instructions {
            if let Op::Gate {
                gate: Gate::Cx,
                targets,
                ..
            } = &instruction.op
            {
                assert_eq!(
                    (targets[0] as isize - targets[1] as isize).abs(),
                    1,
                    "CX not adjacent: {targets:?}"
                );
            }
        }
        let original =
            exact_terminal_distribution(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                .unwrap();
        let lowered_dist = exact_terminal_distribution(
            &lowered.circuit,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(original, lowered_dist);
    }

    #[test]
    fn directional_lowering_emits_monotone_cx() {
        let mut c = Circuit::new(4, 4);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[3, 0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 3]).unwrap();
        c.add_gate(Gate::Cz, &[3, 1]).unwrap();
        c.measure_all().unwrap();
        let lowered = lower_to(&c, ConnectivityTarget::LineDirectional, &limits()).unwrap();
        for instruction in &lowered.circuit.instructions {
            if let Op::Gate {
                gate: Gate::Cx,
                targets,
                ..
            } = &instruction.op
            {
                assert!(targets[0] < targets[1], "non-monotone CX {targets:?}");
            }
        }
        let original =
            exact_terminal_distribution(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                .unwrap();
        let lowered_dist = exact_terminal_distribution(
            &lowered.circuit,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(original, lowered_dist);
    }

    #[test]
    fn full_lowering_is_identity() {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.measure_all().unwrap();
        let lowered = lower_to(&c, ConnectivityTarget::Full, &limits()).unwrap();
        assert_eq!(lowered.circuit, c);
    }

    #[test]
    fn safe_gate_fusion_preserves_semantics() {
        let mut c = Circuit::new(2, 0);
        c.add_rotation(Gate::Rx, 0, Expr::constant(0.3).unwrap())
            .unwrap();
        c.add_rotation(Gate::Rx, 0, Expr::constant(0.4).unwrap())
            .unwrap();
        c.add_gate(Gate::T, &[1]).unwrap();
        c.add_gate(Gate::T, &[1]).unwrap();
        c.add_gate_expr(Gate::Cp, &[0, 1], vec![Expr::constant(0.2).unwrap()])
            .unwrap();
        c.add_gate_expr(Gate::Cp, &[0, 1], vec![Expr::constant(0.25).unwrap()])
            .unwrap();
        let compiled = optimize(&c, &limits()).unwrap();
        assert!(compiled.circuit.instructions.len() < c.instructions.len());
        let before =
            qrt_sim::unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                .unwrap();
        let after = qrt_sim::unitary_state(
            &compiled.circuit,
            KernelMode::Reference,
            &limits(),
            &CancelToken::new(),
        )
        .unwrap();
        for (a, b) in before.data.iter().zip(&after.data) {
            assert!((a.re - b.re).abs() < 1e-12 && (a.im - b.im).abs() < 1e-12);
        }
    }

    #[test]
    fn controlled_phase_decomposition_matches_state_up_to_global_phase() {
        for theta in [-2.1, -0.3, 0.0, 0.7, 2.9] {
            let mut c = Circuit::new(2, 0);
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::X, &[1]).unwrap();
            c.add_gate_expr(Gate::Cp, &[0, 1], vec![Expr::constant(theta).unwrap()])
                .unwrap();
            let decomposed = decompose_controlled_phase(&c, &limits()).unwrap();
            assert!(!decomposed
                .circuit
                .instructions
                .iter()
                .any(|i| { matches!(i.op, Op::Gate { gate: Gate::Cp, .. }) }));
            let a =
                qrt_sim::unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                    .unwrap();
            let b = qrt_sim::unitary_state(
                &decomposed.circuit,
                KernelMode::Reference,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            let inner: qrt_sim::C64 = a
                .data
                .iter()
                .zip(&b.data)
                .fold(qrt_sim::C64::ZERO, |acc, (x, y)| acc + x.conj() * *y);
            let mag = inner.norm_sqr().sqrt();
            assert!(mag > 0.99);
            let phase = qrt_sim::C64::new(inner.re / mag, inner.im / mag);
            for (x, y) in a.data.iter().zip(&b.data) {
                let rotated = *y * phase.conj();
                assert!((x.re - rotated.re).abs() < 1e-10 && (x.im - rotated.im).abs() < 1e-10);
            }
        }
    }

    #[test]
    fn randomized_compiler_differential_corpus() {
        let mut rng = qrt_sim::Rng::from_seed(0xC0FFEE);
        let gates = [
            Gate::H,
            Gate::X,
            Gate::Y,
            Gate::Z,
            Gate::S,
            Gate::Sdg,
            Gate::T,
            Gate::Tdg,
            Gate::Rx,
            Gate::Ry,
            Gate::Rz,
        ];
        for case in 0..1000 {
            let n = 1 + (rng.next_u64() as usize % 4);
            let mut c = Circuit::new(n, 0);
            let count = 1 + (rng.next_u64() as usize % 18);
            for _ in 0..count {
                let selector = rng.next_u64();
                if n >= 2 && selector % 5 == 0 {
                    let a = rng.next_u64() as usize % n;
                    let mut b = rng.next_u64() as usize % n;
                    if a == b {
                        b = (b + 1) % n;
                    }
                    match selector % 3 {
                        0 => c.add_gate(Gate::Cx, &[a, b]).unwrap(),
                        1 => c.add_gate(Gate::Cz, &[a, b]).unwrap(),
                        _ => c.add_gate(Gate::Swap, &[a, b]).unwrap(),
                    }
                } else if n >= 2 && selector % 7 == 0 {
                    let a = rng.next_u64() as usize % n;
                    let mut b = rng.next_u64() as usize % n;
                    if a == b {
                        b = (b + 1) % n;
                    }
                    let angle = (rng.next_f64() - 0.5) * 4.0;
                    c.add_gate_expr(Gate::Cp, &[a, b], vec![Expr::constant(angle).unwrap()])
                        .unwrap();
                } else {
                    let gate = gates[(selector as usize / 11) % gates.len()];
                    let target = rng.next_u64() as usize % n;
                    if gate.num_params() == 1 {
                        let angle = (rng.next_f64() - 0.5) * 4.0;
                        c.add_rotation(gate, target, Expr::constant(angle).unwrap())
                            .unwrap();
                    } else {
                        c.add_gate(gate, &[target]).unwrap();
                    }
                }
            }
            let compiled = optimize(&c, &limits()).unwrap();
            let before =
                qrt_sim::unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new())
                    .unwrap();
            let after = qrt_sim::unitary_state(
                &compiled.circuit,
                KernelMode::Reference,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            let inner: qrt_sim::C64 = before
                .data
                .iter()
                .zip(&after.data)
                .fold(qrt_sim::C64::ZERO, |acc, (x, y)| acc + x.conj() * *y);
            let mag = inner.norm_sqr().sqrt();
            assert!(mag > 1e-6, "case {case}: lost overlap");
            let phase = qrt_sim::C64::new(inner.re / mag, inner.im / mag);
            for (x, y) in before.data.iter().zip(&after.data) {
                let rotated = *y * phase.conj();
                assert!(
                    (x.re - rotated.re).abs() < 1e-10 && (x.im - rotated.im).abs() < 1e-10,
                    "case {case}: compiler changed state"
                );
            }
        }
    }
}
