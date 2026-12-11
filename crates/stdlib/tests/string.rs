//! Tests of the string library that its conformance scripts can't make: the cases where Lunaferra
//! differs from PUC-Rio Lua 5.5.1 on purpose, such as arguments that convert nothing (ADR-0023),
//! `find`'s plain flag tested by Python's truth (ADR-0025), and `gsub`, which refuses numbers
//! (ADR-0060); results too long for the stack or for memory; and the work units and the memory room
//! that each function asks for before its work, under the limits a host sets (ADR-0060). Each runs
//! Lunaferra source in a state with the base and string libraries, through `Vm::load_text`, and
//! the strings a test needs long are made by the host, which counts no work for them.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_string};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base and string libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with seed 0 and the base and string libraries, whose output it keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Runs `source` with `arguments` under `limits`, and returns how many results it returned, or
    /// the error that stopped it. The state has no limits again afterward.
    fn call(&mut self, source: &str, arguments: &[Value], limits: Limits) -> Result<usize, Error> {
        let chunk = self
            .vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles");
        self.vm.heap_mut().set_limits(limits);
        let results = self.vm.call(chunk, arguments);
        let heap = self.vm.heap_mut();
        heap.set_limits(Limits::none());
        heap.release(chunk).expect("a release");
        results.map(|values| {
            let count = values.len();
            for value in values {
                heap.release(value).expect("a release");
            }
            count
        })
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.output.borrow_mut().clear();
        match self.call(source, &[], Limits::none()) {
            Ok(_) => Ok(String::from_utf8_lossy(&self.output.borrow()).into_owned()),
            Err(error) => {
                let text = String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned();
                if let Error::Value(value) = error {
                    self.vm.heap_mut().release(value).expect("a release");
                }
                Err(text)
            }
        }
    }

    /// Returns a string of `bytes`, which the host makes, so it counts no work units.
    fn string(&mut self, bytes: &[u8]) -> Value {
        self.vm.heap_mut().create_string(bytes).expect("a string")
    }

    /// Returns a string of `len` bytes, each `x`, which the host makes, so it counts no work units.
    fn subject(&mut self, len: usize) -> Value {
        self.string(&vec![b'x'; len])
    }

    /// Returns `string.<name>`, without a counted reference of its own: the library keeps it.
    fn function(&mut self, name: &str) -> Value {
        let chunk = self
            .vm
            .load_text(format!("return string.{name}").as_bytes(), b"=get", None)
            .expect("the source compiles");
        let results = self.vm.call(chunk, &[]).expect("the chunk runs");
        let heap = self.vm.heap_mut();
        heap.release(chunk).expect("a release");
        let [function] = results[..] else {
            panic!("the chunk returns one value: {results:?}");
        };
        heap.release(function).expect("a release");
        function
    }

    /// Calls `function` with `arguments`, which it doesn't release, under `limits`, and returns how
    /// many results it returned, or the error that stopped it. The state has no limits again
    /// afterward.
    fn call_function(
        &mut self,
        function: Value,
        arguments: &[Value],
        limits: Limits,
    ) -> Result<usize, Error> {
        self.vm.heap_mut().set_limits(limits);
        let results = self.vm.call(function, arguments);
        let heap = self.vm.heap_mut();
        heap.set_limits(Limits::none());
        results.map(|values| {
            let count = values.len();
            for value in values {
                heap.release(value).expect("a release");
            }
            count
        })
    }

    /// Runs `source` with a string of `len` bytes made by the host as its argument, under `limits`,
    /// and returns how many results it returned, or the error that stopped it.
    fn call_with_subject(
        &mut self,
        source: &str,
        len: usize,
        limits: Limits,
    ) -> Result<usize, Error> {
        let subject = self.subject(len);
        let results = self.call(source, &[subject], limits);
        self.vm.heap_mut().release(subject).expect("a release");
        results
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

/// Returns the least limit above `low` and up to `high` at which `passes` holds, by bisection,
/// after checking that it fails at `low` and holds at `high`.
fn least(mut low: u64, mut high: u64, passes: impl Fn(u64) -> bool) -> u64 {
    assert!(!passes(low), "the search starts where the script fails");
    assert!(passes(high), "the search ends where the script runs");
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if passes(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[test]
fn no_string_function_converts_a_number_or_a_numeric_string() {
    // PUC-Rio converts each of these arguments; Lunaferra converts none (ADR-0023).
    let string = "string expected, got number";
    let number = "number expected, got string";
    let cases = [
        ("byte", "65", 1, string),
        ("byte", "'A', '0'", 2, number),
        ("byte", "'A', 0, '1'", 3, number),
        ("char", "'65'", 1, number),
        ("find", "123, '2'", 1, string),
        ("find", "'123', 2", 2, string),
        ("find", "'123', '2', '0'", 3, number),
        ("gmatch", "123, '2'", 1, string),
        ("gmatch", "'123', 2", 2, string),
        ("gmatch", "'123', '2', '0'", 3, number),
        ("gsub", "123, '2', ''", 1, string),
        ("gsub", "'123', 2, ''", 2, string),
        ("gsub", "'123', '2', '', '1'", 4, number),
        ("len", "123", 1, string),
        ("lower", "123", 1, string),
        ("match", "123, '2'", 1, string),
        ("match", "'123', 2", 2, string),
        ("match", "'123', '2', '0'", 3, number),
        ("rep", "1, 2", 1, string),
        ("rep", "'x', '2'", 2, number),
        ("rep", "'x', 2, 0", 3, string),
        ("reverse", "123", 1, string),
        ("sub", "123, 0", 1, string),
        ("sub", "'123', '0'", 2, number),
        ("sub", "'123', 0, '1'", 3, number),
        ("upper", "123", 1, string),
        ("format", "1", 1, string),
        ("format", "'%d', '1'", 2, number),
        ("format", "'%x', '1'", 2, number),
        ("format", "'%c', '65'", 2, number),
        ("format", "'%f', '1'", 2, number),
        ("format", "'%a', '1'", 2, number),
        ("pack", "1", 1, string),
        ("pack", "'i4', '1'", 2, number),
        ("pack", "'I4', '1'", 2, number),
        ("pack", "'d', '1'", 2, number),
        ("pack", "'c1', 1", 2, string),
        ("pack", "'s', 1", 2, string),
        ("pack", "'z', 1", 2, string),
        ("packsize", "4", 1, string),
        ("unpack", "1, 'x'", 1, string),
        ("unpack", "'b', 1", 2, string),
        ("unpack", "'b', 'x', '0'", 3, number),
    ];
    let mut state = State::new();
    for (name, arguments, n, message) in cases {
        let source = format!("print(pcall(string.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'string.{name}' ({message})\n"
            )),
            "{source}"
        );
    }
}

#[test]
fn format_takes_no_float_for_an_integer_conversion() {
    // PUC-Rio takes a float with an integer value; Lunaferra takes none (ADR-0024).
    for conversion in ["c", "d", "i", "u", "o", "x", "X"] {
        prints(
            &format!("print(pcall(string.format, '%{conversion}', 65.0))"),
            "false\tbad argument #2 to 'string.format' (integer expected, got float)\n",
        );
    }
}

#[test]
fn pack_and_unpack_take_no_float_for_an_integer() {
    // PUC-Rio takes a float with an integer value; Lunaferra takes none (ADR-0024).
    for option in ["b", "B", "h", "H", "i", "I", "l", "L", "j", "J", "T", "i16"] {
        prints(
            &format!("print(pcall(string.pack, '{option}', 65.0))"),
            "false\tbad argument #2 to 'string.pack' (integer expected, got float)\n",
        );
    }
    prints(
        "print(pcall(string.unpack, 'b', 'x', 0.0))",
        "false\tbad argument #3 to 'string.unpack' (integer expected, got float)\n",
    );
    // A float for a float option and an integer for one both work.
    prints(
        "print(string.unpack('<d f', string.pack('<d f', 2, 0.5)))",
        "2.0\t0.5\t12\n",
    );
}

#[test]
fn format_writes_object_ids_where_puc_rio_writes_addresses() {
    // ADR-0019: `%p` writes an object's ID, given the first time it is asked for, and `(null)`
    // for a value that is no object, as PUC-Rio does.
    prints(
        "local t, s = {}, 'text' \
         print(string.format('%p %p %p|%6p|%-6p|%p', t, s, t, print, nil, false), f'{t}')",
        "#1 #2 #1|    #3|(null)|(null)\ttable: #1\n",
    );
}

#[test]
fn format_counts_a_work_unit_for_each_percent_sign_it_writes() {
    // `%%` writes one byte, so a format of `count` of them needs `count` units, and one fewer
    // stops it at the instruction limit before the last.
    let needs = |count: usize| {
        least(0, 1 << 20, |limit| {
            let mut state = State::new();
            let format = state.function("format");
            let text = state
                .vm
                .heap_mut()
                .create_string(&b"%%".repeat(count))
                .expect("a string");
            let results =
                state.call_function(format, &[text], Limits::default().instructions(limit));
            state.vm.heap_mut().release(text).expect("a release");
            match &results {
                Ok(count) => assert_eq!(*count, 1),
                Err(error) => assert_eq!(*error, Error::InstructionLimit { limit }),
            }
            results.is_ok()
        })
    };
    assert_eq!(needs(1100) - needs(1000), 100);
}

#[test]
fn format_makes_room_for_the_id_that_p_gives_under_the_memory_limit() {
    // An object's first ID counts 32 bytes, kept while the object lives, so `%p` of an object
    // without one needs 32 bytes more room than `%p` of one with an ID, and with no room it stops
    // at the memory limit before it gives one. `run` returns the call's result count, or `()` for
    // the memory limit, and then the IDs of another table and of the table, asked for in that
    // order after the call, so the other table gets ID 1 only if the call gave the table none.
    let run = |named: bool, room: u64| {
        let mut state = State::new();
        let format = state.function("format");
        let heap = state.vm.heap_mut();
        let spec = heap.create_string(b"%p").expect("a string");
        let table = heap.create_table(0, 0).expect("a table");
        let other = heap.create_table(0, 0).expect("a table");
        if named {
            assert_eq!(heap.object_id(table), Ok(Some(1)));
        }
        // After this collection, the one that the memory limit runs first finds nothing to free.
        state.vm.collect().expect("a collection");
        let limit = state.vm.heap().bytes() + room;
        let results = state
            .call_function(format, &[spec, table], Limits::default().memory(limit))
            .map_err(|error| assert_eq!(error, Error::MemoryLimit { limit }));
        let heap = state.vm.heap_mut();
        let ids = (heap.object_id(other), heap.object_id(table));
        for value in [spec, table, other] {
            heap.release(value).expect("a release");
        }
        (results, ids)
    };
    assert_eq!(run(false, 0), (Err(()), (Ok(Some(1)), Ok(Some(2)))));
    let needs = |named| least(0, 1000, |room| run(named, room).0.is_ok());
    assert_eq!(needs(false) - needs(true), 32);
    assert_eq!(
        run(false, needs(false)),
        (Ok(1), (Ok(Some(2)), Ok(Some(1))))
    );
}

#[test]
fn strings_index_the_library_and_have_no_arithmetic_metamethods() {
    prints(
        "local mt = getmetatable('') \
         print(mt.__index == string, mt.__add, mt.__unm, ('x'):rep(3), ('%d'):len())",
        "true\tnil\tnil\txxx\t2\n",
    );
    prints(
        "print(pcall(function() return '10' + 1 end))",
        "false\ttest:1: attempt to add a 'string' with a 'number'\n",
    );
    prints(
        "print(pcall(function() return (5):len() end))",
        "false\ttest:1: attempt to index a number value\n",
    );
}

#[test]
fn find_tests_its_plain_flag_by_python_s_truth() {
    // Where the flag is false, `.` is a pattern that matches the first byte; where it is true, the
    // search finds the `.` itself.
    let pattern = "0\t1\n";
    let plain = "1\t2\n";
    let cases = [
        ("nil", pattern),
        ("false", pattern),
        ("0", pattern),
        ("0.0", pattern),
        ("''", pattern),
        ("[]", pattern),
        ("{}", pattern),
        (
            "setmetatable({}, {__bool = function() return false end})",
            pattern,
        ),
        ("true", plain),
        ("1", plain),
        ("'no'", plain),
        ("{0}", plain),
        ("setmetatable({}, {})", plain),
        (
            "setmetatable({}, {__bool = function() return true end})",
            plain,
        ),
    ];
    let mut state = State::new();
    for (flag, expected) in cases {
        let source = format!("print(('a.c'):find('.', 0, {flag}))");
        assert_eq!(state.run(&source), Ok(expected.to_owned()), "{source}");
    }
    prints(
        "print(pcall(string.find, 'a', 'a', 0, setmetatable({}, {__bool = function() return 1 end})))",
        "false\t'__bool' must return a boolean, not a number value\n",
    );
}

#[test]
fn gsub_refuses_a_number_as_its_replacement_or_from_a_function_or_a_table() {
    prints(
        "print(pcall(string.gsub, 'abc', 'b', 1))",
        "false\tbad argument #3 to 'string.gsub' (string/function/table expected, got number)\n",
    );
    prints(
        "print(pcall(string.gsub, 'abc', 'b'))",
        "false\tbad argument #3 to 'string.gsub' (string/function/table expected, got no value)\n",
    );
    prints(
        "print(pcall(string.gsub, 'abc', 'b', function() return 1 end))",
        "false\tinvalid replacement value (a number)\n",
    );
    prints(
        "print(pcall(string.gsub, 'abc', 'b', {b = 2.5}))",
        "false\tinvalid replacement value (a number)\n",
    );
    prints(
        "print(pcall(function() return ('abc'):gsub('b', {b = 1}) end))",
        "false\ttest:1: invalid replacement value (a number)\n",
    );
}

#[test]
fn gsub_keeps_a_match_for_nil_or_false_and_refuses_other_values() {
    prints(
        "print(string.gsub('abc', '%w', {a = 'A', b = false}))",
        "Abc\t3\n",
    );
    prints(
        "print(string.gsub('abc', '%w', function(c) if c == 'c' then return 'C' end end))",
        "abC\t3\n",
    );
    prints(
        "print(pcall(string.gsub, 'abc', 'b', {b = {}}))",
        "false\tinvalid replacement value (a table)\n",
    );
    prints(
        "print(pcall(string.gsub, 'abc', 'b', function() return true end))",
        "false\tinvalid replacement value (a boolean)\n",
    );
}

#[test]
fn gsub_raises_for_an_unfinished_capture_only_where_it_reads_the_capture() {
    // A function or a table always reads the first capture; a replacement string only for `%1`.
    prints(
        "print(pcall(string.gsub, 'a', '(a', print))",
        "false\tunfinished capture\n",
    );
    prints(
        "print(pcall(string.gsub, 'a', '(a', {}))",
        "false\tunfinished capture\n",
    );
    prints(
        "print(pcall(string.gsub, 'a', '(a', '%1'))",
        "false\tunfinished capture\n",
    );
    prints("print(string.gsub('a', '(a', 'x'))", "x\t1\n");
}

#[test]
fn a_result_too_long_for_the_stack_or_for_memory_raises_an_error_a_script_can_catch() {
    // The register stack holds 1,000,000 values.
    prints(
        "print(pcall(string.byte, ('x'):rep(1000001), 0, -1))",
        "false\tstack overflow (string slice too long)\n",
    );
    prints(
        "local s = ('x'):rep(999990) print(select('#', s:byte(0, #s)))",
        "999990\n",
    );
    // No system gives a string of 2^62 bytes, and PUC-Rio refuses one longer than 2^63 - 1 bytes.
    prints(
        "print(pcall(string.rep, 'x', 1 << 62))",
        "false\tnot enough memory\n",
    );
    prints(
        "print(pcall(string.rep, 'xy', 1 << 62))",
        "false\tresulting string too large\n",
    );
    prints(
        "print(pcall(string.rep, 'x', 1 << 62, 'y'))",
        "false\tresulting string too large\n",
    );
    prints(
        "print(#string.rep('', 1 << 62), #string.rep('x', 0), #string.rep('x', -1 << 62))",
        "0\t0\t0\n",
    );
    // `unpack` returns each value and the position after them, as PUC-Rio's `luaL_checkstack`
    // allows.
    prints(
        "print(pcall(string.unpack, ('b'):rep(1000001), ('x'):rep(1000001)))",
        "false\tstack overflow (too many results)\n",
    );
    prints(
        "print(pcall(string.unpack, ('f'):rep(1000001), ('\\0'):rep(4000004)))",
        "false\tstack overflow (too many results)\n",
    );
    prints(
        "local s = ('x'):rep(999989) print(select('#', ('b'):rep(#s):unpack(s)))",
        "999990\n",
    );
    prints(
        "print(pcall(string.pack, string.format('c%d', 1 << 62), ''))",
        "false\tnot enough memory\n",
    );
}

/// Sources whose work grows with the length of their argument `s`, a string of `x` bytes, each
/// with the work units it counts for each byte of `s`.
const WORK: [(&str, u64); 25] = [
    // A unit for each byte made, or each value returned.
    ("local s = ... return s:sub(0)", 1),
    ("local s = ... return s:format()", 1),
    ("local s = ... return ('%s'):format(s)", 1),
    ("local s = ... return ('%q'):format(s)", 1),
    ("local s = ... return ('%s|%5.2s'):format(s, s)", 1),
    ("local s = ... return s:upper()", 1),
    ("local s = ... return s:lower()", 1),
    ("local s = ... return s:reverse()", 1),
    ("local s = ... return s:byte(0, #s)", 1),
    ("local s = ... return s:rep(3)", 3),
    ("local s = ... return s:rep(2, s)", 3),
    // The replacement string is copied, then added once for the one match.
    ("local s = ... return ('x'):gsub('x', s)", 2),
    // A plain search compares the first byte of the pattern at each start.
    ("local s = ... return s:find('y')", 1),
    ("local s = ... return s:find('y', 0, true)", 1),
    // The matcher tries the item `y` and tests its class at each start.
    ("local s = ... return s:match('y')", 2),
    ("local s = ... for _ in s:gmatch('y') do end", 2),
    ("local s = ... return s:gsub('y', '')", 2),
    // A unit for each item a format holds, here each `x`, and for each byte `pack` writes or each
    // byte of a string `unpack` returns.
    ("local s = ... return s:packsize()", 1),
    ("local s = ... return s:pack()", 2),
    ("local s = ... return s:unpack(s)", 1),
    ("local s = ... return ('b'):rep(#s):unpack(s)", 2),
    ("local s = ... return string.pack('z', s)", 1),
    ("local s = ... return string.pack('s', s)", 1),
    // The format is padded past 40 bytes, so that it isn't interned: the probes that interning
    // `c1000` and `c1100` take differ with the other short strings in the state, and `pack` and
    // `unpack` skip spaces.
    (
        "local s = ... return string.pack(string.format('c%-40d', #s), '')",
        1,
    ),
    (
        "local s = ... return string.unpack(string.format('c%-40d', #s), s)",
        1,
    ),
];

#[test]
fn each_string_function_counts_its_work_as_work_units() {
    // Under the least instruction limit a source runs within, 100 bytes more need 100 units more
    // for each unit it counts for a byte.
    let needs = |source: &str, len: usize| {
        least(0, 1 << 20, |limit| {
            State::new()
                .call_with_subject(source, len, Limits::default().instructions(limit))
                .is_ok()
        })
    };
    for (source, per_byte) in WORK {
        assert_eq!(
            needs(source, 1100) - needs(source, 1000),
            100 * per_byte,
            "{source}"
        );
    }
}

#[test]
fn each_string_function_stops_at_the_instruction_limit_before_its_work() {
    let limits = Limits::default().instructions(1000);
    let stopped = Err(Error::InstructionLimit { limit: 1000 });
    let sources = WORK.map(|(source, _)| source).into_iter().chain([
        // A replacement from a function is added in one piece, and so is the rest of the subject
        // after the last match.
        "local s = ... return ('x'):gsub('x', function() return s end)",
        "local s = ... return s:gsub('^x', 'y')",
        // A pattern is scanned for special bytes before a plain search.
        "local s = ... return ('x'):find(s)",
    ]);
    for source in sources {
        assert_eq!(
            State::new().call_with_subject(source, 100_000, limits),
            stopped,
            "{source}"
        );
    }
    // `char` counts a unit for each of its arguments before it makes the string.
    let mut state = State::new();
    let char = state.function("char");
    state.vm.heap_mut().set_limits(limits);
    let count = |state: &mut State, arguments: &[Value]| {
        state.vm.call(char, arguments).map(|results| results.len())
    };
    assert_eq!(count(&mut state, &[Value::Integer(65); 1001]), stopped);
    assert_eq!(count(&mut state, &[Value::Integer(65); 1000]), Ok(1));
}

#[test]
fn pack_and_unpack_stop_at_the_instruction_limit_before_an_items_bytes() {
    let mut state = State::new();
    let (pack, unpack) = (state.function("pack"), state.function("unpack"));
    // Each call: the function, its format and its other argument, the units it counts, and how
    // many results it returns. Each item of a format counts a unit, and then `pack` counts one for
    // each byte it writes for the item, and `unpack` one for each byte of a string it returns, so
    // a limit one unit short of a call's units stops it at its last item's bytes.
    let cases = [
        (pack, &b"i4"[..], Value::Integer(-1), 5, 1),
        (pack, b"I4", Value::Integer(1), 5, 1),
        (pack, b"f", Value::Float(1.5), 5, 1),
        (pack, b"d", Value::Float(1.5), 9, 1),
        (pack, b"c5", state.string(b"abc"), 6, 1),
        // The length of 1 byte, then the string.
        (pack, b"s1", state.string(b"abc"), 5, 1),
        // The string, then a zero byte.
        (pack, b"z", state.string(b"abc"), 5, 1),
        (pack, b"x", Value::Nil, 2, 1),
        // `!4`, `b` and its byte, and `X` with the 3 bytes it pads to align `i4`.
        (pack, b"!4bXi4", Value::Integer(1), 7, 1),
        (unpack, b"c3", state.string(b"abc"), 4, 2),
        (unpack, b"s1", state.string(b"\x03abc"), 4, 2),
        (unpack, b"z", state.string(b"abc\0"), 4, 2),
        // An integer returns no string, so it counts only its item.
        (unpack, b"<i4", state.string(b"abcd"), 2, 2),
    ];
    for (function, format, argument, units, results) in cases {
        let label = String::from_utf8_lossy(format);
        let format = state.string(format);
        let arguments = [format, argument];
        let limits = Limits::default().instructions(units);
        assert_eq!(
            state.call_function(function, &arguments, limits),
            Ok(results),
            "{label}"
        );
        let limit = units - 1;
        let limits = Limits::default().instructions(limit);
        assert_eq!(
            state.call_function(function, &arguments, limits),
            Err(Error::InstructionLimit { limit }),
            "{label}"
        );
        for value in arguments {
            state.vm.heap_mut().release(value).expect("a release");
        }
    }
}

#[test]
fn each_string_function_makes_room_under_the_memory_limit_before_its_work() {
    let sources = [
        "local s = ... return s:sub(0)",
        "local s = ... return s:upper()",
        "local s = ... return s:byte(0, #s)",
        "local s = ... return s:rep(2)",
        "local s = ... return ('x'):gsub('x', s)",
        "local s = ... return ('x'):gsub('x', function() return s end)",
        "local s = ... return s:gsub('^x', 'y')",
        "local s = ... return s:match('(.*)')",
        // The first capture's string is made, and released when the second's can't be.
        "local s = ... return s:gsub('(.)(.*)', print)",
        "local s = ... return s:gsub('(.*)', {})",
        "local s = ... return s:format()",
        "local s = ... return ('%s'):format(s)",
        "local s = ... return ('%q'):format(s)",
        "local s = ... return s:pack()",
        "local s = ... return string.pack('z', s)",
        "local s = ... return string.pack(string.format('c%d', #s), '')",
        "local s = ... return string.unpack(string.format('c%d', #s), s)",
    ];
    for source in sources {
        let mut state = State::new();
        let limit = state.vm.heap().bytes() + 150_000;
        assert_eq!(
            state.call_with_subject(source, 100_000, Limits::default().memory(limit)),
            Err(Error::MemoryLimit { limit }),
            "{source}"
        );
    }
    let mut state = State::new();
    let char = state.function("char");
    let limit = state.vm.heap().bytes() + 50_000;
    state
        .vm
        .heap_mut()
        .set_limits(Limits::default().memory(limit));
    assert_eq!(
        state.vm.call(char, &[Value::Integer(65); 100_000]),
        Err(Error::MemoryLimit { limit })
    );
}

#[test]
fn opening_the_library_stops_at_the_memory_limit_until_the_limit_holds_it() {
    let opens = |limit: u64| {
        let mut vm = Vm::with_seed(0).expect("a state");
        vm.heap_mut().set_limits(Limits::default().memory(limit));
        open_string(&mut vm)
    };
    let mut vm = Vm::with_seed(0).expect("a state");
    let start = vm.heap().bytes();
    open_string(&mut vm).expect("the string library opens");
    let needed = least(start, 1 << 20, |limit| opens(limit).is_ok());
    for limit in start..needed {
        assert_eq!(opens(limit), Err(Error::MemoryLimit { limit }), "{limit}");
    }
}
