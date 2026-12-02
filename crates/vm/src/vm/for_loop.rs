//! The numeric `for` loop: the state `FORPREP` makes from a loop's start, stop, and step, and the
//! step `FORLOOP` takes, kept apart from the interpreter because each is a function of three
//! values with edge cases of its own.
//!
//! The loop keeps PUC-Rio Lua 5.5.1's state in its three registers, as the bytecode spec's "Loops"
//! lays them out. An integer loop keeps the number of passes left after the current one, then
//! the step, then the loop's variable; a float loop keeps its stop, its step, and its variable.
//! The range is half-open, as Python's `range` is (ADR-0023): the loop runs while its variable is
//! below the stop for a positive step, or above it for a negative one, where PUC-Rio's stops after
//! the stop.

use crate::table::integer_of;
use crate::{Error, Value};

/// 2^63, the first float past `i64::MAX`.
const TWO_63: f64 = 9_223_372_036_854_775_808.0;

/// Returns the state of a loop over `start`, `stop`, and `step`, or `None` when it makes no pass.
///
/// When the start and the step are integers, the loop is an integer loop, and its number of passes
/// is known before the first, so its variable never overflows. Otherwise each value becomes a
/// float, and the loop is a float loop.
///
/// # Errors
///
/// Returns [`Error::ForStepZero`] for a step of 0, and [`Error::ForNotNumber`] for a value that
/// isn't a number, checked in PUC-Rio's order: for an integer loop, the step's value, then the
/// stop; for a float loop, the stop, the step, the start, and then the step's value.
pub(super) fn prepare(start: Value, stop: Value, step: Value) -> Result<Option<[Value; 3]>, Error> {
    match (start, step) {
        (Value::Integer(start), Value::Integer(step)) => prepare_integers(start, stop, step),
        _ => prepare_floats(start, stop, step),
    }
}

/// Returns the state of an integer loop, or `None` when it makes no pass.
fn prepare_integers(start: i64, stop: Value, step: i64) -> Result<Option<[Value; 3]>, Error> {
    if step == 0 {
        return Err(Error::ForStepZero);
    }
    last(stop, step).map(|last| {
        last.and_then(|last| passes(start, last, step)).map(|left| {
            [
                Value::Integer(left.cast_signed()),
                Value::Integer(step),
                Value::Integer(start),
            ]
        })
    })
}

/// Returns the last integer an integer loop with `step` may reach before `stop`: the largest
/// below it for a positive step, or the smallest above it for a negative one. Returns `None` when
/// no integer is.
fn last(stop: Value, step: i64) -> Result<Option<i64>, Error> {
    match stop {
        Value::Integer(stop) if step > 0 => Ok(stop.checked_sub(1)),
        Value::Integer(stop) => Ok(stop.checked_add(1)),
        Value::Float(stop) if step > 0 => Ok(below(stop)),
        Value::Float(stop) => Ok(above(stop)),
        other => Err(Error::ForNotNumber {
            what: "limit",
            got: other.type_name(),
        }),
    }
}

/// Returns the largest integer below `stop`, `i64::MAX` when `stop` is past it, or `None` when
/// `stop` is NaN or no larger than `i64::MIN`.
fn below(stop: f64) -> Option<i64> {
    let ceiling = stop.ceil();
    if ceiling >= TWO_63 {
        Some(i64::MAX)
    } else {
        integer_of(ceiling).and_then(|ceiling| ceiling.checked_sub(1))
    }
}

/// Returns the smallest integer above `stop`, `i64::MIN` when `stop` is below it, or `None` when
/// `stop` is NaN or no smaller than `i64::MAX`.
fn above(stop: f64) -> Option<i64> {
    let floor = stop.floor();
    if floor < -TWO_63 {
        Some(i64::MIN)
    } else {
        integer_of(floor).and_then(|floor| floor.checked_add(1))
    }
}

/// Returns the number of passes an integer loop from `start` to `last` by `step` makes after its
/// first, or `None` when it makes none, as PUC-Rio's `forprep` counts them: with unsigned
/// arithmetic, so a loop over every integer counts `u64::MAX`.
fn passes(start: i64, last: i64, step: i64) -> Option<u64> {
    if step > 0 {
        (start <= last).then(|| last.wrapping_sub(start).cast_unsigned() / step.cast_unsigned())
    } else {
        // `step + 1` keeps `-step` from overflowing for `i64::MIN`, as PUC-Rio's does.
        (start >= last)
            .then(|| start.wrapping_sub(last).cast_unsigned() / ((-(step + 1)).cast_unsigned() + 1))
    }
}

/// Returns the state of a float loop, or `None` when it makes no pass.
fn prepare_floats(start: Value, stop: Value, step: Value) -> Result<Option<[Value; 3]>, Error> {
    let stop = number(stop, "limit")?;
    let step = number(step, "step")?;
    let start = number(start, "initial value")?;
    if step == 0.0 {
        return Err(Error::ForStepZero);
    }
    Ok(runs(start, stop, step).then_some([
        Value::Float(stop),
        Value::Float(step),
        Value::Float(start),
    ]))
}

/// Returns `value` as a float, or [`Error::ForNotNumber`] naming `what` when it isn't a number.
#[expect(
    clippy::cast_precision_loss,
    reason = "a float loop's integer becomes the nearest float, as PUC-Rio's `cast_num` makes it"
)]
fn number(value: Value, what: &'static str) -> Result<f64, Error> {
    match value {
        Value::Integer(integer) => Ok(integer as f64),
        Value::Float(float) => Ok(float),
        other => Err(Error::ForNotNumber {
            what,
            got: other.type_name(),
        }),
    }
}

/// Returns whether a float loop with `step` runs a pass for `value`: whether `value` is below
/// `stop` for a positive step, and above it otherwise. A NaN runs no pass.
fn runs(value: f64, stop: f64, step: f64) -> bool {
    if 0.0 < step {
        value < stop
    } else {
        value > stop
    }
}

/// Returns the loop's state for its next pass, or `None` when the loop ends.
///
/// # Errors
///
/// Returns [`Error::InvalidCode`] when the registers don't hold the state that `FORPREP` made,
/// which only code that writes a loop's registers can bring about.
pub(super) fn next(state: [Value; 3]) -> Result<Option<[Value; 3]>, Error> {
    match state {
        [
            Value::Integer(left),
            Value::Integer(step),
            Value::Integer(value),
        ] => {
            // The count of passes left is unsigned: -1 stands for `u64::MAX`.
            Ok((left != 0).then(|| {
                [
                    Value::Integer(left.wrapping_sub(1)),
                    Value::Integer(step),
                    Value::Integer(value.wrapping_add(step)),
                ]
            }))
        }
        [Value::Float(stop), Value::Float(step), Value::Float(value)] => {
            let value = value + step;
            Ok(runs(value, stop, step).then_some([
                Value::Float(stop),
                Value::Float(step),
                Value::Float(value),
            ]))
        }
        _ => Err(Error::InvalidCode),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the values a loop gives its variable, at most `most` of them.
    fn values(start: Value, stop: Value, step: Value, most: usize) -> Vec<Value> {
        let mut state = prepare(start, stop, step).unwrap();
        let mut visited = Vec::new();
        while let Some(current) = state {
            visited.push(current[2]);
            if visited.len() == most {
                break;
            }
            state = next(current).unwrap();
        }
        visited
    }

    /// Returns the values a loop over integers visits, at most 10 of them.
    fn integers(start: i64, stop: i64, step: i64) -> Vec<Value> {
        values(
            Value::Integer(start),
            Value::Integer(stop),
            Value::Integer(step),
            10,
        )
    }

    /// Returns `integers` as values.
    fn ints(integers: &[i64]) -> Vec<Value> {
        integers.iter().copied().map(Value::Integer).collect()
    }

    #[test]
    fn an_integer_loop_stops_before_its_end() {
        assert_eq!(integers(0, 3, 1), ints(&[0, 1, 2]));
        assert_eq!(integers(3, 0, -1), ints(&[3, 2, 1]));
        assert_eq!(integers(0, 10, 4), ints(&[0, 4, 8]));
        assert_eq!(integers(10, 0, -4), ints(&[10, 6, 2]));
        assert_eq!(integers(0, 0, 1), []);
        assert_eq!(integers(1, 0, 1), []);
        assert_eq!(integers(0, 1, -1), []);
    }

    #[test]
    fn an_integer_loop_at_the_ends_of_the_integers_never_overflows() {
        assert_eq!(
            integers(i64::MAX - 2, i64::MAX, 1),
            ints(&[i64::MAX - 2, i64::MAX - 1])
        );
        assert_eq!(
            integers(i64::MIN + 2, i64::MIN, -1),
            ints(&[i64::MIN + 2, i64::MIN + 1])
        );
        assert_eq!(
            integers(i64::MAX - 3, i64::MAX, i64::MAX),
            ints(&[i64::MAX - 3])
        );
        assert_eq!(integers(i64::MIN, i64::MIN, 1), []);
        assert_eq!(integers(i64::MAX, i64::MAX, -1), []);
        assert_eq!(integers(0, i64::MIN, i64::MIN), ints(&[0]));
        assert_eq!(integers(5, -5, i64::MIN), ints(&[5]));
    }

    #[test]
    fn a_loop_over_every_integer_counts_its_passes_without_overflow() {
        let state = prepare(
            Value::Integer(i64::MIN),
            Value::Float(f64::INFINITY),
            Value::Integer(1),
        );
        assert_eq!(
            state,
            Ok(Some([
                Value::Integer(-1),
                Value::Integer(1),
                Value::Integer(i64::MIN)
            ]))
        );
        // The count -1 is `u64::MAX` passes left, so the loop goes on.
        assert_eq!(
            state.and_then(|state| next(state.unwrap_or_default())),
            Ok(Some([
                Value::Integer(-2),
                Value::Integer(1),
                Value::Integer(i64::MIN + 1)
            ]))
        );
    }

    #[test]
    fn an_integer_loop_with_a_float_stop_stops_before_it() {
        let float = |start, stop, step| {
            values(
                Value::Integer(start),
                Value::Float(stop),
                Value::Integer(step),
                10,
            )
        };
        assert_eq!(float(0, 2.5, 1), ints(&[0, 1, 2]));
        assert_eq!(float(0, 3.0, 1), ints(&[0, 1, 2]));
        assert_eq!(float(3, 0.5, -1), ints(&[3, 2, 1]));
        assert_eq!(float(3, 1.0, -1), ints(&[3, 2]));
        assert_eq!(float(0, f64::NAN, 1), []);
        assert_eq!(float(0, f64::NAN, -1), []);
        assert_eq!(float(0, -TWO_63, 1), []);
        assert_eq!(float(0, f64::NEG_INFINITY, 1), []);
        assert_eq!(float(0, TWO_63, -1), []);
        assert_eq!(float(0, f64::INFINITY, -1), []);
        assert_eq!(
            float(-1, f64::NEG_INFINITY, -1),
            ints(&[-1, -2, -3, -4, -5, -6, -7, -8, -9, -10])
        );
    }

    #[test]
    fn a_float_loop_stops_before_its_end() {
        let visited = values(Value::Float(0.0), Value::Integer(1), Value::Float(0.25), 10);
        assert_eq!(visited, [0.0, 0.25, 0.5, 0.75].map(Value::Float));
        let down = values(Value::Integer(1), Value::Float(0.0), Value::Float(-0.5), 10);
        assert_eq!(down, [1.0, 0.5].map(Value::Float));
        let nan = values(
            Value::Float(f64::NAN),
            Value::Integer(1),
            Value::Integer(1),
            10,
        );
        assert_eq!(nan, []);
    }

    #[test]
    fn a_step_of_zero_is_an_error() {
        let zero = |start, stop, step| prepare(start, stop, step);
        assert_eq!(
            zero(Value::Integer(0), Value::Nil, Value::Integer(0)),
            Err(Error::ForStepZero)
        );
        assert_eq!(
            zero(Value::Integer(0), Value::Integer(1), Value::Float(0.0)),
            Err(Error::ForStepZero)
        );
    }

    #[test]
    fn a_value_that_isnt_a_number_is_named_in_puc_rio_s_order() {
        let error = |start, stop, step| prepare(start, stop, step).unwrap_err().to_string();
        assert_eq!(
            error(Value::Integer(0), Value::Boolean(true), Value::Integer(1)),
            "bad 'for' limit (number expected, got boolean)"
        );
        assert_eq!(
            error(Value::Nil, Value::Nil, Value::Nil),
            "bad 'for' limit (number expected, got nil)"
        );
        assert_eq!(
            error(Value::Nil, Value::Integer(1), Value::Nil),
            "bad 'for' step (number expected, got nil)"
        );
        assert_eq!(
            error(Value::Nil, Value::Integer(1), Value::Integer(1)),
            "bad 'for' initial value (number expected, got nil)"
        );
    }

    #[test]
    fn registers_that_forprep_didnt_fill_are_invalid_code() {
        assert_eq!(
            next([Value::Integer(1), Value::Float(1.0), Value::Integer(0)]),
            Err(Error::InvalidCode)
        );
    }
}
