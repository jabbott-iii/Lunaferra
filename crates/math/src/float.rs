//! Operations on the bits of a float: its exponent, powers of two, rounding to an integer, and
//! the one NaN every function returns.
//!
//! Each is exact and uses integer operations or the float operations that IEEE 754 defines
//! exactly, so it gives the same bits on every target. Rust's `f64::floor`, `f64::round`, and
//! casts from floats to integers would do some of this, but some targets call a library for
//! them, which [the spec](https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/math.md)
//! rules out.

/// The NaN every function returns, quiet and with its sign bit clear.
///
/// Processors give a NaN made by arithmetic different signs, and a NaN passed in can carry any
/// payload, so returning this one constant keeps a NaN result's bits the same on every target.
pub(crate) const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);

/// The bits of a float's significand that it stores.
pub(crate) const SIGNIFICAND_MASK: u64 = 0x000f_ffff_ffff_ffff;

/// The bit that a normal float's significand has above the stored ones.
pub(crate) const IMPLICIT_BIT: u64 = 0x0010_0000_0000_0000;

/// 1.5 * 2^52: adding it to a float below 2^51 in magnitude rounds that float to an integer.
const SHIFTER: f64 = f64::from_bits(0x4338_0000_0000_0000);

/// 2^52, whose significand has room for any integer below 2^52 in its stored bits.
const TWO_52: f64 = f64::from_bits(0x4330_0000_0000_0000);

/// The biased exponent field of `x`: 0 for zeros and subnormal numbers, 2047 for infinities and
/// NaNs, and the exponent plus 1023 for normal numbers.
pub(crate) fn biased_exponent(x: f64) -> u16 {
    let [top, next, ..] = x.to_be_bytes();
    u16::from(top & 0x7f) << 4 | u16::from(next >> 4)
}

/// 2^n, for `n` from -1022 to 1023, where it is a normal float.
pub(crate) fn pow2(n: i32) -> f64 {
    f64::from_bits(u64::from((n + 1023).cast_unsigned()) << 52)
}

/// `x` rounded to the nearest integer, ties to even, for `|x|` below 2^31: as a float, and as an
/// `i32`.
///
/// Adding 1.5 * 2^52 moves the binary point to the end of the significand, so the addition
/// itself rounds, and the integer is in the low bits of the sum.
pub(crate) fn round_to_int(x: f64) -> (f64, i32) {
    let shifted = x + SHIFTER;
    let [b0, b1, b2, b3, ..] = shifted.to_bits().to_le_bytes();
    (shifted - SHIFTER, i32::from_le_bytes([b0, b1, b2, b3]))
}

/// The float equal to `n`, for `n` below 2^52.
pub(crate) fn from_small_int(n: u64) -> f64 {
    f64::from_bits(TWO_52.to_bits() | n) - TWO_52
}

/// `i` as an index into a table, for an `i` the caller has bounded to 0..=255.
pub(crate) fn table_index(i: i32) -> usize {
    usize::from(i.to_le_bytes()[0])
}

#[cfg(test)]
mod tests {
    use super::{biased_exponent, from_small_int, pow2, round_to_int, table_index};

    #[test]
    fn biased_exponent_reads_every_kind_of_float() {
        assert_eq!(biased_exponent(0.0), 0);
        assert_eq!(biased_exponent(-f64::from_bits(1)), 0);
        assert_eq!(biased_exponent(1.0), 1023);
        assert_eq!(biased_exponent(-3.0), 1024);
        assert_eq!(biased_exponent(f64::MAX), 2046);
        assert_eq!(biased_exponent(f64::NEG_INFINITY), 2047);
    }

    #[test]
    fn pow2_spans_the_normal_exponents() {
        assert_eq!(pow2(0), 1.0);
        assert_eq!(pow2(-1022), f64::MIN_POSITIVE);
        assert_eq!(pow2(1023), f64::from_bits(0x7fe0_0000_0000_0000));
    }

    #[test]
    fn round_to_int_rounds_ties_to_even() {
        assert_eq!(round_to_int(2.5), (2.0, 2));
        assert_eq!(round_to_int(3.5), (4.0, 4));
        assert_eq!(round_to_int(-2.5), (-2.0, -2));
        assert_eq!(round_to_int(-0.75), (-1.0, -1));
        assert_eq!(round_to_int(2_147_483_647.25), (2_147_483_647.0, i32::MAX));
        assert_eq!(
            round_to_int(-2_147_483_648.25),
            (-2_147_483_648.0, i32::MIN)
        );
    }

    #[test]
    fn from_small_int_is_exact() {
        assert_eq!(from_small_int(0), 0.0);
        assert_eq!(from_small_int((1 << 52) - 1), 4_503_599_627_370_495.0);
    }

    #[test]
    fn table_index_keeps_small_values() {
        assert_eq!(table_index(0), 0);
        assert_eq!(table_index(255), 255);
    }
}
