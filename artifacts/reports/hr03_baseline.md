# HR03 Baseline and Workload Protocol

Generated (UTC): 2026-11-30T10:31:34Z
Status: **PASS**

This is a current-tree foundation baseline. It does not optimize code and does not
replace or rewrite historical reports.

## Environment and provenance

| Item | Value |
|---|---|
| Git HEAD | `beff63b222a86521f817cdf2436e73f6b8b01ae8` (dirty=True) |
| Code tree hash | `93216e277b83ea0219600a8363a897cb906673b45ecd4cc993867c8c4b410ad0` (212 files) |
| OS / arch | Windows-11-10.0.26300-SP0 / AMD64 |
| CPU | AMD Ryzen 7 8845HS w/ Radeon 780M Graphics; 16 logical CPUs |
| Memory | 33620348928 bytes total |
| GPU | NVIDIA GeForce RTX 4060 Laptop GPU, 610.91, 8188 MiB, 7956 MiB |
| Rust | rustc 1.85.0 (4d91de4e4 2025-02-17) |
| Python | Python 3.13.1 |

## Protocol

- Protocol hash: `c14f431bd7ff09f6ef6fdc35c88dc47c869d8c00c8b30733191c20b6c9f8555c`
- Seed: 42; precision: f64
- Historical guard unchanged: True
- Circuit hash method: semantic qrt plan input_hash plus SHA256 of canonical QASM text
- Interleaving: cold CLI rounds execute one sample per workload per round; planner samples are repeated per workload

## Cold CLI (fresh process, wall time)

| Workload | Qubits | Shots | p50 | p95 | n | Deterministic |
|---|---:|---:|---:|---:|---:|---|
| layered_8q | 8 | 1000 | 0.011477 s | 0.011705 s | 5 | True |
| layered_12q | 12 | 1000 | 0.013329 s | 0.014123 s | 5 | True |
| layered_16q | 16 | 1000 | 0.020216 s | 0.020387 s | 3 | True |
| layered_20q | 20 | 1000 | 0.175412 s | 0.177975 s | 2 | True |
| layered_23q | 23 | 100 | 0.851567 s | 0.851567 s | 1 | True |
| layered_24q | 24 | 100 | 0.009450 s | 0.009450 s | 1 | False |

CLI startup (`qrt --version`): p50 0.008277 s, p95 0.009809 s (n=8).

## Warm in-process release suite

| Workload | Median | p95 |
|---|---:|---:|
| statevector_prepare_4q | 0.000007 s | 0.000010 s |
| statevector_sample_4q | 0.000018 s | 0.000020 s |
| statevector_prepare_8q | 0.000042 s | 0.000042 s |
| statevector_sample_8q | 0.000097 s | 0.000112 s |
| statevector_prepare_12q | 0.000757 s | 0.000767 s |
| statevector_sample_12q | 0.001599 s | 0.001625 s |
| statevector_prepare_16q | 0.008018 s | 0.008137 s |
| statevector_sample_16q | 0.010265 s | 0.011782 s |
| stabilizer_ghz_16q | 0.000020 s | 0.000021 s |
| stabilizer_ghz_32q | 0.000057 s | 0.000058 s |
| stabilizer_ghz_64q | 0.000182 s | 0.000183 s |
| stabilizer_ghz_100q | 0.000485 s | 0.000493 s |
| end_to_end_bell_run | 0.000358 s | 0.000470 s |
| planner_20_plans | 0.001616 s | 0.001681 s |
| adaptive_expectation_z | 0.000277 s | 0.000393 s |

## Kernel-only (single thread, release example)

| Qubits | Gate | Kernel | Median |
|---:|---|---|---:|
| 20 | 1q | scalar | 1.884900 ms |
| 20 | 1q | sse2 | 0.730600 ms |
| 20 | 1q | avx2 | 0.741400 ms |
| 20 | 1q | asm_sse2 | 1.111000 ms |
| 20 | 1q | optimized | 0.752300 ms |
| 20 | 2q | scalar | 1.514300 ms |
| 20 | 2q | sse2 | 1.521400 ms |
| 20 | 2q | avx2 | 1.576100 ms |
| 20 | 2q | asm_sse2 | 2.549200 ms |
| 20 | 2q | optimized | 1.646000 ms |
| 24 | 1q | scalar | 32.650700 ms |
| 24 | 1q | sse2 | 14.621900 ms |
| 24 | 1q | avx2 | 13.037800 ms |
| 24 | 1q | asm_sse2 | 18.166800 ms |
| 24 | 1q | optimized | 13.768800 ms |
| 24 | 2q | scalar | 25.908700 ms |
| 24 | 2q | sse2 | 26.067600 ms |
| 24 | 2q | avx2 | 26.768500 ms |
| 24 | 2q | asm_sse2 | 26.707300 ms |
| 24 | 2q | optimized | 26.421100 ms |

Optimized-kernel repeat checksum stable: {"20q_1q": true, "20q_2q": true, "24q_1q": true, "24q_2q": true}

## Planner

| Workload | p50 | p95 | Stable identity |
|---|---:|---:|---|
| layered_8q | 0.011341 s | 0.012598 s | True |
| planner_bell_2q | 0.010890 s | 0.013304 s | True |

Plan hashes include `created_unix` and are intentionally time-bound; stability is checked on the semantic input hash and request fingerprint instead.

Warm in-process `planner_20_plans`: median 0.001616 s, p95 0.001681 s.

## Loopback service

- Cold server start: 0.053900 s
- Warm Bell job submit-to-terminal: p50 0.030179 s, p95 0.041198 s, n=5, valid=5/5.

## GPU bridge baseline

Device: NVIDIA GeForce RTX 4060 Laptop GPU, 610.91, 8188 MiB, 7956 MiB

| Workload | Shots | GPU p50 | GPU p95 | CPU companion p50 | Counts valid |
|---|---:|---:|---:|---:|---|
| layered_8q | 100 | 2.284633 s | 2.342602 s | 0.012486 s | True |
| layered_12q | 100 | 2.430143 s | 2.439838 s | 0.017572 s | True |
| layered_16q | 100 | 2.220350 s | 2.220350 s | 0.021795 s | True |
| layered_20q | 100 | 2.415934 s | 2.415934 s | 0.171774 s | True |
| layered_23q | 10 | 3.488842 s | 3.488842 s | 0.836121 s | True |

The GPU scope includes process startup, CUDA context, transfer and serialization. 24q non-Clifford state-vector requests are refused before allocation by the default 512 MiB local state cap; the warm suite covers 100q Clifford stabilizer separately.

## Checks

| Check | Result |
|---|---|
| cold_cli_counts_valid_and_deterministic | True |
| cold_cli_24q_typed_refusal | True |
| kernel_checksums_consistent | True |
| planner_identity_stable | True |
| warm_benchmark_completed | True |
| service_jobs_succeeded | True |
| gpu_executed_without_fallback | True |
| historical_reports_unchanged | True |

## Limitations

- One physical Windows laptop host; no host power/frequency pinning or global tuning.
- Sample counts are bounded and p95 is descriptive, not a high-confidence tail estimate.
- Cold CLI includes process startup; kernel-only timings exclude process startup but include the example's own overhead.
- GPU bridge evidence is actual local CuPy execution, not a persistent-worker or kernel-only claim.
- Historical v1/E05 reports remain byte-preserved and are not used as the HR03 baseline.

## Reproduction

```powershell
python tests/bench/hr1_baseline.py --profile quick
```

Raw evidence: `artifacts/benchmarks/hr1_baseline/raw/hr03_raw.json`.
