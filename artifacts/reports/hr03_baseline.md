# HR03 Baseline and Workload Protocol

Generated (UTC): 2026-12-03T10:13:01Z
Status: **PASS**

This is a current-tree foundation baseline. It does not optimize code and does not
replace or rewrite historical reports.

## Environment and provenance

| Item | Value |
|---|---|
| Git HEAD | `97805c663f9486b7d0cbfa73179c23ec2dc7e4e3` (dirty=True) |
| Code tree hash | `2c4e19719819c5f86a1991f47337d7ad22e438760d71a8138a9b49e2fc26f17f` (330 files) |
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
| layered_8q | 8 | 1000 | 0.013703 s | 0.014135 s | 5 | True |
| layered_12q | 12 | 1000 | 0.014106 s | 0.018917 s | 5 | True |
| layered_16q | 16 | 1000 | 0.022764 s | 0.023005 s | 3 | True |
| layered_20q | 20 | 1000 | 0.188866 s | 0.197228 s | 2 | True |
| layered_23q | 23 | 100 | 0.858919 s | 0.858919 s | 1 | True |
| layered_24q | 24 | 100 | 0.009207 s | 0.009207 s | 1 | False |

CLI startup (`qrt --version`): p50 0.008365 s, p95 0.010264 s (n=8).

## Warm in-process release suite

| Workload | Median | p95 |
|---|---:|---:|
| statevector_prepare_4q | 0.000012 s | 0.000035 s |
| statevector_sample_4q | 0.000033 s | 0.000036 s |
| statevector_prepare_8q | 0.000041 s | 0.000087 s |
| statevector_sample_8q | 0.000099 s | 0.000118 s |
| statevector_prepare_12q | 0.000774 s | 0.001236 s |
| statevector_sample_12q | 0.001611 s | 0.001626 s |
| statevector_prepare_16q | 0.008101 s | 0.008149 s |
| statevector_sample_16q | 0.010336 s | 0.010582 s |
| stabilizer_ghz_16q | 0.000031 s | 0.000032 s |
| stabilizer_ghz_32q | 0.000094 s | 0.000161 s |
| stabilizer_ghz_64q | 0.000414 s | 0.000494 s |
| stabilizer_ghz_100q | 0.000853 s | 0.000857 s |
| end_to_end_bell_run | 0.000275 s | 0.000381 s |
| planner_20_plans | 0.000736 s | 0.001010 s |
| adaptive_expectation_z | 0.000263 s | 0.000360 s |

## Kernel-only (single thread, release example)

| Qubits | Gate | Kernel | Median |
|---:|---|---|---:|
| 20 | 1q | scalar | 1.846900 ms |
| 20 | 1q | sse2 | 0.789500 ms |
| 20 | 1q | avx2 | 0.751500 ms |
| 20 | 1q | asm_sse2 | 1.608500 ms |
| 20 | 1q | optimized | 0.743300 ms |
| 20 | 2q | scalar | 1.521100 ms |
| 20 | 2q | sse2 | 1.984200 ms |
| 20 | 2q | avx2 | 1.730800 ms |
| 20 | 2q | asm_sse2 | 1.525000 ms |
| 20 | 2q | optimized | 1.536800 ms |
| 24 | 1q | scalar | 31.050200 ms |
| 24 | 1q | sse2 | 14.231800 ms |
| 24 | 1q | avx2 | 14.742400 ms |
| 24 | 1q | asm_sse2 | 20.722000 ms |
| 24 | 1q | optimized | 12.360500 ms |
| 24 | 2q | scalar | 26.841700 ms |
| 24 | 2q | sse2 | 25.680100 ms |
| 24 | 2q | avx2 | 26.649400 ms |
| 24 | 2q | asm_sse2 | 25.917300 ms |
| 24 | 2q | optimized | 27.200300 ms |

Optimized-kernel repeat checksum stable: {"20q_1q": true, "20q_2q": true, "24q_1q": true, "24q_2q": true}

## Planner

| Workload | p50 | p95 | Stable identity |
|---|---:|---:|---|
| layered_8q | 0.011569 s | 0.011881 s | True |
| planner_bell_2q | 0.009506 s | 0.010411 s | True |

Plan hashes include `created_unix` and are intentionally time-bound; stability is checked on the semantic input hash and request fingerprint instead.

Warm in-process `planner_20_plans`: median 0.000736 s, p95 0.001010 s.

## Loopback service

- Cold server start: 0.036514 s
- Warm Bell job submit-to-terminal: p50 0.046521 s, p95 0.062302 s, n=5, valid=5/5.

## GPU bridge baseline

Device: NVIDIA GeForce RTX 4060 Laptop GPU, 610.91, 8188 MiB, 7956 MiB

| Workload | Shots | GPU p50 | GPU p95 | CPU companion p50 | Counts valid |
|---|---:|---:|---:|---:|---|
| layered_8q | 100 | 1.096498 s | 1.120103 s | 0.011682 s | True |
| layered_12q | 100 | 1.147583 s | 1.151347 s | 0.014541 s | True |
| layered_16q | 100 | 1.099826 s | 1.099826 s | 0.020720 s | True |
| layered_20q | 100 | 1.262364 s | 1.262364 s | 0.210064 s | True |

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
