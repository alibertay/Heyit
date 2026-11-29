# QRT Handoff

Final local state: **LOCAL_RELEASE_READY** (mandatory local scope).
Final release verification: `20261129T103718Z-verify-release-600e1dc2` — PASS.
Ledger: 53 DONE, 7 BLOCKED_EXTERNAL, 4 DEFERRED_EXPERIMENTAL, 0 FAILED, 0 TODO.

This is a local candidate, not a public release, tag or deployment. GPU, IBM and
Braket live execution were not available and are not claimed.

## Exact setup and verification commands

```bash
cargo build --release -p qrt-cli
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py verify --profile quick
python harness/run.py verify --profile full
python harness/run.py verify --profile release
python harness/run.py report
```

Additional executed profiles: `oracle`, `security`, `e2e`, `distributed`,
`provider-contract`, `gpu` (BLOCKED_EXTERNAL as expected), `bench`, `python`,
`packaging`.

## Run commands

```bash
target/release/qrt doctor
target/release/qrt run examples/bell.qasm --shots 10000 --seed 42
target/release/qrt estimate examples/bell_preparation.qasm --observable ZZ --abs-error 0.02 --confidence 0.95 --max-shots 50000
target/release/qrt jobs list --json
target/release/qrt serve --listen 127.0.0.1:8080 --workers 2
```

Python SDK:

```bash
python -m pip install "maturin>=1.7,<2"
python -m maturin build --release --out dist
python -m pip install --force-reinstall dist/qrt_runtime-*.whl
python examples/vqe.py
```

## Architecture

`qrt-core` → `qrt-sim` → `qrt-engine` → `qrt-cli`/`qrt-python`. See
`docs/ARCHITECTURE.md`, `docs/adr/`, and `docs/spec/`. The only assembly component
is the documented x86-64 SSE2 single-qubit hot loop; the rest is memory-safe Rust.
This is a deliberate safety decision, not a claim that the whole project is
written in assembly.

## Evidence

- `harness/tasks.json` and `artifacts/runs/<run-id>/` — per-command evidence,
  environment and logs.
- `artifacts/reports/certification.json`, `artifacts/reports/status.json`.
- `artifacts/benchmarks/raw/quick.json`, `adaptive_comparison.json`,
  `planner_evaluation.json`.
- `artifacts/release/` — local binary/wheel/checksums/SBOM (not published).
- `docs/reports/` — certification, baseline, parity/research and GPU/QIR/noise
  reports.
- `tests/oracle/` — independent NumPy simulator and deterministic corpus.

## Implemented

Typed IR/QASM subset, native state-vector and assembly kernel, exact Clifford
stabilizer, mid-circuit measurement/reset/control, sampling and expectation with
provenance, adaptive intervals, analysis/compiler/routing, capabilities, planner,
durable SQLite lifecycle, bounded workers, cancellation/timeout/reconciliation,
CLI/JSON contracts, loopback HTTP, Python wheel, typed workflow/VQE, independent
oracle, security suite, benchmarks and release packaging. See certification for
the full verified feature list.

## Known limitations and remaining work

- BLOCKED_EXTERNAL: GPU (G02/G03), IBM (Q02/Q05), Braket (Q03/Q06), provider
  conformance (Q04) and multihost (L4).
- DEFERRED_EXPERIMENTAL: density/noise adapter (S08), online planner learning
  (A06), MPS/tensor network (G04), remote TLS worker mode (D04).
- Research: adaptive sampling and planner baselines retained; noise proxy
  inconclusive; QIR not implemented.
- Workers are threads in one service process; queued jobs are not auto-resumed on
  service restart. In-flight jobs become `submission_unknown`.
- Advisory DB and Qiskit were unavailable; no clean-scan or Qiskit-parity claim.
- Linux/macOS builds were not executed; assembly kernel is x86-64 only.
- Planner estimates are heuristic; benchmark numbers are local and uncalibrated.

## Recovery

Run `python harness/run.py resume`. It validates the ledger, prints blocked chains,
the next eligible action and the last checkpoint. The roadmap contract is preserved
at `docs/ROADMAP.md`. If a service process is interrupted, restarting with the same
store classifies unfinished work and preserves terminal results; reconcile
`submission_unknown` jobs instead of blindly resubmitting.

## Recommended next experiment

Implement a cited, exact anytime-valid empirical-Bernstein confidence sequence for
weighted Pauli sampling and evaluate it against the retained fixed-N and
predeclared-look baselines at equal coverage/error, with a predeclared holdout and
honest batch/cost modeling. Also run the provider/GPU clockwork only after explicit
live authorization, spending caps and SDK pinning.
