//! Tests of the base library that its scripts can't make: the cases where Lunaferra differs from
//! PUC-Rio Lua 5.5.1 on purpose, such as Python's truth in `assert`, arguments that convert
//! nothing, and `ipairs`, `pairs`, and `rawlen` of a list or a tuple (ADR-0063), the values Lua
//! code can't make, such as a coroutine before its library, and the state a host sets up, such as
//! the registry's `_LOADED`. Each runs Lunaferra source in a state with the base library and the
//! set library, whose sets some scripts make, through `Vm::load_text`, and checks what it printed
//! or the error it raised. `tests/collections.rs` tests `set(c)`, with the rest of the set library.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_set};
use lunaferra_vm::{Arenas, Error, NativeCall, NativeFunction, Value, Vm};

/// Returns a coroutine of its argument.
fn thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = call.arguments().first().copied().unwrap_or(Value::Nil);
    let thread = call.heap().create_thread(function)?;
    call.push(thread)
}

/// Returns the integers from 0 up to, but not including, its argument.
fn many(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let Some(&Value::Integer(count)) = call.arguments().first() else {
        return Err(Error::NotIndexable("no count"));
    };
    (0..count).try_for_each(|n| call.push(Value::Integer(n)))
}

/// The native functions of the tests' own: one the libraries of later tasks will give, and one that
/// returns many values at once, as `table.unpack` would, which the base library alone lacks.
const NATIVES: [(&str, NativeFunction); 2] = [("thread", thread), ("many", many)];

/// A state with the base and set libraries, and what it printed and warned.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
    warnings: Rc<RefCell<Vec<Vec<u8>>>>,
}

impl State {
    /// Returns a state with seed 0, the base and set libraries, and the test's native functions,
    /// whose output and warnings it keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_set(&mut vm).expect("the set library opens");
        for (name, function) in NATIVES {
            set_global(&mut vm, name, |heap| heap.create_native(function));
        }
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let warnings: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |line| sink.borrow_mut().extend_from_slice(line));
        let sink = Rc::clone(&warnings);
        vm.set_warning_sink(move |warning| sink.borrow_mut().push(warning.to_vec()));
        Self {
            vm,
            output,
            warnings,
        }
    }

    /// Runs `source` with `arguments`, and returns what it printed, or the text of its error.
    fn run_with(&mut self, source: &str, arguments: &[Value]) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let chunk = self
            .vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles");
        let results = self.vm.call(chunk, arguments);
        self.vm.heap_mut().release(chunk).expect("a release");
        match results {
            Ok(values) => {
                for value in values {
                    self.vm.heap_mut().release(value).expect("a release");
                }
                Ok(String::from_utf8_lossy(&self.output.borrow()).into_owned())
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

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.run_with(source, &[])
    }
}

/// Sets the global `name` to the value `make` makes, a counted reference the table of globals
/// takes a copy of.
fn set_global(
    vm: &mut Vm,
    name: &str,
    make: impl FnOnce(&mut lunaferra_vm::Heap) -> Result<Value, Error>,
) {
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    let heap = vm.heap_mut();
    let value = make(heap).expect("a value");
    let key = heap.create_string(name.as_bytes()).expect("a string");
    heap.table_set(globals, key, value).expect("a store");
    heap.release(key).expect("a release");
    heap.release(value).expect("a release");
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

#[test]
fn assert_tests_truth_by_python_s_rule() {
    prints(
        "for _, v in pairs({0, 0.0, '', {}, [], (), set()}) do print(pcall(assert, v)) end",
        "false\tassertion failed!\n".repeat(7).as_str(),
    );
    prints(
        "print(assert(setmetatable({}, {}), 'kept'))",
        "table: #1\tkept\n",
    );
    prints(
        "local yes = setmetatable({}, {__bool = function() return true end}) \
         local no = setmetatable({}, {__bool = function() return false end}) \
         print(select('#', assert(yes)), pcall(assert, no, 'refused'))",
        "1\tfalse\trefused\n",
    );
    prints(
        "print(pcall(assert, setmetatable({}, {__bool = function() return 1 end})))",
        "false\t'__bool' must return a boolean, not a number value\n",
    );
    prints("print(pcall(assert, false, {}) == false)", "true\n");
}

#[test]
fn a_collection_and_a_coroutine_are_named_by_type() {
    prints(
        "print(type([1]), type((1,)), type(set([1])), type(thread(print)))",
        "list\ttuple\tset\tthread\n",
    );
    prints(
        "print(thread(print), thread(print))",
        "thread: #1\tthread: #2\n",
    );
    // Since M3.15, a collection's text is its elements, as an f-string's `!r` writes them
    // (ADR-0063).
    prints(
        "print([1, 'a'], tostring((1,)), set([1]), set(), ())",
        "[1, \"a\"]\t(1,)\tset([1])\tset()\t()\n",
    );
}

#[test]
fn ipairs_and_pairs_walk_a_list_or_a_tuple_to_its_length() {
    prints(
        "for i, v in ipairs([10, nil, 30, nil]) do print(i, v) end \
         for i, v in pairs((7, 8)) do print(i, v) end \
         for i, v in ipairs(()) do print(i, v) end \
         print(select('#', pairs([])), rawequal(pairs([]), ipairs([])), select(2, pairs([])))",
        "0\t10\n1\tnil\n2\t30\n3\tnil\n0\t7\n1\t8\n4\ttrue\t-1\tnil\n",
    );
    // Each element is read as it is when its turn comes, and a position outside the list ends the
    // walk.
    prints(
        "local xs = [1, 2, 3] \
         for i, v in ipairs(xs) do if i == 0 then xs[2] = 'late' end print(i, v) end \
         local step = ipairs(xs) \
         print(step(xs, -1)) print(step(xs, -5)) print(step(xs, 2)) print(step((4,), -1))",
        "0\t1\n1\t2\n2\tlate\n0\t1\nnil\nnil\n0\t4\n",
    );
}

#[test]
fn rawlen_gives_a_collection_s_length() {
    prints(
        "print(rawlen([1, nil]), rawlen((1,)), rawlen(()), rawlen(set([1, 2, 2]))) \
         print(pcall(rawlen, 5))",
        "2\t1\t0\t2\nfalse\tbad argument #1 to 'rawlen' (table or string expected, got number)\n",
    );
}

#[test]
fn print_without_a_sink_drops_its_output() {
    let mut vm = Vm::with_seed(0).expect("a state");
    open_base(&mut vm).expect("the base library opens");
    let chunk = vm
        .load_text(b"print('nowhere') return 1", b"=t", None)
        .expect("compiles");
    assert_eq!(vm.call(chunk, &[]), Ok(vec![Value::Integer(1)]));
}

#[test]
fn warn_joins_its_strings_into_one_warning() {
    let mut state = State::new();
    assert_eq!(
        state.run("warn('a', 'b', 'c') warn('@on') warn('')"),
        Ok(String::new())
    );
    assert_eq!(
        *state.warnings.borrow(),
        [b"abc".to_vec(), b"@on".to_vec(), Vec::new()]
    );
}

#[test]
fn collectgarbage_fails_inside_a_finalizer() {
    prints(
        "setmetatable({}, {__gc = function() \
             print(collectgarbage('count'), collectgarbage('param', 'pause'), collectgarbage(), \
                 collectgarbage('step'), collectgarbage('incremental')) \
         end}) \
         collectgarbage()",
        "nil\t-1\tnil\tnil\tnil\n",
    );
}

#[test]
fn collectgarbage_sets_and_reads_its_parameters() {
    prints(
        "print(collectgarbage('param', 'pause', 150), collectgarbage('param', 'pause'), \
             collectgarbage('param', 'stepsize', 9223372036854775807), \
             collectgarbage('param', 'stepsize'), collectgarbage('param', 'pause', -5), \
             collectgarbage('step'), math)",
        "100\t150\t20800\t4294967295\t150\ttrue\tnil\n",
    );
    prints(
        "local before = collectgarbage('count') local t = {} for i = 0, 1000 do t[i] = {} end \
         print(collectgarbage('count') > before, collectgarbage('count') * 1024 % 1 == 0)",
        "true\ttrue\n",
    );
}

#[test]
fn no_argument_converts_between_strings_and_numbers() {
    // Invariant 6 of the standard library spec: each parameter that takes a number refuses a
    // numeric string, and each that takes a string refuses a number.
    let mut state = State::new();
    for (call, message) in [
        (
            "select('1', 'a')",
            "bad argument #1 to 'select' (number expected, got string)",
        ),
        (
            "error('x', '1')",
            "bad argument #2 to 'error' (number expected, got string)",
        ),
        (
            "collectgarbage('step', '1')",
            "bad argument #2 to 'collectgarbage' (number expected, got string)",
        ),
        (
            "collectgarbage('param', 'pause', '1')",
            "bad argument #3 to 'collectgarbage' (number expected, got string)",
        ),
        (
            "tonumber('10', '16')",
            "bad argument #2 to 'tonumber' (number expected, got string)",
        ),
        (
            "ipairs({})({}, '0')",
            "bad argument #2 to '?' (number expected, got string)",
        ),
        (
            "collectgarbage(1)",
            "bad argument #1 to 'collectgarbage' (string expected, got number)",
        ),
        (
            "collectgarbage('param', 1)",
            "bad argument #2 to 'collectgarbage' (string expected, got number)",
        ),
        (
            "load('return 1', 1)",
            "bad argument #2 to 'load' (string expected, got number)",
        ),
        (
            "load(print, 1)",
            "bad argument #2 to 'load' (string expected, got number)",
        ),
        (
            "load('return 1', '=n', 1)",
            "bad argument #3 to 'load' (string expected, got number)",
        ),
        (
            "load(1)",
            "bad argument #1 to 'load' (function expected, got number)",
        ),
        (
            "warn(1)",
            "bad argument #1 to 'warn' (string expected, got number)",
        ),
        (
            "warn('a', 1)",
            "bad argument #2 to 'warn' (string expected, got number)",
        ),
        (
            "tonumber(10, 16)",
            "bad argument #1 to 'tonumber' (string expected, got number)",
        ),
        (
            "format(1, 1)",
            "bad argument #2 to 'format' (string expected, got number)",
        ),
    ] {
        assert_eq!(
            state.run(&format!("print(pcall(function() return {call} end))")),
            Ok(format!("false\ttest:1: {message}\n")),
            "{call}"
        );
    }
    // A number is no string to `load` from a reader either.
    assert_eq!(
        state.run("local n = {0} print(load(function() n[0] = n[0] + 1 if n[0] == 1 then return 1 end end))"),
        Ok("nil\ttest:1: reader function must return a string\n".to_owned())
    );
}

#[test]
fn format_writes_a_value_by_a_spec_as_an_f_string_field_does() {
    prints(
        "local t = {} \
         print(format(3.14159, '.2f'), format('ab', '>4'), format(7), format(nil), \
         format(t) == f'{t}')",
        "3.14\t  ab\t7\tnil\ttrue\n",
    );
    // With no spec, or `nil`, `format` writes what a field with no spec writes, `tostring`'s text;
    // an empty spec calls `__format`, as `{p:}` does.
    prints(
        "local p = setmetatable({}, {__format = function(p, spec) return '<' + spec + '>' end, \
         __tostring = function() return 'P' end}) \
         print(format(p), format(p, 'x'), format(p, nil), format(p, ''), \
         f'{p:y}', f'{p}', f'{p:}')",
        "P\t<x>\tP\t<>\t<y>\tP\t<>\n",
    );
    prints(
        "print(pcall(format)) \
         print(pcall(function() return format({}, 'x') end)) \
         print(pcall(function() return format(1.5, 'd') end))",
        "false\tbad argument #1 to 'format' (value expected)\n\
         false\ttest:1: attempt to format a table value\n\
         false\ttest:1: unknown format code 'd' for object of type 'float'\n",
    );
}

#[test]
fn a_float_never_stands_in_for_an_integer() {
    let mut state = State::new();
    for (call, message) in [
        (
            "select(1.0, 'a')",
            "bad argument #1 to 'select' (integer expected, got float)",
        ),
        (
            "error('x', 1.0)",
            "bad argument #2 to 'error' (integer expected, got float)",
        ),
        (
            "tonumber('10', 16.0)",
            "bad argument #2 to 'tonumber' (integer expected, got float)",
        ),
        (
            "collectgarbage('step', 0.0)",
            "bad argument #2 to 'collectgarbage' (integer expected, got float)",
        ),
        (
            "select(1e300, 'a')",
            "bad argument #1 to 'select' (number has no integer representation)",
        ),
        (
            "select(-9223372036854775808.0 * 2, 'a')",
            "bad argument #1 to 'select' (number has no integer representation)",
        ),
    ] {
        assert_eq!(
            state.run(&format!("print(pcall(function() return {call} end))")),
            Ok(format!("false\ttest:1: {message}\n")),
            "{call}"
        );
    }
    // The most negative integer is a float with an integer value too.
    assert_eq!(
        state.run("print(pcall(function() return select(-9223372036854775808.0, 'a') end))"),
        Ok("false\ttest:1: bad argument #1 to 'select' (integer expected, got float)\n".to_owned())
    );
}

#[test]
fn select_takes_positions_at_both_ends_of_the_integers() {
    prints(
        "print(select('#', select(9223372036854775807, 'a'))) \
         print(pcall(select, -9223372036854775807 - 1, 'a'))",
        "0\nfalse\tbad argument #1 to 'select' (index out of range)\n",
    );
}

#[test]
fn tonumber_reads_an_integer_in_a_base_only_when_the_whole_text_is_one() {
    prints(
        "print(tonumber('+10', 10), tonumber(' 10 \\t', 10), tonumber('1x', 10), \
             tonumber('1.', 10), tonumber(' ', 10), tonumber('-', 10), tonumber('10\\0', 10), \
             tonumber('Z', 36), tonumber('z', 35), tonumber('-8000000000000000', 16))",
        "10\t10\tnil\tnil\tnil\tnil\tnil\t35\tnil\t-9223372036854775808\n",
    );
    prints(
        "print(tonumber('10\\0'), tonumber('0x'), tonumber(' -7 '))",
        "nil\tnil\t-7\n",
    );
    prints(
        "print(pcall(tonumber, '10', 37)) print(pcall(tonumber, '10', -1))",
        "false\tbad argument #2 to 'tonumber' (base out of range)\nfalse\tbad argument #2 to \
         'tonumber' (base out of range)\n",
    );
}

#[test]
fn error_s_level_names_a_lua_function_or_nothing() {
    prints(
        "local function deep() error('three', 3) end \
         local function middle() deep() end \
         print(pcall(function() middle() end)) \
         print(pcall(function() error('far', 9223372036854775807) end)) \
         print(pcall(function() error('below', -1) end))",
        "false\ttest:1: three\nfalse\tfar\nfalse\tbelow\n",
    );
}

#[test]
fn raw_access_refuses_an_unhashable_key() {
    prints(
        "print(pcall(rawget, {}, [1])) print(pcall(rawset, {}, set([1]), 1))",
        "false\tunhashable type: 'list'\nfalse\tunhashable type: 'set'\n",
    );
}

#[test]
fn ipairs_stops_at_an_index_chain_that_loops() {
    prints(
        "local loop = {} setmetatable(loop, {__index = loop}) \
         print(pcall(function() for i, v in ipairs(loop) do end end))",
        "false\t'__index' chain too long; possible loop\n",
    );
}

#[test]
fn load_reads_text_only_unless_the_host_grants_binary_chunks() {
    prints(
        "print(load('\\27Lua')) print(load('\\27Lua', '=b', 'bt')) print(load('\\27Lua', '=b', 'b')) \
         print(load('return 1', '=t', 'bt') != nil)",
        "nil\tattempt to load a binary chunk (mode is 't')\n\
         nil\tattempt to load a binary chunk (mode is 't')\n\
         nil\tattempt to load a binary chunk (mode is '')\ntrue\n",
    );
}

#[test]
fn load_reads_pieces_until_nil_or_an_empty_string() {
    prints(
        "local pieces = {'return ', '1', '', 'oops'} local at = {-1} \
         local f = load(function() at[0] = at[0] + 1 return pieces[at[0]] end, '=pieces') \
         print(f(), at[0]) \
         print(load(function() return false end))",
        "1\t2\nnil\ttest:1: reader function must return a string\n",
    );
    prints(
        "print(load(function() error(nil) end)) print(load(function() local x = nil + 1 end))",
        "nil\tnil\nnil\ttest:1: attempt to perform arithmetic on a nil value\n",
    );
}

#[test]
fn load_gives_the_lexer_s_message_for_a_source_past_its_limit() {
    let mut state = State::new();
    let long = vec![b' '; 16 * 1024 * 1024 + 1];
    let source = state.vm.heap_mut().create_string(&long).expect("a string");
    assert_eq!(
        state.run_with("print(load(...))", &[source]),
        Ok(
            "nil\tsource of 16777217 bytes is longer than the limit of 16777216 bytes \
            (Limits::source_len)\n"
                .to_owned()
        )
    );
}

#[test]
fn load_compiles_with_the_compiler_s_messages() {
    prints(
        "print(load('local c <const> = 1 c = 2', '=c'))",
        "nil\tc:1: attempt to assign to const variable 'c'\n",
    );
}

#[test]
fn an_argument_error_names_the_function_by_its_key_in_a_loaded_module() {
    // The function goes to the chunk as an argument, so only `_LOADED` can name it.
    let cases = [
        ("_G", "renamed"),
        ("module", "module.fn"),
        ("standalone", "standalone"),
        ("nowhere", "?"),
    ];
    for (place, name) in cases {
        let mut state = State::new();
        let Value::Table(globals) = state.vm.globals() else {
            unreachable!("the globals are a table");
        };
        let heap = state.vm.heap_mut();
        let key = heap.create_string(b"select").expect("a string");
        let select = heap.table_get(globals, key).expect("a lookup");
        heap.table_set(globals, key, Value::Nil).expect("a store");
        heap.release(key).expect("a release");
        let registry = state.vm.registry().expect("a registry");
        let source = format!(
            "local registry, select = ... local loaded = rawget(registry, '_LOADED') \
             loaded[1] = select \
             if '{place}' == '_G' then _G.renamed = select \
             elseif '{place}' == 'module' then loaded.module = {{[2] = 0, fn = select}} \
             elseif '{place}' == 'standalone' then loaded.standalone = select end \
             print(pcall(select, 'x'))"
        );
        assert_eq!(
            state.run_with(&source, &[registry, select]),
            Ok(format!(
                "false\tbad argument #1 to '{name}' (number expected, got string)\n"
            )),
            "{place}"
        );
        state.vm.heap_mut().release(select).expect("a release");
    }
}

#[test]
fn opening_the_base_library_again_keeps_its_loaded_modules() {
    let mut state = State::new();
    let registry = state.vm.registry().expect("a registry");
    assert_eq!(
        state.run_with(
            "local registry = ... rawget(registry, '_LOADED').kept = 'yes'",
            &[registry]
        ),
        Ok(String::new())
    );
    open_base(&mut state.vm).expect("the base library opens again");
    assert_eq!(
        state.run_with(
            "local registry = ... print(rawget(registry, '_LOADED').kept, rawget(registry, '_LOADED')._G == _G)",
            &[registry]
        ),
        Ok("yes\ttrue\n".to_owned())
    );
}

#[test]
fn pairs_calls_pairs_by_a_plain_call_where_no_coroutine_can_yield() {
    // A yield inside `__pairs` raises the error of a yield across a plain call (ADR-0054).
    fn resume(call: &mut NativeCall<'_>) -> Result<(), Error> {
        match call.arguments().first().copied() {
            Some(Value::Thread(thread)) => call.resume(thread),
            _ => Ok(()),
        }
    }
    fn yield_now(call: &mut NativeCall<'_>) -> Result<(), Error> {
        call.yield_values()
    }
    let mut state = State::new();
    set_global(&mut state.vm, "resume", |heap| heap.create_native(resume));
    set_global(&mut state.vm, "yield", |heap| heap.create_native(yield_now));
    assert_eq!(
        state.run(
            "local co = thread(function() \
                 pairs(setmetatable({}, {__pairs = function() yield() end})) end) \
             print(resume(co))"
        ),
        Ok("false\tattempt to yield across a C-call boundary\n".to_owned())
    );
}

#[test]
fn pcall_and_xpcall_take_their_arguments_where_they_lie() {
    // Each argument is on the stack once, as in PUC-Rio Lua 5.5.1, so a protected call takes every
    // value that `many` can push: the stack's 1,000,000 slots less the chunk's function, the
    // registers below `many`'s values, which hold the functions and `'#'`, and `many`'s argument
    // (ADR-0069). A copy of each would take twice the room. An overflow inside the protected call
    // is its own to catch.
    prints(
        "print(pcall(select, '#', many(999993))) \
         print(xpcall(select, print, '#', many(999992))) \
         print(pcall(function(...) return ... end, many(600000))) \
         print(xpcall(function(...) return ... end, function(m) return 'H:' + m end, many(600000)))",
        "true\t999993\ntrue\t999992\n\
         false\ttest:1: stack overflow\nfalse\tH:test:1: stack overflow\n",
    );
}
