// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! SpookyHash, as implemented by the `hashers` 1.0.1 crate
//! (<https://github.com/tmmcguire/hashers>, MIT OR Apache-2.0, by Tommy M.
//! McGuire), ported to safe Rust without its leftover debug `println!`s.
//!
//! Solution signatures and result keys are persisted by index backends, so
//! this must produce exactly the values `hashers` does, including where it
//! departs from the reference SpookyHash: short inputs always hash the whole
//! 192-byte buffer (zero padded) without their length, and words are read in
//! native byte order. `hashers_equivalence` in the tests checks this.

use std::hash::Hasher;
use std::num::Wrapping;

/// Number of 64-bit words in the internal state.
const NUM_VARS: usize = 12;
/// Size of the internal state in bytes.
const BLOCK_SIZE: usize = NUM_VARS * 8;
/// Size of the buffer of unhashed data in bytes.
const BUF_SIZE: usize = 2 * BLOCK_SIZE;
const SC_CONST: u64 = 0xdead_beef_dead_beef;

type Word = Wrapping<u64>;

/// The first `N` native-endian 64-bit words of `bytes`.
fn words<const N: usize>(bytes: &[u8]) -> [Word; N] {
    let mut out = [Wrapping(0); N];
    for (word, chunk) in out.iter_mut().zip(bytes.chunks_exact(8)) {
        *word = Wrapping(u64::from_ne_bytes(chunk.try_into().expect("8-byte chunk")));
    }
    out
}

#[inline]
fn rot64(x: Word, k: u32) -> Word {
    Wrapping(x.0.rotate_left(k))
}

/// Mix one block of data into the state.
#[inline]
fn mix(data: &[Word; NUM_VARS], s: &mut [Word; NUM_VARS]) {
    const ROT: [u32; NUM_VARS] = [11, 32, 43, 31, 17, 28, 39, 57, 55, 54, 22, 46];
    for i in 0..NUM_VARS {
        s[i] += data[i];
        s[(i + 2) % NUM_VARS] ^= s[(i + 10) % NUM_VARS];
        s[(i + 11) % NUM_VARS] ^= s[i];
        s[i] = rot64(s[i], ROT[i]);
        s[(i + 11) % NUM_VARS] += s[(i + 1) % NUM_VARS];
    }
}

#[inline]
fn end_partial(s: &mut [Word; NUM_VARS]) {
    const ROT: [u32; NUM_VARS] = [44, 15, 34, 21, 38, 33, 10, 13, 38, 53, 42, 54];
    for (i, r) in ROT.iter().enumerate() {
        let a = (i + 11) % NUM_VARS;
        let b = (i + 1) % NUM_VARS;
        let c = (i + 2) % NUM_VARS;
        s[a] += s[b];
        s[c] ^= s[a];
        s[b] = rot64(s[b], *r);
    }
}

#[inline]
fn end(data: &[Word; NUM_VARS], s: &mut [Word; NUM_VARS]) {
    for (word, d) in s.iter_mut().zip(data) {
        *word += *d;
    }
    end_partial(s);
    end_partial(s);
    end_partial(s);
}

#[inline]
fn short_mix(h: &mut [Word; 4]) {
    const ROT: [u32; 12] = [50, 52, 30, 41, 54, 48, 38, 37, 62, 34, 5, 36];
    for (i, r) in ROT.iter().enumerate() {
        let a = (i + 2) % 4;
        let b = (i + 3) % 4;
        let c = i % 4;
        h[a] = rot64(h[a], *r);
        h[a] += h[b];
        h[c] ^= h[a];
    }
}

#[inline]
fn short_end(h: &mut [Word; 4]) {
    const ROT: [u32; 11] = [15, 52, 26, 51, 28, 9, 47, 54, 32, 25, 63];
    for (i, r) in ROT.iter().enumerate() {
        let a = (i + 2) % 4;
        let b = (i + 3) % 4;
        h[b] ^= h[a];
        h[a] = rot64(h[a], *r);
        h[b] += h[a];
    }
}

/// `hashers` hashes the whole zero-padded buffer of a short input in
/// 32-byte chunks; its length-dependent tail branches are never reached.
fn short(buffer: &[u8; BUF_SIZE], hash1: Word, hash2: Word) -> (u64, u64) {
    let mut h = [hash1, hash2, Wrapping(SC_CONST), Wrapping(SC_CONST)];
    for chunk in buffer.chunks_exact(32) {
        let w: [Word; 4] = words(chunk);
        h[2] += w[0];
        h[3] += w[1];
        short_mix(&mut h);
        h[0] += w[2];
        h[1] += w[3];
    }
    short_end(&mut h);
    (h[0].0, h[1].0)
}

/// A streaming SpookyHash (V2-derived) hasher with 128-bit output.
#[derive(Clone)]
pub struct SpookyHasher {
    data: [u8; BUF_SIZE],
    state: [Word; NUM_VARS],
    length: usize,
    remainder: usize,
}

impl SpookyHasher {
    /// A hasher with the given seeds.
    pub fn new(seed1: u64, seed2: u64) -> Self {
        let (s1, s2, c) = (Wrapping(seed1), Wrapping(seed2), Wrapping(SC_CONST));
        Self {
            data: [0; BUF_SIZE],
            state: [s1, s2, c, s1, s2, c, s1, s2, c, s1, s2, c],
            length: 0,
            remainder: 0,
        }
    }

    /// The 128-bit hash of everything written so far.
    pub fn finish128(&self) -> (u64, u64) {
        if self.length < BUF_SIZE {
            return short(&self.data, self.state[0], self.state[1]);
        }
        let mut state = self.state;
        let mut remainder = self.remainder;
        let mut processed = 0;
        if remainder >= BLOCK_SIZE {
            mix(&words(&self.data[..BLOCK_SIZE]), &mut state);
            processed = BLOCK_SIZE;
            remainder -= BLOCK_SIZE;
        }
        let mut last = [0u8; BLOCK_SIZE];
        last[..remainder].copy_from_slice(&self.data[processed..processed + remainder]);
        last[BLOCK_SIZE - 1] = remainder as u8;
        end(&words(&last), &mut state);
        (state[0].0, state[1].0)
    }
}

impl Default for SpookyHasher {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl Hasher for SpookyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.finish128().0
    }

    fn write(&mut self, bytes: &[u8]) {
        let new_length = self.remainder + bytes.len();
        if new_length < BUF_SIZE {
            self.data[self.remainder..new_length].copy_from_slice(bytes);
            self.length += bytes.len();
            self.remainder = new_length;
            return;
        }
        self.length += bytes.len();
        let mut processed = 0;
        if self.remainder > 0 {
            processed = BUF_SIZE - self.remainder;
            self.data[self.remainder..].copy_from_slice(&bytes[..processed]);
            mix(&words(&self.data[..BLOCK_SIZE]), &mut self.state);
            mix(&words(&self.data[BLOCK_SIZE..]), &mut self.state);
            self.remainder = 0;
        }
        for chunk in bytes[processed..].chunks(BLOCK_SIZE) {
            self.data[..chunk.len()].copy_from_slice(chunk);
            if chunk.len() == BLOCK_SIZE {
                mix(&words(chunk), &mut self.state);
            } else {
                self.remainder = chunk.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SpookyHasher;
    use std::hash::Hasher;

    fn spooky(writes: &[&[u8]]) -> (u64, u64) {
        let mut h = SpookyHasher::default();
        for w in writes {
            h.write(w);
        }
        h.finish128()
    }

    #[test]
    fn matches_hashers_test_vectors() {
        let cases: [(&[u8], u64); 7] = [
            (b"", 13905049616862401802),
            (b"a", 16932945748884078726),
            (b"b", 5781063613870495197),
            (b"ab", 13849109452443161137),
            (b"abcd", 4142038200967391753),
            (b"abcdefg", 2761526316938866980),
            (b"abcdefghijklmnopqrstuvwxyz", 16192181224158463141),
        ];
        for (input, expected) in cases {
            assert_eq!(spooky(&[input]).0, expected, "{input:?}");
        }
    }

    /// Same output as `hashers` for every write pattern that exercises a
    /// distinct path: short inputs, buffer fill/flush, whole blocks, tails,
    /// and many small writes, with and without seeds.
    #[test]
    fn hashers_equivalence() {
        let bytes: Vec<u8> = (0..2000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let splits: &[&[usize]] = &[
            &[0],
            &[1],
            &[95],
            &[96],
            &[191],
            &[192],
            &[193],
            &[287],
            &[288],
            &[500],
            &[1999],
            &[100, 100],
            &[150, 50, 3],
            &[10, 182],
            &[191, 1, 96, 7],
            &[8; 60],
            &[3; 200],
            &[96, 96, 96, 1],
            &[200, 95, 96, 97],
        ];
        for seeds in [(0, 0), (1, 2), (u64::MAX, 0x1234_5678_9abc_def0)] {
            for split in splits {
                let mut ours = SpookyHasher::new(seeds.0, seeds.1);
                let mut theirs = crate::spooky_hash::SpookyHasher::new(seeds.0, seeds.1);
                let mut at = 0;
                for len in split.iter() {
                    ours.write(&bytes[at..at + len]);
                    theirs.write(&bytes[at..at + len]);
                    at += len;
                    assert_eq!(
                        ours.finish128(),
                        theirs.finish128(),
                        "{seeds:?} {split:?} at {at}"
                    );
                }
                ours.write_u64(42);
                theirs.write_u64(42);
                ours.write_usize(7);
                theirs.write_usize(7);
                assert_eq!(ours.finish(), theirs.finish(), "{seeds:?} {split:?} + ints");
            }
        }
    }
}
