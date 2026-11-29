# ADR 0004 — GPU bridge deferred and isolated

Status: accepted; GPU execution blocked in this environment.

## Context

No authorized CUDA/cuQuantum toolchain or GPU verification is available. A fake
GPU path or CPU-substituted "GPU" result would violate the roadmap.

## Decision

CPU builds never require CUDA. Capability discovery reports GPU as unavailable
without invoking privileged commands or exposing secrets. The intended adapter is
an isolated feature/bridge (subprocess or narrowly scoped FFI) with explicit
precision, memory preflight and CPU parity fixtures. No bridge is registered as
eligible in the planner, so GPU requests fail closed with a typed error.

## Alternatives

- Compile CUDA conditionally now without hardware: adds unverifiable code and SDK
  pinning burden; not useful for the local release.
- Simulate "GPU" on CPU: prohibited.

## Reversal / promotion conditions

Promote only after a pinned SDK/device/driver is available, the adapter passes CPU
parity and OOM/cancellation tests, and an authorized local GPU run records actual
timings. Until then status is `GPU_NOT_VERIFIED / BLOCKED_EXTERNAL`.
