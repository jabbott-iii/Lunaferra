//! What lists and tuples share (ADR-0063), and the tuple library, which holds no more than that:
//! `index`, `count`, `slice`, and `unpack`, as the [standard library spec] describes them.
//!
//! `index`, `slice`, and `unpack` take the bounds of a Python slice, `i` and `j`: a negative one
//! counts back from the end, each is cut to fit, and `nil` stands for the default, 0 for `i` and
//! the length for `j`. `index` and `count` compare each element with `==`, element first, as `in`
//! compares them, reading each element as it is when its turn comes, since an `__eq` may change
//! the collection, and count a work unit for each comparison.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#lists-tuples-and-sets

use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{check_any, opt_integer, raise};
use crate::base::push_copy;
use crate::collection::{
    built, check_list, check_tuple, constructor_values, length, list_of, open_collection,
};
use crate::string::{clamp, integer};

/// The tuple functions, by name.
const FUNCTIONS: [(&[u8], NativeFunction); 4] = [
    (b"index", tuple_index),
    (b"count", tuple_count),
    (b"slice", tuple_slice),
    (b"unpack", tuple_unpack),
];

/// Puts the tuple library in `vm`: the table `tuple`, with `index`, `count`, `slice`, and
/// `unpack`, in the table of globals and in the registry's `_LOADED`, which a call of builds a
/// tuple, as `tuple(c)`, and a metatable shared by every tuple whose `__index` is that table, so
/// that `t:count(v)` calls `tuple.count(t, v)` (ADR-0063).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_tuple};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_tuple(&mut vm)?;
/// let source = b"local t = tuple([5, 6, 5]) return t:count(5), t:index(6), #t:slice(1)";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// let expected = [2, 1, 2].map(Value::Integer);
/// assert_eq!(vm.call(chunk, &[])?, expected);
/// # Ok(())
/// # }
/// ```
pub fn open_tuple(vm: &mut Vm) -> Result<(), Error> {
    open_collection(vm, b"tuple", &FUNCTIONS, make_tuple, |heap| {
        heap.create_tuple(&[])
    })
}

/// `tuple([c])`, the `__call` of the library: returns a new tuple of the values of `c`, or an empty
/// one when `c` is `nil` or absent.
fn make_tuple(call: &mut NativeCall<'_>) -> Result<(), Error> {
    constructor_values(call, "tuple")
        .and_then(|values| built(call.heap(), values, Heap::create_tuple))
        .and_then(|tuple| call.push(tuple))
}

/// A list or a tuple, for the functions both libraries hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A list, for the list library's function.
    List,
    /// A tuple, for the tuple library's function.
    Tuple,
}

impl Kind {
    /// Returns the list or the tuple that is argument `n`, or raises `list expected` or
    /// `tuple expected`.
    fn check(self, call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
        match self {
            Self::List => check_list(call, n),
            Self::Tuple => check_tuple(call, n),
        }
    }

    /// Returns the name of the kind, as messages write it.
    const fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Tuple => "tuple",
        }
    }

    /// Returns a new list or tuple of `values`, as a counted reference that the caller owns.
    fn build(self, heap: &mut Heap, values: &[Value]) -> Result<Value, Error> {
        match self {
            Self::List => list_of(heap, values),
            Self::Tuple => heap.create_tuple(values),
        }
    }
}

/// `tuple.index(t, x [, i [, j]])`.
fn tuple_index(call: &mut NativeCall<'_>) -> Result<(), Error> {
    index(call, Kind::Tuple)
}

/// `tuple.count(t, x)`.
fn tuple_count(call: &mut NativeCall<'_>) -> Result<(), Error> {
    count(call, Kind::Tuple)
}

/// `tuple.slice(t [, i [, j]])`.
fn tuple_slice(call: &mut NativeCall<'_>) -> Result<(), Error> {
    slice(call, Kind::Tuple)
}

/// `tuple.unpack(t [, i [, j]])`.
fn tuple_unpack(call: &mut NativeCall<'_>) -> Result<(), Error> {
    unpack(call, Kind::Tuple)
}

/// Returns the list or the tuple that is argument 1, and the positions its arguments `n` and
/// `n + 1` give as the bounds of a Python slice, `i` and `j`: a negative one counts back from the
/// end, each is cut to fit, and `nil` stands for 0 and the length.
fn range(call: &mut NativeCall<'_>, kind: Kind, n: usize) -> Result<(Handle, usize, usize), Error> {
    let sequence = kind.check(call, 1)?;
    let len = length(call.heap(), sequence);
    let start = opt_integer(call, n, 0)?;
    let stop = opt_integer(call, n + 1, integer_of(len))?;
    Ok((sequence, clamp(start, len), clamp(stop, len)))
}

/// Returns `len` as an integer.
fn integer_of(len: usize) -> i64 {
    i64::try_from(len).unwrap_or(i64::MAX)
}

/// Returns the element at `at` of the list or the tuple `sequence` names, as it is now, or `None`
/// past its end.
fn element(heap: &Heap, sequence: Handle, at: usize) -> Option<Value> {
    heap.elements(sequence)
        .ok()
        .and_then(|values| values.get(at).copied())
}

/// Returns the elements from `start` to `stop - 1` of the list or the tuple `sequence` names, none
/// when `start` isn't before `stop`.
pub(crate) fn elements_in(heap: &Heap, sequence: Handle, start: usize, stop: usize) -> Vec<Value> {
    heap.elements(sequence)
        .ok()
        .and_then(|values| values.get(start..stop))
        .unwrap_or_default()
        .to_vec()
}

/// Returns whether `element` equals `wanted`, as `==` finds it, after counting a work unit. The
/// element is held while an `__eq` it calls runs, which may take it out of its collection.
fn matches(call: &mut NativeCall<'_>, element: Value, wanted: Value) -> Result<bool, Error> {
    call.heap()
        .spend(1)
        .and_then(|()| call.heap().increment(element))
        .and_then(|()| {
            let equal = call.equal(element, wanted);
            call.heap().release(element).and(equal)
        })
}

/// Returns the first position from `start` to `stop - 1` of the list or the tuple `sequence`
/// names whose element equals `wanted`, as [`matches`] finds it, or `None`.
pub(crate) fn find(
    call: &mut NativeCall<'_>,
    sequence: Handle,
    wanted: Value,
    start: usize,
    stop: usize,
) -> Result<Option<usize>, Error> {
    let mut at = start;
    while let Some(element) = element(call.heap(), sequence, at).filter(|_| at < stop) {
        if matches(call, element, wanted)? {
            return Ok(Some(at));
        }
        at += 1;
    }
    Ok(None)
}

/// `index(xs, x [, i [, j]])`: returns the first position from `i` to `j - 1` whose element equals
/// `x`, or raises `list.index(x): x not in list` or `tuple.index(x): x not in tuple`.
pub(crate) fn index(call: &mut NativeCall<'_>, kind: Kind) -> Result<(), Error> {
    let (sequence, start, stop) = range(call, kind, 3)?;
    let wanted = check_any(call, 2)?;
    match find(call, sequence, wanted, start, stop)? {
        Some(at) => call.push(integer(at)),
        None => {
            let name = kind.name();
            Err(raise(
                call,
                format!("{name}.index(x): x not in {name}").as_bytes(),
            ))
        }
    }
}

/// `count(xs, x)`: returns how many elements equal `x`.
pub(crate) fn count(call: &mut NativeCall<'_>, kind: Kind) -> Result<(), Error> {
    let sequence = kind.check(call, 1)?;
    let wanted = check_any(call, 2)?;
    let (mut at, mut found) = (0, 0);
    while let Some(element) = element(call.heap(), sequence, at) {
        if matches(call, element, wanted)? {
            found += 1;
        }
        at += 1;
    }
    call.push(integer(found))
}

/// `slice(xs [, i [, j]])`: returns a new list or tuple, of the kind of `xs`, of the elements from
/// `i` to `j - 1`.
pub(crate) fn slice(call: &mut NativeCall<'_>, kind: Kind) -> Result<(), Error> {
    let (sequence, start, stop) = range(call, kind, 2)?;
    copy_of(call, kind, sequence, start, stop)
}

/// Pushes a new list or tuple of the elements from `start` to `stop - 1` of `sequence`, after
/// counting a work unit for each.
pub(crate) fn copy_of(
    call: &mut NativeCall<'_>,
    kind: Kind,
    sequence: Handle,
    start: usize,
    stop: usize,
) -> Result<(), Error> {
    let values = elements_in(call.heap(), sequence, start, stop);
    call.heap()
        .spend(values.len())
        .and_then(|()| kind.build(call.heap(), &values))
        .and_then(|copy| call.push(copy))
}

/// `unpack(xs [, i [, j]])`: returns the elements from `i` to `j - 1`, or raises
/// `too many results to unpack` when the stack has no room for them.
pub(crate) fn unpack(call: &mut NativeCall<'_>, kind: Kind) -> Result<(), Error> {
    let (sequence, start, stop) = range(call, kind, 2)?;
    let values = elements_in(call.heap(), sequence, start, stop);
    if !call.can_push(values.len()) {
        return Err(raise(call, b"too many results to unpack"));
    }
    call.heap().spend(values.len()).and_then(|()| {
        values
            .into_iter()
            .try_for_each(|value| push_copy(call, value))
    })
}
