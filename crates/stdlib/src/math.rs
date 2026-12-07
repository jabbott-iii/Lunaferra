//! The math library, §6.7 of the Lua 5.5 manual: `math.abs` through `math.ult`, the fields `pi`,
//! `huge`, `maxinteger`, and `mininteger`, and `random` and `randomseed`, as the
//! [standard library spec] describes them. Each is a port of PUC-Rio Lua 5.5.1's `lmathlib.c`, and
//! returns what PUC-Rio's returns and raises the errors it raises, except that no argument converts
//! between strings and numbers (ADR-0023), no float stands in for an integer (ADR-0024), and
//! `math.random`'s ranges start at 0 and stop before their end.
//!
//! Each function that IEEE 754 doesn't define exactly, such as `sin`, `exp`, and `log`, comes from
//! `lunaferra-math`, so it gives the same bits on every target (ADR-0027). The others, such as
//! `sqrt`, `floor`, `fmod`, `frexp`, and `ldexp`, are exact operations that this module computes
//! with the float operations IEEE 754 defines exactly.
//!
//! `math.random` is PUC-Rio's xoshiro256** generator, seeded as PUC-Rio seeds it, so
//! `math.randomseed(42)` gives PUC-Rio's sequence. Its first seed, and the one `math.randomseed()`
//! takes without an argument, come from [`Heap::make_seed`], a keyed hash of the state's seed
//! (ADR-0064). `math.min` and `math.max` count a work unit for each argument after the first, each
//! of which they compare; the other functions do a fixed amount of work and count none.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use lunaferra_vm::{Arenas, Error, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{
    argument, argument_error, check_integer, check_number, has_integer_value, opt_integer,
    opt_number, raise, value,
};
use crate::base::{open_library, push_copy, set};
use crate::string::push_bytes;

/// The math functions, by name, in the order of PUC-Rio Lua 5.5.1's `mathlib`.
const FUNCTIONS: [(&[u8], NativeFunction); 23] = [
    (b"abs", abs),
    (b"acos", acos),
    (b"asin", asin),
    (b"atan", atan),
    (b"ceil", ceil),
    (b"cos", cos),
    (b"deg", deg),
    (b"exp", exp),
    (b"tointeger", tointeger),
    (b"floor", floor),
    (b"fmod", fmod),
    (b"frexp", frexp),
    (b"ult", ult),
    (b"ldexp", ldexp),
    (b"log", log),
    (b"max", max),
    (b"min", min),
    (b"modf", modf),
    (b"rad", rad),
    (b"sin", sin),
    (b"sqrt", sqrt),
    (b"tan", tan),
    (b"type", math_type),
];

/// The fields that `mathlib` holds places for and `luaopen_math` sets: `random`, `randomseed`,
/// `pi`, `huge`, `maxinteger`, and `mininteger`.
const OTHER_FIELDS: usize = 6;

/// The degrees in a radian, as PUC-Rio's `math_deg` computes it: 180 divided by the float nearest
/// π, rounded once.
const DEGREES_PER_RADIAN: f64 = 180.0 / PI;

/// The radians in a degree, as PUC-Rio's `math_rad` computes it.
const RADIANS_PER_DEGREE: f64 = PI / 180.0;

/// 2^-53, which makes a float from 0 up to 1 of 53 random bits, as PUC-Rio's `I2d` does.
const TWO_TO_MINUS_53: f64 = 1.0 / 9_007_199_254_740_992.0;

/// 2^64, which makes a subnormal number normal before `frexp` reads its exponent.
const TWO_TO_64: f64 = 18_446_744_073_709_551_616.0;

/// 2^1023, the largest power of two that is a float.
const TWO_TO_1023: f64 = f64::from_bits(0x7fe0_0000_0000_0000);

/// 2^-969, which is 2^-1022 times 2^53: the factor by which `ldexp` scales a result toward the
/// subnormal numbers, so that the last step still has at least 53 bits to drop and rounds once.
const TWO_TO_MINUS_969: f64 = f64::from_bits(0x0360_0000_0000_0000);

/// Puts the math library in `vm`: the table `math`, with each math function, `pi`, `huge`,
/// `maxinteger`, `mininteger`, `random`, and `randomseed`, in the table of globals and in the
/// registry's `_LOADED`, as PUC-Rio's `luaopen_math` leaves them. It seeds `math.random`'s
/// generator with a seed from [`Heap::make_seed`], as PUC-Rio seeds it with `luaL_makeseed`.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_math};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_math(&mut vm)?;
/// let source = b"math.randomseed(42) return math.floor(2.5), math.random(1, 101)";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// // PUC-Rio's `math.random(1, 100)` gives 50 after `math.randomseed(42)`.
/// assert_eq!(vm.call(chunk, &[])?, [Value::Integer(2), Value::Integer(50)]);
/// # Ok(())
/// # }
/// ```
pub fn open_math(vm: &mut Vm) -> Result<(), Error> {
    let fields = FUNCTIONS.len() + OTHER_FIELDS;
    open_library(vm, b"math", &FUNCTIONS, fields, |heap, library| {
        set(heap, library, b"pi", Value::Float(PI))
            .and_then(|()| set(heap, library, b"huge", Value::Float(f64::INFINITY)))
            .and_then(|()| set(heap, library, b"maxinteger", Value::Integer(i64::MAX)))
            .and_then(|()| set(heap, library, b"mininteger", Value::Integer(i64::MIN)))
            .and_then(|()| open_random(heap, library))
    })
}

/// Sets `random` and `randomseed` in `library`: two native functions that share one generator,
/// seeded from [`Heap::make_seed`], as PUC-Rio's `setrandfunc` gives them one userdata.
fn open_random(heap: &mut Heap, library: Value) -> Result<(), Error> {
    let generator = Rc::new(Cell::new(Generator::seeded(heap.make_seed(), 0)));
    let drawn = Rc::clone(&generator);
    let random = heap.create_native_closure(move |call: &mut NativeCall<'_>| random(call, &drawn));
    random
        .and_then(|native| {
            let set = set(heap, library, b"random", native);
            heap.release(native).and(set)
        })
        .and_then(|()| {
            heap.create_native_closure(move |call: &mut NativeCall<'_>| {
                randomseed(call, &generator)
            })
        })
        .and_then(|native| {
            let set = set(heap, library, b"randomseed", native);
            heap.release(native).and(set)
        })
}

/// The state of xoshiro256**, the generator of David Blackman and Sebastiano Vigna that PUC-Rio Lua
/// 5.5.1's `math.random` uses: four 64-bit words.
#[derive(Clone, Copy, Debug)]
struct Generator([u64; 4]);

impl Generator {
    /// Returns a generator seeded with `n1` and `n2` as PUC-Rio's `setseed` seeds one: its words
    /// are `n1`, 255, `n2`, and 0, and it drops its first 16 outputs, so that every bit of the
    /// seeds reaches every word.
    fn seeded(n1: u64, n2: u64) -> Self {
        let mut generator = Self([n1, 0xff, n2, 0]);
        for _ in 0..16 {
            generator.next();
        }
        generator
    }

    /// Returns the generator's next 64 bits, and advances it.
    const fn next(&mut self) -> u64 {
        let [s0, s1, s2, s3] = &mut self.0;
        let bits = s1.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let shifted = *s1 << 17;
        *s2 ^= *s0;
        *s3 ^= *s1;
        *s1 ^= *s2;
        *s0 ^= *s3;
        *s2 ^= shifted;
        *s3 = s3.rotate_left(45);
        bits
    }
}

/// Returns the next 64 bits of the shared `generator`, and advances it.
fn draw(generator: &Cell<Generator>) -> u64 {
    let mut state = generator.get();
    let bits = state.next();
    generator.set(state);
    bits
}

/// Returns `bits` made into a random integer from 0 to `span`, as PUC-Rio's `project` does: it
/// keeps the low bits of the least number of the form 2^k − 1 that is at least `span`, and draws
/// again from `generator` while they make a number past `span`, so that every integer in the range
/// is as likely as every other.
fn project(bits: u64, span: u64, generator: &Cell<Generator>) -> u64 {
    let mask = u64::MAX.checked_shr(span.leading_zeros()).unwrap_or(0);
    let mut projected = bits & mask;
    while projected > span {
        projected = draw(generator) & mask;
    }
    projected
}

/// Returns a float from 0 up to 1 made of the high 53 of `bits`, as PUC-Rio's `I2d` makes one.
fn unit_float(bits: u64) -> f64 {
    // The 53 bits fit a float's significand, so the conversion is exact.
    (bits >> 11) as f64 * TWO_TO_MINUS_53
}

/// `math.random([m [, n]])`: returns a float from 0 up to 1 without arguments, an integer from m to
/// n − 1 with two, and from 0 to n − 1 with one, or an integer whose 64 bits are all random for
/// `math.random(0)` (ADR-0024). It draws the generator's next output before it checks the
/// arguments, as PUC-Rio's does, so a call that fails still advances the generator. A range with no
/// integer raises `interval is empty`, and more than two arguments `wrong number of arguments`.
fn random(call: &mut NativeCall<'_>, generator: &Cell<Generator>) -> Result<(), Error> {
    let bits = draw(generator);
    let (low, stop) = match call.arguments().len() {
        0 => return call.push(Value::Float(unit_float(bits))),
        1 => {
            let stop = check_integer(call, 1)?;
            if stop == 0 {
                return call.push(Value::Integer(bits.cast_signed()));
            }
            (0, stop)
        }
        2 => (check_integer(call, 1)?, check_integer(call, 2)?),
        _ => return Err(raise(call, b"wrong number of arguments")),
    };
    if low >= stop {
        return Err(argument_error(call, 1, b"interval is empty"));
    }
    // `stop - 1 - low` fits in 64 bits without a sign, since `low` is below `stop`.
    let span = stop
        .cast_unsigned()
        .wrapping_sub(1)
        .wrapping_sub(low.cast_unsigned());
    let offset = project(bits, span, generator);
    call.push(Value::Integer(
        offset.wrapping_add(low.cast_unsigned()).cast_signed(),
    ))
}

/// `math.randomseed([n1 [, n2]])`: seeds the generator with the integers `n1` and `n2`, 0 by
/// default, or without arguments with a seed from [`Heap::make_seed`] and the generator's next
/// output, as PUC-Rio's does with `luaL_makeseed`, and returns the two seeds.
fn randomseed(call: &mut NativeCall<'_>, generator: &Cell<Generator>) -> Result<(), Error> {
    let (n1, n2) = if call.arguments().is_empty() {
        (call.heap().make_seed(), draw(generator))
    } else {
        let n1 = check_integer(call, 1)?;
        let n2 = opt_integer(call, 2, 0)?;
        (n1.cast_unsigned(), n2.cast_unsigned())
    };
    generator.set(Generator::seeded(n1, n2));
    call.push(Value::Integer(n1.cast_signed()))
        .and_then(|()| call.push(Value::Integer(n2.cast_signed())))
}

/// Returns `f` of the number that is argument 1, as a float.
fn float_function(call: &mut NativeCall<'_>, f: fn(f64) -> f64) -> Result<(), Error> {
    let x = check_number(call, 1)?;
    call.push(Value::Float(f(x)))
}

/// Returns `float` as an integer when it has the value of one in 64 bits, as PUC-Rio's
/// `lua_numbertointeger` converts one, and `None` otherwise.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the float has an integer value that fits in 64 bits"
)]
fn exact_integer(float: f64) -> Option<i64> {
    has_integer_value(float).then_some(float as i64)
}

/// Returns `float`, a whole number, as an integer when one in 64 bits holds it, and as the float
/// otherwise, as PUC-Rio's `pushnumint` pushes it.
fn integer_or_float(float: f64) -> Value {
    exact_integer(float).map_or(Value::Float(float), Value::Integer)
}

/// `math.abs(x)`: returns the absolute value of `x`, an integer for an integer, so that
/// `math.abs(math.mininteger)` is `math.mininteger`, as in PUC-Rio.
fn abs(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match argument(call, 1) {
        Some(Value::Integer(n)) => call.push(Value::Integer(n.wrapping_abs())),
        _ => float_function(call, f64::abs),
    }
}

/// `math.acos(x)`: returns the arc cosine of `x`, in radians.
fn acos(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::acos)
}

/// `math.asin(x)`: returns the arc sine of `x`, in radians.
fn asin(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::asin)
}

/// `math.atan(y [, x])`: returns the arc tangent of `y / x`, in radians, with the quadrant the
/// signs of both give; `x` is 1 by default.
fn atan(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let y = check_number(call, 1)?;
    let x = opt_number(call, 2, 1.0)?;
    call.push(Value::Float(lunaferra_math::atan2(y, x)))
}

/// Returns the integer that is argument 1, or `round` of the number that is, as an integer when
/// one holds it, as PUC-Rio's `math_floor` and `math_ceil` do.
fn rounded(call: &mut NativeCall<'_>, round: fn(f64) -> f64) -> Result<(), Error> {
    match argument(call, 1) {
        Some(integer @ Value::Integer(_)) => call.push(integer),
        _ => {
            let x = check_number(call, 1)?;
            call.push(integer_or_float(round(x)))
        }
    }
}

/// `math.ceil(x)`: returns the least whole number at or above `x`, as an integer when one holds it.
fn ceil(call: &mut NativeCall<'_>) -> Result<(), Error> {
    rounded(call, f64::ceil)
}

/// `math.cos(x)`: returns the cosine of `x`, in radians.
fn cos(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::cos)
}

/// Returns `radians` in degrees.
fn degrees(radians: f64) -> f64 {
    radians * DEGREES_PER_RADIAN
}

/// `math.deg(x)`: returns the angle `x`, in radians, in degrees.
fn deg(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, degrees)
}

/// `math.exp(x)`: returns e to the power `x`.
fn exp(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::exp)
}

/// `math.tointeger(x)`: returns `x` as an integer when it is an integer or a float with the value
/// of one, and `fail` for any other value, a numeric string included (ADR-0064).
fn tointeger(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match argument(call, 1) {
        Some(integer @ Value::Integer(_)) => call.push(integer),
        Some(Value::Float(float)) => {
            call.push(exact_integer(float).map_or(Value::Nil, Value::Integer))
        }
        Some(_) => call.push(Value::Nil),
        None => Err(argument_error(call, 1, b"value expected")),
    }
}

/// `math.floor(x)`: returns the greatest whole number at or below `x`, as an integer when one holds
/// it.
fn floor(call: &mut NativeCall<'_>) -> Result<(), Error> {
    rounded(call, f64::floor)
}

/// `math.fmod(x, y)`: returns the remainder of `x / y` that rounds the quotient toward 0, as C's
/// `fmod` does: an integer for two integers, where a `y` of 0 raises `zero`, and a float otherwise.
fn fmod(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match (argument(call, 1), argument(call, 2)) {
        (Some(Value::Integer(x)), Some(Value::Integer(y))) => match y {
            0 => Err(argument_error(call, 2, b"zero")),
            // `math.mininteger % -1` would overflow, and every remainder of -1 is 0.
            -1 => call.push(Value::Integer(0)),
            _ => call.push(Value::Integer(x % y)),
        },
        _ => {
            let x = check_number(call, 1)?;
            let y = check_number(call, 2)?;
            call.push(Value::Float(x % y))
        }
    }
}

/// Returns `x` as a fraction `m` and an exponent `e` with `x = m * 2^e` and `|m|` from 0.5 up to
/// 1, as C's `frexp` does, and a zero, an infinity, or a NaN with an exponent of 0, as glibc's
/// does.
fn split(x: f64) -> (f64, i64) {
    if x == 0.0 || !x.is_finite() {
        return (x, 0);
    }
    let (normal, shift) = if x.abs() < f64::MIN_POSITIVE {
        (x * TWO_TO_64, 64)
    } else {
        (x, 0)
    };
    let bits = normal.to_bits();
    let biased = ((bits >> 52) & 0x7ff).cast_signed();
    let fraction = f64::from_bits((bits & !(0x7ff << 52)) | (1022 << 52));
    (fraction, biased - 1022 - shift)
}

/// `math.frexp(x)`: returns the fraction and the exponent of `x`, as C's `frexp` gives them.
fn frexp(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let x = check_number(call, 1)?;
    let (fraction, exponent) = split(x);
    call.push(Value::Float(fraction))
        .and_then(|()| call.push(Value::Integer(exponent)))
}

/// `math.ult(m, n)`: returns whether `m` is less than `n` when both integers are read without a
/// sign.
fn ult(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let m = check_integer(call, 1)?;
    let n = check_integer(call, 2)?;
    call.push(Value::Boolean(m.cast_unsigned() < n.cast_unsigned()))
}

/// Returns the low 32 bits of `n` as a C `int`, as PUC-Rio's cast `(int)` gives them on x86-64
/// Linux (ADR-0064).
const fn low_int(n: i64) -> i32 {
    let [b0, b1, b2, b3, ..] = n.to_le_bytes();
    i32::from_le_bytes([b0, b1, b2, b3])
}

/// Returns 2^`n` for `n` from -1022 to 1023, where it is a normal float.
fn power_of_two(n: i32) -> f64 {
    f64::from_bits(u64::from((n + 1023).cast_unsigned()) << 52)
}

/// Returns `x * 2^n`, rounded once, as C's `ldexp` gives it. It multiplies by powers of two, each
/// a float, as musl's `scalbn` does: a result toward the subnormal numbers is scaled by 2^-969
/// first, so that the last step drops at least 53 bits and rounds once.
fn scale(x: f64, n: i32) -> f64 {
    let (mut y, mut n) = (x, n);
    if n > 1023 {
        y *= TWO_TO_1023;
        n -= 1023;
        if n > 1023 {
            y *= TWO_TO_1023;
            n -= 1023;
            if n > 1023 {
                n = 1023;
            }
        }
    } else if n < -1022 {
        y *= TWO_TO_MINUS_969;
        n += 969;
        if n < -1022 {
            y *= TWO_TO_MINUS_969;
            n += 969;
            if n < -1022 {
                n = -1022;
            }
        }
    }
    y * power_of_two(n)
}

/// `math.ldexp(m, e)`: returns `m * 2^e`, with `e` an integer of which the low 32 bits count.
fn ldexp(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let m = check_number(call, 1)?;
    let e = check_integer(call, 2)?;
    call.push(Value::Float(scale(m, low_int(e))))
}

/// `math.log(x [, base])`: returns the logarithm of `x` in `base`, e by default, as
/// [`lunaferra_math::log_base`] gives it, which takes `log2` for base 2 and `log10` for base 10, as
/// PUC-Rio's `math_log` does.
fn log(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let x = check_number(call, 1)?;
    let result = match argument(call, 2) {
        None | Some(Value::Nil) => lunaferra_math::log(x),
        Some(_) => lunaferra_math::log_base(x, check_number(call, 2)?),
    };
    call.push(Value::Float(result))
}

/// Returns the argument that `better` picks: the first, unless a later one is better than the best
/// before it, as PUC-Rio's `math_min` and `math_max` compare them with `lua_compare`, calling
/// `__lt` by a plain call. It counts a work unit for each argument after the first, before it
/// compares any, and raises `value expected` without arguments.
fn extreme(
    call: &mut NativeCall<'_>,
    better: fn(&mut NativeCall<'_>, Value, Value) -> Result<bool, Error>,
) -> Result<(), Error> {
    let count = call.arguments().len();
    if count == 0 {
        return Err(argument_error(call, 1, b"value expected"));
    }
    call.heap().spend(count - 1)?;
    let mut best = value(call, 1);
    for n in 2..=count {
        let candidate = value(call, n);
        if better(call, candidate, best)? {
            best = candidate;
        }
    }
    push_copy(call, best)
}

/// Returns whether `candidate < best`, as `math.min` asks.
fn less(call: &mut NativeCall<'_>, candidate: Value, best: Value) -> Result<bool, Error> {
    call.less_than(candidate, best)
}

/// Returns whether `best < candidate`, as `math.max` asks.
fn greater(call: &mut NativeCall<'_>, candidate: Value, best: Value) -> Result<bool, Error> {
    call.less_than(best, candidate)
}

/// `math.max(x, ...)`: returns the greatest of its arguments by `<`, the first of equal ones.
fn max(call: &mut NativeCall<'_>) -> Result<(), Error> {
    extreme(call, greater)
}

/// `math.min(x, ...)`: returns the least of its arguments by `<`, the first of equal ones.
fn min(call: &mut NativeCall<'_>) -> Result<(), Error> {
    extreme(call, less)
}

/// `math.modf(x)`: returns the whole part of `x`, rounded toward 0, as an integer when one holds
/// it, and its fractional part, as a float: 0.0 for an integer, an infinity, or a whole number.
fn modf(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match argument(call, 1) {
        Some(integer @ Value::Integer(_)) => call
            .push(integer)
            .and_then(|()| call.push(Value::Float(0.0))),
        _ => {
            let x = check_number(call, 1)?;
            let whole = if x < 0.0 { x.ceil() } else { x.floor() };
            let fraction = if x == whole { 0.0 } else { x - whole };
            call.push(integer_or_float(whole))
                .and_then(|()| call.push(Value::Float(fraction)))
        }
    }
}

/// Returns `degrees` in radians.
fn radians(degrees: f64) -> f64 {
    degrees * RADIANS_PER_DEGREE
}

/// `math.rad(x)`: returns the angle `x`, in degrees, in radians.
fn rad(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, radians)
}

/// `math.sin(x)`: returns the sine of `x`, in radians.
fn sin(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::sin)
}

/// `math.sqrt(x)`: returns the square root of `x`, which IEEE 754 rounds exactly.
fn sqrt(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, f64::sqrt)
}

/// `math.tan(x)`: returns the tangent of `x`, in radians.
fn tan(call: &mut NativeCall<'_>) -> Result<(), Error> {
    float_function(call, lunaferra_math::tan)
}

/// `math.type(x)`: returns `"integer"` or `"float"` for a number, and `fail` for any other value.
fn math_type(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match argument(call, 1) {
        Some(Value::Integer(_)) => push_bytes(call, b"integer"),
        Some(Value::Float(_)) => push_bytes(call, b"float"),
        Some(_) => call.push(Value::Nil),
        None => Err(argument_error(call, 1, b"value expected")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use lunaferra_testkit::Xoshiro256StarStar;

    #[test]
    fn the_generator_is_xoshiro256_starstar() {
        // The testkit's generator, which its own tests check against the reference code of
        // xoshiro256**'s authors.
        for state in [[1, 2, 3, 4], [u64::MAX, 0, 0xff, 1 << 63]] {
            let mut reference = Xoshiro256StarStar::from_state(state).unwrap();
            let mut generator = Generator(state);
            for _ in 0..1000 {
                assert_eq!(generator.next(), reference.next_u64());
            }
        }
    }

    #[test]
    fn a_seeded_generator_drops_its_first_16_outputs() {
        let mut reference = Xoshiro256StarStar::from_state([42, 0xff, 7, 0]).unwrap();
        for _ in 0..16 {
            reference.next_u64();
        }
        assert_eq!(Generator::seeded(42, 7).next(), reference.next_u64());
    }

    #[test]
    fn a_projection_draws_again_until_its_bits_fall_in_the_range() {
        // The low 3 bits of 13 make 5, past a span of 4, so it draws until they make 4 or less.
        let mut reference = Xoshiro256StarStar::from_state([1, 2, 3, 4]).unwrap();
        let expected = std::iter::repeat_with(|| reference.next_u64() & 7).find(|&bits| bits <= 4);
        let generator = Cell::new(Generator([1, 2, 3, 4]));
        assert_eq!(Some(project(13, 4, &generator)), expected);
        assert_ne!(generator.get().0, [1, 2, 3, 4]);
        // Bits that fall in the range, and a span of 0 or of every integer, draw nothing.
        let generator = Cell::new(Generator([1, 2, 3, 4]));
        assert_eq!(project(12, 4, &generator), 4);
        assert_eq!(project(13, 0, &generator), 0);
        assert_eq!(project(u64::MAX, u64::MAX, &generator), u64::MAX);
        assert_eq!(generator.get().0, [1, 2, 3, 4]);
    }

    #[test]
    fn a_random_float_is_the_high_53_bits_over_2_to_the_53() {
        assert_eq!(unit_float(0), 0.0);
        assert_eq!(unit_float(u64::MAX), 1.0 - TWO_TO_MINUS_53);
        assert_eq!(unit_float(1 << 63), 0.5);
        assert_eq!(unit_float((1 << 11) - 1), 0.0);
    }

    #[test]
    fn frexp_splits_every_kind_of_float() {
        assert_eq!(split(8.0), (0.5, 4));
        assert_eq!(split(-0.75), (-0.75, 0));
        assert_eq!(split(f64::MAX), (1.0 - TWO_TO_MINUS_53, 1024));
        assert_eq!(split(f64::from_bits(1)), (0.5, -1073));
        assert_eq!(split(f64::MIN_POSITIVE), (0.5, -1021));
        let zero = split(-0.0);
        assert_eq!((zero.0.to_bits(), zero.1), ((-0.0_f64).to_bits(), 0));
        assert_eq!(split(f64::NEG_INFINITY), (f64::NEG_INFINITY, 0));
        assert!(split(f64::NAN).0.is_nan());
    }

    #[test]
    fn ldexp_scales_by_any_power_of_two_and_rounds_once() {
        let tiny = f64::from_bits(1);
        let cases = [
            (1.0, 0, 1.0),
            (1.0, 1023, TWO_TO_1023),
            (1.0, 1024, f64::INFINITY),
            (tiny, 1074, 1.0),
            (tiny, 2097, TWO_TO_1023),
            (tiny, 2098, f64::INFINITY),
            (tiny, 3100, f64::INFINITY),
            (0.0, i32::MAX, 0.0),
            (1.0, -1022, f64::MIN_POSITIVE),
            (1.0, -1074, tiny),
            (1.0, -1075, 0.0),
            (1.5, -1075, tiny),
            (3.0, -1075, f64::from_bits(2)),
            (TWO_TO_1023, -2000, power_of_two(-977)),
            (TWO_TO_1023, -2097, tiny),
            (TWO_TO_1023, -3000, 0.0),
            (f64::INFINITY, i32::MIN, f64::INFINITY),
        ];
        for (x, n, expected) in cases {
            assert_eq!(scale(x, n).to_bits(), expected.to_bits(), "{x} * 2^{n}");
        }
    }

    #[test]
    fn a_cast_to_int_keeps_the_low_32_bits() {
        assert_eq!(low_int(4_294_967_297), 1);
        assert_eq!(low_int(-1), -1);
        assert_eq!(low_int(2_147_483_648), i32::MIN);
    }
}
