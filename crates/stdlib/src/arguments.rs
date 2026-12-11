//! The checks of a library function's arguments, shared by every library so that their wording
//! can't drift between them: PUC-Rio Lua 5.5.1's `luaL_check*` and `luaL_opt*` functions, and the
//! errors of `luaL_argerror`, `luaL_typeerror`, and `luaL_error`, with the same messages. None
//! converts between strings and numbers (ADR-0023), and none takes a float for an integer
//! (ADR-0024), as the [standard library spec] says.
//!
//! An argument error is an error value, the string of its message, with the chunk and line of the
//! Lua function that called the library function before it, as `luaL_error` writes it. The
//! message names the function as its call names it, or by its key in a table of the registry's
//! `_LOADED`, as PUC-Rio's `pushglobalfuncname` finds it (ADR-0054).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#arguments-and-errors

use std::any::Any;
use std::convert::identity;
use std::rc::Rc;

use lunaferra_vm::{Arenas, Error, Event, Handle, Heap, NativeCall, Value, VariableKind};

/// The registry's table of loaded modules, whose `_G` is the table of globals.
pub(crate) const LOADED: &[u8] = b"_LOADED";

/// The bound of the floats with an integer value that fits in 64 bits: 2^63.
const TWO_TO_63: f64 = 9_223_372_036_854_775_808.0;

/// Returns argument `n`, counting from 1 as messages do, or `None` past the last.
pub(crate) fn argument(call: &NativeCall<'_>, n: usize) -> Option<Value> {
    call.arguments().get(n - 1).copied()
}

/// Returns argument `n`, or `nil` past the last.
pub(crate) fn value(call: &NativeCall<'_>, n: usize) -> Value {
    argument(call, n).unwrap_or(Value::Nil)
}

/// Returns the handle of `value` when it is a table.
pub(crate) const fn table_handle(value: Value) -> Option<Handle> {
    match value {
        Value::Table(handle) => Some(handle),
        _ => None,
    }
}

/// Returns the Rust value of type `T` that `value` holds, when it is a userdata of one.
pub(crate) fn userdata_at<T: Any>(heap: &Heap, value: Value) -> Option<Rc<T>> {
    let Value::Userdata(handle) = value else {
        return None;
    };
    heap.userdata(handle)
        .ok()
        .and_then(|data| Rc::clone(data).downcast::<T>().ok())
}

/// Returns argument `n`, or raises `value expected` when the call has fewer, as `luaL_checkany`
/// does.
pub(crate) fn check_any(call: &mut NativeCall<'_>, n: usize) -> Result<Value, Error> {
    match argument(call, n) {
        Some(value) => Ok(value),
        None => Err(argument_error(call, n, b"value expected")),
    }
}

/// Returns the table that is argument `n`, or raises `table expected`, as `luaL_checktype` does.
pub(crate) fn check_table(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    value_handle(call, n).ok_or_else(|| type_error(call, n, "table"))
}

/// Returns the handle of argument `n` when it is a table.
fn value_handle(call: &NativeCall<'_>, n: usize) -> Option<Handle> {
    table_handle(value(call, n))
}

/// Returns the string that is argument `n`, or raises `string expected`, as `luaL_checkstring`
/// does without converting a number.
pub(crate) fn check_string(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    match argument(call, n) {
        Some(Value::String(handle)) => Ok(handle),
        _ => Err(type_error(call, n, "string")),
    }
}

/// Returns the string that is argument `n`, or `None` when it is `nil` or absent, as
/// `luaL_optstring` does without converting a number.
pub(crate) fn opt_string(call: &mut NativeCall<'_>, n: usize) -> Result<Option<Handle>, Error> {
    match argument(call, n) {
        None | Some(Value::Nil) => Ok(None),
        Some(_) => check_string(call, n).map(Some),
    }
}

/// Returns the integer that is argument `n`, as `luaL_checkinteger` does, except that a float
/// never stands in for one (ADR-0024): a float with an integer value raises
/// `integer expected, got float`, any other float `number has no integer representation`, as in
/// PUC-Rio, and any other value `number expected`.
pub(crate) fn check_integer(call: &mut NativeCall<'_>, n: usize) -> Result<i64, Error> {
    match argument(call, n) {
        Some(Value::Integer(integer)) => Ok(integer),
        Some(Value::Float(float)) => {
            let message: &[u8] = if has_integer_value(float) {
                b"integer expected, got float"
            } else {
                b"number has no integer representation"
            };
            Err(argument_error(call, n, message))
        }
        _ => Err(type_error(call, n, "number")),
    }
}

/// Returns the number that is argument `n`, as a float, as `luaL_checknumber` does without
/// converting a string (ADR-0023): an integer becomes the float nearest it, and any other value
/// raises `number expected`.
pub(crate) fn check_number(call: &mut NativeCall<'_>, n: usize) -> Result<f64, Error> {
    match argument(call, n) {
        Some(Value::Float(float)) => Ok(float),
        Some(Value::Integer(integer)) => Ok(nearest_float(integer)),
        _ => Err(type_error(call, n, "number")),
    }
}

/// Returns the float nearest `integer`, ties to even, as C's conversion of a `long long` to a
/// `double` gives it.
#[expect(
    clippy::cast_precision_loss,
    reason = "an integer past 2^53 becomes the nearest float, as Lua converts it"
)]
const fn nearest_float(integer: i64) -> f64 {
    integer as f64
}

/// Returns whether `float` has the value of a 64-bit integer, such as `3.0`.
pub(crate) fn has_integer_value(float: f64) -> bool {
    float.fract() == 0.0 && (-TWO_TO_63..TWO_TO_63).contains(&float)
}

/// Returns the number that is argument `n`, as a float, or `default` when it is `nil` or absent, as
/// `luaL_optnumber` does, with the checks of [`check_number`].
pub(crate) fn opt_number(call: &mut NativeCall<'_>, n: usize, default: f64) -> Result<f64, Error> {
    match argument(call, n) {
        None | Some(Value::Nil) => Ok(default),
        Some(_) => check_number(call, n),
    }
}

/// Returns the integer that is argument `n`, or `default` when it is `nil` or absent, as
/// `luaL_optinteger` does, with the checks of [`check_integer`].
pub(crate) fn opt_integer(call: &mut NativeCall<'_>, n: usize, default: i64) -> Result<i64, Error> {
    match argument(call, n) {
        None | Some(Value::Nil) => Ok(default),
        Some(_) => check_integer(call, n),
    }
}

/// Returns the position in `options` of the string that is argument `n`, or of `default` when the
/// argument is `nil` or absent and there is one, as `luaL_checkoption` does, or raises
/// `invalid option`.
pub(crate) fn check_option(
    call: &mut NativeCall<'_>,
    n: usize,
    default: Option<&[u8]>,
    options: &[&[u8]],
) -> Result<usize, Error> {
    let name = match (argument(call, n), default) {
        (None | Some(Value::Nil), Some(default)) => Ok(default.to_vec()),
        _ => check_string(call, n)
            .and_then(|handle| call.heap().string_bytes(handle).map(<[u8]>::to_vec)),
    }?;
    options
        .iter()
        .position(|&option| option == name.as_slice())
        .ok_or_else(|| {
            let message = [&b"invalid option '"[..], &name, b"'"].concat();
            argument_error(call, n, &message)
        })
}

/// Returns the error for argument `n` of the wrong type, as `luaL_typeerror` writes it: what was
/// expected, then what came, as its metatable's `__name` names it when that is a string, or by its
/// type, or `no value` past the last argument.
pub(crate) fn type_error(call: &mut NativeCall<'_>, n: usize, expected: &str) -> Error {
    let got = argument(call, n).map_or_else(
        || b"no value".to_vec(),
        |value| type_name(call.heap(), value),
    );
    let message = [expected.as_bytes(), b" expected, got ", &got].concat();
    argument_error(call, n, &message)
}

/// Returns the name of `value`'s type as an argument error writes it: its metatable's `__name`
/// when that is a string, and its type otherwise.
pub(crate) fn type_name(heap: &mut Heap, value: Value) -> Vec<u8> {
    match heap.metamethod(value, Event::Name) {
        Ok(Value::String(name)) => heap
            .string_bytes(name)
            .map(<[u8]>::to_vec)
            .unwrap_or_default(),
        _ => value.type_name().as_bytes().to_vec(),
    }
}

/// Returns the error for argument `n`, counted from 1, whose problem `extra` says, as
/// `luaL_argerror` writes it: `bad argument #1 to 'select' (number expected, got string)`, with the
/// function's name, and with `calling 'name' on bad self` for the object of a method call, whose
/// arguments count from the one after it.
///
/// The error is an error value: the string of the message, after the chunk and line of the Lua
/// function that called the native function, as `luaL_error` writes them. A native function
/// returns it, as the base library's functions do. The name is the one the call gave the function,
/// such as `greet` for `greet(1)`, or its key in a table of the registry's `_LOADED`, or `?`.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{argument_error, open_base};
/// use lunaferra_vm::{Error, NativeCall, Value, Vm};
///
/// /// Returns its argument, which must be an integer.
/// fn whole(call: &mut NativeCall<'_>) -> Result<(), Error> {
///     match call.arguments().first() {
///         Some(&Value::Integer(n)) => call.push(Value::Integer(n)),
///         _ => Err(argument_error(call, 1, b"integer expected")),
///     }
/// }
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// let whole = vm.heap_mut().create_native(whole)?;
/// if let Value::Table(globals) = vm.globals() {
///     let name = vm.heap_mut().create_string(b"whole")?;
///     vm.heap_mut().table_set(globals, name, whole)?;
/// }
/// let chunk = vm.load_text(b"local ok, e = pcall(whole, 'x') return e", b"=demo", None)?;
/// let message = vm.call(chunk, &[])?[0];
/// if let Value::String(message) = message {
///     assert_eq!(
///         vm.heap().string_bytes(message)?,
///         b"bad argument #1 to 'whole' (integer expected)"
///     );
/// }
/// # Ok(())
/// # }
/// ```
pub fn argument_error(call: &mut NativeCall<'_>, n: usize, extra: &[u8]) -> Error {
    let called = call.called_as();
    let named = match called {
        Some(variable) => Ok((variable.name.as_bytes().to_vec(), variable.kind)),
        None => global_name(call).map(|name| (name, VariableKind::Global)),
    };
    named
        .map(|(name, kind)| {
            let n = if kind == VariableKind::Method {
                n - 1
            } else {
                n
            };
            let mut message = if n == 0 {
                [&b"calling '"[..], &name, b"' on bad self ("].concat()
            } else {
                [format!("bad argument #{n} to '").as_bytes(), &name, b"' ("].concat()
            };
            message.extend_from_slice(extra);
            message.push(b')');
            raise(call, &message)
        })
        .unwrap_or_else(identity)
}

/// Returns the error value of `message`, a string with the chunk and line of the Lua function that
/// called the library function before it, as `luaL_error` raises it, or the error of making the
/// string.
pub(crate) fn raise(call: &mut NativeCall<'_>, message: &[u8]) -> Error {
    let text = [location(call, 1).as_slice(), message].concat();
    call.heap()
        .create_string(&text)
        .map_or_else(identity, Error::Value)
}

/// Returns the chunk and line of the Lua function `level` levels up, and `: `, as `luaL_where`
/// writes them, or nothing when that level isn't a Lua function.
pub(crate) fn location(call: &NativeCall<'_>, level: usize) -> Vec<u8> {
    call.position(level).map_or_else(Vec::new, |position| {
        let line = position.line.unwrap_or_default();
        [position.chunk(), format!(":{line}: ").into_bytes()].concat()
    })
}

/// Returns the name of the function the call runs, as PUC-Rio's `pushglobalfuncname` finds it: a
/// key of a table in the registry's `_LOADED` whose value is the function, after the table's own
/// key and a `.`, without the `_G.` of the table of globals, or a key of `_LOADED` itself; `?`
/// when there is none.
fn global_name(call: &mut NativeCall<'_>) -> Result<Vec<u8>, Error> {
    let function = call.callee();
    loaded_name(call, function).map(|found| found.unwrap_or_else(|| b"?".to_vec()))
}

/// Returns the name of `function` as PUC-Rio's `pushglobalfuncname` finds it: a key of a table in
/// the registry's `_LOADED` whose value is the function, after the table's own key and a `.`,
/// without the `_G.` of the table of globals, or a key of `_LOADED` itself; or `None`.
pub(crate) fn loaded_name(
    call: &mut NativeCall<'_>,
    function: Value,
) -> Result<Option<Vec<u8>>, Error> {
    call.registry()
        .and_then(|registry| get(call.heap(), registry, LOADED))
        .and_then(|loaded| {
            let found = find_field(call.heap(), loaded, function, 2);
            found.and_then(|found| call.heap().release(loaded).map(|()| found))
        })
        .map(|found| {
            found.map(|name| {
                name.strip_prefix(b"_G.")
                    .map_or(name.clone(), <[u8]>::to_vec)
            })
        })
}

/// Returns the value of the field `name` of `table`, a counted reference that the caller owns, or
/// `nil` when `table` isn't a table.
pub(crate) fn get(heap: &mut Heap, table: Value, name: &[u8]) -> Result<Value, Error> {
    heap.create_string(name).and_then(|key| {
        let value =
            table_handle(table).map_or(Ok(Value::Nil), |handle| heap.table_get(handle, key));
        heap.release(key).and(value)
    })
}

/// Returns the key of `table` whose value is `target`, among its string keys, or for a table that
/// a string key names, that key, a `.`, and the key in the inner table, searching `level` tables
/// deep, as PUC-Rio's `findfield` does.
fn find_field(
    heap: &mut Heap,
    table: Value,
    target: Value,
    level: u8,
) -> Result<Option<Vec<u8>>, Error> {
    let Some(handle) = table_handle(table).filter(|_| level > 0) else {
        return Ok(None);
    };
    let mut key = Value::Nil;
    loop {
        // The key came from the table, which still holds it, so the walk goes on from it.
        let step = heap
            .table_next(handle, key)
            .and_then(|entry| heap.release(key).map(|()| entry));
        match step {
            Ok(Some((next, value))) => {
                key = next;
                let found = visit(heap, next, value, target, level);
                match heap.release(value).and(found) {
                    Ok(None) => {}
                    other => return heap.release(key).and(other),
                }
            }
            other => return other.map(|_| None),
        }
    }
}

/// Returns the name that the entry of `key` and `value` gives `target`, as [`find_field`] finds
/// it: `key` when it is a string and `value` is `target`, and the name inside `value` otherwise.
fn visit(
    heap: &mut Heap,
    key: Value,
    value: Value,
    target: Value,
    level: u8,
) -> Result<Option<Vec<u8>>, Error> {
    let Value::String(name) = key else {
        return Ok(None);
    };
    heap.raw_equal(value, target).and_then(|equal| {
        if equal {
            heap.string_bytes(name).map(|name| Some(name.to_vec()))
        } else {
            find_field(heap, value, target, level - 1).and_then(|inner| {
                inner.map_or(Ok(None), |inner| {
                    heap.string_bytes(name)
                        .map(|outer| Some([outer, b".", inner.as_slice()].concat()))
                })
            })
        }
    })
}
