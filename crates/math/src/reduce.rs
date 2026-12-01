//! Argument reduction for sine, cosine, and tangent: `x = q π/2 + r`, with `|r|` at most π/4.
//!
//! Sine and cosine repeat every 2π, so only `q` modulo 4 (the quadrant) and `r` matter. For a
//! large `x`, `r` is a tiny difference of two huge numbers, and computing it with a 53-bit π/2
//! would lose every correct bit. This module reduces exactly instead, by the method of Payne and
//! Hanek: it multiplies the 53-bit significand of `x` by 192 bits of 2/π in integer arithmetic,
//! taken from the bit where they start to matter, and reads `q` and the fraction from the
//! product. The nearest any float comes to a multiple of π/2 is about 2^-61 (for
//! 6381956970095103 × 2^797), so the 128 bits of the fraction keep at least 66 significant bits of
//! `r`, and the result is as accurate for `sin(1e300)` as for `sin(1)`.

use crate::dd::Dd;
use crate::float::{IMPLICIT_BIT, SIGNIFICAND_MASK, biased_exponent, from_small_int, pow2};
use crate::pi::{PI_2, PI_4};

/// The first 1,280 bits of the fraction of 2/π, most significant first: word 0 holds the bits of
/// 2^-1 to 2^-64.
const TWO_OVER_PI: [u64; 20] = [
    0xa2f9_836e_4e44_1529,
    0xfc27_57d1_f534_ddc0,
    0xdb62_9599_3c43_9041,
    0xfe51_63ab_debb_c561,
    0xb724_6e3a_424d_d2e0,
    0x0649_2eea_09d1_921c,
    0xfe1d_eb1c_b129_a73e,
    0xe882_35f5_2ebb_4484,
    0xe99c_7026_b45f_7e41,
    0x3991_d639_8353_39f4,
    0x9c84_5f8b_bdf9_283b,
    0x1ff8_97ff_de05_980f,
    0xef2f_118b_5a0a_6d1f,
    0x6d36_7ecf_27cb_09b7,
    0x4f46_3f66_9e5f_ea2d,
    0x7527_bac7_ebe5_f17b,
    0x3d07_39f7_8a52_92ea,
    0x6bfb_5fb1_1f8d_5d08,
    0x5603_3046_fc7b_6bab,
    0xf0cf_bc20_9af4_361d,
];

/// Splits a finite `x` of at least 0 into its quadrant and `r`, with `x = quadrant π/2 + r`
/// modulo 2π and `|r|` at most π/4. Only the low two bits of the quadrant are meaningful.
pub(crate) fn reduce(x: f64) -> (u64, Dd) {
    if x <= PI_4 {
        return (0, Dd::new(x, 0.0));
    }
    // `x = significand * 2^(biased - 1075)`, and `biased` is at least 1022, since `x > π/4`.
    let biased = usize::from(biased_exponent(x));
    // The bits of 2/π before bit `start` (counting from 0 at 2^-1) add a multiple of 4 to
    // `x * 2/π`, which leaves the quadrant modulo 4 alone.
    let start = biased.saturating_sub(1077);
    let significand = (x.to_bits() & SIGNIFICAND_MASK) | IMPLICIT_BIT;
    let product = multiply(significand, window(start));
    // The binary point of `x * 2/π` lies `point` bits up from the bottom of the product, which
    // leaves at least 190 bits of fraction below it.
    let point = start + 1267 - biased;
    let quadrant = low(bits_128(&product, point)) & 3;
    let fraction = bits_128(&product, point - 128);
    // A fraction of one half or more belongs to the next quadrant, as a negative remainder.
    let (quadrant, negative, magnitude) = if fraction >> 127 == 0 {
        (quadrant, false, fraction)
    } else {
        (quadrant + 1, true, fraction.wrapping_neg())
    };
    // `magnitude` is `|r| / (π/2)` times 2^128. Shift its leading 1 to the top, and convert the
    // 104 bits below it to a double-double.
    let zeros = magnitude.leading_zeros();
    let normalized = magnitude.checked_shl(zeros).unwrap_or(0);
    let zeros = zeros.cast_signed();
    let turns = Dd::new(
        from_small_int(low(normalized >> 76)) * pow2(-52 - zeros),
        from_small_int(low(normalized >> 24) & SIGNIFICAND_MASK) * pow2(-104 - zeros),
    );
    let r = turns.mul(PI_2);
    (quadrant, if negative { r.neg() } else { r })
}

/// The 192 bits of 2/π from bit `start`, counting from 0 at 2^-1, most significant word first.
fn window(start: usize) -> [u64; 3] {
    let word = start / 64;
    let shift = start % 64;
    [0, 1, 2].map(|i| {
        let pair = u128::from(TWO_OVER_PI[word + i]) << 64 | u128::from(TWO_OVER_PI[word + i + 1]);
        high(pair << shift)
    })
}

/// The 245-bit product of a 53-bit `significand` and the 192-bit `window`, in six 64-bit limbs,
/// least significant first, the top two zero.
fn multiply(significand: u64, window: [u64; 3]) -> [u64; 6] {
    let significand = u128::from(significand);
    let [top, middle, bottom] = window.map(|word| significand * u128::from(word));
    let limb_1 = u128::from(high(bottom)) + u128::from(low(middle));
    let limb_2 = u128::from(high(limb_1)) + u128::from(high(middle)) + u128::from(low(top));
    let limb_3 = u128::from(high(limb_2)) + u128::from(high(top));
    [
        low(bottom),
        low(limb_1),
        low(limb_2),
        low(limb_3),
        high(limb_3),
        0,
    ]
}

/// The 128 bits of `limbs` from bit `start`, for a `start` of at most 255.
fn bits_128(limbs: &[u64; 6], start: usize) -> u128 {
    let limb = start / 64;
    let shift = start % 64;
    let below = (u128::from(limbs[limb + 1]) << 64 | u128::from(limbs[limb])) >> shift;
    // A shift of 64 - `shift` is never 0, so when `shift` is 0 the top limb shifts out entirely.
    let above = (u128::from(limbs[limb + 2]) << 64) << (64 - shift);
    below | above
}

/// The low 64 bits of `x`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "dropping the high 64 bits is the point"
)]
const fn low(x: u128) -> u64 {
    x as u64
}

/// The high 64 bits of `x`.
const fn high(x: u128) -> u64 {
    low(x >> 64)
}

#[cfg(test)]
mod tests {
    use super::{bits_128, high, low};

    #[test]
    fn bits_128_reads_across_limbs() {
        let limbs = [1, 2, 3, 4, 0, 0];
        assert_eq!(bits_128(&limbs, 0), 2 << 64 | 1);
        assert_eq!(bits_128(&limbs, 64), 3 << 64 | 2);
        assert_eq!(bits_128(&limbs, 1), 1 << 127 | 1 << 64);
    }

    #[test]
    fn halves_split_a_u128() {
        assert_eq!(low(0x1234 << 64 | 0x5678), 0x5678);
        assert_eq!(high(0x1234 << 64 | 0x5678), 0x1234);
    }
}
