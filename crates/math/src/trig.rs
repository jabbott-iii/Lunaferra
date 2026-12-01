//! Sine, cosine, and tangent.
//!
//! Each reduces `|x|` to a quadrant and a remainder `r` with `|r|` at most π/4 ([`reduce`]), and
//! evaluates sine or cosine of `r` as a double-double. Sine is `r - r^3/6` in double-double
//! arithmetic plus a Taylor series for the rest, which is at most 0.4% of the result; cosine is
//! `1 - r^2/2` the same way, plus a series for the rest, which is at most 2.3% of it. Rounding in
//! those series moves the result by less than 0.1 ulp, so each function is within about 0.6 ulp
//! of the exact value. Tangent divides the two double-doubles before it rounds.

use crate::dd::{Dd, fast_two_sum, two_prod, two_sum};
use crate::float::NAN;
use crate::reduce::reduce;

/// Below this magnitude, `sin(x)` and `asin(x)` round to `x`: `x^2/6` is under a third of an
/// ulp.
pub(crate) const SMALL_SIN: f64 = f64::from_bits(0x3e50_0000_0000_0000);

/// Below this magnitude, 2^-27, `cos(x)` rounds to 1 and `tan(x)` to `x`.
const SMALL_COS: f64 = f64::from_bits(0x3e40_0000_0000_0000);

/// -1/6, as a double-double.
const NEG_SIXTH: Dd = Dd::from_bits(0xbfc5_5555_5555_5555, 0xbc65_5555_5555_5555);

// The coefficients 1/5!, -1/7!, ..., 1/17! of the Taylor series for `sin(r) - r + r^3/6`,
// rounded. The first term left out, `r^19/19!`, is below 2^-63 of the result.
const SIN_C5: f64 = f64::from_bits(0x3f81_1111_1111_1111);
const SIN_C7: f64 = f64::from_bits(0xbf2a_01a0_1a01_a01a);
const SIN_C9: f64 = f64::from_bits(0x3ec7_1de3_a556_c734);
const SIN_C11: f64 = f64::from_bits(0xbe5a_e645_67f5_44e4);
const SIN_C13: f64 = f64::from_bits(0x3de6_1246_13a8_6d09);
const SIN_C15: f64 = f64::from_bits(0xbd6a_e7f3_e733_b81f);
const SIN_C17: f64 = f64::from_bits(0x3ce9_52c7_7030_ad4a);

// The coefficients 1/4!, -1/6!, ..., -1/18! of the Taylor series for `cos(r) - 1 + r^2/2`,
// rounded. The first term left out, `r^20/20!`, is below 2^-67 of the result.
const COS_C4: f64 = f64::from_bits(0x3fa5_5555_5555_5555);
const COS_C6: f64 = f64::from_bits(0xbf56_c16c_16c1_6c17);
const COS_C8: f64 = f64::from_bits(0x3efa_01a0_1a01_a01a);
const COS_C10: f64 = f64::from_bits(0xbe92_7e4f_b778_9f5c);
const COS_C12: f64 = f64::from_bits(0x3e21_eed8_eff8_d898);
const COS_C14: f64 = f64::from_bits(0xbda9_3974_a8c0_7c9d);
const COS_C16: f64 = f64::from_bits(0x3d2a_e7f3_e733_b81f);
const COS_C18: f64 = f64::from_bits(0xbca6_8278_63b9_7d97);

/// The sine of `x`, in radians.
///
/// The result is within one unit in the last place of the exact value for every finite `x`,
/// however large, and the same bits on every target. Special values follow Annex F of the C
/// standard: `sin(±0)` is `±0`, and `sin(±inf)` and a NaN give the NaN with bits
/// `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::sin(std::f64::consts::FRAC_PI_6), 0.5);
/// assert_eq!(lunaferra_math::sin(-0.0).to_bits(), (-0.0f64).to_bits());
/// ```
#[must_use]
pub fn sin(x: f64) -> f64 {
    let ax = x.abs();
    if ax < SMALL_SIN {
        return x;
    }
    if !ax.is_finite() {
        return NAN;
    }
    let (quadrant, r) = reduce(ax);
    let value = match quadrant & 3 {
        0 => sin_dd(r),
        1 => cos_dd(r),
        2 => sin_dd(r).neg(),
        _ => cos_dd(r).neg(),
    };
    with_sign_of(x, value.to_f64())
}

/// The cosine of `x`, in radians.
///
/// The result is within one unit in the last place of the exact value for every finite `x`,
/// however large, and the same bits on every target. Special values follow Annex F of the C
/// standard: `cos(±0)` is 1, and `cos(±inf)` and a NaN give the NaN with bits
/// `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::cos(std::f64::consts::PI), -1.0);
/// assert_eq!(lunaferra_math::cos(1e22), 0.523214785395139);
/// ```
#[must_use]
pub fn cos(x: f64) -> f64 {
    let ax = x.abs();
    if ax < SMALL_COS {
        return 1.0;
    }
    if !ax.is_finite() {
        return NAN;
    }
    let (quadrant, r) = reduce(ax);
    let value = match quadrant & 3 {
        0 => cos_dd(r),
        1 => sin_dd(r).neg(),
        2 => cos_dd(r).neg(),
        _ => sin_dd(r),
    };
    value.to_f64()
}

/// The tangent of `x`, in radians.
///
/// The result is within one unit in the last place of the exact value for every finite `x`,
/// however large, and the same bits on every target. No float is close enough to an odd multiple
/// of π/2 for the result to overflow. Special values follow Annex F of the C standard: `tan(±0)` is
/// `±0`, and `tan(±inf)` and a NaN give the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::tan(std::f64::consts::FRAC_PI_4), 0.9999999999999999);
/// assert_eq!(lunaferra_math::tan(std::f64::consts::FRAC_PI_2), 1.633123935319537e16);
/// ```
#[must_use]
pub fn tan(x: f64) -> f64 {
    let ax = x.abs();
    if ax < SMALL_COS {
        return x;
    }
    if !ax.is_finite() {
        return NAN;
    }
    let (quadrant, r) = reduce(ax);
    let (sine, cosine) = (sin_dd(r), cos_dd(r));
    let value = if quadrant & 1 == 0 {
        sine.div(cosine)
    } else {
        cosine.div(sine).neg()
    };
    with_sign_of(x, value.to_f64())
}

/// `value` with its sign flipped when `x` is negative, for the odd functions.
fn with_sign_of(x: f64, value: f64) -> f64 {
    if x < 0.0 { -value } else { value }
}

/// sin `r` as a double-double, for `|r|` at most π/4 and at least about 2^-61.
fn sin_dd(r: Dd) -> Dd {
    let square = two_prod(r.hi, r.hi);
    let cube = two_prod(r.hi, square.hi);
    let cube = Dd::new(cube.hi, cube.lo + r.hi * square.lo);
    let cubic_term = cube.mul(NEG_SIXTH);
    let z = square.hi;
    let series = SIN_C5
        + z * (SIN_C7 + z * (SIN_C9 + z * (SIN_C11 + z * (SIN_C13 + z * (SIN_C15 + z * SIN_C17)))));
    let rest = cube.hi * z * series;
    // `r.lo` adds `r.lo cos(r.hi)`, and `1 - z/2` is cosine near enough for a term that small.
    let low_term = r.lo * (1.0 - 0.5 * z);
    let sum = two_sum(r.hi, cubic_term.hi);
    fast_two_sum(sum.hi, sum.lo + (cubic_term.lo + rest + low_term))
}

/// cos `r` as a double-double, for `|r|` at most π/4.
fn cos_dd(r: Dd) -> Dd {
    let square = two_prod(r.hi, r.hi);
    let square = Dd::new(square.hi, square.lo + 2.0 * r.hi * r.lo);
    // 1 - r^2/2: halving is exact, and r^2/2 is at most 0.31, below 1.
    let quadratic = fast_two_sum(1.0, -0.5 * square.hi);
    let z = square.hi;
    let series = COS_C4
        + z * (COS_C6
            + z * (COS_C8
                + z * (COS_C10 + z * (COS_C12 + z * (COS_C14 + z * (COS_C16 + z * COS_C18))))));
    let rest = z * z * series;
    fast_two_sum(quadratic.hi, quadratic.lo + (rest - 0.5 * square.lo))
}
