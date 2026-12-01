# Examples and Tutorials

Product: **Heyit — Smart Quantum Runtime**. Commands run from the repository root
after `cargo build -p qrt-cli`. The default local path never contacts a provider
and never requires credentials.

## 1. Bell sampling

<!-- qrt-check: run -->
```bash
qrt --json --no-store run examples/bell.qasm --shots 10000 --seed 42
```

The only expected outcomes are `00` and `11`. Counts are reproducible per seed on
the local statevector backend; provenance records the selected backend, seed and
plan hash.

## 2. Pure plan and explanation

<!-- qrt-check: run -->
```bash
qrt --json --no-store plan examples/bell.qasm --shots 10000 --seed 42
```

`plan` creates no durable job, reserves no money and performs no provider network
call. The response includes the backend/method, objective, allocation, scope,
decision trace, alternatives, baseline comparison and stable plan hash.

## 3. All policy objectives

```bash
qrt --no-store --json plan examples/bell.qasm --objective balanced
qrt --no-store --json plan examples/bell.qasm --objective max-performance
qrt --no-store --json plan examples/bell.qasm --objective min-cost
qrt --no-store --json plan examples/bell.qasm --objective max-accuracy
qrt --no-store --json plan examples/bell.qasm --objective custom \
  --cost-weight 0.2 --time-weight 0.3 --quality-weight 0.5
qrt --no-store --json plan examples/bell.qasm --backend local-stabilizer
```

`MANUAL` backend selection is orthogonal to the objective but never bypasses a
hard scope, mode, budget or availability constraint. `LOCAL_ONLY` and `QPU_ONLY`
are hard scope filters; in this credential-free tree a `QPU_ONLY` simulation
request is a typed refusal.

## 4. Explicit split

```bash
qrt --no-store --json plan examples/bell.qasm --shots 100 --seed 5 \
  --allocation split --split-shots 40,50,10
qrt --no-store --json run examples/bell.qasm --shots 100 --seed 5 \
  --allocation split --split-shots 40,50,10
```

Every child executes the complete circuit with its own deterministic seed
stream. The split must conserve exactly 100 requested shots; mismatched totals
and statevector splits are typed refusals.

## 5. Expectations and adaptive sampling

<!-- qrt-check: run -->
```bash
qrt estimate examples/bell_preparation.qasm --observable 0.5*ZZ+0.5*XX
qrt estimate examples/bell_preparation.qasm --observable ZZ --abs-error 0.02 --confidence 0.95 --max-shots 50000
```

The first is exact (`method=exact_state_vector`). The second uses a conservative
predeclared-look bound. A deterministic Bell-correlated outcome may hit the shot
cap; `stop_reason` distinguishes target attainment from `max_shots_reached`.
Sampling intervals cover sampling variation under the declared execution model,
not hardware fidelity.

## 6. Parameter binding and mid-circuit semantics

<!-- qrt-check: run -->
```bash
qrt --no-store --json run examples/rotation.qasm --param theta=1.2 --shots 1000 --seed 5
qrt --no-store --json run examples/teleport.qasm --shots 1000 --seed 9
```

`teleport.qasm` uses mid-circuit measurement, reset/conditionals and feed-forward;
the runtime executes trajectory-per-shot semantics and never splits a dynamic
circuit into fragments.

## 7. Actual local GPU selection

```bash
qrt --no-store --json run examples/ghz.qasm --shots 32 --seed 7 \
  --backend local-gpu-statevector
```

This is a real CuPy/CUDA execution on the verified RTX host, through the
persistent worker. If the bridge, driver or device is absent it fails closed with
a typed error; no CPU result is labelled GPU. Automatic routing keeps the
measured CPU choice in the measured range because no warm GPU win was observed
there.

## 8. Compatible local multi-engine jobs

```bash
qrt --no-store --json run examples/ghz.qasm --shots 64 --seed 7 --backend local-statevector
qrt --no-store --json run examples/ghz.qasm --shots 64 --seed 7 --backend local-stabilizer
qrt --no-store --json run examples/ghz.qasm --shots 64 --seed 7 --backend local-aer-statevector
```

Native, stabilizer and Aer produce the same GHZ support for this Clifford case.
Cross-engine parity tests compare statevectors at f64 tolerance; shot-level
counts are not asserted equal across independent RNGs.

## 9. Heterogeneous mixture and refusal

```bash
python examples/heterogeneous_mixture.py
```

The example runs an ideal stratum and an explicit depolarizing Aer stratum,
keeps both strata separate, then forms only a declared fixed-weight mixture. It
prints the mixture's invalid-outcome probability and refuses to call the mixture
ideal truth or to infer fidelity/total error from Bell counts. A heterogeneous
hardware mixture is `sum(w_i P_i)`, not the ideal distribution.

## 10. Qiskit input

```bash
python -m maturin build --release --out dist
python -m pip install dist/qrt_runtime-*.whl qiskit
python examples/qiskit_input.py
```

The optional bridge converts a `qiskit.QuantumCircuit` through Qiskit's OpenQASM
3 exporter and validates logical qubit/clbit ordering and measurement mappings.
Unsupported gates/dynamic control are rejected, not approximated.

## 11. VQE and QAOA toy benchmarks

```bash
python examples/vqe.py
python examples/qaoa_toy.py
```

Both use exact local statevector expectations as a reference and assert agreement
within `1e-9`. They are small reproducibility checks of the public estimator
path, not quantum-advantage claims.

## 12. Durable jobs and QEA

```bash
qrt run examples/bell.qasm --shots 1000 --seed 42
qrt jobs list --json
qrt jobs get <job-id> --json
qrt qea <job-id> --tenant local
```

Cancellation of a terminal job is rejected as a typed race. Cancellation of
queued/running work is cooperative and is distinguished from success. After a
process restart, in-flight work is classified as unresolved/unknown rather than
blindly resubmitted.

## 13. Local HTTP service

Unmarked template (the service is long-running):

```text
qrt serve --listen 127.0.0.1:8080 --workers 2
curl -s http://127.0.0.1:8080/healthz
curl -s -X POST http://127.0.0.1:8080/v1/jobs -H 'Content-Type: application/json' \
  -d '{"qasm":"OPENQASM 3.0; include \"stdgates.inc\"; qubit[2] q; bit[2] c; h q[0]; cx q[0], q[1]; c = measure q;","shots":1000,"seed":42}'
```

Loopback single-user is the default. Multi-user TLS adds tenant isolation,
quotas, replay protection and token rotation; see `docs/HTTP_SERVICE.md`.

## 14. Benchmarks

```bash
cargo run --release -p qrt-cli -- benchmark --suite quick --output artifacts/benchmarks/raw/quick.json
python tests/bench/hr27_final.py
```

Reports preserve raw samples, medians/p95, environment facts, negative findings
and limitations. They assert no quantum advantage and no universal speedup.
