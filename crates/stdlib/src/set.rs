//! The set library (ADR-0063): the table `set`, which a call of builds a set, with Python's set
//! methods, as the [standard library spec] describes them. A method that takes another collection
//! takes a set as it is, and a list, a tuple, or a table's sequence as the set of its values, built
//! for the call. Each function counts a work unit for each member it adds, removes, or looks at.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#lists-tuples-and-sets

use lunaferra_vm::{Arenas, Error, Handle, NativeCall, NativeFunction, SetOp, Value, Vm};

use crate::arguments::{check_any, raise, value};
use crate::collection::{
    built, check_set, constructor_values, open_collection, set_handle, set_of, source_values,
};

/// The set functions, by name.
const FUNCTIONS: [(&[u8], NativeFunction); 13] = [
    (b"add", add),
    (b"remove", remove),
    (b"discard", discard),
    (b"pop", pop),
    (b"clear", clear),
    (b"copy", copy),
    (b"union", union),
    (b"intersection", intersection),
    (b"difference", difference),
    (b"symmetric_difference", symmetric_difference),
    (b"issubset", issubset),
    (b"issuperset", issuperset),
    (b"isdisjoint", isdisjoint),
];

/// Puts the set library in `vm`: the table `set`, with `add`, `remove`, `discard`, `pop`, `clear`,
/// `copy`, `union`, `intersection`, `difference`, `symmetric_difference`, `issubset`,
/// `issuperset`, and `isdisjoint`, in the table of globals and in the registry's `_LOADED`, which a
/// call of builds a set, as `set(c)`, and a metatable shared by every set whose `__index` is that
/// table, so that `s:add(v)` calls `set.add(s, v)` (ADR-0063).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_set};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_set(&mut vm)?;
/// let source = b"local s = set([1, 2]) s:add(3) return #s:union([4, 1]), s:issubset((1, 2, 3))";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// assert_eq!(vm.call(chunk, &[])?, [Value::Integer(4), Value::Boolean(true)]);
/// # Ok(())
/// # }
/// ```
pub fn open_set(vm: &mut Vm) -> Result<(), Error> {
    open_collection(vm, b"set", &FUNCTIONS, make_set, |heap| heap.create_set(0))
}

/// `set([c])`, the `__call` of the library: returns a new set of the values of `c`, or an empty one
/// when `c` is `nil` or absent (ADR-0055).
fn make_set(call: &mut NativeCall<'_>) -> Result<(), Error> {
    constructor_values(call, "set")
        .and_then(|values| built(call.heap(), values, set_of))
        .and_then(|set| call.push(set))
}

/// `set.add(s, x)`: adds `x`, unless `s` holds an equal member already.
fn add(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    let member = check_any(call, 2)?;
    call.heap()
        .spend(1)
        .and_then(|()| call.heap().set_add(set, member))
}

/// `set.remove(s, x)`: removes the member equal to `x`, or raises `set.remove(x): x not in set`.
fn remove(call: &mut NativeCall<'_>) -> Result<(), Error> {
    take_out(call).and_then(|removed| {
        if removed {
            Ok(())
        } else {
            Err(raise(call, b"set.remove(x): x not in set"))
        }
    })
}

/// `set.discard(s, x)`: removes the member equal to `x`, if `s` has one.
fn discard(call: &mut NativeCall<'_>) -> Result<(), Error> {
    take_out(call).map(drop)
}

/// Removes the member of the set argument 1 that equals argument 2, and returns whether there was
/// one.
fn take_out(call: &mut NativeCall<'_>) -> Result<bool, Error> {
    let set = check_set(call, 1)?;
    let member = check_any(call, 2)?;
    call.heap()
        .spend(1)
        .and_then(|()| call.heap().set_remove(set, member))
}

/// `set.pop(s)`: removes and returns the member `next` would visit first, or raises
/// `pop from an empty set`.
fn pop(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    call.heap()
        .spend(1)
        .and_then(|()| call.heap().set_next(set, Value::Nil))
        .and_then(|first| match first {
            Some(member) => call
                .heap()
                .set_remove(set, member)
                .and_then(|_| call.push(member)),
            None => Err(raise(call, b"pop from an empty set")),
        })
}

/// `set.clear(s)`: removes every member.
fn clear(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    let len = call.heap().set_len(set).unwrap_or_default();
    call.heap()
        .spend(len)
        .and_then(|()| call.heap().set_clear(set))
}

/// `set.copy(s)`: returns a new set of the members of `s`.
fn copy(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    call.heap()
        .set_operation(SetOp::Union, set, set)
        .and_then(|copy| call.push(copy))
}

/// `set.union(s, ...)`: returns a new set of the members of `s` and of each other collection.
fn union(call: &mut NativeCall<'_>) -> Result<(), Error> {
    combine(call, SetOp::Union)
}

/// `set.intersection(s, ...)`: returns a new set of the members of `s` that each other collection
/// holds.
fn intersection(call: &mut NativeCall<'_>) -> Result<(), Error> {
    combine(call, SetOp::Intersection)
}

/// `set.difference(s, ...)`: returns a new set of the members of `s` that no other collection
/// holds.
fn difference(call: &mut NativeCall<'_>) -> Result<(), Error> {
    combine(call, SetOp::Difference)
}

/// Returns a new set of the members `op` takes from the set argument 1 and each later argument in
/// turn, or a copy of the set without a later argument, as Python's `union`, `intersection`, and
/// `difference` with any number of arguments do.
fn combine(call: &mut NativeCall<'_>, op: SetOp) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    let count = call.arguments().len();
    let copy = call.heap().set_operation(SetOp::Union, set, set);
    (2..=count)
        .fold(copy, |combined, n| {
            combined.and_then(|so_far| {
                let next = set_handle(so_far)
                    .ok_or(Error::OutOfMemory)
                    .and_then(|so_far| {
                        with_set_of(call, n, |call, other| {
                            call.heap().set_operation(op, so_far, other)
                        })
                    });
                call.heap().release(so_far).and(next)
            })
        })
        .and_then(|combined| call.push(combined))
}

/// `set.symmetric_difference(s, c)`: returns a new set of the members of one of `s` and `c` but not
/// both.
fn symmetric_difference(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    with_set_of(call, 2, |call, other| {
        call.heap()
            .set_operation(SetOp::SymmetricDifference, set, other)
    })
    .and_then(|result| call.push(result))
}

/// `set.issubset(s, c)`: returns whether `c` holds every member of `s`.
fn issubset(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    with_set_of(call, 2, |call, other| call.heap().set_is_subset(set, other))
        .and_then(|subset| call.push(Value::Boolean(subset)))
}

/// `set.issuperset(s, c)`: returns whether `s` holds every member of `c`.
fn issuperset(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    with_set_of(call, 2, |call, other| call.heap().set_is_subset(other, set))
        .and_then(|superset| call.push(Value::Boolean(superset)))
}

/// `set.isdisjoint(s, c)`: returns whether `s` and `c` have no member in common.
fn isdisjoint(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = check_set(call, 1)?;
    with_set_of(call, 2, |call, other| {
        call.heap()
            .set_operation(SetOp::Intersection, set, other)
            .and_then(|both| {
                let none = set_handle(both).is_none_or(|both| call.heap().set_len(both) == Ok(0));
                call.heap().release(both).map(|()| none)
            })
    })
    .and_then(|disjoint| call.push(Value::Boolean(disjoint)))
}

/// Returns what `operate` returns for the set argument `n` is, or for a new set of the values of a
/// list, a tuple, or a table's sequence that argument `n` is, which is released after; or raises
/// `list, tuple, set, or table expected` for a value of any other type.
fn with_set_of<R>(
    call: &mut NativeCall<'_>,
    n: usize,
    operate: impl FnOnce(&mut NativeCall<'_>, Handle) -> Result<R, Error>,
) -> Result<R, Error> {
    match value(call, n) {
        Value::Set(handle) => operate(call, handle),
        _ => source_values(call, n)
            .and_then(|values| built(call.heap(), values, set_of))
            .and_then(|made| {
                let result = set_handle(made)
                    .ok_or(Error::OutOfMemory)
                    .and_then(|handle| operate(call, handle));
                call.heap().release(made).and(result)
            }),
    }
}
