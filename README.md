# QRT — Local Quantum Runtime

QRT is a provider-neutral, constraint-aware local quantum execution runtime. It
parses a supported OpenQASM 3 subset or typed IR, validates and analyzes the
program, plans under hard constraints, executes on a native CPU state-vector or
exact Clifford stabilizer backend, and returns typed results with provenance.

> Status: `LOCAL_RELEASE_READY` is claimed only if `docs/reports/CERTIFICATION.md`
> says so for the final tree. GPU, IBM and AWS live paths are not verified here;
> they fail closed and are reported separately.

## Build (5 minutes)

Requirements: Rust 1.85+ and Python 3.9+ (Python is optional for the core CLI).

```bash
cargo build --release -p qrt-cli
./target/release/qrt doctor
./target/release/qrt run examples/bell.qasm --shots 10000 --seed 42
```

Windows PowerShell:

```powershell
cargo build --release -p qrt-cli
.\target\release\qrt.exe doctor
.\target\release\qrt.exe run examples\bell.qasm --shots 10000 --seed 42
```

Python SDK wheel (optional):

```bash
python -m pip install "maturin>=1.7,<2"
python -m maturin build --release --out dist
python -m pip install --force-reinstall dist/qrt_runtime-*.whl
python examples/vqe.py
```

## Core commands

```bash
qrt doctor
qrt backends list --json
qrt analyze examples/bell.qasm --json
qrt plan examples/bell.qasm --shots 10000 --seed 42 --json
qrt run examples/bell.qasm --shots 10000 --seed 42 --json
qrt estimate examples/bell_preparation.qasm --observable ZZ --abs-error 0.02 --confidence 0.95 --max-shots 50000
qrt jobs list --json
qrt jobs get <job-id> --json
qrt jobs cancel <job-id>
qrt benchmark --suite quick --output artifacts/benchmarks/raw/quick.json
qrt serve --listen 127.0.0.1:8080
```

The CLI emits a stable envelope `{"ok":true,"schema":"qrt-cli/1","data":...}` in
JSON mode and uses typed exit codes (invalid input 2, unsupported 3, budget 4,
timeout 5, cancelled 6, unknown submission 7, backend unavailable 8, storage 9,
I/O 10, security 11, internal 1).

## What is implemented

- Typed circuit IR with checked limits, canonical hashing, QASM subset parser and
  exporter, parameter binding and source diagnostics.
- Native f64 state-vector simulator with a hand-written x86-64 SSE2 assembly hot
  loop (disabled automatically on other architectures or with
  `--no-default-features`), trajectory-correct mid-circuit measurement, reset,
  one-bit classical control and seeded xoshiro256** sampling.
- Exact Clifford stabilizer backend with 100+ qubit demonstrations and
  conservative non-Clifford rejection.
- Typed Counts/Expectation/StateVector results and provenance; weighted Pauli
  estimation; exact, fixed-shot Hoeffding and predeclared-look adaptive
  Hoeffding intervals.
- Analyzer, conservative peephole compiler, line-topology routing, capability
  snapshots, planner with hard constraints, durable SQLite job ledger, bounded
  worker pool and reconciliation of ambiguous submissions.
- Local HTTP service (loopback only), PyO3 SDK, VQE workflow example, independent
  NumPy oracle, benchmarks and security tests.
- Engineering harness with a 64-task ledger, atomic evidence and verification
  profiles.

## Explicit limits

- No physical QPU, GPU, or provider execution was available or verified. Those
  tasks are marked separately; nothing in the local path silently uses them.
- The QASM subset is deliberately small: no custom gate definitions, loops,
  dynamic indices, arbitrary includes or full QASM/QIR compatibility.
- The stabilizer backend returns counts only; expectation requests use the
  state-vector backend and its memory limits.
- The planner cost model is a labeled heuristic, not a calibrated performance
  prediction. Benchmark reports carry the actual measurements and limitations.
- The HTTP server is single-user local/loopback only. Remote worker mode, TLS,
  provider billing and production deployment are out of scope for v1.
- Adaptive sampling uses a conservative Hoeffding union bound by default; it does
  not claim variance-adaptive shot savings. Research reports record this plainly.

Apache-2.0. See `LICENSE`, `SECURITY.md`, `docs/ARCHITECTURE.md`, and
`docs/reports/CERTIFICATION.md` for the evidence-based release state.
