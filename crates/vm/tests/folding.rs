//! Folded and unfolded constant expressions give the same values when the VM runs them (ADR-0045:
//! M2.6 checked folding with an evaluator of its own, and M2.9 runs the same comparison through
//! the VM's operators).
//!
//! Each case is an expression of literals, generated as `crates/compiler/tests/folding.rs`
//! generates them. The test compiles it twice: as written, where the operations on constants fold,
//! and with each literal in a local that isn't `<const>`, where nothing folds and every operation
//! runs in the interpreter. Both programs must give the same value, or raise the same error. A
//! float is compared by its bits, so `0.0` and `-0.0` differ, except that every NaN equals every
//! other, because a NaN's sign depends on the processor.

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Error, Value, Vm};

/// The literals that cases use, the compiler's test's own.
const LITERALS: [&str; 24] = [
    "0",
    "1",
    "2",
    "3",
    "7",
    "63",
    "64",
    "128",
    "32768",
    "9007199254740993",
    "9223372036854775807",
    "0x8000000000000000",
    "0.0",
    "0.5",
    "1.0",
    "2.5",
    "1e308",
    "1e-310",
    "1e309",
    "''",
    "'ab'",
    "'0123456789012345678901234'",
    "true",
    "nil",
];

const BINARY: [&str; 14] = [
    "+", "-", "*", "/", "//", "%", "**", "&", "|", "^", "<<", ">>", "and", "or",
];

const UNARY: [&str; 4] = ["-", "+", "~", "not"];

/// A generated expression.
#[derive(Clone, Debug)]
enum Expr {
    Literal(usize),
    Unary(usize, Box<Expr>),
    Binary(usize, Box<Expr>, Box<Expr>),
}

fn below(source: &mut Source, bound: usize) -> usize {
    let bound = u64::try_from(bound).expect("small");
    usize::try_from(source.below(bound)).expect("below its bound")
}

/// Generates an expression at most `depth` operators deep. A choice of 0 gives a literal, and
/// literal 0 is `0`, so a shrunk case is small.
fn generate(source: &mut Source, depth: u32) -> Expr {
    if depth == 0 || below(source, 3) == 0 {
        return Expr::Literal(below(source, LITERALS.len()));
    }
    if below(source, 2) == 0 {
        Expr::Unary(
            below(source, UNARY.len()),
            Box::new(generate(source, depth - 1)),
        )
    } else {
        Expr::Binary(
            below(source, BINARY.len()),
            Box::new(generate(source, depth - 1)),
            Box::new(generate(source, depth - 1)),
        )
    }
}

/// Writes `expr` fully parenthesized, with each literal as `literal(at)` writes the literal at
/// `at`.
fn write(expr: &Expr, out: &mut String, literal: &mut dyn FnMut(usize) -> String) {
    match expr {
        Expr::Literal(at) => out.push_str(&literal(*at)),
        Expr::Unary(op, operand) => {
            out.push('(');
            out.push_str(UNARY[*op]);
            out.push(' ');
            write(operand, out, literal);
            out.push(')');
        }
        Expr::Binary(op, left, right) => {
            out.push('(');
            write(left, out, literal);
            out.push(' ');
            out.push_str(BINARY[*op]);
            out.push(' ');
            write(right, out, literal);
            out.push(')');
        }
    }
}

/// Returns the source that returns `expr` as written.
fn folded(expr: &Expr) -> String {
    let mut out = String::from("return ");
    write(expr, &mut out, &mut |at| String::from(LITERALS[at]));
    out
}

/// Returns the source that returns `expr` with each literal in a local of its own.
fn unfolded(expr: &Expr) -> String {
    let mut values = Vec::new();
    let mut body = String::new();
    write(expr, &mut body, &mut |at| {
        values.push(LITERALS[at]);
        format!("v{}", values.len() - 1)
    });
    let names: Vec<String> = (0..values.len()).map(|at| format!("v{at}")).collect();
    format!(
        "local {} = {} return {body}",
        names.join(", "),
        values.join(", ")
    )
}

/// Describes `value` exactly: a float by its bits, but every NaN alike.
fn describe(vm: &Vm, value: Value) -> String {
    match value {
        Value::Float(float) if float.is_nan() => "nan".to_owned(),
        Value::Float(float) => format!("float {:#x}", float.to_bits()),
        Value::String(handle) => format!(
            "string {:?}",
            vm.heap().string_bytes(handle).expect("a string")
        ),
        other => format!("{other:?}"),
    }
}

/// Compiles and runs `source`, and returns its one result described, or the kind of the error it
/// raised, without the position the interpreter adds (ADR-0051).
fn run(source: &str) -> Result<String, Error> {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    let prototype = compile(bytes, &lexed, &tree).expect("the source compiles");
    let mut vm = Vm::with_seed(0).expect("a state");
    let chunk = vm.load(prototype).expect("the chunk loads");
    let results = vm.call(chunk, &[]).map_err(|error| error.kind().clone());
    vm.heap_mut().release(chunk).expect("a release");
    results.map(|values| {
        let described = values
            .iter()
            .map(|&value| describe(&vm, value))
            .collect::<Vec<_>>()
            .join(", ");
        for value in values {
            vm.heap_mut().release(value).expect("a release");
        }
        described
    })
}

/// Checks one case, and returns what went wrong.
fn agrees(expr: &Expr) -> Result<(), String> {
    let (folded, unfolded) = (folded(expr), unfolded(expr));
    let (from_folded, from_unfolded) = (run(&folded), run(&unfolded));
    if from_folded == from_unfolded {
        Ok(())
    } else {
        Err(format!(
            "{folded} gave {from_folded:?}, and {unfolded} {from_unfolded:?}"
        ))
    }
}

#[test]
fn folded_and_unfolded_constant_expressions_run_to_the_same_values() {
    Config::default()
        .with_cases(5_000)
        .assert(|source| generate(source, 4), agrees);
}

#[test]
fn the_compiler_spec_s_cases_give_the_same_values_folded_and_run() {
    for (left, op, right) in [
        ("0x8000000000000000", "//", "-1"),
        ("2", "**", "63"),
        ("-1", ">>", "1"),
        ("2", "**", "10"),
        ("2", "**", "-1"),
        ("0", "**", "-1"),
        ("9223372036854775807", "+", "1"),
        ("0x8000000000000000", "%", "-1"),
        ("1", "//", "0"),
        ("1", "<<", "-1"),
        ("1", "/", "0"),
        ("1.0", "%", "0.0"),
        ("3.0", "|", "1"),
        ("'10'", "+", "1"),
        ("1e309", "-", "1e309"),
    ] {
        let folded = format!("return {left} {op} {right}");
        let unfolded = format!("local a, b = {left}, {right} return a {op} b");
        assert_eq!(run(&folded), run(&unfolded), "{folded}");
    }
    assert_eq!(
        run("return 0 ** -1"),
        Ok("float 0x7ff0000000000000".to_owned())
    );
    assert_eq!(run("return 2 ** 10"), Ok("Integer(1024)".to_owned()));
    assert_eq!(run("return 1 // 0"), Err(Error::DivideByZero));
}
