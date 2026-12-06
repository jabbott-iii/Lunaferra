//! The text of a float as C's `printf` writes it with `%e`, `%f`, and `%g`, which `string.format`
//! and the format specification mini-language of f-strings and `format` share (ADR-0025). It is a
//! module of its own because both of those, one in each of two crates, write floats this way, and
//! because its rounding has edge cases that its unit tests check one by one.
//!
//! Every digit is exact. Rust's formatting writes a float's decimal value rounded to the digits it
//! is asked for, ties to even, as glibc's `printf` rounds them, for any number of digits. A finite
//! float's exact value has at most 767 significant digits and 1,074 digits after the point, so
//! every digit past those is 0. The text keeps a run of such zeros as a count, so that its writer
//! can count it, and make room for it, before it writes a precision of a billion digits.
//!
//! The text is the magnitude's: the caller writes the sign, because `printf`'s flags and Python's
//! spec decide where it goes. Every NaN is `nan`, whatever its sign bit (ADR-0028: every NaN prints
//! as `nan`, so the same script prints the same text on every target).

/// The digits after the point that this module asks Rust for in fixed notation, at most: more than
/// the 1,074 that 2^-1074, the least subnormal number, has, so every digit past them is 0.
const FIXED_DIGITS: usize = 1_100;

/// The digits after the point of the mantissa that this module asks Rust for in scientific
/// notation, at most: more than the 766 that a float's exact value can have past its first
/// significant digit, so every digit past them is 0.
const SCIENTIFIC_DIGITS: usize = 800;

/// How [`format_float`] writes a float, as one of C's `printf` conversions does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Notation {
    /// `%e`: one digit, a point, `precision` digits, `e`, and the exponent's sign and at least two
    /// digits, as in `1.500000e+00`.
    Scientific,
    /// `%f`: the integer part, a point, and `precision` digits, as in `1.500000`.
    Fixed,
    /// `%g`: `precision` significant digits, at least one, in fixed notation when the exponent `X`
    /// of the rounded value is from -4 to `precision - 1`, and in scientific notation otherwise,
    /// without the zeros that end its fraction, or its point when no digit follows it.
    General,
}

/// The text of a float's magnitude: `head`, then `zeros` zeros, then `tail`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FloatText {
    /// The text up to the run of zeros: the digits, and the point.
    pub(crate) head: String,
    /// The zeros past the last digit that can be other than 0, which end the fraction.
    pub(crate) zeros: usize,
    /// The text after the zeros: the exponent, such as `e+05`, or nothing.
    pub(crate) tail: String,
}

impl FloatText {
    /// Returns text with no run of zeros and no tail.
    fn plain(head: String) -> Self {
        Self {
            head,
            zeros: 0,
            tail: String::new(),
        }
    }

    /// Returns the length of the text in bytes, or `None` when it doesn't fit in a `usize`.
    pub(crate) fn len(&self) -> Option<usize> {
        self.head
            .len()
            .checked_add(self.zeros)
            .and_then(|len| len.checked_add(self.tail.len()))
    }

    /// Returns whether every digit of the text is 0, as in `0.000` or `0.00e+00`, so that a sign
    /// before it marks a negative zero; an infinity and a NaN have no digit.
    pub(crate) fn is_zero(&self) -> bool {
        let mantissa = self.head.split(['e', 'E']).next().unwrap_or_default();
        mantissa.bytes().any(|byte| byte.is_ascii_digit())
            && mantissa.bytes().all(|byte| matches!(byte, b'0' | b'.'))
    }

    /// Makes every letter of the text uppercase: `E` for `e`, `INF`, and `NAN`, as `%E` and `%G`
    /// write them.
    pub(crate) fn make_uppercase(&mut self) {
        self.head.make_ascii_uppercase();
        self.tail.make_ascii_uppercase();
    }

    /// Appends the text to `out`, whose room the caller made.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.head.as_bytes());
        out.resize(out.len() + self.zeros, b'0');
        out.extend_from_slice(self.tail.as_bytes());
    }
}

/// Returns the text that C's `printf` writes for the magnitude of `float`, without its sign, in
/// `notation` with `precision`, and with the `#` flag when `alternate` is set: `%e` and `%f` then
/// write the point even when no digit follows it, and `%g` keeps the zeros that end its fraction.
/// `%g` takes a `precision` of 0 as 1.
///
/// The digits are exact, rounded ties to even, as glibc's `printf` rounds them, for subnormal
/// numbers too. An infinity is `inf`, and every NaN is `nan`, whatever its sign (ADR-0028). The
/// caller makes the letters uppercase for `%E` and `%G`.
///
/// The text takes about `precision` bytes, and up to 310 more in fixed notation, so a caller that
/// takes a precision from a script bounds it first, as `string.format` bounds it to 99.
///
/// # Example
///
/// ```
/// use lunaferra_vm::{Notation, format_float};
///
/// assert_eq!(format_float(-1.5, Notation::Scientific, 3, false), "1.500e+00");
/// assert_eq!(format_float(0.125, Notation::Fixed, 2, false), "0.12");
/// assert_eq!(format_float(1e-5, Notation::General, 6, false), "1e-05");
/// assert_eq!(format_float(100.0, Notation::General, 6, true), "100.000");
/// assert_eq!(format_float(f64::NAN, Notation::Fixed, 6, false), "nan");
/// ```
#[must_use]
pub fn format_float(float: f64, notation: Notation, precision: usize, alternate: bool) -> String {
    let text = magnitude(float, notation, precision, alternate);
    let mut out = Vec::with_capacity(text.len().unwrap_or_default());
    text.write(&mut out);
    // Every byte of the text is ASCII.
    String::from_utf8(out).unwrap_or_default()
}

/// Returns the text of the magnitude of `float` in `notation` with `precision`, as
/// [`format_float`] describes it, with its zeros past the exact digits as a count.
pub(crate) fn magnitude(
    float: f64,
    notation: Notation,
    precision: usize,
    alternate: bool,
) -> FloatText {
    let magnitude = float.abs();
    if magnitude.is_nan() {
        return FloatText::plain("nan".to_owned());
    }
    if magnitude.is_infinite() {
        return FloatText::plain("inf".to_owned());
    }
    match notation {
        Notation::Scientific => scientific(magnitude, precision, alternate),
        Notation::Fixed => fixed(magnitude, precision, alternate),
        Notation::General => general(magnitude, precision, alternate, precision.max(1)),
    }
}

/// Returns a finite, non-negative `float` in scientific notation with `precision` digits after the
/// point, as `%e` writes it.
fn scientific(float: f64, precision: usize, alternate: bool) -> FloatText {
    let asked = precision.min(SCIENTIFIC_DIGITS);
    let text = format!("{float:.asked$e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let mut head = mantissa.to_owned();
    if precision == 0 && alternate {
        head.push('.');
    }
    FloatText {
        head,
        zeros: precision - asked,
        tail: exponent_text(exponent.parse().unwrap_or_default()),
    }
}

/// Returns `e`, the sign of `exponent`, and its digits, at least two, as `%e` writes an exponent.
fn exponent_text(exponent: i32) -> String {
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("e{sign}{:02}", exponent.unsigned_abs())
}

/// Returns a finite, non-negative `float` in fixed notation with `precision` digits after the
/// point, as `%f` writes it.
fn fixed(float: f64, precision: usize, alternate: bool) -> FloatText {
    let asked = precision.min(FIXED_DIGITS);
    let mut head = format!("{float:.asked$}");
    if precision == 0 && alternate {
        head.push('.');
    }
    FloatText {
        head,
        zeros: precision - asked,
        tail: String::new(),
    }
}

/// Returns the decimal exponent of a finite `float` rounded to `digits` significant digits, at
/// least one: the `X` of `%e`, such as 1 for 9.99 rounded to two digits, which gives `1.0e+01`.
pub(crate) fn rounded_exponent(float: f64, digits: usize) -> i64 {
    let asked = (digits.max(1) - 1).min(SCIENTIFIC_DIGITS);
    let text = format!("{float:.asked$e}");
    text.split_once('e')
        .and_then(|(_, exponent)| exponent.parse().ok())
        .unwrap_or_default()
}

/// Returns a finite, non-negative `float` as `%g` writes it with `precision` significant digits,
/// at least one, except that it uses fixed notation only when the exponent `X` of the rounded
/// value is from -4 to `fixed_below - 1`: C's `%g` takes `fixed_below` as `precision`, and
/// Python's spec with a precision and no type as `precision - 1`. Unless `alternate` is set, the
/// zeros that end the fraction are left out, and so is the point when no digit follows it.
pub(crate) fn general(
    float: f64,
    precision: usize,
    alternate: bool,
    fixed_below: usize,
) -> FloatText {
    let precision = precision.max(1);
    let exponent = rounded_exponent(float, precision);
    let in_fixed = usize::try_from(exponent).map_or(exponent >= -4, |x| x < fixed_below);
    let mut text = if in_fixed {
        // `exponent` is from -4 to `precision - 1`, so the digits after the point are from 0 to
        // `precision + 3`.
        let after = usize::try_from(i64::try_from(precision).unwrap_or(i64::MAX) - 1 - exponent)
            .unwrap_or_default();
        fixed(float, after, alternate)
    } else {
        scientific(float, precision - 1, alternate)
    };
    if !alternate {
        text.zeros = 0;
        if text.head.contains('.') {
            let kept = text.head.trim_end_matches('0').trim_end_matches('.').len();
            text.head.truncate(kept);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(float: f64, notation: Notation, precision: usize, alternate: bool) -> String {
        format_float(float, notation, precision, alternate)
    }

    #[test]
    fn scientific_notation_writes_one_digit_a_point_and_an_exponent_of_two_digits_or_more() {
        assert_eq!(text(1.5, Notation::Scientific, 6, false), "1.500000e+00");
        assert_eq!(text(-1.5, Notation::Scientific, 2, false), "1.50e+00");
        assert_eq!(text(0.0, Notation::Scientific, 3, false), "0.000e+00");
        assert_eq!(text(1e100, Notation::Scientific, 1, false), "1.0e+100");
        assert_eq!(text(5e-324, Notation::Scientific, 3, false), "4.941e-324");
        assert_eq!(text(123.0, Notation::Scientific, 0, false), "1e+02");
        assert_eq!(text(123.0, Notation::Scientific, 0, true), "1.e+02");
        assert_eq!(text(1.25e-7, Notation::Scientific, 1, false), "1.2e-07");
    }

    #[test]
    fn fixed_notation_writes_the_digits_after_the_point_that_the_precision_asks_for() {
        assert_eq!(text(1.5, Notation::Fixed, 6, false), "1.500000");
        assert_eq!(text(0.5, Notation::Fixed, 0, false), "0");
        assert_eq!(text(1.5, Notation::Fixed, 0, false), "2");
        assert_eq!(text(2.5, Notation::Fixed, 0, false), "2");
        assert_eq!(text(2.5, Notation::Fixed, 0, true), "2.");
        assert_eq!(text(0.375, Notation::Fixed, 2, false), "0.38");
        assert_eq!(
            text(1e22, Notation::Fixed, 0, false),
            "10000000000000000000000"
        );
        assert_eq!(
            text(0.1, Notation::Fixed, 30, false),
            "0.100000000000000005551115123126"
        );
    }

    #[test]
    fn general_notation_picks_fixed_or_scientific_by_the_rounded_exponent() {
        assert_eq!(text(100.0, Notation::General, 6, false), "100");
        assert_eq!(text(100.0, Notation::General, 6, true), "100.000");
        assert_eq!(text(1e-5, Notation::General, 6, false), "1e-05");
        assert_eq!(text(1e-4, Notation::General, 6, false), "0.0001");
        assert_eq!(
            text(123_456_789.0, Notation::General, 6, false),
            "1.23457e+08"
        );
        assert_eq!(text(9.9999, Notation::General, 2, false), "10");
        assert_eq!(text(99.96, Notation::General, 3, false), "100");
        assert_eq!(text(999.6, Notation::General, 3, false), "1e+03");
        assert_eq!(text(1.5, Notation::General, 0, false), "2");
        assert_eq!(text(0.0, Notation::General, 6, false), "0");
        assert_eq!(text(0.0, Notation::General, 3, true), "0.00");
        assert_eq!(text(1e15, Notation::General, 0, true), "1.e+15");
        assert_eq!(text(10.0, Notation::General, 2, true), "10.");
        assert_eq!(
            text(1.0 / 3.0, Notation::General, 17, false),
            "0.33333333333333331"
        );
    }

    #[test]
    fn an_infinity_and_every_nan_write_their_names_without_a_sign() {
        for notation in [Notation::Scientific, Notation::Fixed, Notation::General] {
            assert_eq!(text(f64::INFINITY, notation, 6, true), "inf");
            assert_eq!(text(f64::NEG_INFINITY, notation, 6, false), "inf");
            assert_eq!(text(f64::NAN, notation, 6, false), "nan");
            assert_eq!(text(-f64::NAN, notation, 6, false), "nan");
        }
    }

    #[test]
    fn digits_past_the_exact_value_are_a_count_of_zeros() {
        let fixed = magnitude(1.5, Notation::Fixed, 2_000, false);
        assert_eq!(fixed.zeros, 2_000 - FIXED_DIGITS);
        assert_eq!(fixed.len(), Some(2_002));
        assert!(fixed.head.starts_with("1.5000"));
        let scientific = magnitude(1.5, Notation::Scientific, 1_000_000_000, false);
        assert_eq!(scientific.zeros, 1_000_000_000 - SCIENTIFIC_DIGITS);
        assert_eq!(scientific.tail, "e+00");
        assert_eq!(scientific.len(), Some(1_000_000_006));
        let general = magnitude(0.1, Notation::General, 5_000, true);
        assert_eq!(general.len(), Some(5_002));
        let stripped = magnitude(0.1, Notation::General, 5_000, false);
        assert_eq!(stripped.zeros, 0);
        assert_eq!(
            stripped.head,
            "0.1000000000000000055511151231257827021181583404541015625"
        );
        let huge = FloatText {
            head: "1".to_owned(),
            zeros: usize::MAX,
            tail: String::new(),
        };
        assert_eq!(huge.len(), None);
    }

    #[test]
    fn exact_digits_reach_every_digit_of_the_least_and_the_largest_subnormal_numbers() {
        let least = text(5e-324, Notation::Fixed, 1_074, false);
        assert_eq!(least.len(), 1_076);
        assert!(least.starts_with("0.000"));
        assert!(least.ends_with("447265625"));
        let largest_subnormal = f64::MIN_POSITIVE - 5e-324;
        let digits = text(largest_subnormal, Notation::Scientific, 766, false);
        let mantissa = digits.split_once('e').unwrap().0;
        assert!(!mantissa.ends_with('0'));
        let more = text(largest_subnormal, Notation::Scientific, 900, false);
        assert!(more.starts_with(mantissa));
    }

    #[test]
    fn a_text_is_zero_when_every_digit_is_zero() {
        assert!(magnitude(0.0001, Notation::Fixed, 2, false).is_zero());
        assert!(magnitude(0.0, Notation::Scientific, 2, false).is_zero());
        assert!(!magnitude(0.006, Notation::Fixed, 2, false).is_zero());
        assert!(!magnitude(1e-300, Notation::Scientific, 2, false).is_zero());
        assert!(!magnitude(f64::INFINITY, Notation::Fixed, 2, false).is_zero());
        assert!(!magnitude(f64::NAN, Notation::Fixed, 2, false).is_zero());
    }

    #[test]
    fn uppercase_text_writes_every_letter_in_capitals() {
        let mut text = magnitude(1.5, Notation::Scientific, 1, false);
        text.make_uppercase();
        assert_eq!((text.head.as_str(), text.tail.as_str()), ("1.5", "E+00"));
        let mut infinity = magnitude(f64::INFINITY, Notation::General, 1, false);
        infinity.make_uppercase();
        assert_eq!(infinity.head, "INF");
    }

    #[test]
    fn general_notation_can_switch_to_scientific_notation_one_digit_sooner() {
        assert_eq!(general(1234.5, 4, false, 3).head, "1.234");
        assert_eq!(general(1234.5, 4, false, 4).head, "1234");
        assert_eq!(general(1.0, 3, false, 2).head, "1");
        assert_eq!(general(100.0, 3, false, 2).tail, "e+02");
    }
}
