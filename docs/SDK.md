# Python SDK

The `heyit` wheel is a PyO3 extension that calls the same Rust core as the CLI and
HTTP service. It defaults to local simulation with a zero external-spend cap.
Product: **Heyit — Smart Quantum Runtime**; import `heyit` or use the compatible `qrt` namespace.

`Circuit.statevector()` accepts a fully bound unitary circuit with at most 20 qubits. It returns a new list of complex amplitudes in little-endian order and raises `QrtInvalidInput` for measurement, reset or an excessive export. A list of Python complex objects can require substantially more memory than the underlying Rust vector.
The package ships `py.typed` and `qrt/__init__.pyi`; run your type checker against
the installed package:

```bash
python -m pip install dist/heyit-*.whl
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
split_plan = runtime.plan_split(circuit, shots=100, split_shots=[40, 60], seed=42)
split_result = runtime.run_split(circuit, shots=100, split_shots=[40, 60], seed=42)
print(plan["explanation"])
print(split_result["qea_children"])  # per-child QEA records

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
print(runtime.qea(job_id))  # machine-readable QEA; no circuit/secrets by default
```

`submit` on `Runtime.local()` raises `QrtStorage` because durable jobs require an
explicit store path. `cancel` is cooperative and the returned state may be
`cancellation_requested`, `cancelled`, or a terminal race result.

## Policy files

`Policy.from_file(path)` loads the same versioned `ExecutionPolicy` JSON accepted
by `qrt run --policy`. The policy schema is version `2`. The default objective is
`balanced`; valid objectives are `balanced`, `max-performance`, `min-cost`,
`max-accuracy`, `custom` and the legacy `min-time`. `Policy(...,
allocation=..., scope=..., cost_weight=..., time_weight=..., quality_weight=...,
max_abs_error=..., min_quality_confidence=...)` exposes the same policy axes.
Allocation values are `single`, `split`, `noise-aware-split`,
`redundant-validation`, `adaptive`, `hybrid`, `failover`; scopes are `any`,
`local-only`, `qpu-only`. `Runtime.execute(..., graph={...})` and
`Runtime.plan_graph(..., graph={...})` accept the same automatic split, mixture,
redundancy, adaptive and failover options as the CLI; no child shot list or
backend id is required for automatic split. Optional Qiskit ingestion is available as
`qrt.circuit_from_qiskit(qiskit_circuit)`; the base wheel does not require
Qiskit.

## Provider dry runs and durable provider jobs

`provider_doctor`, `provider_plan` and `provider_run_offline` are
credential-free. After an offline/intercepted provider job exists, the SDK
exposes the same common runtime lifecycle used by the CLI and HTTP service:

```python
runtime.provider_reconcile(job_id)
runtime.provider_result(job_id)
runtime.provider_cancel(job_id)
runtime.provider_attempt(job_id)
```

There is no Python SDK live-submit method exposed by default in this repository;
owner-run live certification is documented separately. No provider network call
or credential read happens in these offline methods.

## Feature discovery

`runtime.features()` returns `qrt-features/1`, the same document exposed by
`qrt features` and `GET /v1/features`. It is descriptive only: unavailable
noise/MPS/GPU/provider capabilities fail closed and external execution is never
enabled by default. Feature discovery includes policy schema/objective/
allocation/scope enumerations, but it never authorizes execution.
