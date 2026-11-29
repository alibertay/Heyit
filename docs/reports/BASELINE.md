# Baseline Performance Report

Generated from an actual release build on the host below. Raw data:
`artifacts/benchmarks/raw/quick.json` and summary:
`artifacts/benchmarks/summary/quick.json` (run 2026-11-29T10:23:50Z).

## Environment and protocol

- OS: Windows, x86_64; 16 logical CPUs; Rust/Cargo 1.85.0; QRT 0.1.0;
  assembly kernel enabled; RNG `qrt-xoshiro256starstar-splitmix64-v1`.
- Release profile (`opt-level=3`, thin LTO). For each workload: at least one
  warmup, then 5–10 timed repetitions (16-qubit state-vector cases use 1 warmup
  and 3 timed repetitions). Reported values are medians; p95 is descriptive for
  these small sample counts.
- Laptop power/thermal state is uncontrolled. These are local systems timings, not
  quantum advantage or provider performance.

## Results (seconds)

| Workload | Median | p95 |
|---|---:|---:|
| statevector prepare 4q | 0.000007 | 0.000008 |
| statevector sample 4q | 0.000025 | 0.000028 |
| statevector prepare 8q | 0.000066 | 0.000078 |
| statevector sample 8q | 0.000106 | 0.000134 |
| statevector prepare 12q | 0.001395 | 0.001428 |
| statevector sample 12q | 0.002345 | 0.003878 |
| statevector prepare 16q | 0.016610 | 0.022717 |
| statevector sample 16q | 0.019915 | 0.023222 |
| stabilizer GHZ 16q / 10 shots | 0.000353 | 0.000367 |
| stabilizer GHZ 32q / 10 shots | 0.001697 | 0.001729 |
| stabilizer GHZ 64q / 10 shots | 0.009196 | 0.014565 |
| stabilizer GHZ 100q / 10 shots | 0.032264 | 0.036674 |
| end-to-end Bell plan+run 1000 shots | 0.000258 | 0.000307 |
| planner 20 pure plans | 0.000281 | 0.000404 |
| adaptive Z estimate (H, eps=0.1, conf=0.9) | 0.000317 | 0.000546 |

The state-vector sample rows simulate terminal sampling after one evolution where
eligible; they are not per-shot arbitrary-circuit costs. The stabilizer rows use
a 100-qubit GHZ circuit with 10 shots and include measurement updates. The
adaptive row uses a one-qubit H circuit and the conservative Hoeffding schedule.

## Interpretation and limitations

- The checker does not establish planner-accuracy claims; estimates are heuristic
  and labeled with uncertainty.
- No GPU, QPU, multi-host or provider measurements exist in this environment.
- No comparison against Qiskit is claimed; Qiskit is not installed and the
  independent NumPy oracle is the mandatory correctness baseline.
- The corpus is small and deterministic. Do not extrapolate absolute numbers to
  other hardware. Re-run on the target machine for decisions.

Reproduce:

```bash
cargo run --release -q -p qrt-cli -- benchmark --suite quick \
  --output artifacts/benchmarks/raw/quick.json
python tests/oracle/oracle.py --count 1000 --seed 20261128 --cli target/debug/qrt
```
