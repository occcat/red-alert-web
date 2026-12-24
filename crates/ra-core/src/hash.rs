//! Zero-C-dependency `no_std` BLAKE3-256, FNV-1a, and Westwood MIX filename hashes.

use alloc::string::String;
use alloc::vec::Vec;

const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;
const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const PARENT: u32 = 1 << 2;
const ROOT: u32 = 1 << 3;

const IV: [u32; 8] = [
    0x6A09_E667,
    0xBB67_AE85,
    0x3C6E_F372,
    0xA54F_F53A,
    0x510E_527F,
    0x9B05_688C,
    0x1F83_D9AB,
    0x5BE0_CD19,
];

const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

#[inline(always)]
fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

#[inline(always)]
fn round(state: &mut [u32; 16], m: &[u32; 16]) {
    g(state, 0, 4, 8, 12, m[0], m[1]);
    g(state, 1, 5, 9, 13, m[2], m[3]);
    g(state, 2, 6, 10, 14, m[4], m[5]);
    g(state, 3, 7, 11, 15, m[6], m[7]);
    g(state, 0, 5, 10, 15, m[8], m[9]);
    g(state, 1, 6, 11, 12, m[10], m[11]);
    g(state, 2, 7, 8, 13, m[12], m[13]);
    g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn permute(m: &mut [u32; 16]) {
    let mut p = [0u32; 16];
    for (dst, &src_idx) in p.iter_mut().zip(MSG_PERMUTATION.iter()) {
        *dst = m[src_idx];
    }
    *m = p;
}

fn compress(
    cv: &[u32; 8],
    block_words: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut block = *block_words;
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    for (i, &cv_word) in cv.iter().enumerate() {
        state[i] ^= state[i + 8];
        state[i + 8] ^= cv_word;
    }
    state
}

#[inline(always)]
fn first_8_words(out: [u32; 16]) -> [u32; 8] {
    [
        out[0], out[1], out[2], out[3], out[4], out[5], out[6], out[7],
    ]
}

#[inline(always)]
fn words_from_le_bytes(bytes: &[u8; BLOCK_LEN]) -> [u32; 16] {
    let mut out = [0u32; 16];
    for (dst, chunk) in out.iter_mut().zip(bytes.chunks_exact(4)) {
        *dst = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    out
}

struct Output {
    input_cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    fn chaining_value(&self) -> [u32; 8] {
        first_8_words(compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        ))
    }

    fn root_output_bytes(&self) -> [u8; 32] {
        let words = compress(
            &self.input_cv,
            &self.block_words,
            0,
            self.block_len,
            self.flags | ROOT,
        );
        let mut out = [0u8; 32];
        for (i, w) in words[..8].iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

#[derive(Clone, Debug)]
struct ChunkState {
    cv: [u32; 8],
    chunk_counter: u64,
    block: [u8; BLOCK_LEN],
    block_len: u8,
    blocks_compressed: u8,
    flags: u32,
}

impl ChunkState {
    fn new(key_words: [u32; 8], chunk_counter: u64, flags: u32) -> Self {
        Self {
            cv: key_words,
            chunk_counter,
            block: [0; BLOCK_LEN],
            block_len: 0,
            blocks_compressed: 0,
            flags,
        }
    }

    fn len(&self) -> usize {
        BLOCK_LEN * (self.blocks_compressed as usize) + (self.block_len as usize)
    }

    fn start_flag(&self) -> u32 {
        if self.blocks_compressed == 0 {
            CHUNK_START
        } else {
            0
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.block_len as usize == BLOCK_LEN {
                let block_words = words_from_le_bytes(&self.block);
                self.cv = first_8_words(compress(
                    &self.cv,
                    &block_words,
                    self.chunk_counter,
                    BLOCK_LEN as u32,
                    self.flags | self.start_flag(),
                ));
                self.blocks_compressed += 1;
                self.block = [0; BLOCK_LEN];
                self.block_len = 0;
            }
            let want = BLOCK_LEN - self.block_len as usize;
            let take = want.min(input.len());
            let start = self.block_len as usize;
            self.block[start..start + take].copy_from_slice(&input[..take]);
            self.block_len += take as u8;
            input = &input[take..];
        }
    }

    fn output(&self) -> Output {
        Output {
            input_cv: self.cv,
            block_words: words_from_le_bytes(&self.block),
            counter: self.chunk_counter,
            block_len: self.block_len as u32,
            flags: self.flags | self.start_flag() | CHUNK_END,
        }
    }
}

fn parent_output(
    left_cv: [u32; 8],
    right_cv: [u32; 8],
    key_words: [u32; 8],
    flags: u32,
) -> Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(&left_cv);
    block_words[8..].copy_from_slice(&right_cv);
    Output {
        input_cv: key_words,
        block_words,
        counter: 0,
        block_len: BLOCK_LEN as u32,
        flags: PARENT | flags,
    }
}

fn parent_cv(
    left_cv: [u32; 8],
    right_cv: [u32; 8],
    key_words: [u32; 8],
    flags: u32,
) -> [u32; 8] {
    parent_output(left_cv, right_cv, key_words, flags).chaining_value()
}

/// Pure-Rust `no_std` streaming BLAKE3-256 hasher verified against official vectors.
#[derive(Clone, Debug)]
pub struct Blake3Hasher {
    chunk_state: ChunkState,
    key_words: [u32; 8],
    cv_stack: [[u32; 8]; 54],
    cv_stack_len: u8,
    flags: u32,
}

impl Default for Blake3Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Blake3Hasher {
    pub fn new() -> Self {
        Self {
            chunk_state: ChunkState::new(IV, 0, 0),
            key_words: IV,
            cv_stack: [[0; 8]; 54],
            cv_stack_len: 0,
            flags: 0,
        }
    }

    fn push_stack(&mut self, cv: [u32; 8]) {
        self.cv_stack[self.cv_stack_len as usize] = cv;
        self.cv_stack_len += 1;
    }

    fn pop_stack(&mut self) -> [u32; 8] {
        self.cv_stack_len -= 1;
        self.cv_stack[self.cv_stack_len as usize]
    }

    fn add_chunk_chaining_value(&mut self, mut new_cv: [u32; 8], mut total_chunks: u64) {
        while total_chunks & 1 == 0 {
            let left = self.pop_stack();
            new_cv = parent_cv(left, new_cv, self.key_words, self.flags);
            total_chunks >>= 1;
        }
        self.push_stack(new_cv);
    }

    pub fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.chunk_state.len() == CHUNK_LEN {
                let chunk_cv = self.chunk_state.output().chaining_value();
                let total_chunks = self.chunk_state.chunk_counter + 1;
                self.add_chunk_chaining_value(chunk_cv, total_chunks);
                self.chunk_state = ChunkState::new(self.key_words, total_chunks, self.flags);
            }
            let want = CHUNK_LEN - self.chunk_state.len();
            let take = want.min(input.len());
            self.chunk_state.update(&input[..take]);
            input = &input[take..];
        }
    }

    pub fn finalize(&self) -> [u8; 32] {
        let mut output = self.chunk_state.output();
        let mut parent_nodes_remaining = self.cv_stack_len as usize;
        while parent_nodes_remaining > 0 {
            parent_nodes_remaining -= 1;
            output = parent_output(
                self.cv_stack[parent_nodes_remaining],
                output.chaining_value(),
                self.key_words,
                self.flags,
            );
        }
        output.root_output_bytes()
    }
}

/// Computes a one-shot 32-byte BLAKE3-256 digest.
pub fn blake3_256(data: &[u8]) -> [u8; 32] {
    let mut h = Blake3Hasher::new();
    h.update(data);
    h.finalize()
}

/// Formats bytes as lowercase hexadecimal.
pub fn to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Streaming 64-bit FNV-1a hasher for lightweight deterministic fingerprints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fnv1a64(u64);

impl Default for Fnv1a64 {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv1a64 {
    pub const OFFSET_BASIS: u64 = 0xCBF2_9CE4_8422_2325;
    pub const PRIME: u64 = 0x0000_0100_0000_01B3;

    #[inline]
    pub const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    #[inline]
    pub fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    #[inline]
    pub const fn finish(self) -> u64 {
        self.0
    }
}

/// One-shot 64-bit FNV-1a hash.
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = Fnv1a64::new();
    h.update(bytes);
    h.finish()
}

/// One-shot 32-bit FNV-1a hash.
#[inline]
pub const fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811C_9DC5;
    let mut i = 0usize;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

const IEEE_CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[inline]
fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ IEEE_CRC32_TABLE[idx];
    }
    !crc
}

/// Computes Westwood TS/RA2/YR custom-padded IEEE CRC-32 MIX filename ID.
///
/// Examples:
/// - `mix_crc32("uimd.ini") == 0xE99E_00A7`
/// - `mix_crc32("keyboardmd.ini") == 0x930B_E675`
/// - `mix_crc32("local mix database.dat") == 0x366E_051F`
pub fn mix_crc32(filename: &str) -> u32 {
    let bytes = filename.as_bytes();
    let len = bytes.len();
    let rem = len % 4;
    let padded_len = if rem == 0 { len } else { len + (4 - rem) };
    let mut buf = Vec::with_capacity(padded_len);
    for &b in bytes {
        buf.push(b.to_ascii_uppercase());
    }
    if rem != 0 {
        let base_byte = buf[(len / 4) * 4];
        buf.push(rem as u8);
        for _ in 1..(4 - rem) {
            buf.push(base_byte);
        }
    }
    ieee_crc32(&buf)
}

/// Computes Westwood Classic TD/RA1/RoC (`expand02.mix`) rotating-add MIX filename ID.
///
/// Examples:
/// - `classic_td_mix_hash("RULES.INI") == 0xB1C3_B238`
/// - `classic_td_mix_hash("CONQUER.MIX") == 0xA236_1104`
/// - `classic_td_mix_hash("local mix database.dat") == 0x54C2_D545`
pub fn classic_td_mix_hash(filename: &str) -> u32 {
    let bytes = filename.as_bytes();
    let mut acc = 0u32;
    let mut chunks = bytes.chunks_exact(4);
    for c in &mut chunks {
        let word = u32::from_le_bytes([
            c[0].to_ascii_uppercase(),
            c[1].to_ascii_uppercase(),
            c[2].to_ascii_uppercase(),
            c[3].to_ascii_uppercase(),
        ]);
        acc = acc.rotate_left(1).wrapping_add(word);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        for (dst, &b) in tail.iter_mut().zip(rem.iter()) {
            *dst = b.to_ascii_uppercase();
        }
        acc = acc.rotate_left(1).wrapping_add(u32::from_le_bytes(tail));
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blake3_official_vectors_and_streaming() {
        assert_eq!(
            to_hex_lower(&blake3_256(b"")),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            to_hex_lower(&blake3_256(b"abc")),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        let data: Vec<u8> = (0..3000usize).map(|i| (i % 251) as u8).collect();
        let oneshot = blake3_256(&data);
        let mut hasher = Blake3Hasher::new();
        for piece in data.chunks(37) {
            hasher.update(piece);
        }
        assert_eq!(oneshot, hasher.finalize());
    }

    #[test]
    fn fnv1a_and_westwood_mix_hashes() {
        assert_eq!(fnv1a64(b"hello"), 0xA430_D846_80AA_BD0B);
        assert_eq!(fnv1a32(b"hello"), 0x4F9F_2CAB);

        // Classic TD/RA1/RoC rotating-add MIX IDs
        assert_eq!(classic_td_mix_hash("rules.ini"), 0xB1C3_B238);
        assert_eq!(classic_td_mix_hash("RULES.INI"), 0xB1C3_B238);
        assert_eq!(classic_td_mix_hash("CONQUER.MIX"), 0xA236_1104);
        assert_eq!(classic_td_mix_hash("local mix database.dat"), 0x54C2_D545);

        // TS/RA2/YR custom-padded IEEE CRC-32 MIX IDs
        assert_eq!(mix_crc32("RULES.INI"), 0xF025_A96C);
        assert_eq!(mix_crc32("CONQUER.MIX"), 0x55DE_03CC);
        assert_eq!(mix_crc32("uimd.ini"), 0xE99E_00A7);
        assert_eq!(mix_crc32("UIMD.INI"), 0xE99E_00A7);
        assert_eq!(mix_crc32("keyboardmd.ini"), 0x930B_E675);
        assert_eq!(mix_crc32("local mix database.dat"), 0x366E_051F);
    }
}
