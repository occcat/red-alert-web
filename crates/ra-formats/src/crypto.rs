//! Pure-Rust Westwood cryptographic primitives and filename hashes.
//!
//! Includes:
//! - Westwood 319-bit RSA public-key decryption of encrypted RA2/YR `.MIX` 80-byte keyblocks
//! - Bruce Schneier Blowfish ECB cipher (56-byte key, big-endian 64-bit blocks)
//! - Westwood Classic (TD/RA1/RoC `expand02.mix`) rotating-addition filename hash
//! - Westwood CRC-32 (TS/RA2/YR/MO) custom-padded IEEE CRC-32 filename hash

use core::fmt;

use crate::blowfish_tables::{INIT_P, INIT_S};

/// Cryptographic validation errors for Blowfish key/block invariants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    InvalidKeyLength(usize),
    UnalignedBlockLength(usize),
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKeyLength(n) => {
                write!(f, "Blowfish key length {n} out of supported 1..=56 range")
            }
            Self::UnalignedBlockLength(n) => {
                write!(f, "Blowfish ECB buffer length {n} is not a multiple of 8")
            }
        }
    }
}

impl std::error::Error for CryptoError {}

/// Westwood RSA modulus from Base64 `"AihRvNoIbTn85FZRYNZRcT+i6KpU+maCsEqr3Q5q+LDB5tH7Tz2qQ38V"`
/// (40-byte big-endian ASN.1 INTEGER stored as 5 little-endian `u64` limbs).
const WESTWOOD_RSA_MOD: [u64; 5] = [
    0xd1fb_4f3d_aa43_7f15,
    0xabdd_0e6a_f8b0_c1e6,
    0xe8aa_54fa_6682_b04a,
    0x5651_60d6_5171_3fa2,
    0x51bc_da08_6d39_fce4,
];

/// Westwood RSA public exponent `e = 65537` (`0x10001`).
const WESTWOOD_RSA_EXP: u32 = 0x10001;

/// Fixed-width 320-bit unsigned integer for zero-alloc, zero-`unsafe` modular exponentiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct U320([u64; 5]);

impl U320 {
    const ZERO: Self = Self([0; 5]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    fn from_le_bytes_40(bytes: &[u8; 40]) -> Self {
        let mut limbs = [0u64; 5];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[i * 8..(i + 1) * 8]);
            *limb = u64::from_le_bytes(buf);
        }
        Self(limbs)
    }

    fn to_le_bytes_40(self) -> [u8; 40] {
        let mut out = [0u8; 40];
        for (i, limb) in self.0.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&limb.to_le_bytes());
        }
        out
    }

    fn cmp_val(&self, other: &Self) -> core::cmp::Ordering {
        for i in (0..5).rev() {
            if self.0[i] != other.0[i] {
                return self.0[i].cmp(&other.0[i]);
            }
        }
        core::cmp::Ordering::Equal
    }

    fn sub_in_place(&mut self, rhs: &Self) {
        let mut borrow = 0u128;
        for (a_limb, &b_limb) in self.0.iter_mut().zip(rhs.0.iter()) {
            let a = u128::from(*a_limb);
            let b = u128::from(b_limb) + borrow;
            if a >= b {
                *a_limb = (a - b) as u64;
                borrow = 0;
            } else {
                *a_limb = ((1u128 << 64) + a - b) as u64;
                borrow = 1;
            }
        }
    }

    fn shl1_with_bit(&mut self, bit: bool) -> bool {
        let mut carry = u64::from(bit);
        for limb in &mut self.0 {
            let next_carry = *limb >> 63;
            *limb = (*limb << 1) | carry;
            carry = next_carry;
        }
        carry != 0
    }

    fn mul_mod(&self, rhs: &Self, modulus: &Self) -> Self {
        let mut prod = [0u64; 10];
        for (i, &a_limb) in self.0.iter().enumerate() {
            let mut carry = 0u128;
            for (j, &b_limb) in rhs.0.iter().enumerate() {
                let acc = u128::from(a_limb) * u128::from(b_limb)
                    + u128::from(prod[i + j])
                    + carry;
                prod[i + j] = acc as u64;
                carry = acc >> 64;
            }
            prod[i + 5] = carry as u64;
        }

        let mut rem = U320::ZERO;
        for bit in (0..640).rev() {
            let limb = bit / 64;
            let offset = bit % 64;
            let b = ((prod[limb] >> offset) & 1) != 0;
            let overflow = rem.shl1_with_bit(b);
            if overflow || rem.cmp_val(modulus) != core::cmp::Ordering::Less {
                rem.sub_in_place(modulus);
            }
        }
        rem
    }

    fn mod_pow(mut self, exp: u32, modulus: &Self) -> Self {
        while self.cmp_val(modulus) != core::cmp::Ordering::Less {
            self.sub_in_place(modulus);
        }
        let mut result = U320::ONE;
        let mut base = self;
        let mut e = exp;
        while e > 0 {
            if (e & 1) != 0 {
                result = result.mul_mod(&base, modulus);
            }
            e >>= 1;
            if e > 0 {
                base = base.mul_mod(&base, modulus);
            }
        }
        result
    }
}

/// Decrypts an 80-byte Westwood RSA-wrapped keyblock into the 56-byte Blowfish key.
pub fn decrypt_westwood_keyblock(keyblock: &[u8; 80]) -> [u8; 56] {
    let modulus = U320(WESTWOOD_RSA_MOD);
    let mut plaintext = [0u8; 78];

    for chunk_idx in 0..2 {
        let mut c_bytes = [0u8; 40];
        c_bytes.copy_from_slice(&keyblock[chunk_idx * 40..(chunk_idx + 1) * 40]);
        let c = U320::from_le_bytes_40(&c_bytes);
        let m = c.mod_pow(WESTWOOD_RSA_EXP, &modulus);
        let m_bytes = m.to_le_bytes_40();
        plaintext[chunk_idx * 39..(chunk_idx + 1) * 39].copy_from_slice(&m_bytes[..39]);
    }

    let mut key = [0u8; 56];
    key.copy_from_slice(&plaintext[..56]);
    key
}

/// Pure-Rust Bruce Schneier Blowfish ECB cipher matching Westwood `Blowfish.dll`.
#[derive(Clone)]
pub struct Blowfish {
    p: [u32; 18],
    s: [[u32; 256]; 4],
}

impl Blowfish {
    /// Initializes Blowfish P-box and S-boxes from a key (`1..=56` bytes; Westwood uses 56 bytes).
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        if key.is_empty() || key.len() > 56 {
            return Err(CryptoError::InvalidKeyLength(key.len()));
        }
        let mut bf = Self {
            p: INIT_P,
            s: INIT_S,
        };

        let mut j = 0usize;
        for p_entry in &mut bf.p {
            let mut data = 0u32;
            for _ in 0..4 {
                data = (data << 8) | u32::from(key[j]);
                j += 1;
                if j >= key.len() {
                    j = 0;
                }
            }
            *p_entry ^= data;
        }

        let mut l = 0u32;
        let mut r = 0u32;
        for i in (0..18).step_by(2) {
            bf.encrypt_pair(&mut l, &mut r);
            bf.p[i] = l;
            bf.p[i + 1] = r;
        }
        for s_box in 0..4 {
            for i in (0..256).step_by(2) {
                bf.encrypt_pair(&mut l, &mut r);
                bf.s[s_box][i] = l;
                bf.s[s_box][i + 1] = r;
            }
        }
        Ok(bf)
    }

    #[inline]
    fn f(&self, x: u32) -> u32 {
        let a = ((x >> 24) & 0xff) as usize;
        let b = ((x >> 16) & 0xff) as usize;
        let c = ((x >> 8) & 0xff) as usize;
        let d = (x & 0xff) as usize;
        let y = self.s[0][a].wrapping_add(self.s[1][b]);
        (y ^ self.s[2][c]).wrapping_add(self.s[3][d])
    }

    #[inline]
    pub fn encrypt_pair(&self, xl: &mut u32, xr: &mut u32) {
        let mut l = *xl;
        let mut r = *xr;
        for &pi in &self.p[..16] {
            l ^= pi;
            r ^= self.f(l);
            core::mem::swap(&mut l, &mut r);
        }
        core::mem::swap(&mut l, &mut r);
        r ^= self.p[16];
        l ^= self.p[17];
        *xl = l;
        *xr = r;
    }

    #[inline]
    pub fn decrypt_pair(&self, xl: &mut u32, xr: &mut u32) {
        let mut l = *xl;
        let mut r = *xr;
        for &pi in self.p[2..18].iter().rev() {
            l ^= pi;
            r ^= self.f(l);
            core::mem::swap(&mut l, &mut r);
        }
        core::mem::swap(&mut l, &mut r);
        r ^= self.p[1];
        l ^= self.p[0];
        *xl = l;
        *xr = r;
    }

    /// Decrypts 8-byte blocks in-place using Westwood's big-endian Blowfish ECB convention.
    pub fn decrypt_blocks_in_place(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        if (buf.len() & 7) != 0 {
            return Err(CryptoError::UnalignedBlockLength(buf.len()));
        }
        for chunk in buf.chunks_exact_mut(8) {
            let mut l = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let mut r = u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            self.decrypt_pair(&mut l, &mut r);
            chunk[0..4].copy_from_slice(&l.to_be_bytes());
            chunk[4..8].copy_from_slice(&r.to_be_bytes());
        }
        Ok(())
    }

    /// Encrypts 8-byte blocks in-place using Westwood's big-endian Blowfish ECB convention.
    pub fn encrypt_blocks_in_place(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        if (buf.len() & 7) != 0 {
            return Err(CryptoError::UnalignedBlockLength(buf.len()));
        }
        for chunk in buf.chunks_exact_mut(8) {
            let mut l = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let mut r = u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            self.encrypt_pair(&mut l, &mut r);
            chunk[0..4].copy_from_slice(&l.to_be_bytes());
            chunk[4..8].copy_from_slice(&r.to_be_bytes());
        }
        Ok(())
    }
}

/// Computes Westwood Classic (TD/RA1/RoC `expand02.mix`) rotating-addition filename hash.
#[inline]
pub fn hash_filename_classic(name: &str) -> u32 {
    ra_core::classic_td_mix_hash(name)
}

/// Computes Westwood TS/RA2/YR/MO custom-padded IEEE CRC-32 filename hash (SIMD via `crc32fast`).
pub fn hash_filename_crc32(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let len = bytes.len();
    let rem = len & 3;
    let padded_len = if rem == 0 { len } else { len + (4 - rem) };
    let mut buf = Vec::with_capacity(padded_len);
    for &b in bytes {
        buf.push(b.to_ascii_uppercase());
    }
    if rem != 0 {
        let base_byte = buf[(len >> 2) << 2];
        buf.push(rem as u8);
        for _ in 1..(4 - rem) {
            buf.push(base_byte);
        }
    }
    crc32fast::hash(&buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_blowfish_official_schneier_vector() {
        let bf = Blowfish::new(b"abcdefghijklmnopqrstuvwxyz").unwrap();
        let mut l = 0x424c_4f57u32;
        let mut r = 0x4649_5348u32;
        bf.encrypt_pair(&mut l, &mut r);
        assert_eq!(l, 0x324e_d0fe);
        assert_eq!(r, 0xf413_a203);
        bf.decrypt_pair(&mut l, &mut r);
        assert_eq!(l, 0x424c_4f57);
        assert_eq!(r, 0x4649_5348);

        assert!(matches!(
            Blowfish::new(&[]),
            Err(CryptoError::InvalidKeyLength(0))
        ));
        let mut bad = [0u8; 7];
        assert!(matches!(
            bf.decrypt_blocks_in_place(&mut bad),
            Err(CryptoError::UnalignedBlockLength(7))
        ));
    }

    #[test]
    fn test_westwood_rsa_319bit_vector() {
        let mut keyblock = [0u8; 80];
        for i in 0..40 {
            keyblock[i] = (i + 1) as u8;
            keyblock[40 + i] = (i + 1) as u8;
        }
        let bf_key = decrypt_westwood_keyblock(&keyblock);
        let expected_first_39: [u8; 39] = [
            0x7e, 0x90, 0x16, 0x6e, 0x58, 0x54, 0x73, 0xda, 0x82, 0xd2, 0x4b, 0x8e, 0xd1, 0x61,
            0x9c, 0xe5, 0x0e, 0xbb, 0xc3, 0x3a, 0xc4, 0xfc, 0x93, 0x34, 0xc7, 0xec, 0x78, 0x02,
            0xd7, 0x43, 0xd3, 0x94, 0x43, 0x38, 0x99, 0xce, 0x28, 0x51, 0x8a,
        ];
        assert_eq!(&bf_key[..39], &expected_first_39);
        assert_eq!(&bf_key[39..56], &expected_first_39[..17]);
    }

    #[test]
    fn test_westwood_hashes_match_ra_core() {
        for sample in [
            "uimd.ini",
            "UIMD.INI",
            "keyboardmd.ini",
            "local mix database.dat",
            "rulesmo.ini",
            "a",
            "ab",
            "abc",
            "abcd",
        ] {
            assert_eq!(hash_filename_crc32(sample), ra_core::mix_crc32(sample));
            assert_eq!(
                hash_filename_classic(sample),
                ra_core::classic_td_mix_hash(sample)
            );
        }
        assert_eq!(hash_filename_crc32("uimd.ini"), 0xE99E_00A7);
        assert_eq!(hash_filename_crc32("keyboardmd.ini"), 0x930B_E675);
        assert_eq!(hash_filename_crc32("local mix database.dat"), 0x366E_051F);
        assert_eq!(hash_filename_classic("local mix database.dat"), 0x54C2_D545);
    }
}
