//! Authentic 250-entry Westwood `Random2Class` deterministic PRNG (`gamemd.exe 0x0065C780`).
//!
//! Splits simulation randomness (`SimRng`) from visual/audio randomness (`VisualRng`)
//! at the type level so cosmetic effects can never desynchronize lockstep replays.

/// Table length of Westwood's XOR lagged-Fibonacci `Random2Class`.
pub const WESTWOOD_RNG_TABLE_LEN: usize = 250;

/// 1:1 pure-Rust `Random2Class` (`index1 = 0`, `index2 = 103`, 250-entry state table).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WestwoodRng {
    pub index1: u16,
    pub index2: u16,
    pub table: [u32; WESTWOOD_RNG_TABLE_LEN],
}

impl Default for WestwoodRng {
    fn default() -> Self {
        Self::from_seed(0)
    }
}

impl WestwoodRng {
    /// Seeds the 250-entry lagged-Fibonacci table following Westwood's `Random2Class(seed)`
    /// initialization (linear congruential fill + diagonal basis bit-setting to guarantee
    /// full maximal period and prevent all-zero degenerate states).
    pub fn from_seed(seed: u32) -> Self {
        let mut lcg = seed;
        let mut next_lcg_u16 = || -> u32 {
            lcg = lcg.wrapping_mul(0x41C6_4E6D).wrapping_add(0x3039);
            (lcg >> 16) & 0x7FFF
        };

        let mut table = [0u32; WESTWOOD_RNG_TABLE_LEN];
        for slot in &mut table {
            let lo = next_lcg_u16();
            let mid = next_lcg_u16();
            let hi = next_lcg_u16();
            *slot = lo ^ (mid << 11) ^ (hi << 22);
        }

        // Enforce linear independence across the 32 bit planes (Westwood constructor invariant).
        let mut mask1: u32 = 0xFFFF_FFFF;
        let mut mask2: u32 = 0x8000_0000;
        for bit in 0..32usize {
            let idx = bit * 7 + 3;
            table[idx] = (table[idx] & mask1) | mask2;
            mask1 >>= 1;
            mask2 >>= 1;
        }

        Self {
            index1: 0,
            index2: 103,
            table,
        }
    }

    /// Advances the XOR lagged-Fibonacci generator and returns the next 32-bit signed word.
    #[inline(always)]
    pub fn next_i32(&mut self) -> i32 {
        let i1 = self.index1 as usize;
        let i2 = self.index2 as usize;
        self.table[i1] ^= self.table[i2];
        let out = self.table[i1] as i32;
        self.index1 = if i1 + 1 >= WESTWOOD_RNG_TABLE_LEN {
            0
        } else {
            (i1 + 1) as u16
        };
        self.index2 = if i2 + 1 >= WESTWOOD_RNG_TABLE_LEN {
            0
        } else {
            (i2 + 1) as u16
        };
        out
    }

    /// Returns the next unsigned 32-bit pseudo-random value.
    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        self.next_i32() as u32
    }

    /// 1:1 `RandomRanged(min_val, max_val)` (`0x0065C7E0`) using smallest power-of-2 bitmask
    /// rejection sampling (inclusive on both ends, zero modulo bias across architectures).
    #[inline]
    pub fn next_ranged(&mut self, min_val: i32, max_val: i32) -> i32 {
        if min_val >= max_val {
            return min_val;
        }
        let span = (max_val as i64 - min_val as i64) as u32;
        let mask = if span == u32::MAX {
            u32::MAX
        } else if span.is_power_of_two() {
            (span << 1).saturating_sub(1)
        } else {
            span.next_power_of_two().saturating_sub(1)
        };
        loop {
            let pick = self.next_u32() & mask;
            if pick <= span {
                return (min_val as i64 + pick as i64) as i32;
            }
        }
    }
}

/// Strictly simulation-only deterministic RNG stream (included in lockstep snapshots).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimRng(pub WestwoodRng);

impl SimRng {
    #[inline]
    pub fn from_seed(seed: u32) -> Self {
        Self(WestwoodRng::from_seed(seed))
    }

    #[inline(always)]
    pub fn next_i32(&mut self) -> i32 {
        self.0.next_i32()
    }

    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        self.0.next_u32()
    }

    #[inline]
    pub fn next_ranged(&mut self, min_val: i32, max_val: i32) -> i32 {
        self.0.next_ranged(min_val, max_val)
    }
}

/// Strictly cosmetic/visual/audio RNG stream (isolated from lockstep simulation hashes).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisualRng(pub WestwoodRng);

impl VisualRng {
    #[inline]
    pub fn from_seed(seed: u32) -> Self {
        Self(WestwoodRng::from_seed(seed))
    }

    #[inline(always)]
    pub fn next_i32(&mut self) -> i32 {
        self.0.next_i32()
    }

    #[inline]
    pub fn next_ranged(&mut self, min_val: i32, max_val: i32) -> i32 {
        self.0.next_ranged(min_val, max_val)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn westwood_rng_determinism_and_range_bounds() {
        let mut a = WestwoodRng::from_seed(0x1999_2001);
        let mut b = WestwoodRng::from_seed(0x1999_2001);
        for _ in 0..1024 {
            assert_eq!(a.next_i32(), b.next_i32());
        }

        let mut sim = SimRng::from_seed(42);
        let mut seen_min = false;
        let mut seen_max = false;
        for _ in 0..2048 {
            let v = sim.next_ranged(-3, 5);
            assert!((-3..=5).contains(&v));
            if v == -3 {
                seen_min = true;
            }
            if v == 5 {
                seen_max = true;
            }
        }
        assert!(seen_min && seen_max);
        assert_eq!(sim.next_ranged(7, 7), 7);
        assert_eq!(sim.next_ranged(9, 2), 9);
    }
}
