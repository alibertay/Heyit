# Python SDK

The `qrt` wheel is a PyO3 extension that calls the same Rust core as the CLI and
HTTP service. It defaults to local simulation with a zero external-spend cap.
The package ships `py.typed` and `qrt/__init__.pyi`; run your type checker against
the installed package:

```bash
python -m pip install dist/qrt_runtime-*.whl
python -m mypy --strict your_script.py
```

## Main types

| Type | Purpose |
|---|---|
| `Circuit` | Immutable builder/parser for the QRT IR |
| `Pauli` | Observable label such as `"ZZ"` |
| `Policy` | Execution mode, budgets, objective and backend selection |
| `Runtime` | Analysis, planning, execution, features, durable jobs |
| `SampleResult` | Counts plus provenance |
| `EstimateResult` | Expectation value, interval, method and provenance |
| `QrtError` subclasses | Typed errors mirrored from the Rust `ErrorKind` taxonomy |

## Example

```python
from qrt import Circuit, Policy, QrtBackendUnavailable, Runtime

runtime = Runtime.local()
circuit = Circuit(2).h(0).cx(0, 1).measure_all()
result = runtime.sample(circuit, shots=2000, seed=42, policy=Policy())
assert set(result.counts) <= {"00", "11"}
assert result.provenance.plan_hash

plan = runtime.plan(circuit, shots=100, seed=42)
print(plan["explanation"])

try:
    runtime.sample(circuit, shots=10, policy=Policy(mode="hardware"))
except QrtBackendUnavailable:
    pass  # no hardware backend is ever invented
```

`sample`, `expect`, `plan`, `features`, `version` and durable-job operations
release the GIL while Rust executes. No Python lock or callback is held by the
core, so concurrent Python threads do not deadlock.

## Durable jobs and cancellation

`Runtime.with_store(path)` enables the durable SQLite job store and a bounded
worker pool:

```python
runtime = Runtime.with_store("jobs.sqlite")
job_id = runtime.submit(circuit, shots=500, seed=7)
record = runtime.wait_job(job_id, timeout_seconds=30)
print(record["state"], record["result"])
print(runtime.jobs(limit=10))
print(runtime.cancel(job_id))
```

`submit` on `Runtime.local()` raises `QrtStorage` because durable jobs require an
explicit store path. `cancel` is cooperative and the returned state may be
`cancellation_requested`, `cancelled`, or a terminal race result.

## Policy files

`Policy.from_file(path)` loads the same versioned `ExecutionPolicy` JSON accepted
by `qrt run --policy`. JSON uses `min_time`/`min_cost`; the CLI flag form also
accepts `min-time`/`min-cost` and normalizes it.

## Feature discovery

`runtime.features()` returns `qrt-features/1`, the same document exposed by
`qrt features` and `GET /v1/features`. It is descriptive only: unavailable
noise/MPS/GPU/provider capabilities fail closed and external execution is never
enabled by default.

## Provider dry runs

`provider_doctor`, `provider_plan` and `provider_run_offline` are credential-free.
There is no Python SDK live-submit method in this repository; owner-run live
certification is documented separately.
