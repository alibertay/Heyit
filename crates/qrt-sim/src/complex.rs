//! Minimal complex f64 arithmetic with an explicit, stable memory layout for the
//! hand-written assembly kernel. No external math dependencies.

use std::fmt;
use std::ops::{Add, AddAssign, Mul, Neg, Sub};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

impl C64 {
    pub const ZERO: C64 = C64 { re: 0.0, im: 0.0 };
    pub const ONE: C64 = C64 { re: 1.0, im: 0.0 };

    pub fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    pub fn from_polar(radius: f64, angle: f64) -> Self {
        Self {
            re: radius * angle.cos(),
            im: radius * angle.sin(),
        }
    }

    pub fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }

    pub fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    pub fn scale(self, factor: f64) -> Self {
        Self {
            re: self.re * factor,
            im: self.im * factor,
        }
    }

    pub fn is_finite(self) -> bool {
        self.re.is_finite() && self.im.is_finite()
    }
}

impl Add for C64 {
    type Output = C64;

    fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }
}

impl AddAssign for C64 {
    fn add_assign(&mut self, rhs: Self) {
        self.re += rhs.re;
        self.im += rhs.im;
    }
}

impl Sub for C64 {
    type Output = C64;

    fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }
}

impl Mul for C64 {
    type Output = C64;

    fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }
}

impl Neg for C64 {
    type Output = C64;

    fn neg(self) -> Self {
        Self {
            re: -self.re,
            im: -self.im,
        }
    }
}

impl fmt::Display for C64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{:+}i", self.re, self.im)
    }
}

/// 2x2 unitary matrix in row-major order.
pub type Matrix2 = [[C64; 2]; 2];

/// 4x4 unitary matrix in row-major order for two-qubit gates. Operand order is
/// (target0 bit, target1 bit) with target0 as the most significant of the local
/// two-bit index.
pub type Matrix4 = [[C64; 4]; 4];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiplication_follows_complex_arithmetic() {
        let a = C64::new(1.0, 2.0);
        let b = C64::new(3.0, -1.0);
        let p = a * b;
        assert_eq!(p, C64::new(5.0, 5.0));
        assert_eq!((a * a.conj()), C64::new(5.0, 0.0));
    }

    #[test]
    fn layout_is_interleaved_re_im() {
        assert_eq!(std::mem::size_of::<C64>(), 16);
        assert_eq!(std::mem::align_of::<C64>(), 8);
        let pair = [C64::new(1.0, 2.0), C64::new(3.0, 4.0)];
        let raw = unsafe { std::slice::from_raw_parts(pair.as_ptr() as *const f64, 4) };
        assert_eq!(raw, &[1.0, 2.0, 3.0, 4.0]);
    }
}
