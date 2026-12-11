//! Coroutines and plain calls (ADR-0053): `resume`, `yield`, and `close` with the values they pass,
//! the statuses of threads, yields across `pcall`, `xpcall`, metamethods, and tail calls, PUC-Rio
//! Lua 5.5.1's errors for a yield across a plain call, a finalizer, a message handler, or the
//! `__close` calls of an error, and from the main thread, a coroutine that an error ends, closing a
//! suspended, dead, or running coroutine, upvalues shared across threads, the loop collector and
//! weak tables with threads, the limits on nested resumes and on the values a resume passes,
//! plain calls from native functions, and the host's resumes and closes of coroutines, with their
//! pauses (ADR-0037). The `coroutine` library is in `lunaferra-stdlib`, which
//! depends on this crate, so the tests define the functions they need.

use std::cell::RefCell;
use std::sync::Arc;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{
    Arenas, Collectable, Error, Handle, Heap, NativeCall, NativeFunction, OnLimit, Resumed,
    RuntimeError, ThreadStatus, Value, Vm,
};

thread_local! {
    /// What the running test's `log` recorded. Each test runs on a thread of its own.
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Returns the thread `value` names.
fn thread_of(value: Value) -> Result<Handle, Error> {
    match value {
        Value::Thread(thread) => Ok(thread),
        _ => Err(Error::NotIndexable("no thread")),
    }
}

/// Returns the integer `value` holds, as a count.
fn count_of(value: Value) -> usize {
    match value {
        Value::Integer(count) => usize::try_from(count).expect("a count fits"),
        _ => 0,
    }
}

/// Pushes copies of `values` as the call's results.
fn push_all(call: &mut NativeCall<'_>, values: &[Value]) -> Result<(), Error> {
    values.iter().try_for_each(|&value| {
        call.heap().increment(value)?;
        call.push(value)
    })
}

/// Describes `value`: a string's text, or a number, a boolean, or `nil` as Lua writes it, or the
/// type of any other value.
fn describe(heap: &Heap, value: Value) -> String {
    match value {
        Value::String(handle) => {
            String::from_utf8_lossy(heap.string_bytes(handle).expect("a string's bytes"))
                .into_owned()
        }
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::Integer(_) | Value::Float(_) => value.to_number_text().expect("a number's text"),
        other => other.type_name().to_owned(),
    }
}

/// Makes a coroutine of its argument, as `coroutine.create` does.
fn create(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = argument(call, 0);
    let thread = call.heap().create_thread(function)?;
    call.push(thread)
}

/// Resumes its first argument with the others, as `coroutine.resume` does.
fn resume(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let thread = thread_of(argument(call, 0))?;
    push_all(call, arguments.get(1..).unwrap_or(&[]))?;
    call.resume(thread)
}

/// Yields its arguments, as `coroutine.yield` does.
fn yield_values(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    push_all(call, &arguments)?;
    call.yield_values()
}

/// Yields nothing, whatever its arguments.
fn yield_none(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.yield_values()
}

/// Resumes its first argument with as many integers as its second says.
fn resume_n(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let thread = thread_of(argument(call, 0))?;
    let count = count_of(argument(call, 1));
    (0..count)
        .try_for_each(|index| call.push(Value::Integer(i64::try_from(index).unwrap_or(0))))?;
    call.resume(thread)
}

/// Returns as many integers as its argument says.
fn spread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let count = count_of(argument(call, 0));
    (0..count).try_for_each(|index| call.push(Value::Integer(i64::try_from(index).unwrap_or(0))))
}

/// Returns the status of its argument, as `coroutine.status` does.
fn status(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let status = call.thread_status(thread_of(argument(call, 0))?)?;
    let name = call.heap().create_string(status.name().as_bytes())?;
    call.push(name)
}

/// Closes its argument, as `coroutine.close` does.
fn close(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let thread = thread_of(argument(call, 0))?;
    call.close_thread(thread)
}

/// Calls its first argument with the others in a protected call, as `pcall` does.
fn pcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    push_all(call, &arguments)?;
    call.protected_call(None)
}

/// Calls its first argument in a protected call whose message handler is its second, as `xpcall`
/// does.
fn xpcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (function, handler) = (argument(call, 0), argument(call, 1));
    push_all(call, &[function])?;
    call.heap().increment(handler)?;
    call.protected_call(Some(handler))
}

/// Raises its first argument, with the position of the Lua function at the level its second
/// argument gives, 1 by default, before a string, as `error` does.
fn error(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = argument(call, 0);
    let level = match argument(call, 1) {
        Value::Integer(level) => usize::try_from(level).expect("a level fits"),
        _ => 1,
    };
    let value = match (value, call.position(level)) {
        (Value::String(handle), Some(position)) => {
            let text = [
                format!("{position}: ").as_bytes(),
                call.heap().string_bytes(handle)?,
            ]
            .concat();
            call.heap().create_string(&text)?
        }
        (value, _) => {
            call.heap().increment(value)?;
            value
        }
    };
    Err(Error::Value(value))
}

/// Gives the table that is its first argument the metatable that is its second, and returns it.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, metatable) = (argument(call, 0), argument(call, 1));
    let Value::Table(metatable) = metatable else {
        return Err(Error::NotIndexable("no metatable"));
    };
    call.heap().set_metatable(table, Some(metatable))?;
    push_all(call, &[table])
}

/// Records its arguments, described and joined by spaces.
fn log(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let heap = call.heap();
    let line: Vec<String> = arguments
        .iter()
        .map(|&value| describe(heap, value))
        .collect();
    LOG.with(|log| log.borrow_mut().push(line.join(" ")));
    Ok(())
}

/// Sorts the table that is its first argument in place, from key 0, with the function that is its
/// second as `<`, by insertion: a test-written `table.sort`, whose comparator runs in plain calls.
fn sort(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, less) = (argument(call, 0), argument(call, 1));
    let Value::Table(table) = table else {
        return Err(Error::NotIndexable("no table"));
    };
    let length = call.heap().table_length(table)?;
    let mut values = Vec::new();
    for key in 0..length {
        // The table holds each value while the sort runs, so the copies need no counts.
        let value = call.heap().table_get(table, Value::Integer(key))?;
        call.heap().release(value)?;
        values.push(value);
    }
    for start in 1..values.len() {
        let mut at = start;
        while at > 0 {
            let results = call.call(less, &[values[at], values[at - 1]])?;
            let before = results.first() == Some(&Value::Boolean(true));
            for result in results {
                call.heap().release(result)?;
            }
            if !before {
                break;
            }
            values.swap(at, at - 1);
            at -= 1;
        }
    }
    for (key, value) in (0..).zip(values) {
        call.heap().table_set(table, Value::Integer(key), value)?;
    }
    Ok(())
}

/// Calls its first argument with the others in a plain call, and returns its results.
fn plain(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let results = call.call(argument(call, 0), arguments.get(1..).unwrap_or(&[]))?;
    results.into_iter().try_for_each(|value| call.push(value))
}

/// Calls its first argument in a plain call, and returns `true` and its results, or, dropping the
/// error, `false` and the position of the Lua function that called it.
fn try_call(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match call.call(argument(call, 0), &[]) {
        Ok(results) => {
            call.push(Value::Boolean(true))?;
            results.into_iter().try_for_each(|value| call.push(value))
        }
        Err(error) => {
            if let Error::Value(value) = error {
                call.heap().release(value)?;
            }
            // The failed call's frames are still above this function's levels.
            let position = call.position(1).expect("a Lua function called it");
            let text = call.heap().create_string(position.to_string().as_bytes())?;
            call.push(Value::Boolean(false))?;
            call.push(text)
        }
    }
}

/// Calls its first argument in a plain call, drops its error, and returns nothing.
fn try_quietly(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if let Err(Error::Value(value)) = call.call(argument(call, 0), &[]) {
        call.heap().release(value)?;
    }
    Ok(())
}

/// Calls its first argument in a plain call that fails, drops the error, and ends with a protected
/// call of its second argument.
fn try_then_pcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if let Err(Error::Value(value)) = call.call(argument(call, 0), &[]) {
        call.heap().release(value)?;
    }
    push_all(call, &[argument(call, 1)])?;
    call.protected_call(None)
}

/// Runs a loop collection.
fn collect(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.heap().collect().map(drop)
}

/// Returns the number of entries of the table that is its argument.
fn entries(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let Value::Table(table) = argument(call, 0) else {
        return Err(Error::NotIndexable("no table"));
    };
    let entries = call.heap().table_entries(table)?;
    call.push(Value::Integer(i64::try_from(entries).unwrap_or(0)))
}

/// Returns an internal error.
fn breaks(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::InvalidCode)
}

/// Returns the position of the Lua function at the level its argument gives, as `chunk:line`, or
/// `nil` when there is none.
fn position(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let level = count_of(argument(call, 0));
    match call.position(level) {
        Some(position) => {
            let text = call.heap().create_string(position.to_string().as_bytes())?;
            call.push(text)
        }
        None => call.push(Value::Nil),
    }
}

/// Returns the main thread's value, as `coroutine.running()` does on the main thread.
fn main_thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let main = call.main_thread()?;
    push_all(call, &[main])
}

/// Returns the running coroutine, or `nil` on the main thread.
fn running(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match call.running_coroutine() {
        Some(thread) => push_all(call, &[Value::Thread(thread)]),
        None => call.push(Value::Nil),
    }
}

/// Returns whether its argument could yield, as `coroutine.isyieldable(co)` does.
fn yieldable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let yieldable = call.is_yieldable(thread_of(argument(call, 0))?)?;
    call.push(Value::Boolean(yieldable))
}

/// Resumes its first argument with the others as a function of `coroutine.wrap` does.
fn wrapped(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let thread = thread_of(argument(call, 0))?;
    push_all(call, arguments.get(1..).unwrap_or(&[]))?;
    call.resume_wrapped(thread)
}

/// The native functions every test's state has as globals.
const NATIVES: [(&str, NativeFunction); 27] = [
    ("create", create),
    ("resume", resume),
    ("yield", yield_values),
    ("yield_none", yield_none),
    ("resume_n", resume_n),
    ("spread", spread),
    ("status", status),
    ("close", close),
    ("pcall", pcall),
    ("xpcall", xpcall),
    ("error", error),
    ("setmetatable", setmetatable),
    ("log", log),
    ("sort", sort),
    ("call", plain),
    ("try", try_call),
    ("try_quietly", try_quietly),
    ("try_then_pcall", try_then_pcall),
    ("collect", collect),
    ("entries", entries),
    ("breaks", breaks),
    ("position", position),
    ("print", log),
    ("main", main_thread),
    ("running", running),
    ("yieldable", yieldable),
    ("wrapped", wrapped),
];

/// Returns a state whose globals hold [`NATIVES`].
fn state() -> Vm {
    let mut vm = Vm::with_seed(0).expect("a state");
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    for (name, function) in NATIVES {
        let heap = vm.heap_mut();
        let native = heap.create_native(function).expect("a native function");
        let key = heap.create_string(name.as_bytes()).expect("a string");
        heap.table_set(globals, key, native).expect("a store");
        heap.release(key).expect("a release");
        heap.release(native).expect("a release");
    }
    vm
}

/// Returns the global `name` of `vm`, with a counted reference of its own.
fn global(vm: &mut Vm, name: &str) -> Value {
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    let heap = vm.heap_mut();
    let key = heap.create_string(name.as_bytes()).expect("a string");
    let value = heap.table_get(globals, key).expect("a global");
    heap.release(key).expect("a release");
    value
}

/// Compiles `source` as the chunk `@test.lua`, and loads it in `vm`.
fn load(vm: &mut Vm, source: &str) -> Value {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source parses");
    let mut prototype = compile(bytes, &lexed, &tree).expect("the source compiles");
    let mut pending = vec![&mut prototype];
    while let Some(prototype) = pending.pop() {
        prototype.debug.source = Arc::from(&b"@test.lua"[..]);
        pending.extend(prototype.children.iter_mut());
    }
    vm.load(prototype).expect("the chunk loads")
}

/// Runs `source` in `vm`, and returns its results, as counted references that the caller owns, or
/// the error it raised.
fn values_in(vm: &mut Vm, source: &str) -> Result<Vec<Value>, Error> {
    let chunk = load(vm, source);
    let results = vm.call(chunk, &[]);
    vm.heap_mut().release(chunk).expect("a release");
    results
}

/// Describes `values`, and releases them.
fn described(vm: &mut Vm, values: Vec<Value>) -> Vec<String> {
    let texts = values
        .iter()
        .map(|&value| describe(vm.heap(), value))
        .collect();
    for value in values {
        vm.heap_mut().release(value).expect("a release");
    }
    texts
}

/// Runs `source` in `vm`, and returns its results described, or the error it raised.
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<String>, Error> {
    values_in(vm, source).map(|values| described(vm, values))
}

/// Runs `source` in a new state, and returns its results described, or the error it raised.
fn run(source: &str) -> Result<Vec<String>, Error> {
    run_in(&mut state(), source)
}

/// Checks that `source` returns the values `expected` describes.
#[track_caller]
fn returns(source: &str, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|&text| text.to_owned()).collect();
    assert_eq!(run(source), Ok(expected), "{source}");
}

/// Takes what the running test's `log` recorded.
fn logged() -> Vec<String> {
    LOG.with(|log| log.take())
}

/// A function that makes a table whose `__close` logs its name and the error it gets, then raises
/// `fail`, if any, as an error without a position.
const MAKE_CLOSABLE: &str = "local function mk(name, fail)\n\
    return setmetatable({}, {__close = function(_, e)\n\
    log(name, e)\n\
    if fail then error(fail, 0) end\n\
    end})\n\
    end\n";

/// Returns a runtime error of kind `kind` with no position, as a native function's request raises
/// it.
fn bare(kind: Error) -> Error {
    Error::Runtime(Box::new(RuntimeError::new(kind, None, None)))
}

#[test]
fn resume_and_yield_pass_values_both_ways() {
    returns(
        "local co = create(function(a, b)\n\
         local c, d = yield(a + b, \"first\")\n\
         local e = yield(c * d)\n\
         return e, \"done\"\n\
         end)\n\
         local ok1, x1, y1 = resume(co, 1, 2)\n\
         local s1 = status(co)\n\
         local ok2, x2 = resume(co, 3, 4)\n\
         local ok3, x3, y3 = resume(co, \"last\")\n\
         local s3 = status(co)\n\
         local ok4, x4 = resume(co)\n\
         return ok1, x1, y1, s1, ok2, x2, ok3, x3, y3, s3, ok4, x4",
        &[
            "true",
            "3",
            "first",
            "suspended",
            "true",
            "12",
            "true",
            "last",
            "done",
            "dead",
            "false",
            "cannot resume dead coroutine",
        ],
    );
}

#[test]
fn a_status_names_a_running_a_normal_a_suspended_and_a_dead_coroutine() {
    returns(
        "local outer, inner\n\
         local seen = {}\n\
         inner = create(function()\n\
         seen[0] = status(inner)\n\
         seen[1] = status(outer)\n\
         end)\n\
         outer = create(function()\n\
         resume(inner)\n\
         seen[2] = status(inner)\n\
         end)\n\
         local before = status(outer)\n\
         resume(outer)\n\
         return before, seen[0], seen[1], seen[2], status(outer)",
        &["suspended", "running", "normal", "dead", "dead"],
    );
}

#[test]
fn a_coroutine_yields_across_pcall_and_goes_on_inside_it() {
    returns(
        "local co = create(function()\n\
         local ok, a, b = pcall(function(x)\n\
         local y = yield(x + 1)\n\
         return y * 2, \"inner\"\n\
         end, 10)\n\
         local ok2, err = pcall(function()\n\
         yield(\"again\")\n\
         error(\"boom\")\n\
         end)\n\
         local ok3, v = pcall(yield, \"direct\")\n\
         return ok, a, b, ok2, err, ok3, v\n\
         end)\n\
         local _, first = resume(co)\n\
         local _, second = resume(co, 5)\n\
         local _, third = resume(co)\n\
         return first, second, third, resume(co, \"back\")",
        &[
            "11",
            "again",
            "direct",
            "true",
            "true",
            "10",
            "inner",
            "false",
            "test.lua:8: boom",
            "true",
            "back",
        ],
    );
}

#[test]
fn a_coroutine_yields_across_xpcall_whose_handler_runs_after_the_resume() {
    returns(
        "local co = create(function()\n\
         return xpcall(function()\n\
         local v = yield(\"paused\")\n\
         error(v)\n\
         end, function(m) return \"handled \" + m end)\n\
         end)\n\
         local _, paused = resume(co)\n\
         return paused, resume(co, \"late\")",
        &["paused", "true", "false", "handled test.lua:4: late"],
    );
}

#[test]
fn a_message_handler_cannot_yield() {
    returns(
        "local co = create(function()\n\
         return xpcall(function() error(\"first\") end, function(m)\n\
         local ok, e = pcall(yield, \"no\")\n\
         return e\n\
         end)\n\
         end)\n\
         return resume(co)",
        &["true", "false", "attempt to yield across a C-call boundary"],
    );
}

#[test]
fn a_yield_across_a_plain_call_gets_puc_rios_error() {
    returns(
        "local t = {3, 1, 2}\n\
         sort(t, function(a, b) return a < b end)\n\
         local co = create(function()\n\
         local u = {2, 1}\n\
         sort(u, function(a, b) yield(\"inside\") return a < b end)\n\
         return \"unreachable\"\n\
         end)\n\
         local ok, err = resume(co)\n\
         return t[0], t[1], t[2], ok, err, status(co)",
        &[
            "1",
            "2",
            "3",
            "false",
            "attempt to yield across a C-call boundary",
            "dead",
        ],
    );
}

#[test]
fn a_yield_from_the_main_thread_gets_puc_rios_error() {
    assert_eq!(run("yield(1)"), Err(bare(Error::YieldOutsideCoroutine)));
    returns(
        "return pcall(yield, 1)",
        &["false", "attempt to yield from outside a coroutine"],
    );
    // A yield the host calls itself raises the bare kind, as a native function's error does.
    let mut vm = state();
    let yield_value = global(&mut vm, "yield");
    assert_eq!(
        vm.call(yield_value, &[Value::Integer(1)]),
        Err(Error::YieldOutsideCoroutine)
    );
    assert_eq!(
        Error::YieldOutsideCoroutine.to_string(),
        "attempt to yield from outside a coroutine"
    );
}

#[test]
fn a_finalizer_and_the_close_of_an_error_cannot_yield_but_a_normal_close_can() {
    returns(
        "local co = create(function()\n\
         local t = setmetatable({}, {__gc = function() log(\"gc\", pcall(yield)) end})\n\
         t = nil\n\
         pcall(function()\n\
         local x <close> = setmetatable({}, {__close = function() log(\"close\", pcall(yield)) end})\n\
         error(\"e\")\n\
         end)\n\
         do\n\
         local y <close> = setmetatable({}, {__close = function() yield(\"closing\") end})\n\
         end\n\
         return \"end\"\n\
         end)\n\
         local a, b = resume(co)\n\
         local c, d = resume(co)\n\
         return a, b, c, d",
        &["true", "closing", "true", "end"],
    );
    assert_eq!(
        logged(),
        [
            "gc false attempt to yield across a C-call boundary",
            "close false attempt to yield across a C-call boundary",
        ]
    );
}

#[test]
fn a_yield_inside_a_metamethod_or_a_tail_call_finishes_the_instruction_on_resume() {
    returns(
        "local mt = {\n\
         __index = function(t, k) return yield(k) end,\n\
         __lt = function(a, b) return yield(\"lt\") end,\n\
         }\n\
         local co = create(function()\n\
         local t = setmetatable({}, mt)\n\
         local v = t.foo\n\
         local less = t < t\n\
         return v, less\n\
         end)\n\
         local _, k = resume(co)\n\
         local _, l = resume(co, 42)\n\
         return k, l, resume(co, false)",
        &["foo", "lt", "true", "42", "false"],
    );
}

#[test]
fn an_error_ends_a_coroutine_which_keeps_it_for_close() {
    let source = [
        MAKE_CLOSABLE,
        "local co = create(function()\n\
         local x <close> = mk(\"x\")\n\
         error(\"boom\")\n\
         end)\n\
         local ok, e = resume(co)\n\
         local s = status(co)\n\
         local c1, c2 = close(co)\n\
         local c3, c4 = close(co)\n\
         return ok, e, s, c1, c2, c3, c4, status(co)",
    ]
    .concat();
    returns(
        &source,
        &[
            "false",
            "test.lua:9: boom",
            "dead",
            "false",
            "test.lua:9: boom",
            "true",
            "nil",
            "dead",
        ],
    );
    assert_eq!(logged(), ["x test.lua:9: boom"]);
    returns(
        "return resume(create(function() error(nil) end))",
        &["false", "<no error object>"],
    );
}

#[test]
fn closing_a_suspended_coroutine_closes_its_variables_the_last_first() {
    let source = [
        MAKE_CLOSABLE,
        "local co = create(function()\n\
         local a <close> = mk(\"a\")\n\
         local b <close> = mk(\"b\", \"bad\")\n\
         local c <close> = mk(\"c\")\n\
         pcall(yield)\n\
         end)\n\
         resume(co)\n\
         local r1, r2 = close(co)\n\
         local fresh = create(function() end)\n\
         local clean = create(function() local d <close> = mk(\"d\") yield() end)\n\
         resume(clean)\n\
         return r1, r2, status(co), close(fresh), close(clean), resume(co)",
    ]
    .concat();
    returns(
        &source,
        &[
            "false",
            "bad",
            "dead",
            "true",
            "true",
            "false",
            "cannot resume dead coroutine",
        ],
    );
    assert_eq!(logged(), ["c nil", "b nil", "a bad", "d nil"]);
}

#[test]
fn a_close_that_yields_in_a_close_metamethod_ends_with_the_error() {
    returns(
        "local co = create(function()\n\
         local x <close> = setmetatable({}, {__close = function() yield() end})\n\
         yield()\n\
         end)\n\
         resume(co)\n\
         return close(co)",
        &["false", "attempt to yield across a C-call boundary"],
    );
}

#[test]
fn a_coroutine_closes_itself() {
    let source = [
        MAKE_CLOSABLE,
        "local co\n\
         co = create(function()\n\
         local x <close> = mk(\"x\")\n\
         close(co)\n\
         log(\"unreachable\")\n\
         end)\n\
         local r = {resume(co)}\n\
         local co2\n\
         co2 = create(function()\n\
         local y <close> = mk(\"y\", \"oops\")\n\
         close(co2)\n\
         end)\n\
         local a, b = resume(co2)\n\
         local c, d = close(co2)\n\
         return #r, r[0], status(co), a, b, c, d, close(co2)",
    ]
    .concat();
    returns(
        &source,
        &[
            "1", "true", "dead", "false", "oops", "false", "oops", "true",
        ],
    );
    assert_eq!(logged(), ["x nil", "y nil"]);
}

#[test]
fn closing_a_normal_coroutine_or_itself_inside_a_plain_call_is_an_error() {
    returns(
        "local outer\n\
         outer = create(function()\n\
         local inner = create(function() close(outer) end)\n\
         return resume(inner)\n\
         end)\n\
         return resume(outer)",
        &["true", "false", "cannot close a normal coroutine"],
    );
    returns(
        "local co\n\
         co = create(function() call(function() close(co) end) end)\n\
         return resume(co)",
        &["false", "attempt to yield across a C-call boundary"],
    );
}

#[test]
fn resume_refuses_a_running_or_a_normal_coroutine() {
    returns(
        "local co\n\
         co = create(function() return resume(co) end)\n\
         local a, b, c = resume(co)\n\
         local outer\n\
         outer = create(function()\n\
         local inner = create(function() return resume(outer) end)\n\
         return resume(inner)\n\
         end)\n\
         return a, b, c, resume(outer)",
        &[
            "true",
            "false",
            "cannot resume non-suspended coroutine",
            "true",
            "true",
            "false",
            "cannot resume non-suspended coroutine",
        ],
    );
}

#[test]
fn resumes_nested_200_deep_reach_the_c_stack_limit() {
    returns(
        "local function depth(n)\n\
         local ok, a, b = resume(create(depth), n + 1)\n\
         if ok then return a, b end\n\
         return n, a\n\
         end\n\
         return depth(0)",
        &["200", "C stack overflow"],
    );
}

#[test]
fn upvalues_reach_the_locals_of_every_thread() {
    returns(
        "local x = 1\n\
         local get, set\n\
         local co = create(function()\n\
         nonlocal get, set, x\n\
         local y = 10\n\
         get = function() return y end\n\
         set = function(v) nonlocal y y = v end\n\
         x = x + 1\n\
         yield()\n\
         return y\n\
         end)\n\
         resume(co)\n\
         local a = get()\n\
         set(20)\n\
         local other = create(function() set(get() + 1) return get(), x end)\n\
         local _, b, seen = resume(other)\n\
         local _, c = resume(co)\n\
         return x, a, b, seen, c, get()",
        &["2", "10", "21", "2", "21", "21"],
    );
}

#[test]
fn a_coroutine_that_an_error_ended_keeps_its_open_locals() {
    returns(
        "local get\n\
         local co = create(function()\n\
         nonlocal get\n\
         local z = \"kept\"\n\
         get = function() return z end\n\
         error(\"x\")\n\
         end)\n\
         resume(co)\n\
         return get()",
        &["kept"],
    );
}

#[test]
fn a_cell_open_on_a_coroutine_keeps_the_coroutine_alive() {
    returns(
        "local get\n\
         local function make()\n\
         local co = create(function()\n\
         nonlocal get\n\
         local y = \"alive\"\n\
         get = function() return y end\n\
         yield()\n\
         end)\n\
         resume(co)\n\
         end\n\
         make()\n\
         collect()\n\
         return get()",
        &["alive"],
    );
}

#[test]
fn a_coroutine_whose_function_refers_to_it_is_freed_by_a_collection() {
    let source = "local co\n\
                  co = create(function() yield(co) end)\n\
                  resume(co)";
    let mut vm = state();
    vm.heap_mut().record_collections();
    assert_eq!(run_in(&mut vm, source), Ok(Vec::new()));
    vm.collect().expect("a collection");
    let settled = vm.heap().bytes();
    assert_eq!(run_in(&mut vm, source), Ok(Vec::new()));
    // Counting alone leaves the loop of the coroutine, its function, and the cell.
    assert!(vm.heap().bytes() > settled);
    vm.collect().expect("a collection");
    assert_eq!(vm.heap().bytes(), settled);
    let freed = &vm.heap().collections().last().expect("a collection").freed;
    assert!(
        freed
            .iter()
            .any(|object| matches!(object, Collectable::Thread(_)))
    );
    assert!(
        freed
            .iter()
            .any(|object| matches!(object, Collectable::Cell(_)))
    );
}

#[test]
fn a_weak_table_holds_threads_weakly() {
    returns(
        "local weak = setmetatable({}, {__mode = \"k\"})\n\
         local strong = {}\n\
         local function add(t) t[create(function() end)] = true end\n\
         add(weak)\n\
         add(strong)\n\
         return entries(weak), entries(strong)",
        &["0", "1"],
    );
}

#[test]
fn a_thread_is_true_a_key_by_identity_and_not_indexable() {
    returns(
        "local co = create(function() end)\n\
         local t = {}\n\
         t[co] = \"found\"\n\
         local ok, e = pcall(function() local c = co return c.x end)\n\
         return t[co], t[create(function() end)], co and \"true\", ok, e",
        &[
            "found",
            "nil",
            "true",
            "false",
            "test.lua:4: attempt to index a thread value (local 'c')",
        ],
    );
}

#[test]
fn an_internal_error_in_a_coroutine_reaches_the_host_and_leaves_it_dead() {
    let mut vm = state();
    let values = values_in(
        &mut vm,
        "local outer = create(function()\n\
         local inner = create(function() breaks() end)\n\
         resume(inner)\n\
         end)\n\
         return outer",
    )
    .expect("the chunk runs");
    let [outer] = values[..] else {
        panic!("one result: {values:?}");
    };
    let resume = global(&mut vm, "resume");
    assert_eq!(vm.call(resume, &[outer]), Err(Error::InvalidCode));
    let thread = thread_of(outer).expect("a thread");
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Dead));
    // The main thread runs as before.
    assert_eq!(run_in(&mut vm, "return 1 + 1"), Ok(vec!["2".to_owned()]));
    for value in [outer, resume] {
        vm.heap_mut().release(value).expect("a release");
    }
    assert_eq!(vm.thread_status(thread), Err(Error::StaleHandle(thread)));
}

#[test]
fn a_coroutine_resumed_inside_a_finalizer_yields_back_to_it() {
    returns(
        "local co = create(function() yield(\"from gc\") end)\n\
         local t = setmetatable({}, {__gc = function() log(resume(co)) end})\n\
         t = nil\n\
         return status(co)",
        &["suspended"],
    );
    assert_eq!(logged(), ["true from gc"]);
}

#[test]
fn the_host_resumes_and_closes_coroutines_with_native_functions() {
    let mut vm = state();
    let values = values_in(
        &mut vm,
        "return create(function(x) local y = yield(x + 1) return y end)",
    )
    .expect("the chunk runs");
    let [co] = values[..] else {
        panic!("one result: {values:?}");
    };
    let (resume, close) = (global(&mut vm, "resume"), global(&mut vm, "close"));
    assert_eq!(
        vm.call(resume, &[co, Value::Integer(1)]),
        Ok(vec![Value::Boolean(true), Value::Integer(2)])
    );
    assert_eq!(vm.call(close, &[co]), Ok(vec![Value::Boolean(true)]));
    let dead = vm.call(resume, &[co]).expect("a refused resume");
    assert_eq!(
        described(&mut vm, dead),
        ["false", "cannot resume dead coroutine"]
    );
    for value in [co, resume, close] {
        vm.heap_mut().release(value).expect("a release");
    }
    returns(
        "local co = create(function(x) return yield(x) end)\n\
         return pcall(resume, co, 5)",
        &["true", "true", "5"],
    );
}

#[test]
fn a_native_function_runs_as_a_coroutine() {
    returns(
        "local co = create(yield)\n\
         local a, b, c = resume(co, 1, 2)\n\
         local d, e = resume(co, 3)\n\
         return a, b, c, d, e, status(co), resume(create(42))",
        &[
            "true",
            "1",
            "2",
            "true",
            "3",
            "dead",
            "false",
            "attempt to call a number value",
        ],
    );
}

#[test]
fn a_resume_refuses_more_values_than_a_stack_holds() {
    returns(
        "local co = create(function() yield_none(spread(600000)) end)\n\
         resume(co)\n\
         local ok, err = resume_n(co, 400000)\n\
         local big = create(spread)\n\
         local ok2, err2 = resume(big, 999998)\n\
         return ok, err, status(co), ok2, err2, status(big)",
        &[
            "false",
            "too many arguments to resume",
            "suspended",
            "false",
            "too many results to resume",
            "dead",
        ],
    );
}

#[test]
fn a_comparison_waiting_in_a_closed_coroutine_is_dropped() {
    // The second coroutine waits in its comparison until counting frees it, which releases the
    // comparison's lists.
    let source = "local mt = {__eq = function() return yield(\"eq\") end}\n\
                  local a, b = setmetatable({}, mt), setmetatable({}, mt)\n\
                  local co = create(function() return [a] == [b] end)\n\
                  local _, waiting = resume(co)\n\
                  resume(create(function() return [b] == [a] end))\n\
                  return waiting, close(co)";
    let mut vm = state();
    assert_eq!(
        run_in(&mut vm, source),
        Ok(vec!["eq".to_owned(), "true".to_owned()])
    );
    vm.collect().expect("a collection");
    let settled = vm.heap().bytes();
    assert_eq!(
        run_in(&mut vm, source),
        Ok(vec!["eq".to_owned(), "true".to_owned()])
    );
    vm.collect().expect("a collection");
    assert_eq!(vm.heap().bytes(), settled);
}

#[test]
fn coroutines_leave_no_counted_reference_behind() {
    let source = [
        MAKE_CLOSABLE,
        "local co = create(function(a)\n\
         local x <close> = mk(\"x\")\n\
         local ok = pcall(function() yield(a) error(\"e\") end)\n\
         yield(ok)\n\
         return \"done\"\n\
         end)\n\
         resume(co, {})\n\
         resume(co)\n\
         local failed = create(function() local y <close> = mk(\"y\") error({}) end)\n\
         resume(failed)\n\
         close(failed)\n\
         local suspended = create(function() local z <close> = mk(\"z\") yield([1, 2]) end)\n\
         resume(suspended)\n\
         return close(co)",
    ]
    .concat();
    let mut vm = state();
    assert_eq!(run_in(&mut vm, &source), Ok(vec!["true".to_owned()]));
    vm.collect().expect("a collection");
    let settled = vm.heap().bytes();
    assert_eq!(run_in(&mut vm, &source), Ok(vec!["true".to_owned()]));
    vm.collect().expect("a collection");
    assert_eq!(vm.heap().bytes(), settled);
    assert_eq!(logged(), ["y table", "x nil", "y table", "x nil"]);
}

#[test]
fn a_plain_call_returns_results_and_counts_as_a_nested_call() {
    returns(
        "local function f(a, b) return b, a end\n\
         local x, y = call(f, 1, 2)\n\
         local co = create(function() end)\n\
         return x, y, call(status, co)",
        &["2", "1", "suspended"],
    );
    // Each plain call runs a loop of the interpreter in Rust: on the x86-64 Linux development
    // machine a level takes 13,600 bytes of stack in a debug build and 2,704 in a release build, so
    // the 200 levels run on a thread with room for a debug build's 2.7 MB.
    let nested = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            run("local function deep(n) return call(deep, n + 1) end\n\
                 return pcall(deep, 0)")
        })
        .expect("the thread starts")
        .join()
        .expect("the thread doesn't panic");
    assert_eq!(
        nested,
        Ok(vec!["false".to_owned(), "C stack overflow".to_owned()])
    );
}

#[test]
fn positions_inside_a_plain_call_reach_the_lua_function_below_it() {
    returns(
        "local function f() return position(1), position(2), position(3) end\n\
         local function g() return call(f) end\n\
         return g()",
        &["test.lua:1", "nil", "test.lua:2"],
    );
    let mut vm = state();
    let values = values_in(
        &mut vm,
        "return function() return position(1), position(2), position(3) end",
    )
    .expect("the chunk runs");
    let [function] = values[..] else {
        panic!("one result: {values:?}");
    };
    let call = global(&mut vm, "call");
    // Called by the host, the native function has no Lua function below it.
    let results = vm.call(call, &[function]).expect("the call runs");
    assert_eq!(described(&mut vm, results), ["test.lua:1", "nil", "nil"]);
    for value in [function, call] {
        vm.heap_mut().release(value).expect("a release");
    }
}

#[test]
fn the_protected_call_that_catches_a_failed_plain_call_closes_its_variables() {
    let source = [
        MAKE_CLOSABLE,
        "local ok, e = pcall(call, function()\n\
         local x <close> = mk(\"x\")\n\
         error(\"e\")\n\
         end)\n\
         local ok2, e2 = pcall(function()\n\
         call(function() local y <close> = mk(\"y\") error(\"f\") end)\n\
         end)\n\
         return ok, e, ok2, e2",
    ]
    .concat();
    returns(
        &source,
        &["false", "test.lua:9: e", "false", "test.lua:12: f"],
    );
    assert_eq!(logged(), ["x test.lua:9: e", "y test.lua:12: f"]);
}

#[test]
fn a_native_function_that_drops_a_plain_call_s_error_goes_on() {
    let source = [
        MAKE_CLOSABLE,
        "local ok, where = try(function() local x <close> = mk(\"x\") error(\"e\") end)\n\
         try_quietly(function() local y <close> = mk(\"y\") error(\"f\") end)\n\
         local ok2, value = try_then_pcall(function() error(\"g\") end, function() return \"h\" end)\n\
         return ok, where, ok2, value",
    ]
    .concat();
    let mut vm = state();
    let expected = ["false", "test.lua:7", "true", "h"].map(str::to_owned);
    assert_eq!(run_in(&mut vm, &source), Ok(expected.to_vec()));
    vm.collect().expect("a collection");
    let settled = vm.heap().bytes();
    assert_eq!(run_in(&mut vm, &source), Ok(expected.to_vec()));
    vm.collect().expect("a collection");
    assert_eq!(vm.heap().bytes(), settled);
    // The error was dropped, so no protected call closed the variables.
    assert_eq!(logged(), Vec::<String>::new());
}

/// Returns the least limit above `low` and up to `high` at which `passes` holds, by bisection,
/// after checking that it fails at `low` and holds at `high`.
fn least(mut low: u64, mut high: u64, passes: impl Fn(u64) -> bool) -> u64 {
    assert!(!passes(low), "the search starts where the coroutine fails");
    assert!(passes(high), "the search ends where the coroutine runs");
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if passes(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// Makes a coroutine of `body` in a new state, then calls `resume` from the host under `limits`,
/// so that the only Lua code the call runs is the coroutine's, and returns what `resume` returned,
/// described, or the error that stopped it.
fn resumed(body: &str, limits: lunaferra_vm::Limits) -> Result<Vec<String>, Error> {
    let mut vm = state();
    let thread =
        values_in(&mut vm, &format!("return create(function() {body} end)")).expect("a coroutine");
    let resume = global(&mut vm, "resume");
    vm.heap_mut().set_limits(limits);
    let results = vm.call(resume, &thread);
    vm.heap_mut().set_limits(lunaferra_vm::Limits::default());
    for value in thread.into_iter().chain([resume]) {
        vm.heap_mut().release(value).expect("a release");
    }
    results.map(|values| described(&mut vm, values))
}

#[test]
fn each_limit_stops_a_coroutine_one_unit_past_it_and_passes_its_resume() {
    let body = "local t = {} for i = 0, 64 do t[i] = {i} end return true";
    let ran = Ok(vec!["true".to_owned(), "true".to_owned()]);
    let instructions = |limit| lunaferra_vm::Limits::default().instructions(limit);
    let limit = least(0, 1 << 20, |limit| {
        resumed(body, instructions(limit)) == ran
    });
    assert_eq!(
        resumed(body, instructions(limit - 1)),
        Err(Error::InstructionLimit { limit: limit - 1 })
    );
    let memory = |limit| lunaferra_vm::Limits::default().memory(limit);
    let limit = least(0, 1 << 32, |limit| resumed(body, memory(limit)) == ran);
    assert_eq!(
        resumed(body, memory(limit - 1)),
        Err(Error::MemoryLimit { limit: limit - 1 })
    );
}

#[test]
fn a_limit_reached_inside_a_coroutine_passes_every_resume_and_protected_call_around_it() {
    for (source, limits, stop) in [
        (
            "local co = create(function() while true do end end) log('caught', resume(co))",
            lunaferra_vm::Limits::default().instructions(10_000),
            Error::InstructionLimit { limit: 10_000 },
        ),
        (
            "local inner = create(function() pcall(function() while true do end end) end)\n\
             local outer = create(function() log('caught', pcall(resume, inner)) end)\n\
             log('caught', resume(outer))",
            lunaferra_vm::Limits::default().instructions(10_000),
            Error::InstructionLimit { limit: 10_000 },
        ),
        (
            "local co = create(function() local t, i = {}, 0 while true do t[i] = {} i = i + 1 end end)\n\
             log('caught', pcall(resume, co))",
            lunaferra_vm::Limits::default().memory(256 * 1024),
            Error::MemoryLimit { limit: 256 * 1024 },
        ),
    ] {
        let mut vm = state();
        let chunk = load(&mut vm, source);
        vm.heap_mut().set_limits(limits);
        assert_eq!(vm.call(chunk, &[]), Err(stop), "{source}");
        vm.heap_mut().release(chunk).expect("a release");
        assert_eq!(logged(), Vec::<String>::new(), "{source}");
    }
}

#[test]
fn a_coroutine_a_limit_stopped_is_dead() {
    let mut vm = state();
    let values = values_in(&mut vm, "return create(function() while true do end end)")
        .expect("the chunk runs");
    let [co] = values[..] else {
        panic!("one result: {values:?}");
    };
    let (resume, status) = (global(&mut vm, "resume"), global(&mut vm, "status"));
    vm.heap_mut()
        .set_limits(lunaferra_vm::Limits::default().instructions(1000));
    assert_eq!(
        vm.call(resume, &[co]),
        Err(Error::InstructionLimit { limit: 1000 })
    );
    vm.heap_mut().set_limits(lunaferra_vm::Limits::default());
    let dead = vm.call(status, &[co]).expect("a status");
    assert_eq!(described(&mut vm, dead), ["dead"]);
    let refused = vm.call(resume, &[co]).expect("a refused resume");
    assert_eq!(
        described(&mut vm, refused),
        ["false", "cannot resume dead coroutine"]
    );
    for value in [co, resume, status] {
        vm.heap_mut().release(value).expect("a release");
    }
}

#[test]
fn every_thread_a_growing_script_makes_stops_at_the_memory_limit() {
    let source = "local all, i = {}, 0 while true do all[i] = create(function() end) i = i + 1 end";
    for extra in 0..1024 {
        let mut vm = state();
        let chunk = load(&mut vm, source);
        vm.collect().expect("a collection");
        let limit = vm.heap().bytes() + extra;
        vm.heap_mut()
            .set_limits(lunaferra_vm::Limits::default().memory(limit));
        assert_eq!(
            vm.call(chunk, &[]),
            Err(Error::MemoryLimit { limit }),
            "{extra} bytes more"
        );
        vm.heap_mut().release(chunk).expect("a release");
    }
}

#[test]
fn the_main_thread_is_one_thread_value_running_or_normal() {
    returns(
        "local m = main()\n\
         local co = create(function() log(status(m), m == main(), running() == nil) end)\n\
         log(status(m), running())\n\
         resume(co)\n\
         return m == main(), status(m)",
        &["true", "running"],
    );
    assert_eq!(logged(), ["running nil", "normal true false"]);
}

#[test]
fn the_main_thread_takes_one_thread_s_charge_once() {
    let mut vm = state();
    let before = vm.heap().bytes();
    let main = vm.main_thread().expect("the main thread");
    let after = vm.heap().bytes();
    assert_eq!(after - before, 392);
    // The state holds the object, so the value needs no release.
    let again = vm.main_thread().expect("the main thread");
    assert_eq!((again, vm.heap().bytes()), (main, after));
    assert_eq!(
        vm.thread_status(thread_of(main).expect("a thread")),
        Ok(ThreadStatus::Running)
    );
}

#[test]
fn the_main_thread_stops_at_the_memory_limit() {
    let mut vm = state();
    vm.collect().expect("a collection");
    let limit = vm.heap().bytes() + 391;
    vm.heap_mut()
        .set_limits(lunaferra_vm::Limits::default().memory(limit));
    assert_eq!(vm.main_thread(), Err(Error::MemoryLimit { limit }));
    vm.heap_mut()
        .set_limits(lunaferra_vm::Limits::default().memory(limit + 1));
    assert!(matches!(vm.main_thread(), Ok(Value::Thread(_))));
}

#[test]
fn a_resume_refuses_the_main_thread_and_a_close_raises_close_main_or_close_normal() {
    returns(
        "return resume(main())",
        &["false", "cannot resume non-suspended coroutine"],
    );
    assert_eq!(run("close(main())"), Err(bare(Error::CloseMain)));
    returns(
        "return pcall(close, main())",
        &["false", "cannot close main thread"],
    );
    returns(
        "local co = create(function() close(main()) end) return resume(co)",
        &["false", "cannot close a normal coroutine"],
    );
}

#[test]
fn is_yieldable_names_each_thread_as_lua_isyieldable_does() {
    returns(
        "local m = main()\n\
         local fresh, done = create(function() end), create(function() end)\n\
         resume(done)\n\
         local waiting = create(function() yield() end)\n\
         resume(waiting)\n\
         local outer\n\
         outer = create(function()\n\
         local inner = create(function() return yieldable(outer) end)\n\
         local _, normal = resume(inner)\n\
         local plain = call(function() return yieldable(running()) end)\n\
         return normal, yieldable(running()), plain\n\
         end)\n\
         local _, normal, now, plain = resume(outer)\n\
         local sorting = create(function()\n\
         local me = running()\n\
         local inner = create(function() return yieldable(me) end)\n\
         local seen = {}\n\
         sort({2, 1}, function(a, b) local _, v = resume(inner) seen.v = v return a < b end)\n\
         return seen.v\n\
         end)\n\
         local _, sorted = resume(sorting)\n\
         return yieldable(m), yieldable(fresh), yieldable(done), yieldable(waiting), normal, now, \
         plain, sorted",
        &[
            "false", "true", "true", "true", "true", "true", "false", "false",
        ],
    );
}

#[test]
fn a_wrapped_resume_returns_the_values_alone_and_raises_what_resume_returns() {
    returns(
        "local co = create(function(a) local b = yield(a + 1) return b, 'end' end)\n\
         local first = wrapped(co, 1)\n\
         return first, wrapped(co, 10)",
        &["2", "10", "end"],
    );
    returns(
        "local co = create(function() end) wrapped(co) return pcall(function() wrapped(co) end)",
        &["false", "test.lua:1: cannot resume dead coroutine"],
    );
}

#[test]
fn a_wrapped_resume_closes_a_coroutine_an_error_ended_and_raises_the_close_s_error() {
    let source = format!(
        "{MAKE_CLOSABLE}local co = create(function()\n\
         local a <close> = mk('a', 'replaced')\n\
         local b <close> = mk('b')\n\
         error('first')\n\
         end)\n\
         local ok, e = pcall(function() return wrapped(co) end)\n\
         return ok, e, status(co)"
    );
    returns(&source, &["false", "test.lua:12: replaced", "dead"]);
    assert_eq!(logged(), ["b test.lua:10: first", "a test.lua:10: first"]);
}

#[test]
fn a_wrapped_resume_from_the_host_or_a_native_function_adds_no_position() {
    let mut vm = state();
    let values = values_in(
        &mut vm,
        "return create(function() error('oops') end), create(log)",
    )
    .expect("the chunk runs");
    let [failing, done] = values[..] else {
        panic!("two results: {values:?}");
    };
    let (wrapped, pcall) = (global(&mut vm, "wrapped"), global(&mut vm, "pcall"));
    let raised = vm.call(wrapped, &[failing]).map_err(|error| {
        let text = vm.heap().error_text(&error);
        if let Error::Value(value) = error {
            vm.heap_mut().release(value).expect("a release");
        }
        text
    });
    assert_eq!(raised, Err(b"test.lua:1: oops".to_vec()));
    let caught = vm.call(pcall, &[wrapped, done]).expect("a protected call");
    let caught = described(&mut vm, caught);
    assert_eq!(caught, ["true"]);
    let refused = vm.call(pcall, &[wrapped, done]).expect("a protected call");
    let refused = described(&mut vm, refused);
    assert_eq!(refused, ["false", "cannot resume dead coroutine"]);
    for value in [failing, done, wrapped, pcall] {
        vm.heap_mut().release(value).expect("a release");
    }
}

/// Returns a new coroutine in `vm` whose body is the chunk `source`, and its handle.
fn coroutine_of(vm: &mut Vm, source: &str) -> (Value, Handle) {
    let function = load(vm, source);
    let coroutine = vm.heap_mut().create_thread(function).expect("a thread");
    vm.heap_mut().release(function).expect("a release");
    let thread = thread_of(coroutine).expect("a thread");
    (coroutine, thread)
}

/// Resumes the coroutine `thread` from the host with `arguments`, describes what the resume ended
/// with, and releases its values.
fn host_resume(vm: &mut Vm, thread: Handle, arguments: &[Value], on_limit: OnLimit) -> String {
    match vm.resume_coroutine(thread, arguments, on_limit) {
        Ok(Resumed::Yielded(values)) => format!("yielded {}", described(vm, values).join(" ")),
        Ok(Resumed::Returned(values)) => format!("returned {}", described(vm, values).join(" ")),
        Ok(Resumed::Failed(Error::Value(value))) => {
            let text = describe(vm.heap(), value);
            vm.heap_mut().release(value).expect("a release");
            format!("failed with {text}")
        }
        Ok(Resumed::Failed(error)) => format!("failed: {error}"),
        Ok(Resumed::Paused) => "paused".to_owned(),
        Err(error) => format!("refused: {error}"),
    }
}

/// Closes the coroutine `thread` from the host, and describes the error value its close returns,
/// which it releases.
fn host_close(vm: &mut Vm, thread: Handle) -> Result<(), String> {
    vm.close_coroutine(thread).map_err(|error| match error {
        Error::Value(value) => {
            let text = describe(vm.heap(), value);
            vm.heap_mut().release(value).expect("a release");
            text
        }
        other => format!("refused: {other}"),
    })
}

#[test]
fn the_host_resumes_a_coroutine_until_it_yields_returns_or_fails() {
    let mut vm = state();
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        "local a, b = ... local c = yield(a + b, 'first') log('got', c) return c * 2",
    );
    let resume =
        |vm: &mut Vm, arguments: &[Value]| host_resume(vm, thread, arguments, OnLimit::Stop);
    assert_eq!(
        resume(&mut vm, &[Value::Integer(1), Value::Integer(2)]),
        "yielded 3 first"
    );
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Suspended));
    assert_eq!(resume(&mut vm, &[Value::Integer(21)]), "returned 42");
    assert_eq!(logged(), ["got 21"]);
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Dead));
    assert_eq!(
        resume(&mut vm, &[]),
        "refused: cannot resume dead coroutine"
    );
    vm.heap_mut().release(coroutine).expect("a release");
    // An error value and a runtime error end the coroutine, which keeps a copy for its close.
    let (coroutine, thread) = coroutine_of(&mut vm, "error('boom', 0)");
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Stop),
        "failed with boom"
    );
    assert_eq!(host_close(&mut vm, thread), Err("boom".to_owned()));
    vm.heap_mut().release(coroutine).expect("a release");
    let (coroutine, thread) = coroutine_of(&mut vm, "local t = nil\nreturn t.x");
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Stop),
        "failed: test.lua:2: attempt to index a nil value (local 't')"
    );
    vm.heap_mut().release(coroutine).expect("a release");
    // `error(nil)` reaches the host as `nil`, and the copy the coroutine keeps for its close is
    // `<no error object>`.
    let (coroutine, thread) = coroutine_of(&mut vm, "error(nil)");
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Stop),
        "failed with nil"
    );
    assert_eq!(
        host_close(&mut vm, thread),
        Err("<no error object>".to_owned())
    );
    vm.heap_mut().release(coroutine).expect("a release");
}

#[test]
fn the_host_s_resume_refuses_what_coroutine_resume_refuses() {
    let mut vm = state();
    let main = global(&mut vm, "main");
    let main_thread = vm.call(main, &[]).expect("the main thread");
    vm.heap_mut().release(main).expect("a release");
    let main_handle = thread_of(main_thread[0]).expect("a thread");
    assert_eq!(
        host_resume(&mut vm, main_handle, &[], OnLimit::Stop),
        "refused: cannot resume non-suspended coroutine"
    );
    assert_eq!(vm.close_coroutine(main_handle), Err(Error::CloseMain));
    let (coroutine, thread) = coroutine_of(&mut vm, "return ...");
    // A fresh coroutine's stack holds its function, so a million values are one too many.
    let many = vec![Value::Nil; 1_000_000];
    assert_eq!(
        host_resume(&mut vm, thread, &many, OnLimit::Stop),
        "refused: too many arguments to resume"
    );
    // An argument that names no live object is refused, and leaves the coroutine to run.
    let table = vm.heap_mut().create_table(0, 0).expect("a table");
    vm.heap_mut().release(table).expect("a release");
    let Value::Table(stale) = table else {
        panic!("expected a table, got {table:?}")
    };
    assert_eq!(
        vm.resume_coroutine(thread, &[table], OnLimit::Stop),
        Err(Error::StaleHandle(stale))
    );
    assert_eq!(
        host_resume(&mut vm, thread, &[Value::Integer(1)], OnLimit::Stop),
        "returned 1"
    );
    vm.heap_mut().release(coroutine).expect("a release");
    // An internal error passes to the host, and leaves the coroutine dead.
    let (coroutine, thread) = coroutine_of(&mut vm, "breaks()");
    assert_eq!(
        vm.resume_coroutine(thread, &[], OnLimit::Stop),
        Err(Error::InvalidCode)
    );
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Dead));
    vm.heap_mut().release(coroutine).expect("a release");
    // A handle that names no thread.
    assert_eq!(vm.close_coroutine(thread), Err(Error::StaleHandle(thread)));
    vm.heap_mut().release(main_thread[0]).expect("a release");
}

#[test]
fn a_coroutine_the_host_resumes_with_pause_pauses_and_goes_on_from_where_it_stopped() {
    let mut vm = state();
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        "global paused = running() local n = 0 for i = 0, 100 do n = n + 1 end return n",
    );
    vm.heap_mut()
        .set_limits(lunaferra_vm::Limits::default().instructions(40));
    assert_eq!(host_resume(&mut vm, thread, &[], OnLimit::Pause), "paused");
    // Scripts see the paused coroutine as normal, and can't resume or close it.
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Normal));
    assert_eq!(
        run_in(
            &mut vm,
            "return status(paused), yieldable(paused), resume(paused)"
        ),
        Ok(vec![
            "normal".to_owned(),
            "true".to_owned(),
            "false".to_owned(),
            "cannot resume non-suspended coroutine".to_owned()
        ])
    );
    assert_eq!(
        run_in(&mut vm, "close(paused)"),
        Err(bare(Error::CloseNormal))
    );
    // The values a resume passes to a paused coroutine are dropped.
    let mut pauses = 1;
    let ended = loop {
        match host_resume(&mut vm, thread, &[Value::Integer(7)], OnLimit::Pause) {
            paused if paused == "paused" => pauses += 1,
            other => break other,
        }
    };
    assert_eq!(ended, "returned 100");
    // The loop's 100 iterations run in six calls of at most 40 instructions each.
    assert_eq!(pauses, 5);
    vm.heap_mut().release(coroutine).expect("a release");
}

#[test]
fn a_pause_holds_the_coroutines_a_task_resumed_and_a_close_leaves_them_dead() {
    let mut vm = state();
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        &format!(
            "{MAKE_CLOSABLE}local outer <close> = mk('outer')\n\
             global inner = create(function()\n\
             local x <close> = mk('inner')\n\
             while true do end\n\
             end)\n\
             resume(inner)"
        ),
    );
    vm.heap_mut()
        .set_limits(lunaferra_vm::Limits::default().instructions(60));
    while host_resume(&mut vm, thread, &[], OnLimit::Pause) == "paused" {
        if run_in(&mut vm, "return inner != nil and status(inner) == 'normal'")
            == Ok(vec!["true".to_owned()])
        {
            break;
        }
    }
    assert_eq!(vm.close_coroutine(thread), Ok(()));
    assert_eq!(logged(), ["outer nil"]);
    assert_eq!(
        run_in(&mut vm, "return status(inner)"),
        Ok(vec!["dead".to_owned()])
    );
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Pause),
        "refused: cannot resume dead coroutine"
    );
    vm.heap_mut().release(coroutine).expect("a release");
}

#[test]
fn the_host_closes_a_coroutine_as_coroutine_close_does() {
    let mut vm = state();
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        &format!(
            "{MAKE_CLOSABLE}local a <close> = mk('a') local b <close> = mk('b', 'bad') yield()"
        ),
    );
    assert_eq!(host_resume(&mut vm, thread, &[], OnLimit::Stop), "yielded ");
    assert_eq!(host_close(&mut vm, thread), Err("bad".to_owned()));
    assert_eq!(logged(), ["b nil", "a bad"]);
    assert_eq!(vm.thread_status(thread), Ok(ThreadStatus::Dead));
    vm.heap_mut().release(coroutine).expect("a release");
    // A fresh coroutine closes with nothing to close.
    let (coroutine, thread) = coroutine_of(&mut vm, "log('never')");
    assert_eq!(vm.close_coroutine(thread), Ok(()));
    assert_eq!(logged(), Vec::<String>::new());
    vm.heap_mut().release(coroutine).expect("a release");
}

#[test]
fn a_coroutine_the_host_resumed_that_closes_itself_ends_its_resume() {
    let mut vm = state();
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        &format!("{MAKE_CLOSABLE}local a <close> = mk('a') close(running()) log('never')"),
    );
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Stop),
        "returned "
    );
    assert_eq!(logged(), ["a nil"]);
    vm.heap_mut().release(coroutine).expect("a release");
    let (coroutine, thread) = coroutine_of(
        &mut vm,
        &format!("{MAKE_CLOSABLE}local a <close> = mk('a', 'bad') close(running())"),
    );
    assert_eq!(
        host_resume(&mut vm, thread, &[], OnLimit::Stop),
        "failed with bad"
    );
    assert_eq!(logged(), ["a nil"]);
    vm.heap_mut().release(coroutine).expect("a release");
}
