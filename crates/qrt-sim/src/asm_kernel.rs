//! Hand-written x86-64 assembly kernel for applying a single-qubit gate to a
//! strided pair representation of a state vector.
//!
//! Safety rationale:
//! - The function is a leaf function with no calls, allocation or unwinding.
//! - Only caller-saved XMM registers and explicitly saved callee-saved GPRs are
//!   touched.
//! - The Rust wrapper is only called with a power-of-two `stride`, a non-empty
//!   amplitude slice whose length is a multiple of `2*stride`, and a matrix whose
//!   memory layout is the documented contiguous `[f64; 8]` form of `Matrix2`.
//! - Parity with the scalar reference kernel is tested for every stride and
//!   target qubit position on randomly generated matrices and states.
//!
//! The rest of the runtime intentionally remains memory-safe Rust; the assembly
//! boundary is limited to this numerically hot loop.

use crate::complex::{Matrix2, C64};

#[cfg(all(target_arch = "x86_64", feature = "asm-kernel"))]
mod imp {
    use super::*;

    unsafe extern "C" {
        #[cfg_attr(target_vendor = "apple", link_name = "\u{1}qrt_asm_apply_1q")]
        fn qrt_asm_apply_1q(data: *mut f64, len: usize, stride: usize, m: *const f64);
    }

    // XMM6-XMM15 are callee-saved on Windows x64. The loop uses XMM6-XMM11 as
    // scratch, so both ABI entry points allocate a save area and restore it in
    // the common epilogue. Saving the caller-saved SysV registers too keeps one
    // shared loop/return path; the cost is negligible against the hot loop.
    #[cfg(target_os = "windows")]
    core::arch::global_asm!(
        r#"

.text
.globl qrt_asm_apply_1q
.p2align 4
qrt_asm_apply_1q:
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 160
    movaps [rsp + 0], xmm6
    movaps [rsp + 16], xmm7
    movaps [rsp + 32], xmm8
    movaps [rsp + 48], xmm9
    movaps [rsp + 64], xmm10
    movaps [rsp + 80], xmm11
    movaps [rsp + 96], xmm12
    movaps [rsp + 112], xmm13
    movaps [rsp + 128], xmm14
    movaps [rsp + 144], xmm15
    mov r11, r9
    mov r10, r8
    mov r9, rdx
    mov r8, rcx
    shl r9, 4
    shl r10, 4
    jmp .Lqrt_common
"#
    );

    #[cfg(not(target_os = "windows"))]
    core::arch::global_asm!(
        r#"

.text
.globl qrt_asm_apply_1q
.p2align 4
qrt_asm_apply_1q:
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 160
    movaps [rsp + 0], xmm6
    movaps [rsp + 16], xmm7
    movaps [rsp + 32], xmm8
    movaps [rsp + 48], xmm9
    movaps [rsp + 64], xmm10
    movaps [rsp + 80], xmm11
    movaps [rsp + 96], xmm12
    movaps [rsp + 112], xmm13
    movaps [rsp + 128], xmm14
    movaps [rsp + 144], xmm15
    mov r11, rcx
    mov r10, rdx
    mov r9, rsi
    mov r8, rdi
    shl r9, 4
    shl r10, 4
    jmp .Lqrt_common
"#
    );

    core::arch::global_asm!(
        r#"

.text

.macro QRT_CMUL m, x, out, t0, t1
    movapd \out, \m
    mulpd \out, \x
    movapd \t0, \m
    shufpd \t0, \t0, 1
    mulpd \t0, \x
    movapd \t1, \out
    unpcklpd \t1, \t0
    unpckhpd \out, \t0
    xorpd \out, xmm15
    addpd \out, \t1
.endm

.Lqrt_common:
    mov rbx, 0x8000000000000000
    movq xmm15, rbx
    movupd xmm2, [r11]
    movupd xmm3, [r11 + 16]
    movupd xmm4, [r11 + 32]
    movupd xmm5, [r11 + 48]
    xor r12d, r12d
.Lqrt_outer:
    cmp r12, r9
    jae .Lqrt_done
    xor r13d, r13d
.Lqrt_inner:
    cmp r13, r10
    jae .Lqrt_next
    lea r14, [r8 + r12]
    add r14, r13
    lea r15, [r14 + r10]
    movupd xmm0, [r14]
    movupd xmm1, [r15]
    QRT_CMUL xmm2, xmm0, xmm6, xmm10, xmm11
    QRT_CMUL xmm3, xmm1, xmm7, xmm10, xmm11
    addpd xmm6, xmm7
    QRT_CMUL xmm4, xmm0, xmm8, xmm10, xmm11
    QRT_CMUL xmm5, xmm1, xmm9, xmm10, xmm11
    addpd xmm8, xmm9
    movupd [r14], xmm6
    movupd [r15], xmm8
    add r13, 16
    jmp .Lqrt_inner
.Lqrt_next:
    lea r12, [r12 + r10*2]
    jmp .Lqrt_outer
.Lqrt_done:
    movaps xmm6, [rsp + 0]
    movaps xmm7, [rsp + 16]
    movaps xmm8, [rsp + 32]
    movaps xmm9, [rsp + 48]
    movaps xmm10, [rsp + 64]
    movaps xmm11, [rsp + 80]
    movaps xmm12, [rsp + 96]
    movaps xmm13, [rsp + 112]
    movaps xmm14, [rsp + 128]
    movaps xmm15, [rsp + 144]
    add rsp, 160
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
"#
    );

    /// True when this build uses the hand-written assembly kernel.
    pub fn enabled() -> bool {
        true
    }

    pub fn apply_1q(data: &mut [C64], stride: usize, matrix: &Matrix2) {
        debug_assert!(!data.is_empty());
        debug_assert!(stride.is_power_of_two());
        debug_assert_eq!(data.len() % (2 * stride), 0);
        // Safety: the contract above, plus the wrapper's exclusive borrow, makes
        // pointer arithmetic valid for exactly `data.len()` interleaved f64
        // values. The matrix pointer references 8 contiguous f64 values.
        unsafe {
            qrt_asm_apply_1q(
                data.as_mut_ptr() as *mut f64,
                data.len(),
                stride,
                matrix.as_ptr() as *const f64,
            );
        }
    }
}

#[cfg(not(all(target_arch = "x86_64", feature = "asm-kernel")))]
mod imp {
    use super::*;

    pub fn enabled() -> bool {
        false
    }

    pub fn apply_1q(_data: &mut [C64], _stride: usize, _matrix: &Matrix2) {
        debug_assert!(false, "assembly kernel is not available in this build");
    }
}

pub use imp::{apply_1q, enabled};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn reference_apply(data: &mut [C64], stride: usize, m: &Matrix2) {
        let len = data.len();
        let mut block = 0;
        while block < len {
            for off in 0..stride {
                let i0 = block + off;
                let i1 = i0 + stride;
                let x0 = data[i0];
                let x1 = data[i1];
                data[i0] = m[0][0] * x0 + m[0][1] * x1;
                data[i1] = m[1][0] * x0 + m[1][1] * x1;
            }
            block += 2 * stride;
        }
    }

    #[test]
    fn assembly_matches_scalar_reference_for_every_stride() {
        if !enabled() {
            return;
        }
        let mut rng = Rng::from_seed(1234567);
        for n in 1..=7usize {
            let len = 1usize << n;
            for k in 0..n {
                let stride = 1usize << k;
                let mut base = vec![C64::ZERO; len];
                for amp in &mut base {
                    *amp = C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5);
                }
                let matrix: Matrix2 = [
                    [
                        C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5),
                        C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5),
                    ],
                    [
                        C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5),
                        C64::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5),
                    ],
                ];
                let mut expected = base.clone();
                reference_apply(&mut expected, stride, &matrix);
                apply_1q(&mut base, stride, &matrix);
                for (a, b) in base.iter().zip(expected.iter()) {
                    assert!(
                        (a.re - b.re).abs() < 1e-12 && (a.im - b.im).abs() < 1e-12,
                        "n={n} k={k} mismatch {a} vs {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn identity_matrix_is_a_no_op() {
        if !enabled() {
            return;
        }
        let matrix: Matrix2 = [[C64::ONE, C64::ZERO], [C64::ZERO, C64::ONE]];
        let mut data = vec![
            C64::new(0.5, 0.0),
            C64::new(0.0, 0.5),
            C64::new(-0.5, 0.0),
            C64::new(0.0, -0.5),
        ];
        let before = data.clone();
        apply_1q(&mut data, 1, &matrix);
        assert_eq!(data, before);
    }
}
