# GPU Capability Report

Status: **GPU_NOT_VERIFIED / BLOCKED_EXTERNAL**.

## What was checked

- CPU-only builds are independent of CUDA; `qrt-sim --no-default-features`
  compiles without the assembly feature.
- Capability discovery checks an environment/path hint and a platform library
  presence without running privileged commands, invoking a shell, reading
  credentials or claiming a device.
- No cuStateVec/cuQuantum adapter is registered in the planner, so a GPU request
  cannot silently run on CPU and is reported unavailable.

## Design if SDK/hardware become available

- Isolated bridge (feature flag and preferably subprocess) with pinned CUDA and
  cuQuantum versions, explicit device/driver facts and memory preflight.
- Complex f64/f32 precision declared separately; transfer and kernel timings
  recorded; OOM and cancellation behavior tested.
- CPU parity fixture suite and deterministic sampler checks before any promotion.
- No CPU-substituted "GPU" result, no fabricated device receipt.

## Why blocked

No authorized local GPU/cuQuantum SDK was available in this environment and no
live hardware certification was performed. The assembly CPU kernel is the only
low-level numerical acceleration verified here. A real GPU claim requires a
separately recorded device/driver/SDK run; see task G03.

## Actual local verification added in v2 (2026-11-29)

- Device: NVIDIA GeForce RTX 4060 Laptop GPU, 8188 MiB, driver 610.91, CUDA UMD 13.3; one CUDA device, ~7.45 GiB free.
- Real backend: local-gpu-statevector through a pinned CuPy 14.2.0 worker. It executes GPU state-vector kernels with complex128 and has no CPU fallback.
- Parity: 21 randomized unitary circuits (n=2..8, including CP/rotations) CPU f64 vs GPU f64, phase-aligned L2 max ~4.97e-16, max component ~2.22e-16 (tolerance 1e-9). Bell GPU counts are correlated.
- Refusal tests: dynamic mid-circuit/feed-forward rejected; 25-qubit request rejected before allocation by capability cap; if CUDA/CuPy is missing the backend returns typed unavailable.
- Benchmark artifact: rtifacts/benchmarks/raw/gpu_v2.json. End-to-end bridge timings include process startup/JSON; small cases can favor CPU, while the measured 20-qubit case favored GPU in this run. This is not a general speedup claim.
- Not verified: GPU cancellation mid-kernel, VRAM OOM at the hardware ceiling, f32 parity, cuStateVec-specific path, multi-GPU. These remain explicit limitations.
- Setup: install the pinned tool venv (equirements-tools.lock, CuPy CUDA 13 wheel), then use qrt run ... --backend local-gpu-statevector. qrt providers doctor/qrt backends list show availability. GPU worker is in python/qrt_gpu/gpu_worker.py; no host driver changes were made.

