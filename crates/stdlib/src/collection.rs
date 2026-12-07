//! What the `list`, `tuple`, and `set` libraries share (ADR-0063): the opener that makes each
//! global its library's table, which a call of builds a collection through its metatable's
//! `__call`, and gives the type a shared metatable whose `__index` is the library; the reader of
//! the values a constructor or a method takes from another collection; the builders of new lists
//! and sets; and the checks of a collection argument.
//!
//! A function that reads another collection takes a list's or a tuple's elements, a set's members
//! in the order `next` visits them, or a table's values at the keys 0 to `#t - 1` read without
//! metamethods, as `rawlen` and `rawget` read them, and counts a work unit for each before it
//! reads them.

use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{raise, table_handle, type_error, type_name, value};
use crate::base::{loaded, set};

/// What a function that reads another collection's values takes, as its argument errors name it.
pub(crate) const SOURCES: &str = "list, tuple, set, or table";

/// Puts a collection library in `vm`: the table `name`, with each of `functions`, in the table of
/// globals and in the registry's `_LOADED`, whose metatable's `__call` is `constructor`, so that
/// `name(c)` builds a collection; and a metatable, shared by every value of the type of the value
/// `sample` makes, whose `__index` is the table, so that `xs:append(v)` calls `list.append(xs, v)`.
pub(crate) fn open_collection(
    vm: &mut Vm,
    name: &[u8],
    functions: &[(&[u8], NativeFunction)],
    constructor: NativeFunction,
    sample: fn(&mut Heap) -> Result<Value, Error>,
) -> Result<(), Error> {
    let globals = vm.globals();
    vm.registry().and_then(|registry| {
        let heap = vm.heap_mut();
        heap.create_table(0, functions.len()).and_then(|library| {
            let opened = functions
                .iter()
                .try_for_each(|&(name, function)| field(heap, library, name, function))
                .and_then(|()| callable(heap, library, constructor))
                .and_then(|()| type_metatable(heap, library, sample))
                .and_then(|()| set(heap, globals, name, library))
                .and_then(|()| loaded(heap, registry))
                .and_then(|loaded| {
                    let set = set(heap, loaded, name, library);
                    heap.release(loaded).and(set)
                });
            heap.release(library).and(opened)
        })
    })
}

/// Sets the field `name` of `table` to a new native function of `function`.
fn field(
    heap: &mut Heap,
    table: Value,
    name: &[u8],
    function: NativeFunction,
) -> Result<(), Error> {
    heap.create_native(function).and_then(|native| {
        let set = set(heap, table, name, native);
        heap.release(native).and(set)
    })
}

/// Gives `library` a metatable whose `__call` is `constructor`.
fn callable(heap: &mut Heap, library: Value, constructor: NativeFunction) -> Result<(), Error> {
    heap.create_table(0, 1).and_then(|metatable| {
        let set = field(heap, metatable, b"__call", constructor)
            .and_then(|()| heap.set_metatable(library, table_handle(metatable)));
        heap.release(metatable).and(set)
    })
}

/// Gives the type of the value `sample` makes a shared metatable whose `__index` is `library`, as
/// the string library gives strings theirs.
fn type_metatable(
    heap: &mut Heap,
    library: Value,
    sample: fn(&mut Heap) -> Result<Value, Error>,
) -> Result<(), Error> {
    heap.create_table(0, 1).and_then(|metatable| {
        let set = set(heap, metatable, b"__index", library).and_then(|()| {
            sample(heap).and_then(|value| {
                let set = heap.set_metatable(value, table_handle(metatable));
                heap.release(value).and(set)
            })
        });
        heap.release(metatable).and(set)
    })
}

/// Returns the handle of `value` when it is a list.
pub(crate) const fn list_handle(value: Value) -> Option<Handle> {
    match value {
        Value::List(handle) => Some(handle),
        _ => None,
    }
}

/// Returns the handle of `value` when it is a tuple.
pub(crate) const fn tuple_handle(value: Value) -> Option<Handle> {
    match value {
        Value::Tuple(handle) => Some(handle),
        _ => None,
    }
}

/// Returns the handle of `value` when it is a set.
pub(crate) const fn set_handle(value: Value) -> Option<Handle> {
    match value {
        Value::Set(handle) => Some(handle),
        _ => None,
    }
}

/// Returns `found`, the handle of argument `n`, or raises `expected` for the argument.
fn checked(
    call: &mut NativeCall<'_>,
    n: usize,
    found: Option<Handle>,
    expected: &str,
) -> Result<Handle, Error> {
    found.ok_or_else(|| type_error(call, n, expected))
}

/// Returns the list that is argument `n`, or raises `list expected`.
pub(crate) fn check_list(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    let found = list_handle(value(call, n));
    checked(call, n, found, "list")
}

/// Returns the tuple that is argument `n`, or raises `tuple expected`.
pub(crate) fn check_tuple(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    let found = tuple_handle(value(call, n));
    checked(call, n, found, "tuple")
}

/// Returns the set that is argument `n`, or raises `set expected`.
pub(crate) fn check_set(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    let found = set_handle(value(call, n));
    checked(call, n, found, "set")
}

/// Returns the length of the list or the tuple `sequence` names.
pub(crate) fn length(heap: &Heap, sequence: Handle) -> usize {
    heap.elements(sequence).map_or(0, <[Value]>::len)
}

/// Returns the values of `source`, each a counted reference that the caller owns, after counting a
/// work unit for each: a list's or a tuple's elements, a set's members in the order `next` visits
/// them, or a table's values at the keys 0 to `#t - 1`, read without metamethods; or `None` for a
/// value of any other type.
pub(crate) fn values_of(
    call: &mut NativeCall<'_>,
    source: Value,
) -> Result<Option<Vec<Value>>, Error> {
    let heap = call.heap();
    match source {
        Value::List(handle) | Value::Tuple(handle) => heap
            .elements(handle)
            .map(<[Value]>::to_vec)
            .and_then(|values| hold(heap, values))
            .map(Some),
        Value::Set(handle) => heap
            .set_len(handle)
            .and_then(|len| heap.spend(len))
            .and_then(|()| members(heap, handle))
            .map(Some),
        Value::Table(handle) => sequence(heap, handle).map(Some),
        _ => Ok(None),
    }
}

/// Returns the values of argument `n`, as [`values_of`] reads them, or raises
/// `list, tuple, set, or table expected` for a value of any other type.
pub(crate) fn source_values(call: &mut NativeCall<'_>, n: usize) -> Result<Vec<Value>, Error> {
    let source = value(call, n);
    values_of(call, source).and_then(|values| values.ok_or_else(|| type_error(call, n, SOURCES)))
}

/// Counts a work unit for each of `values`, then a reference to each, which the caller owns.
fn hold(heap: &mut Heap, values: Vec<Value>) -> Result<Vec<Value>, Error> {
    heap.spend(values.len())
        .and_then(|()| values.iter().try_for_each(|&value| heap.increment(value)))
        .map(|()| values)
}

/// Returns the values of the table `table` names at the keys 0 to `#t - 1`, without metamethods,
/// each a counted reference that the caller owns, after counting a work unit for each. The table
/// holds every one of them already, so the list is no longer than the table.
fn sequence(heap: &mut Heap, table: Handle) -> Result<Vec<Value>, Error> {
    heap.table_length(table).and_then(|length| {
        heap.spend(usize::try_from(length).unwrap_or(usize::MAX))
            .and_then(|()| {
                (0..length)
                    .map(|key| heap.table_get(table, Value::Integer(key)))
                    .collect()
            })
    })
}

/// Returns the members of the set `set` names, each a counted reference that the caller owns, in
/// the order `next` visits them.
pub(crate) fn members(heap: &mut Heap, set: Handle) -> Result<Vec<Value>, Error> {
    let mut members = Vec::new();
    let mut member = Value::Nil;
    loop {
        match heap.set_next(set, member) {
            Ok(Some(next)) => {
                members.push(next);
                member = next;
            }
            other => return other.map(|_| members),
        }
    }
}

/// Releases each of `values`, every one even after an error, and returns the first error.
pub(crate) fn release_all(heap: &mut Heap, values: Vec<Value>) -> Result<(), Error> {
    values
        .into_iter()
        .map(|value| heap.release(value))
        .fold(Ok(()), Result::and)
}

/// Returns the new collection `build` makes of `values`, as a counted reference that the caller
/// owns, and releases `values`.
pub(crate) fn built(
    heap: &mut Heap,
    values: Vec<Value>,
    build: fn(&mut Heap, &[Value]) -> Result<Value, Error>,
) -> Result<Value, Error> {
    let made = build(heap, &values);
    release_all(heap, values).and(made)
}

/// Returns a new list of `values`, as a counted reference that the caller owns. The list counts its
/// own reference to each.
pub(crate) fn list_of(heap: &mut Heap, values: &[Value]) -> Result<Value, Error> {
    heap.create_list(values.len()).and_then(|list| {
        list_handle(list)
            .map_or(Ok(()), |handle| {
                values
                    .iter()
                    .try_for_each(|&value| heap.list_append(handle, value))
            })
            .map(|()| list)
    })
}

/// Returns a new set of `values`, as a counted reference that the caller owns, or the error a set
/// raises for a value that can't be a member, such as `unhashable type: 'list'`.
pub(crate) fn set_of(heap: &mut Heap, values: &[Value]) -> Result<Value, Error> {
    heap.create_set(values.len()).and_then(|set| {
        let filled = set_handle(set).map_or(Ok(()), |handle| {
            values
                .iter()
                .try_for_each(|&value| heap.set_add(handle, value))
        });
        filled
            .map(|()| set)
            .or_else(|error| heap.release(set).and(Err(error)))
    })
}

/// Returns the values a constructor called on a library builds its collection from: those of its
/// argument, which follows the library, as [`values_of`] reads them, or none when it is `nil` or
/// absent. A value of any other type raises
/// `bad argument #1 to 'list' (list, tuple, set, or table expected, got number)`, with the name
/// the call gives the library, or `kind` when the call gives none, since the library, not a
/// function, was called.
pub(crate) fn constructor_values(
    call: &mut NativeCall<'_>,
    kind: &str,
) -> Result<Vec<Value>, Error> {
    match value(call, 2) {
        Value::Nil => Ok(Vec::new()),
        source => values_of(call, source)
            .and_then(|values| values.ok_or_else(|| constructor_error(call, kind, source))),
    }
}

/// Returns the error of a constructor's argument `source`, of a type no collection is built from,
/// as [`constructor_values`] words it.
fn constructor_error(call: &mut NativeCall<'_>, kind: &str, source: Value) -> Error {
    let name = call.called_as().map_or_else(
        || kind.as_bytes().to_vec(),
        |variable| variable.name.as_bytes().to_vec(),
    );
    let got = type_name(call.heap(), source);
    let message = [
        b"bad argument #1 to '",
        name.as_slice(),
        b"' (",
        SOURCES.as_bytes(),
        b" expected, got ",
        &got,
        b")",
    ]
    .concat();
    raise(call, &message)
}
