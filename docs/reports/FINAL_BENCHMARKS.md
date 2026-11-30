# Final Benchmarks and Scientific Certification (E05)

Status: **PASS** on the working tree measured below. This report is generated from
raw JSON in `artifacts/benchmarks/final_v2/`; it does not edit the v2 ledger or promote
a release state. No provider, QPU, cloud or paid resource was used.

## Environment and provenance

| Item | Value |
|---|---|
| Host OS | Windows-11-10.0.26300-SP0 |
| CPU | AMD Ryzen 7 8845HS w/ Radeon 780M Graphics |
| Logical CPUs | 16 |
| Memory | 32062.86 MiB |
| GPU | NVIDIA GeForce RTX 4060 Laptop GPU, 8188 MiB, 610.91 |
| Rust | rustc 1.85.0 (4d91de4e4 2025-02-17) |
| Python | 3.13.1 (tags/v3.13.1:0671451, Dec  3 2024, 19:06:28) [MSC v.1942 64 bit (AMD64)] |
| Git commit | `fcee57319328da4b5d53ce200a2400762b9fa2d2` (uncommitted working tree) |
| Code tree hash | `d45d1d7e22e88fa3a81e14f149b326346f9230a5f1c2ff44e0dbe13ecbcc0a79` |
| Full source tree hash | `be60865fd50b03e0d5039badc37e0acc48ac22f34f2701a601a846e603e2fe1b` |
| Package versions | numpy=2.5.5, scipy=1.18.1, psutil=7.2.2, qiskit=2.6.2, qiskit-aer=0.18.4, qiskit-ibm-runtime=0.52.1, amazon-braket-sdk=1.128.2, amazon-braket-default-simulator=1.43.2, boto3=1.44.13, botocore=1.44.13, stim=1.16.0, cupy-cuda13x=14.2.0, pyqir=0.12.8 |

Historical v1 evidence was copied once to `artifacts/benchmarks/final_v2/historical/`
before this run (`v1_quick.json` is the preserved baseline). It was not overwritten.

## Methodology

- Release binaries were used for all performance claims; correctness/e2e scripts that
  hard-code the debug binary were run against the same working tree and are labeled as such.
- Declared seeds: `42` for performance repetition and `20261128` for randomized correctness.
- Warmups/repetitions: 1-3 warmups and 3-10 timed repetitions, depending on cost; raw samples
  and medians/p95 are retained. Tiny-N p95 is descriptive, not high-confidence.
- Tolerances: CPU f64 differential <= `1e-12`; small-unitary oracle L2 <= `1e-10`; GPU f64
  phase-aligned L2 <= `1e-9`; Stim complex64 L2 <= `1e-5`; dynamic TVD <= `0.12`.
- Competitor timings are in-process Aer/Stim; QRT timings include CLI startup and JSON I/O.
- Laptop power/thermal state is uncontrolled; no frequency pinning or host changes were made.

## Sample sizes, seeds, thread counts and memory

| Family | Sizes / cases | Shots | Warmups | Timed repetitions | Threads |
|---|---|---:|---:|---:|---|
| Competitive statevector | 8, 12, 16, 20 qubits | 1,000 | 1 | 5 (5/5/3/3) | QRT defaults; Aer in-process |
| Competitive stabilizer | 16, 32, 64, 100 qubits GHZ | 10 | 1 | 5 | QRT defaults; Stim in-process |
| Kernel modes | 20, 24 qubits, 1q/2q | n/a | 1 | 7 | 1 explicit |
| CPU scaling | 18, 20, 21, 22, 24 qubits | n/a | example warmup | 9/7/7/7/5 | 1, 2, 4, all logical |
| GPU benchmark | 8, 12, 16, 20 qubits | 100 | 2 | 5 (large: 3) | QRT defaults |
| GPU parity | 21 cases, 2-8 qubits | exact statevector | 0 | 1 per case | serial |
| Oracle | 2,000 unitary + 1,000 Clifford + 200 dynamic | 2,000 (dynamic) | n/a | 1 per case | n/a |
| Adaptive calibration | 2,000 replications per workload | 512 max | n/a | n/a | n/a |

Measured thread settings: [1, 2, 4, 16]; maximum observed scaling peak RSS: 260.15 MiB; maximum stabilizer 100/500/1000q peak RSS: 5.10 MiB.
Adaptive protocol confidence: 0.95 with epsilon 0.3 and max_shots 512; 99% Wilson coverage bound is retained in the raw JSON.

## Correctness and capability gates

| Gate | Result | Evidence |
|---|---|---|
| Independent oracle (NumPy/Qiskit/Stim/Aer) | 2000 unitary, 1000 Clifford, 200 dynamic; max NumPy L2 1.369e-15 | `raw/oracle_v2.json` |
| CPU dispatch scalar/SSE2/AVX2/ASM | differential pass, max error 1.110e-16 | `raw/cpu_dispatch.json` |
| CPU thread scaling | 40 serial/parallel rows, checksum consistent=True | `raw/cpu_scaling.json` |
| Stabilizer 100/500/1000q | pass=True; 1000q median 304.86 ms | `raw/stabilizer.json` |
| Real local GPU parity | 21 cases, max L2 4.967e-16, device GPU device=NVIDIA GeForce RTX 4060 Laptop GPU | `raw/gpu.json` |
| Distributed two-process TLS | 10 checks, topology loopback two workers, physical multi-host=False | `raw/distributed_tls.json` |
| Distributed CPU/GPU routing | PASS; phase L2 8.327e-17 | `raw/distributed_gpu.json` |
| Offline providers | 39 tests, failures=0, live calls=False | `raw/providers_offline.json` |
| QIR supported subset | ok=True, checks=5 | `raw/qir.json` |
| Aer noise/MPS | ok=True, checks=7 | `raw/advanced_sim.json` |
| Adaptive research | coverage floor 0.9955, noise-proxy delta 0.0018 | `raw/adaptive_research_summary.json` |
| Docs clean-environment commands | failures=0, stub ok=True | `raw/docs_check.json` |

## CPU benchmark: current release suite

| Workload | Median | p95 |
|---|---:|---:|
| statevector_prepare_4q | 6.8 us | 10.5 us |
| statevector_sample_4q | 21.3 us | 35.9 us |
| statevector_prepare_8q | 41.7 us | 42.0 us |
| statevector_sample_8q | 98.9 us | 107.0 us |
| statevector_prepare_12q | 770.2 us | 806.1 us |
| statevector_sample_12q | 1.715 ms | 1.730 ms |
| statevector_prepare_16q | 9.212 ms | 11.411 ms |
| statevector_sample_16q | 10.666 ms | 12.703 ms |
| statevector_prepare_20q | 177.242 ms | 191.167 ms |
| statevector_sample_20q | 187.164 ms | 199.895 ms |
| stabilizer_ghz_16q | 19.7 us | 21.4 us |
| stabilizer_ghz_32q | 55.7 us | 59.7 us |
| stabilizer_ghz_64q | 181.1 us | 182.3 us |
| stabilizer_ghz_100q | 490.1 us | 497.1 us |
| stabilizer_ghz_128q | 782.0 us | 790.1 us |
| end_to_end_bell_run | 373.1 us | 471.6 us |
| planner_20_plans | 2.573 ms | 2.648 ms |
| adaptive_expectation_z | 444.2 us | 613.5 us |

Kernel-mode comparison (single thread, release example; median of 7 timed calls):

| Qubits | Gate | Kernel | Median |
|---:|---|---|---:|
| 20 | 1q | scalar | 1.868 ms |
| 20 | 1q | sse2 | 0.736 ms |
| 20 | 1q | avx2 | 0.851 ms |
| 20 | 1q | asm_sse2 | 1.114 ms |
| 20 | 2q | scalar | 1.537 ms |
| 20 | 2q | sse2 | 1.529 ms |
| 20 | 2q | avx2 | 1.514 ms |
| 20 | 2q | asm_sse2 | 1.538 ms |
| 24 | 1q | scalar | 31.083 ms |
| 24 | 1q | sse2 | 13.262 ms |
| 24 | 1q | avx2 | 12.620 ms |
| 24 | 1q | asm_sse2 | 19.772 ms |
| 24 | 2q | scalar | 26.885 ms |
| 24 | 2q | sse2 | 27.070 ms |
| 24 | 2q | avx2 | 28.489 ms |
| 24 | 2q | asm_sse2 | 27.335 ms |

## Competitive observations (same source semantics, different timing scope)

| Qubits | QRT median | Aer median | QRT/Aer |
|---:|---:|---:|---:|
| 8 | 10.942 ms | 5.358 ms | 2.042x |
| 12 | 15.839 ms | 10.395 ms | 1.524x |
| 16 | 30.223 ms | 9.386 ms | 3.220x |
| 20 | 198.917 ms | 66.326 ms | 2.999x |

| Qubits | QRT stabilizer median | Stim median | QRT/Stim |
|---:|---:|---:|---:|
| 16 | 14.244 ms | 14.6 us | 975.6x |
| 32 | 9.192 ms | 18.0 us | 510.7x |
| 64 | 9.543 ms | 22.8 us | 418.5x |
| 100 | 10.485 ms | 39.0 us | 268.8x |

## CPU vs actual local GPU (end-to-end CLI bridge)

| Qubits | CPU median | GPU median | GPU speedup |
|---:|---:|---:|---:|
| 8 | 12.542 ms | 2.4285 s | 0.01x |
| 12 | 12.994 ms | 2.5816 s | 0.01x |
| 16 | 18.961 ms | 2.5062 s | 0.01x |
| 20 | 193.448 ms | 2.5661 s | 0.08x |

## Historical baseline comparison (v1 quick -> current full)

| Workload | v1 median | Current median | Ratio | Class |
|---|---:|---:|---:|---|
| statevector_prepare_4q | 6.8 us | 6.8 us | 1.000x | stable |
| statevector_sample_4q | 26.0 us | 21.3 us | 0.819x | improvement |
| statevector_prepare_8q | 66.3 us | 41.7 us | 0.629x | improvement |
| statevector_sample_8q | 123.9 us | 98.9 us | 0.798x | improvement |
| statevector_prepare_12q | 1.437 ms | 770.2 us | 0.536x | improvement |
| statevector_sample_12q | 2.263 ms | 1.715 ms | 0.758x | improvement |
| statevector_prepare_16q | 16.661 ms | 9.212 ms | 0.553x | improvement |
| statevector_sample_16q | 18.921 ms | 10.666 ms | 0.564x | improvement |
| stabilizer_ghz_16q | 342.9 us | 19.7 us | 0.057x | improvement |
| stabilizer_ghz_32q | 1.644 ms | 55.7 us | 0.034x | improvement |
| stabilizer_ghz_64q | 9.052 ms | 181.1 us | 0.020x | improvement |
| stabilizer_ghz_100q | 37.627 ms | 490.1 us | 0.013x | improvement |
| end_to_end_bell_run | 241.6 us | 373.1 us | 1.544x | regression |
| planner_20_plans | 259.1 us | 2.573 ms | 9.930x | regression |
| adaptive_expectation_z | 146.3 us | 444.2 us | 3.035x | regression |

Regressions above the predeclared 1.10x threshold: 3.

## Threshold validation

| Check | Result | Detail |
|---|---|---|
| oracle-counts | PASS | `{"clifford": 1000, "dynamic": 200, "unitary": 2000}` |
| oracle-numpy-qiskit-l2 | PASS | `{"limit": 1e-10, "numpy": 1.3685297503223546e-15, "qiskit": 1.3685297503223546e-15}` |
| oracle-stim-l2 | PASS | `{"limit": 1e-05, "value": 1.7114271261167714e-08}` |
| oracle-dynamic-tvd | PASS | `{"limit": 0.12, "value": 0.04400000000000001}` |
| cpu-dispatch-differential | PASS | `{"cases": 232, "limit": 1e-12, "max_abs_error": 1.1102230246251565e-16, "pass": true}` |
| cpu-scaling-parity | PASS | `{"checksum_consistent_across_threads": true, "pass": true, "rows": 40}` |
| stabilizer-tractable-large | PASS | `{"latency_limit_ms": 1500.0, "median_ms_1000q": 304.86469999999997, "pass": true, "peak_rss_1000q": 5349376, "qubits_present": [100, 500, 1000], "required_qubits": [100, 500, 1000], "rss_limit": 67108864}` |
| gpu-real-parity | PASS | `{"cases": 21, "device_note": "GPU device=NVIDIA GeForce RTX 4060 Laptop GPU", "max_component_error": 2.220513810852149e-16, "max_phase_l2": 4.967249742063608e-16, "passed": true}` |
| distributed-two-process-tls | PASS | `{"physical_multi_host": false, "results": 10, "topology": "two loopback worker OS processes over TLS/mTLS; coordinator separate process/state"}` |
| distributed-gpu-routing | PASS | `{"gpu_available": true, "phase_l2": 8.326672684688674e-17, "status": "PASS"}` |
| providers-offline | PASS | `{"failures": 0, "live_calls_made": false, "tests_run": 39}` |
| providers-no-egress | PASS | `{"checks": ["ibm-doctor-no-network", "braket-doctor-no-network", "ibm-quantum-plan-offline-no-network", "aws-braket-plan-offline-no-network", "live-submit-refused-before-network"], "ok": true}` |
| qir-subset | PASS | `{"checks": ["pyqir-ll-bc-parity", "unsupported-intrinsic-rejected", "malformed-rejected", "control-flow-rejected", "dynamic-allocation-rejected"], "failures": []}` |
| advanced-aer-noise-mps | PASS | `{"checks": ["ideal-baseline", "depolarizing-noise", "bit-flip-analytic", "mps-ghz", "explicit-opt-in", "auto-does-not-select-advanced", "invalid-noise-model-rejected"], "failures": []}` |
| adaptive-coverage-and-proxy | PASS | `{"coverage_floor": 0.9955, "coverage_limit": 0.92, "noise_proxy_delta": 0.0017999999999999128, "noise_proxy_tolerance": 0.02}` |
| docs-commands-clean-env | PASS | `{"duration_seconds": 23.75, "failures": []}` |
| e2e-security-quality-steps | PASS | `{"e2e-test_api_parity": "PASS", "e2e-test_cli": "PASS", "e2e-test_http": "PASS", "e2e-test_workers": "PASS", "quality-clippy": "PASS", "quality-fmt": "PASS", "quality-no-default-features": "PASS", "quality-python-chec...` |

## Negative, inconclusive and honest observations

- QRT release CLI is slower than in-process Qiskit Aer on 8q (2.04x), 12q (1.52x), 16q (3.22x), 20q (3.00x); timing scopes differ (CLI startup included).
- QRT stabilizer sampling is slower than in-process Stim on 16q (975.6x), 32q (510.7x), 64q (418.5x), 100q (268.8x); this is retained as negative evidence and no Stim-parity claim is made.
- The real local GPU bridge is slower than CPU end-to-end for 8q (0.01x), 12q (0.01x), 16q (0.01x), 20q (0.08x); bridge startup/transfer dominates small circuits.
- Adaptive cost-model holdout interval coverage is 0.9090909090909091; below nominal 0.95, so it is a relative local estimator, not a hard guarantee.
- Variance-aware adaptive allocation remains feature-flagged because the measured held-out improvement did not meet the predeclared >=10% promotion gate.
- Online bandit evidence is synthetic offline replay only; the path remains disabled by default.
- Historical median regression: `end_to_end_bell_run` 1.544x slower than v1.
- Historical median regression: `planner_20_plans` 9.930x slower than v1.
- Historical median regression: `adaptive_expectation_z` 3.035x slower than v1.

## Component commands and status

| Step | Status | Exit | Seconds | Log |
|---|---|---:|---:|---|
| build-release-cli | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\build-release-cli.log` |
| build-release-qrtd | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\build-release-qrtd.log` |
| build-release-examples | PASS | 0 | 0.1 | `artifacts\benchmarks\final_v2\logs\build-release-examples.log` |
| build-debug-cli | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\build-debug-cli.log` |
| build-debug-qrtd | PASS | 0 | 2.6 | `artifacts\benchmarks\final_v2\logs\build-debug-qrtd.log` |
| build-debug-examples | PASS | 0 | 0.8 | `artifacts\benchmarks\final_v2\logs\build-debug-examples.log` |
| cpu-dispatch | PASS | 0 | 1.5 | `artifacts\benchmarks\final_v2\logs\cpu-dispatch.log` |
| cpu-scaling | PASS | 0 | 5.2 | `artifacts\benchmarks\final_v2\logs\cpu-scaling.log` |
| stabilizer | PASS | 0 | 4.1 | `artifacts\benchmarks\final_v2\logs\stabilizer.log` |
| competitive-cpu | PASS | 0 | 9.1 | `artifacts\benchmarks\final_v2\logs\competitive-cpu.log` |
| cli-full-suite | PASS | 0 | 2.0 | `artifacts\benchmarks\final_v2\logs\cli-full-suite.log` |
| gpu | PASS | 0 | 111.6 | `artifacts\benchmarks\final_v2\logs\gpu.log` |
| distributed-tls | PASS | 0 | 7.8 | `artifacts\benchmarks\final_v2\logs\distributed-tls.log` |
| distributed-gpu-routing | PASS | 0 | 2.8 | `artifacts\benchmarks\final_v2\logs\distributed-gpu-routing.log` |
| distributed-fault-injection | PASS | 0 | 51.1 | `artifacts\benchmarks\final_v2\logs\distributed-fault-injection.log` |
| providers-offline | PASS | 0 | 30.5 | `artifacts\benchmarks\final_v2\logs\providers-offline.log` |
| providers-egress-trap | PASS | 0 | 11.2 | `artifacts\benchmarks\final_v2\logs\providers-egress-trap.log` |
| qir | PASS | 0 | 2.3 | `artifacts\benchmarks\final_v2\logs\qir.log` |
| advanced-sim | PASS | 0 | 4.2 | `artifacts\benchmarks\final_v2\logs\advanced-sim.log` |
| adaptive-cost-traces | PASS | 0 | 26.0 | `artifacts\benchmarks\final_v2\logs\adaptive-cost-traces.log` |
| adaptive-research | PASS | 0 | 38.8 | `artifacts\benchmarks\final_v2\logs\adaptive-research.log` |
| oracle-full | PASS | 0 | 4.5 | `artifacts\benchmarks\final_v2\logs\oracle-full.log` |
| e2e-test_cli | PASS | 0 | 0.4 | `artifacts\benchmarks\final_v2\logs\e2e-test_cli.log` |
| e2e-test_http | PASS | 0 | 0.4 | `artifacts\benchmarks\final_v2\logs\e2e-test_http.log` |
| e2e-test_workers | PASS | 0 | 2.2 | `artifacts\benchmarks\final_v2\logs\e2e-test_workers.log` |
| e2e-test_api_parity | PASS | 0 | 1.0 | `artifacts\benchmarks\final_v2\logs\e2e-test_api_parity.log` |
| security-suite | PASS | 0 | 1.0 | `artifacts\benchmarks\final_v2\logs\security-suite.log` |
| security-fuzz | PASS | 0 | 9.6 | `artifacts\benchmarks\final_v2\logs\security-fuzz.log` |
| docs-check | PASS | 0 | 23.9 | `artifacts\benchmarks\final_v2\logs\docs-check.log` |
| quality-fmt | PASS | 0 | 0.5 | `artifacts\benchmarks\final_v2\logs\quality-fmt.log` |
| quality-workspace-tests | PASS | 0 | 62.0 | `artifacts\benchmarks\final_v2\logs\quality-workspace-tests.log` |
| quality-clippy | PASS | 0 | 0.3 | `artifacts\benchmarks\final_v2\logs\quality-clippy.log` |
| quality-python-check | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\quality-python-check.log` |
| quality-no-default-features | PASS | 0 | 2.4 | `artifacts\benchmarks\final_v2\logs\quality-no-default-features.log` |

## Limitations

- One physical Windows host; Linux/macOS and physical multi-host WAN were not executed.
- GPU data is actual local RTX 4060/CuPy; f32, multi-GPU, mid-kernel cancellation and
  VRAM-ceiling OOM remain unverified.
- Distributed verification is two loopback worker OS processes with real TLS/mTLS;
  it is not a claim of physical multi-host or production operational reliability.
- Provider results are offline fixture/SDK checks only; IBM/Braket live QPU execution
  was not authorized and was not attempted. No hardware fidelity or price is claimed.
- Adaptive findings are local simulation; the anytime sequence can be conservative and
  the cost-model holdout coverage is below nominal in this run.
- Laptop thermal/power state and process startup make small timing differences noisy.

Raw data, logs and per-artifact hashes: `artifacts/benchmarks/final_v2/`.
Machine-readable run evidence: `artifacts/reports/e05_final_benchmarks.json`.
