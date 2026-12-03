//! Numbers: what the arithmetic and bitwise operators give for two numbers, how two numbers
//! compare, and the text that `tostring` gives for a number. A module of its own because each is a
//! pure function of numbers, with edge cases that its unit tests check one by one, and because the
//! interpreter runs them and the libraries will share them.
//!
//! The rules are the language spec's "Meanings" (ADR-0023: Python's operators and results on
//! numbers). Integers wrap around on overflow, `//` and `%` round toward minus infinity, and
//! division by zero raises an error, for integers and floats alike. A bitwise operator takes
//! integers only, never a float, even one with an integer value (ADR-0024). `**` keeps the results
//! of IEEE 754, so `0 ** -1` is `inf` (ADR-0047). Each error has PUC-Rio Lua 5.5.1's message where
//! Lua 5.5 raises the same error, and a message in its style where only Lunaferra raises one
//! (ADR-0047).

use std::cmp::Ordering;

use lunaferra_syntax::Number as Numeral;

use crate::table::integer_of;
use crate::{Error, Value};

/// 2^63, the first float past `i64::MAX`.
const TWO_63: f64 = 9_223_372_036_854_775_808.0;

/// An arithmetic operator on two operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arithmetic {
    /// `+`, which also joins two strings; the interpreter joins them, since that needs the heap.
    Add,
    /// `-`.
    Subtract,
    /// `*`.
    Multiply,
    /// `%`, whose result takes the sign of its right operand.
    Modulo,
    /// `**`, which gives an integer for two integers when the exponent isn't negative.
    Power,
    /// `/`, which always gives a float.
    Divide,
    /// `//`, which rounds toward minus infinity.
    FloorDivide,
}

impl Arithmetic {
    /// Returns the operator's event, the name of its metamethod without `__`, as PUC-Rio Lua
    /// 5.5.1's string library names it in `attempt to add a 'string' with a 'number'`.
    const fn event(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "sub",
            Self::Multiply => "mul",
            Self::Modulo => "mod",
            Self::Power => "pow",
            Self::Divide => "div",
            Self::FloorDivide => "idiv",
        }
    }
}

/// A bitwise operator on two operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bitwise {
    /// `&`.
    And,
    /// `|`.
    Or,
    /// `^`, which is XOR, where Lua's `^` raises to a power.
    Xor,
    /// `<<`.
    ShiftLeft,
    /// `>>`, which keeps the sign, as Python's does, where Lua's shifts in zeros.
    ShiftRight,
}

/// A number: an integer or a float.
#[derive(Clone, Copy, Debug)]
enum Number {
    Integer(i64),
    Float(f64),
}

impl Number {
    /// Returns the number as a float: an integer becomes the nearest float, as PUC-Rio's
    /// `cast_num` converts it when one operand of an arithmetic operator is a float.
    #[expect(
        clippy::cast_precision_loss,
        reason = "an integer operand becomes the nearest float, as PUC-Rio's `cast_num` makes it"
    )]
    const fn float(self) -> f64 {
        match self {
            Self::Integer(integer) => integer as f64,
            Self::Float(float) => float,
        }
    }

    /// Returns whether the number is a float with no integer equal to it: a fraction, an infinity,
    /// a NaN, or a float outside the range of integers.
    fn lacks_integer(self) -> bool {
        match self {
            Self::Integer(_) => false,
            Self::Float(float) => integer_of(float).is_none(),
        }
    }
}

/// Returns whether `value` is a float with no integer equal to it, which a bitwise operator can't
/// take, as PUC-Rio's `luaG_tointerror` tests it to find the operand its message names.
pub(crate) fn lacks_integer(value: Value) -> bool {
    number(value).is_some_and(Number::lacks_integer)
}

/// Returns `value` as a number, or `None` when it isn't one.
const fn number(value: Value) -> Option<Number> {
    match value {
        Value::Integer(integer) => Some(Number::Integer(integer)),
        Value::Float(float) => Some(Number::Float(float)),
        _ => None,
    }
}

/// Returns the operand that an error names when an operator can't take its operands: the first
/// that isn't a number, as PUC-Rio's `luaG_opinterror` chooses.
const fn culprit(a: Value, b: Value) -> Value {
    match a {
        Value::Integer(_) | Value::Float(_) => b,
        other => other,
    }
}

/// Returns the error for an arithmetic operator whose `event` can't take `a` and `b`, which aren't
/// both numbers. When either is a string, the error names the event and both types, as PUC-Rio's
/// string library does; otherwise it names the type of the first that isn't a number.
const fn arithmetic_error(event: &'static str, a: Value, b: Value) -> Error {
    match (a, b) {
        (Value::String(_), _) | (_, Value::String(_)) => Error::StringArithmetic {
            event,
            left: a.type_name(),
            right: b.type_name(),
        },
        _ => Error::Arithmetic(culprit(a, b).type_name()),
    }
}

/// Returns `a op b` for two numbers. The interpreter joins two strings with `+` before it gets
/// here.
///
/// # Errors
///
/// Returns [`Error::DivideByZero`] for `/` or `//` by zero, and [`Error::ModuloByZero`] for `%` by
/// zero, whether the zero is an integer or a float. For an operand that isn't a number, returns
/// [`Error::StringArithmetic`] when either is a string, and [`Error::Arithmetic`] otherwise.
pub(crate) fn arithmetic(op: Arithmetic, a: Value, b: Value) -> Result<Value, Error> {
    match (number(a), number(b)) {
        (Some(Number::Integer(a)), Some(Number::Integer(b))) => integers(op, a, b),
        (Some(a), Some(b)) => floats(op, a.float(), b.float()).map(Value::Float),
        _ => Err(arithmetic_error(op.event(), a, b)),
    }
}

/// Returns `a op b` for two integers: an integer, except for `/` and for `**` with a negative
/// exponent, which give floats.
fn integers(op: Arithmetic, a: i64, b: i64) -> Result<Value, Error> {
    match op {
        Arithmetic::Add => Ok(Value::Integer(a.wrapping_add(b))),
        Arithmetic::Subtract => Ok(Value::Integer(a.wrapping_sub(b))),
        Arithmetic::Multiply => Ok(Value::Integer(a.wrapping_mul(b))),
        Arithmetic::Modulo => modulo(a, b).map(Value::Integer),
        Arithmetic::FloorDivide => floor_divide(a, b).map(Value::Integer),
        Arithmetic::Power if b >= 0 => Ok(Value::Integer(power(a, b))),
        Arithmetic::Power | Arithmetic::Divide => {
            floats(op, Number::Integer(a).float(), Number::Integer(b).float()).map(Value::Float)
        }
    }
}

/// Returns `a op b` for two floats.
fn floats(op: Arithmetic, a: f64, b: f64) -> Result<f64, Error> {
    match op {
        Arithmetic::Add => Ok(a + b),
        Arithmetic::Subtract => Ok(a - b),
        Arithmetic::Multiply => Ok(a * b),
        Arithmetic::Divide => divisor(b, Error::DivideByZero).map(|b| a / b),
        Arithmetic::FloorDivide => divisor(b, Error::DivideByZero).map(|b| (a / b).floor()),
        Arithmetic::Modulo => divisor(b, Error::ModuloByZero).map(|b| float_modulo(a, b)),
        Arithmetic::Power => Ok(lunaferra_math::pow(a, b)),
    }
}

/// Returns `b`, or `error` when it is zero, positive or negative.
fn divisor(b: f64, error: Error) -> Result<f64, Error> {
    if b == 0.0 { Err(error) } else { Ok(b) }
}

/// Returns `a // b` for integers, rounded toward minus infinity, as PUC-Rio's `luaV_idiv` gives
/// it. The one result that overflows, `i64::MIN // -1`, wraps around to `i64::MIN`.
const fn floor_divide(a: i64, b: i64) -> Result<i64, Error> {
    match b {
        0 => Err(Error::DivideByZero),
        -1 => Ok(a.wrapping_neg()),
        _ => {
            let quotient = a / b;
            if (a ^ b) < 0 && a % b != 0 {
                Ok(quotient - 1)
            } else {
                Ok(quotient)
            }
        }
    }
}

/// Returns `a % b` for integers, with the sign of `b`, as PUC-Rio's `luaV_mod` gives it.
const fn modulo(a: i64, b: i64) -> Result<i64, Error> {
    match b {
        0 => Err(Error::ModuloByZero),
        -1 => Ok(0),
        _ => {
            let remainder = a % b;
            if remainder != 0 && (remainder ^ b) < 0 {
                Ok(remainder + b)
            } else {
                Ok(remainder)
            }
        }
    }
}

/// Returns `a % b` for floats, with the sign of `b`, as PUC-Rio's `luai_nummod` gives it: C's
/// `fmod`, which Rust's `%` is, moved into `b`'s side of zero.
fn float_modulo(a: f64, b: f64) -> f64 {
    let remainder = a % b;
    if (remainder > 0.0 && b < 0.0) || (remainder < 0.0 && b > 0.0) {
        remainder + b
    } else {
        remainder
    }
}

/// Returns `a ** b` for an integer `a` and an integer `b` that isn't negative, by repeated
/// squaring, wrapping around on overflow as `*` does.
const fn power(a: i64, b: i64) -> i64 {
    let (mut base, mut exponent, mut result) = (a, b, 1_i64);
    while exponent > 0 {
        if exponent % 2 == 1 {
            result = result.wrapping_mul(base);
        }
        base = base.wrapping_mul(base);
        exponent /= 2;
    }
    result
}

/// Returns `-value`.
///
/// # Errors
///
/// Returns [`Error::StringArithmetic`] for a string, with the event `unm` and the string's type
/// twice, as PUC-Rio's string library words it, and [`Error::Arithmetic`] for any other value that
/// isn't a number.
pub(crate) const fn negate(value: Value) -> Result<Value, Error> {
    match value {
        Value::Integer(integer) => Ok(Value::Integer(integer.wrapping_neg())),
        Value::Float(float) => Ok(Value::Float(-float)),
        other => Err(arithmetic_error("unm", other, other)),
    }
}

/// Returns `+value`: a number unchanged (ADR-0024: unary `+` has no metamethod).
///
/// # Errors
///
/// Returns [`Error::Arithmetic`] for a value that isn't a number, a string included.
pub(crate) const fn plus(value: Value) -> Result<Value, Error> {
    match value {
        Value::Integer(_) | Value::Float(_) => Ok(value),
        other => Err(Error::Arithmetic(other.type_name())),
    }
}

/// Returns the error for a bitwise operator on `a` and `b`, which aren't both integers. Two numbers
/// raise PUC-Rio's [`Error::NoIntegerRepresentation`] when either has no integer equal to it, and
/// [`Error::BitwiseOnFloat`] when each float has one, such as `3.0`; otherwise the error names
/// the type of the first that isn't a number.
fn bitwise_error(a: Value, b: Value) -> Error {
    match (number(a), number(b)) {
        (Some(x), Some(y)) if x.lacks_integer() || y.lacks_integer() => {
            Error::NoIntegerRepresentation
        }
        (Some(_), Some(_)) => Error::BitwiseOnFloat,
        _ => Error::Bitwise(culprit(a, b).type_name()),
    }
}

/// Returns `a op b` for two integers.
///
/// # Errors
///
/// Returns [`Error::NegativeShift`] for a shift by a negative count. For operands that aren't both
/// integers, returns the error [`bitwise_error`] gives.
pub(crate) fn bitwise(op: Bitwise, a: Value, b: Value) -> Result<Value, Error> {
    match (a, b) {
        (Value::Integer(a), Value::Integer(b)) => match op {
            Bitwise::And => Ok(Value::Integer(a & b)),
            Bitwise::Or => Ok(Value::Integer(a | b)),
            Bitwise::Xor => Ok(Value::Integer(a ^ b)),
            Bitwise::ShiftLeft => shift_left(a, b).map(Value::Integer),
            Bitwise::ShiftRight => shift_right(a, b).map(Value::Integer),
        },
        _ => Err(bitwise_error(a, b)),
    }
}

/// Returns `a << count`: 0 for a count of 64 or more.
fn shift_left(a: i64, count: i64) -> Result<i64, Error> {
    if count < 0 {
        return Err(Error::NegativeShift);
    }
    Ok(u32::try_from(count)
        .ok()
        .and_then(|count| a.checked_shl(count))
        .unwrap_or(0))
}

/// Returns `a >> count`, which keeps the sign: for a count of 64 or more, 0 for a number that isn't
/// negative and -1 for one that is.
fn shift_right(a: i64, count: i64) -> Result<i64, Error> {
    if count < 0 {
        return Err(Error::NegativeShift);
    }
    Ok(u32::try_from(count)
        .ok()
        .and_then(|count| a.checked_shr(count))
        .unwrap_or(a >> 63))
}

/// Returns `~value`.
///
/// # Errors
///
/// Returns the error [`bitwise_error`] gives for `value` as both operands.
pub(crate) fn bit_not(value: Value) -> Result<Value, Error> {
    match value {
        Value::Integer(integer) => Ok(Value::Integer(!integer)),
        other => Err(bitwise_error(other, other)),
    }
}

/// Returns how `a` compares with `b`, exactly, even for an integer and a float that no float or
/// integer holds both of; `None` when either is a NaN.
fn compare(a: Number, b: Number) -> Option<Ordering> {
    match (a, b) {
        (Number::Integer(a), Number::Integer(b)) => Some(a.cmp(&b)),
        (Number::Float(a), Number::Float(b)) => a.partial_cmp(&b),
        (Number::Integer(a), Number::Float(b)) => integer_with_float(a, b),
        (Number::Float(a), Number::Integer(b)) => integer_with_float(b, a).map(Ordering::reverse),
    }
}

/// Returns how the integer `a` compares with the float `b`, or `None` when `b` is a NaN, as
/// PUC-Rio's `LTintfloat` and `LEintfloat` decide it: by the integers around `b`.
fn integer_with_float(a: i64, b: f64) -> Option<Ordering> {
    if b >= TWO_63 {
        Some(Ordering::Less)
    } else if b < -TWO_63 {
        Some(Ordering::Greater)
    } else {
        // Within the range, `b`'s floor is an integer, and a NaN has none.
        integer_of(b.floor()).map(|floor| {
            a.cmp(&floor).then(if b.fract() == 0.0 {
                Ordering::Equal
            } else {
                Ordering::Less
            })
        })
    }
}

/// Returns `a` and `b` as numbers, when both are.
fn numbers(a: Value, b: Value) -> Option<(Number, Number)> {
    number(a).zip(number(b))
}

/// Returns whether `a < b` for two numbers, or `None` when either isn't a number. A NaN is less
/// than nothing, and nothing is less than it.
pub(crate) fn less_than(a: Value, b: Value) -> Option<bool> {
    numbers(a, b).map(|(a, b)| compare(a, b) == Some(Ordering::Less))
}

/// Returns whether `a <= b` for two numbers, or `None` when either isn't a number.
pub(crate) fn less_equal(a: Value, b: Value) -> Option<bool> {
    numbers(a, b).map(|(a, b)| matches!(compare(a, b), Some(Ordering::Less | Ordering::Equal)))
}

/// Returns whether `a == b` for two numbers, or `None` when either isn't a number. An integer
/// equals a float with the same value, as in Lua and Python, and a NaN equals nothing.
pub(crate) fn equal(a: Value, b: Value) -> Option<bool> {
    numbers(a, b).map(|(a, b)| compare(a, b) == Some(Ordering::Equal))
}

/// Returns the text `tostring` gives for a number, or `None` for a value that isn't one.
///
/// An integer is written in decimal. A float is written as PUC-Rio Lua 5.5.1's `tostringbuffFloat`
/// writes it: with C's `%.15g`, or with `%.17g` when 15 digits don't read back as the same float,
/// and with `.0` after it when the text looks like an integer. Every NaN is `nan` (ADR-0028), and
/// the infinities are `inf` and `-inf`.
pub(crate) fn text(value: Value) -> Option<String> {
    match value {
        Value::Integer(integer) => Some(integer.to_string()),
        Value::Float(float) => Some(float_text(float)),
        _ => None,
    }
}

/// The decimal digits of 2^63, which PUC-Rio's `l_str2int` reads as the most negative integer
/// after a `-`, though they don't fit in an integer alone.
const MIN_INTEGER_DIGITS: &[u8] = b"9223372036854775808";

/// Returns whether `byte` is a space as C's `isspace` finds one: a space, a tab, a line feed, a
/// vertical tab, a form feed, or a carriage return.
const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Returns the number `text` writes, as PUC-Rio Lua 5.5.1's `luaO_str2num` reads it, or `None`
/// when the whole text isn't one number: spaces, a sign, and a numeral, as
/// [`numeral_value`](lunaferra_syntax::numeral_value) reads one, then spaces.
pub(crate) fn from_text(text: &[u8]) -> Option<Value> {
    let start = text
        .iter()
        .position(|&byte| !is_space(byte))
        .unwrap_or(text.len());
    let end = text
        .iter()
        .rposition(|&byte| !is_space(byte))
        .map_or(start, |last| last + 1);
    let trimmed = text.get(start..end).unwrap_or_default();
    let (negative, digits) = match trimmed.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, trimmed),
    };
    let significant = &digits[digits.iter().take_while(|&&digit| digit == b'0').count()..];
    if negative && significant == MIN_INTEGER_DIGITS {
        return Some(Value::Integer(i64::MIN));
    }
    lunaferra_syntax::numeral_value(digits).map(|number| match number {
        Numeral::Integer(integer) if negative => Value::Integer(integer.wrapping_neg()),
        Numeral::Integer(integer) => Value::Integer(integer),
        Numeral::Float(float) if negative => Value::Float(-float),
        Numeral::Float(float) => Value::Float(float),
    })
}

/// Returns the text `tostring` gives for a float.
fn float_text(float: f64) -> String {
    if float.is_nan() {
        return "nan".to_owned();
    }
    if float.is_infinite() {
        return if float > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let short = general(float, 15);
    let mut text = if short.parse::<f64>() == Ok(float) {
        short
    } else {
        general(float, 17)
    };
    if text
        .bytes()
        .all(|byte| byte == b'-' || byte.is_ascii_digit())
    {
        text.push_str(".0");
    }
    text
}

/// Returns a finite `float` as C's `%.<precision>g` writes it, for a `precision` of at least 1:
/// rounded to `precision` significant digits, ties to even, in fixed notation when its decimal
/// exponent is from -4 to `precision - 1` and in scientific notation otherwise, with the zeros at
/// the end of its fraction left out.
fn general(float: f64, precision: usize) -> String {
    // Rust writes the correctly rounded digits, ties to even, as glibc's `printf` does.
    let scientific = format!("{:.*e}", precision.saturating_sub(1), float);
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let (sign, mantissa) = mantissa
        .strip_prefix('-')
        .map_or(("", mantissa), |mantissa| ("-", mantissa));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if exponent < -4 || exponent >= i32::try_from(precision).unwrap_or(i32::MAX) {
        let (first, rest) = digits.split_at_checked(1).unwrap_or((digits.as_str(), ""));
        let rest = rest.trim_end_matches('0');
        let point = if rest.is_empty() { "" } else { "." };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        format!(
            "{sign}{first}{point}{rest}e{exponent_sign}{:02}",
            exponent.unsigned_abs()
        )
    } else {
        let (whole, fraction) = match usize::try_from(exponent) {
            Ok(exponent) => {
                let (whole, fraction) = digits
                    .split_at_checked(exponent + 1)
                    .unwrap_or((digits.as_str(), ""));
                (whole.to_owned(), fraction.to_owned())
            }
            Err(_) => {
                let zeros = usize::try_from(-exponent - 1).unwrap_or(0);
                ("0".to_owned(), "0".repeat(zeros) + &digits)
            }
        };
        let fraction = fraction.trim_end_matches('0');
        let point = if fraction.is_empty() { "" } else { "." };
        format!("{sign}{whole}{point}{fraction}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::Handle;

    const HANDLE: Handle = Handle {
        index: 0,
        generation: 0,
    };

    fn int(value: i64) -> Value {
        Value::Integer(value)
    }

    fn float(value: f64) -> Value {
        Value::Float(value)
    }

    fn arith(op: Arithmetic, a: Value, b: Value) -> Result<Value, Error> {
        arithmetic(op, a, b)
    }

    /// Describes a result, so that `0.0` and `-0.0` differ, and a NaN equals a NaN.
    fn shown(value: Result<Value, Error>) -> String {
        format!("{value:?}")
    }

    #[test]
    fn integer_arithmetic_wraps_around_on_overflow() {
        use Arithmetic::{Add, Multiply, Subtract};
        assert_eq!(arith(Add, int(i64::MAX), int(1)), Ok(int(i64::MIN)));
        assert_eq!(arith(Subtract, int(i64::MIN), int(1)), Ok(int(i64::MAX)));
        assert_eq!(arith(Multiply, int(i64::MAX), int(2)), Ok(int(-2)));
        assert_eq!(arith(Add, int(2), int(3)), Ok(int(5)));
    }

    #[test]
    fn an_integer_and_a_float_give_a_float() {
        use Arithmetic::{Add, Multiply, Subtract};
        assert_eq!(arith(Add, int(1), float(0.5)), Ok(float(1.5)));
        assert_eq!(arith(Subtract, float(0.5), int(1)), Ok(float(-0.5)));
        assert_eq!(arith(Multiply, float(2.0), float(2.5)), Ok(float(5.0)));
        // 2^53 + 1 becomes the nearest float, 2^53.
        assert_eq!(
            arith(Add, int((1 << 53) + 1), float(0.0)),
            Ok(float(9_007_199_254_740_992.0))
        );
    }

    #[test]
    fn division_always_gives_a_float() {
        use Arithmetic::Divide;
        assert_eq!(arith(Divide, int(6), int(3)), Ok(float(2.0)));
        assert_eq!(arith(Divide, int(1), int(2)), Ok(float(0.5)));
        assert_eq!(arith(Divide, float(-1.0), int(4)), Ok(float(-0.25)));
    }

    #[test]
    fn division_by_zero_raises_an_error_for_integers_and_floats() {
        use Arithmetic::{Divide, FloorDivide, Modulo};
        for (op, error) in [
            (Divide, Error::DivideByZero),
            (FloorDivide, Error::DivideByZero),
            (Modulo, Error::ModuloByZero),
        ] {
            for (a, b) in [
                (int(1), int(0)),
                (float(1.0), int(0)),
                (int(1), float(0.0)),
                (float(1.0), float(-0.0)),
                (float(0.0), float(0.0)),
            ] {
                assert_eq!(arith(op, a, b), Err(error.clone()), "{op:?} {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn floor_division_rounds_toward_minus_infinity() {
        use Arithmetic::FloorDivide;
        let cases = [
            (7, 2, 3),
            (-7, 2, -4),
            (7, -2, -4),
            (-7, -2, 3),
            (6, 3, 2),
            (-6, 3, -2),
        ];
        for (a, b, quotient) in cases {
            assert_eq!(arith(FloorDivide, int(a), int(b)), Ok(int(quotient)));
        }
        assert_eq!(
            arith(FloorDivide, int(i64::MIN), int(-1)),
            Ok(int(i64::MIN))
        );
        assert_eq!(arith(FloorDivide, int(5), int(-1)), Ok(int(-5)));
        assert_eq!(arith(FloorDivide, float(7.0), int(2)), Ok(float(3.0)));
        assert_eq!(arith(FloorDivide, float(-7.0), float(2.0)), Ok(float(-4.0)));
        assert_eq!(
            arith(FloorDivide, float(1.0), float(f64::INFINITY)),
            Ok(float(0.0))
        );
    }

    #[test]
    fn modulo_takes_the_sign_of_its_right_operand() {
        use Arithmetic::Modulo;
        let cases = [
            (7, 3, 1),
            (-7, 3, 2),
            (7, -3, -2),
            (-7, -3, -1),
            (6, 3, 0),
            (-6, -3, 0),
        ];
        for (a, b, remainder) in cases {
            assert_eq!(arith(Modulo, int(a), int(b)), Ok(int(remainder)));
        }
        assert_eq!(arith(Modulo, int(i64::MIN), int(-1)), Ok(int(0)));
        for (a, b, remainder) in [
            (7.0, 3.0, 1.0),
            (-7.0, 3.0, 2.0),
            (7.0, -3.0, -2.0),
            (-7.0, -3.0, -1.0),
            (5.5, 2.0, 1.5),
        ] {
            assert_eq!(arith(Modulo, float(a), float(b)), Ok(float(remainder)));
        }
        // A zero keeps the sign `fmod` gives it.
        assert_eq!(
            shown(arith(Modulo, float(-6.0), float(3.0))),
            "Ok(Float(-0.0))"
        );
        assert_eq!(
            shown(arith(Modulo, float(6.0), float(-3.0))),
            "Ok(Float(0.0))"
        );
        // An infinite divisor leaves a number on its side of zero, and moves one on the other.
        assert_eq!(
            arith(Modulo, float(5.0), float(f64::INFINITY)),
            Ok(float(5.0))
        );
        assert_eq!(
            arith(Modulo, float(-5.0), float(f64::INFINITY)),
            Ok(float(f64::INFINITY))
        );
    }

    #[test]
    fn a_power_of_two_integers_is_an_integer_unless_the_exponent_is_negative() {
        use Arithmetic::Power;
        assert_eq!(arith(Power, int(2), int(10)), Ok(int(1024)));
        assert_eq!(arith(Power, int(-3), int(3)), Ok(int(-27)));
        assert_eq!(arith(Power, int(7), int(0)), Ok(int(1)));
        assert_eq!(arith(Power, int(2), int(63)), Ok(int(i64::MIN)));
        assert_eq!(arith(Power, int(2), int(64)), Ok(int(0)));
        assert_eq!(
            arith(Power, int(3), int(41)),
            Ok(int(3_i64.wrapping_pow(41)))
        );
        assert_eq!(arith(Power, int(2), int(-1)), Ok(float(0.5)));
        assert_eq!(arith(Power, float(2.0), int(2)), Ok(float(4.0)));
        assert_eq!(arith(Power, int(4), float(0.5)), Ok(float(2.0)));
    }

    #[test]
    fn a_power_keeps_the_results_of_ieee_754() {
        use Arithmetic::Power;
        assert_eq!(arith(Power, int(0), int(-1)), Ok(float(f64::INFINITY)));
        assert_eq!(
            arith(Power, float(-0.0), int(-1)),
            Ok(float(f64::NEG_INFINITY))
        );
        assert_eq!(
            arith(Power, float(10.0), int(400)),
            Ok(float(f64::INFINITY))
        );
        assert_eq!(
            shown(arith(Power, float(-8.0), float(1.0 / 3.0))),
            "Ok(Float(NaN))"
        );
    }

    #[test]
    fn a_string_operand_names_the_event_and_both_types() {
        let string = Value::String(HANDLE);
        let cases = [
            (Arithmetic::Add, string, int(1), "add", "string", "number"),
            (
                Arithmetic::Subtract,
                int(1),
                string,
                "sub",
                "number",
                "string",
            ),
            (
                Arithmetic::Multiply,
                string,
                string,
                "mul",
                "string",
                "string",
            ),
            (
                Arithmetic::Modulo,
                string,
                Value::Nil,
                "mod",
                "string",
                "nil",
            ),
            (
                Arithmetic::Power,
                Value::Table(HANDLE),
                string,
                "pow",
                "table",
                "string",
            ),
            (
                Arithmetic::Divide,
                string,
                float(1.0),
                "div",
                "string",
                "number",
            ),
            (
                Arithmetic::FloorDivide,
                Value::Boolean(true),
                string,
                "idiv",
                "boolean",
                "string",
            ),
        ];
        for (op, a, b, event, left, right) in cases {
            assert_eq!(
                arith(op, a, b),
                Err(Error::StringArithmetic { event, left, right })
            );
        }
        assert_eq!(
            negate(string),
            Err(Error::StringArithmetic {
                event: "unm",
                left: "string",
                right: "string"
            })
        );
    }

    #[test]
    fn any_other_operand_names_the_first_that_isnt_a_number() {
        assert_eq!(
            arith(Arithmetic::Add, Value::Nil, int(1)),
            Err(Error::Arithmetic("nil"))
        );
        assert_eq!(
            arith(Arithmetic::Add, int(1), Value::Table(HANDLE)),
            Err(Error::Arithmetic("table"))
        );
        assert_eq!(
            arith(
                Arithmetic::Multiply,
                Value::Boolean(false),
                Value::Table(HANDLE)
            ),
            Err(Error::Arithmetic("boolean"))
        );
        assert_eq!(
            negate(Value::Function(HANDLE)),
            Err(Error::Arithmetic("function"))
        );
    }

    #[test]
    fn negation_wraps_and_flips_a_zero_s_sign() {
        assert_eq!(negate(int(i64::MIN)), Ok(int(i64::MIN)));
        assert_eq!(negate(int(5)), Ok(int(-5)));
        assert_eq!(shown(negate(float(0.0))), "Ok(Float(-0.0))");
    }

    #[test]
    fn unary_plus_returns_a_number_and_rejects_anything_else() {
        assert_eq!(plus(int(3)), Ok(int(3)));
        assert_eq!(plus(float(-0.5)), Ok(float(-0.5)));
        assert_eq!(
            plus(Value::String(HANDLE)),
            Err(Error::Arithmetic("string"))
        );
        assert_eq!(plus(Value::Nil), Err(Error::Arithmetic("nil")));
    }

    #[test]
    fn bitwise_operators_take_integers() {
        assert_eq!(bitwise(Bitwise::And, int(12), int(10)), Ok(int(8)));
        assert_eq!(bitwise(Bitwise::Or, int(12), int(10)), Ok(int(14)));
        assert_eq!(bitwise(Bitwise::Xor, int(12), int(10)), Ok(int(6)));
        assert_eq!(bit_not(int(0)), Ok(int(-1)));
    }

    #[test]
    fn shifts_past_63_give_zero_or_the_sign() {
        use Bitwise::{ShiftLeft, ShiftRight};
        assert_eq!(bitwise(ShiftLeft, int(1), int(62)), Ok(int(1 << 62)));
        assert_eq!(bitwise(ShiftLeft, int(1), int(63)), Ok(int(i64::MIN)));
        assert_eq!(bitwise(ShiftLeft, int(1), int(64)), Ok(int(0)));
        assert_eq!(bitwise(ShiftLeft, int(-1), int(i64::MAX)), Ok(int(0)));
        assert_eq!(bitwise(ShiftRight, int(-8), int(1)), Ok(int(-4)));
        assert_eq!(bitwise(ShiftRight, int(8), int(1)), Ok(int(4)));
        assert_eq!(bitwise(ShiftRight, int(i64::MIN), int(63)), Ok(int(-1)));
        assert_eq!(bitwise(ShiftRight, int(-8), int(64)), Ok(int(-1)));
        assert_eq!(bitwise(ShiftRight, int(8), int(1 << 40)), Ok(int(0)));
    }

    #[test]
    fn a_negative_shift_count_raises_an_error() {
        for op in [Bitwise::ShiftLeft, Bitwise::ShiftRight] {
            assert_eq!(bitwise(op, int(1), int(-1)), Err(Error::NegativeShift));
            assert_eq!(
                bitwise(op, int(1), int(i64::MIN)),
                Err(Error::NegativeShift)
            );
        }
    }

    #[test]
    fn a_float_operand_raises_an_error_even_with_an_integer_value() {
        let or = |a, b| bitwise(Bitwise::Or, a, b);
        assert_eq!(or(float(3.0), int(1)), Err(Error::BitwiseOnFloat));
        assert_eq!(or(int(1), float(-0.0)), Err(Error::BitwiseOnFloat));
        assert_eq!(bit_not(float(2.0)), Err(Error::BitwiseOnFloat));
        assert_eq!(or(float(3.5), int(1)), Err(Error::NoIntegerRepresentation));
        assert_eq!(
            or(float(3.0), float(0.5)),
            Err(Error::NoIntegerRepresentation)
        );
        assert_eq!(
            or(int(1), float(f64::NAN)),
            Err(Error::NoIntegerRepresentation)
        );
        assert_eq!(
            or(float(TWO_63), int(1)),
            Err(Error::NoIntegerRepresentation)
        );
        assert_eq!(
            bit_not(float(f64::INFINITY)),
            Err(Error::NoIntegerRepresentation)
        );
    }

    #[test]
    fn a_bitwise_operand_that_isnt_a_number_is_named() {
        assert_eq!(
            bitwise(Bitwise::And, Value::Table(HANDLE), int(1)),
            Err(Error::Bitwise("table"))
        );
        assert_eq!(
            bitwise(Bitwise::And, float(1.5), Value::String(HANDLE)),
            Err(Error::Bitwise("string"))
        );
        assert_eq!(bit_not(Value::Nil), Err(Error::Bitwise("nil")));
    }

    #[test]
    fn numbers_compare_exactly_across_integers_and_floats() {
        let big = (1_i64 << 53) + 1;
        // 2^53 + 1 isn't a float: the nearest, 2^53, is less than it.
        assert_eq!(
            less_than(float(9_007_199_254_740_992.0), int(big)),
            Some(true)
        );
        assert_eq!(
            less_than(int(big), float(9_007_199_254_740_992.0)),
            Some(false)
        );
        assert_eq!(equal(int(big), float(9_007_199_254_740_992.0)), Some(false));
        assert_eq!(equal(int(3), float(3.0)), Some(true));
        assert_eq!(less_equal(int(3), float(3.0)), Some(true));
        assert_eq!(less_than(int(3), float(3.5)), Some(true));
        assert_eq!(less_than(int(4), float(3.5)), Some(false));
        assert_eq!(less_than(float(-3.5), int(-3)), Some(true));
        assert_eq!(less_equal(int(-3), float(-3.5)), Some(false));
        assert_eq!(less_than(int(i64::MAX), float(TWO_63)), Some(true));
        assert_eq!(less_than(float(-TWO_63), int(i64::MIN)), Some(false));
        assert_eq!(less_equal(float(-TWO_63), int(i64::MIN)), Some(true));
        assert_eq!(
            less_than(float(f64::NEG_INFINITY), int(i64::MIN)),
            Some(true)
        );
        assert_eq!(less_than(int(1), int(2)), Some(true));
        assert_eq!(equal(float(0.0), float(-0.0)), Some(true));
    }

    #[test]
    fn a_nan_is_neither_less_nor_equal_nor_greater() {
        let nan = float(f64::NAN);
        for other in [nan, float(1.0), int(1)] {
            assert_eq!(less_than(nan, other), Some(false));
            assert_eq!(less_than(other, nan), Some(false));
            assert_eq!(less_equal(nan, other), Some(false));
            assert_eq!(less_equal(other, nan), Some(false));
            assert_eq!(equal(nan, other), Some(false));
        }
    }

    #[test]
    fn a_value_that_isnt_a_number_doesn_t_compare_as_one() {
        assert_eq!(less_than(Value::Nil, int(1)), None);
        assert_eq!(less_equal(int(1), Value::String(HANDLE)), None);
        assert_eq!(equal(Value::Boolean(true), int(1)), None);
    }

    #[test]
    fn integers_print_in_decimal() {
        assert_eq!(text(int(0)), Some("0".to_owned()));
        assert_eq!(text(int(i64::MIN)), Some("-9223372036854775808".to_owned()));
        assert_eq!(text(Value::Nil), None);
    }

    /// The text PUC-Rio Lua 5.5.1's `tostring` gave for each float, on x86-64 Linux, on
    /// 2026-12-01.
    const PUC_RIO: [(f64, &str); 26] = [
        (0.0, "0.0"),
        (-0.0, "-0.0"),
        (1.0, "1.0"),
        (100.0, "100.0"),
        (0.1, "0.1"),
        (1.0 / 3.0, "0.33333333333333331"),
        (1e15, "1e+15"),
        (1e16, "1e+16"),
        (123_456_789_012.0, "123456789012.0"),
        (9_007_199_254_740_992.0, "9007199254740992.0"),
        (TWO_63, "9.2233720368547758e+18"),
        (-TWO_63, "-9.2233720368547758e+18"),
        (1e100, "1e+100"),
        (-1e100, "-1e+100"),
        (1e-5, "1e-05"),
        (1.23e-308, "1.23e-308"),
        (5e-324, "4.94065645841247e-324"),
        (f64::MAX, "1.7976931348623157e+308"),
        (1_125_899_906_842_624.0 + 0.25, "1125899906842624.2"),
        (1_125_899_906_842_624.0 + 0.75, "1125899906842624.8"),
        (0.000_1, "0.0001"),
        (0.000_123_456, "0.000123456"),
        (123_456_789_012_345.6, "123456789012345.59"),
        (2.5, "2.5"),
        (-1.5e-7, "-1.5e-07"),
        (1e21, "1e+21"),
    ];

    #[test]
    fn floats_print_as_puc_rio_prints_them() {
        for (float, expected) in PUC_RIO {
            assert_eq!(
                text(Value::Float(float)).as_deref(),
                Some(expected),
                "{float:e}"
            );
        }
    }

    #[test]
    fn every_nan_prints_as_nan_and_the_infinities_as_inf() {
        let negative_nan = f64::from_bits(f64::NAN.to_bits() | (1 << 63));
        assert_eq!(text(float(f64::NAN)).as_deref(), Some("nan"));
        assert_eq!(text(float(negative_nan)).as_deref(), Some("nan"));
        assert_eq!(text(float(f64::INFINITY)).as_deref(), Some("inf"));
        assert_eq!(text(float(f64::NEG_INFINITY)).as_deref(), Some("-inf"));
    }

    #[test]
    fn general_writes_c_s_g_conversion() {
        assert_eq!(general(0.125, 2), "0.12");
        assert_eq!(general(0.25, 1), "0.2");
        assert_eq!(general(123_456.0, 3), "1.23e+05");
        assert_eq!(general(99_999.0, 5), "99999");
        assert_eq!(general(999_999.0, 5), "1e+06");
        assert_eq!(general(1.5, 1), "2");
        assert_eq!(general(0.000_099_99, 3), "0.0001");
        assert_eq!(general(1e-300, 15), "1e-300");
    }

    #[test]
    fn text_reads_as_a_number_as_tonumber_reads_it() {
        let cases: [(&[u8], Option<Value>); 28] = [
            (b"10", Some(Value::Integer(10))),
            (b" \t\n\x0b\x0c\r10 \r\n", Some(Value::Integer(10))),
            (b"-10", Some(Value::Integer(-10))),
            (b"+10", Some(Value::Integer(10))),
            (b"0x10", Some(Value::Integer(16))),
            (b"-0X1f", Some(Value::Integer(-31))),
            (b"0xffffffffffffffff", Some(Value::Integer(-1))),
            (b"1e1", Some(Value::Float(10.0))),
            (b"-1.5", Some(Value::Float(-1.5))),
            (b".5", Some(Value::Float(0.5))),
            (b"0x1p4", Some(Value::Float(16.0))),
            (b"-0x1p4", Some(Value::Float(-16.0))),
            (b"9223372036854775807", Some(Value::Integer(i64::MAX))),
            (
                b"9223372036854775808",
                Some(Value::Float(9.223_372_036_854_776e18)),
            ),
            (b"-9223372036854775808", Some(Value::Integer(i64::MIN))),
            (b"-009223372036854775808", Some(Value::Integer(i64::MIN))),
            (
                b"-9223372036854775809",
                Some(Value::Float(-9.223_372_036_854_776e18)),
            ),
            (b"", None),
            (b"   ", None),
            (b"-", None),
            (b"1 2", None),
            (b"inf", None),
            (b"nan", None),
            (b"- 1", None),
            (b"--1", None),
            (b"1\0", None),
            (b"0x", None),
            (b"1e", None),
        ];
        for (text, number) in cases {
            assert_eq!(from_text(text), number, "{}", String::from_utf8_lossy(text));
        }
    }

    #[test]
    fn every_float_reads_back_from_its_text() {
        // Floats spread over every exponent, from a fixed start.
        let mut bits: u64 = 0x0123_4567_89ab_cdef;
        for _ in 0..20_000 {
            bits = bits
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let float = f64::from_bits(bits);
            if float.is_finite() {
                let text = text(Value::Float(float)).unwrap();
                assert_eq!(text.parse::<f64>().map(f64::to_bits), Ok(bits), "{text}");
            }
        }
    }
}
