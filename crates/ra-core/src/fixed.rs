//! Deterministic signed Q32.32 fixed-point arithmetic, 256-direction integer trig LUTs,
//! angular interpolation, and exact integer square roots.

use core::ops::{Add, Div, Mul, Neg, Sub};

use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

/// Exact deterministic integer square root for `u64`.
#[inline]
pub const fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Exact deterministic integer square root for `u128`.
#[inline]
pub const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros()).div_ceil(2);
    let mut x = if shift >= 128 {
        u128::MAX
    } else {
        1u128 << shift
    };
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Deterministic signed Q32.32 fixed-point scalar backed by `i64`.
#[repr(transparent)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Pod,
    Zeroable,
    Serialize,
    Deserialize,
)]
pub struct I32F32(pub i64);

const _: () = assert!(core::mem::size_of::<I32F32>() == 8);

impl I32F32 {
    pub const FRAC_BITS: u32 = 32;
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(1i64 << 32);
    /// `floor(2 * pi * 2^32)`.
    pub const TAU: Self = Self(26_986_075_409);
    /// `floor(pi * 2^32)`.
    pub const PI: Self = Self(13_493_037_704);
    /// `floor((pi / 2) * 2^32)`.
    pub const FRAC_PI_2: Self = Self(6_746_518_852);

    #[inline]
    pub const fn from_raw(raw: i64) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn to_raw(self) -> i64 {
        self.0
    }

    #[inline]
    pub const fn from_int(v: i32) -> Self {
        Self((v as i64) << Self::FRAC_BITS)
    }

    #[inline]
    pub const fn to_int_floor(self) -> i32 {
        (self.0 >> Self::FRAC_BITS) as i32
    }

    #[inline]
    pub const fn to_int_round(self) -> i32 {
        let half = 1i64 << (Self::FRAC_BITS - 1);
        (self.0.saturating_add(half) >> Self::FRAC_BITS) as i32
    }

    /// Constructs `num / den` in Q32.32; returns `ZERO` if `den == 0`.
    #[inline]
    pub const fn from_ratio(num: i64, den: i64) -> Self {
        if den == 0 {
            return Self::ZERO;
        }
        let scaled = (num as i128) << Self::FRAC_BITS;
        Self((scaled / (den as i128)) as i64)
    }

    #[inline]
    pub const fn const_add(self, rhs: Self) -> Self {
        Self(self.0.wrapping_add(rhs.0))
    }

    #[inline]
    pub const fn const_sub(self, rhs: Self) -> Self {
        Self(self.0.wrapping_sub(rhs.0))
    }

    #[inline]
    pub const fn const_mul(self, rhs: Self) -> Self {
        let prod = (self.0 as i128) * (rhs.0 as i128);
        Self((prod >> Self::FRAC_BITS) as i64)
    }

    /// Fixed-point division; returns `ZERO` on division by zero to avoid panics.
    #[inline]
    pub const fn const_div(self, rhs: Self) -> Self {
        if rhs.0 == 0 {
            return Self::ZERO;
        }
        let num = (self.0 as i128) << Self::FRAC_BITS;
        Self((num / (rhs.0 as i128)) as i64)
    }

    #[inline]
    pub const fn mul_int(self, rhs: i32) -> i32 {
        let prod = (self.0 as i128) * (rhs as i128);
        (prod >> Self::FRAC_BITS) as i32
    }

    /// Exact deterministic fixed-point square root (`0` for non-positive inputs).
    #[inline]
    pub const fn isqrt(self) -> Self {
        if self.0 <= 0 {
            return Self::ZERO;
        }
        let scaled = (self.0 as u128) << Self::FRAC_BITS;
        Self(isqrt_u128(scaled) as i64)
    }

    /// 15th-order integer Taylor polynomial for `sin(x)` on `[-pi/2, pi/2]`.
    const fn sin_quarter_q32(x: Self) -> Self {
        let x2 = x.const_mul(x);
        let mut term = x;
        let mut sum = x;
        let mut k: i64 = 1;
        while k <= 7 {
            let denom = (2 * k) * (2 * k + 1);
            term = term.const_mul(x2);
            term = Self(-(term.0 / denom));
            sum = sum.const_add(term);
            k += 1;
        }
        sum
    }

    #[inline]
    pub const fn sin_dir256(dir: Dir256) -> Self {
        SIN_LUT_256[dir.0 as usize]
    }

    #[inline]
    pub const fn cos_dir256(dir: Dir256) -> Self {
        COS_LUT_256[dir.0 as usize]
    }
}

impl Add for I32F32 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self::Output {
        self.const_add(rhs)
    }
}

impl Sub for I32F32 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self::Output {
        self.const_sub(rhs)
    }
}

impl Mul for I32F32 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self::Output {
        self.const_mul(rhs)
    }
}

impl Div for I32F32 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: Self) -> Self::Output {
        self.const_div(rhs)
    }
}

impl Neg for I32F32 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self::Output {
        Self(self.0.wrapping_neg())
    }
}

/// Westwood 256-step discrete heading (`0` = +X, `64` = +Y, `128` = -X, `192` = -Y).
#[repr(transparent)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Pod,
    Zeroable,
    Serialize,
    Deserialize,
)]
pub struct Dir256(pub u8);

impl Dir256 {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn new(raw: u8) -> Self {
        Self(raw)
    }

    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }

    /// Shortest signed angular delta (`-128..=127`) from `self` to `target`.
    #[inline]
    pub const fn shortest_delta(self, target: Self) -> i8 {
        target.0.wrapping_sub(self.0) as i8
    }

    /// Converts 256-direction heading to a 32-direction voxel/sprite facing index (`0..32`).
    #[inline]
    pub const fn to_facing_32(self) -> u8 {
        self.0.wrapping_add(4) >> 3
    }
}

/// Compile-time pure-integer 256-entry Q32.32 sine LUT.
pub const SIN_LUT_256: [I32F32; 256] = {
    let mut lut = [I32F32::ZERO; 256];
    let mut i = 0usize;
    while i < 256 {
        let q = i & 63;
        let val = if i < 64 {
            let angle = I32F32(((q as i128 * I32F32::FRAC_PI_2.0 as i128) / 64) as i64);
            I32F32::sin_quarter_q32(angle)
        } else if i < 128 {
            let r = 64 - q;
            let angle = I32F32(((r as i128 * I32F32::FRAC_PI_2.0 as i128) / 64) as i64);
            I32F32::sin_quarter_q32(angle)
        } else if i < 192 {
            let angle = I32F32(((q as i128 * I32F32::FRAC_PI_2.0 as i128) / 64) as i64);
            let v = I32F32::sin_quarter_q32(angle);
            I32F32(-v.0)
        } else {
            let r = 64 - q;
            let angle = I32F32(((r as i128 * I32F32::FRAC_PI_2.0 as i128) / 64) as i64);
            let v = I32F32::sin_quarter_q32(angle);
            I32F32(-v.0)
        };
        lut[i] = val;
        i += 1;
    }
    lut[0] = I32F32::ZERO;
    lut[64] = I32F32::ONE;
    lut[128] = I32F32::ZERO;
    lut[192] = I32F32(-I32F32::ONE.0);
    lut
};

/// Compile-time pure-integer 256-entry Q32.32 cosine LUT (`cos(d) = sin(d + 64)`).
pub const COS_LUT_256: [I32F32; 256] = {
    let mut lut = [I32F32::ZERO; 256];
    let mut i = 0usize;
    while i < 256 {
        lut[i] = SIN_LUT_256[(i + 64) & 255];
        i += 1;
    }
    lut
};

/// Pure-integer deterministic `atan2(dy, dx)` returning `Dir256`.
#[inline]
pub const fn atan2_dir256(dx: i32, dy: i32) -> Dir256 {
    if dx == 0 && dy == 0 {
        return Dir256::ZERO;
    }
    const TAN_OCTANT_1024: [u64; 33] = [
        0, 25, 50, 75, 101, 126, 152, 177, 204, 230, 257, 284, 311, 339, 367, 396, 424, 454, 484,
        515, 547, 579, 613, 647, 683, 720, 758, 798, 839, 882, 927, 974, 1024,
    ];
    let ax = (dx as i64).unsigned_abs();
    let ay = (dy as i64).unsigned_abs();
    let (lo, hi, swapped) = if ay <= ax {
        (ay, ax, false)
    } else {
        (ax, ay, true)
    };
    let ratio = (lo << 10) / hi;
    let mut left = 0usize;
    let mut right = 32usize;
    while left < right {
        let mid = (left + right + 1) >> 1;
        if TAN_OCTANT_1024[mid] <= ratio {
            left = mid;
        } else {
            right = mid - 1;
        }
    }
    let mut angle = if swapped { 64 - left } else { left };
    if dx < 0 {
        angle = 128 - angle;
    }
    if dy < 0 {
        angle = (256 - angle) & 255;
    }
    Dir256(angle as u8)
}

/// Rotates `current` toward `target` along the shortest arc by at most `max_step`.
#[inline]
pub const fn turn_towards_dir256(current: Dir256, target: Dir256, max_step: u8) -> Dir256 {
    let delta = current.shortest_delta(target) as i16;
    let limit = max_step as i16;
    if delta.abs() <= limit {
        target
    } else if delta > 0 {
        Dir256(current.0.wrapping_add(max_step))
    } else {
        Dir256(current.0.wrapping_sub(max_step))
    }
}

/// Deterministic integer linear interpolation `a + (b - a) * alpha_num / alpha_den`.
#[inline]
pub const fn lerp_i32(a: i32, b: i32, alpha_num: i32, alpha_den: i32) -> i32 {
    if alpha_den <= 0 {
        return a;
    }
    let clamped = if alpha_num <= 0 {
        0i64
    } else if alpha_num >= alpha_den {
        alpha_den as i64
    } else {
        alpha_num as i64
    };
    let diff = (b as i64) - (a as i64);
    (a as i64 + (diff * clamped) / (alpha_den as i64)) as i32
}

/// Shortest-arc deterministic angular interpolation on the 256-step circle.
#[inline]
pub const fn lerp_angle_256(a: Dir256, b: Dir256, alpha_num: i32, alpha_den: i32) -> Dir256 {
    if alpha_den <= 0 {
        return a;
    }
    let clamped = if alpha_num <= 0 {
        0i32
    } else if alpha_num >= alpha_den {
        alpha_den
    } else {
        alpha_num
    };
    let delta = a.shortest_delta(b) as i32;
    let step = (delta * clamped) / alpha_den;
    Dir256((a.0 as i32 + step) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_ops_and_isqrt() {
        let two = I32F32::from_int(2);
        let three = I32F32::from_int(3);
        assert_eq!((two + three).to_int_floor(), 5);
        assert_eq!((three - two).to_int_floor(), 1);
        assert_eq!((two * three).to_int_floor(), 6);
        assert_eq!((I32F32::from_int(9) / three).to_int_floor(), 3);
        assert_eq!(I32F32::from_int(9).isqrt(), three);
        assert_eq!(I32F32::from_int(4).isqrt(), two);
        assert_eq!(I32F32::from_int(-4).isqrt(), I32F32::ZERO);
        assert_eq!(I32F32::from_int(5) / I32F32::ZERO, I32F32::ZERO);
    }

    #[test]
    fn trig_lut_atan2_and_turning() {
        assert_eq!(I32F32::sin_dir256(Dir256(0)), I32F32::ZERO);
        assert_eq!(I32F32::sin_dir256(Dir256(64)), I32F32::ONE);
        assert_eq!(I32F32::cos_dir256(Dir256(0)), I32F32::ONE);
        assert_eq!(I32F32::cos_dir256(Dir256(128)), -I32F32::ONE);

        for d in 0..=255u8 {
            let s = I32F32::sin_dir256(Dir256(d));
            let c = I32F32::cos_dir256(Dir256(d));
            let mag2 = s * s + c * c;
            let err = (mag2.to_raw() - I32F32::ONE.to_raw()).abs();
            assert!(err < 16, "dir {d} mag^2 err {err}");
        }

        assert_eq!(atan2_dir256(100, 0), Dir256(0));
        assert_eq!(atan2_dir256(100, 100), Dir256(32));
        assert_eq!(atan2_dir256(0, 100), Dir256(64));
        assert_eq!(atan2_dir256(-100, 0), Dir256(128));
        assert_eq!(atan2_dir256(0, -100), Dir256(192));

        assert_eq!(turn_towards_dir256(Dir256(250), Dir256(10), 8), Dir256(2));
        assert_eq!(turn_towards_dir256(Dir256(4), Dir256(250), 8), Dir256(252));
        assert_eq!(lerp_i32(100, 200, 1, 4), 125);
        assert_eq!(lerp_angle_256(Dir256(250), Dir256(6), 1, 2), Dir256(0));
    }
}
