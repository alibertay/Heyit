# QRT - Local-First Quantum Runtime

QRT is a provider-neutral quantum execution runtime written primarily in Rust.
It parses a supported OpenQASM 3 subset or a static QIR subset, validates and
analyzes circuits, plans executions under hard budgets, runs them on local
simulators, and returns typed results with provenance. The same core is exposed
through a CLI, a Python SDK, and a versioned HTTP service.

QRT is designed to be useful without an account, cloud credentials, or a network
connection. External provider paths are explicit, disabled by default, and fail
closed when configuration or credentials are missing.

## Status

This repository contains the QRT v2 development tree. Local CPU, stabilizer,
optional Aer noise/MPS, optional CUDA, QIR import, offline provider adapters,
distributed loopback execution, adaptive research workflows, packaging, and
security tooling are implemented and covered by automated checks. Live IBM
Quantum and AWS Braket QPU execution was **not** run because no live
authorization or credentials were provided. Those two certification items are
recorded as `LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.

The harness ledger, generated status report, and evidence under `artifacts/runs`
are the source of truth for task-level completion. See:

- `harness/tasks_v2.json`
- `docs/STATUS_V2.md`
- `docs/HANDOFF_V2.md`
- `docs/reports/`
- `artifacts/reports/`

## Features

- Typed circuit IR with checked limits, canonical hashing, source diagnostics,
  parameter binding, QASM import/export, and QIR import.
- Native state-vector simulator with scalar, portable assembly, SSE2, AVX2/FMA,
  and bounded parallel kernels. Includes exact trajectory semantics for
  mid-circuit measurement, reset, and classical control.
- Exact Clifford stabilizer backend with packed tableau storage, sign-correct
  measurement, and rejection of non-Clifford operations.
- Optional Qiskit Aer noise and matrix-product-state backends.
- Optional CUDA state-vector backend through a CuPy bridge, with explicit
  capability checks and CPU/GPU parity tests.
- Pauli expectation estimation, fixed-shot and adaptive confidence intervals,
  variance-aware allocation, calibrated local cost models, and Pareto planning.
- Durable SQLite job store, worker pool, cancellation, restart recovery, and
  reconciliation of ambiguous submissions.
- Offline IBM Quantum and AWS Braket adapters built on the official SDKs, with
  real SDK object validation, strict protocol schemas, cost policies, and
  credential-reference isolation.
- Local HTTP service with loopback single-user mode and an optional TLS
  multi-user mode with tenant isolation, quotas, replay protection, and token
  rotation.
- Distributed coordinator/worker crate with mTLS, leases, fencing, durable
  queues, supervisor-managed OS processes, and CPU/GPU placement.
- Python SDK with typed stubs, GIL release, durable jobs, and feature discovery.
- Reproducible harness, independent oracles, benchmarks, fuzz/security checks,
  SBOM generation, release packaging, and checksums.

## Architecture

| Layer | Location | Responsibility |
|---|---|---|
| Core IR | `crates/qrt-core` | Circuits, expressions, gates, QASM, analysis, errors, limits |
| Simulators | `crates/qrt-sim` | State vector, stabilizer, sampling, estimation kernels |
| Engine | `crates/qrt-engine` | Registry, planner, execution, jobs, providers, adaptive research |
| CLI/HTTP | `crates/qrt-cli` | `qrt` binary, JSON envelopes, HTTP API, TLS/auth |
| Python SDK | `crates/qrt-python` | PyO3 extension exposed as `qrt` |
| Distributed | `crates/qrt-distributed` | Coordinator, workers, supervisor, mTLS protocol |
| Provider bridge | `python/qrt_providers` | Pinned IBM/Braket SDK adapters and offline certification |
| Tools/oracles | `python/`, `tests/` | QIR, Aer, GPU bridges, oracles, benchmarks, security tests |
| Harness | `harness/` | Roadmap ledger, profiles, evidence, resumable checks |

## Requirements

- Rust 1.85 or newer.
- Python 3.9 or newer for the SDK and optional bridges.
- Optional: an NVIDIA GPU with a working CuPy CUDA runtime for the GPU backend.
- Optional: the pinned tool environment for Aer, Stim, QIR, IBM, and Braket
  integration tests. See `requirements-tools.lock`.

The core CLI does not require Python, CUDA, Qiskit, or Braket.

## Quick Start

Build the release CLI:

```bash
cargo build --release -p qrt-cli
./target/release/qrt doctor
./target/release/qrt features
```

On Windows PowerShell:

```powershell
cargo build --release -p qrt-cli
.\target\release\qrt.exe doctor
.\target\release\qrt.exe features
```

Analyze, plan, and run a Bell circuit:

```bash
qrt analyze examples/bell.qasm
qrt plan examples/bell.qasm --shots 1000 --seed 42
qrt run examples/bell.qasm --shots 1000 --seed 42
qrt run examples/bell.qasm --shots 1000 --seed 42 --statevector
```

Estimate an observable:

```bash
qrt estimate examples/bell_preparation.qasm --observable ZZ
qrt estimate examples/bell_preparation.qasm --observable ZZ \
  --abs-error 0.05 --confidence 0.95 --max-shots 2000 --seed 7
```

All commands support `--json`, which emits a versioned envelope:

```json
{"ok": true, "schema": "qrt-cli/1", "data": {}}
```

Errors use the same schema and typed exit codes. Use `qrt --help` or
`docs/COMMANDS.md` for the complete command reference.

## Python SDK

Build and install the wheel in an isolated environment:

```bash
python -m pip install "maturin>=1.7,<2"
python -m maturin build --release --out dist
python -m pip install --force-reinstall dist/qrt_runtime-*.whl
```

Example:

```python
from qrt import Circuit, Policy, Runtime

runtime = Runtime.local()
bell = Circuit(2).h(0).cx(0, 1).measure_all()
result = runtime.sample(bell, shots=1000, seed=42, policy=Policy())

print(result.counts)
print(result.provenance.plan_hash)
print(runtime.features()["external_execution"])
```

Durable jobs require an explicit store:

```python
runtime = Runtime.with_store("jobs.sqlite")
job_id = runtime.submit(bell, shots=500, seed=7)
record = runtime.wait_job(job_id, timeout_seconds=30)
print(record["state"])
print(runtime.cancel(job_id))
```

See `docs/SDK.md` and the typed stubs in `python/qrt/__init__.pyi`.

## HTTP Service

Start a bounded loopback service:

```bash
qrt serve --listen 127.0.0.1:8080
```

Multi-user TLS mode requires a server certificate, key, and an auth config with
tenant token digests:

```bash
qrt serve --listen 127.0.0.1:8443 \
  --tls-cert server.pem --tls-key server.key \
  --auth-config auth.json --state-dir .qrt/server
```

Non-loopback binding fails closed unless `--allow-remote`, TLS, and auth config
are all supplied. Endpoints include `/v1/version`, `/v1/features`,
`/v1/backends`, `/v1/analyze`, `/v1/plan`, `/v1/jobs`, `/v1/providers`, and
`/v1/worker/status`. See `docs/HTTP_SERVICE.md` for schemas, quotas, token
rotation, and the security test matrix.

## Backends

| Backend | Selection | Notes |
|---|---|---|
| State vector | default local | Exact f64 simulation; memory and qubit caps apply |
| Stabilizer | automatic for Clifford-only circuits | Counts only; rejects non-Clifford gates |
| Aer noise | `--backend local-aer-noise` | Requires pinned Qiskit Aer bridge and explicit approximation opt-in |
| Aer MPS | `--backend local-aer-mps` | Approximate; bond-dimension limits apply |
| CUDA state vector | `--backend local-gpu-statevector` | Real GPU bridge only; no silent CPU fallback |

Optional backends require the pinned tool environment and are never selected
silently. Use `qrt backends list --json` and `qrt features` to inspect what is
available on the current machine. Set `QRT_TOOLS_PYTHON`, `QRT_ADVANCED_PYTHON`,
`QRT_GPU_PYTHON`, or `QRT_QIR_PYTHON` to point at an interpreter with the
corresponding optional packages.

QIR import accepts a documented static subset:

```bash
qrt analyze --qir path/to/circuit.ll
qrt run --qir path/to/circuit.ll --shots 100
```

## Providers

IBM Quantum and AWS Braket adapters are implemented against the official pinned
SDKs. Offline fixture discovery, planning, transpilation, and execution are
credential-free:

```bash
qrt provider doctor --config examples/providers.offline.json
qrt provider plan examples/bell.qasm --provider ibm-quantum \
  --config examples/providers.offline.json --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum \
  --config examples/providers.offline.json --shots 100
```

`qrt provider submit` is a dry run by default. A real live submission requires
an owner authorization document, an explicit `--arm-live` flag, credentials in
the environment, an allowlisted device, and a positive cost ceiling. QRT never
creates S3 buckets and never retries an ambiguous submission with a fresh
client token. The agent/release workflow does not run live provider calls.

See `docs/spec/PROVIDERS.md` and `docs/PROVIDERS_ONBOARDING.md`.

## Distributed Execution

`qrt-distributed` provides a TLS/mTLS coordinator and worker topology with
separate OS processes, durable queues, leases, fencing tokens, heartbeats,
health endpoints, and optional GPU placement.

Build and generate local development certificates:

```powershell
cargo build -p qrt-distributed
.\target\debug\qrtd.exe certgen --out .\qrtd-dev-pki --workers 2
```

Start a coordinator and supervised workers as documented in
`docs/DEPLOYMENT.md`. The verified topology is loopback-only, two worker
processes, with independent state directories; physical multi-host WAN
deployment is not certified.

## Harness and Verification

The repository uses an evidence-driven harness:

```bash
python harness/run.py doctor
python harness/run.py validate-ledger
python harness/run.py next
python harness/run.py task --task <TASK_ID>
python harness/run.py verify --profile quick
python harness/run.py verify --profile release-v1
python harness/run.py report
```

DONE tasks require recorded commands, exit codes, log hashes, and evidence
under `artifacts/runs/`. The v2 ledger contains 59 mandatory tasks and 2
live-exempt provider certifications.

Common test commands:

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --exclude qrt-python --all-targets -- -D warnings
cargo check -p qrt-python
python tests/sdk/test_sdk.py
python tests/e2e/test_cli.py
python tests/e2e/test_http.py
python tests/security/security_suite.py
```

## Repository Layout

```text
crates/          Rust workspace: core, simulators, engine, CLI, SDK, distributed
python/          Python SDK glue, provider bridge, QIR/Aer/GPU workers
tests/           Oracles, backends, providers, distributed, security, e2e, release
harness/         v2 task ledger, profiles, checks, and self-tests
docs/            User guides, specifications, architecture, reports, roadmap
examples/        QASM circuits, policy/provider configs, SDK example
scripts/         Release, security, distributed, and packaging helpers
artifacts/       Curated reports/benchmarks plus local evidence directories
```

## Documentation

- `docs/QUICKSTART.md` - first run and basic examples
- `docs/COMMANDS.md` - CLI command reference
- `docs/SDK.md` - Python SDK and durable jobs
- `docs/HTTP_SERVICE.md` - HTTP API, TLS, multi-user auth
- `docs/DEPLOYMENT.md` - distributed coordinator/worker deployment
- `docs/spec/` - IR, QIR, provider, policy, and result contracts
- `docs/COMPATIBILITY.md` - supported input and version matrix
- `docs/LIMITATIONS.md` - explicit product limits
- `docs/reports/` - verification, benchmark, security, GPU, and research reports
- `docs/HANDOFF_V2.md` - current implementation state and continuation notes

## Security and Limitations

- Local simulation is the default. External execution is disabled by default
  with a zero external-spend cap.
- Provider credentials are referenced by environment-variable name only. Secret
  values, private keys, generated PKI, and live receipts must never be committed.
- Unsupported optional backends and missing provider configuration produce typed
  errors; hardware paths never silently fall back to simulation.
- The verified distributed topology is loopback, not physical multi-host WAN.
- Live IBM/Braket QPU execution is not verified in this repository.
- The supported QASM/QIR subsets are deliberately bounded and reject unsupported
  constructs instead of guessing.
- Benchmark regressions and negative findings are preserved in the reports
  rather than hidden.

Report vulnerabilities according to `SECURITY.md`. Do not open a public issue
containing credentials, private keys, or provider receipts.

## License

Apache-2.0. See `LICENSE` and `NOTICE`.
