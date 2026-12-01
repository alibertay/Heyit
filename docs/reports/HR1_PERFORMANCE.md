# HR1 Performance — GPU boundaries, persistent worker, admission, native kernels and fair comparison

Status: **HR04–HR08 measured and passing on the local host**. This is local
engineering evidence, not a universal speed claim, and not live QPU/provider
certification. Generated from actual runs on 2026-11-30.

## Environment

| Item | Value |
|---|---|
| Host | Windows 11, AMD Ryzen 7 8845HS, 16 logical CPUs, 33.6 GB RAM |
| GPU | NVIDIA GeForce RTX 4060 Laptop GPU, 8,585,216,000 bytes total (~8 GiB), driver CUDA 13.3 (13030), runtime 13.2 (13020) |
| GPU free memory at probe | ~7,446,986,752 bytes |
| SDK | CuPy 14.2.0, complex128, Qiskit 2.6.2 (fallback parser only) |
| Rust | rustc/cargo 1.85.0, Windows MSVC |
| CPU features | SSE2, AVX2, FMA at runtime; default `avx2`; owner ASM retained |
| External | qiskit-aer 0.18.4, stim 1.16.0 |
| Source anchor | current dirty HR1 working tree, `beff63b222a86521f817cdf2436e73f6b8b01ae8` + HR1 changes |

Laptop power/thermal state is uncontrolled. p50/p95 with 2–7 samples are
descriptive, not high-confidence tail estimates.

## HR04 — actual GPU execution boundaries

Reproduce: `python tests/gpu/hr04_profile.py`
Evidence: `artifacts/reports/hr04_gpu_profile.json`, raw under
`artifacts/runs/hr04_gpu_profile/`.

Measured one-shot worker (process per job) and warm persistent worker over
8/12/16/20 qubits, 100 shots, seed 42, f64 parity via native CPU state vectors.

Cold one-shot wall p50: 1.093 / 1.131 / 1.090 / 1.185 s for 8/12/16/20q.
Cold medians: process+interpreter 0.143 s, module import 0.468 s (CuPy; Qiskit
is lazy), CUDA context 0.094 s, first kernel/module 0.388 s, parse ~1.5 ms,
H2D ~0.6 ms, D2H ~1.6 ms, sampling ~0.5 ms, serialization <0.1 ms.

Warm persistent parent round-trip p50: 0.092 / 0.144 / 0.100 / 0.202 s.
Warm medians: kernel/gate loop 0.117 s, parse 1.06 ms, H2D 0.20 ms, D2H 0.12 ms,
sampling 0.36 ms. The 4-byte framed IPC is a small fraction of the round trip.
The warm gate loop is dominated by Python/CuPy per-gate dispatch and device work,
not by transfer or serialization. Median cold-to-warm speedup across sizes: 9.12x.

f64 parity (phase-aligned): 8q L2 1.01e-14 / max comp 3.47e-15, 12q 1.51e-14 /
3.44e-15, 16q 1.02e-14 / 6.73e-15; tolerance 1e-9. No CPU substitution: every GPU
row is a real CuPy/CUDA complex128 execution.

## HR05 — persistent GPU worker and framed IPC

Reproduce: `python tests/gpu/hr05_persistent.py` (also runs the protocol suite).
Evidence: `artifacts/reports/hr05_persistent_gpu.json`,
`artifacts/runs/hr05_persistent_gpu/`.

- Long-lived `python/qrt_gpu/gpu_daemon.py` per selected device, one CUDA context
  per worker, lazy parent startup, 4-byte big-endian length + UTF-8 JSON frames,
  protocol version, request ids, deadlines, bounded frame/QASM/shot/qubit sizes,
  bounded parent queue, readiness `info`, idle timeout, deterministic `shutdown`,
  cooperative deadline checks between gates and parent-side worker reclamation.
- Logical state is freshly allocated per job; no Python object handle is durable
  state. One-shot `gpu_worker.py` remains the isolated compatibility path.
- Actual RTX evidence: three sequential different circuits reused the same PID
  and context id (e.g. PID 29224, context
  `29224:NVIDIA GeForce RTX 4060 Laptop GPU:...`); same-circuit repeat statevector
  difference 0.0, different-circuit difference 0.72, CPU-GPU L2 4.9e-15.
  Four concurrent requests all shared one PID/context and conserved 128 shots.
  Cancellation reclaimed and restarted the worker; kill/child-exit, idle timeout
  (new PID) and clean shutdown (PID gone) passed.
- Fault injection with a fake daemon covered duplicate response ids, malformed
  JSON, wrong response id and child exit-then-restart; all were typed
  `BackendUnavailable`/protocol failures, never a CPU fallback.
- Limitation: CUDA kernels are not preemptible. Cancellation is cooperative at
  gate boundaries or parent reclamation; it is not instantaneous mid-kernel.

## HR06 — admission, memory and crossover

Reproduce: `python tests/gpu/hr06_admission.py`
Evidence: `artifacts/reports/hr06_gpu_admission.json`,
`artifacts/runs/hr06_gpu_admission/`.

- Device identity/freshness is cached (300 s TTL); planner-time availability does
  not spawn a subprocess. Support, availability and admission are separate.
- Conservative workspace = 5x complex128 state + 64 MiB, checked against live
  free memory and an optional `QRT_GPU_MAX_WORKSPACE_MB` cap. OOM is mapped to
  typed `Budget`; missing CUDA/Python to `BackendUnavailable`.
- Admission admitted 8/16/20/22/24q on the actual device; a 32 MiB workspace cap
  rejected 20q before allocation with a typed `Budget` error. A missing Python
  executable produced `BackendUnavailable`, with no CPU-labeled GPU result.
- Larger parity: statevector phase L2 7.7e-15 (12q), 1.0e-14 (16q), 6.3e-15
  (20q); GHZ 20q/22q CPU-GPU support matched; 24q GPU-only GHZ succeeded with
  ~1.41 GB conservative workspace.
- Automatic routing is conservative. No warm GPU win was measured against the
  release native CPU in the direct 8/12/16/20/22q comparison (ratio GPU/CPU
  434x / 138x / 11.0x / 1.07x / 1.58x; CPU wins all). Therefore `QRT_GPU_AUTO=1`
  keeps the CPU in the measured range, while explicit forced GPU selection still
  works. The measured crossover for this protocol is **none** up to 22q.
- Warm repeated 20q GPU: first 1.083 s, warm median 0.199 s (5.45x); HR04
  cold/warm median is 9.12x. Both exceed the 5x startup-reduction target where
  startup dominated.
- Latency fit from warm HR04/HR06 traces: train RMSE 0.021 s, leave-one-out RMSE
  0.088 s over 20 samples; small negative coefficients are collinearity
  artifacts, not physical speedups. OOD sizes are not interpolated; admission
  caps at 24q and auto routing keeps an explicit safety factor.

## HR07 — native kernels and owner assembly

Reproduce: `python tests/bench/hr07_native_profile.py`
Evidence: `artifacts/reports/hr07_native_kernels.json`,
`artifacts/runs/hr07_native/`.

- Dispatch: scalar, SSE2, AVX2/FMA and owner ASM are all available; runtime
  detection and portable fallback checked. No AVX-512 added.
- Across 12/16/18/20/21/22q and three targets, median paired speedups:
  AVX2 vs scalar 2.48x, AVX2 vs owner ASM 1.63x. Owner ASM vs scalar median
  0.80x (ASM is memory-bound and is not the default dispatch); it is retained,
  not replaced, as required. ABI audit found owner ASM did not preserve
  XMM6–XMM15 on Windows x64; the prologue/epilogue now saves/restores them.
  Release-mode profiling showed corrupted timers before the fix and clean
  timings after; differential ASM parity still passes.
- Diagonal two-qubit fast path (CZ/CP) is applied only when the matrix is exactly
  diagonal. Paired generic-vs-fast median speedup 1.84x (p05 1.35x), parity
  ≤1e-12. Non-diagonal CX keeps the prior path; the generic path is retained.
- Gate fusion: 144→32 gates, 2.76x on the measured 16q rotation workload.
  Stabilizer: 200q GHZ gate construction ~0.13 ms, 100 shots ~0.044 s.
  Sampling: 20q 1000-shot total 0.097 s vs 0.089 s state prep (bridge-visible
  tail estimate). Misaligned 20q ASM stride-1: 1.15 ms, checksum recorded.
- Serial vs default-thread checksums match for all 90 compared rows; maximum
  measured parallel speedup 2.74x.
- `cargo test -p qrt-sim --test hr07_kernels` (7/7),
  `cargo test -p qrt-sim --no-default-features`, and
  `cargo clippy -p qrt-sim --all-targets -- -D warnings` pass. Miri/ASan/TSan
  are unavailable for stable MSVC `global_asm`/target-feature intrinsics and are
  disclosed, not claimed.

## HR08 — fair native vs external simulator comparison

Reproduce: `python tests/bench/hr08_fair_compare.py`
Evidence: `artifacts/reports/hr08_fair_benchmark.json`, raw under
`artifacts/runs/hr08_fair/`.

In-process QRT runtime (`hr08_runner`) vs in-process Aer (statevector, double,
one thread) vs in-process Stim (Clifford sampler). Same logical QASM, shots,
seed, one thread; prepare/compile once, repeated execution timed; cold CLI and
cold external process startup recorded separately.

| Workload | QRT p50 | Aer p50 | Stim p50 | QRT/Aer (95% bootstrap) |
|---|---:|---:|---:|---|
| Bell 2q | 0.361 ms | 3.341 ms | 3.022 ms | 0.108 [0.095, 0.128] |
| Clifford 12q | 1.233 ms | 9.258 ms | 2.499 ms | 0.133 [0.119, 0.176] |
| Clifford 16q | 7.852 ms | 18.919 ms | 2.825 ms | 0.415 [0.394, 0.439] |
| GHZ 20q | 41.193 ms | 41.908 ms | 1.608 ms | 0.983 [0.814, 1.081] |
| Non-Clifford 12q | 1.307 ms | 6.574 ms | unsupported | 0.199 [0.133, 0.232] |
| Non-Clifford 16q | 8.106 ms | 19.317 ms | unsupported | 0.420 [0.378, 0.455] |
| Non-Clifford 20q | 128.695 ms | 64.689 ms | unsupported | 1.989 [1.715, 2.107] |

Ratio <1 means QRT faster in this run. QRT wins the 2q/12q/16q cases against
Aer; Aer wins the 20q cases (GHZ is close, non-Clifford is clearly faster). Stim
wins every supported Clifford row because it is a specialized sampler. Peak working set includes each persistent process's
interpreter/import baseline: QRT 5–39 MB vs Aer ~163–184 MB and Stim ~36 MB.
Real GPU rows: GHZ 20q p50 0.037 s and non-Clifford 20q 0.109 s through the same
persistent worker, not mixed into the CPU-vs-Aer ratio.

Statevector parity (8q, QRT vs independent Qiskit statevector): L2 2.23e-15,
max component 2.16e-15 (tolerance 1e-9). Bell/GHZ support and shot conservation
match; shot-level counts are not asserted equal across different RNGs.

The reviewed FINAL_BENCHMARKS report mixed CLI end-to-end and in-process scopes
and reported ratios up to ~207x. This run does **not** reproduce or claim that
ratio: both sides are in-process, prepared once, one thread, with raw paired
samples and bootstrap uncertainty.

## HR09?HR11 planner, cache and calibration timing

Detailed evidence is in `docs/reports/HR1_ROUTER.md`,
`artifacts/reports/hr09_planner_attribution.json`,
`artifacts/reports/hr10_plan_cache.json` and
`artifacts/reports/hr11_calibration.json`.

- HR09 stage attribution: cache-off five-backend planning is dominated by
  registry/availability probing (~92% of plan time); the cache-off 20-plan
  median is 9.54x the v1 two-backend median and 0.96x the preserved fcee573
  median. Bell/adaptive historical regressions are repeated planning work and
  measurement context, not a changed adaptive algorithm.
- HR10 bounded cache: 20-plan p50 2.399 ms -> 0.425 ms (-82.3%), Bell E2E
  510 us -> 221 us (-56.6%), adaptive E2E 342 us -> 179 us (-47.8%);
  compilations 50 -> 1, cache 2 entries / 4,146 bytes, process peak working set
  ~5.3 MiB. No >10% measured regression in default warm scopes.
- HR11 split-conformal cost model: 256 train / 148 calibration / 108 holdout
  actual local rows; untouched holdout coverage 0.977 (Wilson 0.920?0.994) with
  21 explicit interval refusals for insufficient calibration samples. The prior
  0.818/0.909 coverage gap is retained as historical negative evidence.

## Limitations and gaps

- One laptop, one RTX 4060, uncontrolled thermals; no cross-machine claim.
- No live provider/QPU/cloud call and no paid job.
- No Miri/ASan/TSan on this Windows stable toolchain; disclosed.
- Automatic GPU routing stays CPU-beneficial/conservative in the measured range;
  forced GPU remains available. HR08 shows a GPU win on GHZ 20q through the
  end-to-end runtime, which differs from the direct-backend crossover protocol.
- Warm GPU per-gate cost is dominated by Python/CuPy dispatch; this is the main
  remaining optimization opportunity outside HR07's native CPU scope.

## HR23-HR25 adaptive/QEA/research status

This performance report does not add new GPU or kernel claims for HR23-HR25.
Measured local outcome: the production adaptive controller uses a hard shot
reservation and per-batch overhead accounting; preregistered 2,000-replication
calibration keeps coverage at or above the 0.92 floor (controller 0.9605-1.0)
while the anytime families remain conservative and do not meet epsilon 0.3 in the
small test families. An actual local Aer depolarizing-noise controller run stayed
inside its sampling interval but still reports unknown systematic bias. QEA adds
per-batch lifecycle observation only (CPU and RTX 4060 GPU jobs measured); it does
not re-execute work. The contextual research learner is INCONCLUSIVE on frozen
replay (including drift) and actual local workloads, so the deterministic
BALANCED/SINGLE default is retained. Details: `docs/reports/HR1_ROUTER.md`,
`artifacts/reports/hr23_controller.json`, `artifacts/reports/hr24_qea.json`,
`artifacts/reports/hr25_research.json`.
