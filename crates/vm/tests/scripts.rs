//! Runs the conformance and extension scripts of the operators, the metamethods, the loop
//! collector, and the collections through the VM, until the conformance runner of M2.14 runs every
//! script with the base library (ADR-0047, ADR-0048, ADR-0049, and ADR-0050: M2.9's, M2.10's,
//! M2.17's, and M2.18's scripts are checked in the VM's tests). Each test compiles a script, runs it in a state whose globals hold base
//! functions of the test's own, drops the state, and compares what the script printed with its
//! `.out` file, byte for byte: for a conformance script, the output PUC-Rio Lua 5.5.1 printed for
//! its twin; for an extension script, the output written from the language spec.
//!
//! Each script runs twice, with hash seed 0, and both runs must give the same collection log. A
//! conformance script's log must also match the one stored in `tests/conformance/logs/`, one line
//! for each collection, as [`Collection`] writes it. Running the tests with
//! `LUNAFERRA_RECORD_LOGS=1` writes the stored logs again instead; read the difference before
//! committing them.
//!
//! The test's `print` writes its arguments as the base library's will, separated by tabs and
//! ended by a line feed, and its `tostring` gives the same text. Both take only `nil`, booleans,
//! numbers, and strings, whose text needs no object ID; the scripts print nothing else. Its
//! `setmetatable`, `getmetatable`, `rawget`, `rawset`, `rawequal`, `rawlen`, `next`, and `type`
//! do what the base library's do for the values the scripts give them, without checking their
//! arguments. Its `set`, which builds a set from a list, does what the base library's will
//! (ADR-0050); only the scripts that use it get it, so the stored logs of the others keep their
//! bytes. Its `collectgarbage` runs each option on the VM's loop collector, as the memory spec's
//! `collectgarbage` describes: a collection's finalizers run at the safe point after its call. A
//! warning goes to the output as `lua` writes one to standard error, after `Lua warning: `.

use std::cell::RefCell;
use std::path::PathBuf;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{
    Arenas, Collection, CollectorMode, CollectorParam, Error, Handle, Heap, NativeCall,
    NativeFunction, Value, Vm,
};

thread_local! {
    /// What the running script printed. Each test runs on a thread of its own.
    static PRINTED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Returns the text `tostring` gives for `value`, for `nil`, a boolean, a number, or a string.
fn text(heap: &Heap, value: Value) -> Result<Vec<u8>, Error> {
    match value {
        Value::Nil => Ok(b"nil".to_vec()),
        Value::Boolean(value) => Ok(value.to_string().into_bytes()),
        Value::String(handle) => heap.string_bytes(handle).map(<[u8]>::to_vec),
        number => number
            .to_number_text()
            .map(String::into_bytes)
            .ok_or(Error::NotIndexable("a value with no text yet")),
    }
}

/// Writes the text of each argument, separated by tabs, and a line feed, as `print` does.
fn print(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let mut line = Vec::new();
    for (index, &argument) in arguments.iter().enumerate() {
        if index > 0 {
            line.push(b'\t');
        }
        line.extend(text(call.heap(), argument)?);
    }
    line.push(b'\n');
    PRINTED.with_borrow_mut(|printed| printed.extend(line));
    Ok(())
}

/// Returns the text of its argument as a string, as `tostring` does.
fn tostring(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let argument = call.arguments().first().copied().unwrap_or(Value::Nil);
    let text = text(call.heap(), argument)?;
    let string = call.heap().create_string(&text)?;
    call.push(string)
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Returns the handle of the table at argument `index`.
fn table_argument(call: &NativeCall<'_>, index: usize) -> Result<Handle, Error> {
    match argument(call, index) {
        Value::Table(table) => Ok(table),
        other => Err(Error::NotIndexable(other.type_name())),
    }
}

/// Gives the table that is its first argument the metatable that is its second, or none for
/// `nil`, and returns the table, as `setmetatable` does.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = argument(call, 0);
    let metatable = match argument(call, 1) {
        Value::Table(metatable) => Some(metatable),
        _ => None,
    };
    call.heap().set_metatable(table, metatable)?;
    call.heap().increment(table)?;
    call.push(table)
}

/// Returns the metatable of its argument, or `nil`, as `getmetatable` does without `__metatable`.
fn getmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let value = argument(call, 0);
    let metatable = call
        .heap()
        .metatable(value)?
        .map_or(Value::Nil, Value::Table);
    call.heap().increment(metatable)?;
    call.push(metatable)
}

/// Returns the value of its second argument in the table that is its first, without metamethods.
fn rawget(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, key) = (table_argument(call, 0)?, argument(call, 1));
    let value = call.heap().table_get(table, key)?;
    call.push(value)
}

/// Sets the value of its second argument in the table that is its first to its third, without
/// metamethods, and returns the table.
fn rawset(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, key, value) = (
        table_argument(call, 0)?,
        argument(call, 1),
        argument(call, 2),
    );
    call.heap().table_set(table, key, value)?;
    call.heap().increment(Value::Table(table))?;
    call.push(Value::Table(table))
}

/// Returns whether its two arguments are equal without metamethods.
fn rawequal(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (a, b) = (argument(call, 0), argument(call, 1));
    let equal = call.heap().raw_equal(a, b)?;
    call.push(Value::Boolean(equal))
}

/// Returns the border of the table that is its argument, without metamethods.
fn rawlen(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = table_argument(call, 0)?;
    let length = call.heap().table_length(table)?;
    call.push(Value::Integer(length))
}

/// Returns the entry after its second argument in the table that is its first, as `next` does.
fn next(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, key) = (table_argument(call, 0)?, argument(call, 1));
    match call.heap().table_next(table, key)? {
        Some((key, value)) => call.push(key).and(call.push(value)),
        None => call.push(Value::Nil),
    }
}

/// Returns the name of its argument's type, as `type` does.
fn type_of(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let name = argument(call, 0).type_name();
    let string = call.heap().create_string(name.as_bytes())?;
    call.push(string)
}

/// Returns a new set of the values of the list or the tuple that is its argument, or an empty set
/// without one, as the base library's `set` will (M3.15).
fn set(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let values = match argument(call, 0) {
        Value::List(handle) | Value::Tuple(handle) => call.heap().elements(handle)?.to_vec(),
        _ => Vec::new(),
    };
    let set = call.heap().create_set(values.len())?;
    if let Value::Set(handle) = set {
        for value in values {
            call.heap().set_add(handle, value)?;
        }
    }
    call.push(set)
}

/// Returns the name of `mode`, as `collectgarbage` gives it.
const fn mode_name(mode: CollectorMode) -> &'static [u8] {
    match mode {
        CollectorMode::Incremental => b"incremental",
        CollectorMode::Generational => b"generational",
    }
}

/// Returns the parameter that `name` names in `collectgarbage("param", name)`.
fn param(name: &[u8]) -> Result<CollectorParam, Error> {
    match name {
        b"minormul" => Ok(CollectorParam::MinorMul),
        b"majorminor" => Ok(CollectorParam::MajorMinor),
        b"minormajor" => Ok(CollectorParam::MinorMajor),
        b"pause" => Ok(CollectorParam::Pause),
        b"stepmul" => Ok(CollectorParam::StepMul),
        b"stepsize" => Ok(CollectorParam::StepSize),
        _ => Err(Error::NotIndexable("an unknown parameter")),
    }
}

/// Returns the bytes of the string at argument `index`, or `default` when it is `nil`.
fn string_argument(
    call: &mut NativeCall<'_>,
    index: usize,
    default: &[u8],
) -> Result<Vec<u8>, Error> {
    match argument(call, index) {
        Value::String(handle) => call.heap().string_bytes(handle).map(<[u8]>::to_vec),
        _ => Ok(default.to_vec()),
    }
}

/// Runs the option its first argument names, `"collect"` by default, on the VM's loop collector,
/// as the memory spec's `collectgarbage` describes. `"collect"` returns 0, or `nil` inside a
/// finalizer, where no collection runs, as PUC-Rio Lua 5.5.1's returns `fail` there. The
/// finalizers a collection queues run at the safe point after the call.
fn collectgarbage(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let option = string_argument(call, 0, b"collect")?;
    let result = match option.as_slice() {
        b"collect" => {
            if call.heap().collect()? {
                Value::Integer(0)
            } else {
                Value::Nil
            }
        }
        b"step" => Value::Boolean(call.heap().collect()?),
        b"count" => {
            let bytes = u32::try_from(call.heap().bytes()).expect("a script's heap is small");
            Value::Float(f64::from(bytes) / 1024.0)
        }
        b"isrunning" => Value::Boolean(call.heap().is_automatic()),
        b"stop" | b"restart" => {
            call.heap().set_automatic(option == b"restart");
            Value::Integer(0)
        }
        b"incremental" | b"generational" => {
            let mode = if option == b"incremental" {
                CollectorMode::Incremental
            } else {
                CollectorMode::Generational
            };
            let previous = call.heap().set_collector_mode(mode);
            call.heap().create_string(mode_name(previous))?
        }
        b"param" => {
            let param = param(&string_argument(call, 1, b"")?)?;
            let previous = match argument(call, 2) {
                Value::Integer(value) => {
                    let value = u32::try_from(value).expect("a parameter fits");
                    call.heap().set_collector_param(param, value)
                }
                _ => call.heap().collector_param(param),
            };
            Value::Integer(i64::from(previous))
        }
        _ => return Err(Error::NotIndexable("an unknown option")),
    };
    call.push(result)
}

/// The native functions the scripts call by name.
const NATIVES: [(&str, NativeFunction); 11] = [
    ("print", print),
    ("tostring", tostring),
    ("setmetatable", setmetatable),
    ("getmetatable", getmetatable),
    ("rawget", rawget),
    ("rawset", rawset),
    ("rawequal", rawequal),
    ("rawlen", rawlen),
    ("next", next),
    ("type", type_of),
    ("collectgarbage", collectgarbage),
];

/// The native functions the scripts of lists, tuples, and sets call too.
const COLLECTIONS: [(&str, NativeFunction); 1] = [("set", set)];

/// Returns the path of `file` in the repository's `tests` folder.
fn path(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(file)
}

/// Compiles and runs the script `script`, and returns what it printed and its collection log.
fn run(script: &str, extra: &[(&str, NativeFunction)]) -> (Vec<u8>, Vec<Collection>) {
    let source = std::fs::read(path(script)).expect("the script exists");
    let lexed = lex(
        &source,
        SourceId::new(0),
        Origin::String,
        &Limits::default(),
    )
    .expect("the script lexes");
    let tree =
        CompactTree::build(&source, &lexed, &parse(&source, &lexed)).expect("the script parses");
    let prototype = compile(&source, &lexed, &tree).expect("the script compiles");

    let mut vm = Vm::with_seed(0).expect("a state");
    vm.heap_mut().record_collections();
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    for &(name, function) in NATIVES.iter().chain(extra) {
        let heap = vm.heap_mut();
        let native = heap.create_native(function).expect("a native function");
        let key = heap.create_string(name.as_bytes()).expect("a string");
        heap.table_set(globals, key, native).expect("a store");
        heap.release(key).expect("a release");
        heap.release(native).expect("a release");
    }
    PRINTED.with_borrow_mut(Vec::clear);
    vm.set_warning_sink(|warning| {
        PRINTED.with_borrow_mut(|printed| {
            printed.extend_from_slice(b"Lua warning: ");
            printed.extend_from_slice(warning);
            printed.push(b'\n');
        });
    });
    let chunk = vm.load(prototype).expect("the chunk loads");
    let results = vm.call(chunk, &[]).expect("the script runs to its end");
    assert_eq!(results, []);
    vm.heap_mut().release(chunk).expect("a release");
    let log = vm.heap().collections().to_vec();
    // Dropping the state runs the finalizers of the tables still marked, which may print.
    drop(vm);
    (PRINTED.with_borrow_mut(std::mem::take), log)
}

/// Checks that `script` prints the bytes of `expected`, and shows both as text when they differ,
/// in each of two runs, which must give the same collection log. Returns the log as text.
#[track_caller]
fn prints(script: &str, expected: &str) -> String {
    prints_with(script, expected, &[])
}

/// Checks that `script` prints the bytes of `expected`, as [`prints`] does, in a state whose
/// globals also hold the native functions of `extra`.
#[track_caller]
fn prints_with(script: &str, expected: &str, extra: &[(&str, NativeFunction)]) -> String {
    let expected = std::fs::read(path(expected)).expect("the output exists");
    let runs = [run(script, extra), run(script, extra)];
    for (printed, _) in &runs {
        assert_eq!(
            String::from_utf8_lossy(printed),
            String::from_utf8_lossy(&expected),
            "{script}"
        );
        assert_eq!(*printed, expected, "{script}");
    }
    assert_eq!(
        runs[0].1, runs[1].1,
        "{script}: two runs gave different logs"
    );
    runs[0]
        .1
        .iter()
        .map(|collection| format!("{collection}\n"))
        .collect()
}

/// Checks that the conformance script `name` prints what PUC-Rio Lua 5.5.1 printed for its twin,
/// and that its collection log matches the one stored for it, or stores it when
/// `LUNAFERRA_RECORD_LOGS` is set.
#[track_caller]
fn conforms(name: &str) {
    let log = prints(
        &format!("conformance/{name}.lua"),
        &format!("conformance/reference/{name}.out"),
    );
    let stored = path(&format!("conformance/logs/{name}.log"));
    if std::env::var_os("LUNAFERRA_RECORD_LOGS").is_some() {
        std::fs::write(&stored, &log).expect("the log is written");
    }
    let expected = std::fs::read_to_string(&stored).expect("the stored log exists");
    assert_eq!(
        log, expected,
        "{name}: the collection log differs from the stored one; if the change is meant, record \
         it again with LUNAFERRA_RECORD_LOGS=1 and read the difference"
    );
}

#[test]
fn arithmetic_prints_what_puc_rio_printed_for_its_twin() {
    conforms("arithmetic");
}

#[test]
fn tostring_prints_what_puc_rio_printed_for_its_twin() {
    conforms("tostring");
}

#[test]
fn metamethods_print_what_puc_rio_printed_for_their_twin() {
    conforms("metamethods");
}

#[test]
fn loops_are_collected_as_puc_rio_collected_their_twins() {
    conforms("gc");
}

#[test]
fn the_metamethods_extension_prints_its_written_output() {
    prints("extensions/metamethods.lua", "extensions/metamethods.out");
}

#[test]
fn the_finalizers_extension_prints_its_written_output() {
    prints(
        "extensions/gc/finalizers.lua",
        "extensions/gc/finalizers.out",
    );
}

#[test]
fn the_collection_order_extension_prints_its_written_output() {
    prints("extensions/gc/order.lua", "extensions/gc/order.out");
}

#[test]
fn the_resurrection_extension_prints_its_written_output() {
    prints(
        "extensions/gc/resurrected.lua",
        "extensions/gc/resurrected.out",
    );
}

#[test]
fn the_weak_tables_extension_prints_its_written_output() {
    prints("extensions/gc/weak.lua", "extensions/gc/weak.out");
}

#[test]
fn the_operators_extension_prints_its_written_output() {
    prints("extensions/operators.lua", "extensions/operators.out");
}

#[test]
fn the_truth_extension_prints_its_written_output() {
    prints_with("extensions/truth.lua", "extensions/truth.out", &COLLECTIONS);
}

#[test]
fn the_collections_extension_prints_its_written_output() {
    prints_with(
        "extensions/collections.lua",
        "extensions/collections.out",
        &COLLECTIONS,
    );
}
