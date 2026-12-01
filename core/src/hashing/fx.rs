// Copyright 2015 The Rust Project Developers. See the COPYRIGHT
// file at the top-level directory of this distribution and at
// http://rust-lang.org/COPYRIGHT.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! The FxHash word hasher, imported from `fxhash` 0.2.1 (through `hashers`
//! 1.0.1). Its output names persisted sorted sets, so the word size, seeds
//! and the handling of trailing bytes are preserved exactly.

use std::hash::Hasher;
use std::ops::BitXor;

const ROTATE: u32 = 5;
const SEED64: u64 = 0x517cc1b727220a95;
#[cfg(target_pointer_width = "32")]
const SEED32: u32 = (SEED64 & 0xFFFF_FFFF) as u32;

#[cfg(target_pointer_width = "32")]
const SEED: usize = SEED32 as usize;
#[cfg(target_pointer_width = "64")]
const SEED: usize = SEED64 as usize;

trait HashWord {
    fn hash_word(&mut self, word: Self);
}

impl HashWord for usize {
    #[inline]
    fn hash_word(&mut self, word: Self) {
        *self = self.rotate_left(ROTATE).bitxor(word).wrapping_mul(SEED);
    }
}

impl HashWord for u64 {
    #[inline]
    fn hash_word(&mut self, word: Self) {
        *self = self.rotate_left(ROTATE).bitxor(word).wrapping_mul(SEED64);
    }
}

#[cfg(target_pointer_width = "32")]
impl HashWord for u32 {
    #[inline]
    fn hash_word(&mut self, word: Self) {
        *self = self.rotate_left(ROTATE).bitxor(word).wrapping_mul(SEED32);
    }
}

#[inline]
#[cfg(target_pointer_width = "32")]
fn write(hash: usize, mut bytes: &[u8]) -> usize {
    let mut hash = hash as u32;
    while bytes.len() >= 4 {
        let (word, rest) = bytes.split_at(4);
        hash.hash_word(u32::from_ne_bytes([word[0], word[1], word[2], word[3]]));
        bytes = rest;
    }
    for byte in bytes {
        hash.hash_word(*byte as u32);
    }
    hash as usize
}

#[inline]
#[cfg(target_pointer_width = "64")]
fn write(hash: usize, mut bytes: &[u8]) -> usize {
    let mut hash = hash as u64;
    while bytes.len() >= 8 {
        let (word, rest) = bytes.split_at(8);
        let mut buffer = [0u8; 8];
        buffer.copy_from_slice(word);
        hash.hash_word(u64::from_ne_bytes(buffer));
        bytes = rest;
    }
    if bytes.len() >= 4 {
        let (word, rest) = bytes.split_at(4);
        hash.hash_word(u32::from_ne_bytes([word[0], word[1], word[2], word[3]]) as u64);
        bytes = rest;
    }
    for byte in bytes {
        hash.hash_word(*byte as u64);
    }
    hash as usize
}

/// A word-at-a-time hasher whose output depends on the platform word size.
#[derive(Debug, Clone, Default)]
pub struct FxHasher {
    hash: usize,
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.hash = write(self.hash, bytes);
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.hash.hash_word(i as usize);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.hash.hash_word(i as usize);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.hash.hash_word(i as usize);
    }

    #[inline]
    #[cfg(target_pointer_width = "32")]
    fn write_u64(&mut self, i: u64) {
        self.hash.hash_word(i as usize);
        self.hash.hash_word((i >> 32) as usize);
    }

    #[inline]
    #[cfg(target_pointer_width = "64")]
    fn write_u64(&mut self, i: u64) {
        self.hash.hash_word(i as usize);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.hash.hash_word(i);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.hash as u64
    }
}
