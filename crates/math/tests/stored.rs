//! Checks every function against the stored file, `stored.txt`: each stored input gives the
//! stored bits (invariant 1 of the math spec), and each stored result is within one unit in the
//! last place of the exact value the file records (invariant 2).
//!
//! The file is compiled into the test, so the test runs the same way on a device or in a
//! simulator that can't read the repository's files.

use std::cmp::Ordering;

/// The stored file: a function, its inputs, the exact result, and the bits of the result.
const STORED: &str = include_str!("stored.txt");

/// The functions, in the order the file lists them, with how many inputs each takes.
const FUNCTIONS: [(&str, usize); 13] = [
    ("sin", 1),
    ("cos", 1),
    ("tan", 1),
    ("asin", 1),
    ("acos", 1),
    ("atan", 1),
    ("atan2", 2),
    ("exp", 1),
    ("log", 1),
    ("log2", 1),
    ("log10", 1),
    ("log_base", 2),
    ("pow", 2),
];

/// One line of the stored file.
struct Case<'a> {
    /// The line's number in the file, from 1.
    line: usize,
    /// The function's name.
    function: &'a str,
    /// Its one or two inputs.
    inputs: Vec<f64>,
    /// The exact result, as the file writes it.
    exact: &'a str,
    /// The bits of Lunaferra's result.
    bits: u64,
}

impl Case<'_> {
    /// The case as the line reads, for failure messages.
    fn describe(&self) -> String {
        format!("line {}: {}{:?}", self.line, self.function, self.inputs)
    }
}

/// Every case in the file, skipping comments and blank lines.
fn cases() -> Vec<Case<'static>> {
    STORED
        .lines()
        .enumerate()
        .filter(|(_, text)| !text.is_empty() && !text.starts_with('#'))
        .map(|(index, text)| {
            let line = index + 1;
            let fields: Vec<&str> = text.split(' ').collect();
            let function = fields[0];
            let arity = FUNCTIONS
                .iter()
                .find(|(name, _)| *name == function)
                .map(|(_, arity)| *arity)
                .unwrap_or_else(|| panic!("line {line}: unknown function {function}"));
            assert_eq!(
                fields.len(),
                arity + 3,
                "line {line}: wrong number of fields"
            );
            let inputs = fields[1..=arity]
                .iter()
                .map(|field| {
                    field
                        .parse::<f64>()
                        .unwrap_or_else(|_| panic!("line {line}: bad input {field}"))
                })
                .collect();
            let bits = u64::from_str_radix(fields[arity + 2], 16)
                .unwrap_or_else(|_| panic!("line {line}: bad result bits"));
            Case {
                line,
                function,
                inputs,
                exact: fields[arity + 1],
                bits,
            }
        })
        .collect()
}

/// Calls the function a case names on its inputs.
fn call(function: &str, inputs: &[f64]) -> f64 {
    match (function, inputs) {
        ("sin", [x]) => lunaferra_math::sin(*x),
        ("cos", [x]) => lunaferra_math::cos(*x),
        ("tan", [x]) => lunaferra_math::tan(*x),
        ("asin", [x]) => lunaferra_math::asin(*x),
        ("acos", [x]) => lunaferra_math::acos(*x),
        ("atan", [x]) => lunaferra_math::atan(*x),
        ("atan2", [y, x]) => lunaferra_math::atan2(*y, *x),
        ("exp", [x]) => lunaferra_math::exp(*x),
        ("log", [x]) => lunaferra_math::log(*x),
        ("log2", [x]) => lunaferra_math::log2(*x),
        ("log10", [x]) => lunaferra_math::log10(*x),
        ("log_base", [x, base]) => lunaferra_math::log_base(*x, *base),
        ("pow", [x, y]) => lunaferra_math::pow(*x, *y),
        _ => panic!("no function {function} of {} inputs", inputs.len()),
    }
}

#[test]
fn every_function_gives_the_stored_bits() {
    let failures: Vec<String> = cases()
        .iter()
        .filter_map(|case| {
            let bits = call(case.function, &case.inputs).to_bits();
            (bits != case.bits).then(|| {
                format!(
                    "{}: gave {bits:016x}, stored {:016x}",
                    case.describe(),
                    case.bits
                )
            })
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_stored_result_is_within_one_ulp_of_the_exact_value() {
    let failures: Vec<String> = cases()
        .iter()
        .filter(|case| !within_one_ulp(f64::from_bits(case.bits), case.exact))
        .map(|case| format!("{}: {:016x} for {}", case.describe(), case.bits, case.exact))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A test of whether an input is of one kind.
type Kind = fn(f64) -> bool;

#[test]
fn the_file_covers_every_function_and_kind_of_input() {
    let cases = cases();
    let kinds: [(&str, Kind); 7] = [
        ("a zero", |x| x == 0.0),
        ("a subnormal number", |x| {
            x != 0.0 && x.abs() < f64::MIN_POSITIVE
        }),
        ("the largest float", |x| x.abs() == f64::MAX),
        ("inf", |x| x == f64::INFINITY),
        ("-inf", |x| x == f64::NEG_INFINITY),
        ("nan", f64::is_nan),
        ("1", |x| x == 1.0),
    ];
    for (function, _) in FUNCTIONS {
        for (kind, is_kind) in kinds {
            assert!(
                cases.iter().any(
                    |case| case.function == function && case.inputs.iter().any(|x| is_kind(*x))
                ),
                "no input to {function} is {kind}"
            );
        }
    }
}

#[test]
fn the_ulp_check_rejects_a_result_two_floats_away() {
    // 1/3 to 40 digits lies between 0x3fd5555555555555 and the float after it.
    let third = "3.333333333333333333333333333333333333333e-1";
    assert!(within_one_ulp(f64::from_bits(0x3fd5_5555_5555_5555), third));
    assert!(within_one_ulp(f64::from_bits(0x3fd5_5555_5555_5556), third));
    assert!(!within_one_ulp(
        f64::from_bits(0x3fd5_5555_5555_5554),
        third
    ));
    assert!(!within_one_ulp(
        f64::from_bits(0x3fd5_5555_5555_5557),
        third
    ));
    assert!(!within_one_ulp(
        -f64::from_bits(0x3fd5_5555_5555_5555),
        third
    ));
    // An exact value that is a float allows only that float.
    assert!(within_one_ulp(
        0.5,
        "5.000000000000000000000000000000000000000e-1"
    ));
    assert!(!within_one_ulp(
        0.5f64.next_up(),
        "5.000000000000000000000000000000000000000e-1"
    ));
    // Past the largest float: the largest float or `inf` below 2^1024, and only `inf` above it.
    let past_max = "1.797693134862315800000000000000000000000e+308";
    assert!(within_one_ulp(f64::MAX, past_max));
    assert!(within_one_ulp(f64::INFINITY, past_max));
    assert!(!within_one_ulp(
        f64::INFINITY,
        "1.797693134862315708145274237317043567980e+308"
    ));
    assert!(!within_one_ulp(
        f64::MAX,
        "1.797693134862315907729305190789024733618e+308"
    ));
    // Below the smallest subnormal number: 0 or the smallest subnormal number, with the sign.
    assert!(within_one_ulp(
        -0.0,
        "-1.000000000000000000000000000000000000000e-330"
    ));
    assert!(within_one_ulp(
        -f64::from_bits(1),
        "-1.000000000000000000000000000000000000000e-330"
    ));
    assert!(!within_one_ulp(
        0.0,
        "-1.000000000000000000000000000000000000000e-330"
    ));
    // Special values match exactly, zeros with their sign.
    assert!(within_one_ulp(-0.0, "-0"));
    assert!(!within_one_ulp(0.0, "-0"));
    assert!(!within_one_ulp(f64::MIN_POSITIVE, "0"));
    assert!(within_one_ulp(f64::NAN, "nan"));
    assert!(!within_one_ulp(f64::INFINITY, "-inf"));
}

/// Whether `result` is one of the two floats on either side of `exact`, or `exact` itself when
/// it is a float, as the stored file writes `exact`. Past the largest float, `inf` stands for
/// the float after it.
fn within_one_ulp(result: f64, exact: &str) -> bool {
    match exact {
        "nan" => return result.is_nan(),
        "inf" => return result == f64::INFINITY,
        "-inf" => return result == f64::NEG_INFINITY,
        "0" => return result.to_bits() == 0.0f64.to_bits(),
        "-0" => return result.to_bits() == (-0.0f64).to_bits(),
        _ => {}
    }
    let decimal = Decimal::parse(exact);
    if result.is_sign_negative() != decimal.negative || result.is_nan() {
        return false;
    }
    let magnitude = result.abs();
    if decimal.exponent > 400 {
        return magnitude == f64::INFINITY;
    }
    if decimal.exponent < -400 {
        return magnitude == 0.0 || magnitude == f64::from_bits(1);
    }
    let nearest = exact
        .trim_start_matches('-')
        .parse::<f64>()
        .expect("the file's exact values parse as floats");
    if nearest == f64::INFINITY {
        // Beyond the largest float by at least half a unit in the last place.
        return magnitude == f64::INFINITY
            || (magnitude == f64::MAX && decimal.compare(1, 1024) == Ordering::Less);
    }
    let (significand, exponent) = parts(nearest);
    match decimal.compare(significand, exponent) {
        Ordering::Equal => magnitude == nearest,
        Ordering::Greater => magnitude == nearest || magnitude == nearest.next_up(),
        Ordering::Less => magnitude == nearest || magnitude == nearest.next_down(),
    }
}

/// A finite, nonzero float `x` as `significand * 2^exponent`, ignoring its sign.
fn parts(x: f64) -> (u64, i32) {
    let bits = x.abs().to_bits();
    let biased = i32::try_from(bits >> 52).expect("the exponent field has 11 bits");
    let fraction = bits & ((1 << 52) - 1);
    if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | 1 << 52, biased - 1075)
    }
}

/// An exact value from the file: `±digits * 10^(exponent - digits after the first)`.
struct Decimal {
    negative: bool,
    digits: Vec<u32>,
    /// The power of 10 of the first digit.
    exponent: i64,
}

impl Decimal {
    /// Reads `d.ddd…e±n`. An exponent too long for an `i64` saturates, since such a value is
    /// far beyond the range of a float either way.
    fn parse(text: &str) -> Self {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (mantissa, exponent) = text
            .split_once('e')
            .expect("an exact value has an exponent");
        let digits = mantissa
            .chars()
            .filter(|c| *c != '.')
            .map(|c| c.to_digit(10).expect("the mantissa holds digits"))
            .collect();
        let exponent = exponent
            .parse::<i64>()
            .unwrap_or(if exponent.starts_with('-') {
                i64::MIN
            } else {
                i64::MAX
            });
        Self {
            negative,
            digits,
            exponent,
        }
    }

    /// Compares the magnitude with `significand * 2^exponent`, exactly.
    fn compare(&self, significand: u64, exponent: i32) -> Ordering {
        let mut left = Natural::from(0);
        for digit in &self.digits {
            left.mul_add(10, *digit);
        }
        let mut right = Natural::from(significand);
        let shift = i32::try_from(self.digits.len()).expect("40 digits") - 1;
        let ten_power = i32::try_from(self.exponent).expect("checked against 400") - shift;
        for _ in 0..ten_power.max(0) {
            left.mul_add(10, 0);
        }
        for _ in 0..(-ten_power).max(0) {
            right.mul_add(10, 0);
        }
        for _ in 0..exponent.max(0) {
            right.mul_add(2, 0);
        }
        for _ in 0..(-exponent).max(0) {
            left.mul_add(2, 0);
        }
        left.compare(&right)
    }
}

/// A natural number of any size, in 32-bit limbs, least significant first: just enough to
/// compare a decimal with a float exactly.
struct Natural(Vec<u32>);

impl Natural {
    fn from(value: u64) -> Self {
        let mut natural = Self(Vec::new());
        natural
            .0
            .push(u32::try_from(value & 0xffff_ffff).expect("masked to 32 bits"));
        natural
            .0
            .push(u32::try_from(value >> 32).expect("shifted to 32 bits"));
        natural
    }

    /// `self = self * factor + addend`.
    fn mul_add(&mut self, factor: u32, addend: u32) {
        let mut carry = u64::from(addend);
        for limb in &mut self.0 {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = u32::try_from(product & 0xffff_ffff).expect("masked to 32 bits");
            carry = product >> 32;
        }
        if carry != 0 {
            self.0
                .push(u32::try_from(carry).expect("a carry fits in 32 bits"));
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let length = self.0.len().max(other.0.len());
        let limb = |n: &Self, i: usize| n.0.get(i).copied().unwrap_or(0);
        (0..length)
            .rev()
            .map(|i| limb(self, i).cmp(&limb(other, i)))
            .find(|order| *order != Ordering::Equal)
            .unwrap_or(Ordering::Equal)
    }
}
