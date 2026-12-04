//! Tests of metamethods and finalizers in the interpreter, through the crate's public API: each
//! compiles a Lunaferra source, runs it in a `Vm` whose `setmetatable` gives any value a metatable,
//! as `debug.setmetatable` does, and checks the values it returns, the error it raises, or the
//! warnings and log its finalizers leave. `tests/conformance/metamethods.lua` and the scripts in
//! `tests/extensions/` cover what a script can print; these cover native metamethods, the kind of
//! each error metamethods raise, and the limits.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, NativeCall, NativeFunction, Value, Vm};

thread_local! {
    /// What the running test's `log` recorded. Each test runs on a thread of its own.
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Compiles `source` and loads it in `vm`, as a function the caller owns.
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
    let prototype = compile(bytes, &lexed, &tree).expect("the source compiles");
    vm.load(prototype).expect("the chunk loads")
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Gives its first argument the metatable that is its second, or none for `nil`, whatever the
/// first argument's type, and returns it.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (value, metatable) = (argument(call, 0), argument(call, 1));
    let metatable = match metatable {
        Value::Table(table) => Some(table),
        _ => None,
    };
    call.heap().set_metatable(value, metatable)?;
    call.heap().increment(value)?;
    call.push(value)
}

/// Returns its arguments.
fn id(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    for argument in arguments {
        call.heap().increment(argument)?;
        call.push(argument)?;
    }
    Ok(())
}

/// Records the type of its first argument, or its text when it is a string, in the log.
fn log(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let entry = match argument(call, 0) {
        Value::String(handle) => String::from_utf8_lossy(call.heap().string_bytes(handle)?).into(),
        other => other.type_name().to_owned(),
    };
    LOG.with_borrow_mut(|log| log.push(entry));
    Ok(())
}

/// Raises an error.
fn fail(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::NotIndexable("native"))
}

/// The native functions the tests' sources call by name.
const NATIVES: [(&str, NativeFunction); 4] = [
    ("setmetatable", setmetatable),
    ("id", id),
    ("log", log),
    ("fail", fail),
];

/// A state with seed 0, the tests' native functions as globals, and a warning sink, with the
/// warnings it has received.
struct State {
    vm: Vm,
    warnings: Rc<RefCell<Vec<String>>>,
}

impl State {
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        let Value::Table(globals) = vm.globals() else {
            unreachable!("the globals are a table");
        };
        for (name, function) in NATIVES {
            let heap = vm.heap_mut();
            let native = heap.create_native(function).expect("a native");
            let key = heap.create_string(name.as_bytes()).expect("a string");
            heap.table_set(globals, key, native).expect("a store");
            heap.release(key).expect("a release");
            heap.release(native).expect("a release");
        }
        let warnings = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&warnings);
        vm.set_warning_sink(move |warning| {
            sink.borrow_mut()
                .push(String::from_utf8_lossy(warning).into_owned());
        });
        LOG.with_borrow_mut(Vec::clear);
        Self { vm, warnings }
    }

    /// Runs `source`, and returns its results described, or the kind of its error, without the
    /// position the interpreter adds, which `tests/errors.rs` checks (ADR-0051).
    fn run(&mut self, source: &str) -> Result<Vec<String>, Error> {
        let chunk = load(&mut self.vm, source);
        let results = self
            .vm
            .call(chunk, &[])
            .map_err(|error| error.kind().clone());
        self.vm.heap_mut().release(chunk).expect("a release");
        results.map(|values| self.described(values))
    }

    /// Describes `values`, and releases them.
    fn described(&mut self, values: Vec<Value>) -> Vec<String> {
        let described = values
            .iter()
            .map(|&value| match value {
                Value::String(handle) => format!(
                    "{:?}",
                    String::from_utf8_lossy(self.vm.heap().string_bytes(handle).expect("a string"))
                ),
                Value::Boolean(value) => value.to_string(),
                Value::Integer(value) => value.to_string(),
                Value::Float(value) => format!("{value:?}"),
                other => other.type_name().to_owned(),
            })
            .collect();
        for value in values {
            self.vm.heap_mut().release(value).expect("a release");
        }
        described
    }

    /// Returns the warnings the state has sent to its sink.
    fn warnings(&self) -> Vec<String> {
        self.warnings.borrow().clone()
    }
}

/// Returns the log the tests' `log` has recorded.
fn logged() -> Vec<String> {
    LOG.with_borrow(Clone::clone)
}

/// Checks that `source` returns the values `expected` describes.
#[track_caller]
fn returns(source: &str, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|&value| value.to_owned()).collect();
    assert_eq!(State::new().run(source), Ok(expected), "{source}");
}

/// Checks that `source` raises `error`.
#[track_caller]
fn raises(source: &str, error: Error) {
    assert_eq!(State::new().run(source), Err(error), "{source}");
}

/// Returns a source that calls the last of `objects` objects, each of whose `__call` is the one
/// before it, the first's a function.
fn call_chain(objects: usize) -> String {
    let mut source =
        String::from("local o0 = setmetatable({}, {__call = function() return \"reached\" end})\n");
    for index in 1..objects {
        source.push_str(&format!(
            "local o{index} = setmetatable({{}}, {{__call = o{}}})\n",
            index - 1
        ));
    }
    source.push_str(&format!("return o{}()", objects - 1));
    source
}

#[test]
fn a_native_index_metamethod_gets_the_table_and_the_key() {
    returns(
        "local t = setmetatable({}, {__index = id}) return t.x == t",
        &["true"],
    );
}

#[test]
fn indexing_through_a_value_with_no_index_raises_not_indexable() {
    raises(
        "local t = setmetatable({}, {__index = false}) return t.x",
        Error::NotIndexable("boolean"),
    );
}

#[test]
fn an_index_loop_stops_after_two_thousand_steps() {
    raises(
        "local t = {} setmetatable(t, {__index = t}) return t.x",
        Error::IndexChain,
    );
}

#[test]
fn an_assignment_loop_stops_after_two_thousand_steps() {
    raises(
        "local t = {} setmetatable(t, {__newindex = t}) t.x = 1",
        Error::NewIndexChain,
    );
}

#[test]
fn assigning_through_a_value_with_no_newindex_raises_not_indexable() {
    raises(
        "local t = setmetatable({}, {__newindex = 1}) t.x = 1",
        Error::NotIndexable("number"),
    );
}

#[test]
fn a_newindex_metamethod_gets_a_nil_key_that_a_table_refuses() {
    returns(
        "local seen = {}
        local t = setmetatable({}, {__newindex = function(t, k, v) seen.v = v seen.nil_key = k == nil end})
        t[nil] = 5
        return seen.v, seen.nil_key",
        &["5", "true"],
    );
    raises(
        "local t = setmetatable({}, {}) t[nil] = 1",
        Error::IndexIsNil,
    );
}

#[test]
fn a_native_newindex_metamethod_runs_at_once() {
    returns(
        "local t = setmetatable({}, {__newindex = id}) t.x = 1 return t.x",
        &["nil"],
    );
}

#[test]
fn a_native_call_metamethod_gets_the_object_first() {
    returns(
        "local t = setmetatable({}, {__call = id}) local a, b, c = t(1, 2) return a == t, b, c",
        &["true", "1", "2"],
    );
}

#[test]
fn a_tail_call_goes_through_call_metamethods() {
    returns(
        "local t = setmetatable({}, {__call = id})
        local function f() return t(9) end
        local a, b = f()
        return a == t, b",
        &["true", "9"],
    );
    returns(
        "local t = setmetatable({}, {__call = function(self, x) return x + 1 end})
        local function f() return t(9) end
        return f()",
        &["10"],
    );
}

#[test]
fn fifteen_call_metamethods_reach_the_function_and_a_sixteenth_raises() {
    // PUC-Rio Lua 5.5.1 reaches the function through 15 objects, and stops at 16.
    returns(&call_chain(15), &["\"reached\""]);
    raises(&call_chain(16), Error::CallChain);
}

#[test]
fn calling_a_table_without_a_call_metamethod_raises_not_callable() {
    raises(
        "local t = setmetatable({}, {}) return t()",
        Error::NotCallable("table"),
    );
}

#[test]
fn the_host_calls_a_table_with_a_call_metamethod() {
    let mut state = State::new();
    let made = state
        .run("global callable = setmetatable({}, {__call = function(self, x) return x * 2 end})")
        .expect("the script runs");
    assert_eq!(made, Vec::<String>::new());
    let Value::Table(globals) = state.vm.globals() else {
        unreachable!("the globals are a table");
    };
    let heap = state.vm.heap_mut();
    let name = heap.create_string(b"callable").expect("a string");
    let callable = heap.table_get(globals, name).expect("a lookup");
    heap.release(name).expect("a release");
    let results = state.vm.call(callable, &[Value::Integer(21)]);
    assert_eq!(results, Ok(vec![Value::Integer(42)]));
    state.vm.heap_mut().release(callable).expect("a release");
}

#[test]
fn a_generic_for_calls_a_callable_iterator() {
    returns(
        "local it = setmetatable({}, {__call = function(self, state, control)
          if control < 3 then return control + 1 end
        end})
        local total = 0
        for v in it, nil, 0 do total = total + v end
        return total",
        &["6"],
    );
}

#[test]
fn native_operator_metamethods_give_their_first_result() {
    returns(
        "local t = setmetatable({}, {__add = id, __unm = id, __bnot = id, __len = id, __bor = id})
        return t + 1 == t, -t == t, ~t == t, #t == t, t | 3.5 == t, 3.5 | t",
        &["true", "true", "true", "true", "true", "3.5"],
    );
}

#[test]
fn an_operator_without_its_metamethod_keeps_its_error() {
    raises(
        "return setmetatable({}, {}) + 1",
        Error::Arithmetic("table"),
    );
    raises("return 1 | setmetatable({}, {})", Error::Bitwise("table"));
    raises("return -setmetatable({}, {})", Error::Arithmetic("table"));
    raises("return ~setmetatable({}, {})", Error::Bitwise("table"));
    raises("return #true", Error::Length("boolean"));
    raises(
        "return 1 < setmetatable({}, {})",
        Error::Compare {
            left: "number",
            right: "table",
        },
    );
    raises(
        "return \"10\" + setmetatable({}, {})",
        Error::StringArithmetic {
            event: "add",
            left: "string",
            right: "table",
        },
    );
    raises("return 2.5 | 1", Error::NoIntegerRepresentation);
}

#[test]
fn a_type_metatable_gives_every_value_of_its_type_metamethods() {
    returns(
        "setmetatable(0, {__index = {kind = \"number\"}, __len = function(a, b) return a * 2 end})
        local n = 5
        return n.kind, #n, (1.5).kind",
        &["\"number\"", "10", "\"number\""],
    );
    returns(
        "setmetatable(\"\", {__index = function(s, k) return k end, __len = function() return 0 end})
        local s = \"abc\"
        return s.upper, #s",
        &["\"upper\"", "3"],
    );
    returns(
        "setmetatable(id, {__index = {name = \"function\"}})
        setmetatable(nil, {__index = {name = \"nil\"}})
        setmetatable(true, {__newindex = id})
        local b = true
        b.x = 1
        return id.name, (nil).name",
        &["\"function\"", "\"nil\""],
    );
    raises(
        "setmetatable(0, {__index = {}}) setmetatable(0, nil) return (5).kind",
        Error::NotIndexable("number"),
    );
}

#[test]
fn equality_calls_either_table_s_metamethod_and_tests_its_result() {
    returns(
        "local a = {}
        local b = setmetatable({}, {__eq = function()
          return setmetatable({}, {__bool = function() return false end})
        end})
        return a == b, a != b",
        &["false", "true"],
    );
    returns(
        "local a = setmetatable({1}, {__eq = id}) return a == {}, {} == a",
        &["true", "false"],
    );
}

#[test]
fn ordering_and_membership_metamethods_may_be_native() {
    returns(
        "local t = setmetatable({}, {__lt = id, __le = id, __contains = id})
        return t < 1, t <= 2, 0 < t, 0 in t",
        &["true", "true", "false", "true"],
    );
}

#[test]
fn bool_must_return_a_boolean() {
    raises(
        "local t = setmetatable({}, {__bool = function() return 1 end}) if t then end",
        Error::BoolNotBoolean("number"),
    );
    raises(
        "local t = setmetatable({}, {__bool = id}) return not t",
        Error::BoolNotBoolean("table"),
    );
}

#[test]
fn bool_decides_not_and_or_and_and() {
    returns(
        "local f = setmetatable({}, {__bool = function() return false end})
        local x = f or \"other\"
        local y = f and \"and\"
        return not f, x, y == f",
        &["true", "\"other\"", "true"],
    );
}

#[test]
fn a_native_close_metamethod_runs_at_the_end_of_the_block() {
    returns(
        "do local c <close> = setmetatable({}, {__close = log}) end return 1",
        &["1"],
    );
    assert_eq!(logged(), ["table"]);
}

#[test]
fn a_close_metamethod_is_read_when_the_variable_closes() {
    raises(
        "local mt = {__close = id}
        do
          local c <close> = setmetatable({}, mt)
          mt.__close = nil
        end",
        Error::NotCallable("nil"),
    );
}

#[test]
fn a_return_keeps_its_values_while_its_variables_close() {
    returns(
        "local function f(...)
          local c <close> = setmetatable({}, {__close = function() end})
          return ...
        end
        return f(1, 2, 3)",
        &["1", "2", "3"],
    );
    returns(
        "local function below()
          local x = 7
          local c <close> = setmetatable({}, {__close = function() end})
          return x
        end
        local function above()
          local c <close> = setmetatable({}, {__close = function() end})
          local x = 8
          return x
        end
        return below(), above()",
        &["7", "8"],
    );
}

#[test]
fn an_error_forgets_the_open_close_variables() {
    let mut state = State::new();
    assert_eq!(
        state.run("do local c <close> = setmetatable({}, {__close = log}) fail() end"),
        Err(Error::NotIndexable("native"))
    );
    // A variable left open would be closed by this return, over whatever its slot holds now.
    assert_eq!(
        state.run("local a, b, c = 1, 2, 3 return c"),
        Ok(vec!["3".to_owned()])
    );
    assert_eq!(logged(), Vec::<String>::new());
}

#[test]
fn metamethods_that_call_themselves_stop_at_two_hundred() {
    raises(
        "local t = {} setmetatable(t, {__index = function(t, k) return t[k] end}) return t.x",
        Error::CStackOverflow,
    );
}

#[test]
fn an_error_in_a_metamethod_reaches_the_host_and_the_state_goes_on() {
    let mut state = State::new();
    assert_eq!(
        state.run(
            "local t = setmetatable({}, {__index = function() return nil + 1 end}) return t.x"
        ),
        Err(Error::Arithmetic("nil"))
    );
    assert_eq!(state.run("return 1"), Ok(vec!["1".to_owned()]));
}

#[test]
fn a_finalizer_runs_before_the_host_s_call_returns() {
    let mut state = State::new();
    let results = state.run(
        "local t = setmetatable({}, {__gc = function() log(\"finalized\") end})
        return 1",
    );
    assert_eq!(results, Ok(vec!["1".to_owned()]));
    assert_eq!(logged(), ["finalized"]);
}

#[test]
fn a_finalizer_runs_after_an_error() {
    let mut state = State::new();
    let results = state.run(
        "local t = setmetatable({}, {__gc = function() log(\"finalized\") end})
        fail()",
    );
    assert_eq!(results, Err(Error::NotIndexable("native")));
    assert_eq!(logged(), ["finalized"]);
}

#[test]
fn native_and_callable_finalizers_run_and_their_results_go() {
    let mut state = State::new();
    let results = state.run(
        "setmetatable({}, {__gc = log})
        local callable = setmetatable({}, {__call = function(self, o) log(\"called\") return 1, {} end})
        setmetatable({}, {__gc = callable})
        return 0",
    );
    assert_eq!(results, Ok(vec!["0".to_owned()]));
    assert_eq!(logged(), ["table", "called"]);
}

#[test]
fn a_table_marked_twice_is_finalized_once() {
    let mut state = State::new();
    let results = state.run(
        "local gc = {__gc = function() log(\"finalized\") end}
        local t = {}
        setmetatable(t, gc)
        setmetatable(t, gc)
        t = nil
        return 0",
    );
    assert_eq!(results, Ok(vec!["0".to_owned()]));
    assert_eq!(logged(), ["finalized"]);
}

#[test]
fn an_error_deep_in_a_finalizer_unwinds_its_frames_and_becomes_a_warning() {
    let mut state = State::new();
    let results = state.run(
        "setmetatable({}, {__gc = function()
          local function deep() return nil + 1 end
          return deep() + 1
        end})
        return 0",
    );
    assert_eq!(results, Ok(vec!["0".to_owned()]));
    assert_eq!(
        state.warnings(),
        // The chunk has no name, so its position shows as PUC-Rio shows an empty name.
        ["error in __gc ([string \"\"]:2: attempt to perform arithmetic on a nil value)"]
    );
}

#[test]
fn a_finalizer_at_the_nested_limit_becomes_a_warning() {
    let mut state = State::new();
    let results = state.run(
        "local victim = setmetatable({}, {__gc = function() log(\"never\") end})
        local depth = {n = 0}
        local t = {}
        setmetatable(t, {__index = function(t, k)
          nonlocal victim
          depth.n = depth.n + 1
          if depth.n == 200 then victim = nil end
          return t[k]
        end})
        return t.x",
    );
    assert_eq!(results, Err(Error::CStackOverflow));
    assert_eq!(state.warnings(), ["error in __gc (C stack overflow)"]);
    assert_eq!(logged(), Vec::<String>::new());
}

#[test]
fn marks_of_finalized_tables_make_room_for_new_ones() {
    let mut state = State::new();
    let source = "local gc = {__gc = function() end}
        for i = 0, 99 do setmetatable({}, gc) end
        return 0";
    state.run(source).expect("the script runs");
    let bytes = state.vm.heap().bytes();
    for _ in 0..10 {
        state.run(source).expect("the script runs");
    }
    // The list of marks drops the entries of tables already finalized instead of growing.
    assert_eq!(state.vm.heap().bytes(), bytes);
}

#[test]
fn dropping_a_state_finalizes_its_marked_tables_last_marked_first() {
    let mut state = State::new();
    state
        .run(
            "global kept = {}
            kept.a = setmetatable({}, {__gc = function() log(\"a\") end})
            kept.b = setmetatable({}, {__gc = function() log(\"b\") end})",
        )
        .expect("the script runs");
    let warnings = Rc::clone(&state.warnings);
    drop(state);
    assert_eq!(logged(), ["b", "a"]);
    assert_eq!(*warnings.borrow(), Vec::<String>::new());
}

#[test]
fn errors_in_metamethods_leave_no_nested_calls_behind() {
    let mut state = State::new();
    for _ in 0..250 {
        assert_eq!(
            state.run("local t = setmetatable({}, {__index = function() fail() end}) return t.x"),
            Err(Error::NotIndexable("native"))
        );
    }
    assert_eq!(
        state.run("local t = setmetatable({}, {__index = function(t, k) return k end}) return t.x"),
        Ok(vec!["\"x\"".to_owned()])
    );
}

#[test]
fn a_generic_for_closes_its_closing_value_when_it_ends_or_breaks() {
    returns(
        "local closer = setmetatable({}, {__close = log})
        local function it(s, c) if c < 2 then return c + 1 end end
        for v in it, nil, 0, closer do end
        for v in it, nil, 0, closer do break end
        return 1",
        &["1"],
    );
    assert_eq!(logged(), ["table", "table"]);
}
