Didim zancir turar, didi boynumda.
Didim ölüm bardur, didi yolumda.
Didim bilazükçu? Didi qolumda.
Didim qorqarmusan? U didi yaq-yaq.

# Heyit — Smart Quantum Runtime

[Python SDK](PYPI.md) | `python -m pip install heyit`

Heyit is a provider-neutral quantum execution runtime with **Smart Quantum
Routing as its primary differentiator**. One typed request plans, authorizes and
executes across local CPUs, the local GPU, supported local simulators, and
explicitly configured cloud/quantum providers. The existing `qrt` CLI, Python
`qrt` package and crate identifiers remain compatible.

Local-first remains a core property: installation, the default simulation path,
the examples and the test suite need no account, cloud credential or network
connection. External execution is explicit, disabled by default and fails closed
when authorization, credentials, an allowlisted device, a fresh quote or a
positive capped budget is missing.

This tree is a **local engineering certification candidate**, not a public
release or a live-QPU certification. The authoritative HR2 task state is
generated from `harness/tasks_hr2.json` into `docs/STATUS_HR2.md`; inherited
v2/HR1 state remains in `docs/STATUS_V2.md` and `docs/STATUS_HR1.md`. The
inherited SR contract is imported and crosswalked row-for-row in
`harness/sr_crosswalk_hr2.json`. Live IBM Quantum and AWS Braket execution were
not run because no live authorization or credentials were supplied; Q19/Q20
remain `LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`. No benchmark number, provider
result or GPU label in this tree is fabricated.

## What is implemented

- Typed circuit IR, checked limits, canonical hashing, QASM subset and static QIR
  subset import, parameter binding and diagnostics.
- Native CPU statevector with scalar, SSE2, AVX2/FMA, bounded parallel and
  owner-supplied assembly kernels; exact Clifford stabilizer backend; mid-circuit
  measurement, reset and classical feed-forward trajectory semantics.
- Real local RTX 4060 GPU execution through a persistent CuPy/CUDA worker with
  bounded framed IPC, CPU parity, explicit admission and no silent fallback.
- Actual pinned Qiskit Aer statevector/counts/expectation paths plus explicit
  noise/MPS backends. CUDA-Q is an optional local extension: the HR2 final host
  configured `cudaq==0.17.0` in an isolated WSL2/Linux Python 3.12 bridge and
  executed real local `qpp-cpu` and `nvidia` fp64 targets. This is local
  simulation, not a QPU or provider claim. The pinned Windows Python 3.13 has
  no wheel and the bridge fails closed when absent.
- Versioned Smart Router policy axes: objectives `BALANCED` (default),
  `MAX_PERFORMANCE`, `MIN_COST`, `MAX_ACCURACY`, `CUSTOM` plus legacy
  `min-time`/`min-cost`; allocations `SINGLE` (default), automatic `SPLIT`,
  `NOISE_AWARE_SPLIT`, `REDUNDANT_VALIDATION`, `ADAPTIVE`, `HYBRID`, `FAILOVER`;
  and scopes `ANY`, `LOCAL_ONLY`, `QPU_ONLY`. `MANUAL` backend selection is
  orthogonal and still bound by hard constraints. Every allocation mode executes
  through the same planner, durable graph scheduler, result contract, QEA and
  CLI/SDK/HTTP surfaces.
- Whole-shot split plans with semantic identity, unique child seeds, exact shot
  conservation, validated pooling and explicit heterogeneous strata/mixtures.
- Durable jobs, cancellation, reconciliation, leases/fencing, Quantum Execution
  Analysis (QEA), bounded observation replay and tenant isolation.
- Bounded local observation learning: actual QEA observations train versioned
  per-target latency models with time-ordered validation/holdout, OOD/drift
  gates, shadow/promote/rollback/kill controls and a deterministic safety
  filter. The learner cannot add an ineligible arm, spend money or explore
  paid resources; inference is applied to an automatic SINGLE plan only when an
  explicitly promoted model passes its provenance gate.
- Intercepted pinned IBM/Braket SDK lifecycle behind one authorization/admission
  object: discovery, plan, offline fixture execution, dry-run submit, durable
  provider jobs, poll/result/cancel/reconcile. No live call in this tree.
- CLI, Python SDK and loopback/TLS HTTP service sharing the same runtime and
  schema family, plus distributed coordinator/worker processes with mTLS.
- Evidence-driven harness, independent NumPy/Qiskit/Stim/Aer oracle, final
  benchmark protocol, security/fuzz/SBOM/release packaging scripts.

Financial and scientific honesty: local simulation is free accounting; provider
fees are separate and are never inferred from zero local cost. Benchmarks are
local measurements, not quantum advantage. A heterogeneous hardware mixture is a
declared probability mixture, not ideal truth, and Bell counts do not establish
fidelity.

## Quick start

Build the CPU CLI (no Python, CUDA or provider SDK required):

```bash
cargo build --release -p qrt-cli
./target/release/qrt version
./target/release/qrt features
```

On Windows PowerShell use `.\target\release\qrt.exe`.

Bell circuit:

```bash
qrt --json --no-store run examples/bell.qasm --shots 1000 --seed 42
qrt --json --no-store plan examples/bell.qasm --shots 1000 --seed 42
```

The only expected outcomes are `00` and `11`. `plan` is pure: it creates no job,
reserves no money and performs no provider network call.

Automatic whole-shot split, no caller-supplied child list (the planner chooses
eligible local targets and exact integer slices; 100k is used in the evidence):

```bash
qrt --json --no-store run examples/bell.qasm --shots 1000 --seed 5 \
  --allocation split --min-distinct-targets 2 --max-distinct-targets 2
```

Legacy explicit whole-shot split remains available (all children execute the
complete circuit and shots must sum to `--shots`):

```bash
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 \
  --allocation split --split-shots 40,50,10
```

All seven allocation modes through the common CLI (the same graph request also
runs through `Runtime.execute`/`plan_graph` and `/v1/plan` + `/v1/jobs`):

<!-- qrt-check: run -->
```bash
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation single
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation split --min-distinct-targets 2 --max-distinct-targets 2
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation noise_aware_split --min-distinct-targets 2 --max-distinct-targets 2 --mixture-weights local-aer-noise=0.5,local-statevector=0.5 --allow-approximation --backend-option noise_model=depolarizing
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation redundant_validation --min-distinct-targets 2 --max-distinct-targets 2 --redundancy-tolerance 0.25
qrt --json --no-store run examples/bell.qasm --shots 200 --seed 5 --allocation adaptive --adaptive-epsilon 0.5 --adaptive-confidence 0.9 --adaptive-max-shots 200 --adaptive-max-batches 4
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation hybrid
qrt --json --no-store run examples/bell.qasm --shots 100 --seed 5 --allocation failover --min-distinct-targets 2 --max-distinct-targets 2
```

`NOISE_AWARE_SPLIT` returns separate declared strata/mixture weights and never
calls the result ideal truth or derives fidelity from Bell counts.
`REDUNDANT_VALIDATION` returns separate per-target results and a discrepancy
test. `ADAPTIVE` reports pilot/production shots and `TARGET_UNMET` when the cap
is reached. `HYBRID` runs typed staged bindings with a checkpoint; it does not
accept arbitrary remote code. `FAILOVER` selects an ordered alternative only for
safe undispatched work and never resubmits an ambiguous provider attempt.

Local GPU selection (fails closed if the verified bridge is absent):

```bash
qrt --json --no-store run examples/ghz.qasm --shots 32 --seed 7 \
  --backend local-gpu-statevector
```

Local multi-engine parity (native versus pinned Aer statevector):

```bash
qrt --json --no-store run examples/ghz.qasm --shots 64 --seed 7 --backend local-statevector
qrt --json --no-store run examples/ghz.qasm --shots 64 --seed 7 --backend local-aer-statevector
```

Optional CUDA-Q local targets use an isolated Linux/WSL2 Python 3.11-3.12 venv
(`pip install cudaq==0.17.0`). Point the opt-in bridge at that interpreter and
select the target explicitly; unsupported gates and unknown targets are refused:

```bash
QRT_CUDAQ_WSL_DISTRO=Ubuntu-24.04 \
QRT_CUDAQ_WSL_PYTHON="$HOME/.cache/heyit-cudaq/bin/python" \
qrt --json --no-store run examples/bell.qasm --shots 200 --seed 7 \
  --backend local-cudaq --backend-option cudaq_target=qpp-cpu
```

Use `cudaq_target=nvidia` for the actual CUDA-Q `nvidia` fp64 target. The
Windows Python 3.13 build has no CUDA-Q wheel, so this path is opt-in and
reports a typed `backend_unavailable` when the bridge is not configured.

Heterogeneous mixture/refusal demonstration:

```bash
python examples/heterogeneous_mixture.py
```

It runs an ideal local stratum and an explicit depolarizing Aer stratum, reports
each stratum separately, forms only a declared fixed-weight mixture and refuses
to call the result ideal truth or to derive fidelity from Bell counts.

Qiskit input through the optional SDK bridge:

```bash
python -m maturin build --release --out dist
python -m pip install dist/qrt_runtime-*.whl qiskit
python examples/qiskit_input.py
```

Toy VQE and QAOA reference benchmarks (exact local simulation; not advantage
claims):

```bash
python examples/vqe.py
python examples/qaoa_toy.py
```

## Python SDK

```python
from qrt import Circuit, Policy, Runtime

runtime = Runtime.local()
bell = Circuit(2).h(0).cx(0, 1).measure_all()
result = runtime.sample(bell, shots=1000, seed=42, policy=Policy())
print(result.counts, result.provenance.plan_hash)

plan = runtime.plan(bell, shots=100, seed=42)
graph = runtime.plan_graph(
    bell, shots=1000, seed=42,
    policy=Policy(allocation="split"),
    graph={"min_distinct_targets": 2, "max_distinct_targets": 2},
)
execution = runtime.execute(
    bell, shots=1000, seed=42,
    policy=Policy(allocation="split"),
    graph={"min_distinct_targets": 2, "max_distinct_targets": 2},
)
print(plan["explanation"], graph["graph"]["nodes"], execution["qea"]["distinct_targets"])
```

`Runtime.execute` accepts the same seven allocation strings and graph options
as the CLI. `Runtime.with_store(path)` enables durable jobs, cancellation and
QEA. Typed exceptions mirror the Rust error taxonomy. See `docs/SDK.md` and the
stubs in `python/qrt/__init__.pyi`.

## HTTP service

```bash
qrt serve --listen 127.0.0.1:8080
```

Loopback single-user is the zero-configuration default. Multi-user TLS requires
`--tls-cert`, `--tls-key`, `--auth-config` and a state directory; non-loopback
binding also requires `--allow-remote`. Endpoints include `/v1/version`,
`/v1/features`, `/v1/backends`, `/v1/analyze`, `/v1/plan`, `/v1/split/run`,
`/v1/jobs`, `/v1/jobs/{id}/result`, `/v1/jobs/{id}/qea`, `/v1/providers` and
`/v1/worker/status`. See `docs/HTTP_SERVICE.md`.

## Providers (owner-run live boundary)

Offline discovery, planning and fixture execution are credential-free:

```bash
qrt provider doctor --config examples/providers.offline.json
qrt provider plan examples/bell.qasm --provider ibm-quantum \
  --config examples/providers.offline.json --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum \
  --config examples/providers.offline.json --shots 100
```

`qrt provider submit` is a dry run by default. Real live use requires all of:
an owner authorization document, `--arm-live`, an allowlisted device, a
credential value referenced only by environment-variable name, a fresh
conservative quote or authorized bound, a positive capped budget, and explicit
cost consent. Braket additionally requires an existing S3 bucket/prefix; Heyit
never creates buckets. See `docs/PROVIDERS_ONBOARDING.md`,
`docs/spec/PROVIDERS.md` and `docs/spec/POLICY.md`. The repository and release
workflow make no live provider call.

## Policy examples

```bash
qrt --json --no-store plan examples/bell.qasm --objective max-accuracy
qrt --json --no-store plan examples/bell.qasm --objective custom \
  --cost-weight 0.2 --time-weight 0.3 --quality-weight 0.5
qrt --json --no-store plan examples/bell.qasm --scope local-only
qrt --json --no-store plan examples/bell.qasm --mode hardware --scope qpu-only
```

The last command is a typed refusal in this credential-free tree: QPU_ONLY is a
hard scope constraint and never falls back to a simulator.

## Distributed execution

`qrt-distributed` provides an mTLS coordinator/worker topology with separate OS
processes, durable queues, leases, fencing, heartbeats and optional GPU
placement. The verified topology is loopback with two worker processes; physical
multi-host WAN deployment is not certified. See `docs/DEPLOYMENT.md`.

## Verification

```bash
python harness/run.py doctor
python harness/run.py validate-ledger --ledger hr2
python harness/run.py verify --profile hr2-quick
python harness/run.py verify --profile hr2-execution
python harness/run.py verify --profile hr2-release
python harness/run.py report --ledger hr2
python harness/run.py validate-ledger
python harness/run.py validate-ledger --ledger hr1
python harness/run.py verify --profile release-v1
python harness/run.py verify --profile review-release
python harness/run.py report
```

Local quality gates:

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --exclude qrt-python --all-targets -- -D warnings
cargo check -p qrt-python
python tests/sdk/test_sdk.py
python tests/e2e/test_cli.py
python tests/e2e/test_http.py
python tests/security/security_suite.py
python tests/product/hr26_product.py
python tests/bench/hr27_final.py
python tests/security/hr28_public_scan.py
python scripts/release/build_release.py
python tests/release/verify_release.py
```

Remote CI is owner-managed and reported separately; this document does not claim
a green remote pipeline.

## Documentation

- `docs/QUICKSTART.md` — first run
- `docs/COMMANDS.md` — CLI reference
- `docs/SDK.md`, `docs/API.md` — SDK and schema contracts
- `docs/HTTP_SERVICE.md` — HTTP, TLS, multi-user auth
- `docs/FEATURE_MATRIX.md` — implemented / offline verified / live unverified /
  unsupported classification
- `docs/PROVIDERS_ONBOARDING.md` — owner-run IBM/Braket onboarding
- `docs/LIMITATIONS.md` — honest remaining limits
- `docs/reports/HR1_*.md`, `docs/reports/HR2_CERTIFICATION.md` - evidence summaries
- `docs/STATUS_HR2.md`, `docs/STATUS_HR1.md`, `docs/STATUS_V2.md` - generated task state
- `docs/HANDOFF_HR2.md`, `docs/HANDOFF_HR1.md` - checkpoints and continuation notes

## License

Apache-2.0. See `LICENSE` and `NOTICE`.
