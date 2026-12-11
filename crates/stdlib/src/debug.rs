//! The `debug` library, §6.10 of the Lua 5.5 manual: `debug.debug`, `gethook`, `getinfo`,
//! `getlocal`, `getmetatable`, `getregistry`, `getupvalue`, `getuservalue`, `sethook`, `setlocal`,
//! `setmetatable`, `setupvalue`, `setuservalue`, `traceback`, `upvalueid`, and `upvaluejoin`, as
//! the [standard library spec] describes them. Each is a port of PUC-Rio Lua 5.5.1's `ldblib.c`
//! and `luaL_traceback`, built on the VM's levels and hooks, and returns what PUC-Rio's returns and
//! raises the errors it raises (ADR-0072: `debug` on a list of native calls in progress).
//!
//! Locals, upvalues, and user values are numbered from 0, and a negative local names an extra
//! argument, -1 the first (ADR-0024); stack levels and lines are numbered as PUC-Rio numbers them.
//! `debug.upvalueid` returns an integer, an object ID (ADR-0019). No argument converts between
//! strings and numbers (ADR-0023), so `debug.traceback` returns a number as its message untouched.
//! A hook belongs to a thread, and its function stays in the thread, not in the registry.
//!
//! Reading a stack's levels counts a work unit for each frame and native call it looks at; the
//! other functions count none of their own, as each does a fixed amount of work, apart from the
//! table reads that `traceback` makes to name functions, which count as table reads do.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{
    Arenas, Error, Handle, Heap, HookSpec, Info, NativeCall, NativeFunction, StackLevels, Value,
    Variable, Vm,
};

use crate::arguments::{
    argument, argument_error, check_any, check_integer, check_string, loaded_name, opt_integer,
    opt_string, table_handle, type_error, value,
};
use crate::base::{open_library, push_copy, set};
use crate::string::{buffer, push_bytes};

/// The `debug` functions, by name, in the order of PUC-Rio Lua 5.5.1's `dblib`.
const FUNCTIONS: [(&[u8], NativeFunction); 16] = [
    (b"debug", debug),
    (b"getuservalue", getuservalue),
    (b"gethook", gethook),
    (b"getinfo", getinfo),
    (b"getlocal", getlocal),
    (b"getregistry", getregistry),
    (b"getmetatable", getmetatable),
    (b"getupvalue", getupvalue),
    (b"upvaluejoin", upvaluejoin),
    (b"upvalueid", upvalueid),
    (b"setuservalue", setuservalue),
    (b"sethook", sethook),
    (b"setlocal", setlocal),
    (b"setmetatable", setmetatable),
    (b"setupvalue", setupvalue),
    (b"traceback", traceback),
];

/// The options `debug.getinfo` takes when it is given none.
const DEFAULT_OPTIONS: &[u8] = b"flnSrtu";

/// The options `debug.getinfo` knows.
const OPTIONS: &[u8] = b"SlutnrLf";

/// The levels a traceback shows before it skips any, PUC-Rio's `LEVELS1`.
const LEVELS1: i64 = 10;

/// The levels a traceback shows after it skips some, PUC-Rio's `LEVELS2`.
const LEVELS2: i64 = 11;

/// The bytes of a line `debug.debug` reads at most, the 250 of PUC-Rio's buffer but its last, for
/// the `NUL` that `fgets` ends a line with.
const COMMAND: usize = 249;

/// Puts the `debug` library in `vm`: the table `debug`, with its 16 functions, in the table of
/// globals and in the registry's `_LOADED`, as PUC-Rio's `luaopen_debug` leaves them.
///
/// The library reads and changes any local, upvalue, and metatable, so a host that runs untrusted
/// scripts leaves it out ([`sandbox.md`]).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_debug};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_debug(&mut vm)?;
/// let source = "
///     local function where() return debug.getinfo(2, 'l').currentline end
///     local line = where()
///     return line, debug.getlocal(1, 1)
/// ";
/// let chunk = vm.load_text(source.as_bytes(), b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// assert_eq!(results[0], Value::Integer(3));
/// assert_eq!(results[2], Value::Integer(3));
/// # Ok(())
/// # }
/// ```
///
/// [`sandbox.md`]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/sandbox.md
pub fn open_debug(vm: &mut Vm) -> Result<(), Error> {
    open_library(vm, b"debug", &FUNCTIONS, FUNCTIONS.len(), |_, _| Ok(()))
}

/// Returns the thread that argument 1 is, if it is one, with the number of arguments it takes,
/// as PUC-Rio's `getthread` finds it: the running thread, `None`, and 0 otherwise.
fn get_thread(call: &NativeCall<'_>) -> (Option<Handle>, usize) {
    match argument(call, 1) {
        Some(Value::Thread(thread)) => (Some(thread), 1),
        _ => (None, 0),
    }
}

/// Returns whether `value` is a function.
const fn is_function(value: Value) -> bool {
    matches!(value, Value::Function(_) | Value::Native(_))
}

/// Returns the function that is argument `n`, or raises `function expected`, as
/// `luaL_checktype(L, n, LUA_TFUNCTION)` does.
fn check_function(call: &mut NativeCall<'_>, n: usize) -> Result<Value, Error> {
    let function = value(call, n);
    if is_function(function) {
        Ok(function)
    } else {
        Err(type_error(call, n, "function"))
    }
}

/// Returns the levels of the stack of `thread`, and level `level` of them, or raises
/// `level out of range` for argument `n` when it has no such level, as `db_getlocal` and
/// `db_setlocal` raise it.
fn check_level(
    call: &mut NativeCall<'_>,
    thread: Option<Handle>,
    n: usize,
    level: i64,
) -> Result<(StackLevels, usize), Error> {
    let levels = call.stack_levels(thread)?;
    match usize::try_from(level)
        .ok()
        .filter(|&level| level < levels.len())
    {
        Some(level) => Ok((levels, level)),
        None => Err(argument_error(call, n, b"level out of range")),
    }
}

/// Pushes the string of `name`, or `nil` for none.
fn push_name(call: &mut NativeCall<'_>, name: Option<&str>) -> Result<(), Error> {
    match name {
        Some(name) => push_bytes(call, name.as_bytes()),
        None => call.push(Value::Nil),
    }
}

/// `debug.debug()`: reads lines from the input source and runs each as a chunk, writing the
/// prompt `lua_debug> ` before each, and the error of each that fails, to the error sink, until
/// the input ends or a line is `cont`, as PUC-Rio's `db_debug` does with `stdin` and `stderr`.
fn debug(call: &mut NativeCall<'_>) -> Result<(), Error> {
    loop {
        call.write_error(b"lua_debug> ");
        let Some(line) = read_command(call) else {
            return Ok(());
        };
        if line == b"cont\n" {
            return Ok(());
        }
        // A line runs up to its first `NUL`, as `strlen` measures it.
        let end = line
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(line.len());
        let ran = call
            .load_text(
                line.get(..end).unwrap_or_default(),
                b"=(debug command)",
                None,
            )
            .and_then(|chunk| {
                let results = call.call(chunk, &[]);
                call.heap().release(chunk).and(results)
            })
            .and_then(|results| {
                results
                    .into_iter()
                    .try_for_each(|result| call.heap().release(result))
            });
        // A limit's error leaves `debug.debug`, as no protected call catches it, and so does one
        // that `tostring` raises for the error's value, as `luaL_tolstring` raises it.
        if let Err(error) = ran {
            call.error_value(error)
                .and_then(|error| {
                    let text = call.tostring(error);
                    call.heap().release(error).and(text)
                })
                .and_then(|text| {
                    // `tostring` gives a string, whose bytes are its text.
                    let mut bytes = call.heap().error_text(&Error::Value(text));
                    bytes.push(b'\n');
                    call.write_error(&bytes);
                    call.heap().release(text)
                })?;
        }
    }
}

/// Reads a line of at most [`COMMAND`] bytes from the input source, with its `\n` when it has one
/// within them, as `fgets` reads one, or `None` when the input ends, or fails, before any byte.
fn read_command(call: &mut NativeCall<'_>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < COMMAND {
        match call.read_input(&mut byte) {
            Ok(1) => {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            Ok(_) | Err(_) => break,
        }
    }
    (!line.is_empty()).then_some(line)
}

/// `debug.getuservalue(u [, n])`: returns user value `n` of the userdata `u`, from 0, and `true`;
/// `nil` when `u` has no user value `n`; or `fail` when `u` isn't a userdata.
fn getuservalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let n = opt_integer(call, 2, 0)?;
    let Value::Userdata(handle) = value(call, 1) else {
        return call.push(Value::Nil);
    };
    // The userdata is an argument, so it is live.
    let held = u16::try_from(n)
        .ok()
        .and_then(|n| call.heap().user_value(handle, n).ok().flatten());
    match held {
        Some(held) => push_copy(call, held).and_then(|()| call.push(Value::Boolean(true))),
        None => call.push(Value::Nil),
    }
}

/// `debug.setuservalue(u, v [, n])`: sets user value `n` of the userdata `u`, from 0, to `v`, and
/// returns `u`, or `fail` when `u` has no user value `n`.
fn setuservalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let n = opt_integer(call, 3, 0)?;
    let Value::Userdata(handle) = value(call, 1) else {
        return Err(type_error(call, 1, "userdata"));
    };
    let stored = check_any(call, 2)?;
    let set = match u16::try_from(n) {
        Ok(n) => call.heap().set_user_value(handle, n, stored),
        Err(_) => Ok(false),
    };
    set.and_then(|set| {
        if set {
            push_copy(call, Value::Userdata(handle))
        } else {
            call.push(Value::Nil)
        }
    })
}

/// `debug.gethook([thread])`: returns the hook of `thread`, or of the running thread: its function,
/// or `nil` for a coroutine's hook that got its events from the thread that made it, its events as
/// `c`, `r`, and `l`, and its count; or `fail` when it has none.
fn gethook(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, _) = get_thread(call);
    call.hook(thread).and_then(|hook| {
        let Some(hook) = hook else {
            return call.push(Value::Nil);
        };
        let mask: Vec<u8> = [
            (hook.on_call, b'c'),
            (hook.on_return, b'r'),
            (hook.on_line, b'l'),
        ]
        .into_iter()
        .filter_map(|(on, letter)| on.then_some(letter))
        .collect();
        push_copy(call, hook.function)
            .and_then(|()| push_bytes(call, &mask))
            .and_then(|()| call.push(Value::Integer(hook.count)))
    })
}

/// `debug.sethook([thread,] hook, mask [, count])`: sets the hook of `thread`, or of the running
/// thread: `hook` runs on each call for a `c` in `mask`, each return for an `r`, each new line for
/// an `l`, and every `count` instructions for a `count` above 0. Without `hook`, the thread has no
/// hook.
fn sethook(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, arg) = get_thread(call);
    let spec = if matches!(argument(call, arg + 1), None | Some(Value::Nil)) {
        HookSpec::default()
    } else {
        let mask = check_string(call, arg + 2)?;
        let function = check_function(call, arg + 1)?;
        let count = opt_integer(call, arg + 3, 0)?;
        // The mask is an argument, so it is live.
        let mask = call.heap().string_bytes(mask).unwrap_or_default();
        // The mask runs up to its first `NUL`, as `strchr` reads it.
        let mask = mask.split(|&byte| byte == 0).next().unwrap_or_default();
        HookSpec {
            function,
            on_call: mask.contains(&b'c'),
            on_return: mask.contains(&b'r'),
            on_line: mask.contains(&b'l'),
            count,
        }
    };
    call.set_hook(thread, spec)
}

/// `debug.getinfo([thread,] f [, what])`: returns a table of what `what` asks for of the function
/// `f`, or of level `f` of the stack of `thread`, or of the running thread: `S` for its source,
/// `l` its current line, `u` its upvalues and parameters, `n` its name, `r` the values a hook's
/// call or return passes, `t` whether a tail call made it, `L` its lines, and `f` the function, all
/// but `L` by default. Returns `fail` for a level the stack doesn't have.
fn getinfo(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, arg) = get_thread(call);
    // The options are an argument, so they are live.
    let options = match opt_string(call, arg + 2)? {
        Some(handle) => call
            .heap()
            .string_bytes(handle)
            .map(<[u8]>::to_vec)
            .unwrap_or_default(),
        None => DEFAULT_OPTIONS.to_vec(),
    };
    // The options run up to their first `NUL`, as C reads them.
    let options = options
        .split(|&byte| byte == 0)
        .next()
        .unwrap_or_default()
        .to_vec();
    if options.first() == Some(&b'>') {
        return Err(argument_error(call, arg + 2, b"invalid option '>'"));
    }
    let target = value(call, arg + 1);
    // A function always has its information, and a level past the last has none.
    let info = if is_function(target) {
        call.heap().function_info(target)
    } else {
        let level = check_integer(call, arg + 1)?;
        let levels = call.stack_levels(thread)?;
        usize::try_from(level)
            .ok()
            .and_then(|level| call.level_info(&levels, level))
    };
    let Some(info) = info else {
        return call.push(Value::Nil);
    };
    if !options.iter().all(|option| OPTIONS.contains(option)) {
        return Err(argument_error(call, arg + 2, b"invalid option"));
    }
    let table = call.heap().create_table(0, 0)?;
    let filled = fill_info(call, table, &info, &options);
    match filled {
        Ok(()) => call.push(table),
        Err(error) => call.heap().release(table).and(Err(error)),
    }
}

/// Sets the fields of `table` that `options` ask for from `info`, in the order of PUC-Rio's
/// `db_getinfo`, so that the table's order of keys is PUC-Rio's.
fn fill_info(
    call: &mut NativeCall<'_>,
    table: Value,
    info: &Info,
    options: &[u8],
) -> Result<(), Error> {
    let has = |option: u8| options.contains(&option);
    let integer = |n: i64| Value::Integer(n);
    let count = |n: usize| Value::Integer(i64::try_from(n).unwrap_or(i64::MAX));
    if has(b'S') {
        // The chunk's name is a copy, so room is made for it under the memory limit first.
        let len = call.heap().function_source(info.function).len();
        let mut source = buffer(call, len)?;
        source.extend_from_slice(call.heap().function_source(info.function));
        let heap = call.heap();
        set_bytes(heap, table, b"source", &source)
            .and_then(|()| set_bytes(heap, table, b"short_src", &info.short_source))
            .and_then(|()| set(heap, table, b"linedefined", integer(info.line_defined)))
            .and_then(|()| {
                let last = integer(info.last_line_defined);
                set(heap, table, b"lastlinedefined", last)
            })
            .and_then(|()| set_bytes(heap, table, b"what", info.what.as_bytes()))?;
    }
    let heap = call.heap();
    if has(b'l') {
        set(heap, table, b"currentline", integer(info.current_line))?;
    }
    if has(b'u') {
        set(heap, table, b"nups", count(info.upvalues))?;
        set(heap, table, b"nparams", integer(i64::from(info.params)))?;
        set(heap, table, b"isvararg", Value::Boolean(info.is_vararg))?;
    }
    if has(b'n') {
        if let Some(name) = &info.name {
            set_bytes(heap, table, b"name", name.name.as_bytes())?;
            set_bytes(heap, table, b"namewhat", name.kind.name().as_bytes())?;
        } else {
            set_bytes(heap, table, b"namewhat", b"")?;
        }
    }
    if has(b'r') {
        set(heap, table, b"ftransfer", count(info.transfer.0))?;
        set(heap, table, b"ntransfer", count(info.transfer.1))?;
    }
    if has(b't') {
        set(heap, table, b"istailcall", Value::Boolean(info.tail_call))?;
        set(
            heap,
            table,
            b"extraargs",
            integer(i64::from(info.extra_args)),
        )?;
    }
    if has(b'L')
        && let Some(lines) = heap.active_lines(info.function)
    {
        let active = heap.create_table(0, 0)?;
        // `create_table` gives a table.
        let filled = table_handle(active).map_or(Ok(()), |handle| {
            lines.into_iter().try_for_each(|line| {
                heap.table_set(
                    handle,
                    Value::Integer(i64::from(line)),
                    Value::Boolean(true),
                )
            })
        });
        let stored = filled.and_then(|()| set(heap, table, b"activelines", active));
        heap.release(active).and(stored)?;
    }
    if has(b'f') && info.function != Value::Nil {
        set(heap, table, b"func", info.function)?;
    }
    Ok(())
}

/// Sets the field `name` of `table` to a new string of `bytes`.
fn set_bytes(heap: &mut Heap, table: Value, name: &[u8], bytes: &[u8]) -> Result<(), Error> {
    heap.create_string(bytes).and_then(|string| {
        let stored = set(heap, table, name, string);
        heap.release(string).and(stored)
    })
}

/// `debug.getlocal([thread,] f, local)`: returns the name and the value of local `local`, from 0,
/// of level `f` of the stack of `thread`, or of the running thread, or `fail` when it has none; or,
/// for a function `f`, the name of its parameter `local`, or `nil`. A negative `local` names an
/// extra argument, -1 the first.
fn getlocal(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, arg) = get_thread(call);
    let n = check_integer(call, arg + 2)?;
    let target = value(call, arg + 1);
    if is_function(target) {
        let name = usize::try_from(n)
            .ok()
            .and_then(|n| call.heap().parameter_name(target, n))
            .map(str::to_owned);
        return push_name(call, name.as_deref());
    }
    let level = check_integer(call, arg + 1)?;
    let (levels, level) = check_level(call, thread, arg + 1, level)?;
    match call.local(&levels, level, n) {
        Some((name, local)) => {
            push_bytes(call, name.as_bytes()).and_then(|()| push_copy(call, local))
        }
        None => call.push(Value::Nil),
    }
}

/// `debug.setlocal([thread,] level, local, value)`: sets local `local`, from 0, of level `level` of
/// the stack of `thread`, or of the running thread, to `value`, and returns its name, or `nil` when
/// it has none.
fn setlocal(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, arg) = get_thread(call);
    let level = check_integer(call, arg + 1)?;
    let n = check_integer(call, arg + 2)?;
    let (levels, level) = check_level(call, thread, arg + 1, level)?;
    let stored = check_any(call, arg + 3)?;
    call.set_local(&levels, level, n, stored)
        .and_then(|name| push_name(call, name.as_deref()))
}

/// `debug.getregistry()`: returns the registry.
fn getregistry(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.registry()
        .and_then(|registry| push_copy(call, registry))
}

/// `debug.getmetatable(v)`: returns the metatable of `v`, even one that `__metatable` protects, or
/// `nil`.
fn getmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = check_any(call, 1)?;
    call.heap()
        .metatable(object)
        .and_then(|metatable| push_copy(call, metatable.map_or(Value::Nil, Value::Table)))
}

/// `debug.setmetatable(v, t)`: gives `v` the metatable `t`, or none for `nil`, even one that
/// `__metatable` protects, and for a value that isn't a table or a userdata, gives its type the
/// metatable; returns `v`.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let metatable = match argument(call, 2) {
        Some(Value::Nil) => None,
        Some(Value::Table(metatable)) => Some(metatable),
        _ => return Err(type_error(call, 2, "nil or table")),
    };
    let object = value(call, 1);
    call.heap()
        .set_metatable(object, metatable)
        .and_then(|()| push_copy(call, object))
}

/// `debug.getupvalue(f, up)`: returns the name and the value of upvalue `up`, from 0, of the
/// function `f`, or nothing when it has none.
fn getupvalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let n = check_integer(call, 2)?;
    let function = check_function(call, 1)?;
    let upvalue = usize::try_from(n)
        .ok()
        .and_then(|n| call.function_upvalue(function, n));
    match upvalue {
        Some((name, held)) => {
            push_bytes(call, name.as_bytes()).and_then(|()| push_copy(call, held))
        }
        None => Ok(()),
    }
}

/// `debug.setupvalue(f, up, value)`: sets upvalue `up`, from 0, of the function `f` to `value`,
/// and returns its name, or nothing when it has none.
fn setupvalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let stored = check_any(call, 3)?;
    let n = check_integer(call, 2)?;
    let function = check_function(call, 1)?;
    let name = match usize::try_from(n) {
        Ok(n) => call.set_function_upvalue(function, n, stored),
        Err(_) => Ok(None),
    };
    name.and_then(|name| name.map_or(Ok(()), |name| push_bytes(call, name.as_bytes())))
}

/// Returns upvalue `n` of the function that is argument `f`, from argument `up`, after checking
/// both, with whether the function has it, as PUC-Rio's `checkupval` checks them.
fn check_upvalue(
    call: &mut NativeCall<'_>,
    f: usize,
    up: usize,
) -> Result<(Value, usize, bool), Error> {
    let n = check_integer(call, up)?;
    let function = check_function(call, f)?;
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    let has = call.function_upvalue(function, n).is_some();
    Ok((function, n, has))
}

/// `debug.upvalueid(f, n)`: returns the ID of upvalue `n`, from 0, of the function `f`, an integer
/// that the functions that share the upvalue share, or `fail` when `f` has no upvalue `n`.
fn upvalueid(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (function, n, _) = check_upvalue(call, 1, 2)?;
    call.heap().upvalue_id(function, n).and_then(|id| {
        // IDs count up from 1, one for each object, so they never pass `i64::MAX`.
        let id = id.map_or(Value::Nil, |id| {
            Value::Integer(i64::try_from(id).unwrap_or(i64::MAX))
        });
        call.push(id)
    })
}

/// `debug.upvaluejoin(f1, n1, f2, n2)`: makes upvalue `n1` of the Lua function `f1` refer to
/// upvalue `n2` of the Lua function `f2`, from 0.
fn upvaluejoin(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (f1, n1, has1) = check_upvalue(call, 1, 2)?;
    if !has1 {
        return Err(argument_error(call, 2, b"invalid upvalue index"));
    }
    let (f2, n2, has2) = check_upvalue(call, 3, 4)?;
    if !has2 {
        return Err(argument_error(call, 4, b"invalid upvalue index"));
    }
    if matches!(f1, Value::Native(_)) {
        return Err(argument_error(call, 1, b"Lua function expected"));
    }
    if matches!(f2, Value::Native(_)) {
        return Err(argument_error(call, 3, b"Lua function expected"));
    }
    call.heap().join_upvalues(f1, n1, f2, n2).map(drop)
}

/// `debug.traceback([thread,] [message [, level]])`: returns `message`, a newline, and the
/// traceback of the stack of `thread`, or of the running thread, from level `level`, 1 by default
/// for the running thread and 0 for another; or `message` untouched when it is a value that isn't
/// a string.
fn traceback(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (thread, arg) = get_thread(call);
    let message = match argument(call, arg + 1) {
        None | Some(Value::Nil) => None,
        Some(Value::String(handle)) => Some(handle),
        Some(other) => return push_copy(call, other),
    };
    // The main thread's object exists when a script holds it.
    let own = match (thread, call.running_coroutine()) {
        (None, _) => true,
        (Some(thread), Some(running)) => thread == running,
        (Some(thread), None) => call
            .main_thread()
            .is_ok_and(|main| main == Value::Thread(thread)),
    };
    let level = opt_integer(call, arg + 2, i64::from(own))?;
    let levels = call.stack_levels(thread)?;
    let mut text = Vec::new();
    if let Some(message) = message {
        // The message is a copy, so room is made for it under the memory limit first. It is an
        // argument, so it is live.
        let len = call.heap().string_bytes(message).map_or(0, <[u8]>::len);
        text = buffer(call, len)?;
        text.extend_from_slice(call.heap().string_bytes(message).unwrap_or_default());
        append(call, &mut text, b"\n")?;
    }
    append(call, &mut text, b"stack traceback:")?;
    let len = i64::try_from(levels.len()).unwrap_or(i64::MAX);
    let last = (len - 1).max(0);
    let mut limit = if last.saturating_sub(level) > LEVELS1 + LEVELS2 {
        LEVELS1
    } else {
        -1
    };
    let mut level = level;
    while (0..len).contains(&level) {
        let current = level;
        level += 1;
        if limit == 0 {
            let skip = last - level - LEVELS2 + 1;
            let line = format!("\n\t...\t(skipping {skip} levels)");
            append(call, &mut text, line.as_bytes())?;
            level += skip;
        } else {
            // `current` is a level of `levels`, so it has its information.
            let info = call.level_info(&levels, usize::try_from(current).unwrap_or(usize::MAX));
            info.map_or(Ok(Vec::new()), |info| level_line(call, &info))
                .and_then(|line| append(call, &mut text, &line))?;
        }
        limit -= 1;
    }
    push_bytes(call, &text)
}

/// Appends `piece` to `text`, counting a work unit for each byte, after making room under the
/// memory limit for the whole text, so that a traceback's text never holds more memory than the
/// limit leaves.
fn append(call: &mut NativeCall<'_>, text: &mut Vec<u8>, piece: &[u8]) -> Result<(), Error> {
    let len = u64::try_from(text.len().saturating_add(piece.len())).unwrap_or(u64::MAX);
    call.heap()
        .spend(piece.len())
        .and_then(|()| call.heap().make_room(len))
        .and_then(|()| text.try_reserve(piece.len()).map_err(Error::from))
        .map(|()| text.extend_from_slice(piece))
}

/// Returns the line of a traceback for the level `info` describes, as `luaL_traceback` writes it:
/// where it runs, the name of its function, and a line for a tail call.
fn level_line(call: &mut NativeCall<'_>, info: &Info) -> Result<Vec<u8>, Error> {
    let function = match &info.name {
        Some(Variable { kind, name, .. }) => Ok(format!("{} '{name}'", kind.name()).into_bytes()),
        None if info.what == "main" => Ok(b"main chunk".to_vec()),
        None => loaded_name(call, info.function).map(|found| match found {
            Some(name) => [&b"function '"[..], &name, b"'"].concat(),
            None if info.what != "C" => [
                &b"function <"[..],
                &info.short_source,
                format!(":{}>", info.line_defined).as_bytes(),
            ]
            .concat(),
            None => b"?".to_vec(),
        }),
    };
    function.map(|function| {
        let mut text = b"\n\t".to_vec();
        text.extend_from_slice(&info.short_source);
        if info.current_line > 0 {
            text.extend_from_slice(format!(":{}", info.current_line).as_bytes());
        }
        text.extend_from_slice(b": in ");
        text.extend_from_slice(&function);
        if info.tail_call {
            text.extend_from_slice(b"\n\t(...tail calls...)");
        }
        text
    })
}
