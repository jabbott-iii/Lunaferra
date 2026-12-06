//! Invariant 4 of the standard library spec: `string.format('%.17g', x)` reads back with
//! `tonumber` as `x`, for every finite float `x`, and writes the infinities and every NaN as `inf`,
//! `-inf`, and `nan`, which `tonumber` doesn't read, as in PUC-Rio Lua 5.5.1 (ADR-0028: every NaN
//! prints as `nan`). A property test generates floats from bit patterns of every class: zeros,
//! subnormal numbers, normal numbers near both ends of the exponents, integers, the infinities,
//! and NaNs with any sign and payload.

use std::cell::RefCell;

use lunaferra_stdlib::{open_base, open_string};
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Value, Vm};

/// A state with the base and string libraries, and a function that formats its argument with
/// `%.17g` and reads the text back with `tonumber`.
struct State {
    vm: Vm,
    round_trip: Value,
}

impl State {
    /// Returns a state with seed 0, the base and string libraries, and the round trip.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        let round_trip = vm
            .load_text(
                b"local s = string.format('%.17g', ...) return s, tonumber(s)",
                b"=round",
                None,
            )
            .expect("the source compiles");
        Self { vm, round_trip }
    }

    /// Returns the text `%.17g` writes for `float`, and what `tonumber` reads from it.
    fn round_trip(&mut self, float: f64) -> (String, Value) {
        let results = self
            .vm
            .call(self.round_trip, &[Value::Float(float)])
            .expect("the round trip runs");
        let [Value::String(text), number] = results[..] else {
            panic!("the round trip returns a string and a value: {results:?}");
        };
        let heap = self.vm.heap_mut();
        let text = String::from_utf8(heap.string_bytes(text).expect("a string").to_vec())
            .expect("the text is ASCII");
        for value in results {
            heap.release(value).expect("a release");
        }
        (text, number)
    }
}

/// Returns the float with the value of `integer`, which `tonumber` read from a float's text, so
/// it is exact.
#[expect(
    clippy::cast_precision_loss,
    reason = "the integer is the value of a float, so the float is exact"
)]
const fn exact_float(integer: i64) -> f64 {
    integer as f64
}

/// Returns a float from `source`: random bits, a subnormal number, a number near either end of
/// the exponents, an integer, or a special value.
fn generate(source: &mut Source) -> u64 {
    let sign = source.below(2) << 63;
    let mantissa = source.below(1 << 52);
    let bits = match source.below(6) {
        0 => source.below(u64::MAX),
        1 => mantissa,
        2 => (source.below(60) << 52) | mantissa,
        3 => ((2046 - source.below(60)) << 52) | mantissa,
        4 => exact_float(i64::try_from(source.below(1 << 54)).expect("fits")).to_bits(),
        _ => [
            0,
            1,
            (1 << 52) - 1,
            1 << 52,
            f64::MAX.to_bits(),
            f64::INFINITY.to_bits(),
            f64::NAN.to_bits() | mantissa,
        ][usize::try_from(source.below(7)).expect("fits")],
    };
    sign | bits
}

/// Checks that `%.17g`'s text of the float with `bits` reads back as it, or is the name of an
/// infinity or of NaN.
fn reads_back(state: &mut State, bits: u64) -> Result<(), String> {
    let float = f64::from_bits(bits);
    let (text, number) = state.round_trip(float);
    let read = match number {
        Value::Float(read) => Some(read),
        Value::Integer(read) => Some(exact_float(read)),
        _ => None,
    };
    let expected_text = if float.is_nan() {
        Some("nan")
    } else if float.is_infinite() {
        Some(if float > 0.0 { "inf" } else { "-inf" })
    } else {
        None
    };
    let holds = match (expected_text, read) {
        (Some(name), None) => text == name,
        (None, Some(read)) if float == 0.0 => {
            read == 0.0 && text == if float.is_sign_negative() { "-0" } else { "0" }
        }
        (None, Some(read)) => read.to_bits() == bits,
        _ => false,
    };
    if holds {
        Ok(())
    } else {
        Err(format!(
            "{float:e} wrote {text:?}, which reads back as {number:?}"
        ))
    }
}

#[test]
fn every_finite_float_reads_back_from_its_17_significant_digits() {
    let state = RefCell::new(State::new());
    Config::default()
        .with_cases(20_000)
        .assert(generate, |&bits| reads_back(&mut state.borrow_mut(), bits));
}

#[test]
fn the_ends_of_each_class_of_float_read_back() {
    let mut state = State::new();
    for float in [
        0.0,
        -0.0,
        5e-324,
        -5e-324,
        2.225_073_858_507_201e-308,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        0.1,
        1.0 / 3.0,
        9_007_199_254_740_993.0,
        1e16,
        1e17,
        9.223_372_036_854_776e18,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
    ] {
        assert_eq!(reads_back(&mut state, float.to_bits()), Ok(()), "{float:e}");
    }
}
