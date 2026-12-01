//! Checks each special case of Annex F of the C standard (invariant 4 of the math spec), bit for
//! bit, so that the sign of a zero counts, and every NaN result is the one NaN the crate returns.

use lunaferra_math::{
    acos, asin, atan, atan2, cos, exp, log, log_base, log2, log10, pow, sin, tan,
};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

const INF: f64 = f64::INFINITY;

/// The NaN every function returns.
const NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// A NaN with its sign bit set and a payload, unlike the one the crate returns.
const ODD_NAN: f64 = f64::from_bits(0xfff8_0000_0000_1234);

/// 3π/4, rounded.
const FRAC_3PI_4: f64 = 2.356_194_490_192_345;

/// Asserts that `actual` has the bits of `expected`.
#[track_caller]
fn assert_bits(actual: f64, expected: f64) {
    assert_eq!(
        actual.to_bits(),
        expected.to_bits(),
        "got {actual:e}, expected {expected:e}"
    );
}

/// Asserts that `actual` is the NaN every function returns.
#[track_caller]
fn assert_nan(actual: f64) {
    assert_eq!(actual.to_bits(), NAN_BITS, "got {actual:e}");
}

#[test]
fn sin_keeps_the_sign_of_zero() {
    assert_bits(sin(0.0), 0.0);
    assert_bits(sin(-0.0), -0.0);
}

#[test]
fn sin_of_an_infinity_or_nan_is_nan() {
    assert_nan(sin(INF));
    assert_nan(sin(-INF));
    assert_nan(sin(ODD_NAN));
}

#[test]
fn cos_of_zero_is_one() {
    assert_bits(cos(0.0), 1.0);
    assert_bits(cos(-0.0), 1.0);
}

#[test]
fn cos_of_an_infinity_or_nan_is_nan() {
    assert_nan(cos(INF));
    assert_nan(cos(-INF));
    assert_nan(cos(ODD_NAN));
}

#[test]
fn tan_keeps_the_sign_of_zero() {
    assert_bits(tan(0.0), 0.0);
    assert_bits(tan(-0.0), -0.0);
}

#[test]
fn tan_of_an_infinity_or_nan_is_nan() {
    assert_nan(tan(INF));
    assert_nan(tan(-INF));
    assert_nan(tan(ODD_NAN));
}

#[test]
fn asin_keeps_the_sign_of_zero() {
    assert_bits(asin(0.0), 0.0);
    assert_bits(asin(-0.0), -0.0);
}

#[test]
fn asin_beyond_one_or_of_nan_is_nan() {
    assert_nan(asin(1.0f64.next_up()));
    assert_nan(asin(-1.0f64.next_up()));
    assert_nan(asin(INF));
    assert_nan(asin(ODD_NAN));
}

#[test]
fn acos_of_one_is_positive_zero() {
    assert_bits(acos(1.0), 0.0);
}

#[test]
fn acos_beyond_one_or_of_nan_is_nan() {
    assert_nan(acos(1.0f64.next_up()));
    assert_nan(acos(-1.0f64.next_up()));
    assert_nan(acos(-INF));
    assert_nan(acos(ODD_NAN));
}

#[test]
fn atan_keeps_the_sign_of_zero() {
    assert_bits(atan(0.0), 0.0);
    assert_bits(atan(-0.0), -0.0);
}

#[test]
fn atan_of_an_infinity_is_a_right_angle() {
    assert_bits(atan(INF), FRAC_PI_2);
    assert_bits(atan(-INF), -FRAC_PI_2);
}

#[test]
fn atan_of_nan_is_nan() {
    assert_nan(atan(ODD_NAN));
}

#[test]
fn atan2_of_zero_over_negative_zero_or_a_negative_x_is_pi() {
    assert_bits(atan2(0.0, -0.0), PI);
    assert_bits(atan2(-0.0, -0.0), -PI);
    assert_bits(atan2(0.0, -1.0), PI);
    assert_bits(atan2(-0.0, -1.0), -PI);
}

#[test]
fn atan2_of_zero_over_positive_zero_or_a_positive_x_is_zero() {
    assert_bits(atan2(0.0, 0.0), 0.0);
    assert_bits(atan2(-0.0, 0.0), -0.0);
    assert_bits(atan2(0.0, 1.0), 0.0);
    assert_bits(atan2(-0.0, 1.0), -0.0);
}

#[test]
fn atan2_over_zero_is_a_right_angle() {
    assert_bits(atan2(-1.0, 0.0), -FRAC_PI_2);
    assert_bits(atan2(-1.0, -0.0), -FRAC_PI_2);
    assert_bits(atan2(1.0, 0.0), FRAC_PI_2);
    assert_bits(atan2(1.0, -0.0), FRAC_PI_2);
}

#[test]
fn atan2_of_a_finite_y_over_an_infinity_is_pi_or_zero() {
    assert_bits(atan2(1.0, -INF), PI);
    assert_bits(atan2(-1.0, -INF), -PI);
    assert_bits(atan2(1.0, INF), 0.0);
    assert_bits(atan2(-1.0, INF), -0.0);
}

#[test]
fn atan2_of_an_infinite_y_over_a_finite_x_is_a_right_angle() {
    assert_bits(atan2(INF, 1.0), FRAC_PI_2);
    assert_bits(atan2(-INF, -1.0), -FRAC_PI_2);
    assert_bits(atan2(INF, -0.0), FRAC_PI_2);
}

#[test]
fn atan2_of_two_infinities_is_an_odd_multiple_of_a_quarter_turn() {
    assert_bits(atan2(INF, -INF), FRAC_3PI_4);
    assert_bits(atan2(-INF, -INF), -FRAC_3PI_4);
    assert_bits(atan2(INF, INF), FRAC_PI_4);
    assert_bits(atan2(-INF, INF), -FRAC_PI_4);
}

#[test]
fn atan2_with_a_nan_is_nan() {
    assert_nan(atan2(ODD_NAN, 1.0));
    assert_nan(atan2(1.0, ODD_NAN));
    assert_nan(atan2(INF, ODD_NAN));
}

#[test]
fn exp_of_zero_is_one() {
    assert_bits(exp(0.0), 1.0);
    assert_bits(exp(-0.0), 1.0);
}

#[test]
fn exp_of_an_infinity_is_zero_or_infinity() {
    assert_bits(exp(-INF), 0.0);
    assert_bits(exp(INF), INF);
}

#[test]
fn exp_overflows_to_infinity_and_underflows_to_zero() {
    assert_bits(
        exp(709.782_712_893_384),
        f64::from_bits(0x7fef_ffff_ffff_ff2a),
    );
    assert_bits(exp(709.782_712_893_384_1), INF);
    assert_bits(exp(-745.133_219_101_941_1), f64::from_bits(1));
    assert_bits(exp(-745.133_219_101_941_2), 0.0);
}

#[test]
fn exp_of_nan_is_nan() {
    assert_nan(exp(ODD_NAN));
}

#[test]
fn logs_of_zero_are_negative_infinity() {
    for f in [log, log2, log10] {
        assert_bits(f(0.0), -INF);
        assert_bits(f(-0.0), -INF);
    }
}

#[test]
fn logs_of_one_are_positive_zero() {
    for f in [log, log2, log10] {
        assert_bits(f(1.0), 0.0);
    }
}

#[test]
fn logs_of_infinity_are_infinity() {
    for f in [log, log2, log10] {
        assert_bits(f(INF), INF);
    }
}

#[test]
fn logs_of_a_negative_number_or_nan_are_nan() {
    for f in [log, log2, log10] {
        assert_nan(f(-1.0));
        assert_nan(f(-INF));
        assert_nan(f(-f64::from_bits(1)));
        assert_nan(f(ODD_NAN));
    }
}

#[test]
fn log_base_two_and_ten_are_log2_and_log10() {
    assert_bits(log_base(0.0, 2.0), -INF);
    assert_bits(log_base(1e-300, 2.0), log2(1e-300));
    assert_bits(log_base(INF, 10.0), INF);
    assert_bits(log_base(1e-300, 10.0), log10(1e-300));
}

#[test]
fn log_base_of_special_values_divides_their_logs() {
    // ln 0 / ln 3 and ln 0 / ln 0.5.
    assert_bits(log_base(0.0, 3.0), -INF);
    assert_bits(log_base(0.0, 0.5), INF);
    // ln 3 / ln 1, ln 0.5 / ln 1, and ln 1 / ln 3 and ln 1 / ln 0.5.
    assert_bits(log_base(3.0, 1.0), INF);
    assert_bits(log_base(0.5, 1.0), -INF);
    assert_bits(log_base(1.0, 3.0), 0.0);
    assert_bits(log_base(1.0, 0.5), -0.0);
    // ln 3 / ln 0, ln 3 / ln inf, and ln inf / ln 3.
    assert_bits(log_base(3.0, 0.0), -0.0);
    assert_bits(log_base(3.0, INF), 0.0);
    assert_bits(log_base(INF, 3.0), INF);
}

#[test]
fn log_base_without_a_quotient_is_nan() {
    assert_nan(log_base(1.0, 1.0));
    assert_nan(log_base(0.0, 0.0));
    assert_nan(log_base(INF, INF));
    assert_nan(log_base(-3.0, 3.0));
    assert_nan(log_base(3.0, -3.0));
    assert_nan(log_base(ODD_NAN, 3.0));
    assert_nan(log_base(3.0, ODD_NAN));
}

#[test]
fn pow_of_any_x_to_zero_is_one() {
    for x in [0.0, -0.0, 2.0, -INF, ODD_NAN] {
        assert_bits(pow(x, 0.0), 1.0);
        assert_bits(pow(x, -0.0), 1.0);
    }
}

#[test]
fn pow_of_one_to_any_y_is_one() {
    for y in [0.5, -INF, INF, ODD_NAN] {
        assert_bits(pow(1.0, y), 1.0);
    }
}

#[test]
fn pow_of_zero_to_a_negative_odd_integer_is_an_infinity_with_its_sign() {
    assert_bits(pow(0.0, -3.0), INF);
    assert_bits(pow(-0.0, -3.0), -INF);
}

#[test]
fn pow_of_zero_to_any_other_negative_y_is_infinity() {
    for y in [-2.0, -0.5, -INF] {
        assert_bits(pow(0.0, y), INF);
        assert_bits(pow(-0.0, y), INF);
    }
}

#[test]
fn pow_of_zero_to_a_positive_odd_integer_keeps_its_sign() {
    assert_bits(pow(0.0, 3.0), 0.0);
    assert_bits(pow(-0.0, 3.0), -0.0);
}

#[test]
fn pow_of_zero_to_any_other_positive_y_is_positive_zero() {
    for y in [4.0, 0.5, INF] {
        assert_bits(pow(0.0, y), 0.0);
        assert_bits(pow(-0.0, y), 0.0);
    }
}

#[test]
fn pow_of_negative_one_to_an_infinity_is_one() {
    assert_bits(pow(-1.0, INF), 1.0);
    assert_bits(pow(-1.0, -INF), 1.0);
}

#[test]
fn pow_of_a_negative_finite_x_to_a_fraction_is_nan() {
    assert_nan(pow(-2.0, 0.5));
    assert_nan(pow(-1.0, 1.5));
    assert_nan(pow(-f64::MAX, -0.5));
}

#[test]
fn pow_to_negative_infinity_depends_on_whether_x_is_below_one() {
    assert_bits(pow(0.5, -INF), INF);
    assert_bits(pow(-0.5, -INF), INF);
    assert_bits(pow(2.0, -INF), 0.0);
    assert_bits(pow(-2.0, -INF), 0.0);
}

#[test]
fn pow_to_infinity_depends_on_whether_x_is_below_one() {
    assert_bits(pow(0.5, INF), 0.0);
    assert_bits(pow(-0.5, INF), 0.0);
    assert_bits(pow(2.0, INF), INF);
    assert_bits(pow(-INF, INF), INF);
}

#[test]
fn pow_of_negative_infinity_follows_the_sign_and_parity_of_y() {
    assert_bits(pow(-INF, -3.0), -0.0);
    assert_bits(pow(-INF, -2.0), 0.0);
    assert_bits(pow(-INF, -0.5), 0.0);
    assert_bits(pow(-INF, 3.0), -INF);
    assert_bits(pow(-INF, 4.0), INF);
    assert_bits(pow(-INF, 0.5), INF);
}

#[test]
fn pow_of_infinity_follows_the_sign_of_y() {
    assert_bits(pow(INF, -0.5), 0.0);
    assert_bits(pow(INF, 3.0), INF);
}

#[test]
fn pow_with_a_nan_and_no_rule_for_it_is_nan() {
    assert_nan(pow(ODD_NAN, 2.0));
    assert_nan(pow(2.0, ODD_NAN));
    assert_nan(pow(-1.0, ODD_NAN));
}

#[test]
fn pow_overflows_and_underflows_with_the_sign_of_an_odd_power() {
    assert_bits(pow(2.0, 1024.0), INF);
    assert_bits(pow(-2.0, 1025.0), -INF);
    assert_bits(pow(2.0, -1074.0), f64::from_bits(1));
    assert_bits(pow(-2.0, -1075.0), -0.0);
    assert_bits(pow(1.0f64.next_up(), 18_446_744_073_709_551_616.0), INF);
    assert_bits(pow(1.0f64.next_up(), -(18_446_744_073_709_551_616.0)), 0.0);
    assert_bits(pow(-1.0, 18_446_744_073_709_551_616.0), 1.0);
    assert_bits(pow(-1.0, 3.0), -1.0);
}
