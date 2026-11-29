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
