//! Invariant 4 of the language spec for strings: for every string `s` and integers `i` and `j`,
//! `string.sub(s, i, j)` returns the bytes Python's `s[i:j]` returns, and `string.sub(s, i)` the
//! bytes `s[i:]` returns (ADR-0023: ranges stop before their end). A property test generates
//! strings of any bytes and positions, many of them at the ends of the 64-bit integers, calls
//! `string.sub` with them as integer values, and compares its result with a `slice` function
//! written here from Python's rules.

use lunaferra_stdlib::open_string;
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Value, Vm};

/// A call of `string.sub`: its string, its start, and its end when the call passes one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sub {
    bytes: Vec<u8>,
    start: i64,
    end: Option<i64>,
}

/// Returns `position` as Python makes a slice's bound for a sequence of `len` items: a negative
/// position counts back from the end, and a bound past either end is cut to fit, computed without
/// overflow.
fn bound(position: i64, len: usize) -> usize {
    let len = i128::try_from(len).expect("a length fits");
    let position = i128::from(position);
    let from_start = if position < 0 {
        position + len
    } else {
        position
    };
    usize::try_from(from_start.clamp(0, len)).expect("a bound within the string fits")
}

/// Returns what Python's `s[i:j]` returns for `s`, `i`, and `j`, or `s[i:]` without `j`: the bytes
/// from bound i to bound j, and none when bound j comes before bound i.
fn slice(Sub { bytes, start, end }: &Sub) -> Vec<u8> {
    let from = bound(*start, bytes.len());
    let to = end.map_or(bytes.len(), |end| bound(end, bytes.len()));
    bytes.get(from..to.max(from)).unwrap_or_default().to_vec()
}

/// A state with the string library, and its `string.sub`.
struct State {
    vm: Vm,
    sub: Value,
}

impl State {
    /// Returns a state with seed 0 and the string library, and its `string.sub`.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_string(&mut vm).expect("the string library opens");
        let chunk = vm
            .load_text(b"return string.sub", b"=sub", None)
            .expect("the source compiles");
        let sub = vm.call(chunk, &[]).expect("the chunk runs");
        vm.heap_mut().release(chunk).expect("a release");
        let [sub] = sub[..] else {
            panic!("the chunk returns one value: {sub:?}");
        };
        Self { vm, sub }
    }

    /// Returns what `string.sub` returns for `case`, or its error's text.
    fn sub(&mut self, case: &Sub) -> Result<Vec<u8>, String> {
        let heap = self.vm.heap_mut();
        let string = heap.create_string(&case.bytes).expect("a string");
        let mut arguments = vec![string, Value::Integer(case.start)];
        arguments.extend(case.end.map(Value::Integer));
        let results = self.vm.call(self.sub, &arguments);
        let heap = self.vm.heap_mut();
        heap.release(string).expect("a release");
        let results = results.map_err(|error| {
            String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned()
        })?;
        let bytes = match results[..] {
            [Value::String(handle)] => self
                .vm
                .heap()
                .string_bytes(handle)
                .map(<[u8]>::to_vec)
                .map_err(|error| error.to_string()),
            _ => Err(format!("string.sub returned {results:?}")),
        };
        for value in results {
            self.vm.heap_mut().release(value).expect("a release");
        }
        bytes
    }
}

/// Returns a position chosen from `source`: near the string, near one end of the integers, or any.
fn position(source: &mut Source) -> i64 {
    let small = i64::try_from(source.below(51)).expect("a small number fits") - 25;
    match source.below(4) {
        0 | 1 => small,
        2 => {
            if source.below(2) == 0 {
                i64::MIN.saturating_add(small.abs())
            } else {
                i64::MAX.saturating_sub(small.abs())
            }
        }
        _ => source.below(u64::MAX).cast_signed(),
    }
}

/// Returns a call of `string.sub` from `source`: a string of up to 20 bytes of any value, a start,
/// and an end in three of every four calls. The short strings and small positions come first while
/// shrinking, since a choice near zero gives a small number.
fn generate(source: &mut Source) -> Sub {
    let len = usize::try_from(source.below(21)).expect("a length fits");
    let bytes = (0..len)
        .map(|_| u8::try_from(source.below(256)).expect("a byte fits"))
        .collect();
    let start = position(source);
    let end = (source.below(4) != 0).then(|| position(source));
    Sub { bytes, start, end }
}

#[test]
fn string_sub_returns_what_python_s_slices_return() {
    Config::default()
        .with_cases(2_000)
        .assert(generate, |case: &Sub| {
            let expected = slice(case);
            State::new().sub(case).and_then(|bytes| {
                if bytes == expected {
                    Ok(())
                } else {
                    Err(format!("returned {bytes:?}, expected {expected:?}"))
                }
            })
        });
}

#[test]
fn string_sub_at_the_ends_of_the_integers_cuts_the_range_to_the_string() {
    let mut state = State::new();
    let cases = [
        (i64::MIN, None, b"Lunaferra".as_slice()),
        (i64::MIN, Some(i64::MAX), b"Lunaferra"),
        (i64::MAX, None, b""),
        (i64::MIN, Some(i64::MIN), b""),
        (-9, Some(1), b"L"),
        (-10, Some(-8), b"L"),
        (2, Some(-2), b"nafer"),
        (5, Some(2), b""),
        (9, None, b""),
        (-1, None, b"a"),
    ];
    for (start, end, expected) in cases {
        let case = Sub {
            bytes: b"Lunaferra".to_vec(),
            start,
            end,
        };
        assert_eq!(state.sub(&case), Ok(expected.to_vec()), "{case:?}");
        assert_eq!(slice(&case), expected, "{case:?}");
    }
}

#[test]
fn string_sub_of_the_empty_string_is_empty_for_every_range() {
    let mut state = State::new();
    for (start, end) in [(0, None), (-1, Some(1)), (i64::MIN, Some(i64::MAX))] {
        let case = Sub {
            bytes: Vec::new(),
            start,
            end,
        };
        assert_eq!(state.sub(&case), Ok(Vec::new()), "{case:?}");
        assert_eq!(slice(&case), Vec::<u8>::new(), "{case:?}");
    }
}
