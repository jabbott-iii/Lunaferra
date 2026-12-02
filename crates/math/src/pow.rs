//! Float powers, `x ** y`.
//!
//! `pow` computes `e^(y ln |x|)`: [`log_dd`] gives `ln |x|` as a double-double with a relative
//! error below about 2^-68, the product with `y` stays a double-double, and [`exp_dd`] rounds.
//! An error of `d` in the exponent is a relative error of about `d` in the result, and the
//! exponent of a finite result is at most about 745, so a normal result is within about 0.55 ulp
//! of the exact value. A subnormal one, which [`exp_dd`] rounds twice, is within 0.76 ulp.

use crate::dd::Dd;
use crate::exp::exp_dd;
use crate::float::{IMPLICIT_BIT, NAN, SIGNIFICAND_MASK, biased_exponent};
use crate::log::log_dd;

/// 2^64. A `|y|` at least this large overflows or underflows for every `|x|` but 1, since the
/// smallest nonzero `|ln |x||` is about 2^-53.
const HUGE_EXPONENT: f64 = f64::from_bits(0x43f0_0000_0000_0000);

/// Whether a finite, nonzero float is an integer, and if it is, whether it is odd.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parity {
    /// Not an integer.
    Fraction,
    /// An even integer, which every float of 2^53 or more is.
    Even,
    /// An odd integer.
    Odd,
}

/// `x` raised to the power `y`, as Lunaferra's `**` computes it when either operand is a float.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. `pow(x, 2.0)` is `x * x`, as in Lua 5.5. Special values follow Annex F of the C
/// standard, among them:
///
/// - `pow(x, ±0)` is 1 for every `x`, even a NaN, and `pow(1, y)` is 1 for every `y`, even a NaN.
/// - A negative finite `x` with a finite `y` that isn't an integer gives NaN.
/// - `pow(±0, y)` is `±inf` for an odd integer `y < 0`, `inf` for any other `y < 0`, `±0` for an
///   odd integer `y > 0`, and +0 for any other `y > 0`.
/// - `pow(-1, ±inf)` is 1; `pow(x, -inf)` is `inf` for `|x| < 1` and +0 for `|x| > 1`;
///   `pow(x, inf)` is +0 for `|x| < 1` and `inf` for `|x| > 1`.
/// - `pow(-inf, y)` is -0 for an odd integer `y < 0`, +0 for any other `y < 0`, `-inf` for an odd
///   integer `y > 0`, and `inf` for any other `y > 0`; `pow(inf, y)` is +0 for `y < 0` and `inf`
///   for `y > 0`.
///
/// Any other NaN result is the NaN with bits `0x7ff8_0000_0000_0000`. Lunaferra's `**` raises no
/// error for any of these results (ADR-0047), so `0 ** -1` is `inf`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::pow(2.0, 0.5), std::f64::consts::SQRT_2);
/// assert_eq!(lunaferra_math::pow(-2.0, 3.0), -8.0);
/// assert!(lunaferra_math::pow(-2.0, 0.5).is_nan());
/// ```
#[must_use]
pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return NAN;
    }
    if y == 2.0 {
        // Lua 5.5's `luai_numpow` does the same, and `x * x` is the correctly rounded square.
        return x * x;
    }
    let ax = x.abs();
    if y.is_infinite() {
        return if ax == 1.0 {
            1.0
        } else if (ax < 1.0) == (y > 0.0) {
            0.0
        } else {
            f64::INFINITY
        };
    }
    let parity = parity(y);
    if x < 0.0 && x.is_finite() && parity == Parity::Fraction {
        return NAN;
    }
    let magnitude = if ax == 0.0 || ax == f64::INFINITY {
        // `|x|` is 0 or infinite, so the result is 0 or infinite, by the sign of `y` alone.
        if (ax == 0.0) == (y < 0.0) {
            f64::INFINITY
        } else {
            0.0
        }
    } else if ax == 1.0 {
        // `x` is -1 and `y` an integer.
        1.0
    } else if y.abs() >= HUGE_EXPONENT {
        if (ax > 1.0) == (y > 0.0) {
            f64::INFINITY
        } else {
            0.0
        }
    } else {
        exp_dd(log_dd(ax).mul(Dd::new(y, 0.0)))
    };
    if x.is_sign_negative() && parity == Parity::Odd {
        -magnitude
    } else {
        magnitude
    }
}

/// Whether the finite, nonzero `y` is an integer, and if it is, whether it is odd, from its bits.
fn parity(y: f64) -> Parity {
    // `|y| = significand * 2^exponent`, with a 53-bit significand.
    let exponent = i32::from(biased_exponent(y)) - 1075;
    if exponent > 0 {
        return Parity::Even;
    }
    if exponent < -52 {
        return Parity::Fraction;
    }
    let fraction_bits = (-exponent).cast_unsigned();
    let significand = (y.to_bits() & SIGNIFICAND_MASK) | IMPLICIT_BIT;
    if significand & ((1 << fraction_bits) - 1) != 0 {
        Parity::Fraction
    } else if (significand >> fraction_bits) & 1 == 0 {
        Parity::Even
    } else {
        Parity::Odd
    }
}

#[cfg(test)]
mod tests {
    use super::{Parity, parity};

    #[test]
    fn parity_reads_integers_and_fractions() {
        assert_eq!(parity(0.5), Parity::Fraction);
        assert_eq!(parity(1.5), Parity::Fraction);
        assert_eq!(parity(f64::from_bits(1)), Parity::Fraction);
        assert_eq!(parity(1.0), Parity::Odd);
        assert_eq!(parity(-3.0), Parity::Odd);
        assert_eq!(parity(2.0), Parity::Even);
        // 2^53 - 1, the largest odd float, has no fraction bits.
        assert_eq!(parity(9_007_199_254_740_991.0), Parity::Odd);
        assert_eq!(parity(9_007_199_254_740_992.0), Parity::Even);
        assert_eq!(parity(f64::MAX), Parity::Even);
    }
}
