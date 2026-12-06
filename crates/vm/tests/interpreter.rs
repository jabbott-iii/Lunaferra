//! Tests of the interpreter through the crate's public API: each compiles a Lunaferra source with
//! `lunaferra-compiler`, runs it in a `Vm`, and checks the values it returns, the error it raises,
//! or the bytes the state counts. Calls, returns, multiple results, varargs, named vararg tables,
//! tail calls, closures, globals, tables, loops, `<close>` variables, and the errors of each.

use std::cell::Cell;
use std::rc::Rc;

use lunaferra_bytecode::{Instruction, Prototype};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Handle, NativeCall, NativeFunction, Value, Vm};

/// Compiles `source` into its main prototype.
fn compiled(source: &str) -> Prototype {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source parses");
    compile(bytes, &lexed, &tree).expect("the source compiles")
}

/// Returns the handle of the table `value` holds.
fn table_of(value: Value) -> Handle {
    match value {
        Value::Table(handle) => handle,
        other => panic!("{other:?} isn't a table"),
    }
}

/// Sets the global `name` to `value`, a counted reference the table of globals takes a copy of.
fn set_global(vm: &mut Vm, name: &str, value: Value) {
    let globals = table_of(vm.globals());
    let heap = vm.heap_mut();
    let key = heap.create_string(name.as_bytes()).expect("a string");
    heap.table_set(globals, key, value).expect("a store");
    heap.release(key).expect("a release");
}

/// Returns the global `name`, as a counted reference the caller owns.
fn global(vm: &mut Vm, name: &str) -> Value {
    let globals = table_of(vm.globals());
    let heap = vm.heap_mut();
    let key = heap.create_string(name.as_bytes()).expect("a string");
    let value = heap.table_get(globals, key).expect("a lookup");
    heap.release(key).expect("a release");
    value
}

/// Returns `t[#t] := v` for a table `t` and a value `v`, as a native function: it appends.
fn append(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [Value::Table(table), value] = *call.arguments() else {
        return Err(Error::NotIndexable("non-table"));
    };
    let heap = call.heap();
    let length = heap.table_length(table)?;
    heap.table_set(table, Value::Integer(length), value)
}

/// Returns `more` and `n - 1` when `n` is above 0, and `done` and `n - 1` otherwise, for the
/// arguments `n`, `more`, and `done`: one step of a countdown.
fn step(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [Value::Integer(n), more, done] = *call.arguments() else {
        return Err(Error::NotCallable("step"));
    };
    let next = if n > 0 { more } else { done };
    call.heap().increment(next)?;
    call.push(next)?;
    call.push(Value::Integer(n - 1))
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

/// Returns the integers 0 to `n - 1`, for its argument `n`.
fn many(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [Value::Integer(n)] = *call.arguments() else {
        return Err(Error::NotCallable("many"));
    };
    (0..n).try_for_each(|index| call.push(Value::Integer(index)))
}

/// Raises an error.
fn fail(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::NotIndexable("native"))
}

/// Returns the entry after its second argument in the table that is its first, as `next` does.
fn next(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [Value::Table(table), key] = *call.arguments() else {
        return Err(Error::NotIndexable("next"));
    };
    match call.heap().table_next(table, key)? {
        Some((key, value)) => call.push(key).and(call.push(value)),
        None => call.push(Value::Nil),
    }
}

/// The native functions the tests' scripts call by name.
const NATIVES: [(&str, NativeFunction); 6] = [
    ("append", append),
    ("step", step),
    ("id", id),
    ("many", many),
    ("fail", fail),
    ("next", next),
];

/// Returns a state with seed 0 whose globals hold the tests' native functions.
fn state() -> Vm {
    let mut vm = Vm::with_seed(0).expect("a state");
    for (name, function) in NATIVES {
        let native = vm.heap_mut().create_native(function).expect("a native");
        set_global(&mut vm, name, native);
        vm.heap_mut().release(native).expect("a release");
    }
    vm
}

/// Loads `source` in `vm`, calls it, and returns its results, as counted references the caller
/// owns, or the kind of the error it raised, without the position the interpreter adds, which
/// `tests/errors.rs` checks (ADR-0051).
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<Value>, Error> {
    let chunk = vm.load(compiled(source)).expect("the chunk loads");
    let results = vm.call(chunk, &[]).map_err(|error| error.kind().clone());
    vm.heap_mut().release(chunk).expect("a release");
    results
}

/// Describes `value` for a test to compare: a string in quotes, a number or a boolean as Lua
/// writes it, and the type of anything else.
fn describe(vm: &Vm, value: Value) -> String {
    match value {
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::Float(value) => format!("{value:?}"),
        Value::String(handle) => format!(
            "{:?}",
            String::from_utf8_lossy(vm.heap().string_bytes(handle).expect("a string"))
        ),
        other => other.type_name().to_owned(),
    }
}

/// Describes `values`, and releases them.
fn described(vm: &mut Vm, values: Vec<Value>) -> Vec<String> {
    let described = values.iter().map(|&value| describe(vm, value)).collect();
    for value in values {
        vm.heap_mut().release(value).expect("a release");
    }
    described
}

/// Runs `source` in a new state and returns its results described.
fn run(source: &str) -> Result<Vec<String>, Error> {
    let mut vm = state();
    run_in(&mut vm, source).map(|values| described(&mut vm, values))
}

/// Runs `source` in a new state and returns the values at 0 to `#t - 1` of the table it returns.
fn sequence(source: &str) -> Vec<String> {
    let mut vm = state();
    let results = run_in(&mut vm, source).expect("the script runs");
    let table = table_of(results[0]);
    let heap = vm.heap_mut();
    let length = heap.table_length(table).expect("a length");
    let values: Vec<Value> = (0..length)
        .map(|index| {
            heap.table_get(table, Value::Integer(index))
                .expect("a value")
        })
        .collect();
    let described = described(&mut vm, values);
    described_release(&mut vm, results);
    described
}

/// Releases `values`.
fn described_release(vm: &mut Vm, values: Vec<Value>) {
    for value in values {
        vm.heap_mut().release(value).expect("a release");
    }
}

/// Returns the strings `values` give.
fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|&value| value.to_owned()).collect()
}

/// Checks that `source` returns the values `expected` describes.
#[track_caller]
fn returns(source: &str, expected: &[&str]) {
    assert_eq!(run(source), Ok(strings(expected)), "{source}");
}

/// Checks that `source` raises `error`.
#[track_caller]
fn raises(source: &str, error: Error) {
    assert_eq!(run(source), Err(error), "{source}");
}

#[test]
fn a_chunk_returns_its_values() {
    returns(
        r#"return 1, 2.5, "x", true, false, nil"#,
        &["1", "2.5", "\"x\"", "true", "false", "nil"],
    );
    returns("return", &[]);
    returns("local x = 1", &[]);
    // An integer too large for `LOADI` is a constant.
    returns("return 1000000, -1000000", &["1000000", "-1000000"]);
}

#[test]
fn lfalseskip_puts_false_and_skips_the_next_instruction() {
    // The compiler emits `LFALSESKIP` only for a comparison used as a value, which can't run until
    // M2.9, so the test builds the code by hand.
    let mut prototype = Prototype::default();
    prototype.code = [
        Instruction::LoadTrue { dst: 0 },
        Instruction::LFalseSkip { dst: 0 },
        Instruction::LoadTrue { dst: 0 },
        Instruction::Return1 { src: 0 },
    ]
    .map(Instruction::encode)
    .to_vec();
    prototype.max_registers = 1;
    let mut vm = state();
    let function = vm.load(prototype).expect("the prototype loads");
    assert_eq!(vm.call(function, &[]), Ok(vec![Value::Boolean(false)]));
}

#[test]
fn a_state_made_without_a_seed_takes_a_random_one() {
    let (first, second) = (Vm::new().expect("a state"), Vm::new().expect("a state"));
    assert_ne!(first.heap().seed(), second.heap().seed());
    let mut vm = Vm::new().expect("a state");
    assert_eq!(run_in(&mut vm, "return 3"), Ok(vec![Value::Integer(3)]));
}

#[test]
fn a_call_passes_its_arguments_and_returns_its_results() {
    returns(
        "local function swap(a, b) return b, a end return swap(1, 2)",
        &["2", "1"],
    );
    returns("local function f() end return f()", &[]);
    returns("local function f(a) return a end return f(7)", &["7"]);
}

#[test]
fn missing_arguments_are_nil_and_extra_ones_are_dropped() {
    returns(
        "local function f(a, b) return a, b end return f(1), f(1, 2, 3)",
        &["1", "1", "2"],
    );
    returns(
        "local function f(a, b) return a, b end return f()",
        &["nil", "nil"],
    );
}

#[test]
fn results_are_adjusted_to_what_the_caller_keeps() {
    returns(
        "local function three() return 1, 2, 3 end \
         local a, b, c, d = three() \
         return d, c, (three())",
        &["nil", "3", "1"],
    );
}

#[test]
fn every_result_of_a_last_call_passes_on() {
    returns(
        "local function three() return 1, 2, 3 end \
         local function pack(...) return ... end \
         return pack(0, three())",
        &["0", "1", "2", "3"],
    );
    returns(
        "local function three() return 1, 2, 3 end \
         local t = {three(), three()} \
         return t[0], t[1], t[2], t[3], t[4]",
        &["1", "1", "2", "3", "nil"],
    );
}

#[test]
fn varargs_are_the_extra_arguments() {
    returns(
        "local function f(a, ...) return ... end return f(1, 2, nil, 4)",
        &["2", "nil", "4"],
    );
    returns("local function f(a, ...) return ... end return f()", &[]);
    returns(
        "local function f(...) local x, y = ... return y, x end return f(1, 2)",
        &["2", "1"],
    );
    returns(
        "local function f(...) local a, b, c = ... return c end return f(1)",
        &["nil"],
    );
    returns(
        "local function f(a, b, ...) return a, b, ... end return f(1, 2, 3)",
        &["1", "2", "3"],
    );
}

#[test]
fn a_named_vararg_table_holds_the_extra_arguments_from_0() {
    returns(
        "local function f(...args) return args[0], args[2], args.n end return f(10, 20, 30)",
        &["10", "30", "3"],
    );
    returns(
        "local function f(...args) return args[0], args.n end return f()",
        &["nil", "0"],
    );
    returns(
        "local function f(a, ...rest) return a, rest[0], rest.n end return f(1, 2)",
        &["1", "2", "1"],
    );
}

#[test]
fn dots_read_the_named_vararg_table() {
    returns(
        r#"local function f(...t) t[0] = "x" return ... end return f(1, 2)"#,
        &["\"x\"", "2"],
    );
    returns(
        "local function f(...t) local a, b, c = ... return c, b, a end return f(1, 2)",
        &["nil", "2", "1"],
    );
}

#[test]
fn the_field_n_sets_how_many_values_dots_gives() {
    returns(
        "local function f(...t) t.n = 1 return ... end return f(1, 2)",
        &["1"],
    );
    returns(
        "local function f(...t) t.n = 4 return ... end return f(1, 2)",
        &["1", "2", "nil", "nil"],
    );
    returns(
        "local function f(...t) t.n = 0 return ... end return f(1, 2)",
        &[],
    );
}

#[test]
fn a_field_n_that_isnt_a_count_is_an_error() {
    for n in ["-1", "2.0", "\"2\"", "nil", "1073741824", "{}"] {
        raises(
            &format!("local function f(...t) t.n = {n} return ... end return f(1, 2)"),
            Error::VarargCount,
        );
    }
    // The largest count is a count, but more values than the stack holds.
    raises(
        "local function f(...t) t.n = 1073741823 return ... end return f(1, 2)",
        Error::StackOverflow,
    );
    returns(
        "local function f(...t) t.n = 1073741823 local a, b = ... return b end return f(1, 2)",
        &["2"],
    );
}

/// A loop of `n` tail calls: `loop` counts down with the native `step`, which returns `loop`
/// itself until the count reaches 0, then `finish`.
fn tail_calls(n: u32) -> String {
    format!(
        r#"local function finish(n) return "done", n end
        local function loop(n)
          local f, m = step(n, loop, finish)
          return f(m)
        end
        return loop({n})"#
    )
}

/// Runs `source` in a new state, and returns its results described and the bytes the state
/// counts once they and the chunk are released.
fn bytes_after(source: &str) -> (Vec<String>, u64) {
    let mut vm = state();
    let results = run_in(&mut vm, source).expect("the script runs");
    let described = described(&mut vm, results);
    (described, vm.heap().bytes())
}

#[test]
fn ten_million_tail_calls_in_a_loop_use_the_stack_of_one() {
    let (results, bytes) = bytes_after(&tail_calls(10_000_000));
    assert_eq!(results, ["\"done\"", "-1"]);
    // The register stack and the list of frames grow, and keep their capacity, so a run's bytes
    // show the deepest it went. A loop of one tail call goes as deep.
    let (_, one) = bytes_after(&tail_calls(1));
    assert_eq!(bytes, one);
    // The same loop without tail calls goes deeper, and the bytes show it.
    let (_, nested) = bytes_after(
        r#"local function finish(n) return "done", n end
        local function loop(n)
          local f, m = step(n, loop, finish)
          local a, b = f(m)
          return a, b
        end
        return loop(1000)"#,
    );
    assert!(nested > one, "{nested} isn't more than {one}");
}

#[test]
fn a_tail_call_of_a_native_function_returns_its_results() {
    returns(
        "local function f(...) return id(...) end return f(1, 2)",
        &["1", "2"],
    );
    returns(
        "local function f(...) return id(...) end local a = f(1, 2) return a",
        &["1"],
    );
}

#[test]
fn a_tail_call_returns_to_the_caller_of_its_caller() {
    returns(
        "local function three() return 1, 2, 3 end \
         local function f() return three() end \
         local a = f() \
         return a, f()",
        &["1", "1", "2", "3"],
    );
    // A vararg function's frame starts above its arguments, and its results still go to the slot
    // of its function.
    returns(
        "local function three(...) return ... end \
         local function f(...) return three(...) end \
         local a, b = f(1, 2, 3) \
         return b, a",
        &["2", "1"],
    );
}

#[test]
fn the_host_calls_a_native_function() {
    let mut vm = state();
    let native = global(&mut vm, "id");
    let results = vm
        .call(native, &[Value::Integer(4), Value::Boolean(false)])
        .expect("the call returns");
    assert_eq!(results, [Value::Integer(4), Value::Boolean(false)]);
    vm.heap_mut().release(native).expect("a release");
}

#[test]
fn a_native_function_s_error_stops_the_script() {
    raises("fail() return 1", Error::NotIndexable("native"));
    raises("return fail()", Error::NotIndexable("native"));
    let mut vm = state();
    assert_eq!(
        run_in(&mut vm, "local t = {} fail()"),
        Err(Error::NotIndexable("native"))
    );
    // The state runs the next call as if the failed one never happened.
    assert_eq!(run_in(&mut vm, "return 5"), Ok(vec![Value::Integer(5)]));
}

#[test]
fn a_native_closure_keeps_what_it_captures_until_it_is_freed() {
    let mut vm = state();
    let calls = Rc::new(Cell::new(0));
    let counted = Rc::clone(&calls);
    let native = vm
        .heap_mut()
        .create_native_closure(move |call| {
            counted.set(counted.get() + 1);
            call.push(Value::Integer(counted.get()))
        })
        .expect("a native");
    set_global(&mut vm, "count", native);
    vm.heap_mut().release(native).expect("a release");
    assert_eq!(
        run_in(&mut vm, "count() return count(), count()"),
        Ok(vec![Value::Integer(2), Value::Integer(3)])
    );
    assert_eq!((calls.get(), Rc::strong_count(&calls)), (3, 2));
    // Freeing the native function drops its closure, and with it what the closure captured.
    assert_eq!(run_in(&mut vm, "global count count = nil"), Ok(Vec::new()));
    assert_eq!(Rc::strong_count(&calls), 1);
}

#[test]
fn a_native_function_returns_any_number_of_results() {
    let mut vm = state();
    let results = run_in(&mut vm, "return many(300)").expect("the script runs");
    assert_eq!(results, (0..300).map(Value::Integer).collect::<Vec<_>>());
    // A constructor stores every one, growing its array part to hold them.
    assert_eq!(
        run("local t = {many(300)} return t[0], t[299], t[300]"),
        Ok(strings(&["0", "299", "nil"]))
    );
    raises("return many(1000001)", Error::StackOverflow);
}

#[test]
fn a_closure_shares_a_local_with_the_function_that_made_it() {
    returns(
        r#"local x = "a"
        local function get() return x end
        local function set(v) nonlocal x x = v end
        set("b")
        return get(), x"#,
        &["\"b\"", "\"b\""],
    );
}

#[test]
fn a_closure_keeps_its_local_after_the_call_that_made_it_returns() {
    returns(
        "local function make(v) \
           return function() return v end, function(w) nonlocal v v = w end \
         end \
         local get, set = make(1) \
         set(2) \
         local other = make(3) \
         return get(), other()",
        &["2", "3"],
    );
}

#[test]
fn each_pass_of_a_loop_has_a_local_of_its_own() {
    returns(
        "local fs = {} \
         for i = 0, 3 do fs[i] = function() return i end end \
         return fs[0](), fs[1](), fs[2]()",
        &["0", "1", "2"],
    );
}

#[test]
fn a_nested_closure_takes_an_upvalue_from_the_closure_around_it() {
    returns(
        "local x = 1 \
         local function outer() return function() return x end end \
         x = 5 \
         return outer()()",
        &["5"],
    );
}

#[test]
fn a_self_recursive_function_names_the_running_closure() {
    let mut vm = state();
    let results =
        run_in(&mut vm, "local function f() return f end return f, f()").expect("the script runs");
    assert!(matches!(results[0], Value::Function(_)));
    assert_eq!(results[0], results[1]);
    described_release(&mut vm, results);
}

#[test]
fn a_new_closure_takes_a_new_cell_after_the_old_one_is_freed() {
    // The first closure is freed once its call returns, and its cell with it, so the second
    // closure gets a new cell for the same local.
    returns(
        "local x = 1 \
         local a = (function() return x end)() \
         local h = function() return x end \
         x = 2 \
         return a, h()",
        &["1", "2"],
    );
}

#[test]
fn globals_are_fields_of_the_table_of_globals() {
    let mut vm = state();
    let results = run_in(&mut vm, r#"global g g = "set" return g"#).expect("the script runs");
    assert_eq!(described(&mut vm, results), ["\"set\""]);
    let value = global(&mut vm, "g");
    assert_eq!(describe(&vm, value), "\"set\"");
    vm.heap_mut().release(value).expect("a release");

    set_global(&mut vm, "answer", Value::Integer(42));
    assert_eq!(
        run_in(&mut vm, "return answer"),
        Ok(vec![Value::Integer(42)])
    );
}

#[test]
fn a_global_declaration_replaces_no_global_with_a_value() {
    returns("global x = 2 return x", &["2"]);
    let mut vm = state();
    set_global(&mut vm, "x", Value::Integer(1));
    assert_eq!(
        run_in(&mut vm, "global x = 2 return x"),
        Err(Error::GlobalAlreadyDefined(Box::from("x")))
    );
    assert_eq!(
        run_in(&mut vm, "global function x() end"),
        Err(Error::GlobalAlreadyDefined(Box::from("x")))
    );
}

#[test]
fn a_function_wide_local_read_before_assignment_is_an_error() {
    raises(
        "local function f() return total end local before = f() total = 1",
        Error::ReadBeforeAssignment(Box::from("total")),
    );
    returns(
        "local function f() return total end total = 1 return f()",
        &["1"],
    );
}

#[test]
fn a_constructor_puts_its_positional_fields_from_0() {
    returns(
        r#"local t = {10, 20, 30, x = "y"} return t[0], t[2], t.x, t[3]"#,
        &["10", "30", "\"y\"", "nil"],
    );
    let fields = (1..=300).map(|n| n.to_string()).collect::<Vec<_>>();
    returns(
        &format!(
            "local t = {{{}}} return t[0], t[254], t[255], t[299], t[300]",
            fields.join(", ")
        ),
        &["1", "255", "256", "300", "nil"],
    );
}

#[test]
fn fields_and_methods_index_tables() {
    returns(
        r#"local obj = {name = "n"}
        function obj.get(self) return self.name end
        function obj:set(v) self.name = v end
        obj:set("m")
        local key = "copy"
        obj[key] = obj.name
        return obj:get(), obj[key]"#,
        &["\"m\"", "\"m\""],
    );
}

#[test]
fn indexing_a_value_that_isnt_a_table_is_an_error() {
    raises("local x = 1 return x.y", Error::NotIndexable("number"));
    raises("local x return x[1]", Error::NotIndexable("nil"));
    raises(r#"local s = "s" s.y = 1"#, Error::NotIndexable("string"));
    raises("local b = true b[0] = 1", Error::NotIndexable("boolean"));
    raises(
        "local function f() end local k = 1 f[k] = 1",
        Error::NotIndexable("function"),
    );
    raises("local t = {} local k t[k] = 1", Error::IndexIsNil);
}

#[test]
fn calling_a_value_that_isnt_a_function_is_an_error() {
    raises("local x return x()", Error::NotCallable("nil"));
    raises("local x = {} x() return 1", Error::NotCallable("table"));
    let mut vm = state();
    assert_eq!(
        vm.call(Value::Integer(1), &[]),
        Err(Error::NotCallable("number"))
    );
}

#[test]
fn unbounded_recursion_overflows_the_stack() {
    let mut vm = state();
    assert_eq!(
        run_in(&mut vm, "local function f() f() end f()"),
        Err(Error::StackOverflow)
    );
    assert_eq!(run_in(&mut vm, "return 1"), Ok(vec![Value::Integer(1)]));
}

#[test]
fn an_error_closes_the_cells_of_the_frames_it_leaves() {
    let mut vm = state();
    assert_eq!(
        run_in(
            &mut vm,
            r#"global keep
            local x = "before"
            keep = function() return x end
            x = "after"
            local boom
            boom()"#,
        ),
        Err(Error::NotCallable("nil"))
    );
    let keep = global(&mut vm, "keep");
    let results = vm.call(keep, &[]).expect("the call returns");
    assert_eq!(described(&mut vm, results), ["\"after\""]);
    vm.heap_mut().release(keep).expect("a release");
}

#[test]
fn a_numeric_for_visits_a_half_open_range() {
    assert_eq!(
        sequence(
            "local seen = {} \
             for i = 0, 3 do append(seen, i) end \
             for i = 3, 0, -1 do append(seen, i) end \
             for i = 0.0, 1, 0.5 do append(seen, i) end \
             for i = 1, 1 do append(seen, i) end \
             return seen"
        ),
        ["0", "1", "2", "3", "2", "1", "0.0", "0.5"]
    );
}

#[test]
fn a_numeric_for_raises_puc_rio_s_errors() {
    raises(
        r#"for i = "1", 2 do end"#,
        Error::ForNotNumber {
            what: "initial value",
            got: "string",
        },
    );
    raises(
        "for i = 1, {} do end",
        Error::ForNotNumber {
            what: "limit",
            got: "table",
        },
    );
    raises("for i = 1, 2, 0 do end", Error::ForStepZero);
}

#[test]
fn a_generic_for_calls_its_iterator_until_it_gives_nil() {
    assert_eq!(
        sequence(
            r#"local links = {start = "a", a = "b", b = "c"}
            local function follow(links, at) return links[at] end
            local seen = {}
            for value in follow, links, "start" do append(seen, value) end
            return seen"#
        ),
        ["\"a\"", "\"b\"", "\"c\""]
    );
    assert_eq!(
        sequence(
            "local seen = {} \
             for k, v in next, {10, 20} do append(seen, k) append(seen, v) end \
             return seen"
        ),
        ["0", "10", "1", "20"]
    );
}

#[test]
fn a_generic_for_s_closing_value_must_be_nil_or_false() {
    returns(
        r#"for v in next, {}, nil, false do end return "ok""#,
        &["\"ok\""],
    );
    raises(
        "for v in next, {}, nil, 1 do end",
        Error::NonClosable(Box::from("(for state)")),
    );
}

#[test]
fn a_close_variable_must_hold_nil_or_false() {
    returns(
        r#"local x <close> = nil local y <close> = false return "ok""#,
        &["\"ok\""],
    );
    raises(
        "do local a = 1 end local b <close> = 2",
        Error::NonClosable(Box::from("b")),
    );
}

#[test]
fn jumps_run_without_tests() {
    returns(
        r#"goto done do return "missed" end ::done:: return "jumped""#,
        &["\"jumped\""],
    );
    returns(
        r#"while true do break end repeat local x = 1 until true return "left""#,
        &["\"left\""],
    );
    returns(
        "local fs = {} \
         for i = 0, 10 do fs[i] = function() return i end break end \
         return fs[0]()",
        &["0"],
    );
}

#[test]
fn a_field_with_a_spec_is_formatted_by_its_spec() {
    // M3.4 runs `FORMAT`, which raised `Error::NotRunYet` before it (ADR-0047, ADR-0061).
    returns(r#"local a = 1 return f"{a:>3}""#, &["\"  1\""]);
}

#[test]
fn the_work_later_tasks_build_is_not_run_yet() {
    // The text of a list or a tuple comes in M3.15 (ADR-0054). M2.18 runs the instructions of
    // lists and tuples.
    for (source, what) in [
        (r#"local xs = [1] return f"{xs}""#, "tostring of a list"),
        (r#"local t = (1,) return f"{t!r}""#, "tostring of a tuple"),
    ] {
        raises(source, Error::NotRunYet(what));
    }
}

#[test]
fn an_f_string_names_a_table_or_a_function_by_its_object_id() {
    // M2.13 gives each object its ID the first time its text is asked for (ADR-0019). Since M3.4,
    // each field is written when it is evaluated, from left to right, so `t` is asked first and
    // gets ID 1 (ADR-0061).
    returns(
        r#"local t = {} local function g() end return f"{t} {g!r} {t} {id}""#,
        &["\"table: #1 function: #2 table: #1 function: #3\""],
    );
}

#[test]
fn a_run_frees_everything_it_made() {
    let source = r#"local function make(v) return function() return v end end
        local t = {make("a long string that the heap doesn't intern, at 41 bytes"), make(2)}
        local s <close> = nil
        for i = 0, 3 do t[i] = make(i) end
        return t[0]()"#;
    let mut vm = state();
    // The first run grows the stack, which keeps its capacity.
    let first = run_in(&mut vm, source).expect("the script runs");
    described_release(&mut vm, first);
    let bytes = vm.heap().bytes();
    let second = run_in(&mut vm, source).expect("the script runs");
    described_release(&mut vm, second);
    assert_eq!(vm.heap().bytes(), bytes);
}

#[test]
fn loading_a_chunk_counts_its_prototypes_and_releasing_it_frees_them() {
    let mut vm = state();
    let before = vm.heap().bytes();
    let chunk = vm
        .load(compiled("local function f(...) return ... end return f"))
        .expect("the chunk loads");
    assert!(vm.heap().bytes() > before);
    vm.heap_mut().release(chunk).expect("a release");
    assert_eq!(vm.heap().bytes(), before);
}
