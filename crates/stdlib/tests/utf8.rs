//! Tests of the `utf8` library that its conformance script can't make: the cases where Lunaferra
//! differs from PUC-Rio Lua 5.5.1 on purpose, such as arguments that convert nothing (ADR-0023),
//! floats that don't stand in for integers (ADR-0024), and the control value of `codes`'s iteration
//! function; results too many for the stack; and the work units each function counts under the
//! limits a host sets (ADR-0064). Each runs Lunaferra source in a state with the base, string, and
//! `utf8` libraries, through `Vm::load_text`.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_string, open_utf8};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base, string, and `utf8` libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with seed 0 and the base, string, and `utf8` libraries, whose output it
    /// keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_utf8(&mut vm).expect("the utf8 library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Compiles `source`, and returns the function, which the caller releases.
    fn load(&mut self, source: &str) -> Value {
        self.vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles")
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let chunk = self.load(source);
        let results = self.vm.call(chunk, &[]);
        self.vm.heap_mut().release(chunk).expect("a release");
        match results {
            Ok(values) => {
                self.release(&values);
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

    /// Releases each of `values`.
    fn release(&mut self, values: &[Value]) {
        for &value in values {
            self.vm.heap_mut().release(value).expect("a release");
        }
    }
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

/// Returns the least instruction limit at which the function that `function` evaluates to runs
/// with `arguments`, 0 when it counts no work, which is what it counts, since a call from the host
/// counts none of its own.
fn units(function: &str, arguments: &str) -> u64 {
    let runs_within = |limit: u64| {
        let mut state = State::new();
        let source = if arguments.is_empty() {
            format!("return {function}")
        } else {
            format!("return {function}, {arguments}")
        };
        let chunk = state.load(&source);
        let values = state.vm.call(chunk, &[]).expect("the chunk runs");
        state.vm.heap_mut().release(chunk).expect("a release");
        state
            .vm
            .heap_mut()
            .set_limits(Limits::default().instructions(limit));
        let result = state.vm.call(values[0], &values[1..]);
        state.vm.heap_mut().set_limits(Limits::default());
        state.release(&values);
        match result {
            Ok(results) => {
                state.release(&results);
                true
            }
            Err(error) => {
                assert_eq!(
                    error,
                    Error::InstructionLimit { limit },
                    "{function}({arguments})"
                );
                false
            }
        }
    };
    if runs_within(0) {
        return 0;
    }
    let (mut low, mut high) = (0, 1 << 20);
    assert!(
        runs_within(high),
        "{function}({arguments}) runs within 2^20 units"
    );
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if runs_within(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[test]
fn no_utf8_function_converts_a_number_or_a_numeric_string() {
    // PUC-Rio converts each of these arguments; Lunaferra converts none (ADR-0023).
    let string = "string expected, got number";
    let number = "number expected, got string";
    let cases = [
        ("len", "1", 1, string),
        ("len", "'a', '0'", 2, number),
        ("len", "'a', 0, '1'", 3, number),
        ("codepoint", "1", 1, string),
        ("codepoint", "'a', '0'", 2, number),
        ("codepoint", "'a', 0, '1'", 3, number),
        ("char", "'65'", 1, number),
        ("char", "65, '66'", 2, number),
        ("offset", "1, 0", 1, string),
        ("offset", "'a', '0'", 2, number),
        ("offset", "'a', 0, '0'", 3, number),
        ("codes", "1", 1, string),
    ];
    let mut state = State::new();
    for (name, arguments, n, message) in cases {
        let source = format!("print(pcall(utf8.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'utf8.{name}' ({message})\n"
            )),
            "{source}"
        );
    }
}

#[test]
fn no_utf8_function_takes_a_float_for_an_integer() {
    // PUC-Rio takes a float with an integer value; Lunaferra takes none (ADR-0024).
    let cases = [
        ("len", "'a', 0.0", 2),
        ("len", "'a', 0, 1.0", 3),
        ("codepoint", "'a', 0.0", 2),
        ("codepoint", "'a', 0, 1.0", 3),
        ("char", "65.0", 1),
        ("char", "65, 66.0", 2),
        ("offset", "'a', 0.0", 2),
        ("offset", "'a', 0, 0.0", 3),
    ];
    let mut state = State::new();
    for (name, arguments, n) in cases {
        let source = format!("print(pcall(utf8.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'utf8.{name}' (integer expected, got float)\n"
            )),
            "{source}"
        );
    }
}

#[test]
fn lax_raises_what_a_bool_metamethod_raises() {
    // `lax` is tested by Python's truth, which calls `__bool` (ADR-0064), and the function stops
    // with the error that `__bool` raises.
    let cases = [
        "utf8.len, 'a', 0, 1, no",
        "utf8.codepoint, 'a', 0, 1, no",
        "utf8.codes, 'a', no",
    ];
    let mut state = State::new();
    for arguments in cases {
        let source = format!(
            "local no = setmetatable({{}}, {{__bool = function() error('no truth') end}}) \
             print(pcall({arguments}))"
        );
        assert_eq!(
            state.run(&source),
            Ok("false\ttest:1: no truth\n".to_owned()),
            "{source}"
        );
    }
}

#[test]
fn the_iteration_function_reads_a_control_that_is_not_an_integer_as_minus_1() {
    // PUC-Rio's `lua_tointeger` reads a value it can't convert as 0, its first control value,
    // which is Lunaferra's -1; a float is no integer, so it starts over too (ADR-0024).
    prints(
        "local next = utf8.codes('ab') \
         print(next('ab', -1)) \
         print(next('ab', 0)) \
         print(next('ab', 0.0)) \
         print(next('ab', nil)) \
         print(next('ab', '0')) \
         print(next('ab', 1))",
        "0\t97\n1\t98\n0\t97\n0\t97\n0\t97\n\n",
    );
    // The largest integer wraps to the smallest, past every string's end.
    prints(
        "local next = utf8.codes('ab') print(select('#', next('ab', 9223372036854775807)))",
        "0\n",
    );
}

#[test]
fn codepoint_refuses_more_values_than_the_stack_has_room_for() {
    // Each count either fits on the stack and codepoint returns that many values, or doesn't and
    // codepoint raises its error, never the stack's, and the counts that fit are those below a
    // bound.
    let mut state = State::new();
    let printed = state
        .run(
            "for n = 999970, 1000001 do \
                 local s = string.rep('a', n) \
                 local count = function() return select('#', utf8.codepoint(s, 0, n)) end \
                 local ok, result = pcall(count) \
                 print(n, ok, result) \
             end",
        )
        .expect("the script runs");
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 31, "{printed}");
    let fits = lines
        .iter()
        .take_while(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            fields[1] == "true" && fields[0] == fields[2]
        })
        .count();
    assert!(fits > 0 && fits < 31, "{printed}");
    for line in &lines[fits..] {
        assert!(
            line.ends_with("\tfalse\ttest:1: stack overflow (string slice too long)"),
            "{line}"
        );
    }
}

#[test]
fn each_function_counts_a_work_unit_for_each_byte_it_touches() {
    // len and codepoint count each byte of their range, char each byte it makes, offset each
    // byte it moves over, and the iteration function each byte from its position to the end of
    // the character it returns (ADR-0064).
    let continued = "'a' + string.rep('\\x80', 100)";
    for (function, arguments, expected) in [
        ("utf8.len", "'abc'".to_owned(), 3),
        ("utf8.len", "'abc', 1".to_owned(), 2),
        ("utf8.len", "'abc', 3".to_owned(), 0),
        ("utf8.len", "'a\u{f1}b'".to_owned(), 4),
        ("utf8.len", "'a\\xffb'".to_owned(), 3),
        ("utf8.codepoint", "'abc'".to_owned(), 1),
        ("utf8.codepoint", "'abc', 0, 3".to_owned(), 3),
        ("utf8.codepoint", "'abc', 2, 1".to_owned(), 0),
        ("utf8.char", String::new(), 0),
        ("utf8.char", "65, 0x10FFFF".to_owned(), 5),
        ("utf8.char", "0x7FFFFFFF".to_owned(), 6),
        ("utf8.offset", "'a\u{f1}b', 2".to_owned(), 3),
        ("utf8.offset", "'a\u{f1}b', 0, 2".to_owned(), 2),
        ("utf8.offset", "'a\u{f1}b', -1".to_owned(), 1),
        ("utf8.offset", "'a\u{f1}b', 9".to_owned(), 4),
        ("utf8.offset", format!("{continued}, 0, -1"), 100),
        ("utf8.offset", format!("{continued}, 1"), 101),
        ("utf8.offset", format!("{continued}, -1"), 101),
        ("utf8.codes", "'a\u{f1}b'".to_owned(), 0),
        ("(utf8.codes(''))", "'a\u{f1}b', -1".to_owned(), 1),
        ("(utf8.codes(''))", "'a\u{f1}b', 0".to_owned(), 2),
        ("(utf8.codes(''))", "'a\u{f1}b', 1".to_owned(), 2),
        ("(utf8.codes(''))", "'a\u{f1}b', 3".to_owned(), 0),
        ("(utf8.codes(''))", format!("{continued}, 0"), 100),
    ] {
        assert_eq!(
            units(function, &arguments),
            expected,
            "{function}({arguments})"
        );
    }
}
