//! Runs the scripts of the base library with the real base library, until the conformance runner
//! of M2.14 runs every script (ADR-0054: M2.13's scripts are checked in the standard library's
//! tests). Each test loads a script with `Vm::load_text`, naming its chunk `@` and its file name,
//! as `lua` names it, runs it in a state with seed 0 and the base library, drops the state, and
//! compares what the script printed with its `.out` file, byte for byte: for a conformance script,
//! the output PUC-Rio Lua 5.5.1 printed for its twin; for an extension script, the output written
//! from the standard library spec.
//!
//! Each script runs twice, and both runs must give the same output and the same collection log. A
//! conformance script's log must also match the one stored in `tests/conformance/logs/`, one line
//! for each collection, as [`Collection`] writes it. Running the tests with
//! `LUNAFERRA_RECORD_LOGS=1` writes the stored logs again instead; read the difference before
//! committing them. No output may hold an address: `0x` followed by 12 or more hexadecimal digits.
//!
//! Warnings go to a list of their own, as `lua` writes them to standard error, which the `.out`
//! files don't hold.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use lunaferra_stdlib::open_base;
use lunaferra_vm::{Arenas, Collection, Vm};

/// What a script printed, and the warnings it raised.
#[derive(Debug, Default)]
struct Printed {
    output: Vec<u8>,
    warnings: Vec<Vec<u8>>,
}

/// Returns the path of `file` in the repository's `tests` folder.
fn path(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(file)
}

/// Runs the script `script`, a path in the `tests` folder, and returns what it printed, the
/// warnings it raised, and its collection log.
fn run(script: &str) -> (Printed, Vec<Collection>) {
    let source = std::fs::read(path(script)).expect("the script exists");
    let file = script.rsplit('/').next().expect("a script has a file name");
    let printed = Rc::new(RefCell::new(Printed::default()));
    let mut vm = Vm::with_seed(0).expect("a state");
    vm.heap_mut().record_collections();
    open_base(&mut vm).expect("the base library opens");
    let sink = Rc::clone(&printed);
    vm.set_output_sink(move |line| sink.borrow_mut().output.extend_from_slice(line));
    let sink = Rc::clone(&printed);
    vm.set_warning_sink(move |warning| sink.borrow_mut().warnings.push(warning.to_vec()));
    let chunk = vm
        .load_text(&source, format!("@{file}").as_bytes(), None)
        .expect("the script compiles");
    let results = vm.call(chunk, &[]).expect("the script runs to its end");
    assert_eq!(results, []);
    vm.heap_mut().release(chunk).expect("a release");
    let log = vm.heap().collections().to_vec();
    drop(vm);
    let printed = Rc::try_unwrap(printed)
        .expect("the state is dropped")
        .into_inner();
    (printed, log)
}

/// Returns whether `output` holds an address: `0x` followed by 12 or more hexadecimal digits.
fn holds_an_address(output: &[u8]) -> bool {
    output.windows(2).enumerate().any(|(start, pair)| {
        pair == b"0x"
            && output[start + 2..]
                .iter()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count()
                >= 12
    })
}

/// Checks that `script` prints the bytes of `expected`, and shows both as text when they differ,
/// in each of two runs, which must give the same collection log and raise the warnings
/// `warnings`. Returns the log as text.
#[track_caller]
fn prints(script: &str, expected: &str, warnings: &[&[u8]]) -> String {
    let expected = std::fs::read(path(expected)).expect("the output exists");
    let runs = [run(script), run(script)];
    for (printed, _) in &runs {
        assert_eq!(
            String::from_utf8_lossy(&printed.output),
            String::from_utf8_lossy(&expected),
            "{script}"
        );
        assert_eq!(printed.output, expected, "{script}");
        assert!(!holds_an_address(&printed.output), "{script}");
        assert_eq!(printed.warnings, warnings, "{script}");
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

#[test]
fn the_base_library_prints_what_puc_rio_printed_for_its_twin() {
    let log = prints(
        "conformance/base.lua",
        "conformance/reference/base.out",
        &[b"@off"],
    );
    let stored = path("conformance/logs/base.log");
    if std::env::var_os("LUNAFERRA_RECORD_LOGS").is_some() {
        std::fs::write(&stored, &log).expect("the log is written");
    }
    let expected = std::fs::read_to_string(&stored).expect("the stored log exists");
    assert_eq!(
        log, expected,
        "base: the collection log differs from the stored one; if the change is meant, record it \
         again with LUNAFERRA_RECORD_LOGS=1 and read the difference"
    );
}

#[test]
fn the_object_ids_extension_prints_its_written_output() {
    prints(
        "extensions/object_ids.lua",
        "extensions/object_ids.out",
        &[],
    );
}

#[test]
fn the_positions_extension_prints_its_written_output() {
    prints("extensions/positions.lua", "extensions/positions.out", &[]);
}

#[test]
fn an_address_is_found_in_output_and_an_id_is_not() {
    assert!(holds_an_address(b"table: 0x5581f1a3c2a0\n"));
    assert!(!holds_an_address(b"table: 0x5581f1a3c2a\n"));
    assert!(!holds_an_address(b"table: #42\n"));
    assert!(!holds_an_address(b"0x"));
}
