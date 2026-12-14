//! The base library, §6.1 of the Lua 5.5 manual: the functions a state's globals hold, such as
//! `print`, `pcall`, and `select`, as the [standard library spec] describes them. Each returns what
//! PUC-Rio Lua 5.5.1's returns and raises the errors it raises, apart from the positions that
//! count from 0, the arguments that convert nothing, and the object IDs in place of addresses.
//! `format`, which Lunaferra adds, writes a value as an f-string's field with that spec writes it
//! (ADR-0026: what f-strings leave open). `ipairs` and `pairs` take a list or a tuple as well,
//! walking it to its length, and `rawlen` gives any collection's length (ADR-0063). `dofile` and
//! `loadfile` come in M3.9 (ADR-0054). `list`, `tuple`, and `set` are libraries of their own, which
//! a call of builds a collection (ADR-0063).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{
    Arenas, CollectorMode, CollectorParam, Error, Event, Heap, NativeCall, NativeFunction, Value,
    Vm,
};

use crate::arguments::{
    LOADED, argument, argument_error, check_any, check_integer, check_option, check_string,
    check_table, get, location, opt_integer, opt_string, raise, table_handle, type_error, value,
};

/// The registry's key for the iteration function that `pairs` returns, the base library's `next`.
const NEXT: &[u8] = b"_NEXT";

/// The registry's key for the iteration function that `ipairs` returns.
const IPAIRS: &[u8] = b"_IPAIRS";

/// The base functions, by name, in the order of PUC-Rio Lua 5.5.1's `base_funcs`, then the one
/// Lunaferra adds.
const FUNCTIONS: [(&[u8], NativeFunction); 22] = [
    (b"assert", assert),
    (b"collectgarbage", collectgarbage),
    (b"error", error),
    (b"getmetatable", getmetatable),
    (b"ipairs", ipairs),
    (b"load", load),
    (b"next", next),
    (b"pairs", pairs),
    (b"pcall", pcall),
    (b"print", print),
    (b"warn", warn),
    (b"rawequal", rawequal),
    (b"rawlen", rawlen),
    (b"rawget", rawget),
    (b"rawset", rawset),
    (b"select", select),
    (b"setmetatable", setmetatable),
    (b"tonumber", tonumber),
    (b"tostring", tostring),
    (b"type", type_of),
    (b"xpcall", xpcall),
    (b"format", format_value),
];

/// The options of `collectgarbage`, in the order of PUC-Rio's `opts`.
const GC_OPTIONS: [&[u8]; 9] = [
    b"stop",
    b"restart",
    b"collect",
    b"count",
    b"step",
    b"isrunning",
    b"generational",
    b"incremental",
    b"param",
];

/// What each of [`GC_OPTIONS`] does.
const GC_ACTIONS: [Gc; 9] = [
    Gc::Stop,
    Gc::Restart,
    Gc::Collect,
    Gc::Count,
    Gc::Step,
    Gc::IsRunning,
    Gc::Mode(CollectorMode::Generational),
    Gc::Mode(CollectorMode::Incremental),
    Gc::Param,
];

/// The parameters of `collectgarbage("param", name)`, in the order of PUC-Rio's `params`.
const GC_PARAMS: [&[u8]; 6] = [
    b"minormul",
    b"majorminor",
    b"minormajor",
    b"pause",
    b"stepmul",
    b"stepsize",
];

/// The parameter each of [`GC_PARAMS`] names.
const GC_PARAM_KINDS: [CollectorParam; 6] = [
    CollectorParam::MinorMul,
    CollectorParam::MajorMinor,
    CollectorParam::MinorMajor,
    CollectorParam::Pause,
    CollectorParam::StepMul,
    CollectorParam::StepSize,
];

/// An option of `collectgarbage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gc {
    Stop,
    Restart,
    Collect,
    Count,
    Step,
    IsRunning,
    Mode(CollectorMode),
    Param,
}

/// Puts the base library in `vm`: each base function in the table of globals, `_G`, which names
/// the table of globals, and `_VERSION`, which is `"Lua 5.5"`. The registry's `_LOADED` names the
/// table of globals `_G`, as PUC-Rio's `luaL_openlibs` leaves it, and keeps the iteration functions
/// that `pairs` and `ipairs` return, so that each call returns the same function (ADR-0054).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation.
///
/// # Example
///
/// ```
/// use std::cell::RefCell;
/// use std::rc::Rc;
///
/// use lunaferra_stdlib::open_base;
/// use lunaferra_vm::{Error, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// let printed = Rc::new(RefCell::new(Vec::new()));
/// let sink = Rc::clone(&printed);
/// vm.set_output_sink(move |line| sink.borrow_mut().extend_from_slice(line));
/// let chunk = vm.load_text(b"print(select(-1, 'a', 'b'), tostring(nil))", b"=demo", None)?;
/// vm.call(chunk, &[])?;
/// assert_eq!(*printed.borrow(), b"b\tnil\n");
/// # Ok(())
/// # }
/// ```
pub fn open_base(vm: &mut Vm) -> Result<(), Error> {
    let globals = vm.globals();
    vm.registry().and_then(|registry| {
        let heap = vm.heap_mut();
        FUNCTIONS
            .iter()
            .try_for_each(|&(name, function)| {
                heap.create_native(function).and_then(|native| {
                    let set = set(heap, globals, name, native).and_then(|()| {
                        if name == b"next" {
                            set(heap, registry, NEXT, native)
                        } else {
                            Ok(())
                        }
                    });
                    heap.release(native).and(set)
                })
            })
            .and_then(|()| {
                heap.create_native(ipairs_next).and_then(|native| {
                    let set = set(heap, registry, IPAIRS, native);
                    heap.release(native).and(set)
                })
            })
            .and_then(|()| set(heap, globals, b"_G", globals))
            .and_then(|()| {
                heap.create_string(b"Lua 5.5").and_then(|version| {
                    let set = set(heap, globals, b"_VERSION", version);
                    heap.release(version).and(set)
                })
            })
            .and_then(|()| loaded(heap, registry))
            .and_then(|loaded| {
                let set = set(heap, loaded, b"_G", globals);
                heap.release(loaded).and(set)
            })
    })
}

/// Returns the registry's `_LOADED`, a counted reference that the caller owns, made first when the
/// registry has none, as PUC-Rio's `luaL_getsubtable` does.
pub(crate) fn loaded(heap: &mut Heap, registry: Value) -> Result<Value, Error> {
    subtable(heap, registry, LOADED)
}

/// Returns the table that the field `name` of `table` holds, a counted reference that the caller
/// owns, made first when the field holds no table, as PUC-Rio's `luaL_getsubtable` does.
pub(crate) fn subtable(heap: &mut Heap, table: Value, name: &[u8]) -> Result<Value, Error> {
    get(heap, table, name).and_then(|found| {
        if table_handle(found).is_some() {
            Ok(found)
        } else {
            heap.create_table(0, 1)
                .and_then(|made| set(heap, table, name, made).map(|()| made))
        }
    })
}

/// Puts a library in `vm` as PUC-Rio's `luaL_newlib` and `luaL_requiref` leave one: a table with
/// room for `fields` keys, holding a new native function for each of `functions`, by name, and the
/// fields `more` sets, which is `name` in the table of globals and in the registry's `_LOADED`.
pub(crate) fn open_library(
    vm: &mut Vm,
    name: &[u8],
    functions: &[(&[u8], NativeFunction)],
    fields: usize,
    more: impl FnOnce(&mut Heap, Value) -> Result<(), Error>,
) -> Result<(), Error> {
    let globals = vm.globals();
    vm.registry().and_then(|registry| {
        let heap = vm.heap_mut();
        heap.create_table(0, fields).and_then(|library| {
            let opened = functions
                .iter()
                .try_for_each(|&(name, function)| {
                    heap.create_native(function).and_then(|native| {
                        let set = set(heap, library, name, native);
                        heap.release(native).and(set)
                    })
                })
                .and_then(|()| more(heap, library))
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

/// Sets the field `name` of `table` to `value`, without metamethods; does nothing when `table`
/// isn't a table.
pub(crate) fn set(heap: &mut Heap, table: Value, name: &[u8], value: Value) -> Result<(), Error> {
    heap.create_string(name).and_then(|key| {
        let set = table_handle(table).map_or(Ok(()), |handle| heap.table_set(handle, key, value));
        heap.release(key).and(set)
    })
}

/// Pushes a copy of `value`, with a counted reference of its own, as a result.
pub(crate) fn push_copy(call: &mut NativeCall<'_>, value: Value) -> Result<(), Error> {
    call.heap().increment(value).and_then(|()| call.push(value))
}

/// Pushes copies of the arguments from argument `from` on, counting from 1, as results.
pub(crate) fn push_arguments(call: &mut NativeCall<'_>, from: usize) -> Result<(), Error> {
    let arguments = call
        .arguments()
        .get(from - 1..)
        .unwrap_or_default()
        .to_vec();
    arguments
        .into_iter()
        .try_for_each(|argument| push_copy(call, argument))
}

/// Returns the first of `results`, which the caller owns, releasing the others, or `nil`.
pub(crate) fn first(call: &mut NativeCall<'_>, results: Vec<Value>) -> Result<Value, Error> {
    let mut results = results.into_iter();
    let first = results.next().unwrap_or(Value::Nil);
    results
        .try_for_each(|other| call.heap().release(other))
        .map(|()| first)
}

/// Returns the bytes of the string `value`, a copy, or nothing for any other value.
pub(crate) fn bytes_of(heap: &Heap, value: Value) -> Vec<u8> {
    match value {
        Value::String(handle) => heap
            .string_bytes(handle)
            .map(<[u8]>::to_vec)
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Returns whether `byte` is one of PUC-Rio's `SPACECHARS`, the spaces of C's `isspace`.
const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Raises `value` as an error, as `error` does: a string gets the chunk and line of the Lua
/// function `level` levels up before it when `level` is above 0, and any other value stays as it
/// is.
fn raise_at(call: &mut NativeCall<'_>, value: Value, level: i64) -> Result<(), Error> {
    let raised = match value {
        Value::String(_) if level > 0 => {
            let level = usize::try_from(level).unwrap_or(usize::MAX);
            let text = [location(call, level), bytes_of(call.heap(), value)].concat();
            call.heap().create_string(&text)
        }
        other => call.heap().increment(other).map(|()| other),
    };
    raised.and_then(|value| Err(Error::Value(value)))
}

/// `assert(v [, message, ...])`: returns its arguments when `v` is true, as an `if` tests it
/// (ADR-0025), and otherwise raises `message`, or `assertion failed!`, as `error` raises it.
fn assert(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let condition = value(call, 1);
    if call.truth(condition)? {
        return push_arguments(call, 1);
    }
    check_any(call, 1)?;
    match argument(call, 2) {
        Some(message) => raise_at(call, message, 1),
        None => Err(raise(call, b"assertion failed!")),
    }
}

/// `collectgarbage([option [, arg]])`: runs `option` on the loop collector, as the memory spec's
/// `collectgarbage` describes. Inside a finalizer every option returns `fail`, and `param` returns
/// -1, as PUC-Rio Lua 5.5.1's do.
fn collectgarbage(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let action = GC_ACTIONS[check_option(call, 1, Some(b"collect"), &GC_OPTIONS)?];
    // Each option checks its own arguments before the collector is asked, as in PUC-Rio.
    let param = match action {
        Gc::Step => opt_integer(call, 2, 0).map(|_| None),
        Gc::Param => check_option(call, 2, None, &GC_PARAMS).and_then(|param| {
            opt_integer(call, 3, -1).map(|value| Some((GC_PARAM_KINDS[param], value)))
        }),
        Gc::Stop | Gc::Restart | Gc::Collect | Gc::Count | Gc::IsRunning | Gc::Mode(_) => Ok(None),
    }?;
    if call.heap().is_finalizing() {
        let fail = if action == Gc::Param {
            Value::Integer(-1)
        } else {
            Value::Nil
        };
        return call.push(fail);
    }
    let heap = call.heap();
    let result = match action {
        Gc::Stop | Gc::Restart => {
            heap.set_automatic(action == Gc::Restart);
            Ok(Value::Integer(0))
        }
        Gc::Collect => heap.collect().map(|_| Value::Integer(0)),
        Gc::Count => Ok(Value::Float(kilobytes(heap.bytes()))),
        Gc::Step => heap.collect().map(Value::Boolean),
        Gc::IsRunning => Ok(Value::Boolean(heap.is_automatic())),
        Gc::Mode(mode) => {
            let name: &[u8] = match heap.set_collector_mode(mode) {
                CollectorMode::Incremental => b"incremental",
                CollectorMode::Generational => b"generational",
            };
            heap.create_string(name)
        }
        Gc::Param => Ok(param.map_or(Value::Nil, |(param, value)| {
            let previous = if value < 0 {
                heap.collector_param(param)
            } else {
                heap.set_collector_param(param, u32::try_from(value).unwrap_or(u32::MAX))
            };
            Value::Integer(i64::from(previous))
        })),
    };
    result.and_then(|result| call.push(result))
}

/// Returns `bytes` in kilobytes of 1,024 bytes, as `collectgarbage("count")` gives them: PUC-Rio's
/// whole kilobytes plus the rest divided by 1,024.
fn kilobytes(bytes: u64) -> f64 {
    let whole = u32::try_from(bytes / 1024).unwrap_or(u32::MAX);
    let rest = u32::try_from(bytes % 1024).unwrap_or_default();
    f64::from(whole) + f64::from(rest) / 1024.0
}

/// `error(message [, level])`: raises `message`, with the chunk and line of the Lua function
/// `level` levels up before a string, 1 by default, the function that called `error`.
fn error(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let level = opt_integer(call, 2, 1)?;
    let message = value(call, 1);
    raise_at(call, message, level)
}

/// `getmetatable(object)`: returns `object`'s metatable, or its `__metatable` field when it has
/// one, or `nil`.
fn getmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = check_any(call, 1)?;
    let heap = call.heap();
    heap.metatable(object)
        .and_then(|metatable| match metatable {
            None => Ok(Value::Nil),
            Some(metatable) => heap.metamethod(object, Event::Metatable).map(|field| {
                if field == Value::Nil {
                    Value::Table(metatable)
                } else {
                    field
                }
            }),
        })
        .and_then(|result| push_copy(call, result))
}

/// `ipairs(t)`: returns the iteration function, `t`, and -1, so that a generic `for` visits `t[0]`,
/// `t[1]`, and so on, to the first `nil`.
fn ipairs(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = check_any(call, 1)?;
    call.registry()
        .and_then(|registry| get(call.heap(), registry, IPAIRS))
        .and_then(|function| call.push(function))
        .and_then(|()| push_copy(call, object))
        .and_then(|()| call.push(Value::Integer(-1)))
}

/// The iteration function of `ipairs`: returns `i + 1` and `t[i + 1]`, read through `__index`, or
/// `nil` alone when that is `nil`. For a list or a tuple, it returns `i + 1` and its element, `nil`
/// included, until `i + 1` is the length, and `nil` alone after (ADR-0063).
fn ipairs_next(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let position = check_integer(call, 2)?.wrapping_add(1);
    match value(call, 1) {
        Value::List(sequence) | Value::Tuple(sequence) => {
            let element = usize::try_from(position).ok().and_then(|at| {
                call.heap()
                    .elements(sequence)
                    .ok()
                    .and_then(|values| values.get(at).copied())
            });
            match element {
                Some(element) => call
                    .push(Value::Integer(position))
                    .and_then(|()| push_copy(call, element)),
                None => call.push(Value::Nil),
            }
        }
        object => {
            let element = call.index(object, Value::Integer(position))?;
            if element == Value::Nil {
                call.push(Value::Nil)
            } else {
                call.push(Value::Integer(position))
                    .and_then(|()| call.push(element))
            }
        }
    }
}

/// `load(chunk [, chunkname [, mode [, env]]])`: compiles `chunk`, a string or a function that
/// returns its pieces, or reads it as a precompiled chunk when the mode and the host allow it, and
/// returns a function of it, or `nil` and the message of its first error.
fn load(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let mode = opt_string(call, 3)?.map(|mode| bytes_of(call.heap(), Value::String(mode)));
    if mode.as_ref().is_some_and(|mode| mode.contains(&b'B')) {
        return Err(argument_error(call, 3, b"invalid mode"));
    }
    let env = argument(call, 4);
    let chunk = value(call, 1);
    let (source, name) = if let Value::String(_) = chunk {
        let name = opt_string(call, 2)?;
        let source = bytes_of(call.heap(), chunk);
        let name = name.map_or_else(
            || source.clone(),
            |name| bytes_of(call.heap(), Value::String(name)),
        );
        (Ok(source), name)
    } else {
        let name = opt_string(call, 2)?.map_or_else(
            || b"=(load)".to_vec(),
            |name| bytes_of(call.heap(), Value::String(name)),
        );
        if !matches!(chunk, Value::Function(_) | Value::Native(_)) {
            return Err(type_error(call, 1, "function"));
        }
        (read(call, chunk), name)
    };
    let loaded = source.and_then(|source| load_chunk(call, &source, &name, mode.as_deref(), env));
    push_loaded(call, loaded)
}

/// Pushes what `load` and `loadfile` return for `loaded`: the function, or `nil` and the message
/// of the error that kept the chunk from loading, a limit's apart, which is returned.
pub(crate) fn push_loaded(
    call: &mut NativeCall<'_>,
    loaded: Result<Value, Error>,
) -> Result<(), Error> {
    match loaded {
        Ok(function) => call.push(function),
        Err(Error::Syntax(message)) => call
            .heap()
            .create_string(&message)
            .and_then(|message| failed(call, message)),
        Err(other) => call
            .error_value(other)
            .and_then(|message| failed(call, message)),
    }
}

/// Pushes `nil` and `message`, a counted reference the call takes over, as `load` returns an
/// error.
pub(crate) fn failed(call: &mut NativeCall<'_>, message: Value) -> Result<(), Error> {
    call.push(Value::Nil).and_then(|()| call.push(message))
}

/// The byte every precompiled chunk starts with: 27, the escape character, which no source text
/// starts with.
const CHUNK_START: u8 = 27;

/// Loads `source`, a chunk named `name`, with `env` as its `_ENV`, as `load` does under `mode`: a
/// precompiled chunk, which starts with the byte 27, through [`NativeCall::load_binary`], and text
/// through [`NativeCall::load_text`], each only when `mode` allows its kind, as PUC-Rio's
/// `checkmode` checks it. A state whose host didn't grant binary chunks checks a precompiled chunk
/// against the mode without `b` (ADR-0054, ADR-0073), so its scripts never load one.
pub(crate) fn load_chunk(
    call: &mut NativeCall<'_>,
    source: &[u8],
    name: &[u8],
    mode: Option<&[u8]>,
    env: Option<Value>,
) -> Result<Value, Error> {
    let binary = source.first() == Some(&CHUNK_START);
    check_mode(binary, mode, call.binary_chunks()).and_then(|()| {
        if binary {
            call.load_binary(source, name, env)
        } else {
            call.load_text(source, name, env)
        }
    })
}

/// Returns [`Error::Syntax`] with the message `load` gives when `mode` doesn't allow a chunk of
/// its kind, `binary` or text, as PUC-Rio's `checkmode` writes it. A binary chunk's check uses
/// the mode without `b` unless the host `granted` binary chunks; a text chunk's uses the mode as
/// given; and no mode allows either.
fn check_mode(binary: bool, mode: Option<&[u8]>, granted: bool) -> Result<(), Error> {
    let (kind, mode): (&[u8], Option<Vec<u8>>) = if binary {
        let allowed = mode
            .unwrap_or(b"bt")
            .iter()
            .copied()
            .filter(|&byte| granted || byte != b'b');
        (b"binary", Some(allowed.collect()))
    } else {
        (b"text", mode.map(<[u8]>::to_vec))
    };
    match mode {
        Some(mode) if !mode.contains(&kind[0]) => {
            let message = [
                &b"attempt to load a "[..],
                kind,
                b" chunk (mode is '",
                &mode,
                b"')",
            ]
            .concat();
            Err(Error::Syntax(message.into_boxed_slice()))
        }
        _ => Ok(()),
    }
}

/// Reads the pieces of a chunk from `reader`, a function that `load` calls until it returns `nil`
/// or an empty string, and returns them joined, or the error that stopped it: the reader's, or
/// `reader function must return a string` for a piece of another type.
///
/// It stops reading once the pieces pass the state's source length, so that the lexer refuses the
/// chunk without the reader's pieces piling up past it.
fn read(call: &mut NativeCall<'_>, reader: Value) -> Result<Vec<u8>, Error> {
    let longest = usize::try_from(call.heap().limits().source_len).unwrap_or(usize::MAX);
    let mut source = Vec::new();
    loop {
        let (end, string, bytes) = call
            .call(reader, &[])
            .and_then(|results| first(call, results))
            .and_then(|piece| {
                let bytes = bytes_of(call.heap(), piece);
                let kind = (piece == Value::Nil, matches!(piece, Value::String(_)));
                call.heap().release(piece).map(|()| (kind.0, kind.1, bytes))
            })?;
        if end || (string && bytes.is_empty()) {
            return Ok(source);
        }
        if !string {
            return Err(raise(call, b"reader function must return a string"));
        }
        source.extend_from_slice(&bytes);
        if source.len() > longest {
            return Ok(source);
        }
    }
}

/// `next(table [, key])`: returns the entry after `key` in `table`, or its first entry, or `nil`
/// after the last.
fn next(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = check_table(call, 1)?;
    let key = value(call, 2);
    match call.heap().table_next(table, key)? {
        Some((key, value)) => call.push(key).and_then(|()| call.push(value)),
        None => call.push(Value::Nil),
    }
}

/// `pairs(t)`: returns `next`, `t`, `nil`, and `nil`, or the first four results of `t`'s
/// `__pairs`, called by a plain call (ADR-0054). For a list or a tuple without `__pairs`, it
/// returns what `ipairs` returns, and `nil`, so that it visits each position and its element
/// (ADR-0063).
fn pairs(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = check_any(call, 1)?;
    call.heap()
        .metamethod(object, Event::Pairs)
        .and_then(|handler| {
            if handler == Value::Nil {
                let (iterator, control) = match object {
                    Value::List(_) | Value::Tuple(_) => (IPAIRS, Value::Integer(-1)),
                    _ => (NEXT, Value::Nil),
                };
                call.registry()
                    .and_then(|registry| get(call.heap(), registry, iterator))
                    .and_then(|iterator| call.push(iterator))
                    .and_then(|()| push_copy(call, object))
                    .and_then(|()| call.push(control))
                    .and_then(|()| call.push(Value::Nil))
            } else {
                call.call(handler, &[object]).and_then(|results| {
                    let mut results = results.into_iter();
                    (0..4)
                        .try_for_each(|_| call.push(results.next().unwrap_or(Value::Nil)))
                        .and_then(|()| results.try_for_each(|extra| call.heap().release(extra)))
                })
            }
        })
}

/// `pcall(f, ...)`: calls `f` with the other arguments in a protected call, and returns `true`
/// and its results, or `false` and the error's value. The arguments are called where they lie,
/// with no copy, as PUC-Rio's are (ADR-0069).
fn pcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_any(call, 1)?;
    call.protected_call_of_arguments(None)
}

/// `print(...)`: writes the text of each argument, as `tostring` gives it, separated by tabs and
/// followed by a line feed, to the state's output sink. Each argument's text is written once it is
/// made, as PUC-Rio's `print` writes it, so an error in a later argument's `__tostring` leaves the
/// earlier ones written. A sink that stops the script stops `print` at that piece (ADR-0079).
fn print(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    for (index, argument) in arguments.into_iter().enumerate() {
        let text = call.tostring(argument).and_then(|text| {
            let bytes = text_bytes(call.heap(), text);
            call.heap().release(text).map(|()| bytes)
        })?;
        let tab = if index > 0 {
            call.write_output(b"\t")
        } else {
            Ok(())
        };
        tab.and_then(|()| call.write_output(&text))?;
    }
    call.write_output(b"\n")
}

/// Returns the bytes of `text`, what `tostring` gave: a string's own, or a number's text, for the
/// number a `__tostring` may return.
fn text_bytes(heap: &Heap, text: Value) -> Vec<u8> {
    match text {
        Value::String(_) => bytes_of(heap, text),
        number => number.to_number_text().unwrap_or_default().into_bytes(),
    }
}

/// `rawequal(a, b)`: returns whether `a` and `b` are equal without metamethods.
fn rawequal(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let a = check_any(call, 1)?;
    let b = check_any(call, 2)?;
    call.heap()
        .raw_equal(a, b)
        .and_then(|equal| call.push(Value::Boolean(equal)))
}

/// `rawlen(v)`: returns the border of a table without `__len`, a string's length in bytes, or the
/// length of a list, a tuple, or a set.
fn rawlen(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let size = |len: usize| i64::try_from(len).unwrap_or(i64::MAX);
    let length = match argument(call, 1) {
        Some(Value::Table(table)) => call.heap().table_length(table),
        Some(Value::String(string)) => call
            .heap()
            .string_bytes(string)
            .map(|bytes| size(bytes.len())),
        Some(Value::List(sequence) | Value::Tuple(sequence)) => call
            .heap()
            .elements(sequence)
            .map(|values| size(values.len())),
        Some(Value::Set(set)) => call.heap().set_len(set).map(size),
        _ => Err(type_error(call, 1, "table or string")),
    };
    length.and_then(|length| call.push(Value::Integer(length)))
}

/// `rawget(table, key)`: returns `table[key]` without metamethods.
fn rawget(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = check_table(call, 1)?;
    let key = check_any(call, 2)?;
    call.heap()
        .table_get(table, key)
        .and_then(|value| call.push(value))
}

/// `rawset(table, key, value)`: sets `table[key]` to `value` without metamethods, and returns
/// `table`.
fn rawset(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = check_table(call, 1)?;
    let key = check_any(call, 2)?;
    let value = check_any(call, 3)?;
    call.heap()
        .table_set(table, key, value)
        .and_then(|()| push_copy(call, Value::Table(table)))
}

/// `select(index, ...)`: returns the arguments after `index` from position `index` on, counting
/// from 0, or from the end for a negative `index`, so `select(-1, ...)` is the last; or their
/// number for a string that starts with `#`.
fn select(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let count = call.arguments().len().saturating_sub(1);
    let counted = i64::try_from(count).unwrap_or(i64::MAX);
    let first = value(call, 1);
    if bytes_of(call.heap(), first).first() == Some(&b'#') {
        return call.push(Value::Integer(counted));
    }
    let index = check_integer(call, 1)?;
    let start = if index < 0 {
        counted.saturating_add(index)
    } else {
        index.min(counted)
    };
    if start < 0 {
        return Err(argument_error(call, 1, b"index out of range"));
    }
    push_arguments(call, usize::try_from(start).unwrap_or(count) + 2)
}

/// `setmetatable(table, metatable)`: gives `table` the metatable `metatable`, or none for `nil`,
/// and returns `table`; raises `cannot change a protected metatable` when its metatable has
/// `__metatable`.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = Value::Table(check_table(call, 1)?);
    let metatable = match argument(call, 2) {
        Some(Value::Nil) => None,
        Some(Value::Table(metatable)) => Some(metatable),
        _ => return Err(type_error(call, 2, "nil or table")),
    };
    call.heap()
        .metamethod(table, Event::Metatable)
        .and_then(|protected| {
            if protected == Value::Nil {
                call.heap()
                    .set_metatable(table, metatable)
                    .and_then(|()| push_copy(call, table))
            } else {
                Err(raise(call, b"cannot change a protected metatable"))
            }
        })
}

/// `tonumber(e [, base])`: returns `e` when it is a number, the number a string writes, or with
/// `base`, the integer a string writes in that base, from 2 to 36; `nil` when there is none.
/// Nothing but a string reads as a number, and with `base` only a string is taken.
fn tonumber(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if matches!(argument(call, 2), None | Some(Value::Nil)) {
        let number = match argument(call, 1) {
            Some(number @ (Value::Integer(_) | Value::Float(_))) => Ok(number),
            Some(Value::String(handle)) => call
                .heap()
                .string_bytes(handle)
                .map(|bytes| Value::from_number_text(bytes).unwrap_or(Value::Nil)),
            _ => check_any(call, 1).map(|_| Value::Nil),
        };
        return number.and_then(|number| call.push(number));
    }
    let base = check_integer(call, 2)?;
    let Some(Value::String(handle)) = argument(call, 1) else {
        return Err(type_error(call, 1, "string"));
    };
    let Some(base) = u32::try_from(base)
        .ok()
        .filter(|base| (2..=36).contains(base))
    else {
        return Err(argument_error(call, 2, b"base out of range"));
    };
    let text = bytes_of(call.heap(), Value::String(handle));
    call.push(integer_in_base(&text, base).map_or(Value::Nil, Value::Integer))
}

/// Returns the integer that `text` writes in `base`, as PUC-Rio's `b_str2int` reads it: spaces, a
/// sign, the digits 0 to 9 and the letters A to Z of either case for 10 to 35, each below `base`,
/// wrapping around modulo 2^64, then spaces; `None` for any other text.
fn integer_in_base(text: &[u8], base: u32) -> Option<i64> {
    let start = text
        .iter()
        .position(|&byte| !is_space(byte))
        .unwrap_or(text.len());
    let text = &text[start..];
    let (negative, digits) = match text.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, text),
    };
    let end = digits
        .iter()
        .position(|byte| !byte.is_ascii_alphanumeric())
        .unwrap_or(digits.len());
    let (numeral, rest) = digits.split_at(end);
    if numeral.is_empty() || !rest.iter().copied().all(is_space) {
        return None;
    }
    numeral
        .iter()
        .try_fold(0_u64, |number, &byte| {
            char::from(byte)
                .to_digit(36)
                .filter(|&digit| digit < base)
                .map(|digit| {
                    number
                        .wrapping_mul(u64::from(base))
                        .wrapping_add(u64::from(digit))
                })
        })
        .map(|number| {
            if negative {
                number.wrapping_neg().cast_signed()
            } else {
                number.cast_signed()
            }
        })
}

/// `tostring(v)`: returns the text of `v`, as `print` writes it.
fn tostring(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = check_any(call, 1)?;
    call.tostring(value).and_then(|text| call.push(text))
}

/// `format(value [, spec])`: returns the text of `value` by `spec`, as an f-string's field with
/// that spec writes it (ADR-0026, ADR-0061). With no spec, or `nil`, it is what `tostring` gives,
/// as for a field with no spec. With a spec, even an empty one, it is the result of `value`'s
/// `__format`, called with `value` and `spec`, which must be a string; for a number or a string,
/// its text by Python's format specification mini-language; and for an empty spec on any other
/// value, what `tostring` gives.
fn format_value(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = check_any(call, 1)?;
    let spec = opt_string(call, 2)?;
    call.format(value, spec).and_then(|text| call.push(text))
}

/// `type(v)`: returns the name of `v`'s type.
fn type_of(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = check_any(call, 1)?;
    call.heap()
        .create_string(value.type_name().as_bytes())
        .and_then(|name| call.push(name))
}

/// `warn(message, ...)`: sends the strings it gets, joined, as one warning to the state's warning
/// sink.
fn warn(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let count = call.arguments().len().max(1);
    let mut message = Vec::new();
    for n in 1..=count {
        let piece = check_string(call, n)?;
        message.extend(bytes_of(call.heap(), Value::String(piece)));
    }
    call.warn(&message);
    Ok(())
}

/// `xpcall(f, msgh, ...)`: calls `f` with the arguments after `msgh` in a protected call whose
/// message handler is `msgh`, and returns what `pcall` returns. The arguments are called where they
/// lie, with `msgh` taken out from among them, as PUC-Rio's are (ADR-0069).
fn xpcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match argument(call, 2) {
        Some(Value::Function(_) | Value::Native(_)) => call.protected_call_of_arguments(Some(1)),
        _ => Err(type_error(call, 2, "function")),
    }
}
