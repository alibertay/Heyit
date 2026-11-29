# Competitive CPU and GPU Observations

Status: measured on 2026-11-29; **no win requirement and no universal speedup claim**.

Raw artifacts:
- `artifacts/benchmarks/raw/cpu_competitive_v2.json`
- `artifacts/benchmarks/raw/gpu_v2.json`

## Scope caveat

QRT timings are CLI end-to-end (parse, validate, plan, execute, JSON output,
process startup). Qiskit Aer and Stim timings are in-process native engine timings
in this script; they are not a perfectly matched timing scope. The comparison is
raw baseline evidence, not a marketing benchmark. GPU bridge timings include Python
process startup and CuPy transfer/synchronization.

## QRT CPU vs Qiskit Aer state-vector (1000 shots, random circuits)

| Qubits | QRT median (s) | Aer median (s) | Ratio |
|---:|---:|---:|---:|
| 8 | 0.0183 | 0.0050 | 3.66x slower |
| 12 | 0.0502 | 0.0097 | 5.16x slower |
| 16 | 0.3467 | 0.0094 | 37x slower |
| 20 | 6.59 | 0.0318 | 207x slower |

Aer wins these end-to-end comparisons decisively in this environment. The native
QRT path must not claim a performance win. Qiskit Aer is a mature optimized engine;
QRT's current Rust 2q kernel is scalar/simple and the CLI overhead is included.

## QRT stabilizer vs Stim (GHZ, 10 shots)

| Qubits | QRT median (s) | Stim median (s) | Ratio |
|---:|---:|---:|---:|
| 16 | 0.0169 | 0.00002 | ~843x slower |
| 32 | 0.0352 | 0.00002 | ~1733x slower |
| 64 | 0.159 | 0.000022 | ~7259x slower |
| 100 | 0.523 | 0.000035 | ~14867x slower |

Stim strongly wins this scope. QRT's tableau update is a straightforward bool-vector
implementation; N04 optimization remains TODO. Results are retained as negative
evidence and no speedup is claimed.

## CPU vs actual GPU (QRT bridge, 100 shots, terminal counts)

| Qubits | CPU median (s) | GPU median (s) | GPU speedup |
|---:|---:|---:|---:|
| 8 | 0.018 | 2.291 | 0.01x |
| 12 | 0.046 | 2.560 | 0.02x |
| 16 | 0.345 | 2.316 | 0.15x |
| 20 | 6.611 | 2.468 | 2.68x |

The GPU worker is a real CuPy/CUDA path (RTX 4060 Laptop) and includes bridge
startup/transfer. Small circuits are dominated by bridge overhead; the tested
20-qubit case favored GPU. This is not a calibrated crossover or a hardware
fidelity claim. N02/N03/N04 CPU/tableau optimizations and a calibrated planner
crossover remain TODO.

## Honest conclusion

The optimized CPU dispatch, SIMD variants, parallel statevector and stabilizer
storage/sampling optimization tasks are not complete. Existing paths are retained
as the safe defaults. The next step is N02–N04 profiling/implementation, followed by
a fair paired re-run of this corpus with identical timing scopes.
