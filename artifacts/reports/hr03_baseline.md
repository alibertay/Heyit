# HR03 Baseline and Workload Protocol

Generated (UTC): 2026-12-01T21:11:32Z
Status: **PASS**

This is a current-tree foundation baseline. It does not optimize code and does not
replace or rewrite historical reports.

## Environment and provenance

| Item | Value |
|---|---|
| Git HEAD | `da7d6cdc074d40e74d21b1a3ffc43c563472fdca` (dirty=True) |
| Code tree hash | `d1dc15196a11599799349e2d6fd75a88788be03749028c0dbd5f08950039490f` (305 files) |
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
| layered_8q | 8 | 1000 | 0.012971 s | 0.015245 s | 5 | True |
| layered_12q | 12 | 1000 | 0.016506 s | 0.017879 s | 5 | True |
| layered_16q | 16 | 1000 | 0.023802 s | 0.026155 s | 3 | True |
| layered_20q | 20 | 1000 | 0.208200 s | 0.211091 s | 2 | True |
| layered_23q | 23 | 100 | 0.858705 s | 0.858705 s | 1 | True |
| layered_24q | 24 | 100 | 0.010718 s | 0.010718 s | 1 | False |

CLI startup (`qrt --version`): p50 0.008740 s, p95 0.011430 s (n=8).

## Warm in-process release suite

| Workload | Median | p95 |
|---|---:|---:|
| statevector_prepare_4q | 0.000007 s | 0.000010 s |
| statevector_sample_4q | 0.000019 s | 0.000020 s |
| statevector_prepare_8q | 0.000042 s | 0.000042 s |
| statevector_sample_8q | 0.000106 s | 0.000113 s |
| statevector_prepare_12q | 0.000738 s | 0.000778 s |
| statevector_sample_12q | 0.001633 s | 0.001672 s |
| statevector_prepare_16q | 0.008100 s | 0.008220 s |
| statevector_sample_16q | 0.010231 s | 0.011594 s |
| stabilizer_ghz_16q | 0.000031 s | 0.000035 s |
| stabilizer_ghz_32q | 0.000091 s | 0.000092 s |
| stabilizer_ghz_64q | 0.000299 s | 0.000302 s |
| stabilizer_ghz_100q | 0.000859 s | 0.000866 s |
| end_to_end_bell_run | 0.000304 s | 0.000413 s |
| planner_20_plans | 0.000668 s | 0.000715 s |
| adaptive_expectation_z | 0.000282 s | 0.000372 s |

## Kernel-only (single thread, release example)

| Qubits | Gate | Kernel | Median |
|---:|---|---|---:|
| 20 | 1q | scalar | 1.858900 ms |
| 20 | 1q | sse2 | 0.735700 ms |
| 20 | 1q | avx2 | 0.848600 ms |
| 20 | 1q | asm_sse2 | 1.149500 ms |
| 20 | 1q | optimized | 0.738800 ms |
| 20 | 2q | scalar | 1.529000 ms |
| 20 | 2q | sse2 | 1.525100 ms |
| 20 | 2q | avx2 | 1.524000 ms |
| 20 | 2q | asm_sse2 | 1.527600 ms |
| 20 | 2q | optimized | 1.538800 ms |
| 24 | 1q | scalar | 31.059100 ms |
| 24 | 1q | sse2 | 14.468200 ms |
| 24 | 1q | avx2 | 13.083700 ms |
| 24 | 1q | asm_sse2 | 23.502500 ms |
| 24 | 1q | optimized | 16.799300 ms |
| 24 | 2q | scalar | 27.948500 ms |
| 24 | 2q | sse2 | 27.633000 ms |
| 24 | 2q | avx2 | 27.120500 ms |
| 24 | 2q | asm_sse2 | 26.538400 ms |
| 24 | 2q | optimized | 27.435100 ms |

Optimized-kernel repeat checksum stable: {"20q_1q": true, "20q_2q": true, "24q_1q": true, "24q_2q": true}

## Planner

| Workload | p50 | p95 | Stable identity |
|---|---:|---:|---|
| layered_8q | 0.012191 s | 0.013891 s | True |
| planner_bell_2q | 0.010767 s | 0.012351 s | True |

Plan hashes include `created_unix` and are intentionally time-bound; stability is checked on the semantic input hash and request fingerprint instead.

Warm in-process `planner_20_plans`: median 0.000668 s, p95 0.000715 s.

## Loopback service

- Cold server start: 0.028065 s
- Warm Bell job submit-to-terminal: p50 0.031070 s, p95 0.046405 s, n=5, valid=5/5.

## GPU bridge baseline

Device: NVIDIA GeForce RTX 4060 Laptop GPU, 610.91, 8188 MiB, 7956 MiB

| Workload | Shots | GPU p50 | GPU p95 | CPU companion p50 | Counts valid |
|---|---:|---:|---:|---:|---|
| layered_8q | 100 | 1.153907 s | 1.153964 s | 0.013317 s | True |
| layered_12q | 100 | 1.158627 s | 1.164916 s | 0.012859 s | True |
| layered_16q | 100 | 1.049782 s | 1.049782 s | 0.020716 s | True |
| layered_20q | 100 | 1.166900 s | 1.166900 s | 0.190719 s | True |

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
