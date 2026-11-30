//! The string hash, SipHash-1-3 keyed by a state's seed, and the random seed a state takes when its
//! caller gives none (ADR-0043: strings hash with SipHash-1-3 of Lunaferra's own). It is a module
//! of its own because the hash must give the same bits on every target and with every Rust
//! release, so that a fixed seed gives the same order of table keys everywhere (ADR-0020).
//!
//! SipHash is a keyed hash by Jean-Philippe Aumasson and Daniel J. Bernstein, described in
//! "SipHash: a fast short-input PRF" (2012). No one without its key can tell which inputs collide,
//! which is what keeps a script from slowing a state's hash tables down with keys that all land in
//! the same bucket. SipHash-c-d runs c rounds for each 8-byte block of input and d
//! rounds to finish: Lunaferra hashes with SipHash-1-3, as Rust's `HashMap` and Python do, and its
//! tests run the same code as SipHash-2-4, the paper's version, to check it against the standard
//! library's own SipHash-2-4.

use std::hash::{BuildHasher, RandomState};

/// SipHash's initial state, "somepseudorandomlygeneratedbytes" in ASCII, which the key's two
/// halves are mixed into.
const INITIAL: [u64; 4] = [
    0x736f_6d65_7073_6575,
    0x646f_7261_6e64_6f6d,
    0x6c79_6765_6e65_7261,
    0x7465_6462_7974_6573,
];

/// A SipHash key of 128 bits, in two halves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    k0: u64,
    k1: u64,
}

impl Key {
    /// Expands a state's 64-bit seed into a key: the two halves are the first two outputs of
    /// SplitMix64 started from `seed`, the way the authors of xoshiro suggest expanding a 64-bit
    /// seed. Every bit of the seed then affects both halves.
    pub(crate) const fn from_seed(seed: u64) -> Self {
        let mut state = seed;
        let k0 = split_mix(&mut state);
        let k1 = split_mix(&mut state);
        Self { k0, k1 }
    }

    /// Returns the hash of `bytes` under this key: SipHash-1-3.
    pub(crate) fn hash(self, bytes: &[u8]) -> u64 {
        sip::<1, 3>(self, bytes)
    }
}

/// Returns a seed from the standard library's `RandomState`, which takes random keys from the
/// operating system for each thread, and changes them for each new `RandomState`. Two calls
/// therefore give different seeds, and a script can't predict either.
///
/// On `wasm32-unknown-unknown` the standard library has no source of randomness, and the seeds
/// are predictable there, so a web host passes a seed of its own (ADR-0028: the targets and host
/// services of the six platforms).
pub(crate) fn random_seed() -> u64 {
    RandomState::new().hash_one(())
}

/// Advances a SplitMix64 state, and returns its next output.
const fn split_mix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Returns SipHash-`C`-`D` of `bytes` under `key`.
///
/// Each 8-byte block of `bytes`, read in little-endian order, is mixed into the state with `C`
/// rounds. The last block holds the bytes left over and, in its top byte, the input's length
/// modulo 256. `D` more rounds finish the hash. Every step is wrapping 64-bit arithmetic, which
/// Rust defines the same way on every target.
pub(crate) fn sip<const C: usize, const D: usize>(key: Key, bytes: &[u8]) -> u64 {
    let mut state = [
        key.k0 ^ INITIAL[0],
        key.k1 ^ INITIAL[1],
        key.k0 ^ INITIAL[2],
        key.k1 ^ INITIAL[3],
    ];
    let (blocks, rest) = bytes.as_chunks::<8>();
    for block in blocks {
        compress::<C>(&mut state, u64::from_le_bytes(*block));
    }
    // The length's low byte, whatever the width of `usize`.
    let length = u64::from(bytes.len().to_le_bytes()[0]) << 56;
    compress::<C>(&mut state, word(rest) | length);
    state[2] ^= 0xff;
    for _ in 0..D {
        round(&mut state);
    }
    state[0] ^ state[1] ^ state[2] ^ state[3]
}

/// Reads the fewer than 8 bytes left after the last full block as a little-endian number, with the
/// missing high bytes 0.
fn word(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |word, &byte| (word << 8) | u64::from(byte))
}

/// Mixes one block into the state with `C` rounds.
fn compress<const C: usize>(state: &mut [u64; 4], block: u64) {
    state[3] ^= block;
    for _ in 0..C {
        round(state);
    }
    state[0] ^= block;
}

/// One SipRound: additions, rotations, and exclusive ors that mix the four words of the state.
fn round(state: &mut [u64; 4]) {
    let [v0, v1, v2, v3] = state;
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13) ^ *v0;
    *v0 = v0.rotate_left(32);
    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16) ^ *v2;
    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21) ^ *v0;
    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17) ^ *v2;
    *v2 = v2.rotate_left(32);
}

#[cfg(test)]
mod tests {
    use std::hash::Hasher;

    use lunaferra_testkit::{Config, Source, SplitMix64};

    use super::*;

    /// The key of the SipHash paper's test vector: the bytes 0 to 15.
    const PAPER_KEY: Key = Key {
        k0: 0x0706_0504_0302_0100,
        k1: 0x0f0e_0d0c_0b0a_0908,
    };

    /// The bytes 0 to `length - 1`, the messages of the published test vectors.
    fn counting(length: u8) -> Vec<u8> {
        (0..length).collect()
    }

    /// SipHash-2-4 as the standard library computes it, the reference for [`sip`].
    #[expect(
        deprecated,
        reason = "the standard library's `SipHasher` is the SipHash-2-4 these tests check against"
    )]
    fn standard_sip_2_4(key: Key, bytes: &[u8]) -> u64 {
        let mut hasher = std::hash::SipHasher::new_with_keys(key.k0, key.k1);
        hasher.write(bytes);
        hasher.finish()
    }

    #[test]
    fn sip_2_4_gives_the_papers_test_vectors() {
        // Appendix A of the SipHash paper, and the first two entries of the 64-bit vectors that
        // its reference code publishes.
        assert_eq!(sip::<2, 4>(PAPER_KEY, &counting(15)), 0xa129_ca61_49be_45e5);
        assert_eq!(sip::<2, 4>(PAPER_KEY, &[]), 0x726f_db47_dd0e_0e31);
        assert_eq!(sip::<2, 4>(PAPER_KEY, &[0]), 0x74f8_39c5_93dc_67fd);
    }

    #[test]
    fn sip_2_4_agrees_with_the_standard_library() {
        let generate = |source: &mut Source| {
            let key = Key {
                k0: source.below(u64::MAX),
                k1: source.below(u64::MAX),
            };
            let length = source.below(300);
            let bytes: Vec<u8> = (0..length)
                .map(|_| u8::try_from(source.below(256)).unwrap())
                .collect();
            (key, bytes)
        };
        Config::default().assert(generate, |(key, bytes)| {
            sip::<2, 4>(*key, bytes) == standard_sip_2_4(*key, bytes)
        });
    }

    #[test]
    fn sip_1_3_gives_the_hashes_python_gives() {
        // CPython 3.12 hashes `bytes` with SipHash-1-3, and with `PYTHONHASHSEED=0` its key is 0.
        // Each value is `hash(bytes(range(n))) & 0xffffffffffffffff` there.
        let expected: [(u8, u64); 12] = [
            (1, 0x68a9_1412_8e01_e473),
            (2, 0x010b_ac45_c41e_3669),
            (3, 0x4d4c_9a4a_8ef6_e0ad),
            (7, 0x2f09_8ab0_c751_325a),
            (8, 0xead4_11e6_7ebe_2eea),
            (9, 0x7592_7f9d_9512_4362),
            (15, 0xf30e_b725_bb91_c9ea),
            (16, 0x8972_1884_33a5_c5b7),
            (17, 0x4883_c49a_2c00_9c1d),
            (40, 0x95bc_321a_b41d_8206),
            (41, 0x908a_3a97_a6d3_7669),
            (64, 0x75e0_5fd5_bbc8_70c6),
        ];
        let zero = Key { k0: 0, k1: 0 };
        for (length, hash) in expected {
            assert_eq!(
                (length, zero.hash(&counting(length))),
                (length, hash),
                "SipHash-1-3 of {length} bytes"
            );
        }
    }

    #[test]
    fn a_keys_halves_are_splitmix64s_first_two_outputs() {
        for seed in [0, 1, 0x0123_4567_89ab_cdef, u64::MAX] {
            let mut reference = SplitMix64::new(seed);
            let expected = Key {
                k0: reference.next_u64(),
                k1: reference.next_u64(),
            };
            assert_eq!(Key::from_seed(seed), expected);
        }
    }

    #[test]
    fn random_seeds_differ() {
        assert_ne!(random_seed(), random_seed());
    }
}
