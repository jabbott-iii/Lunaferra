//! What the VM gives the standard library (ADR-0054): object IDs and the objects' text, the load of
//! source text, the registry, the output, warning, and error sinks and the input source
//! (ADR-0068), and the operations of a native function's call that make plain calls: `tostring`,
//! an index, a store, a length, a test of truth, and the comparisons `<` and `==` (ADR-0062), with
//! the name a call gives the native function and the room it has to push results. Each test runs
//! Lunaferra source through `Vm::load_text`, with native functions of the test's own that call the
//! operation it checks.

use std::cell::RefCell;
use std::ops::ControlFlow;
use std::rc::Rc;

use lunaferra_vm::{
    Arenas, Error, Heap, Limits, NativeCall, NativeFunction, RuntimeError, Value, VariableKind, Vm,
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

/// Returns its first argument formatted by its second, a string, or as a field with no spec
/// writes it when it has no second, as `format` formats it.
fn format(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let spec = match argument(call, 1) {
        Value::String(spec) => Some(spec),
        _ => None,
    };
    let text = call.format(argument(call, 0), spec)?;
    call.push(text)
}

/// Returns its first argument indexed by its second, through `__index`.
fn index(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (object, key) = (argument(call, 0), argument(call, 1));
    let value = call.index(object, key)?;
    call.push(value)
}

/// Stores its third argument in its first at the key that is its second, through `__newindex`.
fn store(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (object, key, value) = (argument(call, 0), argument(call, 1), argument(call, 2));
    call.set_index(object, key, value)
}

/// Returns the length of its argument, through `__len`.
fn length(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let length = call.length(argument(call, 0))?;
    call.push(length)
}

/// Returns whether its first argument is less than its second, as `<` finds it.
fn less(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let less = call.less_than(argument(call, 0), argument(call, 1))?;
    call.push(Value::Boolean(less))
}

/// Returns whether its two arguments are equal, as `==` finds it.
fn equal(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let equal = call.equal(argument(call, 0), argument(call, 1))?;
    call.push(Value::Boolean(equal))
}

/// Returns whether the call has room to push as many results as its argument, an integer, says;
/// a negative one asks for more than any stack holds.
fn fits(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let count = match argument(call, 0) {
        Value::Integer(count) => usize::try_from(count).unwrap_or(usize::MAX),
        _ => 0,
    };
    let fits = call.can_push(count);
    call.push(Value::Boolean(fits))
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
        call.write_output(&bytes)?;
    }
    Ok(())
}

/// Writes its argument, a string, to the error sink.
fn complain(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if let Value::String(handle) = argument(call, 0) {
        let bytes = call.heap().string_bytes(handle)?.to_vec();
        call.write_error(&bytes);
    }
    Ok(())
}

/// Reads at most four bytes from the input source, and returns them, or `nil` and the error's
/// text when the read fails.
fn read(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let mut buffer = [0; 4];
    match call.read_input(&mut buffer) {
        Ok(count) => {
            let bytes = call.heap().create_string(&buffer[..count])?;
            call.push(bytes)
        }
        Err(error) => {
            let text = call.heap().create_string(error.to_string().as_bytes())?;
            call.push(Value::Nil)?;
            call.push(text)
        }
    }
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
const NATIVES: [(&str, NativeFunction); 24] = [
    ("setmetatable", setmetatable),
    ("error", error),
    ("text", text),
    ("format", format),
    ("index", index),
    ("store", store),
    ("length", length),
    ("less", less),
    ("equal", equal),
    ("fits", fits),
    ("truth", truth),
    ("name", name),
    ("callee", callee),
    ("write", write),
    ("warn", warn),
    ("complain", complain),
    ("read", read),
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
    // A value that names no object has none.
    for value in [
        Value::Nil,
        Value::Boolean(true),
        Value::Integer(1),
        Value::Float(1.5),
        Value::Unassigned,
    ] {
        assert_eq!(heap.object_id(value), Ok(None));
    }
    // A string and a collection have IDs too, which `string.format("%p")` writes (M3.4).
    let (string, list, tuple) = (
        heap.create_string(b"s").expect("a string"),
        heap.create_list(0).expect("a list"),
        heap.create_tuple(&[]).expect("a tuple"),
    );
    let set = heap.create_set(0).expect("a set");
    let ids: Vec<_> = [string, list, tuple, set]
        .iter()
        .map(|&object| heap.object_id(object))
        .collect();
    assert_eq!(ids, [Ok(Some(5)), Ok(Some(6)), Ok(Some(7)), Ok(Some(8))]);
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
            b"return {}, function() end, fresh(), thread(fresh), text(1.5), [1], (1,), set(1)",
            b"=o",
            None,
        )
        .expect("compiles");
    // The first run grows the stack, which keeps its capacity.
    for value in vm.call(chunk, &[]).expect("runs") {
        vm.heap_mut().release(value).expect("a release");
    }
    // A collection empties the loop collector's list of candidates, whose room a release may
    // take and a scheduled collection may free, so that both counts leave it out.
    vm.collect().expect("a collection");
    let baseline = vm.heap().bytes();
    for (index, id) in (0..8).zip(1..) {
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
        vm.collect().expect("a collection");
        assert_eq!(vm.heap().bytes(), baseline, "index {index}");
    }
}

#[test]
fn the_loop_collector_frees_an_object_with_an_id_and_its_entry() {
    let sources = [
        "local t = {} t.self = t id(t)",
        "local t = {} t.f = function() return t end id(t.f)",
        "local t = {} t.self = t t.native = fresh() id(t.native)",
        "local co; co = thread(function() return co end) id(co)",
        "local t = {} local xs = [t] t.xs = xs id(xs)",
        "local t = {} local pair = (t, 1) t.pair = pair id(pair)",
        "local t = {} local s = set(t) t.s = s id(s)",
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
fn a_collection_s_text_writes_its_elements_as_an_f_string_s_r_does() {
    returns(
        "return text([1, 'a', 2.5, nil, true]), text((1,)), text((1, 2)), text(()), text([]), \
         text(set()), text(set(1)), text([ [1], (2,), set() ]), text(['a\\n\"', {}, text])",
        &[
            "[1, \"a\", 2.5, nil, true]",
            "(1,)",
            "(1, 2)",
            "()",
            "[]",
            "set()",
            "set([1])",
            "[[1], (2,), set()]",
            "[\"a\\\n\\\"\", table: #1, function: #2]",
        ],
    );
    returns(
        "local xs = [1, 'b'] return f\"{xs}|{(xs,)!r}|{set(2)}\", format(xs, '')",
        &["[1, \"b\"]|([1, \"b\"],)|set([2])", "[1, \"b\"]"],
    );
}

#[test]
fn a_collection_that_holds_itself_writes_dots_where_it_repeats() {
    returns(
        "local xs = [nil] xs[0] = xs \
         local box = [nil] local pair = (box, box) box[0] = pair \
         return text(xs), text(pair), text(box)",
        &["[[...]]", "([(...)], [(...)])", "[([...], [...])]"],
    );
}

#[test]
fn an_element_s_tostring_gives_its_text() {
    returns(
        "local named = setmetatable({}, {__tostring = function() return 'N' end}) \
         setmetatable((), {__tostring = function(t) return f'T{#t}' end}) \
         return text([named, 'x']), text(set(named)), text([(1,), (1, 2)]), text((3,))",
        &["[N, \"x\"]", "set([N])", "[T1, T2]", "T1"],
    );
    // Each element is read when its turn comes, so one that an earlier element's `__tostring`
    // stores is written as it then is.
    returns(
        "local xs = [] \
         local changer = setmetatable({}, {__tostring = function() xs[2] = 'late' return 'C' end}) \
         xs = [changer, 1, 2] \
         return text(xs)",
        &["[C, 1, \"late\"]"],
    );
}

#[test]
fn an_element_s_tostring_error_stops_the_text() {
    assert_eq!(
        run("return text([setmetatable({}, {__tostring = function() return {} end})])")
            .map_err(|error| error.kind().clone()),
        Err(Error::TostringNotString)
    );
    returns(
        "local n = 0 \
         local bad = setmetatable({}, {__tostring = function() \
           nonlocal n \
           n = n + 1 \
           error('stop') \
         end}) \
         return catch(function() return text([bad, bad]) end), \
           catch(function() return text(set(bad)) end), n",
        &["stop", "stop", "2"],
    );
}

#[test]
fn a_collection_s_text_may_be_200_levels_deep_and_no_more() {
    let nested = |levels: usize| {
        format!("local xs = [] for i = 1, {levels} do xs = [xs] end return text(xs)")
    };
    let deepest = format!("{}{}", "[".repeat(200), "]".repeat(200));
    returns(&nested(200), &[&deepest]);
    assert_eq!(
        run(&nested(201)).map_err(|error| error.kind().clone()),
        Err(Error::CStackOverflow)
    );
}

#[test]
fn a_collection_s_text_counts_a_work_unit_for_each_byte() {
    for (short, long, more) in [
        ("return text([1, 2])", "return text([10, 20])", 2),
        ("return text(['ab'])", "return text(['abcd'])", 2),
        ("return text(set(1))", "return text(set(10))", 1),
        ("return text((1,))", "return text((100,))", 2),
    ] {
        assert_eq!(
            least_instruction_limit(long) - least_instruction_limit(short),
            more,
            "{long}"
        );
    }
}

#[test]
fn a_collection_s_text_stops_at_a_limit_before_it_is_written() {
    // Each script runs within its limit until it asks for the text.
    let built = "local s = 'a' for i = 0, 14 do s = s + s end ";
    for (limits, text, limit) in [
        (
            Limits::default().instructions(10_000),
            "return text([s])",
            Error::InstructionLimit { limit: 10_000 },
        ),
        (
            Limits::default().memory(100_000),
            "return text([s, s, s, s, s, s, s])",
            Error::MemoryLimit { limit: 100_000 },
        ),
    ] {
        let mut vm = state();
        vm.heap_mut().set_limits(limits);
        assert_eq!(
            run_in(&mut vm, &format!("{built}return #s")),
            Ok(vec!["16384".to_owned()])
        );
        let mut vm = state();
        vm.heap_mut().set_limits(limits);
        assert_eq!(
            run_in(&mut vm, &format!("{built}{text}")),
            Err(limit),
            "{text}"
        );
    }
}

#[test]
fn format_writes_a_number_or_a_string_by_its_spec_and_anything_else_by_tostring() {
    returns(
        "return format(1, '>3'), format(2.5, '.2f'), format('ab', '*^6'), format(7, ''), \
         format({}, ''), f\"{1:+}|{'é':_<3}\"",
        &["  1", "2.50", "**ab**", "7", "table: #1", "+1|é__"],
    );
}

#[test]
fn an_f_string_writes_each_field_when_it_is_evaluated() {
    // As in Python, `t` is written before `bump` runs, and again after it (ADR-0061).
    returns(
        "local n = 0 \
         local t = setmetatable({}, {__tostring = function() return f\"t{n}\" end}) \
         local function bump() nonlocal n n = n + 1 return n end \
         return f\"{t} {bump()} {t}\"",
        &["t0 1 t1"],
    );
}

#[test]
fn format_calls_a_format_metamethod_with_the_value_and_the_spec() {
    returns(
        "local t = setmetatable({}, {__format = function(value, spec) return 'spec ' + spec end}) \
         return format(t, 'x>5'), f\"{t:abc}\", format(t, ''), f\"{t:}\", format(1)",
        &["spec x>5", "spec abc", "spec ", "spec ", "1"],
    );
}

#[test]
fn format_with_no_spec_writes_what_a_field_with_no_spec_writes() {
    // A field with no spec writes `tostring`'s text, and calls no `__format` (ADR-0026).
    returns(
        "local t = setmetatable({}, {__format = function() return 'spec' end, \
         __tostring = function() return 'text' end}) \
         return format(t), f\"{t}\", format(1.5), format('s'), format(nil)",
        &["text", "text", "1.5", "s", "nil"],
    );
}

/// Returns the message of the error that `source` raises.
fn message(source: &str) -> String {
    run(source).expect_err(source).to_string()
}

#[test]
fn format_errors_have_the_position_of_the_lua_function() {
    let returns_one = "local t = setmetatable({}, {__format = function() return 1 end}) ";
    let bad_text = "local u = setmetatable({}, {__tostring = function() return true end}) ";
    for (source, expected) in [
        (
            format!("{returns_one} return format(t, 'x')"),
            "test:1: '__format' must return a string",
        ),
        (
            format!("{returns_one} return f\"{{t:x}}\""),
            "test:1: '__format' must return a string",
        ),
        (
            "return format({}, '>5')".to_owned(),
            "test:1: attempt to format a table value",
        ),
        (
            "local t = {} return f\"{t:>5}\"".to_owned(),
            "test:1: attempt to format a table value (local 't')",
        ),
        (
            "return f\"{nil:>5}\"".to_owned(),
            "test:1: attempt to format a nil value",
        ),
        (
            "return format(true, 'd')".to_owned(),
            "test:1: attempt to format a boolean value",
        ),
        (
            "return format(1.5, 'd')".to_owned(),
            "test:1: unknown format code 'd' for object of type 'float'",
        ),
        (
            "return f\"{'a':=5}\"".to_owned(),
            "test:1: '=' alignment not allowed in string format specifier",
        ),
        (
            format!("{bad_text} return format(u, '')"),
            "test:1: '__tostring' must return a string",
        ),
    ] {
        assert_eq!(message(&source), expected, "{source}");
    }
}

#[test]
fn an_error_inside_a_format_metamethod_passes_as_it_is() {
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "return format(setmetatable({}, {__format = function() error('inside') end}), 'x')",
    )
    .expect_err("an error");
    assert_eq!(vm.heap().error_text(&error), b"inside");
}

/// Returns the least instruction limit that `source` runs within.
fn least_instruction_limit(source: &str) -> u64 {
    let runs_within = |limit: u64| {
        let mut vm = state();
        vm.heap_mut()
            .set_limits(Limits::default().instructions(limit));
        run_in(&mut vm, source).is_ok()
    };
    let (mut low, mut high) = (0, 1_000_000);
    assert!(runs_within(high), "{source}");
    while low + 1 < high {
        let middle = u64::midpoint(low, high);
        if runs_within(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[test]
fn format_counts_a_work_unit_for_each_byte_of_its_text() {
    let short = least_instruction_limit("return format(1, '>1000'), f\"{2.5:>1000}\"");
    let long = least_instruction_limit("return format(1, '>2000'), f\"{2.5:>3000}\"");
    assert_eq!(long - short, 3_000);
}

#[test]
fn format_stops_at_a_limit_before_it_writes_its_text() {
    let mut vm = state();
    vm.heap_mut()
        .set_limits(Limits::default().instructions(10_000));
    let error = run_in(&mut vm, "return format(1, '>20000')").expect_err("the limit");
    assert_eq!(error, Error::InstructionLimit { limit: 10_000 });
    let mut vm = state();
    vm.heap_mut().set_limits(Limits::default().memory(100_000));
    let error = run_in(&mut vm, "return f\"{1:>200000}\"").expect_err("the limit");
    assert_eq!(error, Error::MemoryLimit { limit: 100_000 });
}

#[test]
fn format_refuses_a_text_longer_than_memory_can_hold() {
    for source in [
        "return format(1, '>9223372036854775807')",
        "return format('a', '★<9223372036854775807')",
    ] {
        // Without a memory limit, the system's refusal is what stops it.
        let mut vm = state();
        vm.heap_mut().set_limits(Limits::none());
        assert_eq!(
            run_in(&mut vm, source).map_err(|error| error.kind().clone()),
            Err(Error::OutOfMemory),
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
            &b"source of 16777217 bytes is longer than the limit of 16777216 bytes \
               (Limits::source_len)"[..]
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
fn an_output_sink_stops_the_script_when_it_breaks() {
    let mut vm = state();
    let output = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&output);
    vm.set_output_sink(move |bytes: &[u8]| {
        if bytes == b"stop" {
            return ControlFlow::Break(());
        }
        sink.borrow_mut().push(bytes.to_vec());
        ControlFlow::Continue(())
    });
    assert_eq!(
        run_in(&mut vm, "write('one') write('stop') write('two')"),
        Err(Error::Stopped)
    );
    assert_eq!(*output.borrow(), [b"one".to_vec()]);
    // The state runs another chunk afterward.
    assert_eq!(run_in(&mut vm, "write('three')"), Ok(Vec::new()));
    assert_eq!(*output.borrow(), [b"one".to_vec(), b"three".to_vec()]);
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
fn errors_go_to_the_error_sink_and_reads_come_from_the_input_source() {
    let mut vm = state();
    // Without a sink, errors are dropped, and without a source, a read finds the end at once.
    assert_eq!(
        run_in(&mut vm, "complain('lost') return read()"),
        Ok(vec![String::new()])
    );
    assert!(format!("{vm:?}").contains("input: Source(none)"));
    let errors = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&errors);
    vm.set_error_sink(move |bytes| sink.borrow_mut().push(bytes.to_vec()));
    vm.set_input_source(&b"typed text"[..]);
    assert!(format!("{vm:?}").contains("input: Source(set)"));
    assert_eq!(
        run_in(
            &mut vm,
            "complain('one') local a, b, c = read(), read(), read() \
             complain('two') return a, b, c, read()"
        ),
        Ok(vec![
            "type".to_owned(),
            "d te".to_owned(),
            "xt".to_owned(),
            String::new()
        ])
    );
    assert_eq!(*errors.borrow(), [b"one".to_vec(), b"two".to_vec()]);
    // A source's error reaches the native function that reads.
    vm.set_input_source(Failing);
    assert_eq!(
        run_in(&mut vm, "return read()"),
        Ok(vec!["nil".to_owned(), "the source failed".to_owned()])
    );
}

/// An input source whose every read fails.
struct Failing;

impl std::io::Read for Failing {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("the source failed"))
    }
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
fn a_native_function_stores_through_newindex_metamethods() {
    // A table's own key, or a table without `__newindex`, takes the value; `__newindex` goes on
    // through a table to the end of the chain, into a list's element, or into a function's call,
    // whose results are dropped.
    returns(
        "local own = {} store(own, 'k', 1) \
         local log = {} \
         local logged = setmetatable({}, {__newindex = function(t, k, v) log[k] = v return 'dropped' end}) \
         store(logged, 'k', 2) \
         local inner = {} \
         local chained = setmetatable({}, {__newindex = setmetatable({}, {__newindex = inner})}) \
         store(chained, 'k', 3) \
         local list = [0, 0] \
         store(setmetatable({}, {__newindex = list}), 1, 'into the list') \
         store(list, 0, 'list') \
         local kept = setmetatable({k = 'old'}, {__newindex = function() error('not called') end}) \
         store(kept, 'k', 'new') \
         return own.k, log.k, logged.k, inner.k, chained.k, list[0], list[1], kept.k",
        &["1", "2", "nil", "3", "nil", "list", "into the list", "new"],
    );
    for (source, error) in [
        ("store(5, 'k', 0)", Error::NotIndexable("number")),
        (
            "local mt = {} local loop = setmetatable({}, mt) mt.__newindex = loop \
             store(loop, 'k', 0)",
            Error::NewIndexChain,
        ),
        ("store([1], 5, 0)", Error::IndexOutOfRange("list")),
        ("store({}, nil, 0)", Error::IndexIsNil),
    ] {
        assert_eq!(
            run(source).map_err(|error| error.kind().clone()),
            Err(error),
            "{source}"
        );
    }
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "store(setmetatable({}, {__newindex = function() error('refused') end}), 'k', 0)",
    )
    .expect_err("an error");
    assert_eq!(vm.heap().error_text(&error), b"refused");
}

#[test]
fn a_native_function_takes_a_length_through_len() {
    // A string, a list, a tuple, and a set have their own lengths; a table calls its `__len` with
    // itself twice and keeps the first result, whatever its type, or without one has its border.
    returns(
        "local counted = setmetatable({1, 2}, \
             {__len = function(t, again) return again == t and 'same' or 'other', 'dropped' end}) \
         return length('abc'), length([1, 2]), length((1, 2, 3)), length(set(1, 2, 3, 4)), \
             length({1, 2, 3, 4, 5}), length(setmetatable({1}, {})), length(counted)",
        &["3", "2", "3", "4", "5", "1", "same"],
    );
    for (source, error) in [
        ("return length(5)", Error::Length("number")),
        ("return length(nil)", Error::Length("nil")),
    ] {
        assert_eq!(
            run(source).map_err(|error| error.kind().clone()),
            Err(error),
            "{source}"
        );
    }
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "return length(setmetatable({}, {__len = function() error('no length') end}))",
    )
    .expect_err("an error");
    assert_eq!(vm.heap().error_text(&error), b"no length");
}

#[test]
fn a_native_length_makes_room_for_the_name_of_len_the_first_time() {
    // The heap makes the name `__len` the first time it looks for the metamethod in a metatable,
    // so with no room under the memory limit that look stops the call, and once the name is made
    // the same call needs no room.
    let mut vm = state();
    let heap = vm.heap_mut();
    let length = heap.create_native(length).expect("a native");
    let text = heap.create_string(b"abc").expect("a string");
    let table = heap.create_table(0, 0).expect("a table");
    let metatable = heap.create_table(0, 0).expect("a table");
    let Value::Table(handle) = metatable else {
        unreachable!("a table");
    };
    heap.set_metatable(table, Some(handle))
        .expect("a metatable");
    // A string's length looks for no name, and leaves the stack the room the calls take.
    assert_eq!(vm.call(length, &[text]), Ok(vec![Value::Integer(3)]));
    let call_without_room = |vm: &mut Vm| {
        vm.collect().expect("a collection");
        let limit = vm.heap().bytes();
        vm.heap_mut().set_limits(Limits::default().memory(limit));
        let result = vm.call(length, &[table]);
        vm.heap_mut().set_limits(Limits::default());
        (result, limit)
    };
    let (result, limit) = call_without_room(&mut vm);
    assert_eq!(result, Err(Error::MemoryLimit { limit }));
    assert_eq!(vm.call(length, &[table]), Ok(vec![Value::Integer(0)]));
    assert_eq!(call_without_room(&mut vm).0, Ok(vec![Value::Integer(0)]));
    for value in [length, text, table, metatable] {
        vm.heap_mut().release(value).expect("a release");
    }
}

#[test]
fn a_native_function_compares_as_the_operators_do() {
    // Numbers by value, strings by their bytes, lists and tuples by their first pair of elements
    // that isn't equal, sets by inclusion, and tables by `__lt` and `__eq`, called by plain calls
    // inside a comparison of lists too, and whose results count by Python's truth.
    returns(
        "local order = {__lt = function(a, b) return a.n < b.n end, \
             __eq = function(a, b) return a.n == b.n end} \
         local function v(n) return setmetatable({n = n}, order) end \
         local zero = setmetatable({}, {__lt = function() return 0 end}) \
         return less(1, 2), less(2, 1.5), less('a', 'b'), less([1, 2], [1, 3]), \
             less((1,), (1, 0)), less(set(1), set(1, 2)), less(v(1), v(2)), less([v(2)], [v(1)]), \
             less(zero, zero), equal(1, 1.0), equal(v(1), v(1)), \
             equal([v(1), 'x'], [v(1), 'x']), equal(set(1, 2), set(2, 1)), equal({}, {})",
        &[
            "true", "false", "true", "true", "true", "true", "true", "false", "false", "true",
            "true", "true", "true", "false",
        ],
    );
    for (source, expected) in [
        (
            "return less(1, 'x')",
            "attempt to compare number with string",
        ),
        ("return less({}, {})", "attempt to compare two table values"),
        (
            "local a, b = [1], [2] for i = 0, 300 do a, b = [a], [b] end return less(a, b)",
            "C stack overflow",
        ),
    ] {
        assert_eq!(message(source), expected, "{source}");
    }
}

#[test]
fn a_native_comparison_that_fails_leaves_no_level_behind() {
    // An error inside `__lt` stops a comparison of lists in the middle, and the next comparison,
    // from a native function or an instruction, starts afresh.
    let mut vm = state();
    let error = run_in(
        &mut vm,
        "local unordered = {__lt = function() error('no order') end} \
         local a, b = setmetatable({}, unordered), setmetatable({}, unordered) \
         return less([1, a], [1, b])",
    )
    .expect_err("an error");
    assert_eq!(vm.heap().error_text(&error), b"no order");
    assert_eq!(
        run_in(
            &mut vm,
            "return less([[1, 2]], [[1, 3]]), [[1, 3]] < [[1, 2]], equal([1], [1])"
        ),
        Ok(vec![
            "true".to_owned(),
            "false".to_owned(),
            "true".to_owned()
        ])
    );
}

#[test]
fn a_native_function_can_push_until_the_stack_holds_a_million_slots() {
    returns(
        "return fits(0), fits(1000), fits(999000), fits(1000000), fits(-1)",
        &["true", "true", "true", "false", "false"],
    );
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
