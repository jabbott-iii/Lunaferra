//! `lunaferra-math` computes the floating-point functions that IEEE 754, the floating-point
//! standard, doesn't define exactly, such as sine, the exponential, the logarithm, and float
//! powers, so that each gives the same bits on every target.
//!
//! Rust's `f64::sin` and its kin call each platform's math library, and those libraries can
//! differ in a result's last bit. This crate uses only the operations IEEE 754 defines exactly
//! (addition, subtraction, multiplication, division, and square root), never fused
//! multiply-add, and integer operations, so a script that prints `math.sin(1)` with every digit
//! prints the same digits on Linux, Windows, macOS, Android, iOS, and the web. Lunaferra's
//! compiler folds constants with it, and its VM, JIT, and `math` library will call it, so a value
//! never depends on which of them computed it. It depends on nothing but the standard library.
//! The [math spec] describes the design and how it is tested.
//!
//! # The parts
//!
//! - Trigonometry, in radians: [`sin`], [`cos`], and [`tan`], and their inverses [`asin`],
//!   [`acos`], [`atan`], and [`atan2`].
//! - Exponentials and logarithms: [`exp`], and [`log`], [`log2`], [`log10`], and [`log_base`] for
//!   any base.
//! - Powers: [`pow`], for Lunaferra's `**` when either operand is a float.
//!
//! # Example
//!
//! ```
//! use lunaferra_math::{atan2, cos, exp, log, pow, sin};
//!
//! // Large arguments are reduced exactly, so they are as accurate as small ones.
//! assert_eq!(sin(1e300), -0.8178819121159085);
//! assert_eq!(cos(1e22), 0.523214785395139);
//!
//! // Special values follow Annex F of the C standard.
//! assert_eq!(exp(f64::NEG_INFINITY), 0.0);
//! assert_eq!(log(0.0), f64::NEG_INFINITY);
//! assert_eq!(pow(f64::NAN, 0.0), 1.0);
//! assert_eq!(atan2(0.0, -0.0), std::f64::consts::PI);
//! ```
//!
//! # Accuracy and special values
//!
//! Each result is within one unit in the last place (ulp) of the exact value: the distance
//! between the result and the true value is less than the gap between two adjacent floats there.
//! A result is not always the float nearest the true value, so it can differ in its last bit from
//! a correctly rounded library, or from the C library that PUC-Rio Lua uses.
//!
//! Special values, such as zeros of either sign, infinities, and results that overflow, follow
//! Annex F of the C standard, as each function's documentation lists. Every NaN result is the
//! quiet NaN with bits `0x7ff8_0000_0000_0000`, whatever NaN came in, because processors give a
//! NaN made by arithmetic different signs. No function panics, and each is pure: the same input
//! gives the same bits every time.
//!
//! [math spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/math.md

mod dd;
mod exp;
mod float;
mod inverse;
mod log;
mod pi;
mod pow;
mod reduce;
mod trig;

pub use exp::exp;
pub use inverse::{acos, asin, atan, atan2};
pub use log::{log, log_base, log2, log10};
pub use pow::pow;
pub use trig::{cos, sin, tan};
