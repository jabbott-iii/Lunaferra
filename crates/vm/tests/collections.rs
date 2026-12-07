//! Tests of lists, tuples, and sets through the crate's public API (ADR-0025: lists, tuples, and
//! sets beside tables; ADR-0026: their details; ADR-0050: element metamethods, loops, tuple keys,
//! and messages). Most compile a Lunaferra source, run it in a `Vm`, and check the values it
//! returns, described as `tostring` will write them, or the exact error it raises; the rest use the
//! heap's API to check charges, the loop collector, weak tables, and tuples as keys. The scripts get
//! a `set` that builds a set from a list or a tuple, as the base library's will (M3.15), and a
//! `setmetatable`, as the base library's will (M2.13).

use lunaferra_bytecode::Prototype;
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, NativeFunction, SetOp, Value, Vm};

/// Compiles `source` into its main prototype.
fn compiled(source: &str) -> Prototype {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source parses");
    compile(bytes, &lexed, &tree).expect("the source compiles")
}

/// Returns a new set of the values of the list or the tuple that is its argument, or an empty set
/// without one, as the base library's `set` will.
fn set(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let values = match call.arguments().first() {
        Some(&(Value::List(handle) | Value::Tuple(handle))) => {
            call.heap().elements(handle)?.to_vec()
        }
        _ => Vec::new(),
    };
    let set = call.heap().create_set(values.len())?;
    if let Value::Set(handle) = set {
        for value in values {
            if let Err(error) = call.heap().set_add(handle, value) {
                call.heap().release(set)?;
                return Err(error);
            }
        }
    }
    call.push(set)
}

/// Gives the table that is its first argument the metatable that is its second, and returns the
/// table, as `setmetatable` does.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [table, Value::Table(metatable)] = *call.arguments() else {
        return Err(Error::NotIndexable("setmetatable"));
    };
    call.heap().set_metatable(table, Some(metatable))?;
    call.heap().increment(table)?;
    call.push(table)
}

/// Returns `true`, as an `__eq` metamethod that says every pair is equal.
fn always(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.push(Value::Boolean(true))
}

/// Returns the length of the list that is its argument, as a method a shared metatable names.
fn size(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let [Value::List(list)] = *call.arguments() else {
        return Err(Error::NotIndexable("size"));
    };
    let len = call.heap().elements(list)?.len();
    call.push(Value::Integer(i64::try_from(len).expect("a length fits")))
}

/// Runs a loop collection, as `collectgarbage()` does.
fn collect(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.heap().collect().map(drop)
}

/// The native functions the tests' scripts call by name.
const NATIVES: [(&str, NativeFunction); 5] = [
    ("set", set),
    ("setmetatable", setmetatable),
    ("always", always),
    ("size", size),
    ("collect", collect),
];

/// Returns the handle of the table `value` holds.
fn table_of(value: Value) -> Handle {
    match value {
        Value::Table(handle) => handle,
        other => panic!("{other:?} isn't a table"),
    }
}

/// Returns a state with seed 0 whose globals hold the tests' native functions.
fn state() -> Vm {
    let mut vm = Vm::with_seed(0).expect("a state");
    let globals = table_of(vm.globals());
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

/// Describes `value` as `tostring` will write it: a string in quotes, a number or a boolean as Lua
/// writes it, a list, a tuple, or a set with its values described in turn, a set's in sorted
/// order, and the type of anything else.
fn describe(heap: &mut Heap, value: Value) -> String {
    let joined = |heap: &mut Heap, values: &[Value]| {
        values
            .iter()
            .map(|&value| describe(heap, value))
            .collect::<Vec<_>>()
    };
    match value {
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::Float(value) => format!("{value:?}"),
        Value::String(handle) => format!(
            "{:?}",
            String::from_utf8_lossy(heap.string_bytes(handle).expect("a string"))
        ),
        Value::List(handle) => {
            let values = heap.elements(handle).expect("a list").to_vec();
            format!("[{}]", joined(heap, &values).join(", "))
        }
        Value::Tuple(handle) => {
            let values = heap.elements(handle).expect("a tuple").to_vec();
            match joined(heap, &values).as_slice() {
                [one] => format!("({one},)"),
                all => format!("({})", all.join(", ")),
            }
        }
        Value::Set(handle) => {
            let mut members = Vec::new();
            let mut member = Value::Nil;
            while let Some(next) = heap.set_next(handle, member).expect("a member") {
                heap.release(next).expect("a release");
                members.push(next);
                member = next;
            }
            let mut described = joined(heap, &members);
            described.sort();
            format!("set([{}])", described.join(", "))
        }
        other => other.type_name().to_owned(),
    }
}

/// Loads `source` in `vm`, calls it, and returns its results described, or the kind of the error it
/// raised, without the position the interpreter adds, which `tests/errors.rs` checks (ADR-0051).
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<String>, Error> {
    let chunk = vm.load(compiled(source)).expect("the chunk loads");
    let results = vm.call(chunk, &[]).map_err(|error| error.kind().clone());
    vm.heap_mut().release(chunk).expect("a release");
    results.map(|values| {
        let described = values
            .iter()
            .map(|&value| describe(vm.heap_mut(), value))
            .collect();
        for value in values {
            vm.heap_mut().release(value).expect("a release");
        }
        described
    })
}

/// Runs `source` in a new state and returns its results described, or the error it raised.
fn run(source: &str) -> Result<Vec<String>, Error> {
    run_in(&mut state(), source)
}

/// Checks that `source` returns the values `expected` describes.
#[track_caller]
fn returns(source: &str, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|&text| text.to_owned()).collect();
    assert_eq!(run(source), Ok(expected), "{source}");
}

/// Checks that `source` raises `error`.
#[track_caller]
fn raises(source: &str, error: Error) {
    assert_eq!(run(source), Err(error), "{source}");
}

#[test]
fn literals_hold_their_values_nil_included() {
    returns(
        "return [1, nil, 3], (1,), (), [], (1, 2), [ [1], (2,) ]",
        &["[1, nil, 3]", "(1,)", "()", "[]", "(1, 2)", "[[1], (2,)]"],
    );
}

#[test]
fn the_last_value_of_a_literal_expands_to_every_result() {
    returns(
        "local function f(...) return [...], (0, ...), [(...)] end return f(1, 2)",
        &["[1, 2]", "(0, 1, 2)", "[1]"],
    );
}

#[test]
fn a_list_has_its_exact_length_and_takes_negative_indexes() {
    returns(
        "local xs = [1, nil, 3] return #xs, xs[0], xs[1], xs[2], xs[-1], xs[-3], xs[1.0]",
        &["3", "1", "nil", "3", "3", "1", "nil"],
    );
    returns(
        "local t = (4, 5) return #t, t[-2], #(), #set([1, 1.0, 2])",
        &["2", "4", "0", "2"],
    );
}

#[test]
fn an_index_outside_the_collection_raises_the_index_error() {
    for source in [
        "local xs = [1, nil, 3] return xs[3]",
        "local xs = [1, nil, 3] return xs[-4]",
        "local xs = [] return xs[0]",
        "local xs = [1] xs[1] = 2",
        "local xs = [1] xs[-2] = 2",
    ] {
        raises(source, Error::IndexOutOfRange("list"));
    }
    raises(
        "local t = (1, 2) return t[2]",
        Error::IndexOutOfRange("tuple"),
    );
    raises(
        "local t = (1, 2) return t[-9223372036854775808]",
        Error::IndexOutOfRange("tuple"),
    );
    raises(
        "local xs = [1] return xs[0.5]",
        Error::NoIntegerRepresentation,
    );
    raises(
        "local xs = [1] xs[1e300] = 1",
        Error::NoIntegerRepresentation,
    );
}

#[test]
fn assigning_to_a_list_replaces_an_element() {
    returns(
        r#"local xs = [1, 2] xs[0] = "a" xs[-1] = nil xs[0.0] = xs[0] + "b" return xs, #xs"#,
        &[r#"["ab", nil]"#, "2"],
    );
}

#[test]
fn a_tuple_or_a_set_has_no_assignment_and_no_key_without_a_metatable() {
    raises("local t = (1,) t[0] = 2", Error::NotIndexable("tuple"));
    raises("local s = set() s[0] = 1", Error::NotIndexable("set"));
    raises("local s = set() return s[0]", Error::NotIndexable("set"));
    raises("local xs = [] xs.name = 1", Error::NotIndexable("list"));
    raises("local xs = [] return xs.name", Error::NotIndexable("list"));
}

#[test]
fn a_shared_metatable_gives_every_list_its_methods_but_never_its_length() {
    let mut vm = state();
    let heap = vm.heap_mut();
    let (metatable, library) = (
        heap.create_table(0, 2).expect("a table"),
        heap.create_table(0, 1).expect("a table"),
    );
    let (index, len, name) = (
        heap.create_string(b"__index").expect("a string"),
        heap.create_string(b"__len").expect("a string"),
        heap.create_string(b"size").expect("a string"),
    );
    let native = heap.create_native(size).expect("a native");
    heap.table_set(table_of(library), name, native)
        .expect("a store");
    heap.table_set(table_of(metatable), index, library)
        .expect("a store");
    heap.table_set(table_of(metatable), len, native)
        .expect("a store");
    let any_list = heap.create_list(0).expect("a list");
    heap.set_metatable(any_list, Some(table_of(metatable)))
        .expect("a metatable");
    assert_eq!(heap.metatable(any_list), Ok(Some(table_of(metatable))));
    for value in [index, len, name, native, library, metatable, any_list] {
        heap.release(value).expect("a release");
    }
    assert_eq!(
        run_in(
            &mut vm,
            "local xs = [1, 2, 3] return xs:size(), #xs, xs.other"
        ),
        Ok(vec!["3".to_owned(), "3".to_owned(), "nil".to_owned()])
    );
    // Tuples share a metatable of their own, which has none here.
    assert_eq!(
        run_in(&mut vm, "local t = (1,) return t:size()"),
        Err(Error::NotIndexable("tuple"))
    );
}

#[test]
fn an_empty_collection_is_false() {
    returns(
        "return not [], not (), not set(), not [nil], not (0,), not set([0]), [] or 5",
        &["true", "true", "true", "false", "false", "false", "5"],
    );
}

#[test]
fn in_tests_a_list_s_values_and_a_set_s_members() {
    returns(
        r#"local nan = 1e309 - 1e309
        return 3 in [1, 2, 3], 4 in [1, 2, 3], nil in [nil], nil in [], 1.0 in (1,),
            [1] in [ [1] ], (1,) in [(1,)], "a" in set(["a"]), nil in set(["a"]),
            nan in set(["a"]), (1, 2) in set([(1, 2.0)]), 4 not in (4,)"#,
        &[
            "true", "false", "true", "false", "true", "true", "true", "true", "false", "false",
            "true", "false",
        ],
    );
}

#[test]
fn in_a_set_or_a_table_refuses_a_value_that_can_change() {
    raises("return [1] in set()", Error::Unhashable("list"));
    raises("return set() in {}", Error::Unhashable("set"));
    raises("return ([1],) in set()", Error::Unhashable("list"));
}

#[test]
fn equality_compares_collections_by_value() {
    returns(
        r#"local nan = 1e309 - 1e309
        local xs = [nan]
        return [1, 2] == [1, 2], [1, 2] == [1, 2.0], [1] == [2], [1] == [1, 2], [1] == (1,),
            (1, [2]) == (1, [2]), set([1, 2]) == set([2, 1]), set([1]) == set([1, 2]),
            set([1]) == set([2]), [nil] == [nil], [nan] == [nan], xs == xs, [1] != [1],
            ({},) == ({},), [ [1, [2]] ] == [ [1, [2]] ]"#,
        &[
            "true", "true", "false", "false", "false", "true", "true", "false", "false", "true",
            "false", "true", "false", "false", "true",
        ],
    );
}

#[test]
fn elements_compare_with_their_metamethods() {
    returns(
        "local calls = 0
        local mt = {}
        mt.__eq = function(a, b)
          nonlocal calls
          calls = calls + 1
          return a.v == b.v
        end
        local function object(v) return setmetatable({v = v}, mt) end
        local a, b, c = object(1), object(1), object(2)
        return [a, c] == [b, c], [a] == [c], b in [c, a], (a, 1) != (b, 1), calls",
        &["true", "false", "true", "false", "5"],
    );
}

#[test]
fn a_native_metamethod_decides_an_element_at_once() {
    returns(
        "local mt = {__eq = always}
        return [setmetatable({}, mt), 1] == [{}, 1], {} in [setmetatable({}, mt)]",
        &["true", "true"],
    );
}

#[test]
fn an_element_s_result_is_tested_for_truth() {
    returns(
        "local falsy = setmetatable({}, {__bool = function(t) return false end})
        local mt = {__eq = function(a, b) return falsy end}
        local zero = {__eq = function(a, b) return 0 end}
        return [setmetatable({}, mt)] == [{}], [setmetatable({}, zero)] == [{}]",
        &["false", "false"],
    );
}

#[test]
fn a_metamethod_may_compare_collections_while_a_comparison_waits() {
    returns(
        "local mt = {}
        mt.__eq = function(a, b) return a.items == b.items end
        local function box(items) return setmetatable({items = items}, mt) end
        local inner = box([box([1]), box([2])])
        return [inner] == [box([box([1]), box([2])])], [inner] == [box([box([1])])],
            box([3]) in [ [1], box([3]) ], [box([3])] in [ [1], box([3]) ]",
        &["true", "false", "true", "false"],
    );
}

#[test]
fn an_error_in_an_element_s_metamethod_leaves_nothing_behind() {
    let mut vm = state();
    let failing = "local mt = {__eq = function(a, b) local f = nil return f() end}
        return [ [setmetatable({}, mt)] ] == [ [{}] ]";
    // A comparison inside the metamethod fails while the outer one waits.
    let nested = r#"local mt = {__eq = function(a, b) return [ [1] ] < [ ["a"] ] end}
        return [ [setmetatable({}, mt)] ] == [ [{}] ]"#;
    let fine = "local mt = {__eq = function(a, b) return true end}
        return [ [setmetatable({}, mt)] ] == [ [{}] ]";
    // The first round grows the stack and the state's lists, which keep their capacity, so the
    // second round must end with the bytes the first ended with.
    let mut ends = Vec::new();
    for _ in 0..2 {
        assert_eq!(run_in(&mut vm, failing), Err(Error::NotCallable("nil")));
        assert_eq!(
            run_in(&mut vm, nested),
            Err(Error::Compare {
                left: "number",
                right: "string"
            })
        );
        assert_eq!(run_in(&mut vm, fine), Ok(vec!["true".to_owned()]));
        ends.push(vm.heap().bytes());
    }
    assert_eq!(ends[0], ends[1]);
}

#[test]
fn collections_that_hold_themselves_compare_up_to_200_levels() {
    returns(
        "local a = [nil] a[0] = a local c = [a] return a == a, a == c, a <= a",
        &["true", "true", "true"],
    );
    raises(
        "local a, b = [nil], [nil] a[0] = a b[0] = b return a == b",
        Error::CStackOverflow,
    );
    // 200 levels compare, and 201 don't.
    returns(
        "local a, b = [], [] for i = 0, 199 do a, b = [a], [b] end return a == b, a < b",
        &["true", "false"],
    );
    raises(
        "local a, b = [], [] for i = 0, 200 do a, b = [a], [b] end return a == b",
        Error::CStackOverflow,
    );
}

#[test]
fn orderings_compare_the_first_unequal_elements_then_the_lengths() {
    returns(
        r#"return [1, 2] < [1, 3], [1, 2] < [1, 2], [1, 2] <= [1, 2], [1] < [1, 0], [2] > [1, 5],
            (1, "a") < (1, "b"), [] < [nil], [nil] < [nil], [1, 3] <= [1, 2], [3] >= [2],
            [ [1] ] < [ [2] ], [ [1, 2] ] <= [ [1, 2], 0 ]"#,
        &[
            "true", "false", "true", "true", "true", "true", "true", "false", "false", "true",
            "true", "true",
        ],
    );
}

#[test]
fn sets_order_as_subsets() {
    returns(
        "local a, b = set([1]), set([1, 2])
        return a < b, a <= a, a < a, set([3]) <= b, b > a, b >= set([2]), b <= a",
        &["true", "true", "false", "false", "true", "true", "false"],
    );
    // Sets inside lists and tuples compare by their members too.
    returns(
        "return [set([1])] == [set([1.0])], (set([1]),) < (set([1, 2]),), [set()] <= [set([0])]",
        &["true", "true", "true"],
    );
}

#[test]
fn elements_without_an_order_raise_the_compare_error() {
    raises(
        r#"return [1] < ["a"]"#,
        Error::Compare {
            left: "number",
            right: "string",
        },
    );
    raises(
        "return [nil] < [1]",
        Error::Compare {
            left: "nil",
            right: "number",
        },
    );
    raises(
        "return [1] < (1,)",
        Error::Compare {
            left: "list",
            right: "tuple",
        },
    );
    raises(
        "return set() < [1]",
        Error::Compare {
            left: "set",
            right: "list",
        },
    );
    raises(
        "return [{}] < [{}]",
        Error::Compare {
            left: "table",
            right: "table",
        },
    );
}

#[test]
fn elements_order_with_their_metamethods() {
    returns(
        "local mt = {}
        mt.__lt = function(a, b) return a.v < b.v end
        mt.__le = function(a, b) return a.v <= b.v end
        local function object(v) return setmetatable({v = v}, mt) end
        return [object(1)] < [object(2)], [object(2)] <= [object(2)], (object(3),) > (object(2),)",
        &["true", "true", "true"],
    );
}

#[test]
fn nested_elements_order_with_their_metamethods_at_every_level() {
    // Each level finds its first pair that isn't equal by `==`, so `__eq` runs once more at each
    // level down, and only the innermost pair calls `__lt` or `__le`, as Python's lists call them.
    // `>` and `>=` run as `<` and `<=` with their operands swapped. `traced()` returns the calls
    // made since it last ran, and `[[` would start a long string, so each `[ [` takes a space.
    let prelude = r#"local trace = ""
        local function note(call)
          nonlocal trace
          trace = call if trace == "" else trace + " " + call
        end
        local function traced()
          nonlocal trace
          local calls = trace
          trace = ""
          return calls
        end
        local mt = {}
        mt.__lt = function(a, b) note(f"{a.v}<{b.v}") return a.v < b.v end
        mt.__le = function(a, b) note(f"{a.v}<={b.v}") return a.v <= b.v end
        mt.__eq = function(a, b) note(f"{a.v}=={b.v}") return a.v == b.v end
        local function object(v) return setmetatable({v = v}, mt) end
        local high, low, five, other = object(2), object(1), object(5), object(5)"#;
    let traces = |body: &str, expected: &[&str]| returns(&format!("{prelude}\n{body}"), expected);
    // `__eq` finds the pair unequal at each level, and `__lt` or `__le` orders it.
    traces(
        "local h, l = [ [high] ], [ [low] ]
        return h < l, traced(), h <= l, traced(), h > l, traced(), h >= l, traced()",
        &[
            "false",
            r#""2==1 2==1 2<1""#,
            "false",
            r#""2==1 2==1 2<=1""#,
            "true",
            r#""1==2 1==2 1<2""#,
            "true",
            r#""1==2 1==2 1<=2""#,
        ],
    );
    traces(
        "local h, l = [ ([high],) ], [ ([low],) ]
        return h < l, traced(), h <= l, traced(), h > l, traced(), h >= l, traced()",
        &[
            "false",
            r#""2==1 2==1 2==1 2<1""#,
            "false",
            r#""2==1 2==1 2==1 2<=1""#,
            "true",
            r#""1==2 1==2 1==2 1<2""#,
            "true",
            r#""1==2 1==2 1==2 1<=2""#,
        ],
    );
    // `__eq` finds the pair equal at each level, and a later pair or the lengths decide.
    traces(
        "local f, o = [ [ [five] ] ], [ [ [other] ] ]
        return f < o, f <= o, f > o, f >= o, traced(),
            [ [five, 1] ] < [ [other, 2] ], traced(),
            [ [ [five, 1] ] ] > [ [ [other, 0] ] ], traced(),
            [ [five] ] < [ [other], 0 ], traced(),
            [ [ [five] ], 0 ] <= [ [ [other] ] ], traced()",
        &[
            "false",
            "true",
            "false",
            "true",
            r#""5==5 5==5 5==5 5==5""#,
            "true",
            r#""5==5 5==5""#,
            "true",
            r#""5==5 5==5 5==5""#,
            "true",
            r#""5==5""#,
            "false",
            r#""5==5""#,
        ],
    );
}

#[test]
fn a_metamethod_may_order_nested_collections_while_a_nested_comparison_waits() {
    // Each metamethod compares nested lists of its own while the nested comparison that called it
    // waits, and the inner objects' metamethods do the same once more.
    returns(
        "local mt = {}
        mt.__lt = function(a, b) return [ [a.v] ] < [ [b.v] ] end
        mt.__le = function(a, b) return [ [ [a.v] ] ] <= [ [ [b.v] ] ] end
        mt.__eq = function(a, b) return [ [a.v] ] == [ [b.v] ] end
        local function box(v) return setmetatable({v = v}, mt) end
        local one, two, three = box(box(1)), box(box(2)), box(box(3))
        return [ [two] ] < [ [one] ], [ [one] ] < [ [two] ], [ [ [two] ] ] <= [ [ [box(box(2))] ] ],
            [ [ [three] ] ] >= [ [ [two] ] ], [ [one, 1] ] > [ [box(box(1)), 0] ]",
        &["false", "true", "true", "true", "true"],
    );
}

#[test]
fn nested_elements_without_an_order_raise_the_compare_error() {
    raises(
        "return [ [{}] ] < [ [{}] ]",
        Error::Compare {
            left: "table",
            right: "table",
        },
    );
    // There is no `__le` from `__lt` three levels down, as at the top.
    raises(
        "local mt = {__lt = function(a, b) return true end}
        return [ [ [setmetatable({}, mt)] ] ] <= [ [ [setmetatable({}, mt)] ] ]",
        Error::Compare {
            left: "table",
            right: "table",
        },
    );
    // `>` swaps its operands before the first level, so the error names them swapped.
    raises(
        r#"return [ ([1],) ] > [ (["a"],) ]"#,
        Error::Compare {
            left: "string",
            right: "number",
        },
    );
}

#[test]
fn plus_joins_and_times_repeats() {
    returns(
        "return [1] + [2, 3], (1,) + (), [1, 2] * 2, 3 * (0,), [1] * 0, [1] * -1, [1] * 2.0,
            () * 5",
        &[
            "[1, 2, 3]",
            "(1,)",
            "[1, 2, 1, 2]",
            "(0, 0, 0)",
            "[]",
            "[]",
            "[1, 1]",
            "()",
        ],
    );
}

#[test]
fn joining_or_repeating_other_values_raises_the_arithmetic_errors() {
    raises("return [1] + (1,)", Error::Arithmetic("list"));
    raises("return [1] - [1]", Error::Arithmetic("list"));
    raises("return 1 + [1]", Error::Arithmetic("list"));
    raises("return [1] * 1.5", Error::NoIntegerRepresentation);
    raises(
        r#"return [1] * "2""#,
        Error::StringArithmetic {
            event: "mul",
            left: "list",
            right: "string",
        },
    );
    raises("return [1] * 2147483649", Error::OutOfMemory);
    raises("return [1, 2] * 9223372036854775807", Error::OutOfMemory);
}

#[test]
fn each_value_joined_or_repeated_counts_a_work_unit() {
    let mut vm = state();
    let units = |vm: &mut Vm, source: &str| {
        let before = vm.heap().work_units();
        run_in(vm, source).expect("the script runs");
        vm.heap().work_units() - before
    };
    let none = units(&mut vm, "local xs = [0] return xs * 0");
    assert_eq!(units(&mut vm, "local xs = [0] return xs * 100") - none, 100);
    assert_eq!(
        units(&mut vm, "local xs = [0] return xs + [1, 2] * 0") - none,
        1
    );
}

#[test]
fn the_set_operators_give_union_intersection_and_differences() {
    returns(
        "local a, b = set([1, 2, 3]), set([3, 4])
        return a | b, a & b, a - b, a ^ b, b - a, a | a",
        &[
            "set([1, 2, 3, 4])",
            "set([3])",
            "set([1, 2])",
            "set([1, 2, 4])",
            "set([4])",
            "set([1, 2, 3])",
        ],
    );
    raises("return set() << set()", Error::Bitwise("set"));
    raises("return set() | 1", Error::Bitwise("set"));
    raises("return set() + set()", Error::Arithmetic("set"));
}

#[test]
fn equal_tuples_are_one_key_nil_and_nan_included() {
    returns(
        r#"local nan = 1e309 - 1e309
        local t = {}
        t[(1, 2)] = "a"
        t[(1.0, 2)] = "b"
        t[(1, nil)] = "n"
        t[((1,), "x")] = "nested"
        local k = (nan,)
        t[k] = "nan"
        return t[(1, 2)], t[(1, nil)], t[(1, 3)], t[((1.0,), "x")], t[k], t[(nan,)],
            (1, 2) in t, t[(k,)] == t[(k,)]"#,
        &[
            r#""b""#,
            r#""n""#,
            "nil",
            r#""nested""#,
            r#""nan""#,
            "nil",
            "true",
            "true",
        ],
    );
    // Two tuples that hold the same tuple are one key.
    returns(
        "local inner = (1,) local t = {} t[(inner, 2)] = 1 return t[(inner, 2)]",
        &["1"],
    );
}

#[test]
fn a_value_that_can_change_is_no_key_nor_member() {
    for (source, name) in [
        ("local t = {} t[ [1] ] = 1", "list"),
        ("local t = {} return t[ [1] ]", "list"),
        ("local t = {} t[([1],)] = 1", "list"),
        ("local t = {} t[set()] = 1", "set"),
        ("local t = {} return t[((1, set()),)]", "set"),
        ("return set([ [1] ])", "list"),
        ("return set([set()])", "set"),
    ] {
        raises(source, Error::Unhashable(name));
    }
    raises("return set([nil])", Error::IndexIsNil);
    raises(
        "local nan = 1e309 - 1e309 return set([nan])",
        Error::IndexIsNan,
    );
}

#[test]
fn a_tuple_key_may_have_200_levels_and_no_more() {
    returns(
        "local t = () for i = 0, 199 do t = (t,) end local k = {} k[t] = 1 return k[t]",
        &["1"],
    );
    raises(
        "local t = () for i = 0, 200 do t = (t,) end local k = {} k[t] = 1",
        Error::CStackOverflow,
    );
    // A tuple whose inner tuple was hashed first counts the inner one's levels.
    raises(
        "local t = () for i = 0, 199 do t = (t,) end local k = {} k[t] = 1 k[(t,)] = 2",
        Error::CStackOverflow,
    );
}

#[test]
fn a_generic_for_visits_a_collection_s_values_nil_included() {
    returns(
        r#"local out, n = {}, 0
        for v in [1, nil, 3] do
          out[n] = "nil" if v == nil else v
          n = n + 1
        end
        local total = 0
        for v in set([1, 2, 3]) do total = total + v end
        local second
        for v, w in (5,) do second = w end
        local ran = false
        for v in [] do ran = true end
        for v in set() do ran = true end
        return n, out[0], out[1], out[2], total, second, ran"#,
        &["3", "1", r#""nil""#, "3", "6", "nil", "false"],
    );
}

#[test]
fn a_loop_reads_each_element_as_it_is_at_its_pass() {
    returns(
        "local xs = [1, 2, 3] local sum = 0
        for v in xs do xs[2] = 10 sum = sum + v end
        for v in (4,) do break end
        return sum",
        &["13"],
    );
}

#[test]
fn a_list_that_holds_itself_is_freed_by_one_collection() {
    let mut heap = Heap::with_seed(0);
    let before = heap.bytes();
    let list = heap.create_list(0).expect("a list");
    let Value::List(handle) = list else {
        panic!("{list:?} isn't a list");
    };
    heap.list_append(handle, list).expect("an append");
    heap.release(list).expect("a release");
    assert!(heap.bytes() > before);
    assert_eq!(heap.collect(), Ok(true));
    assert_eq!(heap.bytes(), before);
}

#[test]
fn loops_through_tuples_and_sets_are_freed_by_one_collection() {
    let mut vm = state();
    let bytes = vm.heap().bytes();
    run_in(
        &mut vm,
        "local xs = [nil] xs[0] = (xs,)
        local t = {} t.s = set([(t,)])
        xs, t = nil, nil
        collect()",
    )
    .expect("the script runs");
    // The first run grows the stack and the list of candidates, which keep their capacity, so a
    // second run must end where the first did.
    let after = vm.heap().bytes();
    run_in(
        &mut vm,
        "local xs = [nil] xs[0] = (xs,)
        local t = {} t.s = set([(t,)])
        xs, t = nil, nil
        collect()",
    )
    .expect("the script runs");
    assert!(after >= bytes);
    assert_eq!(vm.heap().bytes(), after);
}

#[test]
fn the_collection_log_names_lists_tuples_and_sets() {
    let mut heap = Heap::with_seed(0);
    heap.record_collections();
    let (list, set) = (
        heap.create_list(1).expect("a list"),
        heap.create_set(1).expect("a set"),
    );
    let tuple = heap.create_tuple(&[list, set]).expect("a tuple");
    let (Value::List(list_handle), Value::Set(set_handle)) = (list, set) else {
        panic!("{list:?} {set:?}");
    };
    heap.list_append(list_handle, tuple).expect("an append");
    let table = heap.create_table(0, 1).expect("a table");
    heap.set_add(set_handle, table).expect("an add");
    heap.table_set(table_of(table), Value::Integer(5), tuple)
        .expect("a store");
    for value in [list, set, tuple, table] {
        heap.release(value).expect("a release");
    }
    assert_eq!(heap.collect(), Ok(true));
    let freed: Vec<String> = heap.collections()[0]
        .freed
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(freed, ["table 0.0", "list 0.0", "tuple 1.0", "set 0.0"]);
    assert_eq!(heap.bytes(), 0);
}

/// Returns a new table whose metatable's `__mode` is `"kv"`, with the metatable and the two strings
/// that make it, each a counted reference the caller owns.
fn weak_table(heap: &mut Heap) -> [Value; 4] {
    let (table, metatable) = (
        heap.create_table(0, 0).expect("a table"),
        heap.create_table(0, 1).expect("a table"),
    );
    let (mode, kv) = (
        heap.create_string(b"__mode").expect("a string"),
        heap.create_string(b"kv").expect("a string"),
    );
    heap.table_set(table_of(metatable), mode, kv)
        .expect("a store");
    heap.set_metatable(table, Some(table_of(metatable)))
        .expect("a metatable");
    [table, metatable, mode, kv]
}

#[test]
fn a_weak_table_lets_go_of_lists_and_sets_but_keeps_tuples() {
    // A heap keeps the names of the events it looked up and the room of its list of weak tables,
    // so a heap that made and dropped a weak table alone shows what stays.
    let mut baseline = Heap::with_seed(0);
    for value in weak_table(&mut baseline) {
        baseline.release(value).expect("a release");
    }
    baseline.collect().expect("a collection");
    let mut heap = Heap::with_seed(0);
    let [table, metatable, mode, kv] = weak_table(&mut heap);
    let (list, tuple, set) = (
        heap.create_list(0).expect("a list"),
        heap.create_tuple(&[Value::Integer(1)]).expect("a tuple"),
        heap.create_set(0).expect("a set"),
    );
    for (key, value) in [(1, list), (2, tuple), (3, set)] {
        heap.table_set(table_of(table), Value::Integer(key), value)
            .expect("a store");
    }
    heap.table_set(table_of(table), tuple, Value::Integer(4))
        .expect("a store");
    for value in [list, tuple, set] {
        heap.release(value).expect("a release");
    }
    assert_eq!(heap.table_entries(table_of(table)), Ok(2));
    let key = heap.create_tuple(&[Value::Integer(1)]).expect("a tuple");
    assert_eq!(heap.table_get(table_of(table), key), Ok(Value::Integer(4)));
    for value in [key, table, metatable, mode, kv] {
        heap.release(value).expect("a release");
    }
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), baseline.bytes());
}

#[test]
fn collections_count_their_charges() {
    let mut heap = Heap::with_seed(0);
    let list = heap.create_list(0).expect("a list");
    assert_eq!(heap.bytes(), 56);
    let Value::List(handle) = list else {
        panic!("{list:?} isn't a list");
    };
    heap.list_append(handle, Value::Nil).expect("an append");
    // A buffer grows to at least 4 slots, of 16 bytes each.
    assert_eq!(heap.bytes(), 56 + 4 * 16);
    for _ in 0..4 {
        heap.list_append(handle, Value::Integer(1))
            .expect("an append");
    }
    assert_eq!(heap.bytes(), 56 + 8 * 16);
    let tuple = heap
        .create_tuple(&[Value::Nil, Value::Nil, Value::Nil])
        .expect("a tuple");
    assert_eq!(heap.bytes(), 56 + 8 * 16 + 56 + 3 * 16);
    heap.release(list).expect("a release");
    heap.release(tuple).expect("a release");
    let set = heap.create_set(0).expect("a set");
    assert_eq!(heap.bytes(), 104);
    let Value::Set(handle) = set else {
        panic!("{set:?} isn't a set");
    };
    heap.set_add(handle, Value::Boolean(true)).expect("an add");
    // A set's members fill a table's nodes, of 40 bytes each.
    assert_eq!(heap.bytes(), 104 + 40);
    heap.set_add(handle, Value::Boolean(true)).expect("an add");
    assert_eq!(heap.set_len(handle), Ok(1));
    heap.release(set).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn the_heap_refuses_what_a_collection_can_t_hold() {
    let mut heap = Heap::with_seed(0);
    assert_eq!(heap.create_list(1 << 32), Err(Error::OutOfMemory));
    assert_eq!(heap.create_set(1 << 31), Err(Error::TableOverflow));
    let set = heap.create_set(0).expect("a set");
    let list = heap.create_list(0).expect("a list");
    let (Value::Set(set_handle), Value::List(list_handle)) = (set, list) else {
        panic!("{set:?} {list:?}");
    };
    // A stale handle changes nothing, whatever the operation.
    let stale = heap.create_tuple(&[]).expect("a tuple");
    heap.release(stale).expect("a release");
    let Value::Tuple(stale_handle) = stale else {
        panic!("{stale:?}");
    };
    let bytes = heap.bytes();
    assert_eq!(
        heap.list_append(list_handle, stale),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.list_append(stale_handle, Value::Nil),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.create_tuple(&[Value::Integer(1), stale]),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.set_add(set_handle, stale),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.set_add(stale_handle, Value::Nil),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.set_contains(stale_handle, Value::Nil),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(
        heap.set_next(set_handle, Value::Integer(1)),
        Err(Error::InvalidKeyToNext)
    );
    // A list is no key nor member, whatever asks.
    let table = heap.create_table(0, 0).expect("a table");
    assert_eq!(
        heap.table_set(table_of(table), list, Value::Integer(1)),
        Err(Error::Unhashable("list"))
    );
    assert_eq!(
        heap.table_next(table_of(table), list),
        Err(Error::Unhashable("list"))
    );
    assert_eq!(
        heap.set_next(set_handle, list),
        Err(Error::Unhashable("list"))
    );
    assert_eq!(
        heap.set_contains(set_handle, set),
        Err(Error::Unhashable("set"))
    );
    heap.release(table).expect("a release");
    assert_eq!(
        heap.elements(stale_handle),
        Err(Error::StaleHandle(stale_handle))
    );
    assert_eq!(heap.bytes(), bytes);
    heap.release(set).expect("a release");
    heap.release(list).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

/// Returns a new list and its handle.
fn new_list(heap: &mut Heap) -> (Value, Handle) {
    let list = heap.create_list(0).expect("a list");
    let Value::List(handle) = list else {
        panic!("{list:?} isn't a list");
    };
    (list, handle)
}

/// Returns a new set of `members` and its handle.
fn new_set(heap: &mut Heap, members: &[Value]) -> (Value, Handle) {
    let set = heap.create_set(members.len()).expect("a set");
    let Value::Set(handle) = set else {
        panic!("{set:?} isn't a set");
    };
    for &member in members {
        heap.set_add(handle, member).expect("an add");
    }
    (set, handle)
}

/// Returns the handle of a set that is freed, which names no live object.
fn stale_set(heap: &mut Heap) -> Handle {
    let (set, handle) = new_set(heap, &[]);
    heap.release(set).expect("a release");
    handle
}

#[test]
fn the_heap_inserts_pops_reverses_and_clears_a_list() {
    let mut heap = Heap::with_seed(0);
    let (list, handle) = new_list(&mut heap);
    for (position, value) in [(0, 3), (0, 1), (9, 5), (1, 2), (3, 4)] {
        heap.list_insert(handle, position, Value::Integer(value))
            .expect("an insert");
    }
    let values = |heap: &Heap| heap.elements(handle).expect("a list").to_vec();
    assert_eq!(values(&heap), [1, 2, 3, 4, 5].map(Value::Integer));
    // A buffer grows to 4 slots, then 8, as an append's does.
    assert_eq!(heap.bytes(), 56 + 8 * 16);
    assert_eq!(heap.list_pop(handle, 4), Ok(Value::Integer(5)));
    assert_eq!(heap.list_pop(handle, 0), Ok(Value::Integer(1)));
    assert_eq!(
        heap.list_pop(handle, 3),
        Err(Error::IndexOutOfRange("list"))
    );
    heap.list_reverse(handle).expect("a reverse");
    assert_eq!(values(&heap), [4, 3, 2].map(Value::Integer));
    // A list's values are released once it lets go of them, and its buffer is freed.
    let string = heap.create_string(b"held").expect("a string");
    heap.list_insert(handle, 1, string).expect("an insert");
    heap.release(string).expect("a release");
    heap.list_clear(handle).expect("a clear");
    assert_eq!(values(&heap), []);
    assert_eq!(heap.bytes(), 56);
    heap.list_clear(handle).expect("a clear");
    heap.release(list).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_list_s_buffer_counts_while_it_is_taken() {
    let mut heap = Heap::with_seed(0);
    let (list, handle) = new_list(&mut heap);
    for value in [2, 1] {
        heap.list_append(handle, Value::Integer(value))
            .expect("an append");
    }
    let held = 56 + 4 * 16;
    assert_eq!(heap.bytes(), held);
    let mut values = heap.list_take(handle).expect("a take");
    assert_eq!(heap.elements(handle), Ok(&[][..]));
    assert_eq!(heap.bytes(), held);
    // A value added while the buffer is out comes back from the restore, its own buffer refunded.
    heap.list_append(handle, Value::Boolean(true))
        .expect("an append");
    assert_eq!(heap.bytes(), held + 4 * 16);
    values.reverse();
    assert_eq!(
        heap.list_restore(handle, values),
        Ok(vec![Value::Boolean(true)])
    );
    assert_eq!(
        heap.elements(handle),
        Ok(&[Value::Integer(1), Value::Integer(2)][..])
    );
    assert_eq!(heap.bytes(), held);
    // A buffer that grew while it was out counts its new slots once it is back.
    let mut values = heap.list_take(handle).expect("a take");
    values.reserve_exact(16);
    let capacity = u64::try_from(values.capacity()).expect("a capacity");
    assert_eq!(heap.list_restore(handle, values), Ok(Vec::new()));
    assert_eq!(heap.bytes(), 56 + capacity * 16);
    // A list freed while its buffer is out refunds the buffer too.
    let values = heap.list_take(handle).expect("a take");
    heap.release(list).expect("a release");
    assert_eq!(heap.bytes(), 0);
    assert_eq!(
        heap.list_restore(handle, values),
        Err(Error::StaleHandle(handle))
    );
}

#[test]
fn the_heap_removes_and_clears_a_set_s_members() {
    let mut heap = Heap::with_seed(0);
    let string = heap.create_string(b"member").expect("a string");
    let charge = heap.bytes();
    let (set, handle) = new_set(&mut heap, &[Value::Integer(7), string]);
    heap.release(string).expect("a release");
    assert_eq!(heap.set_remove(handle, Value::Float(7.0)), Ok(true));
    assert_eq!(heap.set_remove(handle, Value::Integer(7)), Ok(false));
    assert_eq!(heap.set_remove(handle, Value::Nil), Ok(false));
    assert_eq!(heap.set_remove(handle, Value::Float(f64::NAN)), Ok(false));
    let (list, _) = new_list(&mut heap);
    assert_eq!(
        heap.set_remove(handle, list),
        Err(Error::Unhashable("list"))
    );
    heap.release(list).expect("a release");
    // The set lets go of the string it held, which nothing else holds, so it is freed.
    let bytes = heap.bytes();
    let member = heap.create_string(b"member").expect("a string");
    assert_eq!(heap.set_remove(handle, member), Ok(true));
    heap.release(member).expect("a release");
    assert_eq!(heap.bytes(), bytes - charge);
    for member in 0..10 {
        heap.set_add(handle, Value::Integer(member))
            .expect("an add");
    }
    heap.set_clear(handle).expect("a clear");
    assert_eq!(heap.set_len(handle), Ok(0));
    assert_eq!(heap.bytes(), 104);
    heap.release(set).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn the_heap_tests_subsets_and_combines_sets() {
    let mut heap = Heap::with_seed(0);
    let one_two = [1, 2].map(Value::Integer);
    let (a, a_handle) = new_set(&mut heap, &one_two);
    let (b, b_handle) = new_set(&mut heap, &[1, 2, 3].map(Value::Integer));
    assert_eq!(heap.set_is_subset(a_handle, b_handle), Ok(true));
    assert_eq!(heap.set_is_subset(b_handle, a_handle), Ok(false));
    assert_eq!(heap.set_is_subset(a_handle, a_handle), Ok(true));
    for (op, len) in [
        (SetOp::Union, 3),
        (SetOp::Intersection, 2),
        (SetOp::Difference, 1),
        (SetOp::SymmetricDifference, 1),
    ] {
        let result = heap.set_operation(op, b_handle, a_handle).expect("a set");
        let Value::Set(result_handle) = result else {
            panic!("{result:?} isn't a set");
        };
        assert_eq!(heap.set_len(result_handle), Ok(len), "{op:?}");
        heap.release(result).expect("a release");
    }
    heap.release(a).expect("a release");
    heap.release(b).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn the_list_and_set_edits_refuse_a_stale_handle() {
    let mut heap = Heap::with_seed(0);
    let (list, handle) = new_list(&mut heap);
    heap.release(list).expect("a release");
    let stale = Err(Error::StaleHandle(handle));
    assert_eq!(heap.list_insert(handle, 0, Value::Nil), stale);
    assert_eq!(heap.list_pop(handle, 0), Err(Error::StaleHandle(handle)));
    assert_eq!(heap.list_clear(handle), stale);
    assert_eq!(heap.list_reverse(handle), stale);
    assert_eq!(heap.list_take(handle), Err(Error::StaleHandle(handle)));
    let gone = stale_set(&mut heap);
    let (set, live) = new_set(&mut heap, &[Value::Integer(1)]);
    let stale = Err(Error::StaleHandle(gone));
    assert_eq!(
        heap.set_remove(gone, Value::Integer(1)),
        Err(Error::StaleHandle(gone))
    );
    assert_eq!(heap.set_clear(gone), stale);
    assert_eq!(
        heap.set_is_subset(gone, live),
        Err(Error::StaleHandle(gone))
    );
    assert_eq!(
        heap.set_is_subset(live, gone),
        Err(Error::StaleHandle(gone))
    );
    assert_eq!(
        heap.set_operation(SetOp::Union, live, gone),
        Err(Error::StaleHandle(gone))
    );
    heap.release(set).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

/// A value of a generated tuple: a number, a string, `nil`, a boolean, or a tuple of them.
#[derive(Clone, Debug)]
enum Item {
    Integer(i64),
    Nil,
    Boolean(bool),
    Text(String),
    Tuple(Vec<Item>),
}

/// Returns a generated item, at most `depth` levels of tuples deep.
fn item(source: &mut Source, depth: u64) -> Item {
    match source.below(if depth == 0 { 4 } else { 5 }) {
        0 => Item::Integer(i64::try_from(source.below(5)).expect("a small number") - 2),
        1 => Item::Nil,
        2 => Item::Boolean(source.below(2) == 1),
        3 => Item::Text(
            [
                "a",
                "bb",
                "a long string that the heap doesn't intern, 41 b",
            ][usize::try_from(source.below(3)).expect("a small index")]
            .to_owned(),
        ),
        _ => Item::Tuple(
            (0..source.below(4))
                .map(|_| item(source, depth - 1))
                .collect(),
        ),
    }
}

/// Builds `item` in `heap`, as a counted reference: its numbers as floats when `floats` is set, so
/// that the two copies differ in every way equal values may.
fn build(heap: &mut Heap, item: &Item, floats: bool) -> Value {
    match item {
        &Item::Integer(integer) if floats => {
            Value::Float(f64::from(i32::try_from(integer).expect("small")))
        }
        &Item::Integer(integer) => Value::Integer(integer),
        Item::Nil => Value::Nil,
        &Item::Boolean(value) => Value::Boolean(value),
        Item::Text(text) => heap.create_string(text.as_bytes()).expect("a string"),
        Item::Tuple(items) => {
            let values: Vec<Value> = items.iter().map(|item| build(heap, item, floats)).collect();
            let tuple = heap.create_tuple(&values).expect("a tuple");
            for value in values {
                heap.release(value).expect("a release");
            }
            tuple
        }
    }
}

/// Builds two copies of the tuple of `items` apart, and checks that a table and a set each hold
/// one entry for them, and that both copies find it.
fn equal_tuples_are_one_key(items: &[Item]) -> bool {
    let mut heap = Heap::with_seed(7);
    let tuple = Item::Tuple(items.to_vec());
    let (first, second) = (
        build(&mut heap, &tuple, false),
        build(&mut heap, &tuple, true),
    );
    let (table, set) = (
        heap.create_table(0, 0).expect("a table"),
        heap.create_set(0).expect("a set"),
    );
    let Value::Set(set_handle) = set else {
        return false;
    };
    heap.table_set(table_of(table), first, Value::Integer(1))
        .expect("a store");
    heap.table_set(table_of(table), second, Value::Integer(2))
        .expect("a store");
    heap.set_add(set_handle, first).expect("an add");
    heap.set_add(set_handle, second).expect("an add");
    let held = heap.table_entries(table_of(table)) == Ok(1)
        && heap.set_len(set_handle) == Ok(1)
        && heap.table_get(table_of(table), first) == Ok(Value::Integer(2))
        && heap.set_contains(set_handle, second) == Ok(true);
    for value in [first, second, table, set] {
        heap.release(value).expect("a release");
    }
    held
}

#[test]
fn equal_tuples_built_apart_are_one_key_in_a_table_and_one_member_in_a_set() {
    Config::default().assert(
        |source| -> Vec<Item> { (0..source.below(5)).map(|_| item(source, 3)).collect() },
        |items| equal_tuples_are_one_key(items),
    );
}
