# Compatibility Matrix

## Verified build environment

| Fact | Value |
|---|---|
| Host | Windows 11 / x86_64 (`x86_64-pc-windows-msvc`) |
| Rust | 1.85.0 stable (pinned channel in `rust-toolchain.toml`; exact version recorded by harness) |
| Python | 3.13.1 for SDK tests; package declares >=3.9 |
| SQLite | bundled via `rusqlite`/`libsqlite3-sys` |
| CPU | 16 logical processors, 32 GiB class host (recorded in harness evidence) |
| GPU/QPU | not verified; no live authorization |

Linux/macOS are supported in principle by the Rust code but were not executed in
this environment. The assembly hot loop is x86-64 specific and falls back to
scalar Rust elsewhere.

## Language and data compatibility

- IR schema version: 1. Unknown major versions and unknown JSON fields are
  rejected.
- Result schema version: 1.
- Lifecycle/plan/capability schemas: versioned with explicit validation.
- QASM subset: `OPENQASM 3.0`, `stdgates.inc` include only; qubit/bit
  declarations; `input float|angle` (constant default extension); gates `id, x,
  y, z, h, s, sdg, t, tdg, rx, ry, rz, cx, cz, swap`; scalar/literal indices;
  expressions with `pi`, arithmetic, `^`, unary minus and
  `sin, cos, tan, exp, ln, sqrt`; measurement assignment/arrow forms; reset;
  barrier; single-clbit `if (c==0/1)` / `!=` control. Custom gates, loops,
  dynamic indices, arbitrary include files and full QASM/QIR are unsupported and
  fail with a diagnostic.
- Register broadcasting: single-qubit gates and barriers broadcast over a whole
  register; two-qubit gates require two scalars or equal-width whole registers.
- State-vector backend: complex f64; default state budget 512 MiB; capability
  discovery computes the largest admissible qubit count (23 in the default
  configuration, leaving room for scratch/output under the stated model).
- Stabilizer backend: exact Clifford gates `id, x, y, z, h, s, sdg, cx, cz,
  swap` plus Z measurement/reset/conditional; counts only; non-Clifford gates
  fail closed.

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `qrt-sim/asm-kernel` | enabled | Hand-written x86-64 SSE2 1q kernel when available |
| `qrt-python/python` | disabled | Build PyO3 extension; maturin supplies it |

`cargo build --no-default-features` must remain functional (scalar path). GPU and
provider features are intentionally not present until their bridges are
implemented and gated.

## External capabilities

CUDA/cuQuantum, IBM Quantum and AWS Braket are reported as unavailable/blocked.
No compatibility equivalence with vendor semantics is claimed; adapters would
require pinned SDKs, sanitized fixtures, explicit authorization and separate live
certification.

## v2 additions (2026-11-29)

- Gate cp(lambda) (controlled phase) is supported in IR/QASM, simulator and lowering.
- General n-qubit QFT/inverse constructors qrt_core::qft_circuit and inverse_qft_circuit (n=1..8 verified against an independent DFT; up to global phase).
- Static bounded or i in [start:end] and or i in [start:step:end] loops with positive step; loop variables may index registers or appear in numeric expressions.
- Bounded custom gate definitions with formal qubits and parameters, expanded at parse time; recursion, measurement/reset/control inside bodies and nested definitions are rejected.
- Optional QIR ingestion for a documented static Base-style subset via pinned PyQIR; .ll and .bc can be analyzed/run with CLI --qir. Dynamic allocation, control flow, unknown QIR intrinsics and arbitrary LLVM operations are rejected; no JIT.
- Original v1 IR/result schemas remain version 1; old QASM/result fixtures continue to load. New gates are additive.

