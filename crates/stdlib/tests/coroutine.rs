//! Tests of the `coroutine` library that its conformance script can't make: memory errors, which
//! a function of `wrap` raises without a position, as PUC-Rio Lua 5.5.1's `auxwrap` raises
//! `LUA_ERRMEM`; the functions called by the host, with no Lua function to give a position; the
//! main thread's value, which the state makes once (ADR-0065); and the work the functions count,
//! which is none of their own. Each runs Lunaferra source in a state with the base, `list`, and
//! `coroutine` libraries, through `Vm::load_text`. `[1] * 2147483649` raises a memory error, since
//! no list holds more than 2^31 elements.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_coroutine, open_list};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base, `list`, and `coroutine` libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with seed 0 and the base, `list`, and `coroutine` libraries, whose output it
    /// keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_list(&mut vm).expect("the list library opens");
        open_coroutine(&mut vm).expect("the coroutine library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Runs `source`, and returns its results, which the caller releases, or the error it raised.
    fn call(&mut self, source: &str) -> Result<Vec<Value>, Error> {
        let chunk = self
            .vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles");
        let results = self.vm.call(chunk, &[]);
        self.vm.heap_mut().release(chunk).expect("a release");
        results
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let results = self.call(source);
        self.finish(results)
            .map(|()| String::from_utf8_lossy(&self.output.borrow()).into_owned())
    }

    /// Calls `function` with `arguments` from the host, and returns what it printed, or the text of
    /// its error.
    fn call_from_host(&mut self, function: Value, arguments: &[Value]) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let results = self.vm.call(function, arguments);
        self.finish(results)
            .map(|()| String::from_utf8_lossy(&self.output.borrow()).into_owned())
    }

    /// Releases the results, or returns the text of the error, which it releases.
    fn finish(&mut self, results: Result<Vec<Value>, Error>) -> Result<(), String> {
        match results {
            Ok(values) => {
                self.release(&values);
                Ok(())
            }
            Err(error) => {
                let text = String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned();
                if let Error::Value(value) = error {
                    self.vm.heap_mut().release(value).expect("a release");
                }
                Err(text)
            }
        }
    }

    /// Returns the one value that `source` returns.
    fn value(&mut self, source: &str) -> Value {
        let values = self.call(source).expect("the source runs");
        let [value] = values[..] else {
            panic!("one result: {values:?}");
        };
        value
    }

    /// Releases each of `values`.
    fn release(&mut self, values: &[Value]) {
        for &value in values {
            self.vm.heap_mut().release(value).expect("a release");
        }
    }
}

/// Checks that `source` prints `expected` in a new state.
#[track_caller]
fn prints(source: &str, expected: &str) {
    assert_eq!(
        State::new().run(source),
        Ok(expected.to_owned()),
        "{source}"
    );
}

/// Defines `mk(name, fail)`, which makes a value whose `__close` prints its name and the error it
/// gets, then raises a memory error when `fail` is `"memory"`, or else `fail` itself, if any.
const MK: &str = "local function mk(name, fail)\n\
    return setmetatable({}, {__close = function(_, e)\n\
    print(name, e)\n\
    if fail == 'memory' then return [1] * 2147483649 elseif fail then error(fail) end\n\
    end})\n\
    end\n";

#[test]
fn a_collection_too_long_raises_a_memory_error() {
    prints(
        "print(pcall(function() return [1] * 2147483649 end))",
        "false\tnot enough memory\n",
    );
}

#[test]
fn wrap_raises_a_memory_error_without_a_position_after_closing_the_coroutine() {
    prints(
        &format!(
            "{MK}local w = coroutine.wrap(function() local a <close> = mk('a'); \
             coroutine.yield(); return [1] * 2147483649 end)\n\
             w()\n\
             print(pcall(function() return w() end))\n\
             print(pcall(function() return w() end))"
        ),
        "a\tnot enough memory\n\
         false\tnot enough memory\n\
         false\ttest:10: cannot resume dead coroutine\n",
    );
}

#[test]
fn wrap_raises_a_close_s_memory_error_without_a_position() {
    prints(
        &format!(
            "{MK}local w = coroutine.wrap(function() local a <close> = mk('a', 'memory'); \
             error('first') end)\n\
             print(pcall(function() return w() end))"
        ),
        "a\ttest:7: first\n\
         false\tnot enough memory\n",
    );
}

#[test]
fn wrap_gives_a_position_to_a_close_s_error_that_replaces_a_memory_error() {
    prints(
        &format!(
            "{MK}local w = coroutine.wrap(function() local a <close> = mk('a', 'second'); \
             local b <close> = mk('b', 'memory'); return [1] * 2147483649 end)\n\
             print(pcall(function() return w() end))"
        ),
        "b\tnot enough memory\n\
         a\tnot enough memory\n\
         false\ttest:8: test:4: second\n",
    );
}

#[test]
fn wrap_raises_a_memory_error_that_replaces_a_close_s_error_without_a_position() {
    prints(
        &format!(
            "{MK}local w = coroutine.wrap(function() local a <close> = mk('a', 'memory'); \
             local b <close> = mk('b', 'second'); error('first') end)\n\
             print(pcall(function() return w() end))"
        ),
        "b\ttest:7: first\n\
         a\ttest:4: second\n\
         false\tnot enough memory\n",
    );
}

#[test]
fn resume_and_close_give_a_memory_error_as_its_message() {
    prints(
        &format!(
            "{MK}local co = coroutine.create(function() local a <close> = mk('a'); \
             return [1] * 2147483649 end)\n\
             print(coroutine.resume(co))\n\
             print(coroutine.close(co))"
        ),
        "false\tnot enough memory\n\
         a\tnot enough memory\n\
         false\tnot enough memory\n",
    );
}

#[test]
fn a_wrapped_function_called_by_the_host_raises_its_errors_without_a_position() {
    let mut state = State::new();
    let failing = state.value("return coroutine.wrap(function() error('oops', 0) end)");
    assert_eq!(state.call_from_host(failing, &[]), Err("oops".to_owned()));
    assert_eq!(
        state.call_from_host(failing, &[]),
        Err("cannot resume dead coroutine".to_owned())
    );
    let counting = state.value(
        "return coroutine.wrap(function(a) while true do a = coroutine.yield(a + 1) end end)",
    );
    let print = state.value("return print");
    let results = state.vm.call(counting, &[Value::Integer(41)]);
    assert_eq!(results, Ok(vec![Value::Integer(42)]));
    assert_eq!(
        state.call_from_host(print, &[Value::Integer(7)]),
        Ok("7\n".to_owned())
    );
    state.release(&[failing, counting, print]);
}

#[test]
fn the_host_s_calls_run_on_the_main_thread() {
    let mut state = State::new();
    let functions = state
        .call("return coroutine.close, coroutine.running, coroutine.isyieldable, coroutine.yield")
        .expect("the functions");
    let [close, running, isyieldable, yield_values] = functions[..] else {
        panic!("four functions: {functions:?}");
    };
    assert_eq!(
        state.call_from_host(close, &[]),
        Err("cannot close main thread".to_owned())
    );
    let main = state.vm.call(running, &[]).expect("the main thread");
    assert!(matches!(main[..], [Value::Thread(_), Value::Boolean(true)]));
    assert_eq!(
        state.call_from_host(close, &[main[0]]),
        Err("cannot close main thread".to_owned())
    );
    assert_eq!(
        state.vm.call(isyieldable, &[main[0]]),
        Ok(vec![Value::Boolean(false)])
    );
    assert_eq!(
        state.call_from_host(yield_values, &[]),
        Err("attempt to yield from outside a coroutine".to_owned())
    );
    state.release(&main);
    state.release(&functions);
}

#[test]
fn the_main_thread_is_one_value_the_state_keeps() {
    let mut state = State::new();
    assert_eq!(
        state.run(
            "local main = coroutine.running()\n\
             collectgarbage()\n\
             local again = coroutine.running()\n\
             local weak = setmetatable({}, {__mode = 'k'})\n\
             weak[main] = true\n\
             main, again = nil, nil\n\
             collectgarbage()\n\
             print(next(weak) == coroutine.running(), coroutine.status(next(weak)))"
        ),
        Ok("true\trunning\n".to_owned())
    );
}

#[test]
fn the_main_thread_takes_its_bytes_once_under_the_memory_limit() {
    let mut state = State::new();
    let running = state.value("return coroutine.running");
    state.vm.collect().expect("a collection");
    let before = state.vm.heap().bytes();
    state
        .vm
        .heap_mut()
        .set_limits(Limits::default().memory(before));
    assert_eq!(
        state.vm.call(running, &[]),
        Err(Error::MemoryLimit { limit: before })
    );
    state.vm.heap_mut().set_limits(Limits::default());
    let main = state.vm.call(running, &[]).expect("the main thread");
    let after = state.vm.heap().bytes();
    assert!(after > before, "{before} -> {after}");
    state.release(&main);
    let again = state.vm.call(running, &[]).expect("the main thread");
    assert_eq!(main[0], again[0]);
    assert_eq!(state.vm.heap().bytes(), after);
    state.release(&again);
    state.release(&[running]);
}

#[test]
fn the_functions_count_no_work_units_of_their_own() {
    let mut state = State::new();
    let functions = state
        .call(
            "local co = coroutine.create(function(...) return ... end)\n\
             return coroutine.status, coroutine.resume, coroutine.isyieldable, \
             coroutine.running, coroutine.close, co",
        )
        .expect("the functions");
    let [status, resume, isyieldable, running, close, co] = functions[..] else {
        panic!("six values: {functions:?}");
    };
    // The body runs fewer than 10 instructions, and a resume that counted a unit for each of its
    // 100 arguments would pass the limit.
    state
        .vm
        .heap_mut()
        .set_limits(Limits::default().instructions(10));
    let many: Vec<Value> = (0..100).map(Value::Integer).collect();
    for (function, arguments) in [
        (status, &[co][..]),
        (isyieldable, &[co]),
        (running, &[]),
        (resume, &[&[co][..], &many].concat()),
        (status, &[co]),
        (close, &[co]),
    ] {
        let results = state.vm.call(function, arguments).expect("no work units");
        state.release(&results);
    }
    state.vm.heap_mut().set_limits(Limits::default());
    state.release(&functions);
}
