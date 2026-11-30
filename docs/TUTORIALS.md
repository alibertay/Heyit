# Tested Tutorials

Every command in a `qrt-check: run` block is executed by
`tests/docs/check_docs.py` against the current binary in a clean environment
(fresh job store, no provider credentials, no server token). Commands that are
installation steps, long-running services, or owner-only live provider actions
are deliberately unmarked and are not claimed as executable here.

## Tutorial 1: Bell state and plan explanation

<!-- qrt-check: run -->
```bash
qrt analyze examples/bell.qasm
qrt plan examples/bell.qasm --shots 1024 --seed 42
qrt run examples/bell.qasm --shots 1024 --seed 42
```

The plan shows eligible/rejected candidates, resource reservation, a stable plan
hash and a human-readable decision reason. The run's counts must only contain
`00` and `11`.

## Tutorial 2: Parameters and mid-circuit semantics

<!-- qrt-check: run -->
```bash
qrt run examples/rotation.qasm --param theta=1.2 --shots 200 --seed 5
qrt run examples/teleport.qasm --shots 200 --seed 9
```

Teleportation exercises mid-circuit measurement, reset and one-bit classical
control with trajectory-per-shot semantics.

## Tutorial 3: Expectations

<!-- qrt-check: run -->
```bash
qrt estimate examples/bell_preparation.qasm --observable ZZ
qrt estimate examples/bell_preparation.qasm --observable XX --abs-error 0.1 --confidence 0.9 --max-shots 2000 --seed 7
qrt estimate examples/bell_preparation.qasm --observable ZZ --shots 256 --confidence 0.9 --seed 3
```

Exact, fixed-shot and adaptive modes are separate contracts; the interval is a
sampling interval under the declared model, not a hardware-fidelity claim.

## Tutorial 4: Durable jobs

<!-- qrt-check: run -->
```bash
qrt run examples/bell.qasm --shots 100 --seed 1
qrt jobs list --limit 5
```

`run` creates a durable job (unless `--no-store`/`QRT_STORE` redirects it). The
job record includes lifecycle events, plan hash and result provenance. Use
`qrt jobs get <id>` and `qrt jobs cancel <id>` with the printed id.

## Tutorial 5: State vector and budgets

<!-- qrt-check: run -->
```bash
qrt --no-store run examples/bell_preparation.qasm --statevector --seed 3
qrt --json --no-store run examples/bell.qasm --shots 10 --seed 3 --max-shots 100
```

State vectors are local-only. Budget violations return typed `budget` errors and
a nonzero exit code; they never truncate silently.

## Tutorial 6: Offline provider dry run

<!-- qrt-check: run -->
```bash
qrt provider doctor --config examples/providers.offline.json
qrt provider plan examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
qrt provider run-offline examples/bell.qasm --provider ibm-quantum --config examples/providers.offline.json --shots 100
```

These commands read no credentials and make no network call. `submit` without
`--arm-live` is also a dry run. Live credential phases are owner-authorized
future work in [`PROVIDERS_ONBOARDING.md`](PROVIDERS_ONBOARDING.md).

## Tutorial 7: Python parity

This tutorial requires the wheel installation from
[`QUICKSTART.md`](QUICKSTART.md). The tested SDK suite is
`python tests/sdk/test_sdk.py` and covers sampling, expectations, planning,
feature discovery, policy files, concurrent threads (GIL release) and durable
jobs.

```python
from qrt import Circuit, Runtime

runtime = Runtime.local()
circuit = Circuit(2).h(0).cx(0, 1).measure_all()
print(runtime.sample(circuit, shots=100, seed=1).counts)
print(runtime.features()["external_execution"]["enabled_by_default"])
```
