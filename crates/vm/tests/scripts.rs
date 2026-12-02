//! Runs the conformance and extension scripts of the operators through the VM, until the
//! conformance runner of M2.14 runs every script with the base library (ADR-0047: M2.9's scripts
//! are checked in the VM's tests). Each test compiles a script, runs it in a state whose globals
//! hold a `print` and a `tostring` of the test's own, and compares what the script printed with its
//! `.out` file, byte for byte: for a conformance script, the output PUC-Rio Lua 5.5.1 printed for
//! its twin; for an extension script, the output written from the language spec.
//!
//! The test's `print` writes its arguments as the base library's will, separated by tabs and
//! ended by a line feed, and its `tostring` gives the same text. Both take only `nil`, booleans,
//! numbers, and strings, whose text needs no object ID; the scripts print nothing else.

use std::cell::RefCell;
use std::path::PathBuf;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Heap, NativeCall, NativeFunction, Value, Vm};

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

/// The native functions the scripts call by name.
const NATIVES: [(&str, NativeFunction); 2] = [("print", print), ("tostring", tostring)];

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
    let chunk = vm.load(prototype).expect("the chunk loads");
    let results = vm.call(chunk, &[]).expect("the script runs to its end");
    assert_eq!(results, []);
    vm.heap_mut().release(chunk).expect("a release");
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
fn the_operators_extension_prints_its_written_output() {
    prints("extensions/operators.lua", "extensions/operators.out");
}

#[test]
fn the_truth_extension_prints_its_written_output() {
    prints("extensions/truth.lua", "extensions/truth.out");
}
