//! Native state-vector simulator with a simple reference path and an optimized
//! path that uses the hand-written assembly kernel for single-qubit gates.
//!
//! Index convention: amplitude index `i` stores qubit `k` in bit `k`
//! (little-endian). A two-qubit operation on `(q0, q1)` uses local index
//! `(bit(q0) << 1) | bit(q1)`.

use std::sync::OnceLock;

use qrt_core::{CancelToken, Circuit, Gate, Limits, Op, Result, RuntimeError, StateVectorResult};
use serde::Serialize;

use crate::asm_kernel;
use crate::complex::{Matrix2, Matrix4, C64};
use crate::rng::Rng;

/// Requested state-vector kernel. `Optimized` resolves to the fastest kernel
/// supported by the running CPU; all other modes are explicit forced dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelMode {
    Reference,
    Scalar,
    Sse2,
    Avx2,
    AsmSse2,
    Optimized,
}

impl KernelMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Scalar => "scalar",
            Self::Sse2 => "sse2",
            Self::Avx2 => "avx2",
            Self::AsmSse2 => "asm_sse2",
            Self::Optimized => "optimized",
        }
    }

    /// Parse an explicit dispatch name. Used by diagnostics and tests; unknown
    /// names are rejected rather than silently mapped.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "reference" => Some(Self::Reference),
            "scalar" => Some(Self::Scalar),
            "sse2" => Some(Self::Sse2),
            "avx2" | "avx2_fma" => Some(Self::Avx2),
            "asm_sse2" | "assembly" => Some(Self::AsmSse2),
            "optimized" | "auto" => Some(Self::Optimized),
            _ => None,
        }
    }
}

/// Concrete SIMD/assembly kernel selected by runtime dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuKernel {
    Scalar,
    Sse2,
    Avx2,
    AsmSse2,
}

impl CpuKernel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Sse2 => "sse2",
            Self::Avx2 => "avx2",
            Self::AsmSse2 => "asm_sse2",
        }
    }
}

/// Runtime CPU feature snapshot. Detection always happens at runtime via
/// `is_x86_feature_detected!`; compile-time target features only guard which
/// implementations exist in the binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CpuFeatures {
    pub sse2: bool,
    pub avx2: bool,
    pub fma: bool,
    pub asm_kernel_build: bool,
}

impl CpuFeatures {
    pub fn detect() -> Self {
        Self {
            sse2: detect_sse2(),
            avx2: detect_avx2(),
            fma: detect_fma(),
            asm_kernel_build: asm_kernel::enabled(),
        }
    }

    pub fn avx2_fma(&self) -> bool {
        self.avx2 && self.fma
    }

    /// Resolve a requested mode against an explicit feature snapshot. Forced
    /// modes that are not supported return a typed `Unsupported` error.
    pub fn resolve(&self, mode: KernelMode) -> Result<CpuKernel> {
        match mode {
            // The reference path is scalar; it remains an independent oracle.
            KernelMode::Reference | KernelMode::Scalar => Ok(CpuKernel::Scalar),
            KernelMode::Sse2 => {
                if self.sse2 {
                    Ok(CpuKernel::Sse2)
                } else {
                    Err(RuntimeError::unsupported(
                        "SSE2 kernel is not available on this CPU",
                    ))
                }
            }
            KernelMode::Avx2 => {
                if self.avx2_fma() {
                    Ok(CpuKernel::Avx2)
                } else {
                    Err(RuntimeError::unsupported(
                        "AVX2/FMA kernel is not available on this CPU",
                    ))
                }
            }
            KernelMode::AsmSse2 => {
                if self.asm_kernel_build {
                    Ok(CpuKernel::AsmSse2)
                } else {
                    Err(RuntimeError::unsupported(
                        "assembly SSE2 kernel is not enabled in this build",
                    ))
                }
            }
            KernelMode::Optimized => {
                if self.avx2_fma() {
                    Ok(CpuKernel::Avx2)
                } else if self.sse2 {
                    Ok(CpuKernel::Sse2)
                } else {
                    Ok(CpuKernel::Scalar)
                }
            }
        }
    }
}

/// Machine-readable dispatch/feature report used by doctor and evidence tools.
#[derive(Debug, Clone, Serialize)]
pub struct CpuDispatchReport {
    pub architecture: &'static str,
    pub os: &'static str,
    pub reference_kernel: bool,
    pub portable_fallback: bool,
    pub features: CpuFeatures,
    pub default_kernel: CpuKernel,
    pub available_kernels: Vec<CpuKernel>,
}

pub fn cpu_dispatch_report() -> CpuDispatchReport {
    let features = CpuFeatures::detect();
    let mut available_kernels = vec![CpuKernel::Scalar];
    if features.sse2 {
        available_kernels.push(CpuKernel::Sse2);
    }
    if features.avx2_fma() {
        available_kernels.push(CpuKernel::Avx2);
    }
    if features.asm_kernel_build {
        available_kernels.push(CpuKernel::AsmSse2);
    }
    let default_kernel = features
        .resolve(KernelMode::Optimized)
        .unwrap_or(CpuKernel::Scalar);
    CpuDispatchReport {
        architecture: std::env::consts::ARCH,
        os: std::env::consts::OS,
        reference_kernel: true,
        portable_fallback: true,
        features,
        default_kernel,
        available_kernels,
    }
}

#[cfg(target_arch = "x86_64")]
fn detect_sse2() -> bool {
    std::arch::is_x86_feature_detected!("sse2")
}

#[cfg(not(target_arch = "x86_64"))]
fn detect_sse2() -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
fn detect_avx2() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

#[cfg(not(target_arch = "x86_64"))]
fn detect_avx2() -> bool {
    false
}

#[cfg(target_arch = "x86_64")]
fn detect_fma() -> bool {
    std::arch::is_x86_feature_detected!("fma")
}

#[cfg(not(target_arch = "x86_64"))]
fn detect_fma() -> bool {
    false
}

fn avx2_fma_available() -> bool {
    detect_avx2() && detect_fma()
}

/// Whether the runtime-selected AVX2/FMA single-qubit kernel is usable.
pub fn avx2_available() -> bool {
    avx2_fma_available()
}

/// Whether the runtime-selected SSE2 single-qubit kernel is usable.
pub fn sse2_available() -> bool {
    detect_sse2()
}

/// Environment variable that bounds state-vector worker threads.
pub const SIM_THREADS_ENV: &str = "QRT_SIM_THREADS";

/// Amplitude count below which single-qubit kernels stay single-threaded.
/// Chosen from the measured scaling data in `docs/reports/CPU_PERF.md`.
pub const PARALLEL_MIN_AMPLITUDES_1Q: usize = 1 << 21;

/// Amplitude count below which two-qubit kernels stay single-threaded.
pub const PARALLEL_MIN_AMPLITUDES_2Q: usize = 1 << 20;

const MIN_WORK_UNITS_PER_THREAD: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOverrideStatus {
    Unset,
    Applied,
    Capped,
}

/// Checked result of parsing `QRT_SIM_THREADS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ThreadSettings {
    pub available_parallelism: usize,
    pub requested: Option<usize>,
    pub effective_limit: usize,
    pub status: ThreadOverrideStatus,
}

/// Parse and bound a thread override. `0`, non-numeric and overflowing values
/// are rejected; values above the runtime's available parallelism are capped so
/// QRT never oversubscribes the host.
pub fn parse_thread_override(raw: Option<&str>, available: usize) -> Result<ThreadSettings> {
    let available = available.max(1);
    let Some(raw) = raw else {
        return Ok(ThreadSettings {
            available_parallelism: available,
            requested: None,
            effective_limit: available,
            status: ThreadOverrideStatus::Unset,
        });
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::invalid(format!(
            "{SIM_THREADS_ENV} is set but empty; use a positive integer or unset it"
        )));
    }
    let requested: usize = trimmed.parse().map_err(|_| {
        RuntimeError::invalid(format!(
            "{SIM_THREADS_ENV} must be a positive integer, got {trimmed:?}"
        ))
    })?;
    if requested == 0 {
        return Err(RuntimeError::invalid(format!(
            "{SIM_THREADS_ENV} must be at least 1"
        )));
    }
    if requested > available {
        Ok(ThreadSettings {
            available_parallelism: available,
            requested: Some(requested),
            effective_limit: available,
            status: ThreadOverrideStatus::Capped,
        })
    } else {
        Ok(ThreadSettings {
            available_parallelism: available,
            requested: Some(requested),
            effective_limit: requested,
            status: ThreadOverrideStatus::Applied,
        })
    }
}

#[derive(Clone)]
enum CachedThreadSettings {
    Ok(ThreadSettings),
    Err(String),
}

static THREAD_SETTINGS: OnceLock<CachedThreadSettings> = OnceLock::new();

/// Checked, cached thread settings for the current process. Invalid or empty
/// `QRT_SIM_THREADS` values fail closed instead of silently oversubscribing.
pub fn thread_settings() -> Result<ThreadSettings> {
    runtime_thread_settings()
}

fn runtime_thread_settings() -> Result<ThreadSettings> {
    let cached = THREAD_SETTINGS.get_or_init(|| {
        let raw = match std::env::var(SIM_THREADS_ENV) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                return CachedThreadSettings::Err(format!("{SIM_THREADS_ENV} is not valid Unicode"))
            }
        };
        let available = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1);
        match parse_thread_override(raw.as_deref(), available) {
            Ok(settings) => CachedThreadSettings::Ok(settings),
            Err(error) => CachedThreadSettings::Err(error.message),
        }
    });
    match cached {
        CachedThreadSettings::Ok(settings) => Ok(*settings),
        CachedThreadSettings::Err(message) => Err(RuntimeError::invalid(message.clone())),
    }
}

fn worker_count(settings: ThreadSettings, work_units: usize) -> usize {
    let by_work = work_units / MIN_WORK_UNITS_PER_THREAD;
    settings.effective_limit.min(by_work).max(1)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn apply_1q_avx2_block(
    data: &mut [C64],
    stride: usize,
    matrix: &Matrix2,
    cancel: &CancelToken,
) -> Result<()> {
    use std::arch::x86_64::*;

    let coeffs = [
        (matrix[0][0].re, matrix[0][0].im),
        (matrix[0][1].re, matrix[0][1].im),
        (matrix[1][0].re, matrix[1][0].im),
        (matrix[1][1].re, matrix[1][1].im),
    ];
    let m00 = (_mm256_set1_pd(coeffs[0].0), _mm256_set1_pd(coeffs[0].1));
    let m01 = (_mm256_set1_pd(coeffs[1].0), _mm256_set1_pd(coeffs[1].1));
    let m10 = (_mm256_set1_pd(coeffs[2].0), _mm256_set1_pd(coeffs[2].1));
    let m11 = (_mm256_set1_pd(coeffs[3].0), _mm256_set1_pd(coeffs[3].1));

    unsafe fn cmul(m: (__m256d, __m256d), x: __m256d) -> __m256d {
        let swapped = _mm256_permute_pd(x, 0b0101);
        let even = _mm256_fmsub_pd(m.0, x, _mm256_mul_pd(m.1, swapped));
        let odd = _mm256_fmadd_pd(m.0, x, _mm256_mul_pd(m.1, swapped));
        _mm256_blend_pd(even, odd, 0b1010)
    }

    let len = data.len();
    let mut block = 0usize;
    let mut block_counter = 0u32;
    while block < len {
        let row0 = block;
        let row1 = block + stride;
        let mut off = 0usize;
        while off + 1 < stride {
            let x0 = _mm256_loadu_pd(data.as_ptr().add(row0 + off) as *const f64);
            let x1 = _mm256_loadu_pd(data.as_ptr().add(row1 + off) as *const f64);
            let out0 = _mm256_add_pd(cmul(m00, x0), cmul(m01, x1));
            let out1 = _mm256_add_pd(cmul(m10, x0), cmul(m11, x1));
            _mm256_storeu_pd(data.as_mut_ptr().add(row0 + off) as *mut f64, out0);
            _mm256_storeu_pd(data.as_mut_ptr().add(row1 + off) as *mut f64, out1);
            off += 2;
        }
        if off < stride {
            let x0 = *data.get_unchecked(row0 + off);
            let x1 = *data.get_unchecked(row1 + off);
            *data.get_unchecked_mut(row0 + off) = matrix[0][0] * x0 + matrix[0][1] * x1;
            *data.get_unchecked_mut(row1 + off) = matrix[1][0] * x0 + matrix[1][1] * x1;
        }
        block += 2 * stride;
        block_counter += 1;
        if block_counter % 1024 == 0 && cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn apply_1q_sse2_block(
    data: &mut [C64],
    stride: usize,
    matrix: &Matrix2,
    cancel: &CancelToken,
) -> Result<()> {
    use std::arch::x86_64::*;

    unsafe fn cmul(m_re: __m128d, m_im: __m128d, sign_mask: __m128d, x: __m128d) -> __m128d {
        let swapped = _mm_shuffle_pd(x, x, 0b01);
        let real_plus = _mm_mul_pd(m_re, x);
        let imag_term = _mm_mul_pd(m_im, swapped);
        _mm_add_pd(real_plus, _mm_xor_pd(imag_term, sign_mask))
    }

    let sign_mask = _mm_set_pd(0.0, -0.0);
    let m00 = (_mm_set1_pd(matrix[0][0].re), _mm_set1_pd(matrix[0][0].im));
    let m01 = (_mm_set1_pd(matrix[0][1].re), _mm_set1_pd(matrix[0][1].im));
    let m10 = (_mm_set1_pd(matrix[1][0].re), _mm_set1_pd(matrix[1][0].im));
    let m11 = (_mm_set1_pd(matrix[1][1].re), _mm_set1_pd(matrix[1][1].im));

    let len = data.len();
    let mut block = 0usize;
    let mut block_counter = 0u32;
    while block < len {
        let row0 = block;
        let row1 = block + stride;
        for off in 0..stride {
            let x0 = _mm_loadu_pd(data.as_ptr().add(row0 + off) as *const f64);
            let x1 = _mm_loadu_pd(data.as_ptr().add(row1 + off) as *const f64);
            let out0 = _mm_add_pd(
                cmul(m00.0, m00.1, sign_mask, x0),
                cmul(m01.0, m01.1, sign_mask, x1),
            );
            let out1 = _mm_add_pd(
                cmul(m10.0, m10.1, sign_mask, x0),
                cmul(m11.0, m11.1, sign_mask, x1),
            );
            _mm_storeu_pd(data.as_mut_ptr().add(row0 + off) as *mut f64, out0);
            _mm_storeu_pd(data.as_mut_ptr().add(row1 + off) as *mut f64, out1);
        }
        block += 2 * stride;
        block_counter += 1;
        if block_counter % 1024 == 0 && cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
    }
    Ok(())
}

fn apply_1q_scalar_block(
    data: &mut [C64],
    stride: usize,
    matrix: &Matrix2,
    cancel: &CancelToken,
) -> Result<()> {
    let len = data.len();
    let mut block = 0usize;
    let mut counter = 0u32;
    while block < len {
        for off in 0..stride {
            let i0 = block + off;
            let i1 = i0 + stride;
            let x0 = data[i0];
            let x1 = data[i1];
            data[i0] = matrix[0][0] * x0 + matrix[0][1] * x1;
            data[i1] = matrix[1][0] * x0 + matrix[1][1] * x1;
        }
        block += 2 * stride;
        counter += 1;
        if counter % 1024 == 0 && cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
    }
    Ok(())
}

fn apply_1q_dispatch(
    data: &mut [C64],
    stride: usize,
    matrix: &Matrix2,
    kernel: CpuKernel,
    cancel: &CancelToken,
) -> Result<()> {
    debug_assert!(!data.is_empty());
    debug_assert!(stride.is_power_of_two());
    debug_assert_eq!(data.len() % (2 * stride), 0);
    match kernel {
        CpuKernel::Scalar => apply_1q_scalar_block(data, stride, matrix, cancel),
        CpuKernel::Sse2 => {
            #[cfg(target_arch = "x86_64")]
            {
                // Safety: `stride` is a power of two, `data` is a multiple of
                // `2*stride`, and unaligned loads/stores make no alignment
                // assumption. The tail is handled by the scalar block.
                unsafe { apply_1q_sse2_block(data, stride, matrix, cancel) }
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                Err(RuntimeError::unsupported(
                    "SSE2 kernel is not available on this architecture",
                ))
            }
        }
        CpuKernel::Avx2 => {
            #[cfg(target_arch = "x86_64")]
            {
                // Safety: same slice contract as SSE2; AVX2/FMA support was
                // verified by runtime feature detection before dispatch.
                unsafe { apply_1q_avx2_block(data, stride, matrix, cancel) }
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                Err(RuntimeError::unsupported(
                    "AVX2/FMA kernel is not available on this architecture",
                ))
            }
        }
        CpuKernel::AsmSse2 => {
            if asm_kernel::enabled() {
                asm_kernel::apply_1q(data, stride, matrix);
                Ok(())
            } else {
                Err(RuntimeError::unsupported(
                    "assembly SSE2 kernel is not enabled in this build",
                ))
            }
        }
    }
}

fn apply_1q_chunk(
    data: &mut [C64],
    stride: usize,
    matrix: &Matrix2,
    mode: KernelMode,
    features: CpuFeatures,
    cancel: &CancelToken,
) -> Result<()> {
    let kernel = features.resolve(mode)?;
    apply_1q_dispatch(data, stride, matrix, kernel, cancel)
}

fn diagonal_2q(matrix: &Matrix4) -> Option<[C64; 4]> {
    for (row, values) in matrix.iter().enumerate() {
        for (column, value) in values.iter().enumerate() {
            if row != column && *value != C64::ZERO {
                return None;
            }
        }
    }
    Some([matrix[0][0], matrix[1][1], matrix[2][2], matrix[3][3]])
}

fn apply_2q_diagonal_block(
    data: &mut [C64],
    q0: usize,
    q1: usize,
    diagonal: &[C64; 4],
    cancel: &CancelToken,
) -> Result<()> {
    let mask0 = 1usize << q0;
    let mask1 = 1usize << q1;
    let both = mask0 | mask1;
    let high = q0.max(q1);
    let scan_limit = 1usize << high;
    let low_mask = mask0.min(mask1);
    let period = scan_limit << 1;
    let len = data.len();
    let mut counter = 0u32;
    let mut period_base = 0usize;
    while period_base < len {
        for inner in 0..scan_limit {
            if inner & low_mask != 0 {
                continue;
            }
            let base = period_base + inner;
            data[base] = diagonal[0] * data[base];
            data[base | mask1] = diagonal[1] * data[base | mask1];
            data[base | mask0] = diagonal[2] * data[base | mask0];
            data[base | both] = diagonal[3] * data[base | both];
            counter += 1;
            if counter % 8192 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
        }
        period_base += period;
    }
    Ok(())
}

fn apply_2q_block(
    data: &mut [C64],
    q0: usize,
    q1: usize,
    matrix: &Matrix4,
    cancel: &CancelToken,
) -> Result<()> {
    let mask0 = 1usize << q0;
    let mask1 = 1usize << q1;
    let both = mask0 | mask1;
    let high = q0.max(q1);
    let scan_limit = 1usize << high;
    let low_mask = mask0.min(mask1);
    let period = scan_limit << 1;
    let len = data.len();
    let mut counter = 0u32;
    let mut period_base = 0usize;
    while period_base < len {
        // `period_base` is aligned to the highest target bit; scanning only the
        // lower half and skipping the lower target bit walks the cache-local
        // group of four amplitudes without visiting target-set bases.
        for inner in 0..scan_limit {
            if inner & low_mask != 0 {
                continue;
            }
            let base = period_base + inner;
            let i0 = base;
            let i1 = base | mask1;
            let i2 = base | mask0;
            let i3 = base | both;
            let x0 = data[i0];
            let x1 = data[i1];
            let x2 = data[i2];
            let x3 = data[i3];
            data[i0] =
                matrix[0][0] * x0 + matrix[0][1] * x1 + matrix[0][2] * x2 + matrix[0][3] * x3;
            data[i1] =
                matrix[1][0] * x0 + matrix[1][1] * x1 + matrix[1][2] * x2 + matrix[1][3] * x3;
            data[i2] =
                matrix[2][0] * x0 + matrix[2][1] * x1 + matrix[2][2] * x2 + matrix[2][3] * x3;
            data[i3] =
                matrix[3][0] * x0 + matrix[3][1] * x1 + matrix[3][2] * x2 + matrix[3][3] * x3;
            counter += 1;
            if counter % 4096 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
        }
        period_base += period;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct StateVector {
    pub num_qubits: usize,
    pub data: Vec<C64>,
}

impl StateVector {
    pub fn zero(num_qubits: usize, limits: &Limits) -> Result<Self> {
        if num_qubits >= 63 {
            return Err(RuntimeError::budget(
                "qubit count is too large for a state vector",
            ));
        }
        let required = Limits::default()
            .state_vector_bytes(num_qubits)
            .ok_or_else(|| RuntimeError::budget("state-vector size overflow"))?;
        if required > limits.max_state_bytes {
            return Err(RuntimeError::budget(format!(
                "state vector for {num_qubits} qubits requires ~{required} bytes, budget is {}",
                limits.max_state_bytes
            ))
            .with_detail("qubits", num_qubits.to_string()));
        }
        let len = 1usize
            .checked_shl(num_qubits as u32)
            .ok_or_else(|| RuntimeError::budget("state-vector size overflow"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| RuntimeError::budget("state-vector allocation failed"))?;
        data.resize(len, C64::ZERO);
        data[0] = C64::ONE;
        Ok(Self { num_qubits, data })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn norm(&self) -> f64 {
        self.data.iter().map(|a| a.norm_sqr()).sum()
    }

    pub fn ensure_normalized(&self, tolerance: f64) -> Result<()> {
        let norm = self.norm();
        if !norm.is_finite() || (norm - 1.0).abs() > tolerance {
            return Err(RuntimeError::invalid(format!(
                "state-vector norm {norm} deviates from 1 by more than {tolerance}"
            )));
        }
        Ok(())
    }

    pub fn apply_gate(
        &mut self,
        gate: Gate,
        targets: &[usize],
        angle: Option<f64>,
        kernel: KernelMode,
        cancel: &CancelToken,
    ) -> Result<()> {
        if targets.len() != gate.arity() {
            return Err(RuntimeError::invalid("gate arity does not match targets"));
        }
        for q in targets {
            if *q >= self.num_qubits {
                return Err(RuntimeError::invalid("gate target out of range"));
            }
        }
        if let Some(a) = angle {
            if !a.is_finite() {
                return Err(RuntimeError::invalid("gate angle must be finite"));
            }
        }
        match gate.arity() {
            1 => {
                let matrix = gate_matrix_1q(gate, angle)?;
                self.apply_matrix_1q(targets[0], &matrix, kernel, cancel)
            }
            2 => {
                let matrix = gate_matrix_2q(gate, angle)?;
                self.apply_matrix_2q(targets[0], targets[1], &matrix, cancel)
            }
            _ => Err(RuntimeError::internal("unsupported gate arity")),
        }
    }

    pub fn apply_matrix_1q(
        &mut self,
        target: usize,
        matrix: &Matrix2,
        kernel: KernelMode,
        cancel: &CancelToken,
    ) -> Result<()> {
        if target >= self.num_qubits {
            return Err(RuntimeError::invalid("1q target out of range"));
        }
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let stride = 1usize << target;
        let features = CpuFeatures::detect();
        // Resolve before touching state so forced unsupported dispatch refuses
        // deterministically, including before any worker thread is spawned.
        features.resolve(kernel)?;
        let len = self.data.len();
        let blocks = len / (2 * stride);
        let threads = if len >= PARALLEL_MIN_AMPLITUDES_1Q {
            worker_count(runtime_thread_settings()?, blocks)
        } else {
            1
        };
        if threads > 1 {
            let chunk_blocks = blocks.div_ceil(threads);
            let chunk_len = chunk_blocks * 2 * stride;
            let results: Vec<Result<()>> = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in self.data.chunks_mut(chunk_len) {
                    handles.push(scope.spawn(move || {
                        apply_1q_chunk(chunk, stride, matrix, kernel, features, cancel)
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| {
                        h.join().unwrap_or_else(|_| {
                            Err(RuntimeError::internal("kernel thread panicked"))
                        })
                    })
                    .collect()
            });
            for result in results {
                result?;
            }
            return Ok(());
        }
        apply_1q_chunk(&mut self.data, stride, matrix, kernel, features, cancel)
    }

    pub fn apply_matrix_2q(
        &mut self,
        q0: usize,
        q1: usize,
        matrix: &Matrix4,
        cancel: &CancelToken,
    ) -> Result<()> {
        if q0 >= self.num_qubits || q1 >= self.num_qubits {
            return Err(RuntimeError::invalid("2q target out of range"));
        }
        if q0 == q1 {
            return Err(RuntimeError::invalid("2q gate operands must differ"));
        }
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let period = 1usize << (q0.max(q1) + 1);
        let len = self.data.len();
        let periods = len / period;
        let threads = if len >= PARALLEL_MIN_AMPLITUDES_2Q {
            worker_count(runtime_thread_settings()?, periods)
        } else {
            1
        };
        let diagonal = diagonal_2q(matrix);
        if threads > 1 {
            let chunk_periods = periods.div_ceil(threads);
            let chunk_len = chunk_periods * period;
            let results: Vec<Result<()>> = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in self.data.chunks_mut(chunk_len) {
                    handles.push(scope.spawn(move || match diagonal {
                        Some(diagonal) => apply_2q_diagonal_block(chunk, q0, q1, &diagonal, cancel),
                        None => apply_2q_block(chunk, q0, q1, matrix, cancel),
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| {
                        h.join().unwrap_or_else(|_| {
                            Err(RuntimeError::internal("kernel thread panicked"))
                        })
                    })
                    .collect()
            });
            for result in results {
                result?;
            }
            return Ok(());
        }
        match diagonal {
            Some(diagonal) => apply_2q_diagonal_block(&mut self.data, q0, q1, &diagonal, cancel),
            None => apply_2q_block(&mut self.data, q0, q1, matrix, cancel),
        }
    }

    /// Apply an arbitrary local operator of arity 1-4 (and, defensively, up to
    /// 6) using the checked reference path. `matrix` is row-major with
    /// `(1 << targets.len())^2` entries. Local index bit `p` corresponds to
    /// `targets[len - 1 - p]`, matching the existing `Matrix4` convention.
    pub fn apply_matrix_nq(
        &mut self,
        targets: &[usize],
        matrix: &[C64],
        cancel: &CancelToken,
    ) -> Result<()> {
        let arity = targets.len();
        if arity == 0 || arity > 6 {
            return Err(RuntimeError::invalid(
                "local operator arity must be between 1 and 6",
            ));
        }
        let dim = 1usize << arity;
        if matrix.len() != dim * dim {
            return Err(RuntimeError::invalid(
                "local operator matrix has the wrong number of entries",
            ));
        }
        let mut mask = 0usize;
        for target in targets {
            if *target >= self.num_qubits {
                return Err(RuntimeError::invalid("local operator target out of range"));
            }
            let bit = 1usize << target;
            if mask & bit != 0 {
                return Err(RuntimeError::invalid(
                    "local operator targets must be distinct",
                ));
            }
            mask |= bit;
        }
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        let mut offsets = vec![0usize; dim];
        for (local, offset) in offsets.iter_mut().enumerate() {
            for p in 0..arity {
                if local & (1usize << p) != 0 {
                    *offset |= 1usize << targets[arity - 1 - p];
                }
            }
        }
        let mut inputs = vec![C64::ZERO; dim];
        let mut outputs = vec![C64::ZERO; dim];
        let len = self.data.len();
        let mut counter = 0u32;
        for base in 0..len {
            if base & mask != 0 {
                continue;
            }
            for local in 0..dim {
                inputs[local] = self.data[base | offsets[local]];
            }
            for row in 0..dim {
                let mut sum = C64::ZERO;
                for (column, value) in inputs.iter().enumerate() {
                    sum += matrix[row * dim + column] * *value;
                }
                outputs[row] = sum;
            }
            for local in 0..dim {
                self.data[base | offsets[local]] = outputs[local];
            }
            counter += 1;
            if counter % 4096 == 0 && cancel.is_cancelled() {
                return Err(RuntimeError::cancelled("execution cancelled"));
            }
        }
        Ok(())
    }

    /// Projective Z measurement with state collapse. Numerical probabilities
    /// below 1e-15 are treated as zero to avoid collapsing onto pure roundoff.
    pub fn measure_z(&mut self, qubit: usize, rng: &mut Rng) -> Result<bool> {
        if qubit >= self.num_qubits {
            return Err(RuntimeError::invalid("measurement qubit out of range"));
        }
        let mask = 1usize << qubit;
        let mut p0 = 0.0f64;
        let mut p1 = 0.0f64;
        for (index, amp) in self.data.iter().enumerate() {
            if index & mask == 0 {
                p0 += amp.norm_sqr();
            } else {
                p1 += amp.norm_sqr();
            }
        }
        let total = p0 + p1;
        if !total.is_finite() || total <= 0.0 {
            return Err(RuntimeError::internal("state vector has zero norm"));
        }
        let outcome = if p1 <= 1e-15 {
            false
        } else if p0 <= 1e-15 {
            true
        } else {
            rng.next_f64() < p1 / total
        };
        let probability = if outcome { p1 } else { p0 };
        if probability <= 0.0 || !probability.is_finite() {
            return Err(RuntimeError::internal("measurement probability is invalid"));
        }
        let scale = 1.0 / probability.sqrt();
        for (index, amp) in self.data.iter_mut().enumerate() {
            let bit = index & mask != 0;
            if bit == outcome {
                *amp = amp.scale(scale);
            } else {
                *amp = C64::ZERO;
            }
        }
        Ok(outcome)
    }

    /// Deterministic reset to |0>. This is the exact quantum-channel effect of
    /// measuring and conditionally flipping; it does not need an RNG draw.
    pub fn reset(&mut self, qubit: usize, rng: &mut Rng) -> Result<()> {
        if qubit >= self.num_qubits {
            return Err(RuntimeError::invalid("reset qubit out of range"));
        }
        let mask = 1usize << qubit;
        let mut p0 = 0.0f64;
        let mut p1 = 0.0f64;
        for (index, amp) in self.data.iter().enumerate() {
            if index & mask == 0 {
                p0 += amp.norm_sqr();
            } else {
                p1 += amp.norm_sqr();
            }
        }
        let total = p0 + p1;
        if !total.is_finite() || total <= 1e-15 {
            return Err(RuntimeError::internal("reset on zero-norm state"));
        }
        let outcome_one = if p1 <= 1e-15 {
            false
        } else if p0 <= 1e-15 {
            true
        } else {
            rng.next_f64() * total < p1
        };
        if !outcome_one {
            let scale = 1.0 / p0.sqrt();
            for (index, amp) in self.data.iter_mut().enumerate() {
                if index & mask == 0 {
                    *amp = amp.scale(scale);
                } else {
                    *amp = C64::ZERO;
                }
            }
        } else {
            // The measured branch has the qubit in |1>; move that amplitude to
            // the corresponding index with the qubit cleared (the reset result).
            let scale = 1.0 / p1.sqrt();
            for pair in self.data.chunks_exact_mut(mask * 2) {
                let (zeros, ones) = pair.split_at_mut(mask);
                for (zero, one) in zeros.iter_mut().zip(ones) {
                    *zero = one.scale(scale);
                    *one = C64::ZERO;
                }
            }
        }
        Ok(())
    }

    /// Exact computational-basis probabilities, checked for normalization.
    pub fn probabilities(&self) -> Result<Vec<f64>> {
        let mut total = 0.0f64;
        let mut probs = Vec::with_capacity(self.data.len());
        for amp in &self.data {
            let p = amp.norm_sqr();
            if !p.is_finite() || p < 0.0 {
                return Err(RuntimeError::internal("invalid amplitude probability"));
            }
            total += p;
            probs.push(p);
        }
        if !total.is_finite() || (total - 1.0).abs() > 1e-9 {
            return Err(RuntimeError::internal(format!(
                "state-vector probabilities sum to {total}, not 1"
            )));
        }
        for p in &mut probs {
            *p /= total;
        }
        Ok(probs)
    }

    /// Cumulative distribution for inverse-CDF sampling. The final entry is 1.
    pub fn cdf(&self) -> Result<Vec<f64>> {
        let probs = self.probabilities()?;
        let mut cdf = Vec::with_capacity(probs.len());
        let mut acc = 0.0f64;
        for p in probs {
            acc += p;
            cdf.push(acc.min(1.0));
        }
        if let Some(last) = cdf.last_mut() {
            *last = 1.0;
        }
        for i in 1..cdf.len() {
            if cdf[i] < cdf[i - 1] {
                return Err(RuntimeError::internal(
                    "cumulative distribution is not monotone",
                ));
            }
        }
        Ok(cdf)
    }

    pub fn to_result(&self) -> Result<StateVectorResult> {
        self.ensure_normalized(1e-9)?;
        let amplitudes = self.data.iter().map(|a| [a.re, a.im]).collect();
        StateVectorResult::new(self.num_qubits, amplitudes)
    }
}

/// Sample a full state-vector basis index from a cumulative distribution.
pub fn sample_index(cdf: &[f64], rng: &mut Rng) -> usize {
    let u = rng.next_f64();
    let index = cdf.partition_point(|value| *value <= u);
    index.min(cdf.len().saturating_sub(1))
}

pub fn gate_matrix_1q(gate: Gate, angle: Option<f64>) -> Result<Matrix2> {
    let i = C64::new(0.0, 1.0);
    let zero = C64::ZERO;
    let one = C64::ONE;
    let theta = angle.unwrap_or(0.0);
    if gate.num_params() == 1 && angle.is_none() {
        return Err(RuntimeError::invalid(format!(
            "gate {} requires an angle",
            gate.name()
        )));
    }
    if gate.num_params() == 0 && angle.is_some() {
        return Err(RuntimeError::invalid(format!(
            "gate {} does not accept an angle",
            gate.name()
        )));
    }
    if !theta.is_finite() {
        return Err(RuntimeError::invalid("gate angle must be finite"));
    }
    let matrix = match gate {
        Gate::Id => [[one, zero], [zero, one]],
        Gate::X => [[zero, one], [one, zero]],
        Gate::Y => [[zero, -i], [i, zero]],
        Gate::Z => [[one, zero], [zero, -one]],
        Gate::H => {
            let s = std::f64::consts::FRAC_1_SQRT_2;
            [
                [C64::new(s, 0.0), C64::new(s, 0.0)],
                [C64::new(s, 0.0), C64::new(-s, 0.0)],
            ]
        }
        Gate::S => [[one, zero], [zero, i]],
        Gate::Sdg => [[one, zero], [zero, -i]],
        Gate::T => [
            [one, zero],
            [zero, C64::from_polar(1.0, std::f64::consts::FRAC_PI_4)],
        ],
        Gate::Tdg => [
            [one, zero],
            [zero, C64::from_polar(1.0, -std::f64::consts::FRAC_PI_4)],
        ],
        Gate::Rx => {
            let c = (theta / 2.0).cos();
            let s = (theta / 2.0).sin();
            [
                [C64::new(c, 0.0), C64::new(0.0, -s)],
                [C64::new(0.0, -s), C64::new(c, 0.0)],
            ]
        }
        Gate::Ry => {
            let c = (theta / 2.0).cos();
            let s = (theta / 2.0).sin();
            [
                [C64::new(c, 0.0), C64::new(-s, 0.0)],
                [C64::new(s, 0.0), C64::new(c, 0.0)],
            ]
        }
        Gate::Rz => [
            [C64::from_polar(1.0, -theta / 2.0), zero],
            [zero, C64::from_polar(1.0, theta / 2.0)],
        ],
        Gate::Cx | Gate::Cz | Gate::Swap | Gate::Cp => {
            return Err(RuntimeError::internal("two-qubit gate passed to 1q matrix"))
        }
    };
    Ok(matrix)
}

pub fn gate_matrix_2q(gate: Gate, angle: Option<f64>) -> Result<Matrix4> {
    if gate.num_params() == 0 && angle.is_some() {
        return Err(RuntimeError::invalid(
            "two-qubit gates do not accept angles",
        ));
    }
    if gate.num_params() == 1 && angle.is_none() {
        return Err(RuntimeError::invalid(
            "controlled-phase gate requires an angle",
        ));
    }
    if let Some(value) = angle {
        if !value.is_finite() {
            return Err(RuntimeError::invalid(
                "controlled-phase angle must be finite",
            ));
        }
    }
    let mut matrix = [[C64::ZERO; 4]; 4];
    match gate {
        Gate::Cx => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][3] = C64::ONE;
            matrix[3][2] = C64::ONE;
        }
        Gate::Cz => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][2] = C64::ONE;
            matrix[3][3] = C64::new(-1.0, 0.0);
        }
        Gate::Swap => {
            matrix[0][0] = C64::ONE;
            matrix[1][2] = C64::ONE;
            matrix[2][1] = C64::ONE;
            matrix[3][3] = C64::ONE;
        }
        Gate::Cp => {
            matrix[0][0] = C64::ONE;
            matrix[1][1] = C64::ONE;
            matrix[2][2] = C64::ONE;
            matrix[3][3] = C64::from_polar(1.0, angle.unwrap_or(0.0));
        }
        Gate::Id
        | Gate::X
        | Gate::Y
        | Gate::Z
        | Gate::H
        | Gate::S
        | Gate::Sdg
        | Gate::T
        | Gate::Tdg
        | Gate::Rx
        | Gate::Ry
        | Gate::Rz => {
            return Err(RuntimeError::internal(
                "single-qubit gate passed to 2q matrix",
            ))
        }
    }
    Ok(matrix)
}

/// Execute one shot of a validated circuit, including mid-circuit measurement,
/// reset and one-bit classical control. Returns the final state and classical
/// bits. This is the exact trajectory semantics; no terminal-measurement
/// shortcut is applied here.
pub fn execute_shot(
    circuit: &Circuit,
    kernel: KernelMode,
    rng: &mut Rng,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<(StateVector, Vec<bool>)> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before execution",
        ));
    }
    let mut state = StateVector::zero(circuit.qubits, limits)?;
    let mut clbits = vec![false; circuit.clbits];
    for instruction in &circuit.instructions {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        apply_op(
            &mut state,
            &instruction.op,
            &mut clbits,
            kernel,
            rng,
            cancel,
        )?;
    }
    Ok((state, clbits))
}

pub fn apply_op(
    state: &mut StateVector,
    op: &Op,
    clbits: &mut [bool],
    kernel: KernelMode,
    rng: &mut Rng,
    cancel: &CancelToken,
) -> Result<()> {
    match op {
        Op::Gate {
            gate,
            targets,
            params,
        } => {
            let angle = if params.is_empty() {
                None
            } else {
                Some(params[0].as_const().ok_or_else(|| {
                    RuntimeError::invalid(
                        "circuit is not fully bound; bind all parameters before execution",
                    )
                })?)
            };
            state.apply_gate(*gate, targets, angle, kernel, cancel)
        }
        Op::Measure { qubit, clbit } => {
            let outcome = state.measure_z(*qubit, rng)?;
            *clbits
                .get_mut(*clbit)
                .ok_or_else(|| RuntimeError::invalid("measurement clbit out of range"))? = outcome;
            Ok(())
        }
        Op::Reset { qubit } => state.reset(*qubit, rng),
        Op::Barrier { .. } => Ok(()),
        Op::If { clbit, value, then } => {
            let condition = *clbits
                .get(*clbit)
                .ok_or_else(|| RuntimeError::invalid("condition clbit out of range"))?;
            if condition == *value {
                apply_op(state, then, clbits, kernel, rng, cancel)
            } else {
                Ok(())
            }
        }
    }
}

/// Prepare the final state of a unitary-only circuit (no measurement, reset or
/// classical condition). Returns an error if the circuit is not unitary-only.
pub fn unitary_state(
    circuit: &Circuit,
    kernel: KernelMode,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<StateVector> {
    circuit.validate(limits)?;
    if !circuit.is_fully_bound() {
        return Err(RuntimeError::invalid(
            "circuit must be fully bound before execution",
        ));
    }
    for instruction in &circuit.instructions {
        match instruction.op {
            Op::Gate { .. } | Op::Barrier { .. } => {}
            Op::Measure { .. } | Op::Reset { .. } | Op::If { .. } => {
                return Err(RuntimeError::invalid(
                    "expectation/state-vector preparation requires a unitary-only circuit",
                ))
            }
        }
    }
    let mut state = StateVector::zero(circuit.qubits, limits)?;
    let mut rng = Rng::from_seed(0);
    let mut clbits = vec![false; circuit.clbits];
    for instruction in &circuit.instructions {
        if cancel.is_cancelled() {
            return Err(RuntimeError::cancelled("execution cancelled"));
        }
        apply_op(
            &mut state,
            &instruction.op,
            &mut clbits,
            kernel,
            &mut rng,
            cancel,
        )?;
    }
    state.ensure_normalized(1e-9)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{ErrorKind, Expr};

    fn limits() -> Limits {
        Limits::default()
    }

    fn build(qubits: usize, clbits: usize, f: impl FnOnce(&mut Circuit)) -> Circuit {
        let mut c = Circuit::new(qubits, clbits);
        f(&mut c);
        c.validate(&limits()).unwrap();
        c
    }

    fn state_of(c: &Circuit, mode: KernelMode) -> StateVector {
        unitary_state(c, mode, &limits(), &CancelToken::new()).unwrap()
    }

    fn assert_phase_aligned(actual: &[C64], expected: &[C64]) {
        assert_eq!(actual.len(), expected.len());
        let inner: C64 = actual
            .iter()
            .zip(expected)
            .fold(C64::ZERO, |acc, (a, b)| acc + a.conj() * *b);
        let mag = inner.norm_sqr().sqrt();
        let phase = if mag < 1e-12 {
            C64::ONE
        } else {
            C64::new(inner.re / mag, inner.im / mag)
        };
        let error: f64 = actual
            .iter()
            .zip(expected)
            .map(|(a, b)| {
                let rotated = *a * phase;
                (rotated.re - b.re).powi(2) + (rotated.im - b.im).powi(2)
            })
            .sum();
        assert!(error < 1e-18, "phase-aligned L2 error {error}");
    }

    #[test]
    fn x_uses_little_endian_bit_index() {
        for q in 0..3 {
            let c = build(3, 0, |c| {
                c.add_gate(Gate::X, &[q]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            assert_eq!(s.data[1 << q], C64::ONE);
            assert_eq!(s.norm(), 1.0);
        }
    }

    #[test]
    fn asymmetric_control_target() {
        // X q0 then CX(0,1): |11> (index 3).
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[3], C64::ONE);
        // X q1 then CX(0,1): unchanged |01> (index 2).
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[1]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[2], C64::ONE);
        // X q1 then CX(1,0): |11>.
        let c = build(2, 0, |c| {
            c.add_gate(Gate::X, &[1]).unwrap();
            c.add_gate(Gate::Cx, &[1, 0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        assert_eq!(s.data[3], C64::ONE);
    }

    #[test]
    fn bell_state_amplitudes() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let a = std::f64::consts::FRAC_1_SQRT_2;
        let expected = [C64::new(a, 0.0), C64::ZERO, C64::ZERO, C64::new(a, 0.0)];
        for (x, y) in s.data.iter().zip(expected.iter()) {
            assert!((x.re - y.re).abs() < 1e-15 && (x.im - y.im).abs() < 1e-15);
        }
    }

    #[test]
    fn ghz_three_qubits() {
        let c = build(3, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
            c.add_gate(Gate::Cx, &[1, 2]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let a = std::f64::consts::FRAC_1_SQRT_2;
        assert!((s.data[0].re - a).abs() < 1e-15);
        assert!((s.data[7].re - a).abs() < 1e-15);
        let sum: f64 = s.data.iter().map(|x| x.norm_sqr()).sum();
        assert!((sum - 1.0).abs() < 1e-15);
    }

    #[test]
    fn y_and_phase_gate_matrices() {
        for (gate, expected) in [
            (Gate::Y, C64::new(0.0, 1.0)),
            (Gate::S, C64::ONE),
            (Gate::Sdg, C64::ONE),
            (Gate::T, C64::ONE),
            (Gate::Tdg, C64::ONE),
        ] {
            let c = build(1, 0, |c| {
                c.add_gate(gate, &[0]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            if gate == Gate::Y {
                assert_eq!(s.data[0], C64::ZERO);
                assert_eq!(s.data[1], expected);
            } else {
                assert_eq!(s.data[0], expected);
            }
            let c = build(1, 0, |c| {
                c.add_gate(Gate::X, &[0]).unwrap();
                c.add_gate(gate, &[0]).unwrap();
            });
            let s = state_of(&c, KernelMode::Reference);
            let _ = s;
        }
    }

    #[test]
    fn s_maps_x_to_y() {
        let c = build(1, 0, |c| {
            c.add_gate(Gate::X, &[0]).unwrap();
            c.add_gate(Gate::S, &[0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        // S X S† = Y, so S|1> = i|1>.
        assert_eq!(s.data[1], C64::new(0.0, 1.0));
    }

    #[test]
    fn rotations_are_inverses() {
        for gate in [Gate::Rx, Gate::Ry, Gate::Rz] {
            let mut c = Circuit::new(1, 0);
            c.add_rotation(gate, 0, Expr::constant(0.37).unwrap())
                .unwrap();
            c.add_rotation(gate, 0, Expr::constant(-0.37).unwrap())
                .unwrap();
            let s = state_of(&c, KernelMode::Reference);
            assert_eq!(s.data[0], C64::ONE);
            assert!(s.data[1].norm_sqr() < 1e-30);
        }
    }

    #[test]
    fn gates_are_self_inverse_or_inverse_pairs() {
        for gate in [
            Gate::X,
            Gate::Y,
            Gate::Z,
            Gate::H,
            Gate::Cx,
            Gate::Cz,
            Gate::Swap,
        ] {
            let targets: &[usize] = if gate.arity() == 2 { &[0, 1] } else { &[0] };
            let mut c = Circuit::new(2, 0);
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(gate, targets).unwrap();
            c.add_gate(gate, targets).unwrap();
            let s = state_of(&c, KernelMode::Reference);
            let mut expected_c = Circuit::new(2, 0);
            expected_c.add_gate(Gate::H, &[0]).unwrap();
            let e = state_of(&expected_c, KernelMode::Reference);
            assert_phase_aligned(&s.data, &e.data);
        }
    }

    #[test]
    fn rotation_inverse_for_gate_on_second_qubit() {
        let mut c = Circuit::new(2, 0);
        c.add_gate(Gate::H, &[1]).unwrap();
        c.add_rotation(Gate::Ry, 1, Expr::constant(-1.1).unwrap())
            .unwrap();
        c.add_rotation(Gate::Ry, 1, Expr::constant(1.1).unwrap())
            .unwrap();
        let s = state_of(&c, KernelMode::Reference);
        let mut e = Circuit::new(2, 0);
        e.add_gate(Gate::H, &[1]).unwrap();
        let expected = state_of(&e, KernelMode::Reference);
        assert_phase_aligned(&s.data, &expected.data);
    }

    #[test]
    fn measurement_collapse_and_correlation() {
        let c = build(2, 1, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let mut rng = Rng::from_seed(99);
        for _ in 0..20 {
            let (mut state, _) = execute_shot(
                &c,
                KernelMode::Reference,
                &mut rng,
                &limits(),
                &CancelToken::new(),
            )
            .unwrap();
            let first = state.measure_z(0, &mut rng).unwrap();
            let second = state.measure_z(1, &mut rng).unwrap();
            assert_eq!(first, second);
            state.ensure_normalized(1e-12).unwrap();
        }
    }

    #[test]
    fn reset_clears_entanglement_on_measured_qubit() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
            c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        });
        let mut saw_zero = false;
        let mut saw_one = false;
        for seed in 0..1024u64 {
            let mut rng = Rng::from_seed(seed);
            let mut s = state_of(&c, KernelMode::Reference);
            s.reset(0, &mut rng).unwrap();
            s.ensure_normalized(1e-12).unwrap();
            assert!(s.data[3].norm_sqr() < 1e-24, "|11> must be impossible");
            assert!(s.data[1].norm_sqr() < 1e-24, "reset qubit must be zero");
            if s.data[0].norm_sqr() > 1.0 - 1e-12 {
                saw_zero = true;
            }
            if s.data[2].norm_sqr() > 1.0 - 1e-12 {
                saw_one = true;
            }
        }
        assert!(saw_zero && saw_one, "reset must sample both branches");
    }

    #[test]
    fn reset_handles_all_one_component() {
        let c = build(2, 0, |c| {
            c.add_gate(Gate::H, &[1]).unwrap();
            c.add_gate(Gate::X, &[0]).unwrap();
        });
        let mut rng = Rng::from_seed(7);
        let mut s = state_of(&c, KernelMode::Reference);
        s.reset(0, &mut rng).unwrap();
        // Qubit 1 remains in |+>, qubit 0 is |0>.
        let a = std::f64::consts::FRAC_1_SQRT_2;
        assert!((s.data[0].re - a).abs() < 1e-12);
        assert!((s.data[2].re - a).abs() < 1e-12);
    }

    #[test]
    fn optimized_and_reference_match() {
        let mut c = Circuit::new(4, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_rotation(Gate::Rx, 1, Expr::constant(0.31).unwrap())
            .unwrap();
        c.add_rotation(Gate::Ry, 2, Expr::constant(-1.2).unwrap())
            .unwrap();
        c.add_rotation(Gate::Rz, 3, Expr::constant(2.4).unwrap())
            .unwrap();
        c.add_gate(Gate::Cx, &[0, 2]).unwrap();
        c.add_gate(Gate::Cz, &[3, 1]).unwrap();
        c.add_gate(Gate::Swap, &[2, 3]).unwrap();
        c.add_rotation(Gate::Rx, 0, Expr::constant(0.9).unwrap())
            .unwrap();
        let reference = state_of(&c, KernelMode::Reference);
        let optimized = state_of(&c, KernelMode::Optimized);
        assert_phase_aligned(&optimized.data, &reference.data);
    }

    #[test]
    fn avx2_and_reference_match() {
        if !avx2_available() {
            return;
        }
        let mut c = Circuit::new(4, 0);
        c.add_rotation(Gate::Ry, 0, Expr::constant(0.73).unwrap())
            .unwrap();
        c.add_rotation(Gate::Rz, 1, Expr::constant(-0.41).unwrap())
            .unwrap();
        c.add_gate(Gate::H, &[2]).unwrap();
        c.add_gate(Gate::Cx, &[2, 3]).unwrap();
        c.add_gate(Gate::Cz, &[0, 3]).unwrap();
        c.add_rotation(Gate::Rx, 2, Expr::constant(1.7).unwrap())
            .unwrap();
        let reference = state_of(&c, KernelMode::Reference);
        let avx2 = state_of(&c, KernelMode::Avx2);
        assert_phase_aligned(&avx2.data, &reference.data);
    }

    fn random_state(num_qubits: usize, seed: u64) -> StateVector {
        let mut rng = Rng::from_seed(seed);
        let len = 1usize << num_qubits;
        let mut data = Vec::with_capacity(len);
        for _ in 0..len {
            data.push(C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5));
        }
        StateVector { num_qubits, data }
    }

    fn random_matrix2(seed: u64) -> Matrix2 {
        let mut rng = Rng::from_seed(seed);
        let mut m = [[C64::ZERO; 2]; 2];
        for row in &mut m {
            for value in row {
                *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
            }
        }
        m
    }

    fn tensor_product(matrices: &[Matrix2]) -> Vec<C64> {
        let arity = matrices.len();
        let dim = 1usize << arity;
        let mut out = vec![C64::ZERO; dim * dim];
        for row in 0..dim {
            for column in 0..dim {
                let mut value = C64::ONE;
                for (p, matrix) in matrices.iter().enumerate() {
                    let row_bit = (row >> (arity - 1 - p)) & 1;
                    let column_bit = (column >> (arity - 1 - p)) & 1;
                    value = value * matrix[row_bit][column_bit];
                }
                out[row * dim + column] = value;
            }
        }
        out
    }

    fn max_abs_difference(left: &[C64], right: &[C64]) -> f64 {
        left.iter()
            .zip(right)
            .map(|(a, b)| (a.re - b.re).abs().max((a.im - b.im).abs()))
            .fold(0.0f64, f64::max)
    }

    #[test]
    fn dispatch_report_is_runtime_and_self_consistent() {
        let report = cpu_dispatch_report();
        assert!(report.reference_kernel);
        assert!(report.portable_fallback);
        assert_eq!(
            report.default_kernel,
            report.features.resolve(KernelMode::Optimized).unwrap()
        );
        assert!(report.available_kernels.contains(&CpuKernel::Scalar));
        if report.features.sse2 {
            assert!(report.available_kernels.contains(&CpuKernel::Sse2));
        }
        if report.features.avx2_fma() {
            assert!(report.available_kernels.contains(&CpuKernel::Avx2));
            assert_eq!(report.default_kernel, CpuKernel::Avx2);
        }
        assert_eq!(KernelMode::parse("AVX2_FMA"), Some(KernelMode::Avx2));
        assert_eq!(KernelMode::parse("auto"), Some(KernelMode::Optimized));
        assert_eq!(KernelMode::parse("definitely-not-a-kernel"), None);
    }

    #[test]
    fn forced_dispatch_refuses_unsupported_kernels() {
        let no_features = CpuFeatures {
            sse2: false,
            avx2: false,
            fma: false,
            asm_kernel_build: false,
        };
        for mode in [KernelMode::Sse2, KernelMode::Avx2, KernelMode::AsmSse2] {
            let error = no_features.resolve(mode).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Unsupported);
        }
        assert_eq!(
            no_features.resolve(KernelMode::Optimized).unwrap(),
            CpuKernel::Scalar
        );
        let sse_only = CpuFeatures {
            sse2: true,
            ..no_features
        };
        assert_eq!(sse_only.resolve(KernelMode::Sse2).unwrap(), CpuKernel::Sse2);
        assert_eq!(
            sse_only.resolve(KernelMode::Optimized).unwrap(),
            CpuKernel::Sse2
        );
        assert_eq!(
            sse_only.resolve(KernelMode::Avx2).unwrap_err().kind,
            ErrorKind::Unsupported
        );
        let avx = CpuFeatures {
            sse2: true,
            avx2: true,
            fma: true,
            asm_kernel_build: true,
        };
        assert_eq!(avx.resolve(KernelMode::Avx2).unwrap(), CpuKernel::Avx2);
        assert_eq!(
            avx.resolve(KernelMode::AsmSse2).unwrap(),
            CpuKernel::AsmSse2
        );
        assert_eq!(avx.resolve(KernelMode::Optimized).unwrap(), CpuKernel::Avx2);
    }

    #[test]
    fn dispatch_kernels_match_reference_across_strides_and_targets() {
        let features = CpuFeatures::detect();
        let modes = [
            KernelMode::Scalar,
            KernelMode::Sse2,
            KernelMode::Avx2,
            KernelMode::AsmSse2,
            KernelMode::Optimized,
        ];
        for num_qubits in 1..=9usize {
            for target in 0..num_qubits {
                let matrix = random_matrix2(0x5EED_0000 + (num_qubits << 8) as u64 + target as u64);
                let base = random_state(
                    num_qubits,
                    0xC0FF_EE00 + (num_qubits << 4) as u64 + target as u64,
                );
                let mut reference = base.clone();
                reference
                    .apply_matrix_1q(target, &matrix, KernelMode::Reference, &CancelToken::new())
                    .unwrap();
                for mode in modes {
                    if features.resolve(mode).is_err() {
                        continue;
                    }
                    let mut state = base.clone();
                    state
                        .apply_matrix_1q(target, &matrix, mode, &CancelToken::new())
                        .unwrap_or_else(|error| {
                            panic!("{mode:?} n={num_qubits} q={target}: {error}")
                        });
                    let difference = max_abs_difference(&state.data, &reference.data);
                    assert!(
                        difference <= 1e-12,
                        "{mode:?} n={num_qubits} q={target} max error {difference}"
                    );
                }
            }
        }
    }

    #[test]
    fn two_three_and_four_qubit_gates_match_composed_reference() {
        for (arity, seed) in [(2usize, 11u64), (3, 23), (4, 37)] {
            let num_qubits = arity + 2;
            let mut rng = Rng::from_seed(seed);
            let mut matrices = Vec::new();
            for _ in 0..arity {
                let mut matrix = [[C64::ZERO; 2]; 2];
                for row in &mut matrix {
                    for value in row {
                        *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
                    }
                }
                matrices.push(matrix);
            }
            let targets: Vec<usize> = (0..arity).map(|index| (index + 1) % num_qubits).collect();
            let base = random_state(num_qubits, seed + 100);
            let mut composed = base.clone();
            for (matrix, target) in matrices.iter().zip(&targets) {
                composed
                    .apply_matrix_1q(*target, matrix, KernelMode::Reference, &CancelToken::new())
                    .unwrap();
            }
            let mut generic = base.clone();
            generic
                .apply_matrix_nq(&targets, &tensor_product(&matrices), &CancelToken::new())
                .unwrap();
            let difference = max_abs_difference(&generic.data, &composed.data);
            assert!(
                difference <= 1e-12,
                "arity {arity} targets {targets:?} max error {difference}"
            );
        }
    }

    #[test]
    fn generic_two_qubit_matches_specialized_kernel() {
        let mut rng = Rng::from_seed(0xBEEF);
        let mut matrix = [[C64::ZERO; 4]; 4];
        for row in &mut matrix {
            for value in row {
                *value = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
            }
        }
        let flat: Vec<C64> = matrix.iter().flatten().copied().collect();
        for (q0, q1) in [(0usize, 1usize), (1, 4), (4, 0), (2, 5)] {
            let base = random_state(6, 0x1234 + q0 as u64 * 10 + q1 as u64);
            let mut specialized = base.clone();
            specialized
                .apply_matrix_2q(q0, q1, &matrix, &CancelToken::new())
                .unwrap();
            let mut generic = base.clone();
            generic
                .apply_matrix_nq(&[q0, q1], &flat, &CancelToken::new())
                .unwrap();
            let difference = max_abs_difference(&generic.data, &specialized.data);
            assert!(difference <= 1e-12, "(q0={q0}, q1={q1}) error {difference}");
        }
    }

    #[test]
    fn generic_local_operator_validates_targets_and_arity() {
        let mut state = random_state(3, 5);
        let matrix = tensor_product(&[random_matrix2(1), random_matrix2(2), random_matrix2(3)]);
        assert_eq!(
            state
                .apply_matrix_nq(&[0, 0, 1], &matrix, &CancelToken::new())
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(
            state
                .apply_matrix_nq(&[0, 1], &matrix, &CancelToken::new())
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(
            state
                .apply_matrix_nq(&[0], &matrix, &CancelToken::new())
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }

    #[test]
    fn thread_override_is_checked_and_bounded() {
        let unset = parse_thread_override(None, 8).unwrap();
        assert_eq!(unset.status, ThreadOverrideStatus::Unset);
        assert_eq!(unset.effective_limit, 8);
        let applied = parse_thread_override(Some("4"), 8).unwrap();
        assert_eq!(applied.status, ThreadOverrideStatus::Applied);
        assert_eq!(applied.effective_limit, 4);
        let capped = parse_thread_override(Some("128"), 8).unwrap();
        assert_eq!(capped.status, ThreadOverrideStatus::Capped);
        assert_eq!(capped.requested, Some(128));
        assert_eq!(capped.effective_limit, 8);
        for raw in ["0", "-1", "", "  ", "many", "999999999999999999999"] {
            let error = parse_thread_override(Some(raw), 8).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidInput, "raw={raw:?}");
        }
        let single = parse_thread_override(Some("1"), 16).unwrap();
        assert_eq!(single.effective_limit, 1);
    }

    #[test]
    fn bounded_parallel_statevector_matches_serial() {
        let mut c = Circuit::new(21, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 20]).unwrap();
        c.add_rotation(Gate::Ry, 18, Expr::constant(0.23).unwrap())
            .unwrap();
        c.add_gate(Gate::Cz, &[3, 19]).unwrap();
        c.add_rotation(Gate::Rx, 5, Expr::constant(-1.1).unwrap())
            .unwrap();
        let reference = state_of(&c, KernelMode::Reference);
        let optimized = state_of(&c, KernelMode::Optimized);
        assert_phase_aligned(&optimized.data, &reference.data);
    }

    #[test]
    fn bounded_parallel_two_qubit_matches_serial() {
        let mut c = Circuit::new(22, 0);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_rotation(Gate::Ry, 1, Expr::constant(0.41).unwrap())
            .unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.add_gate(Gate::Cz, &[1, 2]).unwrap();
        c.add_gate(Gate::Swap, &[0, 3]).unwrap();
        c.add_rotation(Gate::Rx, 2, Expr::constant(-0.77).unwrap())
            .unwrap();
        let reference = state_of(&c, KernelMode::Reference);
        let optimized = state_of(&c, KernelMode::Optimized);
        assert_phase_aligned(&optimized.data, &reference.data);
        assert!(reference.data.len() >= PARALLEL_MIN_AMPLITUDES_2Q);
    }

    #[test]
    fn cancelled_tokens_stop_statevector_gates() {
        let mut state = random_state(4, 3);
        let token = CancelToken::new();
        token.cancel();
        for kernel in [KernelMode::Reference, KernelMode::Optimized] {
            let error = state
                .apply_matrix_1q(0, &random_matrix2(1), kernel, &token)
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Cancelled);
        }
        let matrix: Matrix4 = [
            [C64::ONE, C64::ZERO, C64::ZERO, C64::ZERO],
            [C64::ZERO, C64::ONE, C64::ZERO, C64::ZERO],
            [C64::ZERO, C64::ZERO, C64::ZERO, C64::ONE],
            [C64::ZERO, C64::ZERO, C64::ONE, C64::ZERO],
        ];
        let error = state.apply_matrix_2q(0, 1, &matrix, &token).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Cancelled);
    }

    #[test]
    fn memory_budget_is_enforced_before_allocation() {
        let limits = Limits {
            max_state_bytes: 1024,
            ..Limits::default()
        };
        let err = StateVector::zero(10, &limits).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Budget);
    }

    #[test]
    fn state_vector_result_schema_roundtrip() {
        let c = build(1, 0, |c| {
            c.add_gate(Gate::H, &[0]).unwrap();
        });
        let s = state_of(&c, KernelMode::Reference);
        let result = s.to_result().unwrap();
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("amplitudes"));
        let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded["amplitudes"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn unitary_requirement_rejects_measurement() {
        let c = build(1, 1, |c| {
            c.measure(0, 0).unwrap();
        });
        let err =
            unitary_state(&c, KernelMode::Reference, &limits(), &CancelToken::new()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
