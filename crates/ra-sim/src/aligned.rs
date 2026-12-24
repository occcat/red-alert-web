//! Zero-`unsafe`, 64-byte cache-line-aligned SoA column storage (`AlignedCol<T>`).
//!
//! Guarantees `(col.as_slice().as_ptr() as usize) % 64 == 0` under `#![forbid(unsafe_code)]`
//! by backing each column with `#[repr(C, align(64))]` 64-byte blocks cast via `bytemuck`.

use core::ops::{Index, IndexMut};

use bytemuck::{Pod, Zeroable};

/// Concrete 64-byte aligned block of 64 `u8` lanes (`size = 64`, `align = 64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BlockU8(pub [u8; 64]);

/// Concrete 64-byte aligned block of 32 `u16` lanes (`size = 64`, `align = 64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BlockU16(pub [u16; 32]);

/// Concrete 64-byte aligned block of 16 `u32` lanes (`size = 64`, `align = 64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BlockU32(pub [u32; 16]);

/// Concrete 64-byte aligned block of 16 `i32` lanes (`size = 64`, `align = 64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BlockI32(pub [i32; 16]);

/// Concrete 64-byte aligned block of 8 `u64` lanes (`size = 64`, `align = 64`).
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct BlockU64(pub [u64; 8]);

const _: () = assert!(core::mem::size_of::<BlockU8>() == 64);
const _: () = assert!(core::mem::align_of::<BlockU8>() == 64);
const _: () = assert!(core::mem::size_of::<BlockU16>() == 64);
const _: () = assert!(core::mem::align_of::<BlockU16>() == 64);
const _: () = assert!(core::mem::size_of::<BlockU32>() == 64);
const _: () = assert!(core::mem::align_of::<BlockU32>() == 64);
const _: () = assert!(core::mem::size_of::<BlockI32>() == 64);
const _: () = assert!(core::mem::align_of::<BlockI32>() == 64);
const _: () = assert!(core::mem::size_of::<BlockU64>() == 64);
const _: () = assert!(core::mem::align_of::<BlockU64>() == 64);

mod sealed {
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for u16 {}
    impl Sealed for u32 {}
    impl Sealed for i32 {}
    impl Sealed for u64 {}
}

/// Scalar lane type supported by 64-byte aligned [`AlignedCol`].
pub trait CacheLineScalar: sealed::Sealed + Copy + Default + Pod {
    type Block: Copy + Zeroable + Pod;
    const LANES: usize;
}

impl CacheLineScalar for u8 {
    type Block = BlockU8;
    const LANES: usize = 64;
}

impl CacheLineScalar for u16 {
    type Block = BlockU16;
    const LANES: usize = 32;
}

impl CacheLineScalar for u32 {
    type Block = BlockU32;
    const LANES: usize = 16;
}

impl CacheLineScalar for i32 {
    type Block = BlockI32;
    const LANES: usize = 16;
}

impl CacheLineScalar for u64 {
    type Block = BlockU64;
    const LANES: usize = 8;
}

/// 64-byte cache-line-aligned contiguous SoA column supporting zero-copy slice & byte views.
#[derive(Clone, Debug)]
pub struct AlignedCol<T: CacheLineScalar> {
    blocks: Vec<T::Block>,
    len: usize,
}

impl<T: CacheLineScalar> Default for AlignedCol<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: CacheLineScalar + PartialEq> PartialEq for AlignedCol<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: CacheLineScalar + Eq> Eq for AlignedCol<T> {}

impl<T: CacheLineScalar> AlignedCol<T> {
    #[inline]
    pub fn new() -> Self {
        Self {
            blocks: Vec::new(),
            len: 0,
        }
    }

    #[inline]
    pub fn with_capacity(elem_cap: usize) -> Self {
        let block_cap = elem_cap.div_ceil(T::LANES);
        Self {
            blocks: Vec::with_capacity(block_cap),
            len: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.len * core::mem::size_of::<T>()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.len = 0;
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        let needed_blocks = (self.len + additional).div_ceil(T::LANES);
        if needed_blocks > self.blocks.len() {
            self.blocks.reserve(needed_blocks - self.blocks.len());
        }
    }

    /// Appends one element, allocating a new 64-byte aligned block only when crossing a cache line.
    #[inline]
    pub fn push(&mut self, value: T) {
        let idx = self.len;
        let needed_blocks = (idx + 1).div_ceil(T::LANES);
        if self.blocks.len() < needed_blocks {
            self.blocks.push(T::Block::zeroed());
        }
        self.len = idx + 1;
        let slice: &mut [T] = bytemuck::cast_slice_mut(&mut self.blocks);
        slice[idx] = value;
    }

    /// Contiguous 64-byte aligned read-only slice of all active elements.
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        let all: &[T] = bytemuck::cast_slice(&self.blocks);
        &all[..self.len]
    }

    /// Contiguous 64-byte aligned mutable slice of all active elements.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        let all: &mut [T] = bytemuck::cast_slice_mut(&mut self.blocks);
        &mut all[..self.len]
    }

    /// Contiguous byte slice of the active elements (for deterministic BLAKE3 hashing).
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(self.as_slice())
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<&T> {
        self.as_slice().get(idx)
    }

    #[inline]
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut T> {
        self.as_mut_slice().get_mut(idx)
    }
}

impl<T: CacheLineScalar> Index<usize> for AlignedCol<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        &self.as_slice()[index]
    }
}

impl<T: CacheLineScalar> IndexMut<usize> for AlignedCol<T> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.as_mut_slice()[index]
    }
}
