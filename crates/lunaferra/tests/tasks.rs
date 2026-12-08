//! Tests of scripts that wait on the host through the public API (ADR-0037): Rust functions that
//! return `Yield`, the tasks that `Lua::spawn` makes and `Task::resume` runs, the pauses of a task
//! made with `pause_on_limit`, and the close of a dropped task's coroutine.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra::{
    Api, Error, Function, ItemKind, Limit, Limits, Lua, Options, Poll, Table, Task, Type, Types,
    Value, Variadic, Yield,
};

/// Returns a state with seed 0, and the bytes its scripts print.
fn state(limits: Limits) -> (Lua, Rc<RefCell<Vec<u8>>>) {
    let mut lua = Lua::new(Options::default().hash_seed(0).limits(limits)).expect("a state");
    let printed = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
    let wait = lua
        .create_function(|_, seconds: Value| Ok(Yield(seconds)))
        .expect("a function");
    lua.globals()
        .expect("the globals")
        .raw_set(&mut lua, "wait", wait)
        .expect("a store");
    (lua, printed)
}

/// Returns what `printed` holds, and empties it.
fn take(printed: &Rc<RefCell<Vec<u8>>>) -> String {
    String::from_utf8(printed.take()).expect("UTF-8 output")
}

/// Returns the function that `source`, a chunk named `task`, compiles to in `lua`.
fn function(lua: &mut Lua, source: &str) -> Function {
    lua.load(source)
        .name("=task")
        .into_function()
        .expect("a function")
}

/// Resumes `task` in `lua` with no values, and returns what the resume ended with, its values as
/// they are.
fn resume(task: &mut Task, lua: &mut Lua) -> Poll<Variadic<Value>> {
    task.resume(lua, ()).expect("a resume")
}

/// Returns the message of `error`, a runtime error.
fn message(error: &Error) -> String {
    match error {
        Error::Runtime(error) => String::from_utf8(error.message.clone()).expect("UTF-8"),
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

/// Returns the values `values` holds.
fn values(values: &[Value]) -> Poll<Variadic<Value>> {
    Poll::Yielded(Variadic(values.to_vec()))
}

#[test]
fn a_script_that_calls_wait_three_times_yields_three_times_and_the_host_runs_it_to_its_end() {
    let (mut lua, printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "for i = 0, 3 do print(f'tick {i}') local got = wait(i * 10) print(f'got {got}') end \
         return 'done'",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    // Nothing runs until the first resume.
    assert_eq!(take(&printed), "");
    for i in 0..3_i64 {
        let poll: Poll<i64> = task.resume(&mut lua, i * 100).expect("a resume");
        assert_eq!(poll, Poll::Yielded(i * 10));
        let expected = if i == 0 {
            "tick 0\n".to_owned()
        } else {
            format!("got {}\ntick {i}\n", (i - 1) * 100 + 100)
        };
        assert_eq!(take(&printed), expected);
    }
    let poll: Poll<String> = task.resume(&mut lua, 300).expect("a resume");
    assert_eq!(poll, Poll::Done("done".to_owned()));
    assert_eq!(take(&printed), "got 300\n");
    // A task that is done can't be resumed.
    let again = task.resume::<_, ()>(&mut lua, ()).expect_err("a refusal");
    assert_eq!(message(&again), "cannot resume dead coroutine");
}

/// The script that the pause tests run: loops that print, a generator that a coroutine runs, and a
/// protected call, so that a pause falls in each.
const SLICED: &str = "
    local function squares(n)
        return coroutine.wrap(function()
            for i = 0, n do coroutine.yield(i * i) end
        end)
    end
    local total = 0
    for i = 0, 40 do
        total = total + i
        if i % 8 == 0 then print(f'at {i}: {total}') end
    end
    for square in squares(12) do total = total + square end
    local ok, value = pcall(function()
        local s = 0
        for i = 0, 30 do s = s + i end
        return s
    end)
    print(f'squares and sum: {total} {ok} {value}')
    return total
";

#[test]
fn a_task_that_pauses_on_its_limit_goes_on_in_the_next_call_and_prints_what_one_run_prints() {
    // The run with no limit.
    let (mut lua, printed) = state(Limits::default());
    let total: i64 = lua.load(SLICED).name("=task").eval().expect("a run");
    let whole = take(&printed);
    assert_eq!(total, 1286);
    assert_eq!(
        whole,
        "at 0: 0\nat 8: 36\nat 16: 136\nat 24: 300\nat 32: 528\nsquares and sum: 1286 true 435\n"
    );
    // The same script, a slice of 25 instructions at a time.
    let (mut lua, printed) = state(Limits::default().instructions(25));
    let script = function(&mut lua, SLICED);
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    let mut slices = 1;
    let done: i64 = loop {
        match task.resume(&mut lua, ()).expect("a resume") {
            Poll::OutOfBudget => slices += 1,
            Poll::Done(total) => break total,
            other => panic!("expected a pause or the end, got {other:?}"),
        }
    };
    assert_eq!(done, 1286);
    assert_eq!(take(&printed), whole);
    // The same run pauses at the same points every time.
    assert_eq!(slices, 21);
    let (mut lua, _printed) = state(Limits::default().instructions(25));
    let script = function(&mut lua, SLICED);
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    let mut again = 1;
    while resume(&mut task, &mut lua) == Poll::OutOfBudget {
        again += 1;
    }
    assert_eq!(again, slices);
}

#[test]
fn a_task_that_runs_out_inside_string_rep_stops_with_the_limit_error() {
    let (mut lua, printed) = state(Limits::default().instructions(1000));
    let script = function(
        &mut lua,
        "print('before') local s = string.rep('ab', 100000) print('after')",
    );
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    assert_eq!(
        resume(&mut task, &mut lua),
        Poll::Failed(Error::Limit(Limit::Instructions(1000)))
    );
    assert_eq!(take(&printed), "before\n");
    let again = task.resume::<_, ()>(&mut lua, ()).expect_err("a refusal");
    assert_eq!(message(&again), "cannot resume dead coroutine");
}

#[test]
fn a_task_without_pause_on_limit_stops_at_its_limit() {
    let (mut lua, _printed) = state(Limits::default().instructions(100));
    let script = function(&mut lua, "while true do end");
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(
        resume(&mut task, &mut lua),
        Poll::Failed(Error::Limit(Limit::Instructions(100)))
    );
}

#[test]
fn the_memory_limit_stops_a_task_that_pauses_on_its_instruction_limit() {
    let (mut lua, _printed) = state(Limits::default().memory(1 << 20).instructions(10_000));
    let script = function(&mut lua, "local t = {} while true do t[#t] = {} end");
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    let failed = loop {
        match resume(&mut task, &mut lua) {
            Poll::OutOfBudget => {}
            other => break other,
        }
    };
    assert_eq!(failed, Poll::Failed(Error::Limit(Limit::Memory(1 << 20))));
}

#[test]
fn a_pause_falls_only_where_nothing_that_cant_yield_runs() {
    // A `table.sort` comparator runs in a plain call, so a budget that runs out inside it stops
    // the task.
    let (mut lua, _printed) = state(Limits::default().instructions(200));
    let script = function(
        &mut lua,
        "local t = {} for i = 0, 50 do t[i] = 50 - i end \
         table.sort(t, function(a, b) return a < b end)",
    );
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    let failed = loop {
        match resume(&mut task, &mut lua) {
            Poll::OutOfBudget => {}
            other => break other,
        }
    };
    assert_eq!(failed, Poll::Failed(Error::Limit(Limit::Instructions(200))));
}

#[test]
fn spawn_passes_its_values_before_the_first_resumes() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(&mut lua, "return select('#', ...), ...");
    let mut task = lua.spawn(&script, (1, "two")).expect("a task");
    let poll: Poll<(i64, i64, String, bool)> = task.resume(&mut lua, true).expect("a resume");
    assert_eq!(poll, Poll::Done((3, 1, "two".to_owned(), true)));
}

#[test]
fn a_rust_function_yields_any_number_of_values_and_returns_the_next_resumes() {
    let (mut lua, _printed) = state(Limits::default());
    let pair = lua
        .create_function(|_, ()| Ok(Yield((1, "two"))))
        .expect("a function");
    let none = lua
        .create_function(|_, ()| Ok(Yield(())))
        .expect("a function");
    let globals = lua.globals().expect("the globals");
    globals.raw_set(&mut lua, "pair", pair).expect("a store");
    globals.raw_set(&mut lua, "none", none).expect("a store");
    let script = function(
        &mut lua,
        "local a, b = pair() local n = select('#', none()) return a, b, n",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(
        resume(&mut task, &mut lua),
        values(&[Value::Integer(1), Value::String(b"two".to_vec())])
    );
    let poll: Poll<Variadic<Value>> = task.resume(&mut lua, ("x", "y")).expect("a resume");
    assert_eq!(poll, values(&[]));
    let poll: Poll<(String, String, i64)> = task.resume(&mut lua, (1, 2, 3)).expect("a resume");
    assert_eq!(poll, Poll::Done(("x".to_owned(), "y".to_owned(), 3)));
}

#[test]
fn a_script_yields_to_the_host_with_coroutine_yield_and_inside_pcall() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "local a = coroutine.yield('first') local ok, b = pcall(wait, a) return ok, b",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    let poll: Poll<String> = task.resume(&mut lua, ()).expect("a resume");
    assert_eq!(poll, Poll::Yielded("first".to_owned()));
    let poll: Poll<i64> = task.resume(&mut lua, 5).expect("a resume");
    assert_eq!(poll, Poll::Yielded(5));
    let poll: Poll<(bool, i64)> = task.resume(&mut lua, 7).expect("a resume");
    assert_eq!(poll, Poll::Done((true, 7)));
}

#[test]
fn a_rust_function_that_yields_outside_a_coroutine_raises_lua_s_error() {
    let (mut lua, _printed) = state(Limits::default());
    let error = lua.load("wait(1)").exec().expect_err("an error");
    assert_eq!(message(&error), "attempt to yield from outside a coroutine");
    let wait: Function = lua
        .globals()
        .expect("the globals")
        .raw_get(&mut lua, "wait")
        .expect("wait");
    let error = wait.call::<_, _, ()>(&mut lua, 1).expect_err("an error");
    assert_eq!(message(&error), "attempt to yield from outside a coroutine");
    // A protected call catches it.
    let caught: String = lua
        .load("local ok, e = pcall(wait, 1) return e")
        .eval()
        .expect("a run");
    assert_eq!(caught, "attempt to yield from outside a coroutine");
}

#[test]
fn a_rust_function_that_yields_inside_a_plain_call_fails_the_task() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "local t = {3, 1, 2} table.sort(t, function(a, b) wait(0) return a < b end)",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    match resume(&mut task, &mut lua) {
        Poll::Failed(error) => {
            assert_eq!(message(&error), "attempt to yield across a C-call boundary");
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn an_error_that_ends_a_task_keeps_its_location_and_hint() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(&mut lua, "wait(1)\npirnt('hi')");
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(resume(&mut task, &mut lua), values(&[Value::Integer(1)]));
    let Poll::Failed(Error::Runtime(error)) = resume(&mut task, &mut lua) else {
        panic!("expected a runtime error");
    };
    assert_eq!(
        error.message,
        b"task:2: attempt to call a nil value (global 'pirnt')"
    );
    let location = error.location.expect("a location");
    assert_eq!((location.line, location.start, location.end), (2, 8, 13));
    assert_eq!(error.hint.as_deref(), Some("did you mean `print`?"));
}

#[test]
fn an_error_value_that_ends_a_task_is_its_failure() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(&mut lua, "error({code = 7})");
    let mut task = lua.spawn(&script, ()).expect("a task");
    let Poll::Failed(Error::Runtime(error)) = resume(&mut task, &mut lua) else {
        panic!("expected a runtime error");
    };
    let Value::Table(table) = &error.value else {
        panic!("expected a table");
    };
    assert_eq!(table.raw_get::<_, _, i64>(&mut lua, "code"), Ok(7));
    assert_eq!(error.message, b"(error object is a table value)");
    let script = function(&mut lua, "error('plain', 0)");
    let mut task = lua.spawn(&script, ()).expect("a task");
    let Poll::Failed(error) = resume(&mut task, &mut lua) else {
        panic!("expected a failure");
    };
    assert_eq!(message(&error), "plain");
}

#[test]
fn a_resume_converts_its_values_and_returns_the_error_of_one_that_cant() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(&mut lua, "wait('text')");
    let mut task = lua.spawn(&script, ()).expect("a task");
    let error = task.resume::<_, i64>(&mut lua, ()).expect_err("an error");
    assert_eq!(
        error,
        Error::FromLua {
            from: "string",
            to: "i64"
        }
    );
}

#[test]
fn dropping_a_task_closes_its_coroutine_at_the_state_s_next_operation() {
    let (mut lua, printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "local function closing(name) \
             return setmetatable({}, {__close = function(_, e) print(name, e) end}) \
         end \
         local first <close> = closing('first') \
         local second <close> = closing('second') \
         wait(1) print('never')",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(resume(&mut task, &mut lua), values(&[Value::Integer(1)]));
    drop(task);
    assert_eq!(take(&printed), "");
    lua.collect().expect("a collection");
    assert_eq!(take(&printed), "second\tnil\nfirst\tnil\n");
}

#[test]
fn a_task_dropped_inside_a_rust_function_closes_at_the_host_s_next_operation() {
    let (mut lua, printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "local x <close> = setmetatable({}, {__close = function() print('closed') end}) wait(1)",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(resume(&mut task, &mut lua), values(&[Value::Integer(1)]));
    let kept = RefCell::new(Some(task));
    let release = lua
        .create_function(move |_, ()| {
            kept.borrow_mut().take();
            Ok(())
        })
        .expect("a function");
    lua.globals()
        .expect("the globals")
        .raw_set(&mut lua, "release", release)
        .expect("a store");
    lua.load("release() print('after')").exec().expect("a run");
    assert_eq!(take(&printed), "after\n");
    lua.load("print('next')").exec().expect("a run");
    assert_eq!(take(&printed), "closed\nnext\n");
}

#[test]
fn the_errors_of_a_dropped_task_s_close_are_dropped_and_their_values_released() {
    let (mut lua, printed) = state(Limits::default());
    // A weak table that sees each error value until it is freed.
    lua.load("global seen = setmetatable({}, {__mode = 'k'})")
        .exec()
        .expect("a run");
    // A `__close` that raises an error.
    let script = function(
        &mut lua,
        "local x <close> = setmetatable({}, {__close = function() \
             print('closing') local e = {} seen[e] = true error(e) \
         end}) \
         wait(1)",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(resume(&mut task, &mut lua), values(&[Value::Integer(1)]));
    drop(task);
    // A task that an error ended, whose close returns the error.
    let script = function(&mut lua, "local e = {} seen[e] = true error(e)");
    let mut failed = lua.spawn(&script, ()).expect("a task");
    assert!(matches!(resume(&mut failed, &mut lua), Poll::Failed(_)));
    drop(failed);
    // A task that never ran.
    drop(lua.spawn(&script, ()).expect("a task"));
    lua.collect().expect("a collection");
    assert_eq!(take(&printed), "closing\n");
    let left: i64 = lua
        .load("local n = 0 for _ in pairs(seen) do n = n + 1 end return n")
        .eval()
        .expect("a run");
    assert_eq!(left, 0);
}

#[test]
fn dropping_a_paused_task_closes_it_and_leaves_the_coroutines_it_resumed_dead() {
    let (mut lua, printed) = state(Limits::default().instructions(60));
    let script = function(
        &mut lua,
        "global seen = setmetatable({}, {__mode = 'k'}) \
         seen[coroutine.running()] = true \
         local outer <close> = setmetatable({}, {__close = function() print('outer') end}) \
         global inner = coroutine.create(function() \
             local x <close> = setmetatable({}, {__close = function() print('inner') end}) \
             while true do end \
         end) \
         seen[inner] = true \
         coroutine.resume(inner)",
    );
    let mut task = lua.spawn(&script, ()).expect("a task").pause_on_limit();
    while resume(&mut task, &mut lua) == Poll::OutOfBudget {
        if lua
            .load("return inner != nil and coroutine.status(inner) == 'normal'")
            .eval::<bool>()
            .expect("a run")
        {
            break;
        }
    }
    drop(task);
    lua.collect().expect("a collection");
    assert_eq!(take(&printed), "outer\n");
    let status: String = lua
        .load("return coroutine.status(inner)")
        .eval()
        .expect("a run");
    assert_eq!(status, "dead");
    // Once nothing refers to them, both coroutines are freed.
    drop(script);
    lua.load("global inner inner = nil").exec().expect("a run");
    lua.collect().expect("a collection");
    let left: i64 = lua
        .load("local n = 0 for _ in pairs(seen) do n = n + 1 end return n")
        .eval()
        .expect("a run");
    assert_eq!(left, 0);
}

#[test]
fn a_task_s_coroutine_that_a_script_resumes_is_a_coroutine_like_any_other() {
    let (mut lua, _printed) = state(Limits::default());
    let script = function(
        &mut lua,
        "global running = coroutine.running() wait(1) return 'end'",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(resume(&mut task, &mut lua), values(&[Value::Integer(1)]));
    let resumed: (bool, String) = lua
        .load("return coroutine.resume(running)")
        .eval()
        .expect("a run");
    assert_eq!(resumed, (true, "end".to_owned()));
    let again = task.resume::<_, ()>(&mut lua, ()).expect_err("a refusal");
    assert_eq!(message(&again), "cannot resume dead coroutine");
}

#[test]
fn a_task_s_coroutine_that_a_paused_task_resumed_cant_be_resumed_or_closed() {
    let (mut lua, printed) = state(Limits::default().instructions(60));
    let inner = function(
        &mut lua,
        "global inner = coroutine.running() wait(0) \
         local x <close> = setmetatable({}, {__close = function() print('inner') end}) \
         while true do end",
    );
    let mut inner_task = lua.spawn(&inner, ()).expect("a task");
    assert_eq!(
        resume(&mut inner_task, &mut lua),
        values(&[Value::Integer(0)])
    );
    // The outer task resumes the inner task's coroutine, which loops until the budget runs out.
    let outer = function(&mut lua, "coroutine.resume(inner)");
    let mut outer_task = lua.spawn(&outer, ()).expect("a task").pause_on_limit();
    assert_eq!(resume(&mut outer_task, &mut lua), Poll::OutOfBudget);
    let status: String = lua
        .load("return coroutine.status(inner)")
        .eval()
        .expect("a run");
    assert_eq!(status, "normal");
    let refused = inner_task
        .resume::<_, ()>(&mut lua, ())
        .expect_err("a refusal");
    assert_eq!(message(&refused), "cannot resume non-suspended coroutine");
    // Its close is refused too, and the error dropped.
    drop(inner_task);
    lua.collect().expect("a collection");
    assert_eq!(take(&printed), "");
    // The outer task goes on, still in the inner task's loop.
    assert_eq!(resume(&mut outer_task, &mut lua), Poll::OutOfBudget);
    // Dropping the outer task leaves the inner task's coroutine dead, without its close.
    drop(outer_task);
    lua.collect().expect("a collection");
    assert_eq!(take(&printed), "");
    let status: String = lua
        .load("return coroutine.status(inner)")
        .eval()
        .expect("a run");
    assert_eq!(status, "dead");
}

#[test]
fn a_task_is_checked_against_its_state() {
    let (mut lua, _printed) = state(Limits::default());
    let (mut other, _other_printed) = state(Limits::default());
    let script = function(&mut lua, "return ...");
    let foreign: Table = other.create_table().expect("a table");
    assert_eq!(other.spawn(&script, ()).map(drop), Err(Error::WrongState));
    assert_eq!(
        lua.spawn(&script, foreign.clone()).map(drop),
        Err(Error::WrongState)
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(task.resume::<_, ()>(&mut other, ()), Err(Error::WrongState));
    assert_eq!(
        task.resume::<_, ()>(&mut lua, foreign),
        Err(Error::WrongState)
    );
    // The refusals left the task to run.
    let poll: Poll<i64> = task.resume(&mut lua, 4).expect("a resume");
    assert_eq!(poll, Poll::Done(4));
}

#[test]
fn an_installed_host_function_yields_as_one_the_host_made() {
    let api = Api::new()
        .function("wait", |_, seconds: f64| Ok(Yield(seconds)))
        .doc("Pauses the script until the host resumes it.")
        .params(["seconds"]);
    let mut lua = Lua::new(Options::default()).expect("a state");
    lua.install(&api).expect("an install");
    let script = function(&mut lua, "wait(1.0) return 'later'");
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(
        task.resume(&mut lua, ()),
        Ok(Poll::Yielded(Value::Float(1.0)))
    );
    assert_eq!(
        task.resume(&mut lua, ()),
        Ok(Poll::Done(Value::String(b"later".to_vec())))
    );
    // The function's results are any values, since they are the next resume's.
    let ItemKind::Function(signature) = api.items()[0].kind() else {
        panic!("expected a function");
    };
    assert_eq!(signature.params, Types::new(vec![Type::Number], None));
    assert_eq!(signature.results, Types::new(Vec::new(), Some(Type::Any)));
}

#[test]
fn a_limit_that_stops_a_finalizer_after_a_task_returns_is_the_resume_s_error() {
    let (mut lua, _printed) = state(Limits::default().instructions(1000));
    let script = function(
        &mut lua,
        "local x = setmetatable({}, {__gc = function() while true do end end}) return 1",
    );
    let mut task = lua.spawn(&script, ()).expect("a task");
    assert_eq!(
        task.resume::<_, i64>(&mut lua, ()),
        Err(Error::Limit(Limit::Instructions(1000)))
    );
    let again = task.resume::<_, ()>(&mut lua, ()).expect_err("a refusal");
    assert_eq!(message(&again), "cannot resume dead coroutine");
}
