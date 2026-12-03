//! Invariant 4 of the language spec for the numeric `for`: for integers `a`, `b`, and a nonzero
//! `c`, `for v = a, b, c do` runs once for each value of Python's `range(a, b, c)`, in the same
//! order (ADR-0023: ranges stop before their end). A property test generates loops, many of them
//! at the ends of the 64-bit integers, runs each through the embedding API, and compares the values
//! it visits with a `range` function written here from Python's rule.

use lunaferra::{Error, Lua, Options};
use lunaferra_testkit::{Config, Source};

/// A numeric `for` loop's start, stop, and step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loop {
    start: i64,
    stop: i64,
    step: i64,
}

/// Returns the values of Python's `range(start, stop, step)`: `start`, `start + step`, and so on,
/// while below `stop` for a positive step or above it for a negative one, computed without
/// overflow. `step` isn't 0.
fn range(Loop { start, stop, step }: Loop) -> Vec<i64> {
    let (stop, step) = (i128::from(stop), i128::from(step));
    let mut values = Vec::new();
    let mut value = i128::from(start);
    while (step > 0 && value < stop) || (step < 0 && value > stop) {
        values.push(i64::try_from(value).expect("a value before the stop fits"));
        value += step;
    }
    values
}

/// Returns `value` as Lunaferra source for the integer: the smallest integer can't be written as
/// `-` and a literal, since its literal has no integer value and reads as a float.
fn literal(value: i64) -> String {
    if value == i64::MIN {
        "(-9223372036854775807 - 1)".to_owned()
    } else {
        value.to_string()
    }
}

/// Returns what the loop's control variable takes, as the chunk's text of each value and a comma,
/// run in a new state.
fn visit(source: &str) -> Result<String, Error> {
    Lua::new(Options::default().hash_seed(0))?
        .load(source)
        .eval()
}

/// Returns the values `for v = start, stop, step do` visits in Lunaferra.
fn visited(Loop { start, stop, step }: Loop) -> Result<Vec<i64>, String> {
    let source = format!(
        "local s = '' for v = {}, {}, {} do s = s + tostring(v) + ',' end return s",
        literal(start),
        literal(stop),
        literal(step)
    );
    let text = visit(&source).map_err(|error| format!("{source}: {error}"))?;
    text.split_terminator(',')
        .map(|value| value.parse().map_err(|error| format!("{value}: {error}")))
        .collect()
}

/// Returns an integer chosen from `source`: small, near one end of the integers, or any.
fn integer(source: &mut Source) -> i64 {
    let small = i64::try_from(source.below(41)).expect("a small number fits") - 20;
    match source.below(4) {
        0 => small,
        1 => i64::MIN.saturating_add(small.abs()),
        2 => i64::MAX.saturating_sub(small.abs()),
        _ => source.below(u64::MAX).cast_signed(),
    }
}

/// Returns a nonzero step chosen from `source`: small, a power of two, or an end of the integers,
/// either way.
fn step(source: &mut Source) -> i64 {
    let magnitude = match source.below(3) {
        0 => i64::try_from(source.below(5)).expect("a small number fits") + 1,
        1 => 1_i64 << source.below(63),
        _ => i64::MAX,
    };
    if source.below(2) == 0 {
        magnitude
    } else {
        -magnitude
    }
}

/// Returns a loop from `source` that runs at most 14 times: a start and a step, and a stop up to
/// 12 steps past the start, give or take one step, kept within the integers. The edge cases come
/// first while shrinking, since a choice near zero gives a small number.
fn generate(source: &mut Source) -> Loop {
    let (start, step) = (integer(source), step(source));
    let steps = i128::from(source.below(13));
    let offset = i128::from(source.below(3)) - 1;
    let stop = i128::from(start) + i128::from(step) * (steps + offset);
    let stop = i64::try_from(stop.clamp(i128::from(i64::MIN), i128::from(i64::MAX)))
        .expect("a clamped stop fits");
    Loop { start, stop, step }
}

#[test]
fn numeric_for_loops_visit_what_python_s_range_gives() {
    Config::default().assert(generate, |&case: &Loop| {
        let expected = range(case);
        if expected.len() > 14 {
            return Err(format!(
                "the generator made a loop of {} values",
                expected.len()
            ));
        }
        visited(case).and_then(|visited| {
            if visited == expected {
                Ok(())
            } else {
                Err(format!("visited {visited:?}, expected {expected:?}"))
            }
        })
    });
}

#[test]
fn a_negative_step_counts_down_and_stops_before_the_stop() {
    let case = Loop {
        start: 3,
        stop: 0,
        step: -1,
    };
    assert_eq!(visited(case), Ok(vec![3, 2, 1]));
    assert_eq!(range(case), [3, 2, 1]);
}

#[test]
fn loops_at_the_ends_of_the_integers_stop_without_overflowing() {
    let cases = [
        (i64::MAX - 2, i64::MAX, 1, vec![i64::MAX - 2, i64::MAX - 1]),
        (i64::MAX - 2, i64::MAX, 5, vec![i64::MAX - 2]),
        (i64::MIN + 1, i64::MIN, -1, vec![i64::MIN + 1]),
        (
            i64::MIN,
            i64::MAX,
            i64::MAX,
            vec![i64::MIN, -1, i64::MAX - 1],
        ),
        (0, 0, 1, Vec::new()),
        (0, 5, -1, Vec::new()),
    ];
    for (start, stop, step, expected) in cases {
        let case = Loop { start, stop, step };
        assert_eq!(visited(case), Ok(expected.clone()), "{case:?}");
        assert_eq!(range(case), expected, "{case:?}");
    }
}

#[test]
fn a_step_of_zero_raises_an_error_at_the_loop_s_header() {
    let source = "for v = 0, 3, 0 do end";
    let Err(Error::Runtime(error)) = visit(source) else {
        panic!("{source} raises a runtime error");
    };
    assert_eq!(
        error.message,
        b"[string \"for v = 0, 3, 0 do end\"]:1: 'for' step is zero"
    );
    let location = error.location.expect("the loop's preparation raised it");
    assert_eq!(
        (location.chunk.as_slice(), location.line),
        (source.as_bytes(), 1)
    );
    assert_eq!(&source[location.start..location.end], "for v = 0, 3, 0");
    assert_eq!(error.hint, None);
}
