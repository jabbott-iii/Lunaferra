//! Errors as values and protected calls (ADR-0051): the kind, position, and variable of each
//! runtime error, the values `error` raises, what `pcall` and `xpcall` catch and what passes
//! through them, message handlers, `__close` when an error leaves a block, and the limits on
//! nested protected calls and handlers. `tests/conformance/errors.lua`, which the conformance
//! runner in `crates/lunaferra/tests/conformance.rs` runs, compares the messages with PUC-Rio
//! Lua 5.5.1's; these tests check the API and the edges a script can't print.

use std::cell::Cell;
use std::sync::Arc;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{
    Arenas, ByteRange, Error, Handle, NativeCall, NativeFunction, Position, RuntimeError, Value,
    Variable, VariableKind, Vm,
};

thread_local! {
    /// The number of times a test's native function ran. Each test runs on a thread of its own.
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Pushes copies of `values` as the call's results.
fn push_all(call: &mut NativeCall<'_>, values: &[Value]) -> Result<(), Error> {
    values.iter().try_for_each(|&value| {
        call.heap().increment(value)?;
        call.push(value)
    })
}

/// Calls its first argument with the others in a protected call, as `pcall` does.
fn pcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    push_all(call, &arguments)?;
    call.protected_call(None)
}

/// Calls its first argument with the arguments after its second in a protected call whose message
/// handler is its second, as `xpcall` does.
fn xpcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let handler = argument(call, 1);
    push_all(call, &arguments[..arguments.len().min(1)])?;
    push_all(call, arguments.get(2..).unwrap_or(&[]))?;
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

/// Counts a call, and returns nothing.
fn count(_: &mut NativeCall<'_>) -> Result<(), Error> {
    COUNT.with(|count| count.set(count.get() + 1));
    Ok(())
}

/// Returns `next`'s error for a key the table doesn't hold.
fn next_fails(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::InvalidKeyToNext)
}

/// Returns an internal error.
fn breaks(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::InvalidCode)
}

/// Returns a refused allocation.
fn exhausts(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Err(Error::OutOfMemory)
}

/// Returns the position of the Lua function at the level its argument gives, as `chunk:line`, or
/// `nil` when there is none.
fn position(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let Value::Integer(level) = argument(call, 0) else {
        return Err(Error::NotIndexable("no level"));
    };
    let level = usize::try_from(level).expect("a level fits");
    match call.position(level) {
        Some(position) => {
            let text = call.heap().create_string(position.to_string().as_bytes())?;
            call.push(text)
        }
        None => call.push(Value::Nil),
    }
}

/// The native functions every test's state has as globals.
const NATIVES: [(&str, NativeFunction); 10] = [
    ("pcall", pcall),
    ("xpcall", xpcall),
    ("error", error),
    ("setmetatable", setmetatable),
    ("count", count),
    ("next_fails", next_fails),
    ("breaks", breaks),
    ("exhausts", exhausts),
    ("position", position),
    ("print", count),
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

/// Describes `value`: a string's text, or a number, a boolean, or `nil` as Lua writes it, or the
/// type of any other value.
fn describe(vm: &Vm, value: Value) -> String {
    match value {
        Value::String(handle) => {
            String::from_utf8_lossy(vm.heap().string_bytes(handle).expect("a string's bytes"))
                .into_owned()
        }
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::Integer(_) | Value::Float(_) => value.to_number_text().expect("a number's text"),
        other => other.type_name().to_owned(),
    }
}

/// Runs `source` in `vm`, and returns its results described, or the error it raised.
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<String>, Error> {
    let chunk = load(vm, source);
    let results = vm.call(chunk, &[]);
    vm.heap_mut().release(chunk).expect("a release");
    results.map(|values| {
        let described = values.iter().map(|&value| describe(vm, value)).collect();
        for value in values {
            vm.heap_mut().release(value).expect("a release");
        }
        described
    })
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

/// Returns the span of `text`, which occurs once in `source`.
fn span_of(source: &str, text: &str) -> ByteRange {
    let start = source.find(text).expect("the text is in the source");
    assert_eq!(source.rfind(text), Some(start), "{text} occurs once");
    let offset = |at: usize| u32::try_from(at).expect("a test's source is short");
    ByteRange {
        start: offset(start),
        end: offset(start + text.len()),
    }
}

/// Returns a runtime error of kind `kind` raised at `line` of `test.lua`, at `span`, naming
/// `variable`.
fn at(line: u32, span: ByteRange, kind: Error, variable: Option<(VariableKind, &str)>) -> Error {
    Error::Runtime(Box::new(RuntimeError::new(
        kind,
        Some(Position::new(b"@test.lua", Some(line)).with_span(Some(span))),
        variable.map(|(kind, name)| Variable::new(kind, name)),
    )))
}

#[test]
fn a_runtime_error_carries_its_kind_position_and_variable() {
    let source = "local x = 1\nlocal t\nreturn t.field";
    let error = run(source).unwrap_err();
    // A local the instruction reads in place has no instruction of its own, so the span is the
    // whole failing expression's (ADR-0056).
    assert_eq!(
        error,
        at(
            3,
            span_of(source, "t.field"),
            Error::NotIndexable("nil"),
            Some((VariableKind::Local, "t"))
        )
    );
    assert_eq!(error.kind(), &Error::NotIndexable("nil"));
    assert_eq!(
        error.to_string(),
        "test.lua:3: attempt to index a nil value (local 't')"
    );
}

#[test]
fn each_kind_of_name_is_found_as_puc_rio_finds_it() {
    let cases = [
        (
            "return missing.x",
            Error::NotIndexable("nil"),
            Some((VariableKind::Global, "missing")),
        ),
        (
            "local up\nreturn (function() return up.x end)()",
            Error::NotIndexable("nil"),
            Some((VariableKind::Upvalue, "up")),
        ),
        (
            "local t = {}\nreturn t.a.b",
            Error::NotIndexable("nil"),
            Some((VariableKind::Field, "a")),
        ),
        (
            "local o = {}\no:draw()",
            Error::NotCallable("nil"),
            Some((VariableKind::Method, "draw")),
        ),
        (
            "(\"lit\")()",
            Error::NotCallable("string"),
            Some((VariableKind::Constant, "lit")),
        ),
        (
            "local a = {}\nreturn a[0].x",
            Error::NotIndexable("nil"),
            Some((VariableKind::Field, "integer index")),
        ),
        (
            "local a, k = {}, \"k\"\na[k]()",
            Error::NotCallable("nil"),
            Some((VariableKind::Field, "?")),
        ),
        (
            "for x in 5 do end",
            Error::NotCallable("number"),
            Some((VariableKind::ForIterator, "for iterator")),
        ),
    ];
    for (source, kind, variable) in cases {
        let error = run(source).unwrap_err();
        let Error::Runtime(runtime) = &error else {
            panic!("{source}: {error:?} has no context");
        };
        assert_eq!(runtime.kind, kind, "{source}");
        assert_eq!(
            runtime.variable,
            variable.map(|(kind, name)| Variable::new(kind, name)),
            "{source}"
        );
    }
}

#[test]
fn an_upvalue_read_with_a_constant_key_is_named_as_an_upvalue() {
    assert_eq!(
        run("local up\nreturn (function() return up.x end)()")
            .unwrap_err()
            .to_string(),
        "test.lua:2: attempt to index a nil value (upvalue 'up')"
    );
    assert_eq!(
        run("local up\n(function() up.x = 1 end)()")
            .unwrap_err()
            .to_string(),
        "test.lua:2: attempt to index a nil value (upvalue 'up')"
    );
}

#[test]
fn a_value_an_index_metamethod_led_to_is_not_named() {
    let read = "local t = setmetatable({}, {__index = 7})\nreturn t.x";
    assert_eq!(
        run(read).unwrap_err(),
        at(2, span_of(read, "t.x"), Error::NotIndexable("number"), None)
    );
    let store = "local t = setmetatable({}, {__newindex = 7})\nt.x = 1";
    assert_eq!(
        run(store).unwrap_err(),
        at(
            2,
            span_of(store, "t.x"),
            Error::NotIndexable("number"),
            None
        )
    );
}

#[test]
fn lunaferra_s_own_operator_errors_name_their_operand() {
    let cases = [
        (
            "local c = 2\nreturn 1 in c",
            "test.lua:2: attempt to test membership in a number value (local 'c')",
        ),
        (
            "local f = 3.0\nreturn f | 1",
            "test.lua:2: attempt to perform bitwise operation on a float value (local 'f')",
        ),
        (
            "local i, f = 1, 3.0\nreturn i | f",
            "test.lua:2: attempt to perform bitwise operation on a float value (local 'f')",
        ),
        (
            "local s = {}\nreturn +s",
            "test.lua:2: attempt to perform arithmetic on a table value (local 's')",
        ),
        (
            "local u = 2.0\nreturn ~u",
            "test.lua:2: attempt to perform bitwise operation on a float value (local 'u')",
        ),
        // The operand at fault is a constant, which no variable names.
        (
            "local a = 1\nreturn a | 2.5",
            "test.lua:2: number has no integer representation",
        ),
        (
            "local a = 1\nreturn a | 2.0",
            "test.lua:2: attempt to perform bitwise operation on a float value",
        ),
        // The messages that don't end with an operand's type name none.
        (
            "local k = 1\nreturn k in \"abc\"",
            "test.lua:2: attempt to test membership of a number value in a string",
        ),
        (
            "local xs = [1]\nreturn xs[5]",
            "test.lua:2: list index out of range",
        ),
        (
            "local a = 1\nreturn a // 0",
            "test.lua:2: attempt to divide by zero",
        ),
    ];
    for (source, message) in cases {
        assert_eq!(run(source).unwrap_err().to_string(), message, "{source}");
    }
}

#[test]
fn a_metamethod_that_is_not_callable_is_named_by_its_event() {
    let cases = [
        ("__sub", "return t - 1", "sub"),
        ("__mul", "return t * 2", "mul"),
        ("__mod", "return t % 2", "mod"),
        ("__pow", "return t ** 2", "pow"),
        ("__div", "return t / 2", "div"),
        ("__idiv", "return t // 2", "idiv"),
        ("__band", "return t & 1", "band"),
        ("__bor", "return t | 1", "bor"),
        ("__bxor", "return t ^ 1", "bxor"),
        ("__shl", "return t << 1", "shl"),
        ("__shr", "return t >> 1", "shr"),
        ("__add", "local o = {}\nreturn t + o", "add"),
        ("__bnot", "return ~t", "bnot"),
        ("__le", "return t <= t", "le"),
        ("__lt", "return t > 1", "lt"),
        ("__le", "return t >= 1", "le"),
        ("__lt", "return t < 1", "lt"),
        ("__le", "return t <= 1", "le"),
        ("__contains", "return 1 in t", "contains"),
        ("__bool", "return not t", "bool"),
        ("__bool", "if t then return 1 end", "bool"),
        ("__bool", "return t and 1", "bool"),
        ("__index", "return t[1]", "index"),
        ("__newindex", "t[1] = 1", "newindex"),
    ];
    for (event, body, name) in cases {
        let source = format!("local t = setmetatable({{}}, {{{event} = 7}})\n{body}");
        let line = source.lines().count();
        assert_eq!(
            run(&source).unwrap_err().to_string(),
            if event == "__index" || event == "__newindex" {
                format!("test.lua:{line}: attempt to index a number value")
            } else {
                format!("test.lua:{line}: attempt to call a number value (metamethod '{name}')")
            },
            "{source}"
        );
    }
}

#[test]
fn an_error_closing_a_variable_on_return_names_the_return() {
    for source in [
        "local c <close> = setmetatable({}, {__close = 7})\nreturn 1",
        "local c <close> = setmetatable({}, {__close = 7})\nreturn",
        "local function f()\n  local c <close> = setmetatable({}, {__close = 7})\nend\nf()",
        "do\n  local c <close> = setmetatable({}, {__close = 7})\nend",
    ] {
        let error = run(source).unwrap_err();
        assert_eq!(
            error
                .to_string()
                .split_once(": ")
                .map(|(_, message)| message),
            Some("attempt to call a number value (metamethod 'close')"),
            "{source}"
        );
    }
}

#[test]
fn an_error_a_native_function_returns_has_no_position() {
    assert_eq!(
        run("return next_fails()").unwrap_err(),
        Error::Runtime(Box::new(RuntimeError::new(
            Error::InvalidKeyToNext,
            None,
            None
        )))
    );
    returns(
        "return pcall(next_fails)",
        &["false", "invalid key to 'next'"],
    );
    let mut vm = state();
    let native = vm
        .heap_mut()
        .create_native(next_fails)
        .expect("a native function");
    assert_eq!(vm.call(native, &[]), Err(Error::InvalidKeyToNext));
}

#[test]
fn error_raises_its_value_with_the_position_of_its_level() {
    assert_eq!(
        run("error(\"boom\")").unwrap_err().to_string(),
        "(error object is a string value)"
    );
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "local function f()\n  error(\"boom\", 2)\nend\nf()",
    )
    .unwrap_err();
    assert_eq!(vm.heap().error_text(&error), b"test.lua:4: boom");
    let Error::Value(value) = error else {
        panic!("{error:?} is no value");
    };
    vm.heap_mut().release(value).expect("a release");
    // A level past the last, or one at the host, gives no position.
    returns("return pcall(error, \"far\", 1000000)", &["false", "far"]);
}

#[test]
fn position_walks_each_kind_of_frame() {
    // A host's call has nothing below it.
    returns(
        "return position(0), position(1), position(2)",
        &["nil", "test.lua:1", "nil"],
    );
    // Below a function that `pcall` calls is `pcall`, then the function that called `pcall`.
    returns(
        "local a, b = pcall(position, 1)\nreturn a, b, pcall(position, 2)",
        &["true", "nil", "true", "test.lua:2"],
    );
    returns(
        "local function f()\n  return position(2), position(3)\nend\nreturn pcall(f)",
        &["true", "nil", "test.lua:4"],
    );
    // Below a Lua function or a metamethod is the function that called it.
    returns(
        "local function g() return position(2) end\nlocal function h() local p = g() return p end\nreturn h()",
        &["test.lua:2"],
    );
    returns(
        "local t = setmetatable({}, {__index = function(t, k) return position(2) end})\nreturn t.x",
        &["test.lua:2"],
    );
    // Below a message handler is the function the error stopped; below a `__close` an error
    // called is the `pcall` that caught it.
    returns(
        "return xpcall(function() error(\"x\") end, function(m) return position(2) end)",
        &["false", "test.lua:1"],
    );
    returns(
        "local seen = {}\nlocal ok = pcall(function()\n  local c <close> = setmetatable({}, {__close = function() seen.a = position(2); seen.b = position(3) end})\n  error(\"x\")\nend)\nreturn seen.a, seen.b",
        &["nil", "test.lua:2"],
    );
}

#[test]
fn a_host_may_call_a_native_that_asks_for_a_protected_call() {
    let mut vm = state();
    let natives = ["pcall", "xpcall", "error"].map(|name| {
        let key = vm
            .heap_mut()
            .create_string(name.as_bytes())
            .expect("a name");
        let Value::Table(globals) = vm.globals() else {
            unreachable!("the globals are a table");
        };
        let native = vm.heap_mut().table_get(globals, key).expect("a global");
        vm.heap_mut().release(key).expect("a release");
        native
    });
    let [pcall, xpcall, error] = natives;
    let message = vm.heap_mut().create_string(b"boom").expect("a string");
    let results = vm.call(pcall, &[Value::Integer(42)]).expect("a call");
    let described: Vec<String> = results.iter().map(|&value| describe(&vm, value)).collect();
    assert_eq!(described, ["false", "attempt to call a number value"]);
    let results = vm.call(pcall, &[pcall, error, message]).expect("a call");
    let described: Vec<String> = results.iter().map(|&value| describe(&vm, value)).collect();
    assert_eq!(described, ["true", "false", "boom"]);
    // A handler that runs with no Lua function below it.
    let handler = load(&mut vm, "return ...");
    let results = vm.call(xpcall, &[error, handler, message]).expect("a call");
    let described: Vec<String> = results.iter().map(|&value| describe(&vm, value)).collect();
    assert_eq!(described, ["false", "boom"]);
    let results = vm
        .call(pcall, &[handler, Value::Integer(1), Value::Integer(2)])
        .expect("a call");
    assert_eq!(
        results,
        [Value::Boolean(true), Value::Integer(1), Value::Integer(2)]
    );
}

#[test]
fn internal_errors_pass_through_protected_calls() {
    assert_eq!(run("return pcall(breaks)"), Err(Error::InvalidCode));
    assert_eq!(
        run("return xpcall(breaks, function(m) return m end)"),
        Err(Error::InvalidCode)
    );
    // A runtime error doesn't stop at the internal error's frames either.
    assert_eq!(run("return pcall(pcall, breaks)"), Err(Error::InvalidCode));
}

#[test]
fn a_refused_allocation_is_caught_as_not_enough_memory() {
    returns("return pcall(exhausts)", &["false", "not enough memory"]);
}

#[test]
fn an_error_value_that_reaches_the_host_is_the_host_s_to_release() {
    let mut vm = state();
    let mut ends = Vec::new();
    // The first round grows the stack and the list of frames, which keep their capacity, so the
    // second must end with the bytes the first ended with.
    for _ in 0..2 {
        let error = run_in(&mut vm, "error({code = 7})").unwrap_err();
        let Error::Value(value @ Value::Table(_)) = error else {
            panic!("{error:?} is no table");
        };
        assert_eq!(
            vm.heap().error_text(&Error::Value(value)),
            b"(error object is a table value)"
        );
        vm.heap_mut().release(value).expect("a release");
        vm.collect().expect("a collection");
        ends.push(vm.heap().bytes());
    }
    assert_eq!(ends[0], ends[1]);
}

#[test]
fn error_text_writes_each_kind_of_error() {
    let mut vm = state();
    let string = vm.heap_mut().create_string(b"gone").expect("a string");
    let Value::String(handle) = string else {
        unreachable!("a string is a string");
    };
    assert_eq!(
        vm.heap().error_text(&Error::Value(Value::Float(1.5))),
        b"1.5"
    );
    assert_eq!(
        vm.heap().error_text(&Error::Value(Value::Boolean(true))),
        b"(error object is a boolean value)"
    );
    assert_eq!(
        vm.heap().error_text(&Error::ErrorInErrorHandling),
        b"error in error handling"
    );
    vm.heap_mut().release(string).expect("a release");
    assert_eq!(
        vm.heap().error_text(&Error::Value(string)),
        Error::StaleHandle(handle).to_string().into_bytes()
    );
}

#[test]
fn protected_calls_leave_no_counted_reference_behind() {
    let source = "local log = {}
        local function closer(name)
          return setmetatable({}, {__close = function(v, e) log[#log] = e end})
        end
        local function deep(n)
          local c <close> = closer(n)
          if n == 0 then error({}) end
          deep(n - 1)
        end
        for i = 0, 3 do
          pcall(deep, 5)
          xpcall(deep, function(m) return [m] end, 5)
          xpcall(function() error() end, function(m) error(m) end)
          pcall(error, \"x\")
        end
        return #log";
    let mut vm = state();
    let mut ends = Vec::new();
    for _ in 0..3 {
        // Each of the loop's three passes closes six variables in each of its two calls of `deep`.
        assert_eq!(run_in(&mut vm, source), Ok(vec!["36".to_owned()]));
        vm.collect().expect("a collection");
        ends.push(vm.heap().bytes());
    }
    // The first round grows the stack and the state's lists, which keep their capacity.
    assert_eq!(ends[1], ends[2]);
}

#[test]
fn protected_calls_nest_200_deep() {
    returns(
        "local depth = {n = 0}
        local function nest()
          depth.n = depth.n + 1
          local ok, e = pcall(nest)
          if not ok then error(e, 0) end
        end
        local ok, e = pcall(nest)
        return ok, e, depth.n",
        &["false", "C stack overflow", "200"],
    );
}

#[test]
fn a_handler_that_always_fails_is_called_until_220_calls_are_nested() {
    COUNT.with(|count| count.set(0));
    returns(
        "return xpcall(error, function(m) count() error(m) end)",
        &["false", "error in error handling"],
    );
    // `xpcall` itself is the first nested call.
    assert_eq!(COUNT.with(Cell::get), 219);
    returns(
        "return xpcall(error, 42)",
        &["false", "error in error handling"],
    );
    // With no callee and no handler, the call of `nil` fails, and so does each call of the handler.
    returns("return xpcall()", &["false", "error in error handling"]);
}

#[test]
fn a_handler_on_a_full_stack_gets_200_more_slots() {
    returns(
        "local function recurse() return 1 + recurse() end
        return xpcall(recurse, function(m) return m end)",
        &["false", "test.lua:1: stack overflow"],
    );
    // After the protected call, the stack has its limit back, and overflows at it again.
    returns(
        "local function recurse() return 1 + recurse() end
        local ok, e = pcall(recurse)
        return pcall(recurse)",
        &["false", "test.lua:1: stack overflow"],
    );
}

#[test]
fn closing_variables_on_an_error_takes_no_native_stack() {
    let thread = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            COUNT.with(|count| count.set(0));
            let results = run("local closing = setmetatable({}, {__close = count})
                local function deep(n)
                  local c <close> = closing
                  if n == 0 then error(\"bottom\") end
                  deep(n - 1)
                end
                return pcall(deep, 20000)");
            (results, COUNT.with(Cell::get))
        })
        .expect("a thread");
    let (results, closed) = thread.join().expect("the thread ends");
    assert_eq!(
        results,
        Ok(vec!["false".to_owned(), "test.lua:4: bottom".to_owned()])
    );
    assert_eq!(closed, 20001);
}

#[test]
fn a_native_close_is_called_with_the_error_s_value() {
    COUNT.with(|count| count.set(0));
    returns(
        "local ok, e = pcall(function()
          local a <close> = setmetatable({}, {__close = count})
          local b <close> = setmetatable({}, {__close = pcall})
          error(\"x\")
        end)
        return ok, e",
        &["false", "test.lua:4: x"],
    );
    assert_eq!(COUNT.with(Cell::get), 1);
}

#[test]
fn a_protected_call_in_a_tail_call_returns_its_outcome() {
    returns(
        "local function f() return pcall(error, \"x\") end\nreturn f()",
        &["false", "x"],
    );
    returns(
        "local function f() return pcall(function() return 1, 2 end) end\nreturn f()",
        &["true", "1", "2"],
    );
}

#[test]
fn a_protected_call_may_be_a_metamethod() {
    returns(
        "local t = setmetatable({}, {__index = pcall})\nreturn t.key",
        &["false"],
    );
    returns(
        "local t = setmetatable({}, {__index = xpcall})\nreturn t.key",
        &["false"],
    );
}

#[test]
fn a_protected_call_inside_an_element_s_metamethod_keeps_the_comparison() {
    returns(
        "local mt = {__eq = function(a, b)
          local ok, e = pcall(error, \"inside\")
          return not ok
        end}
        return [setmetatable({}, mt)] == [{}], [{}, 1] == [setmetatable({}, mt), 2]",
        &["true", "false"],
    );
}

#[test]
fn a_protected_call_drops_the_comparison_its_callee_was_running() {
    // The callee compares the lists itself, so the comparison belongs to the callee's own frame,
    // which the error leaves. A level left behind would hold the lists and answer the next
    // comparison in a frame at the same slot.
    let source = "local mt = {__eq = function() error(\"x\") end}\n\
                  local a, b = setmetatable({}, mt), setmetatable({}, mt)\n\
                  local function f() return [a] == [b] end\n\
                  return pcall(f)";
    let mut vm = state();
    let mut ends = Vec::new();
    for _ in 0..2 {
        assert_eq!(
            run_in(&mut vm, source),
            Ok(vec!["false".to_owned(), "test.lua:1: x".to_owned()])
        );
        ends.push(vm.heap().bytes());
    }
    assert_eq!(ends[0], ends[1]);
}

#[test]
fn a_finalizer_s_error_value_becomes_a_warning() {
    let mut vm = state();
    let warnings = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = std::rc::Rc::clone(&warnings);
    vm.set_warning_sink(move |warning| sink.borrow_mut().push(warning.to_vec()));
    let results = run_in(
        &mut vm,
        "local a = setmetatable({}, {__gc = function() error({}) end})
        a = nil
        local b = setmetatable({}, {__gc = function() error(\"plain\", 0) end})
        b = nil
        local c = setmetatable({}, {__gc = function() error(\"here\") end})
        c = nil
        local d = setmetatable({}, {__gc = function() error(42) end})
        d = nil",
    );
    assert_eq!(results, Ok(Vec::new()));
    assert_eq!(
        *warnings.borrow(),
        [
            b"error in __gc (error object is not a string)".to_vec(),
            b"error in __gc (plain)".to_vec(),
            b"error in __gc (test.lua:5: here)".to_vec(),
            b"error in __gc (error object is not a string)".to_vec(),
        ]
    );
}

/// Asks for a protected call with a handler twice, then returns its first argument's call.
fn twice(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let first = call.heap().create_string(b"first handler")?;
    call.protected_call(Some(first))?;
    push_all(call, &arguments)?;
    let handler = argument(call, 1);
    call.heap().increment(handler)?;
    call.protected_call(Some(handler))
}

/// Asks for a protected call with a handler, then fails, which cancels it.
fn cancels(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let handler = call.heap().create_string(b"never used")?;
    call.protected_call(Some(handler))?;
    Err(Error::NotIndexable("cancelled"))
}

#[test]
fn a_request_replaced_or_cancelled_releases_its_handler() {
    let mut vm = state();
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    for (name, function) in [("twice", twice as NativeFunction), ("cancels", cancels)] {
        let native = vm.heap_mut().create_native(function).expect("a native");
        let key = vm
            .heap_mut()
            .create_string(name.as_bytes())
            .expect("a name");
        vm.heap_mut()
            .table_set(globals, key, native)
            .expect("a store");
        vm.heap_mut().release(key).expect("a release");
        vm.heap_mut().release(native).expect("a release");
    }
    let source = "local a, b = twice(error, function(m) return \"handled\" end)
        local c, d = pcall(cancels)
        return a, b, c, d";
    let expected = [
        "false",
        "handled",
        "false",
        "attempt to index a cancelled value",
    ]
    .map(str::to_owned)
    .to_vec();
    assert_eq!(run_in(&mut vm, source), Ok(expected.clone()));
    let before = vm.heap().bytes();
    assert_eq!(run_in(&mut vm, source), Ok(expected));
    assert_eq!(vm.heap().bytes(), before);
}

#[test]
fn a_stale_argument_to_a_protected_call_is_the_internal_error() {
    let mut vm = state();
    let stale = vm
        .heap_mut()
        .create_string(b"a long string that the heap frees at once, past the short ones")
        .expect("a string");
    vm.heap_mut().release(stale).expect("a release");
    let Value::String(handle) = stale else {
        unreachable!("a string is a string");
    };
    let chunk = load(&mut vm, "local f = ...\nreturn pcall(f)");
    assert_eq!(vm.call(chunk, &[stale]), Err(Error::StaleHandle(handle)));
    vm.heap_mut().release(chunk).expect("a release");
    let _: Handle = handle;
}

#[test]
fn names_are_found_past_loops_jumps_and_calls() {
    let cases = [
        // A generic `for` before the error sets the registers of its loop, which a later read of a
        // global into one of them sets again.
        (
            "for x in [1, 2] do end\nreturn missing.x",
            "test.lua:2: attempt to index a nil value (global 'missing')",
        ),
        // A jump past the instruction, and one back, before it.
        (
            "local n = 0\nwhile n < 2 do n = n + 1 end\nif n == 2 then local t\n  return t.x end",
            "test.lua:4: attempt to index a nil value (local 't')",
        ),
        // A temporary set inside a branch that may not have run has no name.
        (
            "local a, b = 1, nil\nreturn (a if b else b).x",
            "test.lua:2: attempt to index a nil value",
        ),
        (
            "return missing()",
            "test.lua:1: attempt to call a nil value (global 'missing')",
        ),
        (
            "local up = {}\nreturn (function() return up.a.b end)()",
            "test.lua:2: attempt to index a nil value (field 'a')",
        ),
        (
            "local _ENV = {}\nreturn missing.x",
            "test.lua:2: attempt to index a nil value (global 'missing')",
        ),
        ("(1e300)()", "test.lua:1: attempt to call a number value"),
        (
            "local xs = [1]\nreturn xs[0.5]",
            "test.lua:2: number has no integer representation",
        ),
    ];
    for (source, message) in cases {
        assert_eq!(run(source).unwrap_err().to_string(), message, "{source}");
    }
}

#[test]
fn constants_past_the_reach_of_an_operand_are_named_too() {
    // 70,000 constants push the last ones past `LOADK`'s 65,536 to `LOADKX`, and a key past the
    // 256 an operand reaches goes to a register, read with `GETTABLE`.
    let strings: Vec<String> = (0..70_000).map(|index| format!("\"s{index}\"")).collect();
    let prelude = format!("local t = {{{}}}\n", strings.join(", "));
    assert_eq!(
        run(&format!("{prelude}(\"lit\")()"))
            .unwrap_err()
            .to_string(),
        "test.lua:2: attempt to call a string value (constant 'lit')"
    );
    assert_eq!(
        run(&format!("{prelude}local a = {{}}\na[\"key\"]()"))
            .unwrap_err()
            .to_string(),
        "test.lua:3: attempt to call a nil value (field 'key')"
    );
}

#[test]
fn a_native_message_handler_gives_the_error_its_results() {
    COUNT.with(|count| count.set(0));
    returns(
        "return xpcall(function() error(\"x\") end, count)",
        &["false", "<no error object>"],
    );
    assert_eq!(COUNT.with(Cell::get), 1);
}

#[test]
fn a_protected_call_of_nothing_calls_nil() {
    returns("return pcall()", &["false", "attempt to call a nil value"]);
}

#[test]
fn a_close_that_would_be_the_201st_nested_call_is_not_called() {
    let source = "local closed = {n = 0}
        local function nest(depth)
          if depth == 0 then
            local c <close> = setmetatable({}, {__close = function() closed.n = closed.n + 1 end})
            error(\"x\", 0)
          end
          local ok, e = pcall(nest, depth - 1)
          if not ok then error(e, 0) end
        end
        local ok, e = pcall(nest, DEPTH)
        return e, closed.n";
    returns(&source.replace("DEPTH", "198"), &["x", "1"]);
    returns(&source.replace("DEPTH", "199"), &["C stack overflow", "0"]);
}

/// Calls its first argument with the others, where they lie, in a protected call, as `pcall` does
/// (ADR-0069).
fn pcall_here(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(None)
}

/// Calls its first argument with the arguments after its second, where they lie, in a protected
/// call whose message handler is its second, as `xpcall` does (ADR-0069).
fn xpcall_here(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(1))
}

/// Calls its second argument with the arguments after it in a protected call whose message handler
/// is its first.
fn handler_first(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(0))
}

/// Calls its first argument with the others in a protected call whose message handler would be its
/// tenth, which it never gets.
fn handler_past(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(9))
}

/// Asks for a protected call of its arguments whose message handler is its second, then pushes a
/// copy of each argument it has left, which the callee gets after them.
fn then_pushes(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(1))?;
    let arguments = call.arguments().to_vec();
    push_all(call, &arguments)
}

/// Asks for a protected call of its arguments whose message handler is its first, then for one with
/// no handler, which releases the first, so it calls its second argument with the others.
fn asks_twice(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(0))?;
    call.protected_call_of_arguments(None)
}

/// Asks for a protected call of its arguments whose message handler is its first, then fails,
/// which cancels it.
fn cancels_here(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.protected_call_of_arguments(Some(0))?;
    Err(Error::NotIndexable("cancelled"))
}

/// Returns the integers from 0 up to, but not including, its argument.
fn many(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let Value::Integer(count) = argument(call, 0) else {
        return Err(Error::NotIndexable("no count"));
    };
    (0..count).try_for_each(|n| call.push(Value::Integer(n)))
}

/// Returns how many arguments it got.
fn arguments_count(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let count = i64::try_from(call.arguments().len()).expect("a count fits");
    call.push(Value::Integer(count))
}

/// The native functions the tests of protected calls of arguments add to [`NATIVES`].
const IN_PLACE: [(&str, NativeFunction); 9] = [
    ("pcall_here", pcall_here),
    ("xpcall_here", xpcall_here),
    ("handler_first", handler_first),
    ("handler_past", handler_past),
    ("then_pushes", then_pushes),
    ("asks_twice", asks_twice),
    ("cancels_here", cancels_here),
    ("many", many),
    ("arguments_count", arguments_count),
];

/// Returns a state whose globals hold [`NATIVES`] and [`IN_PLACE`].
fn state_in_place() -> Vm {
    let mut vm = state();
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    for (name, function) in IN_PLACE {
        let heap = vm.heap_mut();
        let native = heap.create_native(function).expect("a native function");
        let key = heap.create_string(name.as_bytes()).expect("a string");
        heap.table_set(globals, key, native).expect("a store");
        heap.release(key).expect("a release");
        heap.release(native).expect("a release");
    }
    vm
}

/// Returns `texts` as owned strings.
fn owned(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|&text| text.to_owned()).collect()
}

#[test]
fn a_protected_call_of_arguments_calls_them_where_they_lie() {
    let mut vm = state_in_place();
    let cases: [(&str, &[&str]); 8] = [
        (
            "return pcall_here(function(a, b) return b, a end, 1, 2)",
            &["true", "2", "1"],
        ),
        ("return pcall_here(error, \"x\")", &["false", "x"]),
        (
            "return pcall_here()",
            &["false", "attempt to call a nil value"],
        ),
        (
            "return xpcall_here(function(a, b) return b, a end, count, 1, 2)",
            &["true", "2", "1"],
        ),
        (
            "return xpcall_here(error, function(m) return \"H:\" + m end, \"x\")",
            &["false", "H:x"],
        ),
        (
            "return handler_first(function(m) return \"H:\" + m end, error, \"x\")",
            &["false", "H:x"],
        ),
        ("return handler_past(error, \"x\")", &["false", "x"]),
        // The handler is no longer an argument, and what the native pushes follows the arguments.
        (
            "return then_pushes(function(...) return ... end, count, 1, 2)",
            &["true", "1", "2", "function", "1", "2"],
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(run_in(&mut vm, source), Ok(owned(expected)), "{source}");
    }
}

#[test]
fn a_protected_call_of_arguments_releases_the_handler_it_took_when_replaced_or_cancelled() {
    let mut vm = state_in_place();
    let source = "local a, b = asks_twice(function(m) return \"never\" end, error, \"x\")
        local c, d = pcall(cancels_here, function(m) return \"never\" end, 1)
        return a, b, c, d";
    let expected = owned(&["false", "x", "false", "attempt to index a cancelled value"]);
    // A collection after each run empties the loop collector's list of candidates, whose room the
    // heap counts too, and frees nothing that a leaked reference still holds.
    assert_eq!(run_in(&mut vm, source), Ok(expected.clone()));
    vm.collect().expect("a collection");
    let before = vm.heap().bytes();
    assert_eq!(run_in(&mut vm, source), Ok(expected));
    vm.collect().expect("a collection");
    assert_eq!(vm.heap().bytes(), before);
}

/// Returns the stack overflow raised outside every protected call.
fn overflow() -> Error {
    Error::Runtime(Box::new(RuntimeError::new(
        Error::StackOverflow,
        None,
        None,
    )))
}

#[test]
fn a_protected_call_of_arguments_takes_as_many_as_the_stack_holds() {
    let mut vm = state_in_place();
    // A copy of each argument needs twice the room, so the test's own `pcall`, which pushes one,
    // overflows the stack before its protected call begins, and no protected call catches that.
    assert_eq!(
        run_in(&mut vm, "return pcall(arguments_count, many(900000))"),
        Err(overflow())
    );
    // `many` fills the stack's 1,000,000 slots above the chunk's function, the registers below its
    // values, which hold the functions, and its own argument: 999,995 values under `pcall_here`,
    // and one fewer under `xpcall_here`, whose handler takes a register too. Each of them is an
    // argument.
    for (source, count) in [
        ("return pcall_here(arguments_count, many(999995))", "999995"),
        (
            "return xpcall_here(arguments_count, count, many(999994))",
            "999994",
        ),
    ] {
        assert_eq!(
            run_in(&mut vm, source),
            Ok(owned(&["true", count])),
            "{source}"
        );
    }
    // One value more overflows the stack in `many`, before the protected call.
    assert_eq!(
        run_in(&mut vm, "return pcall_here(arguments_count, many(999996))"),
        Err(overflow())
    );
    // An overflow inside the protected call is its own to catch: `return ...` copies each of the
    // 600,000 arguments.
    assert_eq!(
        run_in(
            &mut vm,
            "return pcall_here(function(...) return ... end, many(600000))"
        ),
        Ok(owned(&["false", "test.lua:1: stack overflow"]))
    );
}
