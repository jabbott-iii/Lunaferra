//! The `coroutine` library, §6.2 of the Lua 5.5 manual: `coroutine.close`, `create`,
//! `isyieldable`, `resume`, `running`, `status`, `wrap`, and `yield`, as the [standard library
//! spec] describes them. Each is a port of PUC-Rio Lua 5.5.1's `lcorolib.c`, built on the VM's
//! threads (ADR-0053: coroutines as states the one loop switches between), and returns what
//! PUC-Rio's returns and raises the errors it raises.
//!
//! The main thread is a thread value too, which `coroutine.running` returns with `true` on the main
//! thread: the state makes it the first time a script asks for it (ADR-0065: the main thread's
//! object, and `coroutine.wrap`'s resumes). A function that `coroutine.wrap` makes keeps its
//! coroutine as a value of its own, and resumes it with
//! [`NativeCall::resume_wrapped`](lunaferra_vm::NativeCall::resume_wrapped), which raises an error
//! where `coroutine.resume` returns `false`, after closing a coroutine that an error ended, with the
//! position of the function's caller before a string, as PUC-Rio's `auxwrap` raises it.
//!
//! No function counts work units of its own: each passes the values it gets, which the instructions
//! that made them already counted, as `select` and `pcall` pass theirs.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{Arenas, Error, Handle, NativeCall, NativeFunction, ThreadStatus, Value, Vm};

use crate::arguments::{argument, raise, type_error, value};
use crate::base::{open_library, push_arguments, push_copy};
use crate::string::push_bytes;

/// The `coroutine` functions, by name, in the order of PUC-Rio Lua 5.5.1's `co_funcs`.
const FUNCTIONS: [(&[u8], NativeFunction); 8] = [
    (b"create", create),
    (b"resume", resume),
    (b"running", running),
    (b"status", status),
    (b"wrap", wrap),
    (b"yield", yield_values),
    (b"isyieldable", isyieldable),
    (b"close", close),
];

/// The error of a `close` of the main thread, from the main thread, PUC-Rio's.
const CLOSE_MAIN: &[u8] = b"cannot close main thread";

/// The error of a `close` of a coroutine that resumed the running one, PUC-Rio's.
const CLOSE_NORMAL: &[u8] = b"cannot close a normal coroutine";

/// Puts the `coroutine` library in `vm`: the table `coroutine`, with `create`, `resume`,
/// `running`, `status`, `wrap`, `yield`, `isyieldable`, and `close`, in the table of globals and in
/// the registry's `_LOADED`, as PUC-Rio's `luaopen_coroutine` leaves them.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_coroutine};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_coroutine(&mut vm)?;
/// let source = "
///     local counter = coroutine.wrap(function()
///         for n = 1, 4 do coroutine.yield(n * 10) end
///     end)
///     return counter(), counter(), counter()
/// ";
/// let chunk = vm.load_text(source.as_bytes(), b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// assert_eq!(results, [10, 20, 30].map(Value::Integer));
/// # Ok(())
/// # }
/// ```
pub fn open_coroutine(vm: &mut Vm) -> Result<(), Error> {
    open_library(vm, b"coroutine", &FUNCTIONS, FUNCTIONS.len(), |_, _| Ok(()))
}

/// Returns the thread that `value` names, if it is one.
const fn thread_in(value: Value) -> Option<Handle> {
    match value {
        Value::Thread(thread) => Some(thread),
        _ => None,
    }
}

/// Returns the thread that is argument `n`, or raises `thread expected`, as PUC-Rio's `getco`
/// does.
fn check_thread(call: &mut NativeCall<'_>, n: usize) -> Result<Handle, Error> {
    thread_in(value(call, n)).ok_or_else(|| type_error(call, n, "thread"))
}

/// Returns the function that is argument `n`, or raises `function expected`, as
/// `luaL_checktype(L, n, LUA_TFUNCTION)` does.
fn check_function(call: &mut NativeCall<'_>, n: usize) -> Result<Value, Error> {
    match value(call, n) {
        function @ (Value::Function(_) | Value::Native(_)) => Ok(function),
        _ => Err(type_error(call, n, "function")),
    }
}

/// Returns the thread that is argument 1, or else the running coroutine, or `None` for the main
/// thread, as PUC-Rio's `getoptco` finds it.
fn thread_or_running(call: &mut NativeCall<'_>) -> Result<Option<Handle>, Error> {
    if argument(call, 1).is_none() {
        Ok(call.running_coroutine())
    } else {
        check_thread(call, 1).map(Some)
    }
}

/// `coroutine.create(f)`: returns a new coroutine whose body is `f`, which must be a function.
fn create(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_function(call, 1)
        .and_then(|function| call.heap().create_thread(function))
        .and_then(|thread| call.push(thread))
}

/// `coroutine.resume(co, ...)`: runs `co` with the other arguments, and returns `true` and the
/// values it yields or returns, or `false` and the error that ended it or that refused the resume.
fn resume(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_thread(call, 1)
        .and_then(|thread| push_arguments(call, 2).and_then(|()| call.resume(thread)))
}

/// `coroutine.running()`: returns the running coroutine and `false`, or the main thread and
/// `true`.
fn running(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let running = match call.running_coroutine() {
        Some(thread) => Ok((Value::Thread(thread), false)),
        None => call.main_thread().map(|main| (main, true)),
    };
    running.and_then(|(thread, main)| {
        push_copy(call, thread).and_then(|()| call.push(Value::Boolean(main)))
    })
}

/// `coroutine.status(co)`: returns `"suspended"`, `"running"`, `"normal"`, or `"dead"`.
fn status(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_thread(call, 1)
        .and_then(|thread| call.thread_status(thread))
        .and_then(|status| push_bytes(call, status.name().as_bytes()))
}

/// `coroutine.wrap(f)`: returns a function that resumes a new coroutine whose body is `f` with its
/// arguments, and returns the values it yields or returns, or raises its error.
fn wrap(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_function(call, 1)
        .and_then(|function| call.heap().create_thread(function))
        .and_then(|thread| {
            let made = call
                .heap()
                .create_native_with_upvalues(resume_wrapped, &[thread]);
            let released = call.heap().release(thread);
            made.and_then(|native| released.and_then(|()| call.push(native)))
        })
}

/// The function that `coroutine.wrap` returns, which holds its coroutine as upvalue 0: resumes it
/// with its arguments, as PUC-Rio's `auxwrap` does.
fn resume_wrapped(call: &mut NativeCall<'_>) -> Result<(), Error> {
    // The upvalue is always the coroutine `wrap` made.
    call.upvalue(0)
        .and_then(thread_in)
        .ok_or(Error::InvalidCode)
        .and_then(|thread| push_arguments(call, 1).and_then(|()| call.resume_wrapped(thread)))
}

/// `coroutine.yield(...)`: suspends the running coroutine, whose resume returns the arguments, and
/// returns the values of the next resume.
fn yield_values(call: &mut NativeCall<'_>) -> Result<(), Error> {
    push_arguments(call, 1).and_then(|()| call.yield_values())
}

/// `coroutine.isyieldable([co])`: returns whether `co`, or the running thread, could yield.
fn isyieldable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    thread_or_running(call)
        .and_then(|thread| thread.map_or(Ok(false), |thread| call.is_yieldable(thread)))
        .and_then(|yieldable| call.push(Value::Boolean(yieldable)))
}

/// `coroutine.close([co])`: closes `co`, or the running coroutine, which must be suspended, dead,
/// or running, and returns `true`, or `false` and the error, as the VM's close gives them; closing
/// the running coroutine ends it. A normal coroutine, or the main thread, raises PUC-Rio's error,
/// with the position of the caller, which the library adds before asking the VM.
fn close(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let main = call.running_coroutine().is_none();
    thread_or_running(call).and_then(|thread| match thread {
        Some(thread) => call.thread_status(thread).and_then(|status| match status {
            ThreadStatus::Normal => Err(raise(call, CLOSE_NORMAL)),
            ThreadStatus::Running if main => Err(raise(call, CLOSE_MAIN)),
            _ => call.close_thread(thread),
        }),
        None => Err(raise(call, CLOSE_MAIN)),
    })
}
