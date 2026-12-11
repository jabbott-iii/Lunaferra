//! Tests of the `debug` library that its conformance script can't make: `debug.debug` with the
//! commands the host's input source gives it, which `lua` reads from a terminal; hooks that a
//! host's call starts, that return values, that raise errors, or that run 200 plain calls deep;
//! user values, which only a host's userdata has; the IDs of a native function's upvalues; and the
//! limits, which stop each function at every point where it counts work or makes room (ADR-0072:
//! `debug` on a list of native calls in progress). Each runs Lunaferra source in a state with the
//! base, string, `coroutine`, and `debug` libraries, through `Vm::load_text`.

use std::cell::RefCell;
use std::io::{self, Cursor, Read};
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_coroutine, open_debug, open_string};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base, string, `coroutine`, and `debug` libraries, and what it wrote to its
/// output sink and its error sink.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
    errors: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with seed 0 and the base, string, `coroutine`, and `debug` libraries, whose
    /// output and errors it keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_coroutine(&mut vm).expect("the coroutine library opens");
        open_debug(&mut vm).expect("the debug library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let errors: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        let sink = Rc::clone(&errors);
        vm.set_error_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output, errors }
    }

    /// Compiles `source` as the chunk `test`.
    fn load(&mut self, source: &str) -> Value {
        self.vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles")
    }

    /// Calls `chunk` with `arguments`, and returns the error it raised, if any, after releasing
    /// its results.
    fn call_chunk(&mut self, chunk: Value, arguments: &[Value]) -> Result<(), Error> {
        self.vm.call(chunk, arguments).map(|values| {
            for value in values {
                self.vm.heap_mut().release(value).expect("a release");
            }
        })
    }

    /// Runs `source` with `arguments`, and returns the error it raised, if any.
    fn call_with(&mut self, source: &str, arguments: &[Value]) -> Result<(), Error> {
        let chunk = self.load(source);
        let result = self.call_chunk(chunk, arguments);
        self.vm.heap_mut().release(chunk).expect("a release");
        result
    }

    /// Runs `source` with `arguments`, and returns what it printed, or the text of its error.
    fn run_with(&mut self, source: &str, arguments: &[Value]) -> Result<String, String> {
        self.output.borrow_mut().clear();
        match self.call_with(source, arguments) {
            Ok(()) => Ok(self.output()),
            Err(error) => {
                let text = String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned();
                if let Error::Value(value) = error {
                    self.vm.heap_mut().release(value).expect("a release");
                }
                Err(text)
            }
        }
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.run_with(source, &[])
    }

    /// Returns what the state wrote to its output sink since the last run started.
    fn output(&self) -> String {
        String::from_utf8_lossy(&self.output.borrow()).into_owned()
    }

    /// Returns what the state wrote to its error sink.
    fn errors(&self) -> String {
        String::from_utf8_lossy(&self.errors.borrow()).into_owned()
    }

    /// Returns the global `name`, without a counted reference of its own.
    fn global(&mut self, name: &str) -> Value {
        let Value::Table(globals) = self.vm.globals() else {
            panic!("the globals are a table");
        };
        let heap = self.vm.heap_mut();
        let key = heap.create_string(name.as_bytes()).expect("a string");
        let value = heap.table_get(globals, key).expect("a global");
        heap.release(key).expect("a release");
        value
    }
}

#[test]
fn debug_runs_each_command_until_cont_and_writes_each_error() {
    let mut state = State::new();
    state.vm.set_input_source(Cursor::new(
        b"print('one')\nerror('two')\nerror({})\ncont\nprint('never')\n".to_vec(),
    ));
    assert_eq!(
        state.run("debug.debug() print('after')"),
        Ok("one\nafter\n".into())
    );
    assert_eq!(
        state.errors(),
        "lua_debug> lua_debug> (debug command):1: two\nlua_debug> table: #1\nlua_debug> "
    );
}

#[test]
fn debug_releases_what_each_command_returns() {
    // A table a command returned and kept would hold its bytes past the second run.
    let mut state = State::new();
    let run = |state: &mut State| {
        state
            .vm
            .set_input_source(Cursor::new(b"return {}, 'returned'\n".to_vec()));
        state.run("debug.debug()")
    };
    assert_eq!(run(&mut state), Ok(String::new()));
    let before = state.vm.heap().bytes();
    assert_eq!(run(&mut state), Ok(String::new()));
    assert_eq!(state.vm.heap().bytes(), before);
    assert_eq!(
        state.errors(),
        "lua_debug> lua_debug> lua_debug> lua_debug> "
    );
}

#[test]
fn debug_ends_where_its_input_ends() {
    let mut state = State::new();
    state
        .vm
        .set_input_source(Cursor::new(b"print(1 + 1)\nprint(".to_vec()));
    assert_eq!(
        state.run("debug.debug() print('after')"),
        Ok("2\nafter\n".into())
    );
    assert_eq!(
        state.errors(),
        "lua_debug> lua_debug> (debug command):1: unexpected symbol near <eof>\nlua_debug> "
    );
}

#[test]
fn debug_reads_at_most_249_bytes_a_command_and_each_up_to_its_first_nul() {
    // The first line's 249 bytes end inside its string, before the `')` that a second command
    // reads, and the third runs up to its NUL. The first string ends with the command, and the
    // second with its line, as PUC-Rio's lexer reports them.
    let mut state = State::new();
    let mut input = b"print('".to_vec();
    input.extend_from_slice(&[b'x'; 242]);
    input.extend_from_slice(b"')\nprint('cut')\0print('lost')\n");
    state.vm.set_input_source(Cursor::new(input));
    assert_eq!(state.run("debug.debug()"), Ok("cut\n".into()));
    assert_eq!(
        state.errors(),
        "lua_debug> (debug command):1: unfinished string near <eof>\n\
         lua_debug> (debug command):1: unfinished string near '')'\n\
         lua_debug> lua_debug> "
    );
}

/// An input source that fails at each read.
struct Failing;

impl Read for Failing {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("the input failed"))
    }
}

#[test]
fn debug_ends_when_its_input_fails() {
    let mut state = State::new();
    state.vm.set_input_source(Failing);
    assert_eq!(
        state.run("debug.debug() print('after')"),
        Ok("after\n".into())
    );
    assert_eq!(state.errors(), "lua_debug> ");
}

#[test]
fn a_command_that_passes_the_instruction_limit_stops_debug_with_the_limits_error() {
    let mut state = State::new();
    state
        .vm
        .set_input_source(Cursor::new(b"while true do end\nprint('never')\n".to_vec()));
    state
        .vm
        .heap_mut()
        .set_limits(Limits::default().instructions(10_000));
    assert_eq!(
        state.call_with("debug.debug()", &[]),
        Err(Error::InstructionLimit { limit: 10_000 })
    );
    assert_eq!(state.errors(), "lua_debug> ");
}

#[test]
fn an_error_that_tostring_raises_for_a_commands_error_leaves_debug() {
    let mut state = State::new();
    state.vm.set_input_source(Cursor::new(
        b"error(setmetatable({}, {__tostring = function() error('bad', 0) end}))\n".to_vec(),
    ));
    assert_eq!(state.run("debug.debug()"), Err("bad".into()));
    assert_eq!(state.errors(), "lua_debug> ");
}

#[test]
fn a_call_hook_runs_when_the_host_calls_a_native_function() {
    let mut state = State::new();
    assert_eq!(
        state.run("debug.sethook(function(event) print('hook', event) end, 'c')"),
        Ok(String::new())
    );
    let type_of = state.global("type");
    let results = state
        .vm
        .call(type_of, &[Value::Integer(1)])
        .expect("the call");
    assert_eq!(state.output(), "hook\tcall\n");
    let [Value::String(name)] = results[..] else {
        panic!("one string: {results:?}");
    };
    assert_eq!(state.vm.heap().string_bytes(name), Ok(&b"number"[..]));
}

#[test]
fn a_hooks_results_are_dropped() {
    let mut state = State::new();
    assert_eq!(
        state.run(
            "debug.sethook(function() return 1, {}, 'x' end, 'crl', 1) \
             local x = type(1) debug.sethook() print(x)"
        ),
        Ok("number\n".into())
    );
}

#[test]
fn a_hook_201_plain_calls_deep_raises_c_stack_overflow() {
    // `tostring` calls `__tostring` as a plain call, so each level of `deep` is one plain call
    // deeper, and a call hook is one more, whose error has the position of the function it runs
    // for, as PUC-Rio's has. A plain call takes 13,600 bytes of stack in a debug
    // build on the x86-64 Linux development machine, so the 200 levels run on a thread with room
    // for them.
    let source = "local depth = {n = 0} \
         local function deep(n) depth.n = n \
           return tostring(setmetatable({}, {__tostring = function() return deep(n + 1) end})) end \
         if ... then debug.sethook(function() end, 'c') end \
         local ok, message = pcall(deep, 0) debug.sethook() print(ok, message, depth.n)";
    let printed = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let mut state = State::new();
            [false, true].map(|hooked| state.run_with(source, &[Value::Boolean(hooked)]))
        })
        .expect("the thread starts")
        .join()
        .expect("the thread doesn't panic");
    assert_eq!(
        printed,
        [
            Ok("false\tC stack overflow\t199\n".into()),
            Ok("false\ttest:1: C stack overflow\t198\n".into())
        ]
    );
}

#[test]
fn an_error_in_a_count_hook_or_a_line_hook_leaves_the_function_it_runs_for() {
    // The line hook runs at the function's next line.
    for mask in ["'', 1", "'l'"] {
        let mut state = State::new();
        let source = format!(
            "local fired = {{}}\n\
             local ok, message = pcall(function()\n\
               debug.sethook(function() if not fired.done then fired.done = true error('hooked', 0) end end, {mask})\n\
               local a = 1 return a end)\n\
             debug.sethook() print(ok, message)"
        );
        assert_eq!(state.run(&source), Ok("false\thooked\n".into()), "{mask}");
    }
}

#[test]
fn a_hosts_userdata_has_user_values_from_0() {
    let mut state = State::new();
    let userdata = state
        .vm
        .heap_mut()
        .create_userdata(Rc::new(()), 2)
        .expect("a userdata");
    assert_eq!(
        state.run_with(
            "local u = ... \
             print(debug.setuservalue(u, 'a', 1) == u, debug.getuservalue(u, 1)) \
             print(debug.getuservalue(u)) \
             print(debug.setuservalue(u, 'b', 2), debug.getuservalue(u, 2))",
            &[userdata]
        ),
        Ok("true\ta\ttrue\nnil\ttrue\nnil\tnil\n".into())
    );
    state.vm.heap_mut().release(userdata).expect("a release");
}

#[test]
fn a_native_functions_upvalue_ids_are_refunded_when_it_is_freed() {
    // The function and its upvalue each get an ID, which the heap counts until it frees them.
    let mut state = State::new();
    let source = "local f = coroutine.wrap(print) return debug.upvalueid(f, 0)";
    assert_eq!(state.call_with(source, &[]), Ok(()));
    let before = state.vm.heap().bytes();
    assert_eq!(state.call_with(source, &[]), Ok(()));
    assert_eq!(state.vm.heap().bytes(), before);
}

/// Runs `source`, which sets the global `f`, in a new state, and then a chunk that sets `f` to
/// `nil`, twice, and returns the bytes the second `nil` frees, once what the first freeing makes
/// room for has its room.
fn bytes_freed_with(source: &str) -> u64 {
    let mut state = State::new();
    let clear = state.load("global f f = nil");
    let mut freed = 0;
    for _ in 0..2 {
        assert_eq!(state.call_with(source, &[]), Ok(()));
        let before = state.vm.heap().bytes();
        assert_eq!(state.call_chunk(clear, &[]), Ok(()));
        freed = before - state.vm.heap().bytes();
    }
    state.vm.heap_mut().release(clear).expect("a release");
    freed
}

#[test]
fn a_native_function_with_an_id_whose_upvalue_has_none_refunds_its_own_alone() {
    // `tostring` gives the function an ID, which counts 32 bytes, and its upvalue gets none.
    let plain = bytes_freed_with("global f = coroutine.wrap(print)");
    let named = bytes_freed_with("global f = coroutine.wrap(print) local text = tostring(f)");
    assert_eq!(named - plain, 32);
}

/// Returns the least value from `low` up to `high` for which `ok` holds, by bisection, given that
/// it holds for every value from that one on, or `high` when it holds for none.
fn least(low: u64, high: u64, mut ok: impl FnMut(u64) -> bool) -> u64 {
    let (mut low, mut high) = (low, high);
    while low < high {
        let middle = low + (high - low) / 2;
        if ok(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// Runs `source` in a new state under `limits`, set once it is compiled, and returns the error it
/// raised, if any, with the bytes the state held when its limits were set.
fn run_limited(source: &str, limits: impl FnOnce(u64) -> Limits) -> (Result<(), Error>, u64) {
    let mut state = State::new();
    let chunk = state.load(source);
    let start = state.vm.heap().bytes();
    state.vm.heap_mut().set_limits(limits(start));
    (state.call_chunk(chunk, &[]), start)
}

/// Checks that `source` stops with the instruction limit's error under each limit below the least
/// it runs within, and with the memory limit's error under each limit from the bytes its state
/// holds once it is compiled to the least it runs within, so that each point where it counts work
/// or makes room stops it once.
fn stops_at_every_limit(source: &str) {
    let needed = least(0, 1 << 24, |limit| {
        run_limited(source, |_| Limits::default().instructions(limit))
            .0
            .is_ok()
    });
    assert!(needed < 1 << 24, "{source}");
    for limit in 0..needed {
        let (result, _) = run_limited(source, |_| Limits::default().instructions(limit));
        assert_eq!(result, Err(Error::InstructionLimit { limit }), "{source}");
    }
    let room = least(0, 1 << 24, |room| {
        run_limited(source, |start| Limits::default().memory(start + room))
            .0
            .is_ok()
    });
    assert!(room < 1 << 24, "{source}");
    for room in 0..room {
        let (result, start) = run_limited(source, |start| Limits::default().memory(start + room));
        let limit = start + room;
        assert_eq!(result, Err(Error::MemoryLimit { limit }), "{source} {room}");
    }
}

#[test]
fn a_traceback_stops_at_every_limit() {
    stops_at_every_limit(
        "local function down(n) if n == 0 then return debug.traceback('x') end \
         local t = down(n - 1) return t end \
         local long = down(25) \
         local handled = select(1, xpcall(error, debug.traceback, 'boom'))",
    );
}

#[test]
fn getinfo_stops_at_every_limit() {
    stops_at_every_limit(
        "local function f(a, ...) \
           local i = debug.getinfo(1, 'nSltufrL') local j = debug.getinfo(print) \
           local k = debug.getinfo(2) return i, j, k end \
         f(1, 2)",
    );
}

#[test]
fn getinfo_of_a_function_stops_at_every_limit() {
    // No level is read, so no room is made ahead. A field can stop it only where its table grows,
    // so `l` and `u` alone make `currentline`, `nups`, and `nparams` fields that grow it.
    stops_at_every_limit(
        "local info = debug.getinfo(print) \
         local line = debug.getinfo(print, 'l') \
         local counts = debug.getinfo(print, 'u')",
    );
}

#[test]
fn locals_upvalues_hooks_and_metatables_stop_at_every_limit() {
    stops_at_every_limit(
        "local u = 1 \
         local function f() return u end \
         local function g() return u end \
         local name, value = debug.getlocal(1, 0) \
         debug.setlocal(1, 0, 2) \
         local n, v = debug.getupvalue(f, 0) \
         debug.setupvalue(f, 0, 3) \
         local id = debug.upvalueid(f, 0) \
         local w = coroutine.wrap(print) \
         local wid = debug.upvalueid(w, 0) \
         debug.upvaluejoin(f, 0, g, 0) \
         debug.sethook(function() end, 'crl', 3) \
         local h, m, c = debug.gethook() \
         debug.sethook() \
         debug.setmetatable({}, {__gc = function() end}) \
         local r = debug.getregistry() \
         local mt = debug.getmetatable('')",
    );
}

#[test]
fn a_coroutine_that_an_error_ends_stops_at_every_limit_as_it_keeps_its_frame() {
    stops_at_every_limit(
        "local e = {} \
         local co = coroutine.create(function() error(e) end) \
         local ok, raised = coroutine.resume(co) \
         local text = debug.traceback(co)",
    );
}

#[test]
fn a_coroutine_that_an_error_ends_after_it_grows_stops_at_every_limit() {
    // The table the coroutine fills before its error leaves the room to keep its frame the last
    // room it needs.
    stops_at_every_limit(
        "local e = {} \
         local co = coroutine.create(function() \
           local big = {} for i = 0, 40 do big[i] = i end error(e) end) \
         local ok, raised = coroutine.resume(co)",
    );
}
