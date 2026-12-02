//! The operators and the tests: what the interpreter does for each arithmetic, bitwise, and unary
//! operator, for `#`, for the comparisons, `in`, and `is`, and for the tests of truth. A module of
//! its own because these share the rules of the language spec's "Meanings" and need the heap only
//! for strings and tables; the rules on numbers alone are in `crate::number`.
//!
//! No value has a metatable until M2.10, so every operator here works on numbers, strings, and
//! tables as they are, and raises its error for any other value.

use std::cmp::Ordering;

use super::interpreter::{integer, slot};
use super::{Frame, Vm};
use crate::number::{self, Arithmetic, Bitwise};
use crate::{Arenas, Error, Handle, Value};

/// Moves `frame` past the next instruction, a jump, unless a test's `result` is `jump_if`, as each
/// test of the bytecode spec's "Jumps and tests" does. Returns `None`: the frame goes on.
pub(super) const fn branch(frame: &mut Frame, result: bool, jump_if: bool) -> Option<usize> {
    if result != jump_if {
        frame.pc = frame.pc.saturating_add(1);
    }
    None
}

/// Returns whether `needle` occurs in `haystack`, in time linear in their lengths, by the
/// Knuth–Morris–Pratt search, so that no pair of strings makes `in` run long. The empty string
/// occurs in every string.
fn occurs(needle: &[u8], haystack: &[u8]) -> Result<bool, Error> {
    let Some(rest) = needle.get(1..) else {
        return Ok(true);
    };
    // `border[i]` is the length of the longest proper prefix of `needle[..=i]` that ends it too.
    let mut border = Vec::new();
    border
        .try_reserve_exact(needle.len())
        .map_err(Error::from)
        .map(|()| {
            border.push(0);
            let mut matched = 0;
            for &byte in rest {
                matched = advance(needle, &border, matched, byte);
                border.push(matched);
            }
            let mut matched = 0;
            haystack.iter().any(|&byte| {
                matched = advance(needle, &border, matched, byte);
                matched == needle.len()
            })
        })
}

/// Returns how much of `needle` is matched after `byte`, when `matched` bytes of it were matched
/// before: one more if `byte` comes next in it, or the most that a shorter match leaves. `matched`
/// is less than the needle's length, and `border` holds its value for each byte before.
fn advance(needle: &[u8], border: &[usize], mut matched: usize, byte: u8) -> usize {
    while matched > 0 && needle.get(matched) != Some(&byte) {
        matched = border.get(matched - 1).copied().unwrap_or(0);
    }
    if needle.get(matched) == Some(&byte) {
        matched + 1
    } else {
        matched
    }
}

impl Vm {
    /// Puts `a op b` in register `dst`. Two strings with `+` join into a new string.
    pub(super) fn arithmetic(
        &mut self,
        frame: &Frame,
        dst: u8,
        op: Arithmetic,
        a: Value,
        b: Value,
    ) -> Result<(), Error> {
        let result = match (op, a, b) {
            (Arithmetic::Add, Value::String(a), Value::String(b)) => self.join_strings(a, b),
            _ => number::arithmetic(op, a, b),
        };
        result.and_then(|value| self.put(slot(frame, dst), value))
    }

    /// Returns a new string, the bytes of `a` followed by those of `b`, as a counted reference.
    fn join_strings(&mut self, a: Handle, b: Handle) -> Result<Value, Error> {
        let mut joined = Vec::new();
        self.heap
            .string_bytes(a)
            .and_then(|a| {
                self.heap.string_bytes(b).and_then(|b| {
                    joined
                        .try_reserve_exact(a.len().saturating_add(b.len()))
                        .map_err(Error::from)
                        .map(|()| {
                            joined.extend_from_slice(a);
                            joined.extend_from_slice(b);
                        })
                })
            })
            .and_then(|()| self.heap.create_string(&joined))
    }

    /// Puts `a op b` in register `dst`, for a bitwise operator.
    pub(super) fn bitwise(
        &mut self,
        frame: &Frame,
        dst: u8,
        op: Bitwise,
        a: Value,
        b: Value,
    ) -> Result<(), Error> {
        number::bitwise(op, a, b).and_then(|value| self.put(slot(frame, dst), value))
    }

    /// Puts what `operator` gives for register `src` in register `dst`, for a unary operator on
    /// numbers.
    pub(super) fn unary(
        &mut self,
        frame: &Frame,
        dst: u8,
        src: u8,
        operator: fn(Value) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        operator(self.register(frame, src)).and_then(|value| self.put(slot(frame, dst), value))
    }

    /// Puts `not R[src]` in register `dst`.
    pub(super) fn not(&mut self, frame: &Frame, dst: u8, src: u8) -> Result<(), Error> {
        self.heap
            .truth(self.register(frame, src))
            .and_then(|truth| self.put(slot(frame, dst), Value::Boolean(!truth)))
    }

    /// Puts `#R[src]` in register `dst`: a string's length in bytes, or a table's border.
    pub(super) fn length(&mut self, frame: &Frame, dst: u8, src: u8) -> Result<(), Error> {
        let length = match self.register(frame, src) {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .map(|bytes| integer(bytes.len())),
            Value::Table(handle) => self.heap.table_length(handle).map(Value::Integer),
            other => Err(Error::Length(other.type_name())),
        };
        length.and_then(|length| self.put(slot(frame, dst), length))
    }

    /// Returns whether `a < b`, or `a <= b` when `or_equal` is set: for two numbers by value, and
    /// for two strings by their bytes, as C's `strcmp` orders them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Compare`] for any other pair, naming `a`'s type, then `b`'s.
    pub(super) fn order(&self, a: Value, b: Value, or_equal: bool) -> Result<bool, Error> {
        let numbers = if or_equal {
            number::less_equal(a, b)
        } else {
            number::less_than(a, b)
        };
        match (numbers, a, b) {
            (Some(result), _, _) => Ok(result),
            (None, Value::String(a), Value::String(b)) => self.heap.string_bytes(a).and_then(|a| {
                self.heap.string_bytes(b).map(|b| match a.cmp(b) {
                    Ordering::Less => true,
                    Ordering::Equal => or_equal,
                    Ordering::Greater => false,
                })
            }),
            _ => Err(Error::Compare {
                left: a.type_name(),
                right: b.type_name(),
            }),
        }
    }

    /// Returns whether `key in container`: whether a table has an entry for `key`, without
    /// metamethods, or whether a string occurs in another as plain text (ADR-0024).
    ///
    /// # Errors
    ///
    /// Returns [`Error::MembershipInString`] when `container` is a string and `key` isn't, and
    /// [`Error::Membership`] when `container` is neither a table nor a string.
    pub(super) fn contains(&mut self, key: Value, container: Value) -> Result<bool, Error> {
        match (key, container) {
            (_, Value::Table(table)) => self.heap.table_get(table, key).and_then(|value| {
                self.heap
                    .release(value)
                    .map(|()| !matches!(value, Value::Nil))
            }),
            (Value::String(needle), Value::String(haystack)) => {
                self.heap.string_bytes(needle).and_then(|needle| {
                    self.heap
                        .string_bytes(haystack)
                        .and_then(|haystack| occurs(needle, haystack))
                })
            }
            (other, Value::String(_)) => Err(Error::MembershipInString(other.type_name())),
            (_, other) => Err(Error::Membership(other.type_name())),
        }
    }

    /// Runs `TESTSET`: copies register `src` to register `dst` when its truth is `jump_if`, and
    /// skips the next instruction otherwise.
    pub(super) fn test_set(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        src: u8,
        jump_if: bool,
    ) -> Result<Option<usize>, Error> {
        let value = self.register(frame, src);
        self.heap.truth(value).and_then(|truth| {
            if truth == jump_if {
                self.copy_to(slot(frame, dst), value).map(|()| None)
            } else {
                Ok(branch(frame, truth, jump_if))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_needle_occurs_where_its_bytes_appear_in_order() {
        let cases: [(&[u8], &[u8], bool); 11] = [
            (b"", b"", true),
            (b"", b"abc", true),
            (b"b", b"abc", true),
            (b"abc", b"abc", true),
            (b"abcd", b"abc", false),
            (b"ac", b"abc", false),
            (b"aab", b"aaab", true),
            (b"abab", b"abaabab", true),
            (b"abac", b"ababac", true),
            (b"\0", b"a\0b", true),
            // After `aa`, the `b` must fall back twice, to no match; one step back would keep an
            // `a` matched and find `aaa` in the `baa` that follows.
            (b"aaa", b"aabaa", false),
        ];
        for (needle, haystack, found) in cases {
            assert_eq!(
                occurs(needle, haystack),
                Ok(found),
                "{needle:?} {haystack:?}"
            );
        }
    }

    #[test]
    fn a_search_runs_in_time_linear_in_the_lengths() {
        // A naive search compares about 500,000 bytes at each of 500,000 places.
        let haystack = vec![b'a'; 1_000_000];
        let mut needle = vec![b'a'; 500_000];
        needle.push(b'b');
        assert_eq!(occurs(&needle, &haystack), Ok(false));
    }
}
