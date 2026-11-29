# ADR 0003 — Hand-written x86-64 assembly state-vector kernel

Status: accepted, reversible; optional feature.

## Context

The owner requested an assembly implementation. A complete runtime in raw
assembly would be unsafe, unmaintainable and contrary to the roadmap's safety
rules for CLI/network/SDK code. The numerically hot operation is the strided
single-qubit 2x2 complex update.

## Decision

Implement a leaf function `qrt_asm_apply_1q` in hand-written x86-64 SSE2 assembly
using Rust `global_asm!`, isolated in `qrt-sim/src/asm_kernel.rs` behind the
default `asm-kernel` feature on x86-64. The rest of the runtime remains safe Rust.
The scalar reference path is always compiled and used for tests and non-x86-64
targets. Two-qubit gates remain scalar Rust for v1.

## Safety rationale

- No calls, allocation or unwinding inside assembly; only caller-saved XMM and
  explicitly preserved callee-saved GPRs are touched.
- Wrapper invariants: nonempty amplitude slice, power-of-two stride, length a
  multiple of `2*stride`, exclusive borrow, contiguous matrix layout.
- Differential tests compare assembly vs scalar for every target position on
  random states/matrices, plus identity behavior. Results are deterministic and
  within 1e-12 in tests.

## Alternatives

- Intrinsics instead of raw assembly: safer but not the requested assembly
  implementation.
- Full assembly simulator/CLI: rejected for safety, portability and review cost.
- No assembly: loses the measured/verified low-level path requested by the owner.

## Evidence and reversal

`cargo test -p qrt-sim` covers parity. Benchmark reports record whether the
assembly path is enabled. Revert to scalar if a hardware/compiler compatibility
issue is found; `--no-default-features` is the documented fallback.
