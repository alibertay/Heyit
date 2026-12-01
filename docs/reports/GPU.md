# GPU Capability Report

Status: **LOCAL_GPU_VERIFIED (RTX 4060, CuPy/CUDA), persistent worker HR05**.
This is local device evidence; it is not a live QPU/provider certification and
makes no universal speed claim. Historical notes marked below are preserved.

## Current evidence (HR04–HR06, 2026-11-30)

- Device: NVIDIA GeForce RTX 4060 Laptop GPU, compute capability 8.9, 24 SMs,
  8,585,216,000 bytes total (~8 GiB), ~7,446,986,752 bytes free at probe.
- Driver/runtime: CUDA UMD 13.3 (`driverGetVersion=13030`), runtime 13.2
  (`runtimeGetVersion=13020`), CuPy 14.2.0, complex128/f64.
- Backend: `local-gpu-statevector` through the pinned Python/CuPy worker. There
  is no CPU fallback and no fake device label.
- Warm path: `python/qrt_gpu/gpu_daemon.py`, a long-lived framed-IPC worker with
  one CUDA context per worker, request ids, protocol version, deadlines, bounded
  frames/QASM/shots/queue, readiness `info`, idle timeout, deterministic
  shutdown and child restart. `gpu_worker.py` remains the isolated one-shot path.
- Cold vs warm (HR04, 8/12/16/20q, 100 shots): cold one-shot wall p50
  1.096/1.121/1.084/1.156 s; warm persistent round-trip p50
  0.094/0.144/0.094/0.197 s; median cold-to-warm speedup 9.12x. Cold cost is
  interpreter+imports (~0.61 s), CUDA context (~0.09 s) and first-kernel/module
  setup (~0.39 s). Warm cost is dominated by the Python/CuPy gate loop; IPC,
  parse, H2D/D2H and serialization are small.
- f64 parity: phase-aligned L2 1.01e-14 (8q), 1.51e-14 (12q), 1.02e-14 (16q),
  6.29e-15 (20q) against the native CPU statevector; tolerance 1e-9.
- Persistent-worker lifecycle (actual RTX 4060): sequential different circuits
  reused one PID/context, concurrent requests shared one worker, no state
  leakage, cancellation reclaimed/restarted the worker, child kill/idle timeout
  restarted it, and shutdown removed the PID. Fake-worker fault injection covered
  malformed frames, duplicate responses, wrong ids and child exit.
- Admission (HR06): cached device facts with TTL, conservative 5x state + 64 MiB
  workspace, live free-memory and optional `QRT_GPU_MAX_WORKSPACE_MB` caps,
  typed `Budget` OOM/cap and `BackendUnavailable` missing-CUDA/Python failures.
  Tested 8/16/20/22/24q admission; 24q GHZ executed GPU-only. For a 32 MiB cap,
  20q was refused before allocation.
- Automatic routing: no warm GPU win was measured against release native CPU in
  the direct 8/12/16/20/22q protocol (GPU/CPU 434x/138x/11.0x/1.07x/1.58x;
  CPU won all). `QRT_GPU_AUTO=1` is therefore conservative and keeps the CPU in
  the measured range; explicit `--backend local-gpu-statevector` remains the
  forced path. The measured direct-backend crossover for this protocol is none.
- HR08 end-to-end in-process (same prepared workload): GPU GHZ 20q p50 0.040 s
  and non-Clifford 20q 0.109 s, while CPU/Aer comparisons are in
  `docs/reports/HR1_PERFORMANCE.md`. GPU wins are workload- and scope-specific.
- Reproduce:
  `python tests/gpu/hr04_profile.py`,
  `python tests/gpu/hr05_persistent.py`,
  `python tests/gpu/hr06_admission.py`.
- Evidence: `artifacts/reports/hr04_gpu_profile.json`,
  `hr05_persistent_gpu.json`, `hr06_gpu_admission.json`, plus raw logs under
  `artifacts/runs/hr04_gpu_profile/`, `hr05_persistent_gpu/`,
  `hr06_gpu_admission/`.

Remaining limitations: CUDA kernels are not preemptible (cancellation is
cooperative or parent reclamation); no multi-GPU, f32 or cuStateVec path; warm
Python/CuPy per-gate dispatch is the main residual overhead; one laptop, one
device, uncontrolled thermals; no live QPU/provider call.

## Historical v1 note (preserved)

Status at that time: **GPU_NOT_VERIFIED / BLOCKED_EXTERNAL**.

- CPU-only builds are independent of CUDA; `qrt-sim --no-default-features`
  compiles without the assembly feature.
- Capability discovery checks an environment/path hint and a platform library
  presence without running privileged commands, invoking a shell, reading
  credentials or claiming a device.
- No cuStateVec/cuQuantum adapter is registered in the planner.

## Historical design notes

- Isolated bridge with pinned CUDA and cuQuantum versions, explicit
  device/driver facts and memory preflight.
- Complex f64/f32 precision declared separately; transfer and kernel timings
  recorded; OOM and cancellation behavior tested.
- CPU parity fixture suite and deterministic sampler checks before promotion.
- No CPU-substituted "GPU" result and no fabricated device receipt.

## Historical v2 verification (2026-11-29, preserved)

- Device: NVIDIA GeForce RTX 4060 Laptop GPU, 8188 MiB, driver 610.91, CUDA UMD
  13.3; one CUDA device, ~7.45 GiB free.
- Real backend: local-gpu-statevector through a pinned CuPy 14.2.0 worker,
  complex128, no CPU fallback.
- Parity: 21 randomized unitary circuits (n=2..8, including CP/rotations),
  phase-aligned L2 max ~4.97e-16, max component ~2.22e-16 (tolerance 1e-9).
- Refusals: dynamic mid-circuit/feed-forward rejected; 25-qubit request rejected
  before allocation; missing CUDA/CuPy returns typed unavailable.
- Historical benchmark artifact: `artifacts/benchmarks/raw/gpu_v2.json`.
  End-to-end bridge timings included process startup/JSON; those are historical
  and are superseded by HR04/HR05 for cold/warm scopes.
