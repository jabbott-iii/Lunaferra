//! Runs the conformance and extension scripts of the operators and the metamethods through the VM,
//! until the conformance runner of M2.14 runs every script with the base library (ADR-0047 and
//! ADR-0048: M2.9's and M2.10's scripts are checked in the VM's tests). Each test compiles a
//! script, runs it in a state whose globals hold base functions of the test's own, drops the
//! state, and compares what the script printed with its `.out` file, byte for byte: for a
//! conformance script, the output PUC-Rio Lua 5.5.1 printed for its twin; for an extension script,
//! the output written from the language spec.
//!
//! The test's `print` writes its arguments as the base library's will, separated by tabs and
//! ended by a line feed, and its `tostring` gives the same text. Both take only `nil`, booleans,
//! numbers, and strings, whose text needs no object ID; the scripts print nothing else. Its
//! `setmetatable`, `getmetatable`, `rawget`, `rawset`, `rawequal`, `rawlen`, `next`, and `type`
//! do what the base library's do for the values the scripts give them, without checking their
//! arguments, and its `collectgarbage` does nothing but return 0: the finalizers that wait run at
//! the safe point after its call, and every other object is freed when its last reference goes. A
//! warning goes to the output as `lua` writes one to standard error, after `Lua warning: `.

use std::cell::RefCell;
use std::path::PathBuf;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, NativeFunction, Value, Vm};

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

/// Returns 0, as `collectgarbage()` does. The finalizers that wait run at the safe point after
/// the call.
fn collectgarbage(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.push(Value::Integer(0))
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

/// Returns the path of `file` in the repository's `tests` folder.
fn path(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(file)
}

/// Compiles and runs the script `script`, and returns what it printed.
fn run(script: &str) -> Vec<u8> {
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
    // Dropping the state runs the finalizers of the tables still marked, which may print.
    drop(vm);
    PRINTED.with_borrow_mut(std::mem::take)
}

/// Checks that `script` prints the bytes of `expected`, and shows both as text when they differ.
#[track_caller]
fn prints(script: &str, expected: &str) {
    let printed = run(script);
    let expected = std::fs::read(path(expected)).expect("the output exists");
    assert_eq!(
        String::from_utf8_lossy(&printed),
        String::from_utf8_lossy(&expected),
        "{script}"
    );
    assert_eq!(printed, expected, "{script}");
}

#[test]
fn arithmetic_prints_what_puc_rio_printed_for_its_twin() {
    prints(
        "conformance/arithmetic.lua",
        "conformance/reference/arithmetic.out",
    );
}

#[test]
fn tostring_prints_what_puc_rio_printed_for_its_twin() {
    prints(
        "conformance/tostring.lua",
        "conformance/reference/tostring.out",
    );
}

#[test]
fn metamethods_print_what_puc_rio_printed_for_their_twin() {
    prints(
        "conformance/metamethods.lua",
        "conformance/reference/metamethods.out",
    );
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
fn the_weak_tables_extension_prints_its_written_output() {
    prints("extensions/gc/weak.lua", "extensions/gc/weak.out");
}

#[test]
fn the_operators_extension_prints_its_written_output() {
    prints("extensions/operators.lua", "extensions/operators.out");
}

#[test]
fn the_truth_extension_prints_its_written_output() {
    prints("extensions/truth.lua", "extensions/truth.out");
}
