//! Property tests over generated inputs: each function is pure, giving the same bits for the same
//! input every time without panicking (invariant 3 of the math spec), and keeps the symmetries
//! that the exact functions have.

use lunaferra_math::{
    acos, asin, atan, atan2, cos, exp, log, log_base, log2, log10, pow, sin, tan,
};
use lunaferra_testkit::{Config, Source};

/// A function of one input.
type Unary = fn(f64) -> f64;

/// A function of two inputs.
type Binary = fn(f64, f64) -> f64;

/// The functions of one input, by name.
const UNARY: [(&str, Unary); 10] = [
    ("sin", sin),
    ("cos", cos),
    ("tan", tan),
    ("asin", asin),
    ("acos", acos),
    ("atan", atan),
    ("exp", exp),
    ("log", log),
    ("log2", log2),
    ("log10", log10),
];

/// The functions of two inputs, by name.
const BINARY: [(&str, Binary); 3] = [("atan2", atan2), ("log_base", log_base), ("pow", pow)];

/// A float from any of its bit patterns, often a special or an edge one, so that zeros,
/// subnormal numbers, the largest floats, infinities, and NaNs with any payload all come up.
fn float(source: &mut Source) -> f64 {
    const EDGES: [u64; 12] = [
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x000f_ffff_ffff_ffff,
        0x0010_0000_0000_0000,
        0x3fe0_0000_0000_0000,
        0x3ff0_0000_0000_0000,
        0x3ff0_0000_0000_0001,
        0x3fef_ffff_ffff_ffff,
        0x7fef_ffff_ffff_ffff,
        0x7ff0_0000_0000_0000,
        0x7ff8_0000_0000_0000,
        0x7ff0_0000_0000_0001,
    ];
    let sign = source.below(2) << 63;
    let magnitude = match source.below(4) {
        0 => EDGES[usize::try_from(source.below(12)).expect("below 12")],
        // Inputs from 2^-64 to 2^64, where most results are neither tiny nor huge.
        1 => (0x3bf0_0000_0000_0000 + source.below(0x0800_0000_0000_0000)) & 0x7fff_ffff_ffff_ffff,
        _ => source.below(1 << 63),
    };
    f64::from_bits(sign | magnitude)
}

#[test]
fn each_function_of_one_input_gives_the_same_bits_every_time() {
    Config::default().assert(float, |&x| {
        UNARY.iter().all(|(_, f)| f(x).to_bits() == f(x).to_bits())
    });
}

#[test]
fn each_function_of_two_inputs_gives_the_same_bits_every_time() {
    Config::default().assert(
        |source| (float(source), float(source)),
        |&(a, b)| {
            BINARY
                .iter()
                .all(|(_, f)| f(a, b).to_bits() == f(a, b).to_bits())
        },
    );
}

#[test]
fn every_nan_result_is_the_one_quiet_nan() {
    Config::default().assert(
        |source| (float(source), float(source)),
        |&(a, b)| {
            let unary = UNARY.iter().map(|(_, f)| f(a));
            let binary = BINARY.iter().map(|(_, f)| f(a, b));
            unary
                .chain(binary)
                .filter(|r| r.is_nan())
                .all(|r| r.to_bits() == 0x7ff8_0000_0000_0000)
        },
    );
}

#[test]
fn the_odd_functions_flip_sign_with_their_input() {
    Config::default().assert(float, |&x| {
        [sin, tan, asin, atan]
            .iter()
            .all(|f| f(-x).to_bits() == (-f(x)).to_bits() || f(x).is_nan())
    });
}

#[test]
fn cos_is_even() {
    Config::default().assert(float, |&x| cos(-x).to_bits() == cos(x).to_bits());
}

#[test]
fn sines_and_cosines_lie_from_minus_one_to_one() {
    Config::default().assert(float, |&x| {
        [sin(x), cos(x)]
            .iter()
            .all(|r| r.is_nan() || (-1.0..=1.0).contains(r))
    });
}

#[test]
fn exp_and_log_are_monotonic() {
    Config::default().assert(
        |source| (float(source), float(source)),
        |&(a, b)| {
            let (low, high) = if a <= b { (a, b) } else { (b, a) };
            a.is_nan()
                || b.is_nan()
                || (exp(low) <= exp(high) && (low < 0.0 || log(low) <= log(high)))
        },
    );
}

#[test]
fn atan2_lies_from_minus_pi_to_pi() {
    Config::default().assert(
        |source| (float(source), float(source)),
        |&(y, x)| {
            let angle = atan2(y, x);
            angle.is_nan() || (-std::f64::consts::PI..=std::f64::consts::PI).contains(&angle)
        },
    );
}

#[test]
fn integer_powers_of_two_are_exact() {
    Config::default().assert(
        |source| i32::try_from(source.below(2098)).expect("below 2098") - 1074,
        |&n| {
            let expected = two_to(n);
            pow(2.0, f64::from(n)) == expected && log2(expected) == f64::from(n)
        },
    );
}

/// 2^`n`, for `n` from -1074 to 1023, built from its bits.
fn two_to(n: i32) -> f64 {
    if n >= -1022 {
        f64::from_bits(u64::from((n + 1023).cast_unsigned()) << 52)
    } else {
        f64::from_bits(1 << (n + 1074))
    }
}
