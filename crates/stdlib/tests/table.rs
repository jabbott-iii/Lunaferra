//! Tests of the table library that its conformance script can't make: the cases where Lunaferra
//! differs from PUC-Rio Lua 5.5.1 on purpose, such as arguments that convert nothing (ADR-0023) and
//! lengths that must be integers (ADR-0062); a userdata that stands in for a table; errors that
//! metamethods raise partway through a function; a comparator that yields; results too many for
//! the stack; the work units each function counts and the memory it makes room for, under the
//! limits a host sets (ADR-0062); and the random pivots that `sort` takes from the state's seed.
//! Each runs Lunaferra source in a state with the base, string, and table libraries, through
//! `Vm::load_text`.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_string, open_table};
use lunaferra_vm::{Arenas, Error, Heap, Limits, NativeCall, NativeFunction, Value, Vm};

/// A state with the base, string, and table libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

/// Makes a coroutine of its argument, as `coroutine.create` does.
fn create(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = call.arguments().first().copied().unwrap_or(Value::Nil);
    let thread = call.heap().create_thread(function)?;
    call.push(thread)
}

/// Resumes its argument, as `coroutine.resume` does.
fn resume(call: &mut NativeCall<'_>) -> Result<(), Error> {
    match call.arguments().first() {
        Some(&Value::Thread(thread)) => call.resume(thread),
        _ => Err(Error::NotIndexable("no thread")),
    }
}

/// Yields nothing, as `coroutine.yield()` does.
fn yield_none(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.yield_values()
}

/// The native functions the tests' sources call besides the libraries.
const NATIVES: [(&str, NativeFunction); 3] = [
    ("create", create),
    ("resume", resume),
    ("yield", yield_none),
];

impl State {
    /// Returns a state with seed 0, the base, string, and table libraries, and [`NATIVES`], whose
    /// output it keeps.
    fn new() -> Self {
        Self::with_seed(0)
    }

    /// Returns a state with `seed`, the base, string, and table libraries, and [`NATIVES`], whose
    /// output it keeps.
    fn with_seed(seed: u64) -> Self {
        let mut vm = Vm::with_seed(seed).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_table(&mut vm).expect("the table library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        let mut state = Self { vm, output };
        for (name, function) in NATIVES {
            let native = state
                .vm
                .heap_mut()
                .create_native(function)
                .expect("a native");
            state.set_global(name, native);
            state.vm.heap_mut().release(native).expect("a release");
        }
        state
    }

    /// Sets the global `name` to `value`, which it doesn't release.
    fn set_global(&mut self, name: &str, value: Value) {
        let Value::Table(globals) = self.vm.globals() else {
            unreachable!("the globals are a table");
        };
        let heap = self.vm.heap_mut();
        let key = heap.create_string(name.as_bytes()).expect("a string");
        heap.table_set(globals, key, value).expect("a store");
        heap.release(key).expect("a release");
    }

    /// Compiles `source`, and returns the function, which the caller releases.
    fn load(&mut self, source: &str) -> Value {
        self.vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles")
    }

    /// Calls `function` with `arguments`, which it doesn't release, under `limits`, and returns how
    /// many results it returned, or the error that stopped it. The state has no limits again
    /// afterward.
    fn call(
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

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let chunk = self.load(source);
        let results = self.call(chunk, &[], Limits::none());
        self.vm.heap_mut().release(chunk).expect("a release");
        match results {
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

    /// Runs `source` with no limits, and returns its results, which the caller releases.
    fn values(&mut self, source: &str) -> Vec<Value> {
        let chunk = self.load(source);
        let results = self.vm.call(chunk, &[]).expect("the chunk runs");
        self.vm.heap_mut().release(chunk).expect("a release");
        results
    }

    /// Returns `table.<name>`, without a counted reference of its own: the library keeps it.
    fn function(&mut self, name: &str) -> Value {
        let [function] = self.values(&format!("return table.{name}"))[..] else {
            panic!("table.{name} is one value");
        };
        self.vm.heap_mut().release(function).expect("a release");
        function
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

/// Returns the least limit above `low` and up to `high` at which `passes` holds, by bisection,
/// after checking that it fails at `low` and holds at `high`.
fn least(mut low: u64, mut high: u64, mut passes: impl FnMut(u64) -> bool) -> u64 {
    assert!(!passes(low), "the search starts where the call fails");
    assert!(passes(high), "the search ends where the call runs");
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

/// Returns the least instruction limit at which `table.<name>` runs with the values `arguments`
/// returns, 0 when it counts no work, which is what it counts, since a call from the host counts
/// none of its own. It makes the arguments anew for each try with no limit, so that a function that
/// changes its table finds the same table each time.
fn units(name: &str, arguments: &str) -> u64 {
    let runs_within = |limit: u64| {
        let mut state = State::new();
        let function = state.function(name);
        let values = state.values(&format!("return {arguments}"));
        let result = state.call(function, &values, Limits::default().instructions(limit));
        state.release(&values);
        if let Err(error) = &result {
            assert_eq!(
                *error,
                Error::InstructionLimit { limit },
                "{name}({arguments})"
            );
        }
        result.is_ok()
    };
    if runs_within(0) {
        0
    } else {
        least(0, 1 << 20, runs_within)
    }
}

/// A table of `n` one-byte strings from position 0, as source text that makes it.
fn letters(n: usize) -> String {
    format!("(function() local t = {{}} for i = 0, {n} do t[i] = 'x' end return t end)()")
}

#[test]
fn no_table_function_converts_a_number_or_a_numeric_string() {
    // PUC-Rio converts each of these arguments; Lunaferra converts none (ADR-0023).
    let string = "string expected, got number";
    let number = "number expected, got string";
    let cases = [
        ("concat", "{'a'}, 1", 2, string),
        ("concat", "{'a'}, '', '0'", 3, number),
        ("concat", "{'a'}, '', 0, '1'", 4, number),
        ("create", "'1'", 1, number),
        ("create", "1, '1'", 2, number),
        ("insert", "{}, '0', 'x'", 2, number),
        ("remove", "{'a'}, '0'", 2, number),
        ("move", "{}, '0', 1, 0", 2, number),
        ("move", "{}, 0, '1', 0", 3, number),
        ("move", "{}, 0, 1, '0'", 4, number),
        ("unpack", "{'a'}, '0'", 2, number),
        ("unpack", "{'a'}, 0, '1'", 3, number),
    ];
    let mut state = State::new();
    for (name, arguments, n, message) in cases {
        let source = format!("print(pcall(table.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'table.{name}' ({message})\n"
            )),
            "{source}"
        );
    }
    // A number in the table is no string to join, as any value but a string isn't.
    assert_eq!(
        state.run("print(pcall(table.concat, {'a', 1}))"),
        Ok("false\tinvalid value (number) at index 1 in table for 'concat'\n".to_owned())
    );
}

#[test]
fn no_table_function_takes_a_float_for_an_integer() {
    // PUC-Rio takes a float with an integer value; Lunaferra takes none (ADR-0024).
    let cases = [
        ("concat", "{'a'}, '', 0.0", 3),
        ("concat", "{'a'}, '', 0, 1.0", 4),
        ("create", "1.0", 1),
        ("create", "1, 1.0", 2),
        ("insert", "{}, 0.0, 'x'", 2),
        ("remove", "{'a'}, 0.0", 2),
        ("move", "{}, 0.0, 1, 0", 2),
        ("move", "{}, 0, 1.0, 0", 3),
        ("move", "{}, 0, 1, 0.0", 4),
        ("unpack", "{'a'}, 0.0", 2),
        ("unpack", "{'a'}, 0, 1.0", 3),
    ];
    let mut state = State::new();
    for (name, arguments, n) in cases {
        let source = format!("print(pcall(table.{name}, {arguments}))");
        assert_eq!(
            state.run(&source),
            Ok(format!(
                "false\tbad argument #{n} to 'table.{name}' (integer expected, got float)\n"
            )),
            "{source}"
        );
    }
}

#[test]
fn a_length_from_len_must_be_an_integer() {
    // PUC-Rio takes 2.0 and the string "2" as a length; Lunaferra takes neither (ADR-0062), and
    // nothing else that isn't an integer.
    let mut state = State::new();
    for length in ["2.0", "2.5", "'2'", "nil", "true", "{}"] {
        for call in [
            "concat(t)",
            "insert(t, 'x')",
            "remove(t)",
            "unpack(t)",
            "sort(t)",
        ] {
            let source = format!(
                "local t = setmetatable({{}}, {{__len = function() return {length} end}}) \
                 print(pcall(function() return table.{call} end))"
            );
            assert_eq!(
                state.run(&source),
                Ok("false\ttest:1: object length is not an integer\n".to_owned()),
                "{source}"
            );
        }
    }
}

#[test]
fn a_userdata_with_the_metamethods_stands_in_for_a_table() {
    // A userdata needs __index to be read, __newindex to be written, and __len for its length,
    // as PUC-Rio's `checktab` asks, and each function reads, writes, and measures it through them.
    let mut state = State::new();
    let heap = state.vm.heap_mut();
    let userdata = heap.create_userdata(Rc::new(()), 0).expect("a userdata");
    state.set_global("u", userdata);
    let set_metatable = |state: &mut State, source: &str| {
        let [metatable] = state.values(source)[..] else {
            panic!("one metatable");
        };
        let Value::Table(handle) = metatable else {
            panic!("a table");
        };
        state
            .vm
            .heap_mut()
            .set_metatable(userdata, Some(handle))
            .expect("a metatable");
        state.release(&[metatable]);
    };
    set_metatable(
        &mut state,
        "global back = {'b', 'c', 'a'} \
         return {__index = back, __newindex = back, __len = function() return #back end}",
    );
    assert_eq!(
        state.run(
            "table.insert(u, 0, 'd') table.sort(u) print(table.concat(u, ','), table.remove(u)) \
             print(table.unpack(u)) print(table.move(u, 0, 2, 1) == u, table.concat(back, ','))"
        ),
        Ok("a,b,c,d\td\na\tb\tc\ntrue\ta,a,b\n".to_owned())
    );
    // Without __len, it can't give a length; without __newindex, it can't be written; and without
    // __index, it can't be read. move needs no length, and its target needs only __newindex.
    set_metatable(&mut state, "return {__index = back, __newindex = back}");
    assert_eq!(
        state.run(
            "print(pcall(table.concat, u)) \
             print(table.move(u, 0, 2, 0, {})[1], table.move({'z'}, 0, 1, 0, u) == u, back[0])"
        ),
        Ok(
            "false\tbad argument #1 to 'table.concat' (table expected, got userdata)\n\
            a\ttrue\tz\n"
                .to_owned()
        )
    );
    set_metatable(
        &mut state,
        "return {__index = back, __len = function() return #back end}",
    );
    assert_eq!(
        state.run("print(table.concat(u, ',')) print(pcall(table.insert, u, 'x'))"),
        Ok(
            "z,a,b\nfalse\tbad argument #1 to 'table.insert' (table expected, got userdata)\n"
                .to_owned()
        )
    );
    set_metatable(
        &mut state,
        "return {__newindex = back, __len = function() return #back end}",
    );
    assert_eq!(
        state.run("print(pcall(table.unpack, u)) print(pcall(table.move, u, 0, 1, 0, {}))"),
        Ok(
            "false\tbad argument #1 to 'table.unpack' (table expected, got userdata)\n\
            false\tbad argument #1 to 'table.move' (table expected, got userdata)\n"
                .to_owned()
        )
    );
    state.release(&[userdata]);
}

#[test]
fn a_string_stands_in_for_a_table_to_read_but_not_to_write() {
    // A string's metatable has __index, and a string has a length without __len, but it has no
    // __newindex, as in PUC-Rio Lua 5.5.1.
    prints(
        "print(table.unpack('ab')) print(table.move('ab', 0, 2, 0, {})[0]) \
         print(pcall(table.insert, 'ab', 'x')) print(pcall(table.sort, 'ab')) \
         print(pcall(table.move, {}, 0, 1, 0, 'ab'))",
        "nil\tnil\nnil\n\
         false\tbad argument #1 to 'table.insert' (table expected, got string)\n\
         false\tbad argument #1 to 'table.sort' (table expected, got string)\n\
         false\tbad argument #5 to 'table.move' (table expected, got string)\n",
    );
}

#[test]
fn an_error_in_a_metamethod_stops_a_function_partway() {
    // Each function reads and writes in PUC-Rio's order, so the error comes from the first access
    // that fails, and what the function changed before it stays changed.
    let read_error = "setmetatable({}, {__len = function() return 3 end, \
                      __index = function() error('read', 0) end, __newindex = rawset})";
    let mut state = State::new();
    for call in [
        format!("table.insert({read_error}, 0, 'x')"),
        format!("table.remove({read_error})"),
        format!("table.remove({read_error}, 0)"),
        format!("table.move({read_error}, 0, 2, 5)"),
        format!("table.move({read_error}, 0, 2, 1)"),
        format!("table.unpack({read_error})"),
        format!("table.concat({read_error})"),
        format!("table.sort({read_error})"),
    ] {
        assert_eq!(
            state.run(&format!("print(pcall(function() return {call} end))")),
            Ok("false\tread\n".to_owned()),
            "{call}"
        );
    }
    // A write that fails while remove moves the elements down, or as it clears the last one.
    assert_eq!(
        state.run(
            "local back = {'a', 'b', 'c'} \
             local function proxy(newindex) \
                 return setmetatable({}, {__len = function() return #back end, __index = back, \
                     __newindex = newindex}) \
             end \
             print(pcall(table.remove, proxy(function() error('write', 0) end), 0)) \
             print(table.concat(back, ',')) \
             print(pcall(table.remove, proxy(function(_, k, v) \
                 if v == nil then error('clear', 0) end back[k] = v end), 0)) \
             print(table.concat(back, ','))"
        ),
        Ok("false\twrite\na,b,c\nfalse\tclear\nb,c,c\n".to_owned())
    );
    // move compares two tables to choose its direction only when the ranges overlap, and an
    // error in __eq stops it before it copies anything.
    assert_eq!(
        state.run(
            "local refused = {__eq = function() error('eq', 0) end} \
             local a, b = setmetatable({1, 2, 3}, refused), setmetatable({}, refused) \
             print(pcall(table.move, a, 0, 3, 1, b)) print(#b) \
             print(table.move(a, 0, 3, 3, b)[3], table.move(a, 0, 3, 0, b)[0])"
        ),
        Ok("false\teq\n0\n1\t1\n".to_owned())
    );
}

#[test]
fn a_comparator_cannot_yield() {
    // sort calls its comparator by a plain call, so a yield inside it raises PUC-Rio's error
    // (ADR-0053), which ends the coroutine.
    prints(
        "local co = create(function() \
             table.sort({3, 1, 2}, function(a, b) yield() return a < b end) \
         end) \
         print(resume(co))",
        "false\tattempt to yield across a C-call boundary\n",
    );
}

#[test]
fn unpack_refuses_more_results_than_the_stack_has_room_for() {
    // Each count either fits on the stack and unpack returns that many values, or doesn't and
    // unpack raises its error, never the stack's, and the counts that fit are those below a bound.
    let mut state = State::new();
    let printed = state
        .run(
            "for n = 999970, 1000001 do \
                 local ok, result = pcall(function() return select('#', table.unpack({}, 0, n)) end) \
                 print(n, ok, result) \
             end",
        )
        .expect("the script runs");
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 31);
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
            line.ends_with("\tfalse\ttest:1: too many results to unpack"),
            "{line}"
        );
    }
}

#[test]
fn create_refuses_a_hash_part_past_2_to_the_30_nodes() {
    // 2^30 + 1 other keys need 2^31 nodes, which no table holds, as in PUC-Rio.
    prints(
        "print(pcall(table.create, 0, 1073741825))",
        "false\ttable overflow\n",
    );
}

#[test]
fn each_function_counts_a_work_unit_for_each_element_it_touches() {
    // One unit for each element read or written, for each byte concat makes, and for each slot
    // create makes, which for the hash part is the next power of two (ADR-0062).
    let t = letters(100);
    let hundred = vec!["1"; 100].join(", ");
    for (name, arguments, expected) in [
        ("concat", t.clone(), 200),
        ("concat", format!("{t}, '--'"), 398),
        ("concat", format!("{t}, '--', 50, 50"), 0),
        ("create", "0".to_owned(), 0),
        ("create", "100".to_owned(), 100),
        ("create", "0, 100".to_owned(), 128),
        ("create", "100, 1".to_owned(), 101),
        ("insert", format!("{t}, 'y'"), 1),
        ("insert", format!("{t}, 0, 'y'"), 201),
        ("remove", t.clone(), 2),
        ("remove", format!("{t}, 0"), 200),
        ("move", format!("{t}, 0, 100, 0, {{}}"), 200),
        ("move", format!("{t}, 0, 0, 0, {{}}"), 0),
        ("pack", hundred, 100),
        ("pack", String::new(), 0),
        ("unpack", t.clone(), 100),
        ("unpack", format!("{t}, 0, 0"), 0),
    ] {
        assert_eq!(units(name, &arguments), expected, "{name}");
    }
}

#[test]
fn sort_stops_at_the_instruction_limit_at_every_step() {
    // A sort with a Lua comparator, stopped at each limit below the one it needs, stops with the
    // limit's error, and at that limit it sorts.
    let mut state = State::new();
    let chunk = state.load(
        "local t = {17, 3, 22, 9, 14, 1, 20, 6, 11, 24, 4, 16, 8, 19, 2, 13, 23, 7, 10, 21, 5, 15, \
         12, 18} \
         table.sort(t, function(a, b) return a < b end) \
         return table.concat({tostring(t[0]), tostring(t[11]), tostring(t[23])}, ' ')",
    );
    let needed = least(0, 1 << 20, |limit| {
        state_call(&mut state, chunk, limit).is_ok()
    });
    for limit in 0..needed {
        assert_eq!(
            state_call(&mut state, chunk, limit),
            Err(Error::InstructionLimit { limit }),
            "{limit}"
        );
    }
    let sorted = state.vm.call(chunk, &[]).expect("the sort runs");
    let [Value::String(text)] = sorted[..] else {
        panic!("one string: {sorted:?}");
    };
    assert_eq!(state.vm.heap().string_bytes(text), Ok(&b"1 12 24"[..]));
    state.release(&sorted);
    state.release(&[chunk]);
}

/// Calls `chunk` in a state that `least` can't borrow mutably, under an instruction limit.
fn state_call(state: &mut State, chunk: Value, limit: u64) -> Result<usize, Error> {
    state.call(chunk, &[], Limits::default().instructions(limit))
}

/// McIlroy's adversary for quicksort ("A Killer Adversary for Quicksort", 1999): a comparator that
/// decides the order of the elements as the sort asks about them, so that each partition splits
/// them as unevenly as it can. It returns how many comparisons the sort made, and whether it
/// sorted the elements by the order the comparator decided.
const ADVERSARY: &str = "local n = ... \
    local items, value = {}, {} \
    local gas, solid, candidate, comparisons = n, 0, -1, 0 \
    for i = 0, n do items[i] = i value[i] = gas end \
    local function freeze(x) nonlocal solid value[x] = solid solid = solid + 1 end \
    local function less(x, y) \
        nonlocal candidate, comparisons \
        comparisons = comparisons + 1 \
        if value[x] == gas and value[y] == gas then \
            if x == candidate then freeze(x) else freeze(y) end \
        end \
        if value[x] == gas then candidate = x elseif value[y] == gas then candidate = y end \
        return value[x] < value[y] \
    end \
    table.sort(items, less) \
    local sorted = true \
    for i = 1, n do sorted = sorted and value[items[i - 1]] <= value[items[i]] end \
    return comparisons, sorted";

/// Sorts `n` elements against [`ADVERSARY`] in a state with `seed`, and returns how many
/// comparisons it made, and how many pivot bits it drew from the state's stream.
fn adversary(seed: u64, n: i64) -> (i64, usize) {
    let mut state = State::with_seed(seed);
    let chunk = state.load(ADVERSARY);
    let results = state
        .vm
        .call(chunk, &[Value::Integer(n)])
        .expect("the sort runs");
    assert_eq!(results[1], Value::Boolean(true), "the sort sorts");
    let Value::Integer(comparisons) = results[0] else {
        panic!("a count: {results:?}");
    };
    state.release(&results);
    state.release(&[chunk]);
    let next = state.vm.heap_mut().pivot_bits();
    let mut fresh = Heap::with_seed(seed);
    let drawn = (0..1000)
        .position(|_| fresh.pivot_bits() == next)
        .expect("the next bits are in the stream");
    (comparisons, drawn)
}

#[test]
fn an_uneven_partition_draws_a_random_pivot_from_the_state_s_seed() {
    // Below 128 elements no partition is uneven enough to draw bits; against the adversary, 600
    // elements are, and the draws come from the seed, so the same seed sorts the same way.
    assert_eq!(adversary(0, 127).1, 0);
    let (comparisons, drawn) = adversary(0, 600);
    assert!(drawn > 0, "{comparisons} comparisons");
    assert_eq!(adversary(0, 600), (comparisons, drawn));
    assert!(adversary(7, 600).1 > 0);
}

#[test]
fn pack_makes_room_for_its_table_and_its_field_n() {
    // Under the memory limit, pack stops before it makes its table, or before it stores n, until
    // it has the room for both.
    let run = |room: u64| {
        let mut state = State::new();
        let pack = state.function("pack");
        state.vm.collect().expect("a collection");
        let limit = state.vm.heap().bytes() + room;
        let arguments = [Value::Integer(1), Value::Integer(2), Value::Integer(3)];
        let result = state.call(pack, &arguments, Limits::default().memory(limit));
        if let Err(error) = &result {
            assert_eq!(*error, Error::MemoryLimit { limit }, "{room}");
        }
        result.is_ok()
    };
    let needed = least(0, 100_000, &run);
    for room in 0..needed {
        assert!(!run(room), "{room}");
    }
}

#[test]
fn unpack_stops_at_the_memory_limit_when_the_stack_must_grow() {
    let passes = |room: u64| {
        let mut state = State::new();
        let unpack = state.function("unpack");
        let values = state.values(&format!("return {}", letters(20_000)));
        state.vm.collect().expect("a collection");
        let limit = state.vm.heap().bytes() + room;
        let result = state.call(unpack, &values, Limits::default().memory(limit));
        state.release(&values);
        match &result {
            Ok(count) => assert_eq!(*count, 20_000),
            Err(error) => assert_eq!(*error, Error::MemoryLimit { limit }),
        }
        result.is_ok()
    };
    // The stack grows to hold 20,000 more values, at 16 bytes a slot.
    assert!(least(0, 10_000_000, passes) > 20_000 * 16);
}

#[test]
fn concat_makes_room_for_each_piece_it_adds() {
    // The result of 1,000 two-byte strings and a separator of three needs 4,997 bytes of room,
    // and a byte less stops concat at the memory limit.
    let passes = |room: u64| {
        let mut state = State::new();
        let concat = state.function("concat");
        let values =
            state.values("local t = {} for i = 0, 1000 do t[i] = 'xy' end return t, '---'");
        state.vm.collect().expect("a collection");
        let limit = state.vm.heap().bytes() + room;
        let result = state.call(concat, &values, Limits::default().memory(limit));
        state.release(&values);
        if let Err(error) = &result {
            assert_eq!(*error, Error::MemoryLimit { limit });
        }
        result.is_ok()
    };
    let needed = least(0, 1_000_000, &passes);
    assert!(needed >= 4_997, "{needed}");
    assert!(!passes(4_996));
}

#[test]
fn refusing_a_string_stops_at_the_memory_limit_under_each_limit_below_the_room_it_needs() {
    // A state that hasn't made the name `__newindex` makes it to refuse a string, then the error's
    // message, so under each limit below the room for both the refusal stops with the limit's
    // error, at the name or at the message.
    let refuse = |room: u64| {
        let mut state = State::new();
        let insert = state.function("insert");
        let values = state.values("return 'abc', 'x'");
        state.vm.collect().expect("a collection");
        let limit = state.vm.heap().bytes() + room;
        let result = state.call(insert, &values, Limits::default().memory(limit));
        let refused = match result {
            Err(Error::MemoryLimit { limit: at }) => {
                assert_eq!(at, limit, "{room}");
                false
            }
            Err(error) => {
                assert_eq!(
                    state.vm.heap().error_text(&error),
                    b"bad argument #1 to 'table.insert' (table expected, got string)",
                    "{room}"
                );
                if let Error::Value(value) = error {
                    state.release(&[value]);
                }
                true
            }
            Ok(count) => panic!("{count} results"),
        };
        state.release(&values);
        refused
    };
    let needed = least(0, 100_000, refuse);
    for room in 0..needed {
        assert!(!refuse(room), "{room}");
    }
}

#[test]
fn the_first_check_for_newindex_makes_room_for_its_name() {
    // A string has no __newindex, and the heap makes the name `__newindex` the first time it looks
    // for one, so a state that hasn't made it needs more room to refuse a string than one that has.
    let needed = |warm: bool| {
        least(0, 100_000, |room| {
            let mut state = State::new();
            let insert = state.function("insert");
            let values = state.values("return 'abc', 'x'");
            let refuse = |state: &mut State, limits: Limits| {
                let result = state.call(insert, &values, limits);
                result.map_err(|error| {
                    let text = state.vm.heap().error_text(&error);
                    if let Error::Value(value) = error {
                        state.release(&[value]);
                    }
                    (error, text)
                })
            };
            if warm {
                assert!(refuse(&mut state, Limits::default()).is_err());
            }
            state.vm.collect().expect("a collection");
            let limit = state.vm.heap().bytes() + room;
            let refused = match refuse(&mut state, Limits::default().memory(limit)) {
                Err((Error::MemoryLimit { limit: at }, _)) => {
                    assert_eq!(at, limit);
                    false
                }
                Err((_, text)) => {
                    assert_eq!(
                        text,
                        b"bad argument #1 to 'table.insert' (table expected, got string)"
                    );
                    true
                }
                Ok(count) => panic!("{count} results"),
            };
            state.release(&values);
            refused
        })
    };
    let (first, next) = (needed(false), needed(true));
    assert!(first > next, "{first} {next}");
}
