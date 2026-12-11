//! Tests of the `list`, `tuple`, and `set` libraries and `string.join` (ADR-0063), which no
//! conformance script can make, since Lua 5.5 has no collections: each function's outcomes and
//! errors, the constructors that a call of each library runs, the work units each function counts
//! and the memory it makes room for under the limits a host sets, and the references each releases.
//! Each runs Lunaferra source in a state with the base, string, list, tuple, and set libraries,
//! through `Vm::load_text`.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_stdlib::{open_base, open_list, open_set, open_string, open_tuple};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base, string, list, tuple, and set libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state with seed 0 and the five libraries, whose output it keeps.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_list(&mut vm).expect("the list library opens");
        open_tuple(&mut vm).expect("the tuple library opens");
        open_set(&mut vm).expect("the set library opens");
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

/// Returns the least instruction limit at which the value of `function`, an expression such as
/// `list.append`, runs with the values `arguments` returns, 0 when it counts no work, which is what
/// it counts, since a call from the host counts none of its own. It makes the arguments anew for
/// each try with no limit, so that a function that changes its collection finds the same one each
/// time. The script that makes them calls `list()` first: the first `__call` a state makes interns
/// the name `__call`, whose probe of the table of short strings can count a work unit, and a
/// constructor's count would include it.
fn units(function: &str, arguments: &str) -> u64 {
    let runs_within = |limit: u64| {
        let mut state = State::new();
        let values = state.values(&format!("list() return {function}, {arguments}"));
        let result = state.call(
            values[0],
            &values[1..],
            Limits::default().instructions(limit),
        );
        state.release(&values);
        if let Err(error) = &result {
            assert_eq!(
                *error,
                Error::InstructionLimit { limit },
                "{function}({arguments})"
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

/// The functions of each library, by the name `_LOADED` gives them, with the type the first
/// argument of each must have.
const FUNCTIONS: [(&str, &[&str]); 3] = [
    (
        "list",
        &[
            "append", "extend", "insert", "pop", "remove", "clear", "index", "count", "sort",
            "reverse", "copy", "slice", "unpack",
        ],
    ),
    ("tuple", &["index", "count", "slice", "unpack"]),
    (
        "set",
        &[
            "add",
            "remove",
            "discard",
            "pop",
            "clear",
            "copy",
            "union",
            "intersection",
            "difference",
            "symmetric_difference",
            "issubset",
            "issuperset",
            "isdisjoint",
        ],
    ),
];

#[test]
fn each_library_is_a_table_that_builds_its_collection_when_called() {
    prints(
        "print(type(list), type(tuple), type(set), type(list.append), type(tuple.count)) \
         print(rawequal(getmetatable([]).__index, list), rawequal(getmetatable(()).__index, tuple), \
               rawequal(getmetatable(set()).__index, set)) \
         print(list((1, 2)), list(set([5])), list({10, 20, x = 1}), tuple([1, nil]), tuple({})) \
         print(list(), list(nil), tuple(), set(nil), list([]) is list([]))",
        "table\ttable\ttable\tfunction\tfunction\ntrue\ttrue\ttrue\n\
         [1, 2]\t[5]\t[10, 20]\t(1, nil)\t()\n[]\t[]\t()\tset()\tfalse\n",
    );
    // A collection's methods are its library's functions.
    prints(
        "local xs, t, s = [3], (1, 2, 2), set() \
         xs:append(4) s:add('a') print(xs, t:count(2), s)",
        "[3, 4]\t2\tset([\"a\"])\n",
    );
}

#[test]
fn a_constructor_s_error_names_it_as_its_call_does_or_by_its_type() {
    prints(
        "print(pcall(list, 42)) print(pcall(tuple, 'abc')) \
         print(pcall(function() list(print) end)) \
         print(pcall(function() local make = tuple make(true) end))",
        "false\tbad argument #1 to 'list' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #1 to 'tuple' (list, tuple, set, or table expected, got string)\n\
         false\ttest:1: bad argument #1 to 'list' \
         (list, tuple, set, or table expected, got function)\n\
         false\ttest:1: bad argument #1 to 'make' \
         (list, tuple, set, or table expected, got boolean)\n",
    );
}

#[test]
fn every_function_refuses_a_first_argument_of_another_kind() {
    let mut source = String::new();
    let mut expected = String::new();
    for (library, names) in FUNCTIONS {
        for name in names {
            source.push_str(&format!("print(pcall({library}.{name}, 1)) "));
            expected.push_str(&format!(
                "false\tbad argument #1 to '{library}.{name}' ({library} expected, got number)\n"
            ));
        }
    }
    prints(&source, &expected);
}

#[test]
fn every_function_checks_its_other_arguments() {
    prints(
        "print(pcall(list.append, [])) print(pcall(list.extend, [])) \
         print(pcall(list.extend, [], 5)) print(pcall(list.insert, [], 'a', 1)) \
         print(pcall(list.insert, [], 0.5, 1)) print(pcall(list.insert, [], 0)) \
         print(pcall(list.pop, [1], 'a')) print(pcall(list.remove, [1])) \
         print(pcall(list.index, [1])) print(pcall(list.count, [1])) \
         print(pcall(list.index, [1], 1, 'a')) print(pcall(list.index, [1], 1, 0, 1.5)) \
         print(pcall(list.slice, [1], {})) print(pcall(tuple.unpack, (1,), 0, 'b')) \
         print(pcall(set.add, set())) print(pcall(set.remove, set())) \
         print(pcall(set.discard, set())) print(pcall(set.union, set(), 5)) \
         print(pcall(set.union, set(), [1], 5)) print(pcall(set.symmetric_difference, set())) \
         print(pcall(set.issubset, set(), 'x')) print(pcall(set.issuperset, set(), 'x')) \
         print(pcall(set.isdisjoint, set(), 'x'))",
        "false\tbad argument #2 to 'list.append' (value expected)\n\
         false\tbad argument #2 to 'list.extend' (list, tuple, set, or table expected, got no value)\n\
         false\tbad argument #2 to 'list.extend' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #2 to 'list.insert' (number expected, got string)\n\
         false\tbad argument #2 to 'list.insert' (number has no integer representation)\n\
         false\tbad argument #3 to 'list.insert' (value expected)\n\
         false\tbad argument #2 to 'list.pop' (number expected, got string)\n\
         false\tbad argument #2 to 'list.remove' (value expected)\n\
         false\tbad argument #2 to 'list.index' (value expected)\n\
         false\tbad argument #2 to 'list.count' (value expected)\n\
         false\tbad argument #3 to 'list.index' (number expected, got string)\n\
         false\tbad argument #4 to 'list.index' (number has no integer representation)\n\
         false\tbad argument #2 to 'list.slice' (number expected, got table)\n\
         false\tbad argument #3 to 'tuple.unpack' (number expected, got string)\n\
         false\tbad argument #2 to 'set.add' (value expected)\n\
         false\tbad argument #2 to 'set.remove' (value expected)\n\
         false\tbad argument #2 to 'set.discard' (value expected)\n\
         false\tbad argument #2 to 'set.union' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #3 to 'set.union' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #2 to 'set.symmetric_difference' \
         (list, tuple, set, or table expected, got no value)\n\
         false\tbad argument #2 to 'set.issubset' (list, tuple, set, or table expected, got string)\n\
         false\tbad argument #2 to 'set.issuperset' \
         (list, tuple, set, or table expected, got string)\n\
         false\tbad argument #2 to 'set.isdisjoint' \
         (list, tuple, set, or table expected, got string)\n",
    );
    // A method call counts its arguments from the one after the object, as in PUC-Rio.
    prints(
        "print(pcall(function() local xs = [] xs:insert('a', 1) end))",
        "false\ttest:1: bad argument #1 to 'insert' (number expected, got string)\n",
    );
}

#[test]
fn append_and_extend_add_values_at_the_end() {
    prints(
        "local xs = [1] xs:append(nil) xs:append(xs) print(#xs, xs[1], xs[2] is xs) \
         local ys = [1] ys:extend((2, 3)) ys:extend(set([4])) ys:extend({5, 6, x = 7}) \
         ys:extend([]) print(ys) ys:extend(ys) print(#ys, ys[6], ys[-1])",
        "3\tnil\ttrue\n[1, 2, 3, 4, 5, 6]\n12\t1\t6\n",
    );
}

#[test]
fn insert_puts_a_value_before_a_position_cut_to_fit() {
    prints(
        "local xs = [] xs:insert(0, 'b') xs:insert(-100, 'a') xs:insert(100, 'd') \
         xs:insert(-1, 'c') xs:insert(2, nil) print(xs)",
        "[\"a\", \"b\", nil, \"c\", \"d\"]\n",
    );
}

#[test]
fn pop_removes_and_returns_an_element() {
    prints(
        "local xs = [1, 2, 3, 4] print(xs:pop(), xs:pop(0), xs:pop(-1), xs) \
         print(pcall(xs.pop, [])) print(pcall(xs.pop, xs, 1)) print(pcall(xs.pop, xs, -2)) \
         print(pcall(xs.pop, [], 5))",
        "4\t1\t3\t[2]\nfalse\tpop from empty list\nfalse\tpop index out of range\n\
         false\tpop index out of range\nfalse\tpop from empty list\n",
    );
}

#[test]
fn remove_takes_out_the_first_equal_element() {
    prints(
        "local xs = [1, 2.0, 1, 2] xs:remove(2) print(xs) \
         print(pcall(xs.remove, xs, 9)) xs:remove(1) xs:remove(1) print(xs)",
        "[1, 1, 2]\nfalse\tlist.remove(x): x not in list\n[2]\n",
    );
    // An `__eq` that empties the list as it finds the element equal leaves nothing to remove.
    prints(
        "local xs \
         local eq = {__eq = function() xs:clear() return true end} \
         xs = [setmetatable({}, eq), 1] \
         xs:remove(setmetatable({}, eq)) print(#xs)",
        "0\n",
    );
}

#[test]
fn clear_and_reverse_change_the_list_in_place() {
    prints(
        "local xs = [1, 2, 3] xs:reverse() print(xs) xs:clear() print(#xs, xs) \
         xs:reverse() xs:append(4) print(xs)",
        "[3, 2, 1]\n0\t[]\n[4]\n",
    );
}

#[test]
fn index_and_count_compare_each_element_as_in_does() {
    prints(
        "local xs = [1, 2, 1.0, 'a', nil] \
         print(xs:index(1), xs:index(1, 1), xs:index(1, -3), xs:index(nil), xs:index(1, -100, 100)) \
         print(xs:count(1), xs:count(nil), xs:count(3)) \
         print(pcall(xs.index, xs, 1, 3)) print(pcall(xs.index, xs, 2, 0, 1)) \
         local t = (5, 6, 5) \
         print(t:index(5, 1), t:count(5), t:index(6, nil, -1)) print(pcall(t.index, t, 7))",
        "0\t2\t2\t4\t0\n2\t1\t0\nfalse\tlist.index(x): x not in list\n\
         false\tlist.index(x): x not in list\n2\t2\t1\nfalse\ttuple.index(x): x not in tuple\n",
    );
}

#[test]
fn index_reads_each_element_as_it_is_when_its_turn_comes() {
    // Each `__eq` takes the last element away, so the search ends at the shorter list's end.
    prints(
        "local xs \
         local eq = {__eq = function() xs:pop() return false end} \
         local a = setmetatable({}, eq) \
         xs = [a, a, a, a] \
         print(pcall(xs.index, xs, setmetatable({}, eq))) print(#xs) \
         xs = [a, a, a, a] print(xs:count(setmetatable({}, eq)), #xs)",
        "false\tlist.index(x): x not in list\n2\n0\t2\n",
    );
}

#[test]
fn an_error_in_eq_stops_the_search() {
    prints(
        "local bad = setmetatable({}, {__eq = function() error('eq!') end}) \
         local xs, t = [{}, 1], ({},) \
         print(pcall(xs.index, xs, bad)) print(pcall(xs.count, xs, bad)) \
         print(pcall(xs.remove, xs, bad)) print(pcall(t.count, t, bad)) print(#xs)",
        "false\ttest:1: eq!\nfalse\ttest:1: eq!\nfalse\ttest:1: eq!\nfalse\ttest:1: eq!\n2\n",
    );
}

#[test]
fn sort_is_stable_by_lt_or_by_key_and_reverses_on_request() {
    prints(
        "local xs = [3, 1, 2] xs:sort() print(xs) \
         local ws = ['b', 'c', 'a'] ws:sort() print(ws) \
         local by = ['bb', 'a', 'cc', 'd'] by:sort(function(w) return #w end) print(by) \
         by:sort(function(w) return #w end, true) print(by) \
         local ns = [1, 3, 2] ns:sort(nil, true) print(ns) ns:sort(nil, 0) print(ns) \
         local empty, one = [], [9] empty:sort() one:sort() print(empty, one)",
        "[1, 2, 3]\n[\"a\", \"b\", \"c\"]\n[\"a\", \"d\", \"bb\", \"cc\"]\n\
         [\"bb\", \"cc\", \"a\", \"d\"]\n[3, 2, 1]\n[1, 2, 3]\n[]\t[9]\n",
    );
    // Elements compare through `__lt`, and `key` is called once for each element.
    prints(
        "local mt = {__lt = function(a, b) return a.n < b.n end} \
         local function at(n) return setmetatable({n = n}, mt) end \
         local xs = [at(2), at(1), at(3)] xs:sort() print(xs[0].n, xs[1].n, xs[2].n) \
         local calls = 0 \
         local ys = [5, 4, 3, 2, 1] \
         ys:sort(function(v) nonlocal calls calls = calls + 1 return -v end) print(ys, calls)",
        "1\t2\t3\n[5, 4, 3, 2, 1]\t5\n",
    );
    // A longer sort keeps equal keys in their order.
    let values: Vec<String> = (0..50).map(|i| format!("({}, {i})", (i * 7) % 5)).collect();
    let mut sorted: Vec<(i32, i32)> = (0..50).map(|i| ((i * 7) % 5, i)).collect();
    sorted.sort_by_key(|&(key, _)| key);
    let expected: Vec<String> = sorted.iter().map(|(_, i)| i.to_string()).collect();
    prints(
        &format!(
            "local xs = [{}] xs:sort(function(t) return t[0] end) \
             local order = [] for v in xs do order:append(f'{{v[1]}}') end print((' '):join(order))",
            values.join(", ")
        ),
        &format!("{}\n", expected.join(" ")),
    );
}

#[test]
fn a_list_is_empty_while_it_sorts() {
    // A key sees the list empty; one that adds to it makes the sort raise its error after the
    // sorted elements go back, and what it added is dropped, as in CPython.
    prints(
        "local xs, seen = [3, 1, 2], [] \
         xs:sort(function(v) seen:append(#xs) return v end) print(xs, seen) \
         print(pcall(xs.sort, xs, function(v) xs:append(v) return -v end)) print(xs) \
         print(pcall(xs.sort, xs, function(v) xs:append(v) xs:pop() return v end)) print(xs) \
         print(pcall(xs.sort, xs, function(v) return xs[0] end))",
        "[1, 2, 3]\t[0, 0, 0]\nfalse\tlist modified during sort\n[3, 2, 1]\n\
         false\tlist modified during sort\n[1, 2, 3]\nfalse\ttest:1: list index out of range\n",
    );
}

#[test]
fn an_error_while_sorting_leaves_the_list_in_its_order() {
    prints(
        "local xs = [3, 1, 2] \
         print(pcall(xs.sort, xs, function(v) if v == 2 then error('key!') end return v end)) \
         print(xs) \
         local ys = [2, 'a', 1] print(pcall(ys.sort, ys)) print(ys) \
         print(pcall(xs.sort, xs, nil, setmetatable({}, {__bool = function() return 1 end}))) \
         print(pcall(xs.sort, xs, 5)) print(xs)",
        "false\ttest:1: key!\n[3, 1, 2]\nfalse\tattempt to compare string with number\n\
         [2, \"a\", 1]\nfalse\t'__bool' must return a boolean, not a number value\n\
         false\tattempt to call a number value\n[3, 1, 2]\n",
    );
}

#[test]
fn copy_slice_and_unpack_take_a_range_of_elements() {
    prints(
        "local xs = [4, 3, 2, 1] local c = xs:copy() c:append(0) print(#xs, #c, c is xs) \
         print(xs:slice(1, 3), xs:slice(-2), xs:slice(3, 1), xs:slice(-100, 100), xs:slice(nil, 2)) \
         local t = (1, 2, 3) print(t:slice(1), t:slice(0, 1), t:slice(2, 2)) \
         print(xs:unpack(1, 3)) print(select('#', xs:unpack(2, 1))) print(t:unpack()) \
         print(select('#', ([nil, nil]):unpack())) print(t:unpack(-1))",
        "4\t5\tfalse\n[3, 2]\t[2, 1]\t[]\t[4, 3, 2, 1]\t[4, 3]\n(2, 3)\t(1,)\t()\n\
         3\t2\n0\n1\t2\t3\n2\n3\n",
    );
}

#[test]
fn unpack_refuses_more_results_than_the_stack_has_room_for() {
    prints(
        "local xs = [0] * 1000001 print(pcall(xs.unpack, xs)) \
         print(select('#', xs:unpack(100)))",
        "false\ttoo many results to unpack\n999901\n",
    );
}

#[test]
fn a_list_s_own_pairs_decides_how_pairs_walks_it() {
    prints(
        "getmetatable([]).__pairs = function(xs) return next, {a = #xs}, nil end \
         for k, v in pairs([1, 2]) do print(k, v) end",
        "a\t2\n",
    );
}

#[test]
fn set_functions_add_and_remove_members() {
    prints(
        "local s = set([1, 2]) s:add(2) s:add(3) print(#s, 3 in s) \
         s:remove(1) s:discard(1) s:discard(9) print(#s, 1 in s) \
         print(pcall(s.remove, s, 1)) print(pcall(s.add, s, nil)) print(pcall(s.add, s, [1])) \
         print(pcall(s.remove, s, [1])) print(s:discard(nil)) \
         local c = s:copy() c:add(9) print(#s, #c, c is s) \
         local one = set([5]) print(one:pop(), #one) print(pcall(one.pop, one)) \
         s:clear() print(#s, s)",
        "3\ttrue\n2\tfalse\nfalse\tset.remove(x): x not in set\nfalse\ttable index is nil\n\
         false\tunhashable type: 'list'\nfalse\tunhashable type: 'list'\n\n\
         2\t3\tfalse\n5\t0\nfalse\tpop from an empty set\n0\tset()\n",
    );
}

#[test]
fn set_functions_combine_a_set_with_any_collection() {
    prints(
        "local function show(s) local xs = list(s) xs:sort() return xs end \
         local a = set([1, 2, 3]) \
         print(show(a:union()), a:union() is a, show(a:union([3, 4], (5,), {6}, set([7])))) \
         print(show(a:intersection([1, 2], (2, 3))), show(a:intersection()), #a:intersection(set())) \
         print(show(a:difference([1], {3})), show(a:symmetric_difference([3, 4]))) \
         print(show(a:symmetric_difference(set([1])))) \
         print(set([1]):issubset((1, 2)), a:issubset([1]), a:issuperset({1, 2}), a:issuperset([9])) \
         print(a:issubset(a), a:isdisjoint([4, 5]), a:isdisjoint(set([3])), set():isdisjoint(a)) \
         print(pcall(a.union, a, [1], [ [2] ])) print(show(a))",
        "[1, 2, 3]\tfalse\t[1, 2, 3, 4, 5, 6, 7]\n[2]\t[1, 2, 3]\t0\n[2]\t[1, 2, 4]\n[2, 3]\n\
         true\tfalse\ttrue\tfalse\ntrue\ttrue\tfalse\ttrue\n\
         false\tunhashable type: 'list'\n[1, 2, 3]\n",
    );
}

#[test]
fn join_joins_the_strings_of_a_collection() {
    prints(
        "print((', '):join(['a', 'b', 'c']), ('-'):join(('x',)), (''):join([]), \
               ('+'):join({'p', 'q'}), ('|'):join(set(['z'])), string.join('', ('a', 'b'))) \
         print(pcall(string.join, ',', ['a', 1])) print(pcall(string.join, ',', [nil])) \
         print(pcall(string.join, ',', 5)) print(pcall(string.join, 5, []))",
        "a, b, c\tx\t\tp+q\tz\tab\n\
         false\tsequence item 1: expected string instance, number found\n\
         false\tsequence item 0: expected string instance, nil found\n\
         false\tbad argument #2 to 'string.join' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #1 to 'string.join' (string expected, got number)\n",
    );
}

#[test]
fn each_function_counts_a_work_unit_for_each_element_it_touches() {
    let xs = "['x'] * 100";
    let ends_with_y = "['x'] * 99 + ['y']";
    let starts_with_y = "['y'] + ['x'] * 99";
    for (function, arguments, expected) in [
        ("list", xs.to_owned(), 100),
        ("tuple", xs.to_owned(), 100),
        ("list", "{1, 2, 3}".to_owned(), 3),
        ("list", "set([1, 2])".to_owned(), 2),
        ("list", "nil".to_owned(), 0),
        ("list", "[]".to_owned(), 0),
        ("list", "[1]".to_owned(), 1),
        ("list", "(1, 2)".to_owned(), 2),
        ("list", "{}".to_owned(), 0),
        ("list", "{1}".to_owned(), 1),
        ("set", "[1, 2]".to_owned(), 2),
        ("list.extend", "[], [1]".to_owned(), 1),
        ("list.extend", "[], {1}".to_owned(), 1),
        ("list.append", format!("{xs}, 'y'"), 1),
        ("list.extend", format!("{xs}, ['y'] * 50"), 50),
        ("list.insert", format!("{xs}, 0, 'y'"), 101),
        ("list.insert", format!("{xs}, 100, 'y'"), 1),
        ("list.insert", format!("{xs}, -1, 'y'"), 2),
        ("list.pop", xs.to_owned(), 1),
        ("list.pop", format!("{xs}, 0"), 100),
        ("list.remove", format!("{ends_with_y}, 'y'"), 101),
        ("list.remove", format!("{starts_with_y}, 'y'"), 101),
        ("list.clear", xs.to_owned(), 100),
        ("list.index", format!("{ends_with_y}, 'y'"), 100),
        ("list.index", format!("{xs}, 'x', 50"), 1),
        ("list.count", format!("{xs}, 'x'"), 100),
        ("list.sort", "[]".to_owned(), 0),
        ("list.sort", "[1]".to_owned(), 1),
        ("list.sort", "[2, 1]".to_owned(), 3),
        ("list.sort", "[1, 2, 3, 4]".to_owned(), 8),
        ("list.sort", "[4, 3, 2, 1]".to_owned(), 8),
        ("list.reverse", xs.to_owned(), 100),
        ("list.copy", xs.to_owned(), 100),
        ("list.slice", format!("{xs}, 10, 20"), 10),
        ("list.unpack", xs.to_owned(), 100),
        ("list.unpack", format!("{xs}, 5, 5"), 0),
        ("tuple.count", format!("tuple({xs}), 'x'"), 100),
        ("tuple.slice", format!("tuple({xs}), 90"), 10),
        ("set.add", "set(), 1".to_owned(), 1),
        ("set.discard", "set(), 1".to_owned(), 1),
        ("set.pop", "set([1])".to_owned(), 1),
        ("set.clear", "set([1, 2, 3])".to_owned(), 3),
        ("string.join", format!("',', {xs}"), 299),
        ("string.join", "',', []".to_owned(), 0),
    ] {
        assert_eq!(
            units(function, &arguments),
            expected,
            "{function}({arguments})"
        );
    }
}

#[test]
fn sort_and_join_make_room_before_they_work() {
    for (function, arguments) in [
        ("list.sort", "[0] * 10000"),
        ("string.join", "'', [string.rep('x', 1000)] * 1000"),
    ] {
        let mut state = State::new();
        let values = state.values(&format!("return {function}, {arguments}"));
        let limit = state.vm.heap().bytes() + 100_000;
        assert_eq!(
            state.call(values[0], &values[1..], Limits::default().memory(limit)),
            Err(Error::MemoryLimit { limit }),
            "{function}"
        );
        state.release(&values);
    }
}

#[test]
fn the_libraries_release_every_value_they_count() {
    let mut state = State::new();
    let source = "local xs = list((1, 'a', {}, [2])) xs:append({}) xs:extend({[3], 'b'}) \
                  xs:insert(0, (4,)) xs:pop() xs:pop(0) xs:remove('a') xs:copy() xs:slice(1) \
                  xs:unpack() xs:index(1) xs:count({}) xs:reverse() \
                  local ns = [{n = 2}, {n = 1}] ns:sort(function(t) return [t.n] end) ns:clear() \
                  pcall(ns.sort, ns, function(v) ns:append({}) return v end) \
                  local s = set([1, 'a', (2,)]) s:add({}) s:remove(1) s:discard('a') s:pop() \
                  s:copy() s:union([5], {6}) s:intersection([7]) s:difference(set([8])) \
                  s:symmetric_difference((9,)) s:issubset([1]) s:issuperset({2}) s:isdisjoint([3]) \
                  pcall(s.union, s, [ [1] ]) s:clear() \
                  local t = tuple(['x', 'y']) t:count('x') t:slice(0) t:unpack() \
                  string.join(',', t) pcall(string.join, ',', ['a', 1]) \
                  print(#xs, #s)";
    let mut bytes = Vec::new();
    for _ in 0..2 {
        assert_eq!(
            state.run(source),
            Ok("5	0
"
            .to_owned())
        );
        state.vm.collect().expect("a collection");
        bytes.push(state.vm.heap().bytes());
    }
    assert_eq!(bytes[0], bytes[1]);
}

#[test]
fn set_builds_a_set_of_a_collection_s_values() {
    prints(
        "local s = set([1, 2, 2.0, 'a']) print(#s, 1 in s, 2 in s, 'a' in s, 3 in s) \
         local t = set((true, (1, 2))) print(#t, true in t, (1, 2) in t) \
         local copy = set(s) print(copy == s, copy is s, #copy)",
        "3\ttrue\ttrue\ttrue\tfalse\n2\ttrue\ttrue\ntrue\tfalse\t3\n",
    );
}

#[test]
fn set_without_a_collection_builds_an_empty_set() {
    prints(
        "print(#set(), #set(nil), type(set()), set() == set([]))",
        "0\t0\tset\ttrue\n",
    );
}

#[test]
fn set_reads_a_table_s_sequence_without_metamethods() {
    prints(
        "local t = {10, 20, 20, x = 1} \
         print(#set(t), 10 in set(t), 20 in set(t), 'x' in set(t), 1 in set(t)) \
         local proxy = setmetatable({}, \
             {__index = function() return 1 end, __len = function() return 3 end}) \
         print(#set(proxy))",
        "2\ttrue\ttrue\tfalse\tfalse\n0\n",
    );
}

#[test]
fn set_refuses_a_value_that_is_neither_a_collection_nor_a_table() {
    prints(
        "print(pcall(set, 42)) print(pcall(set, 'abc')) print(pcall(function() set(print) end))",
        "false\tbad argument #1 to 'set' (list, tuple, set, or table expected, got number)\n\
         false\tbad argument #1 to 'set' (list, tuple, set, or table expected, got string)\n\
         false\ttest:1: bad argument #1 to 'set' \
         (list, tuple, set, or table expected, got function)\n",
    );
}

#[test]
fn set_refuses_an_element_that_can_t_be_a_member() {
    prints(
        "print(pcall(set, [1, [2]])) print(pcall(set, ((1, set()),))) \
         print(pcall(set, [nil])) print(pcall(set, {1e309 - 1e309}))",
        "false\tunhashable type: 'list'\nfalse\tunhashable type: 'set'\n\
         false\ttable index is nil\nfalse\ttable index is NaN\n",
    );
}

#[test]
fn set_releases_every_value_it_counts() {
    let mut state = State::new();
    let source = "local list, sequence = [1, (2, 3), 'a'], {4, 5} \
                  local built, copy = set(list), set(set(sequence)) \
                  print(pcall(set, [1, [2]])) print(pcall(set, {6, set()}))";
    let mut bytes = Vec::new();
    for _ in 0..2 {
        assert_eq!(
            state.run(source),
            Ok("false\tunhashable type: 'list'\nfalse\tunhashable type: 'set'\n".to_owned())
        );
        state.vm.collect().expect("a collection");
        bytes.push(state.vm.heap().bytes());
    }
    assert_eq!(bytes[0], bytes[1]);
}
