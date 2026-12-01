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
| Git commit | `da7d6cdc074d40e74d21b1a3ffc43c563472fdca` (uncommitted working tree) |
| Code tree hash | `31b02473e334ded51376c654c6529775d6db71e9db201ae1cbae9ad1c8030783` |
| Full source tree hash | `6b41616c9dc0c8bd7e3c8e594cc532c1cbd2fc59cdad723183238d3b516df3d4` |
| Package versions | numpy=2.2.6, psutil=7.2.2 |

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

Measured thread settings: [1, 2, 4, 16]; maximum observed scaling peak RSS: 260.21 MiB; maximum stabilizer 100/500/1000q peak RSS: 5.16 MiB.
Adaptive protocol confidence: 0.95 with epsilon 0.3 and max_shots 512; 99% Wilson coverage bound is retained in the raw JSON.

## Correctness and capability gates

| Gate | Result | Evidence |
|---|---|---|
| Independent oracle (NumPy/Qiskit/Stim/Aer) | 2000 unitary, 1000 Clifford, 200 dynamic; max NumPy L2 1.369e-15 | `raw/oracle_v2.json` |
| Seeded planner scenarios | 1000 cases ({'feasible': 700, 'exact-oracle': 150, 'infeasible': 80, 'stale-drift': 40, 'fault': 30}), failures 0 | `raw/hr27_planner_scenarios.json` |
| CUDA-Q local targets | status SKIPPED_ENV; targets []; p50 [] | `raw/hr27_cudaq.json` |
| Planner cache regression addressed | p50 reduction 0.813295115993392 (cache `raw/hr10_plan_cache.json`); cache-off routing overhead is retained as measured |
| CPU dispatch scalar/SSE2/AVX2/ASM | differential pass, max error 1.110e-16 | `raw/cpu_dispatch.json` |
| CPU thread scaling | 40 serial/parallel rows, checksum consistent=True | `raw/cpu_scaling.json` |
| Stabilizer 100/500/1000q | pass=True; 1000q median 528.51 ms | `raw/stabilizer.json` |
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
| statevector_prepare_4q | 12.1 us | 18.3 us |
| statevector_sample_4q | 38.5 us | 50.7 us |
| statevector_prepare_8q | 72.8 us | 72.9 us |
| statevector_sample_8q | 94.2 us | 108.1 us |
| statevector_prepare_12q | 756.4 us | 760.7 us |
| statevector_sample_12q | 1.702 ms | 3.232 ms |
| statevector_prepare_16q | 7.973 ms | 8.181 ms |
| statevector_sample_16q | 10.269 ms | 11.869 ms |
| statevector_prepare_20q | 181.240 ms | 186.914 ms |
| statevector_sample_20q | 185.249 ms | 194.837 ms |
| stabilizer_ghz_16q | 30.8 us | 33.3 us |
| stabilizer_ghz_32q | 90.3 us | 95.0 us |
| stabilizer_ghz_64q | 296.2 us | 302.1 us |
| stabilizer_ghz_100q | 849.5 us | 892.5 us |
| stabilizer_ghz_128q | 1.371 ms | 1.388 ms |
| end_to_end_bell_run | 283.2 us | 371.3 us |
| planner_20_plans | 681.8 us | 684.5 us |
| adaptive_expectation_z | 348.2 us | 490.6 us |

Kernel-mode comparison (single thread, release example; median of 7 timed calls):

| Qubits | Gate | Kernel | Median |
|---:|---|---|---:|
| 20 | 1q | scalar | 1.839 ms |
| 20 | 1q | sse2 | 0.795 ms |
| 20 | 1q | avx2 | 0.899 ms |
| 20 | 1q | asm_sse2 | 1.156 ms |
| 20 | 2q | scalar | 1.558 ms |
| 20 | 2q | sse2 | 1.548 ms |
| 20 | 2q | avx2 | 1.590 ms |
| 20 | 2q | asm_sse2 | 1.520 ms |
| 24 | 1q | scalar | 30.959 ms |
| 24 | 1q | sse2 | 12.495 ms |
| 24 | 1q | avx2 | 13.470 ms |
| 24 | 1q | asm_sse2 | 21.104 ms |
| 24 | 2q | scalar | 26.363 ms |
| 24 | 2q | sse2 | 27.671 ms |
| 24 | 2q | avx2 | 26.497 ms |
| 24 | 2q | asm_sse2 | 26.370 ms |

## Competitive observations (same source semantics, different timing scope)

| Qubits | QRT median | Aer median | QRT/Aer |
|---:|---:|---:|---:|
| 8 | 12.215 ms | 5.201 ms | 2.348x |
| 12 | 17.710 ms | 10.062 ms | 1.760x |
| 16 | 29.337 ms | 9.648 ms | 3.041x |
| 20 | 213.180 ms | 40.975 ms | 5.203x |

| Qubits | QRT stabilizer median | Stim median | QRT/Stim |
|---:|---:|---:|---:|
| 16 | 14.139 ms | 19.3 us | 732.6x |
| 32 | 11.289 ms | 17.8 us | 634.2x |
| 64 | 11.878 ms | 15.0 us | 791.9x |
| 100 | 15.102 ms | 22.6 us | 668.2x |

## CPU vs actual local GPU (end-to-end CLI bridge)

| Qubits | CPU median | GPU median | GPU speedup |
|---:|---:|---:|---:|
| 8 | 13.176 ms | 1.1062 s | 0.01x |
| 12 | 13.612 ms | 1.1732 s | 0.01x |
| 16 | 21.449 ms | 1.1459 s | 0.02x |
| 20 | 190.839 ms | 1.2227 s | 0.16x |

## Historical baseline comparison (v1 quick -> current full)

| Workload | v1 median | Current median | Ratio | Class |
|---|---:|---:|---:|---|
| statevector_prepare_4q | 6.8 us | 12.1 us | 1.772x | regression |
| statevector_sample_4q | 26.0 us | 38.5 us | 1.481x | regression |
| statevector_prepare_8q | 66.3 us | 72.8 us | 1.098x | stable |
| statevector_sample_8q | 123.9 us | 94.2 us | 0.760x | improvement |
| statevector_prepare_12q | 1.437 ms | 756.4 us | 0.526x | improvement |
| statevector_sample_12q | 2.263 ms | 1.702 ms | 0.752x | improvement |
| statevector_prepare_16q | 16.661 ms | 7.973 ms | 0.479x | improvement |
| statevector_sample_16q | 18.921 ms | 10.269 ms | 0.543x | improvement |
| stabilizer_ghz_16q | 342.9 us | 30.8 us | 0.090x | improvement |
| stabilizer_ghz_32q | 1.644 ms | 90.3 us | 0.055x | improvement |
| stabilizer_ghz_64q | 9.052 ms | 296.2 us | 0.033x | improvement |
| stabilizer_ghz_100q | 37.627 ms | 849.5 us | 0.023x | improvement |
| end_to_end_bell_run | 241.6 us | 283.2 us | 1.172x | regression |
| planner_20_plans | 259.1 us | 681.8 us | 2.631x | regression |
| adaptive_expectation_z | 146.3 us | 348.2 us | 2.379x | regression |

Regressions above the predeclared 1.10x threshold: 5.

## Threshold validation

| Check | Result | Detail |
|---|---|---|
| oracle-counts | PASS | `{"clifford": 1000, "dynamic": 200, "unitary": 2000}` |
| oracle-numpy-qiskit-l2 | PASS | `{"limit": 1e-10, "numpy": 1.3685297503223546e-15, "qiskit": 1.3685297503223546e-15}` |
| oracle-stim-l2 | PASS | `{"limit": 1e-05, "value": 1.7114271261167714e-08}` |
| oracle-dynamic-tvd | PASS | `{"limit": 0.12, "value": 0.04400000000000001}` |
| cudaq-local-target | PASS | `{"reason": "CUDA-Q bridge is not configured; optional external-engine measurement was not claimed.", "skipped_env": true, "status": "SKIPPED_ENV"}` |
| planner-scenarios | PASS | `{"categories": {"exact-oracle": 150, "fault": 30, "feasible": 700, "infeasible": 80, "stale-drift": 40}, "failure_count": 0, "limit": 1000, "scenario_count": 1000, "status": "PASS"}` |
| planner-cache-addressed-regression | PASS | `{"checks": {"adaptive_not_regressed_gt_10pct": true, "bell_not_regressed_gt_10pct": true, "cache_bytes_bounded": true, "cache_entries_bounded": true, "cache_on_hits_positive": true, "cache_on_misses_bounded": true, "c...` |
| cpu-dispatch-differential | PASS | `{"cases": 232, "limit": 1e-12, "max_abs_error": 1.1102230246251565e-16, "pass": true}` |
| cpu-scaling-parity | PASS | `{"checksum_consistent_across_threads": true, "pass": true, "rows": 40}` |
| stabilizer-tractable-large | PASS | `{"latency_limit_ms": 1500.0, "median_ms_1000q": 528.5135, "pass": true, "peak_rss_1000q": 5410816, "qubits_present": [100, 500, 1000], "required_qubits": [100, 500, 1000], "rss_limit": 67108864}` |
| gpu-real-parity | PASS | `{"cases": 21, "device_note": "GPU device=NVIDIA GeForce RTX 4060 Laptop GPU", "max_component_error": 2.220446049250313e-16, "max_phase_l2": 4.967249742063608e-16, "passed": true}` |
| distributed-two-process-tls | PASS | `{"physical_multi_host": false, "results": 10, "topology": "two loopback worker OS processes over TLS/mTLS; coordinator separate process/state"}` |
| distributed-gpu-routing | PASS | `{"gpu_available": true, "phase_l2": 8.326672684688674e-17, "status": "PASS"}` |
| providers-offline | PASS | `{"failures": 0, "live_calls_made": false, "tests_run": 39}` |
| providers-no-egress | PASS | `{"checks": ["ibm-doctor-no-network", "braket-doctor-no-network", "ibm-quantum-plan-offline-no-network", "aws-braket-plan-offline-no-network", "live-submit-refused-before-network"], "ok": true}` |
| qir-subset | PASS | `{"checks": ["pyqir-ll-bc-parity", "unsupported-intrinsic-rejected", "malformed-rejected", "control-flow-rejected", "dynamic-allocation-rejected"], "failures": []}` |
| advanced-aer-noise-mps | PASS | `{"checks": ["ideal-baseline", "depolarizing-noise", "bit-flip-analytic", "mps-ghz", "explicit-opt-in", "auto-does-not-select-advanced", "invalid-noise-model-rejected"], "failures": []}` |
| adaptive-coverage-and-proxy | PASS | `{"coverage_floor": 0.9955, "coverage_limit": 0.92, "noise_proxy_delta": 0.0017999999999999128, "noise_proxy_tolerance": 0.02}` |
| docs-commands-clean-env | PASS | `{"duration_seconds": 30.17, "failures": []}` |
| e2e-security-quality-steps | PASS | `{"e2e-test_api_parity": "PASS", "e2e-test_cli": "PASS", "e2e-test_http": "PASS", "e2e-test_workers": "PASS", "quality-clippy": "PASS", "quality-fmt": "PASS", "quality-no-default-features": "PASS", "quality-python-chec...` |

## Negative, inconclusive and honest observations

- QRT release CLI is slower than in-process Qiskit Aer on 8q (2.35x), 12q (1.76x), 16q (3.04x), 20q (5.20x); timing scopes differ (CLI startup included).
- QRT stabilizer sampling is slower than in-process Stim on 16q (732.6x), 32q (634.2x), 64q (791.9x), 100q (668.2x); this is retained as negative evidence and no Stim-parity claim is made.
- The real local GPU bridge is slower than CPU end-to-end for 8q (0.01x), 12q (0.01x), 16q (0.02x), 20q (0.16x); bridge startup/transfer dominates small circuits.
- Adaptive cost-model holdout interval coverage is 0.9090909090909091; below nominal 0.95, so it is a relative local estimator, not a hard guarantee.
- Variance-aware adaptive allocation remains feature-flagged because the measured held-out improvement did not meet the predeclared >=10% promotion gate.
- Online bandit evidence is synthetic offline replay only; the path remains disabled by default.
- Historical median regression: `statevector_prepare_4q` 1.772x slower than v1.
- Historical median regression: `statevector_sample_4q` 1.481x slower than v1.
- Historical median regression: `end_to_end_bell_run` 1.172x slower than v1.
- Historical median regression: `planner_20_plans` 2.631x slower than v1.
- Historical median regression: `adaptive_expectation_z` 2.379x slower than v1.

## Component commands and status

| Step | Status | Exit | Seconds | Log |
|---|---|---:|---:|---|
| build-release-cli | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\build-release-cli.log` |
| build-release-qrtd | PASS | 0 | 88.0 | `artifacts\benchmarks\final_v2\logs\build-release-qrtd.log` |
| build-release-examples | PASS | 0 | 0.1 | `artifacts\benchmarks\final_v2\logs\build-release-examples.log` |
| build-debug-cli | PASS | 0 | 0.2 | `artifacts\benchmarks\final_v2\logs\build-debug-cli.log` |
| build-debug-qrtd | PASS | 0 | 5.5 | `artifacts\benchmarks\final_v2\logs\build-debug-qrtd.log` |
| build-debug-examples | PASS | 0 | 0.9 | `artifacts\benchmarks\final_v2\logs\build-debug-examples.log` |
| cpu-dispatch | PASS | 0 | 1.7 | `artifacts\benchmarks\final_v2\logs\cpu-dispatch.log` |
| cpu-scaling | PASS | 0 | 5.3 | `artifacts\benchmarks\final_v2\logs\cpu-scaling.log` |
| stabilizer | PASS | 0 | 5.1 | `artifacts\benchmarks\final_v2\logs\stabilizer.log` |
| competitive-cpu | PASS | 0 | 9.3 | `artifacts\benchmarks\final_v2\logs\competitive-cpu.log` |
| cli-full-suite | PASS | 0 | 2.1 | `artifacts\benchmarks\final_v2\logs\cli-full-suite.log` |
| gpu | PASS | 0 | 54.7 | `artifacts\benchmarks\final_v2\logs\gpu.log` |
| distributed-tls | PASS | 0 | 7.5 | `artifacts\benchmarks\final_v2\logs\distributed-tls.log` |
| distributed-gpu-routing | PASS | 0 | 4.5 | `artifacts\benchmarks\final_v2\logs\distributed-gpu-routing.log` |
| distributed-fault-injection | PASS | 0 | 48.4 | `artifacts\benchmarks\final_v2\logs\distributed-fault-injection.log` |
| providers-offline | PASS | 0 | 32.1 | `artifacts\benchmarks\final_v2\logs\providers-offline.log` |
| providers-egress-trap | PASS | 0 | 11.0 | `artifacts\benchmarks\final_v2\logs\providers-egress-trap.log` |
| qir | PASS | 0 | 2.5 | `artifacts\benchmarks\final_v2\logs\qir.log` |
| advanced-sim | PASS | 0 | 4.2 | `artifacts\benchmarks\final_v2\logs\advanced-sim.log` |
| adaptive-cost-traces | PASS | 0 | 21.2 | `artifacts\benchmarks\final_v2\logs\adaptive-cost-traces.log` |
| adaptive-research | PASS | 0 | 42.6 | `artifacts\benchmarks\final_v2\logs\adaptive-research.log` |
| oracle-full | PASS | 0 | 4.2 | `artifacts\benchmarks\final_v2\logs\oracle-full.log` |
| planner-scenarios | PASS | 0 | 144.2 | `artifacts\benchmarks\final_v2\logs\planner-scenarios.log` |
| cudaq-optional | PASS | 0 | 0.1 | `artifacts\benchmarks\final_v2\logs\cudaq-optional.log` |
| planner-cache | PASS | 0 | 74.8 | `artifacts\benchmarks\final_v2\logs\planner-cache.log` |
| e2e-test_cli | PASS | 0 | 0.6 | `artifacts\benchmarks\final_v2\logs\e2e-test_cli.log` |
| e2e-test_http | PASS | 0 | 1.0 | `artifacts\benchmarks\final_v2\logs\e2e-test_http.log` |
| e2e-test_workers | PASS | 0 | 2.2 | `artifacts\benchmarks\final_v2\logs\e2e-test_workers.log` |
| e2e-test_api_parity | PASS | 0 | 1.6 | `artifacts\benchmarks\final_v2\logs\e2e-test_api_parity.log` |
| security-suite | PASS | 0 | 1.3 | `artifacts\benchmarks\final_v2\logs\security-suite.log` |
| security-fuzz | PASS | 0 | 10.6 | `artifacts\benchmarks\final_v2\logs\security-fuzz.log` |
| docs-check | PASS | 0 | 30.3 | `artifacts\benchmarks\final_v2\logs\docs-check.log` |
| quality-fmt | PASS | 0 | 0.9 | `artifacts\benchmarks\final_v2\logs\quality-fmt.log` |
| quality-workspace-tests | PASS | 0 | 363.9 | `artifacts\benchmarks\final_v2\logs\quality-workspace-tests.log` |
| quality-clippy | PASS | 0 | 9.7 | `artifacts\benchmarks\final_v2\logs\quality-clippy.log` |
| quality-python-check | PASS | 0 | 3.1 | `artifacts\benchmarks\final_v2\logs\quality-python-check.log` |
| quality-no-default-features | PASS | 0 | 3.2 | `artifacts\benchmarks\final_v2\logs\quality-no-default-features.log` |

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
