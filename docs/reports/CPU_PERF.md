# CPU Dispatch and State-Vector Scaling (N02/N03)

Status: **measured and passing** on the host below (2026-11-29). No cross-machine
speedup claim is made.

Raw evidence:

- `artifacts/reports/cpu_dispatch.json` - runtime feature report, differential
  kernels, forced-dispatch refusal, Miri applicability.
- `artifacts/reports/cpu_scaling.json` - 1/2/4/available-thread state-vector
  timings, peak RSS, checksum parity, checked thread override.

Reproduce:

```powershell
.\.venv-tools\Scripts\python.exe tests\bench\cpu_dispatch_check.py
.\.venv-tools\Scripts\python.exe tests\bench\cpu_scaling.py
cargo test -p qrt-sim
cargo test -p qrt-sim --no-default-features
cargo clippy -p qrt-sim --all-targets -- -D warnings
cargo test -p qrt-engine compiler::tests
```

## Environment

| Item | Value |
|---|---|
| CPU | AMD Ryzen 7 8845HS, 8 cores / 16 logical CPUs |
| OS | Windows 11 (10.0.26300), x86_64 MSVC |
| Rust | rustc/cargo 1.85.0 |
| Runtime CPU features | SSE2, AVX2, FMA detected at run time |
| Default dispatch | `avx2` (with FMA) |
| RNG | `qrt-xoshiro256starstar-splitmix64-v1` |

Laptop power/thermal state is uncontrolled. Values are local medians, not
high-confidence universal results.

## Dispatch design

`KernelMode` requests `Reference`, `Scalar`, `Sse2`, `Avx2`, `AsmSse2` or
`Optimized`. `CpuFeatures::detect()` calls `is_x86_feature_detected!` at run time;
`CpuFeatures::resolve` returns an explicit `CpuKernel` or a typed
`ErrorKind::Unsupported` refusal. `cpu_dispatch_report()` emits the stable
machine-readable feature/dispatch report.

- `Reference` and `Scalar` use the independent scalar loop.
- `Sse2` uses a 128-bit intrinsics kernel with unaligned loads/stores.
- `Avx2` uses a 256-bit AVX2/FMA complex-multiply kernel.
- `AsmSse2` retains the original hand-written x86-64 assembly kernel.
- `Optimized` selects AVX2+FMA, then SSE2, then scalar; the scalar path is the
  portable fallback on every architecture.

The 1q kernels process complete `2*stride` blocks. Alignment is never assumed
(`loadu`/`storeu`), and odd/short row tails fall back to checked scalar code.
The 2q kernel is an unrolled direct 4x4 update over cache-local periods.

## Differential correctness

Release example `cpu_bench --mode dispatch` compared 232 cases: all strides and
targets for 1-9 qubits with random complex entries, 2/3/4-qubit composed local
operators, and the specialized 2q kernel against the generic reference path.

| Check | Result |
|---|---|
| Modes exercised | scalar, sse2, avx2, asm_sse2, optimized |
| Differential cases | 232 |
| Declared f64 tolerance | 1e-12 |
| Maximum absolute error | **1.11e-16** |
| Forced SSE2/AVX2/ASM refusal with simulated absent features | pass |
| `Optimized` fallback to scalar with all features absent | pass |

Rust tests additionally cover every stride/target, 2/3/4-qubit tensor-product
composition, generic-vs-specialized 2q, cancellation and thread parsing.

## Thread control and measured thresholds

`QRT_SIM_THREADS` is cached and checked in-process:

| Value | Behavior |
|---|---|
| unset | use available logical CPUs |
| positive integer <= available | applied |
| positive integer > available | capped to available (`status=capped`) |
| `0`, empty, whitespace or non-numeric | `InvalidInput` failure (fail closed) |

Worker count is `min(override, available, work_units / 2)`, so no run spawns more
workers than useful independent chunks. Measured default thresholds:

- 1q parallel threshold: `2^21 = 2,097,152` amplitudes (32 MiB complex data).
- 2q parallel threshold: `2^20 = 1,048,576` amplitudes (16 MiB complex data).

These thresholds keep 18-20 qubit 1q kernels serial because parallel execution was
neutral or slower there, while keeping the measured 2q gains at 20 qubits.

## Scaling results (single gate, optimized dispatch)

State checksums were identical for 1/2/4/16 requested threads at every size/gate
(`checksum_consistent_across_threads=true`). "Parallel" rows below are actual
parallel-path runs, not merely a thread override below threshold.

| Qubits | Gate | Serial ms | Best threads | Best ms | Speedup | Peak RSS (serial / parallel) |
|---:|---|---:|---:|---:|---:|---:|
| 18 | 1q | 0.182 | - | - | below threshold | 7.8 MB |
| 18 | 2q | 0.383 | - | - | below threshold | 7.8 MB |
| 20 | 1q | 0.754 | - | - | below 1q threshold | 19.8 MB |
| 20 | 2q | 1.524 | 16 | 0.786 | **1.94x** | 19.8 / 20.1 MB |
| 21 | 1q | 1.582 | 4 | 1.087 | **1.46x** | 35.8 / 35.9 MB |
| 21 | 2q | 3.147 | 4 | 1.246 | **2.53x** | 35.8 / 35.9 MB |
| 22 | 1q | 3.211 | 2 | 2.540 | **1.26x** | 67.8 / 67.9 MB |
| 22 | 2q | 7.046 | 4 | 2.883 | **2.44x** | 67.8 / 67.9 MB |
| 24 | 1q | 14.975 | 4 | 10.080 | **1.49x** | 259.8 / 259.9 MB |
| 24 | 2q | 26.482 | 4 | 10.365 | **2.55x** | 259.8 / 259.9 MB |

Peak RSS is dominated by the state vector; parallel workers add roughly 0.1-0.4 MB
of observed working set, not a second state allocation. Laptop run-to-run
variance is material, which is why defaults are based on medians with a warmup
and the declared thresholds, not on a single sample.

## Serial/parallel parity, cancellation and gate fusion

- `bounded_parallel_statevector_matches_serial` and
  `bounded_parallel_two_qubit_matches_serial` compare parallel kernels to the
  scalar reference with phase-aligned tolerances.
- `cancelled_tokens_stop_statevector_gates` and sampling cancellation tests cover
  both serial and parallel entry points.
- Compiler gate fusion was not modified. `cargo test -p qrt-engine compiler::tests`
  passed 10/10, including `safe_gate_fusion_preserves_semantics`,
  `randomized_compiler_differential_corpus` and the lowering tests.

## Unsafe/ABI review and sanitizer applicability

Reviewed unsafe boundaries: `apply_1q_sse2_block`, `apply_1q_avx2_block`, the
`asm_kernel` wrapper and the global-assembly body.

- The Rust wrappers receive an exclusive `&mut [C64]` whose length is a non-empty
  multiple of `2*stride`, with `stride` a power of two. Blocks never overlap.
- Loads/stores are unaligned; no pointer alignment is assumed. The AVX2 tail and
  short rows are handled by the scalar loop.
- FMA/AVX2 intrinsics are called only after runtime detection; SSE2 is also
  detected at run time even though x86_64 guarantees it.
- `C64` is `repr(C)` with two interleaved `f64` values; `Matrix2` is a contiguous
  2x2 array. The assembly reads exactly 8 matrix doubles and uses only
  caller-saved XMM registers plus saved callee-saved GPRs, with no calls,
  allocation or unwinding. Windows and SysV argument mappings are guarded by
  `cfg(target_os)`.
- The scalar reference path remains available on every target and is the
  differential oracle.

Miri cannot run this boundary: the stable MSVC toolchain has no `miri`
component (`cargo miri --version` fails, recorded in `cpu_dispatch.json`), and
Miri does not execute `global_asm!` or target-feature intrinsics. Stable
rustc 1.85 on `windows-msvc` does not provide working AddressSanitizer/
ThreadSanitizer builds for this crate. No sanitizer pass is claimed. The
substitute evidence is release-mode differential testing against the scalar
reference, debug assertions on slice/stride contracts, the ASM parity tests, and
`cargo test -p qrt-sim --no-default-features` (63/63) proving the portable path
compiles and passes without the assembly feature. A Linux nightly ASan/TSan run
remains a recommended future CI addition, not a completed check here.

## Gaps

- No non-x86 hardware was available; portability is established by the scalar
  fallback and a no-default-features build/test, not by executing on ARM.
- Miri and Windows-MSVC sanitizers are unavailable as explained above.
- The unrelated `qrt-engine` provider test
  `provider_offline_run_for_braket_when_bridge_is_available` fails on an invalid
  fixture ARN in this environment; it is outside N02-N04 scope. All compiler and
  simulator tests relevant to this work pass.
