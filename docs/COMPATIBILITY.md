# Compatibility Matrix

## Verified build environment

| Fact | Value |
|---|---|
| Host | Windows 11 / x86_64 (`x86_64-pc-windows-msvc`) |
| Rust | 1.85.0 stable (pinned channel in `rust-toolchain.toml`; exact version recorded by harness) |
| Python | 3.13.1 for SDK tests; package declares >=3.9 |
| SQLite | bundled via `rusqlite`/`libsqlite3-sys` |
| CPU | 16 logical processors, 32 GiB class host (recorded in harness evidence) |
| GPU | actual local RTX 4060 CuPy/CUDA verified in this host evidence |
| Live QPU | not verified; no live authorization (Q19/Q20 exempt) |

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

- CUDA/cuQuantum: real local GPU bridge and parity evidence exist on the verified
  host (`docs/reports/GPU.md`); hosts without the driver/SDK report unavailable
  and fail closed. No CPU fallback is labelled as GPU.
- IBM Quantum and AWS Braket: production adapters are offline-verified against
  pinned SDKs and sanitized fixtures. Account authentication, live submission and
  physical-QPU certification are owner-run future work (`Q19/Q20` live-exempt).
- No compatibility equivalence with vendor semantics, calibration or billing is
  claimed. Live use requires pinned SDKs, a local provider config with credential
  references only, an owner authorization document and separate certification.

## API and service compatibility (v2)

| Surface | Contract | Notes |
|---|---|---|
| CLI JSON | `qrt-cli/1` envelope | Additive `data` commands; typed errors with stable exit codes |
| HTTP | `qrt-server/1` envelope | Loopback single-user default; opt-in TLS multi-user |
| Feature discovery | `qrt-features/1` | CLI `features`, HTTP `/v1/features`, SDK `Runtime.features()` |
| Version report | `qrt-version/1` | API `1.0.0`, IR `1` |
| Plan response | documented in `docs/spec/schemas/qrt-plan.schema.json` | Stable hashes and explanations |
| Python SDK | `qrt>=0.1.0` package, `py.typed` + `.pyi` | Additive `plan`, `plan_split`, `run_split`, `submit`, `wait_job`, `job`, `qea`, `jobs`, `cancel`, `features`, `version`, provider offline/reconcile/result/cancel/attempt |
| Policy file | `ExecutionPolicy` JSON schema `2` | Objectives `balanced`, `max-performance`, `min-cost`, `max-accuracy`, `custom`; legacy `min_time`/`min-cost` accepted |
| Auth config | `schema_version: 1` | SHA-256 token digests only; replay window and tenant quotas |
| Durable store | SQLite schema `1` | Existing v0.1.0 store opens directly |

Non-loopback HTTP requires TLS, auth config and `--allow-remote`; any missing
piece exits with a typed security error. The loopback single-user mode remains
the default and is the only zero-configuration mode.

## v2 additions (2026-11-29)

- Gate cp(lambda) (controlled phase) is supported in IR/QASM, simulator and lowering.
- General n-qubit QFT/inverse constructors qrt_core::qft_circuit and inverse_qft_circuit (n=1..8 verified against an independent DFT; up to global phase).
- Static bounded or i in [start:end] and or i in [start:step:end] loops with positive step; loop variables may index registers or appear in numeric expressions.
- Bounded custom gate definitions with formal qubits and parameters, expanded at parse time; recursion, measurement/reset/control inside bodies and nested definitions are rejected.
- Optional QIR ingestion for a documented static Base-style subset via pinned PyQIR; .ll and .bc can be analyzed/run with CLI --qir. Dynamic allocation, control flow, unknown QIR intrinsics and arbitrary LLVM operations are rejected; no JIT.
- Original v1 IR/result schemas remain version 1; old QASM/result fixtures continue to load. New gates are additive.
- E01 adds `qrt version`/`qrt features`, `GET /v1/version`/`GET /v1/features`,
  Python `plan`/`features`/`version` and durable `submit`/`wait_job`/`job`/
  `jobs`/`cancel`, plus optional `--policy` documents. CLI/HTTP schema snapshots
  and parity tests live in `docs/spec/schemas/` and `tests/e2e/test_api_parity.py`.
- E02 adds opt-in multi-user TLS with bearer-token digests, tenant ownership,
  quotas, nonce/timestamp replay protection and worker-role separation. Loopback
  single-user remains the default; non-loopback fails closed without TLS/auth.
- E03 adds quickstart/commands/tutorial/SDK/HTTP/migration/limitations docs and
  `tests/docs/check_docs.py`, which executes marked examples in a clean
  environment.
- E04 adds bounded fuzz smoke, a self-review security audit, OSV advisory
  evidence, SBOM/license generation and explicit Windows sanitizer limitations.

