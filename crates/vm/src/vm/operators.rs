//! The operators and the tests: what the interpreter does for each arithmetic, bitwise, and unary
//! operator, for `#`, for the comparisons, `in`, and `is`, and for the tests of truth. A module of
//! its own because these share the rules of the language spec's "Meanings" and need the heap only
//! for strings and tables; the rules on numbers alone are in `crate::number`.
//!
//! Each operator works on numbers, and on strings where it takes them, without a metamethod. For
//! any other operands it calls the metamethod of the first that has one, then the second's, and
//! raises its error when neither does.

use std::cmp::Ordering;

use super::compare::{Question, sequences};
use super::interpreter::integer;
use super::metamethods::{Finish, Then, is_number};
use super::{Frame, Vm};
use crate::collection::SetOp;
use crate::meta::Event;
use crate::number::{self, Arithmetic, Bitwise};
use crate::{Arenas, Error, Handle, Value};

/// Returns the metamethod event of an arithmetic operator.
const fn arithmetic_event(op: Arithmetic) -> Event {
    match op {
        Arithmetic::Add => Event::Add,
        Arithmetic::Subtract => Event::Sub,
        Arithmetic::Multiply => Event::Mul,
        Arithmetic::Modulo => Event::Mod,
        Arithmetic::Power => Event::Pow,
        Arithmetic::Divide => Event::Div,
        Arithmetic::FloorDivide => Event::IDiv,
    }
}

/// Returns the metamethod event of a bitwise operator.
const fn bitwise_event(op: Bitwise) -> Event {
    match op {
        Bitwise::And => Event::BAnd,
        Bitwise::Or => Event::BOr,
        Bitwise::Xor => Event::BXor,
        Bitwise::ShiftLeft => Event::Shl,
        Bitwise::ShiftRight => Event::Shr,
    }
}

/// Returns whether two values compare without a metamethod: two numbers, or two strings. Two
/// lists, two tuples, and two sets compare before this is asked.
const fn ordered(a: Value, b: Value) -> bool {
    is_number(a) && is_number(b) || matches!((a, b), (Value::String(_), Value::String(_)))
}

/// Returns whether `a op b` for an arithmetic operator takes a list, a tuple, or a set without a
/// metamethod: `+` of two lists or two tuples, `*` of one and a number, in either order, and `-` of
/// two sets.
const fn collection_arithmetic(op: Arithmetic, a: Value, b: Value) -> bool {
    match op {
        Arithmetic::Add => sequences(a, b),
        Arithmetic::Multiply => {
            matches!(a, Value::List(_) | Value::Tuple(_)) && is_number(b)
                || is_number(a) && matches!(b, Value::List(_) | Value::Tuple(_))
        }
        Arithmetic::Subtract => matches!((a, b), (Value::Set(_), Value::Set(_))),
        Arithmetic::Modulo | Arithmetic::Power | Arithmetic::Divide | Arithmetic::FloorDivide => {
            false
        }
    }
}

/// Returns the set operator a bitwise operator is for two sets: `|`, `&`, or `^`.
const fn set_operator(op: Bitwise) -> Option<SetOp> {
    match op {
        Bitwise::Or => Some(SetOp::Union),
        Bitwise::And => Some(SetOp::Intersection),
        Bitwise::Xor => Some(SetOp::SymmetricDifference),
        Bitwise::ShiftLeft | Bitwise::ShiftRight => None,
    }
}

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
    /// Puts `a op b` in register `dst`, or calls the operator's metamethod. Two strings with `+`
    /// join into a new string, and so do two lists or two tuples into a new one; a list or a tuple
    /// `*` an integer repeats it; and `-` of two sets is their difference (ADR-0026).
    pub(super) fn arithmetic(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        op: Arithmetic,
        a: Value,
        b: Value,
    ) -> Result<(), Error> {
        let needs = Self::needs_arithmetic_metamethod(op == Arithmetic::Add, a, b)
            && !collection_arithmetic(op, a, b);
        self.binary(
            frame,
            dst,
            (a, b),
            arithmetic_event(op),
            needs,
            move |vm, a, b| match (op, a, b) {
                (Arithmetic::Add, Value::String(a), Value::String(b)) => vm.join_strings(a, b),
                (Arithmetic::Add, Value::List(a), Value::List(b)) => {
                    vm.heap.concatenate(a, b, Value::List)
                }
                (Arithmetic::Add, Value::Tuple(a), Value::Tuple(b)) => {
                    vm.heap.concatenate(a, b, Value::Tuple)
                }
                (Arithmetic::Multiply, Value::List(list), times)
                | (Arithmetic::Multiply, times, Value::List(list))
                    if is_number(times) =>
                {
                    vm.heap.repeat(list, times, Value::List)
                }
                (Arithmetic::Multiply, Value::Tuple(tuple), times)
                | (Arithmetic::Multiply, times, Value::Tuple(tuple))
                    if is_number(times) =>
                {
                    vm.heap.repeat(tuple, times, Value::Tuple)
                }
                (Arithmetic::Subtract, Value::Set(a), Value::Set(b)) => {
                    vm.heap.set_operation(SetOp::Difference, a, b)
                }
                _ => number::arithmetic(op, a, b),
            },
        )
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

    /// Puts `a op b` in register `dst`, for a bitwise operator, or calls its metamethod: two
    /// integers take it without one, and so do two sets `|`, `&`, and `^`, which give their union,
    /// intersection, and symmetric difference (ADR-0026).
    pub(super) fn bitwise(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        op: Bitwise,
        a: Value,
        b: Value,
    ) -> Result<(), Error> {
        let sets = match (a, b, set_operator(op)) {
            (Value::Set(a), Value::Set(b), Some(op)) => Some((op, a, b)),
            _ => None,
        };
        let needs = !matches!((a, b), (Value::Integer(_), Value::Integer(_))) && sets.is_none();
        self.binary(
            frame,
            dst,
            (a, b),
            bitwise_event(op),
            needs,
            move |vm, a, b| match sets {
                Some((op, a, b)) => vm.heap.set_operation(op, a, b),
                None => number::bitwise(op, a, b),
            },
        )
    }

    /// Puts what `operator` gives for register `src` in register `dst`, for unary `+`, which takes
    /// only numbers and has no metamethod (ADR-0024).
    pub(super) fn unary(
        &mut self,
        frame: &Frame,
        dst: u8,
        src: u8,
        operator: fn(Value) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        operator(self.register(frame, src))
            .and_then(|value| self.put(super::interpreter::slot(frame, dst), value))
    }

    /// Puts `#R[src]` in register `dst`: a string's length in bytes, a list's, a tuple's, or a
    /// set's exact length, or the result of the value's `__len` metamethod, or a table's border
    /// when it has none. A string or a collection never calls `__len`.
    pub(super) fn length(&mut self, frame: &mut Frame, dst: u8, src: u8) -> Result<(), Error> {
        let value = self.register(frame, src);
        let needs = !matches!(
            value,
            Value::String(_) | Value::List(_) | Value::Tuple(_) | Value::Set(_)
        );
        self.binary(
            frame,
            dst,
            (value, value),
            Event::Len,
            needs,
            |vm, value, _| vm.raw_length(value),
        )
    }

    /// Returns `#value` without a metamethod: a string's length in bytes, a list's, a tuple's, or
    /// a set's exact length, or a table's border.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Length`] for a value of any other type.
    pub(super) fn raw_length(&mut self, value: Value) -> Result<Value, Error> {
        match value {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .map(|bytes| integer(bytes.len())),
            Value::Table(handle) => self.heap.table_length(handle).map(Value::Integer),
            Value::List(handle) | Value::Tuple(handle) => self
                .heap
                .elements(handle)
                .map(|values| integer(values.len())),
            Value::Set(handle) => self.heap.set_len(handle).map(integer),
            other => Err(Error::Length(other.type_name())),
        }
    }

    /// Runs `EQ` on `a` and `b`, skipping the next instruction unless their equality is `jump_if`:
    /// two tables, or two userdata, that aren't the same object are equal when the `__eq`
    /// metamethod of the first that has one says so; two lists or two tuples when they have the
    /// same length and each pair of elements is equal, by `==`; two sets when they have the same
    /// members; and every other pair compares without metamethods.
    pub(super) fn equal(
        &mut self,
        frame: &mut Frame,
        a: Value,
        b: Value,
        jump_if: bool,
    ) -> Result<(), Error> {
        if self.resuming(frame) || sequences(a, b) && a != b {
            return self
                .comparison(frame, Question::Equal(a, b))
                .map(|answer| Self::finish_test(frame, answer, jump_if));
        }
        if let (Value::Set(x), Value::Set(y)) = (a, b) {
            return self
                .heap
                .sets_equal(x, y)
                .map(|equal| branch_on(frame, equal, jump_if));
        }
        let handler = match (a, b) {
            (Value::Table(x), Value::Table(y)) | (Value::Userdata(x), Value::Userdata(y))
                if x != y =>
            {
                self.binary_handler(a, b, Event::Eq)
            }
            _ => Ok(Value::Nil),
        };
        handler.and_then(|handler| {
            if handler == Value::Nil {
                self.heap
                    .raw_equal(a, b)
                    .map(|equal| branch_on(frame, equal, jump_if))
            } else {
                let at = self.stack.len();
                let finish = Finish::Truth(Then::Branch(jump_if));
                self.call_meta(frame, handler, &[a, b], at, finish)
            }
        })
    }

    /// Runs an ordering test: `a < b`, or `a <= b` when `or_equal` is set, skipping the next
    /// instruction unless its result is `jump_if`. Two numbers and two strings compare without a
    /// metamethod; two lists or two tuples by the first pair of elements that isn't equal, or by
    /// their lengths, as Python orders them; two sets as a subset of the other; and any other pair
    /// calls the `__lt` or `__le` metamethod of the first that has one.
    pub(super) fn compare(
        &mut self,
        frame: &mut Frame,
        a: Value,
        b: Value,
        or_equal: bool,
        jump_if: bool,
    ) -> Result<(), Error> {
        if self.resuming(frame) || sequences(a, b) {
            return self
                .comparison(frame, Question::Order(a, b, or_equal))
                .map(|answer| Self::finish_test(frame, answer, jump_if));
        }
        if let (Value::Set(x), Value::Set(y)) = (a, b) {
            return self
                .heap
                .subset(x, y, !or_equal)
                .map(|result| branch_on(frame, result, jump_if));
        }
        let event = if or_equal { Event::Le } else { Event::Lt };
        let handler = if ordered(a, b) {
            Ok(Value::Nil)
        } else {
            self.binary_handler(a, b, event)
        };
        handler.and_then(|handler| {
            if handler == Value::Nil {
                self.order(a, b, or_equal)
                    .map(|result| branch_on(frame, result, jump_if))
            } else {
                let at = self.stack.len();
                let finish = Finish::Truth(Then::Branch(jump_if));
                self.call_meta(frame, handler, &[a, b], at, finish)
            }
        })
    }

    /// Runs `IN`: `key in container`, skipping the next instruction unless its result is
    /// `jump_if`. A container whose metatable has `__contains` decides by calling it with itself
    /// and the key, and the truth of its result is the answer (ADR-0024). Otherwise a list or a
    /// tuple holds the key when an element `==` it, and a set when a member equals it as a table's
    /// key does.
    pub(super) fn membership(
        &mut self,
        frame: &mut Frame,
        key: Value,
        container: Value,
        jump_if: bool,
    ) -> Result<(), Error> {
        if self.resuming(frame) {
            return self
                .comparison(frame, Question::Contains(container, key))
                .map(|answer| Self::finish_test(frame, answer, jump_if));
        }
        self.heap
            .metamethod(container, Event::Contains)
            .and_then(|handler| {
                if handler == Value::Nil {
                    match container {
                        Value::List(_) | Value::Tuple(_) => self
                            .comparison(frame, Question::Contains(container, key))
                            .map(|answer| Self::finish_test(frame, answer, jump_if)),
                        _ => self
                            .contains(key, container)
                            .map(|found| branch_on(frame, found, jump_if)),
                    }
                } else {
                    let at = self.stack.len();
                    let finish = Finish::Truth(Then::Branch(jump_if));
                    self.call_meta(frame, handler, &[container, key], at, finish)
                }
            })
    }

    /// Returns whether `a < b`, or `a <= b` when `or_equal` is set, without metamethods: for two
    /// numbers by value, and for two strings by their bytes, as C's `strcmp` orders them.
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

    /// Returns whether `key in container`: whether a table has an entry for `key`, or a set a
    /// member equal to it, without metamethods, or whether a string occurs in another as plain text
    /// (ADR-0024).
    ///
    /// # Errors
    ///
    /// Returns [`Error::MembershipInString`] when `container` is a string and `key` isn't,
    /// [`Error::Unhashable`] when `container` is a table or a set and `key` a list or a set, and
    /// [`Error::Membership`] when `container` is neither a table, a set, nor a string.
    pub(super) fn contains(&mut self, key: Value, container: Value) -> Result<bool, Error> {
        match (key, container) {
            (_, Value::Set(set)) => self.heap.set_contains(set, key),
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
}

/// Moves `frame` past the next instruction unless `result` is `jump_if`, as [`branch`] does, for a
/// test whose handler returns nothing.
fn branch_on(frame: &mut Frame, result: bool, jump_if: bool) {
    branch(frame, result, jump_if);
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
