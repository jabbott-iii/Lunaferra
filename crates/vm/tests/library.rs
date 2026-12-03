//! What the VM gives the standard library (ADR-0054): object IDs and the objects' text, the load of
//! source text, the registry, the output and warning sinks, and the operations of a native
//! function's call that make plain calls: `tostring`, an index, and a test of truth, with the name
//! a call gives the native function. Each test runs Lunaferra source through `Vm::load_text`, with
//! native functions of the test's own that call the operation it checks.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_vm::{
    Arenas, Error, Heap, NativeCall, NativeFunction, RuntimeError, Value, VariableKind, Vm,
};

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Returns the text of its argument, as `tostring` gives it.
fn text(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = argument(call, 0);
    let text = call.tostring(value)?;
    call.push(text)
}

/// Returns its first argument indexed by its second, through `__index`.
fn index(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (object, key) = (argument(call, 0), argument(call, 1));
    let value = call.index(object, key)?;
    call.push(value)
}

/// Returns the truth of its argument.
fn truth(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let truth = call.truth(argument(call, 0))?;
    call.push(Value::Boolean(truth))
}

/// Returns the kind and the name its call gives it, as `kind name`, or `nil`.
fn name(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match call.called_as() {
        Some(variable) => {
            let text = format!("{} {}", variable.kind.name(), variable.name);
            let string = call.heap().create_string(text.as_bytes())?;
            call.push(string)
        }
        None => call.push(Value::Nil),
    }
}

/// Returns itself.
fn callee(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = call.callee();
    call.heap().increment(function)?;
    call.push(function)
}

/// Writes its argument, a string, to the output sink.
fn write(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if let Value::String(handle) = argument(call, 0) {
        let bytes = call.heap().string_bytes(handle)?.to_vec();
        call.write_output(&bytes);
    }
    Ok(())
}

/// Sends its argument, a string, to the warning sink.
fn warn(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if let Value::String(handle) = argument(call, 0) {
        let bytes = call.heap().string_bytes(handle)?.to_vec();
        call.warn(&bytes);
    }
    Ok(())
}

/// Returns the registry.
fn registry(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let registry = call.registry()?;
    call.heap().increment(registry)?;
    call.push(registry)
}

/// Compiles its first argument, a string, named by its second, with its third as `_ENV` when it
/// has a third, and returns the function, or `nil` and the syntax error's message.
fn load(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let bytes = |call: &mut NativeCall<'_>, index| match argument(call, index) {
        Value::String(handle) => call.heap().string_bytes(handle).map(<[u8]>::to_vec),
        _ => Ok(Vec::new()),
    };
    let (source, chunk) = (bytes(call, 0)?, bytes(call, 1)?);
    let env = call.arguments().get(2).copied();
    match call.load_text(&source, &chunk, env) {
        Ok(function) => call.push(function),
        Err(Error::Syntax(message)) => {
            let message = call.heap().create_string(&message)?;
            call.push(Value::Nil)?;
            call.push(message)
        }
        Err(other) => Err(other),
    }
}

/// Calls its argument, and returns the value of the error it raised, or `true`.
fn catch(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match call.call(argument(call, 0), &[]) {
        Ok(results) => {
            for value in results {
                call.heap().release(value)?;
            }
            call.push(Value::Boolean(true))
        }
        Err(error) => {
            let value = call.error_value(error)?;
            call.push(value)
        }
    }
}

/// Returns a new native function, which nothing else holds.
fn fresh(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let native = call.heap().create_native(fresh)?;
    call.push(native)
}

/// Returns a coroutine of its argument.
fn thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = argument(call, 0);
    let thread = call.heap().create_thread(function)?;
    call.push(thread)
}

/// Returns a set of its arguments.
fn set(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let set = call.heap().create_set(arguments.len())?;
    if let Value::Set(handle) = set {
        for member in arguments {
            call.heap().set_add(handle, member)?;
        }
    }
    call.push(set)
}

/// Gives its argument an object ID, and returns the ID.
fn id(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = argument(call, 0);
    let id = call.heap().object_id(object)?;
    call.push(id.map_or(Value::Nil, |id| {
        Value::Integer(i64::try_from(id).unwrap_or(-1))
    }))
}

/// Gives its first argument, a table, the metatable that is its second, and returns the table.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, metatable) = (argument(call, 0), argument(call, 1));
    let metatable = match metatable {
        Value::Table(handle) => Some(handle),
        _ => None,
    };
    call.heap().set_metatable(table, metatable)?;
    call.heap().increment(table)?;
    call.push(table)
}

/// Raises its argument as an error.
fn error(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = argument(call, 0);
    call.heap().increment(value)?;
    Err(Error::Value(value))
}

/// The native functions the tests' sources call by name.
const NATIVES: [(&str, NativeFunction); 16] = [
    ("setmetatable", setmetatable),
    ("error", error),
    ("text", text),
    ("index", index),
    ("truth", truth),
    ("name", name),
    ("callee", callee),
    ("write", write),
    ("warn", warn),
    ("registry", registry),
    ("load", load),
    ("catch", catch),
    ("fresh", fresh),
    ("thread", thread),
    ("set", set),
    ("id", id),
];

/// Returns a state with seed 0 whose globals hold the tests' native functions.
fn state() -> Vm {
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
    vm
}

/// Describes `value`: a string's text, a number, a boolean, or `nil` as Lua writes it, or the type
/// of any other value.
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

/// Runs `source`, named `chunk`, in `vm`, and returns its results described, or its error.
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<String>, Error> {
    let chunk = vm
        .load_text(source.as_bytes(), b"=test", None)
        .expect("the source compiles");
    let results = vm.call(chunk, &[]);
    vm.heap_mut().release(chunk).expect("a release");
    results.map(|values| {
        let described = values
            .iter()
            .map(|&value| describe(vm.heap(), value))
            .collect();
        for value in values {
            vm.heap_mut().release(value).expect("a release");
        }
        described
    })
}

/// Runs `source` in a new state, and returns its results described, or its error.
fn run(source: &str) -> Result<Vec<String>, Error> {
    run_in(&mut state(), source)
}

/// Checks that `source` returns the values `expected` describes.
#[track_caller]
fn returns(source: &str, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|&value| value.to_owned()).collect();
    assert_eq!(run(source), Ok(expected), "{source}");
}

#[test]
fn object_ids_count_from_one_in_the_order_they_are_asked_for() {
    let mut vm = state();
    let source = b"return {}, function() end, fresh(), thread(print or fresh)";
    let chunk = vm.load_text(source, b"=objects", None).expect("compiles");
    let objects = vm.call(chunk, &[]).expect("runs");
    let heap = vm.heap_mut();
    let ids: Vec<_> = objects
        .iter()
        .rev()
        .map(|&object| heap.object_id(object))
        .collect();
    assert_eq!(ids, [Ok(Some(1)), Ok(Some(2)), Ok(Some(3)), Ok(Some(4))]);
    // Asking again gives the same IDs.
    assert_eq!(heap.object_id(objects[0]), Ok(Some(4)));
    // A value that names no object, a string, and a collection have none.
    let (string, list, tuple) = (
        heap.create_string(b"s").expect("a string"),
        heap.create_list(0).expect("a list"),
        heap.create_tuple(&[]).expect("a tuple"),
    );
    let set = heap.create_set(0).expect("a set");
    for value in [
        Value::Nil,
        Value::Boolean(true),
        Value::Integer(1),
        Value::Float(1.5),
        Value::Unassigned,
        string,
        list,
        tuple,
        set,
    ] {
        assert_eq!(heap.object_id(value), Ok(None));
    }
    // A freed object has no ID to give.
    let table = objects[0];
    for value in objects {
        heap.release(value).expect("a release");
    }
    assert!(matches!(heap.object_id(table), Err(Error::StaleHandle(_))));
}

#[test]
fn an_object_with_an_id_counts_32_bytes_until_it_is_freed() {
    let mut vm = state();
    let chunk = vm
        .load_text(
            b"return {}, function() end, fresh(), thread(fresh)",
            b"=o",
            None,
        )
        .expect("compiles");
    // The first run grows the stack, which keeps its capacity.
    for value in vm.call(chunk, &[]).expect("runs") {
        vm.heap_mut().release(value).expect("a release");
    }
    let baseline = vm.heap().bytes();
    for (index, id) in (0..4).zip(1..) {
        let objects = vm.call(chunk, &[]).expect("runs");
        let heap = vm.heap_mut();
        let before = heap.bytes();
        assert_eq!(heap.object_id(objects[index]), Ok(Some(id)));
        assert_eq!(heap.bytes(), before + 32);
        assert_eq!(heap.object_id(objects[index]), Ok(Some(id)));
        assert_eq!(heap.bytes(), before + 32);
        // Freeing the objects frees the entry too, and its ID is never given again.
        for value in objects {
            heap.release(value).expect("a release");
        }
        assert_eq!(heap.bytes(), baseline);
    }
}

#[test]
fn the_loop_collector_frees_an_object_with_an_id_and_its_entry() {
    let sources = [
        "local t = {} t.self = t id(t)",
        "local t = {} t.f = function() return t end id(t.f)",
        "local t = {} t.self = t t.native = fresh() id(t.native)",
        "local co; co = thread(function() return co end) id(co)",
    ];
    for source in sources {
        let mut vm = state();
        // The first run grows the stack, which keeps its capacity.
        assert_eq!(run_in(&mut vm, source), Ok(Vec::new()), "{source}");
        vm.heap_mut().collect().expect("a collection");
        let before = vm.heap().bytes();
        assert_eq!(run_in(&mut vm, source), Ok(Vec::new()), "{source}");
        // Only the loop keeps the object, so a collection frees it, and its ID's 32 bytes.
        assert!(vm.heap().bytes() > before, "{source}");
        vm.heap_mut().collect().expect("a collection");
        assert_eq!(vm.heap().bytes(), before, "{source}");
    }
}

#[test]
fn an_object_s_text_is_its_type_or_name_and_its_id() {
    returns(
        "local t, f, n, co = {}, function() end, fresh(), thread(fresh) \
         return f\"{t} {f} {n} {co}\", text(t), text(co)",
        &[
            "table: #1 function: #2 function: #3 thread: #4",
            "table: #1",
            "thread: #4",
        ],
    );
    returns(
        "local named = setmetatable({}, {__name = 'Point'}) \
         local numbered = setmetatable({}, {__name = 42}) \
         return f\"{named}\", text(numbered)",
        &["Point: #1", "table: #2"],
    );
    // Values with text of their own name no object.
    returns(
        "return text(nil), text(true), text(false), text(3), text(0.5), text('s'), f\"{nil}{true}{2}\"",
        &["nil", "true", "false", "3", "0.5", "s", "niltrue2"],
    );
}

#[test]
fn tostring_calls_tostring_by_a_plain_call() {
    returns(
        "local mt = {__tostring = function(t) return 'custom' end} \
         local counted = setmetatable({}, {__tostring = function() return 42, 'more' end}) \
         return text(setmetatable({}, mt)), text(counted), f\"[{counted}] [{setmetatable({}, mt)!r}]\"",
        &["custom", "42", "[42] [custom]"],
    );
    // A result that is neither a string nor a number raises PUC-Rio's error, with the position of
    // the Lua function that asked for the text.
    let bad = "local bad = setmetatable({}, {__tostring = function() return {} end})\n";
    for (source, line) in [("return text(bad)", 2), ("return f\"{bad}\"", 2)] {
        let error = run(&format!("{bad}{source}")).expect_err("an error");
        let Error::Runtime(runtime) = error else {
            panic!("{error:?} isn't a runtime error");
        };
        assert_eq!(runtime.kind, Error::TostringNotString);
        assert_eq!(
            runtime.position.map(|position| position.line),
            Some(Some(line))
        );
    }
    // The host's call of the native function has no Lua function to name.
    let mut vm = state();
    let chunk = vm.load_text(bad.as_bytes(), b"=t", None).expect("compiles");
    vm.call(chunk, &[]).expect("runs");
    let source = b"return setmetatable({}, {__tostring = function() return true end})";
    let made = vm.load_text(source, b"=m", None).expect("compiles");
    let object = vm.call(made, &[]).expect("runs")[0];
    let text = vm.heap_mut().create_native(text).expect("a native");
    assert_eq!(
        vm.call(text, &[object]),
        Err(Error::Runtime(Box::new(RuntimeError::new(
            Error::TostringNotString,
            None,
            None
        ))))
    );
    // An error in `__tostring` is the call's error.
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "return text(setmetatable({}, {__tostring = function() error('inside') end}))",
    )
    .expect_err("an error");
    assert_eq!(vm.heap().error_text(&error), b"inside");
}

#[test]
fn the_text_of_a_collection_is_not_run_yet() {
    for (source, what) in [
        ("return text([1])", "tostring of a list"),
        ("return text((1,))", "tostring of a tuple"),
        ("return text(set(1))", "tostring of a set"),
        ("return f\"{set(1)}\"", "tostring of a set"),
    ] {
        assert_eq!(
            run(source).map_err(|error| error.kind().clone()),
            Err(Error::NotRunYet(what)),
            "{source}"
        );
    }
}

#[test]
fn load_text_names_its_chunk_and_sets_its_env() {
    returns(
        "local f = load('return x, ...', '=named', {x = 'from env'}) return f(1)",
        &["from env", "1"],
    );
    returns(
        "x = 'chunk local' global y y = 'global' \
         local f = load('return y') return f()",
        &["global"],
    );
    returns("return load('return _ENV', '=e', nil)()", &["nil"]);
    for (source, chunk, message) in [
        ("x = = 1", "=input", "input:1: unexpected symbol near '='"),
        (
            "\n\nx = = 1",
            "@main.lua",
            "main.lua:3: unexpected symbol near '='",
        ),
        (
            "x = = 1",
            "x = = 1",
            "[string \"x = = 1\"]:1: unexpected symbol near '='",
        ),
        (
            "local c <const> = 1 c = 2",
            "=input",
            "input:1: attempt to assign to const variable 'c'",
        ),
        (&"(".repeat(300), "=deep", "C stack overflow"),
    ] {
        let mut vm = state();
        assert_eq!(
            vm.load_text(source.as_bytes(), chunk.as_bytes(), None),
            Err(Error::Syntax(Box::from(message.as_bytes()))),
            "{source}"
        );
    }
    // A source longer than the lexer's limit gets the lexer's message.
    let mut vm = state();
    let long = vec![b' '; 16 * 1024 * 1024 + 1];
    assert_eq!(
        vm.load_text(&long, b"=long", None),
        Err(Error::Syntax(Box::from(
            &b"source of 16777217 bytes is longer than the limit of 16777216 bytes"[..]
        )))
    );
    // A native function loads text through its call.
    returns(
        "local f, message = load('return = 1', '=n') return f, message",
        &["nil", "n:1: unexpected symbol near '='"],
    );
}

#[test]
fn the_registry_is_made_once_and_kept() {
    let mut vm = state();
    let before = vm.heap().bytes();
    let registry = vm.registry().expect("a registry");
    let made = vm.heap().bytes();
    assert!(made > before);
    assert_eq!(vm.registry(), Ok(registry));
    assert_eq!(vm.heap().bytes(), made);
    returns("return registry() == registry()", &["true"]);
}

#[test]
fn output_and_warnings_go_to_their_sinks() {
    let mut vm = state();
    // Without a sink, both are dropped.
    assert_eq!(
        run_in(&mut vm, "write('lost') warn('lost')"),
        Ok(Vec::new())
    );
    let output = Rc::new(RefCell::new(Vec::new()));
    let warnings = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&output);
    vm.set_output_sink(move |bytes| sink.borrow_mut().push(bytes.to_vec()));
    let sink = Rc::clone(&warnings);
    vm.set_warning_sink(move |bytes| sink.borrow_mut().push(bytes.to_vec()));
    assert_eq!(
        run_in(
            &mut vm,
            "write('one\\n') warn('@on') write('two\\n') warn('careful')"
        ),
        Ok(Vec::new())
    );
    assert_eq!(*output.borrow(), [b"one\n".to_vec(), b"two\n".to_vec()]);
    assert_eq!(*warnings.borrow(), [b"@on".to_vec(), b"careful".to_vec()]);
}

#[test]
fn a_native_function_is_named_as_its_call_names_it() {
    returns(
        "local alias = name \
         local t = {field = name} \
         local function tail() return name() end \
         local forward = setmetatable({}, {__index = name}) \
         local results = {name(), alias(), t.field(), t:field(), tail(), forward.missing} \
         for k in name do break end \
         return results[0], results[1], results[2], results[3], results[4], results[5]",
        &[
            "global name",
            "local alias",
            "field field",
            "method field",
            "global name",
            "metamethod index",
        ],
    );
    returns(
        "for k in name do return k end",
        &["for iterator for iterator"],
    );
    returns("return callee() == callee", &["true"]);
    // The host's call names nothing.
    let mut vm = state();
    let native = vm.heap_mut().create_native(name).expect("a native");
    assert_eq!(vm.call(native, &[]), Ok(vec![Value::Nil]));
    assert_eq!(VariableKind::ForIterator.name(), "for iterator");
}

#[test]
fn a_native_function_indexes_through_index_metamethods() {
    returns(
        "local base = {inherited = 'from base'} \
         local child = setmetatable({}, {__index = base}) \
         local computed = setmetatable({}, {__index = function(t, k) return k + '!', 'dropped' end}) \
         return index({own = 1}, 'own'), index(child, 'inherited'), index(child, 'absent'), \
             index(computed, 'key'), index([10, 20], 1)",
        &["1", "from base", "nil", "key!", "20"],
    );
    for (source, error) in [
        ("return index(5, 'k')", Error::NotIndexable("number")),
        (
            "local loop = {} setmetatable(loop, {__index = loop}) return index(loop, 'k')",
            Error::IndexChain,
        ),
        ("return index([1], 5)", Error::IndexOutOfRange("list")),
    ] {
        assert_eq!(
            run(source).map_err(|error| error.kind().clone()),
            Err(error),
            "{source}"
        );
    }
}

#[test]
fn a_native_function_tests_truth_by_python_s_rule() {
    returns(
        "return truth(0), truth(''), truth({}), truth({1}), truth(setmetatable({}, {})), \
             truth(setmetatable({}, {__bool = function() return false end}))",
        &["false", "false", "false", "true", "true", "false"],
    );
    assert_eq!(
        run("return truth(setmetatable({}, {__bool = function() return 1, 2 end}))")
            .map_err(|error| error.kind().clone()),
        Err(Error::BoolNotBoolean("number"))
    );
}

#[test]
fn an_error_s_value_is_what_a_protected_call_catches() {
    returns(
        "return catch(function() error('raised', 0) end), \
             catch(function() local x = nil + 1 end), catch(function() end)",
        &[
            "raised",
            "test:1: attempt to perform arithmetic on a nil value",
            "true",
        ],
    );
    // An internal error passes through, as no protected call catches one.
    fn internal(call: &mut NativeCall<'_>) -> Result<(), Error> {
        call.error_value(Error::InvalidCode).map(drop)
    }
    let mut vm = state();
    let native = vm.heap_mut().create_native(internal).expect("a native");
    assert_eq!(vm.call(native, &[]), Err(Error::InvalidCode));
}
