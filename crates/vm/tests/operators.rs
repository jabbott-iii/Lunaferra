//! Tests of the operators and the tests of truth through the crate's public API: each compiles a
//! Lunaferra source, runs it in a `Vm`, and checks the values it returns or the exact error it
//! raises, with the messages ADR-0047 records. Operands come from locals, so that the compiler
//! folds nothing and each operator runs in the interpreter; the folding comparison in
//! `tests/folding.rs` covers the operators on constants.

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Value, Vm};

/// Compiles `source`, runs it in a new state with seed 0, and returns its results described, as
/// [`describe`] writes them, or the error it raised.
fn run(source: &str) -> Result<Vec<String>, Error> {
    let mut vm = Vm::with_seed(0).expect("a state");
    run_in(&mut vm, source)
}

/// Compiles `source`, runs it in `vm`, and returns its results described, or the kind of the error
/// it raised, without the position the interpreter adds, which `tests/errors.rs` checks
/// (ADR-0051).
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<String>, Error> {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source parses");
    let prototype = compile(bytes, &lexed, &tree).expect("the source compiles");
    let chunk = vm.load(prototype).expect("the chunk loads");
    let results = vm.call(chunk, &[]).map_err(|error| error.kind().clone());
    vm.heap_mut().release(chunk).expect("a release");
    results.map(|values| {
        let described = values.iter().map(|&value| describe(vm, value)).collect();
        for value in values {
            vm.heap_mut().release(value).expect("a release");
        }
        described
    })
}

/// Describes `value`: a string in quotes, a number with its kind, and the type of anything else.
fn describe(vm: &Vm, value: Value) -> String {
    match value {
        Value::Integer(value) => format!("{value}"),
        Value::Float(value) => format!("{value:?}"),
        Value::String(handle) => format!(
            "{:?}",
            String::from_utf8_lossy(vm.heap().string_bytes(handle).expect("a string"))
        ),
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        other => other.type_name().to_owned(),
    }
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
fn the_recorded_errors_of_the_task_are_raised() {
    for source in [r#"return "10" + 1"#, r#"local a = "10" return a + 1"#] {
        raises(
            source,
            Error::StringArithmetic {
                event: "add",
                left: "string",
                right: "number",
            },
        );
    }
    raises("return 1 / 0", Error::DivideByZero);
    raises("return 1 << -1", Error::NegativeShift);
    raises("return 3.0 | 1", Error::BitwiseOnFloat);
    returns("return 2 ** 10", &["1024"]);
    returns("local a = 2 return a ** 10, a ** a", &["1024", "4"]);
}

#[test]
fn arithmetic_on_a_value_that_isnt_a_number_names_its_type() {
    raises("local a return a + 1", Error::Arithmetic("nil"));
    raises(
        "local a = 1 local b = true return a * b",
        Error::Arithmetic("boolean"),
    );
    raises("local a = {} return -a", Error::Arithmetic("table"));
    raises(
        "local function f() end return f // 2",
        Error::Arithmetic("function"),
    );
}

#[test]
fn a_string_with_anything_but_a_string_names_the_event_and_both_types() {
    let cases = [
        (r#"local a = "a" return 1 - a"#, "sub", "number", "string"),
        (r#"local a = "a" return a * a"#, "mul", "string", "string"),
        (r#"local a = "a" return a % nil"#, "mod", "string", "nil"),
        (r#"local a = "a" return 2 ** a"#, "pow", "number", "string"),
        (r#"local a = "a" return a / 2"#, "div", "string", "number"),
        (r#"local a = "a" return {} // a"#, "idiv", "table", "string"),
        (r#"local a = "a" return -a"#, "unm", "string", "string"),
    ];
    for (source, event, left, right) in cases {
        raises(source, Error::StringArithmetic { event, left, right });
    }
}

#[test]
fn division_by_zero_raises_an_error_for_integers_and_floats() {
    for source in [
        "local a = 1 return a / 0",
        "local a = 1.5 return a / 0",
        "local a, b = 1, 0.0 return a / b",
        "local a = 1 return a // 0",
        "local a = 1.0 return a // -0.0",
    ] {
        raises(source, Error::DivideByZero);
    }
    for source in ["local a = 1 return a % 0", "local a = 1.0 return a % 0.0"] {
        raises(source, Error::ModuloByZero);
    }
}

#[test]
fn powers_keep_the_results_of_ieee_754() {
    returns(
        "local z, t, e = 0, 10.0, -1 return z ** e, t ** 400, (-z) ** e, 2 ** e",
        &["inf", "inf", "inf", "0.5"],
    );
    returns("local a = -0.0 return a ** -1", &["-inf"]);
}

#[test]
fn bitwise_operators_reject_floats_and_values_that_arent_numbers() {
    raises("local a = 3.0 return a | 1", Error::BitwiseOnFloat);
    raises("local a = 2.0 return ~a", Error::BitwiseOnFloat);
    raises("local a = 3.5 return a & 1", Error::NoIntegerRepresentation);
    raises(
        "local a = 1e309 return a ^ 1",
        Error::NoIntegerRepresentation,
    );
    raises("local a = {} return a | 1", Error::Bitwise("table"));
    raises(r#"local a = "a" return a << 1"#, Error::Bitwise("string"));
    raises("local a return ~a", Error::Bitwise("nil"));
}

#[test]
fn a_negative_shift_count_raises_an_error() {
    raises("local a, n = 1, -1 return a << n", Error::NegativeShift);
    raises("local a, n = 1, -64 return a >> n", Error::NegativeShift);
    returns(
        "local a, n = -8, 64 return a >> n, a << n, a >> 1",
        &["-1", "0", "-4"],
    );
}

#[test]
fn unary_plus_takes_only_numbers() {
    returns("local a, b = 3, -2.5 return +a, +b", &["3", "-2.5"]);
    raises(r#"local a = "a" return +a"#, Error::Arithmetic("string"));
    raises("local a return +a", Error::Arithmetic("nil"));
}

#[test]
fn an_ordering_of_values_that_arent_two_numbers_or_two_strings_names_their_types() {
    let compare = |left, right| Error::Compare { left, right };
    raises(
        r#"local a, b = 1, "x" return a < b"#,
        compare("number", "string"),
    );
    raises(
        r#"local a, b = 1, "x" return a > b"#,
        compare("string", "number"),
    );
    raises(
        "local a, b = {}, {} return a <= b",
        compare("table", "table"),
    );
    // A small integer in the instruction stays on its side, as PUC-Rio's messages show it.
    raises("local a return a < 1", compare("nil", "number"));
    raises("local a return a <= 1", compare("nil", "number"));
    raises("local a return a > 1", compare("number", "nil"));
    raises("local a return a >= 1", compare("number", "nil"));
    raises("local a = true return 1 < a", compare("number", "boolean"));
}

#[test]
fn orderings_compare_numbers_by_value_and_strings_by_bytes() {
    returns(
        "local a, b, c = 1, 1.5, 2 return a < b, b <= a, c > b, c >= 2.0, a < 1, a <= 1, a > 1, a >= 2",
        &[
            "true", "false", "true", "true", "false", "true", "false", "false",
        ],
    );
    let long = "x".repeat(50);
    returns(
        &format!(
            r#"local a, b = "{long}a", "{long}b" return a < b, b < a, a <= a + "", a > "{long}""#
        ),
        &["true", "false", "true", "true"],
    );
}

#[test]
fn equality_compares_numbers_by_value_and_strings_by_bytes() {
    let long = "y".repeat(50);
    returns(
        &format!(
            r#"local a, b = "{long}", "{long}" + "" return a == b, a == "{long}", a != b, a is b"#
        ),
        &["true", "true", "false", "true"],
    );
    returns(
        "local a, b, t = 1, 1.0, {} return a == b, a == 1.0, b == 1, t == t, t == {}, a is b",
        &["true", "true", "true", "true", "false", "true"],
    );
    returns(
        r#"local a, b = nil, false return a == b, a == nil, b == false, 1 == "1", a != 2"#,
        &["false", "true", "true", "false", "true"],
    );
}

#[test]
fn the_length_of_a_value_that_isnt_a_string_or_a_table_is_an_error() {
    returns(
        r#"local s, t = "héllo", {1, 2, 3} return #s, #t, #"""#,
        &["6", "3", "0"],
    );
    raises("local a return #a", Error::Length("nil"));
    raises("local a = 1 return #a", Error::Length("number"));
}

#[test]
fn in_tests_a_table_s_keys_and_a_string_s_text() {
    returns(
        r#"local t, k = {10, k = 1}, "k" return k in t, 0 in t, 1 in t, nil in t, 0.0 in t"#,
        &["true", "true", "false", "false", "true"],
    );
    let long = "z".repeat(60);
    returns(
        &format!(r#"local s = "{long}abc" return "abc" in s, "abd" in s, "" in s, s in "x""#),
        &["true", "false", "true", "false"],
    );
    raises(
        "local a, b = 1, 2 return a in b",
        Error::Membership("number"),
    );
    raises(
        "local a, b = 1, nil return a in b",
        Error::Membership("nil"),
    );
    raises(
        r#"local a, b = 1, "abc" return a in b"#,
        Error::MembershipInString("number"),
    );
}

#[test]
fn truth_follows_python_s_rule_in_tests_and_not() {
    returns(
        r#"local z, e, t, s = 0, "", {}, "0"
           return not z, not e, not t, not s, z or 5, e and 1, t or "empty", s and "full""#,
        &[
            "true",
            "true",
            "true",
            "false",
            "5",
            "\"\"",
            "\"empty\"",
            "\"full\"",
        ],
    );
    returns(
        "local n = -0.0 if n then return 1 elseif 0.5 then return 2 end",
        &["2"],
    );
}

#[test]
fn joins_make_new_strings_that_the_heap_frees() {
    let source = r#"local s = "" for i = 0, 100 do s = s + "ab" end return #s, s == s + """#;
    let mut vm = Vm::with_seed(0).expect("a state");
    assert_eq!(
        run_in(&mut vm, source),
        Ok(vec!["200".to_owned(), "true".to_owned()])
    );
    let bytes = vm.heap().bytes();
    assert_eq!(
        run_in(&mut vm, source),
        Ok(vec!["200".to_owned(), "true".to_owned()])
    );
    assert_eq!(vm.heap().bytes(), bytes);
}

#[test]
fn f_strings_write_the_text_of_nil_booleans_numbers_and_strings() {
    returns(
        r#"local n, x, s = 3, 0.1, "a\0b" return f"{n}|{x}|{nil}|{true}|{s!r}|{x!r}|{n=}""#,
        &["\"3|0.1|nil|true|\\\"a\\\\0b\\\"|0.1|n=3\""],
    );
    returns(
        r#"local t = {} return f"{false!r}", f"{nil!r}", f"{#t}""#,
        &["\"false\"", "\"nil\"", "\"0\""],
    );
}
