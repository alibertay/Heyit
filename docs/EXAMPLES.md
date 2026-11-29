# Examples and Tutorials

All commands run from the repository root after `cargo build -p qrt-cli`
(or use the release binary). The local path never contacts a provider.

## 1. Bell sampling

```bash
qrt run examples/bell.qasm --shots 10000 --seed 42
```

Actual output from this environment (seed 42):

```text
job: job-...
backend: local-statevector (simulator)
seed: Some(42)
shots: 10000
00 5019
11 4981
```

Use `--json` for the typed counts/provenance envelope and `--no-store` to avoid
creating a durable job record.

## 2. Analyze and plan without executing

```bash
qrt analyze examples/bell.qasm --json
qrt plan examples/bell.qasm --shots 10000 --seed 42
```

The plan explains candidate eligibility/rejection, estimates, reservation and a
stable plan hash. `plan` creates no job. The expected Bell sample space is only
`00`/`11`; the planner never silently strips measurements.

## 3. Expectations and adaptive sampling

```bash
qrt estimate examples/bell_preparation.qasm --observable "0.5*ZZ+0.5*XX"
qrt estimate examples/bell_preparation.qasm --observable ZZ --abs-error 0.02 --confidence 0.95 --max-shots 50000
```

The first is exact (`value=1`, method `exact_state_vector`). The second uses the
conservative predeclared-look Hoeffding bound. For a deterministic Bell-correlated
outcome the bound can require the maximum shot budget; `stop_reason` states
whether the target was reached or the cap was hit. The interval covers sampling
variation under the declared execution model, not hardware fidelity.

## 4. Parameter binding and mid-circuit semantics

```bash
qrt run examples/rotation.qasm --param theta=1.2 --shots 1000 --seed 5
qrt run examples/teleport.qasm --shots 1000 --seed 9
```

For `rotation.qasm`, the seed makes local sampling reproducible. Teleportation
uses mid-circuit measurement, reset/conditionals and feed-forward; QRT executes
trajectory-per-shot semantics rather than incorrectly reusing a single terminal
distribution.

## 5. Python SDK

```bash
python -m maturin build --release --out dist
python -m pip install dist/qrt_runtime-*.whl
python examples/vqe.py
```

Actual VQE tail from this environment:

```text
final theta=-2.232016086 expectation=-0.701661892532 exact_ref=-0.701661892532
final=-0.701661892532 exact_minimum=-0.707106781187 gap=0.005445
VQE example completed with exact-reference agreement.
```

The example falls back to `qrt estimate` if the wheel is not installed.

## 6. Durable jobs and cancellation

```bash
qrt run examples/bell.qasm --shots 1000 --seed 42
qrt jobs list --json
qrt jobs get <job-id> --json
qrt jobs cancel <job-id>
```

Cancellation of a terminal job is rejected; cancellation of queued/running work is
best-effort and distinguished from success in the lifecycle events. A process
restart classifies in-flight work as `submission_unknown`; queued jobs are
preserved but not automatically resumed by this local release.

## 7. Local HTTP service

```bash
qrt serve --listen 127.0.0.1:8080 --workers 2
curl -s http://127.0.0.1:8080/healthz
curl -s -X POST http://127.0.0.1:8080/v1/jobs \
  -H 'Content-Type: application/json' \
  -d '{"qasm":"OPENQASM 3.0; include \"stdgates.inc\"; qubit[2] q; bit[2] c; h q[0]; cx q[0], q[1]; c = measure q;","shots":1000,"seed":42}'
```

The service is single-user loopback only. Non-loopback binding is refused; no
remote/TLS mode is enabled.

## 8. Benchmarks

```bash
cargo run --release -p qrt-cli -- benchmark --suite quick --output artifacts/benchmarks/raw/quick.json
```

Reports include actual samples, median/p95, environment facts and limitations.
They do not claim quantum advantage.
