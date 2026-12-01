//! The inverse trigonometric functions: arc tangent, in one and two arguments, arc sine, and arc
//! cosine.
//!
//! All four come down to `atan(t)` for a double-double `t` from 0 to 1. A table holds `atan(c)`
//! for each `c = j/16`, and for the `c` nearest `t`, `atan(t) = atan(c) + atan(u)` with
//! `u = (t - c) / (1 + t c)`, at most 1/32 in magnitude, so a Taylor series to `u^13` is enough.
//! `asin` and `acos` find the other side of the triangle, `sqrt(1 - x^2)`, as a double-double too,
//! so that `x` near ±1 loses nothing. Each result is within about 0.52 ulp of the exact value.

use crate::dd::{Dd, fast_two_sum, two_prod, two_sum};
use crate::float::{NAN, pow2, round_to_int, table_index};
use crate::pi::{PI, PI_2, PI_3_4, PI_4};
use crate::trig::SMALL_SIN;

/// Below this ratio, 2^-30, `atan` of the ratio rounds as the ratio does.
const SMALL_RATIO: f64 = f64::from_bits(0x3e10_0000_0000_0000);

/// Two values above this, 2^500, are scaled down before they are divided as double-doubles.
const LARGE: f64 = f64::from_bits(0x5f30_0000_0000_0000);

/// Two values below this, 2^-500, are scaled up before they are divided as double-doubles.
const TINY: f64 = f64::from_bits(0x20b0_0000_0000_0000);

/// `atan(j/16)` for `j` from 0 to 16, as double-doubles.
const ATAN_TABLE: [Dd; 17] = [
    Dd::from_bits(0x0000_0000_0000_0000, 0x0000_0000_0000_0000),
    Dd::from_bits(0x3faf_f55b_b72c_fdea, 0xbc3c_934d_86d2_3f1d),
    Dd::from_bits(0x3fbf_d5ba_9aac_2f6e, 0xbc4c_d376_8676_0c17),
    Dd::from_bits(0x3fc7_b97b_4bce_5b02, 0x3c53_47b0_b4f8_81ca),
    Dd::from_bits(0x3fcf_5b75_f92c_80dd, 0x3c68_ab6e_3cf7_afbd),
    Dd::from_bits(0x3fd3_6277_3707_ebcc, 0xbc69_63a5_44b6_72d8),
    Dd::from_bits(0x3fd6_f619_41e4_def1, 0xbc7c_63aa_e6f6_e918),
    Dd::from_bits(0x3fda_64ee_c3cc_23fd, 0xbc72_4dec_1b50_b7ff),
    Dd::from_bits(0x3fdd_ac67_0561_bb4f, 0x3c7a_2b7f_222f_65e2),
    Dd::from_bits(0x3fe0_657e_94db_30d0, 0xbc7d_5b49_5f63_49e6),
    Dd::from_bits(0x3fe1_e00b_abde_feb4, 0xbc59_28df_287a_668f),
    Dd::from_bits(0x3fe3_45f0_1cce_37bb, 0x3c81_0211_37c7_1102),
    Dd::from_bits(0x3fe4_978f_a326_9ee1, 0x3c72_419a_87f2_a458),
    Dd::from_bits(0x3fe5_d589_8716_9b18, 0x3c60_028e_4bc5_e7ca),
    Dd::from_bits(0x3fe7_00a7_c578_4634, 0xbc78_c34d_25aa_def6),
    Dd::from_bits(0x3fe8_19d0_b715_8a4d, 0xbc7b_f762_29d3_b917),
    Dd::from_bits(0x3fe9_21fb_5444_2d18, 0x3c81_a626_3314_5c07),
];

// The coefficients -1/3, 1/5, ..., 1/13 of the Taylor series for `atan(u) - u`, rounded. The
// first term left out, `u^15/15`, is below 2^-73 of the result.
const ATAN_C3: f64 = f64::from_bits(0xbfd5_5555_5555_5555);
const ATAN_C5: f64 = f64::from_bits(0x3fc9_9999_9999_999a);
const ATAN_C7: f64 = f64::from_bits(0xbfc2_4924_9249_2492);
const ATAN_C9: f64 = f64::from_bits(0x3fbc_71c7_1c71_c71c);
const ATAN_C11: f64 = f64::from_bits(0xbfb7_45d1_745d_1746);
const ATAN_C13: f64 = f64::from_bits(0x3fb3_b13b_13b1_3b14);

/// The arc tangent of `x`, in radians, from -π/2 to π/2.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard: `atan(±0)` is `±0`,
/// `atan(±inf)` is `±π/2` rounded, and a NaN gives the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::atan(1.0), std::f64::consts::FRAC_PI_4);
/// assert_eq!(lunaferra_math::atan(f64::INFINITY), std::f64::consts::FRAC_PI_2);
/// ```
#[must_use]
pub fn atan(x: f64) -> f64 {
    atan2(x, 1.0)
}

/// The angle of the point (`x`, `y`) from the positive x-axis, in radians, from -π to π: the arc
/// tangent of `y / x`, in the quadrant the signs of `y` and `x` choose.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard, where π, π/2, π/4, and 3π/4
/// stand for those values rounded:
///
/// - `atan2(±0, -0)` and `atan2(±0, x)` for `x < 0` are `±π`; `atan2(±0, +0)` and `atan2(±0, x)`
///   for `x > 0` are `±0`.
/// - `atan2(y, ±0)` is -π/2 for `y < 0` and π/2 for `y > 0`.
/// - `atan2(±y, -inf)` is `±π` and `atan2(±y, inf)` is `±0`, for a finite `y > 0`.
/// - `atan2(±inf, x)` is `±π/2` for a finite `x`; `atan2(±inf, -inf)` is `±3π/4`, and
///   `atan2(±inf, inf)` is `±π/4`.
///
/// A NaN in either argument gives the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::atan2(1.0, -1.0), 3.0 * std::f64::consts::FRAC_PI_4);
/// assert_eq!(lunaferra_math::atan2(-0.0, -1.0), -std::f64::consts::PI);
/// ```
#[must_use]
pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return NAN;
    }
    let (ay, ax) = (y.abs(), x.abs());
    let angle = if ay == 0.0 {
        if x.is_sign_negative() { PI.hi } else { 0.0 }
    } else if ay == f64::INFINITY {
        if ax != f64::INFINITY {
            PI_2.hi
        } else if x < 0.0 {
            PI_3_4
        } else {
            PI_4
        }
    } else if ax == 0.0 {
        PI_2.hi
    } else if ax == f64::INFINITY {
        if x < 0.0 { PI.hi } else { 0.0 }
    } else {
        finite_angle(ay, ax, x < 0.0)
    };
    if y.is_sign_negative() { -angle } else { angle }
}

/// The arc sine of `x`, in radians, from -π/2 to π/2.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard: `asin(±0)` is `±0`, and an `x`
/// beyond ±1 or a NaN gives the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::asin(1.0), std::f64::consts::FRAC_PI_2);
/// assert_eq!(lunaferra_math::asin(0.5), 0.5235987755982989);
/// ```
#[must_use]
pub fn asin(x: f64) -> f64 {
    let ax = x.abs();
    if ax < SMALL_SIN {
        return x;
    }
    if ax.is_nan() || ax > 1.0 {
        return NAN;
    }
    let angle = if ax == 1.0 {
        PI_2.hi
    } else {
        atan_of_ratio(Dd::new(ax, 0.0), complement(ax)).to_f64()
    };
    if x < 0.0 { -angle } else { angle }
}

/// The arc cosine of `x`, in radians, from 0 to π.
///
/// The result is within one unit in the last place of the exact value, and the same bits on
/// every target. Special values follow Annex F of the C standard: `acos(1)` is +0, and an `x`
/// beyond ±1 or a NaN gives the NaN with bits `0x7ff8_0000_0000_0000`.
///
/// # Examples
///
/// ```
/// assert_eq!(lunaferra_math::acos(-1.0), std::f64::consts::PI);
/// assert_eq!(lunaferra_math::acos(0.5), 1.0471975511965979);
/// ```
#[must_use]
pub fn acos(x: f64) -> f64 {
    let ax = x.abs();
    if ax.is_nan() || ax > 1.0 {
        return NAN;
    }
    // The angle whose cosine is `|x|`, from 0 to π/2.
    let angle = if ax == 1.0 {
        Dd::new(0.0, 0.0)
    } else {
        atan_of_ratio(complement(ax), Dd::new(ax, 0.0))
    };
    let angle = if x < 0.0 { PI.sub(angle) } else { angle };
    angle.to_f64()
}

/// The angle of (`ax`, `ay`) from 0 to π/2, or that angle's supplement from π/2 to π when
/// `x_negative`, for finite, nonzero `ay` and `ax`.
fn finite_angle(ay: f64, ax: f64, x_negative: bool) -> f64 {
    let (smaller, larger, swapped) = if ay <= ax {
        (ay, ax, false)
    } else {
        (ax, ay, true)
    };
    // atan(smaller / larger), from 0 to π/4.
    let angle = if smaller < larger * SMALL_RATIO {
        // The quotient is a correctly rounded `atan`, even when it underflows.
        Dd::new(smaller / larger, 0.0)
    } else {
        // Both are within 2^30 of each other, so scaling them alike keeps them exact and keeps
        // the double-double division from overflowing or underflowing.
        let scale = if larger > LARGE {
            pow2(-600)
        } else if larger < TINY {
            pow2(600)
        } else {
            1.0
        };
        atan_unit(Dd::new(smaller * scale, 0.0).div(Dd::new(larger * scale, 0.0)))
    };
    let angle = match (swapped, x_negative) {
        (false, false) => angle,
        (false, true) => PI.sub(angle),
        (true, false) => PI_2.sub(angle),
        (true, true) => PI_2.add(angle),
    };
    angle.to_f64()
}

/// `sqrt(1 - x^2)` as a double-double, for `x` from 0 up to, but not including, 1.
fn complement(x: f64) -> Dd {
    let square = two_prod(x, x);
    // `1 - square.hi` is at least 2^-52 and exact or captured by the fast two-sum, and the low
    // part of the square comes off after.
    let difference = fast_two_sum(1.0, -square.hi);
    let low = difference.lo - square.lo;
    let root = difference.hi.sqrt();
    // One step of Newton's method on the root's low part: (w - root^2) / (2 root).
    let root_square = two_prod(root, root);
    let correction = (((difference.hi - root_square.hi) - root_square.lo) + low) / (2.0 * root);
    Dd::new(root, correction)
}

/// `atan(numerator / denominator)` as a double-double, from 0 to π/2, for double-doubles from 0
/// to 1, not both 0.
fn atan_of_ratio(numerator: Dd, denominator: Dd) -> Dd {
    if numerator.hi <= denominator.hi {
        atan_unit(numerator.div(denominator))
    } else {
        PI_2.sub(atan_unit(denominator.div(numerator)))
    }
}

/// `atan(t)` as a double-double, for `t` from 0 to 1.
fn atan_unit(t: Dd) -> Dd {
    let (sixteenths, j) = round_to_int(t.hi * 16.0);
    let c = sixteenths * 0.0625;
    // u = (t - c) / (1 + t c). `t.hi` is within 1/32 of `c`, so `t.hi - c` is exact.
    let numerator = two_sum(t.hi - c, t.lo);
    let product = two_prod(t.hi, c);
    let denominator = fast_two_sum(1.0, product.hi);
    let denominator = Dd::new(denominator.hi, denominator.lo + (product.lo + t.lo * c));
    let u = numerator.div(denominator);
    let u2 = u.hi * u.hi;
    let series = ATAN_C3
        + u2 * (ATAN_C5 + u2 * (ATAN_C7 + u2 * (ATAN_C9 + u2 * (ATAN_C11 + u2 * ATAN_C13))));
    let rest = u.hi * u2 * series;
    let base = ATAN_TABLE[table_index(j)];
    let sum = two_sum(base.hi, u.hi);
    fast_two_sum(sum.hi, sum.lo + (base.lo + u.lo + rest))
}
