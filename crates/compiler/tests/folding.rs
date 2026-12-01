//! Folded and unfolded constant expressions give the same values (task M2.6, and invariant 4 of
//! the compiler spec: folding a constant gives the value the VM would compute, or isn't done).
//!
//! No VM runs bytecode before task M2.8, so the test runs the code in an evaluator of its own,
//! written from the language spec's "Meanings" apart from the compiler's folder (ADR-0045: folding
//! is checked with an evaluator in the test). Each case is an expression of literals. The test
//! compiles it twice: as written, where the operations on constants fold, and with each literal in
//! a local that isn't `<const>`, where nothing folds and every operation runs. Both programs must
//! give the same value, or raise the same error. The written form must also fold exactly where the
//! folding rules of the compiler spec say it does: to one constant load when every operation
//! folds, and to code that runs otherwise. Task M2.9 runs the same comparison through the VM's own
//! operators.

use lunaferra_bytecode::{Constant, Instruction, Prototype};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, Source};

/// A value of the evaluator.
#[derive(Clone, Debug)]
enum Value {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(Vec<u8>),
}

impl PartialEq for Value {
    /// Compares floats by their bits, so `0.0` and `-0.0` differ and the evaluator's results must
    /// match exactly, except that every NaN equals every other, because a NaN's sign depends on the
    /// processor.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nil, Self::Nil) => true,
            (Self::Boolean(a), Self::Boolean(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => {
                a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan()
            }
            (Self::String(a), Self::String(b)) => a == b,
            _ => false,
        }
    }
}

/// An error that an operation raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// `/`, `//`, or `%` by zero.
    DivideByZero,
    /// A bitwise operator on a float or anything else but an integer.
    NotAnInteger,
    /// A shift by a negative count.
    NegativeShift,
    /// An arithmetic operator on a value it doesn't take, such as a string and a number.
    WrongType,
}

/// Returns whether `value` is true when a condition tests it: Python's truth.
fn truth(value: &Value) -> bool {
    match value {
        Value::Nil => false,
        Value::Boolean(value) => *value,
        Value::Integer(value) => *value != 0,
        Value::Float(value) => *value != 0.0,
        Value::String(bytes) => !bytes.is_empty(),
    }
}

/// Returns a number as a float, an integer converted to the nearest float.
fn float(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(value) => Some(*value as f64),
        Value::Float(value) => Some(*value),
        _ => None,
    }
}

/// Returns `a op b` by the language spec's "Meanings".
fn arithmetic(op: &str, a: &Value, b: &Value) -> Result<Value, Fault> {
    use Value::{Float, Integer};
    match (op, a, b) {
        ("+", Value::String(a), Value::String(b)) => Ok(Value::String([&a[..], &b[..]].concat())),
        ("+", Integer(a), Integer(b)) => Ok(Integer(a.wrapping_add(*b))),
        ("-", Integer(a), Integer(b)) => Ok(Integer(a.wrapping_sub(*b))),
        ("*", Integer(a), Integer(b)) => Ok(Integer(a.wrapping_mul(*b))),
        ("//", Integer(_), Integer(0)) | ("%", Integer(_), Integer(0)) => Err(Fault::DivideByZero),
        ("//", Integer(a), Integer(b)) => {
            let (quotient, remainder) = (a.wrapping_div(*b), a.wrapping_rem(*b));
            Ok(Integer(if remainder != 0 && (remainder < 0) != (*b < 0) {
                quotient - 1
            } else {
                quotient
            }))
        }
        ("%", Integer(a), Integer(b)) => {
            let remainder = a.wrapping_rem(*b);
            Ok(Integer(if remainder != 0 && (remainder < 0) != (*b < 0) {
                remainder + b
            } else {
                remainder
            }))
        }
        ("**", Integer(a), Integer(b)) if *b >= 0 => {
            // Repeated squaring, wrapping around as `*` does.
            let (mut base, mut exponent, mut result) = (*a, *b, 1_i64);
            while exponent > 0 {
                if exponent % 2 == 1 {
                    result = result.wrapping_mul(base);
                }
                base = base.wrapping_mul(base);
                exponent /= 2;
            }
            Ok(Integer(result))
        }
        ("&" | "|" | "^" | "<<" | ">>", Integer(a), Integer(b)) => Ok(Integer(match op {
            "&" => a & b,
            "|" => a | b,
            "^" => a ^ b,
            "<<" if *b < 0 => return Err(Fault::NegativeShift),
            "<<" if *b >= 64 => 0,
            "<<" => a << b,
            _ if *b < 0 => return Err(Fault::NegativeShift),
            _ if *b >= 64 => {
                if *a < 0 {
                    -1
                } else {
                    0
                }
            }
            _ => a >> b,
        })),
        ("&" | "|" | "^" | "<<" | ">>", _, _) => Err(Fault::NotAnInteger),
        _ => {
            let (Some(a), Some(b)) = (float(a), float(b)) else {
                return Err(Fault::WrongType);
            };
            if matches!(op, "/" | "//" | "%") && b == 0.0 {
                return Err(Fault::DivideByZero);
            }
            Ok(Float(match op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "//" => (a / b).floor(),
                "%" => {
                    let remainder = a % b;
                    if remainder != 0.0 && (remainder < 0.0) != (b < 0.0) {
                        remainder + b
                    } else {
                        remainder
                    }
                }
                "**" => lunaferra_math::pow(a, b),
                other => panic!("no operator {other}"),
            }))
        }
    }
}

/// Returns `op a` by the language spec's "Meanings".
fn unary(op: &str, a: &Value) -> Result<Value, Fault> {
    match (op, a) {
        ("not", value) => Ok(Value::Boolean(!truth(value))),
        ("-", Value::Integer(a)) => Ok(Value::Integer(a.wrapping_neg())),
        ("-", Value::Float(a)) => Ok(Value::Float(-a)),
        ("+", Value::Integer(_) | Value::Float(_)) => Ok(a.clone()),
        ("~", Value::Integer(a)) => Ok(Value::Integer(!a)),
        ("~", _) => Err(Fault::NotAnInteger),
        _ => Err(Fault::WrongType),
    }
}

// Expressions.

/// A literal: its source, and a function that gives its value.
type Literal = (&'static str, fn() -> Value);

/// The literals that cases use.
const LITERALS: [Literal; 24] = [
    ("0", || Value::Integer(0)),
    ("1", || Value::Integer(1)),
    ("2", || Value::Integer(2)),
    ("3", || Value::Integer(3)),
    ("7", || Value::Integer(7)),
    ("63", || Value::Integer(63)),
    ("64", || Value::Integer(64)),
    ("128", || Value::Integer(128)),
    ("32768", || Value::Integer(32_768)),
    ("9007199254740993", || Value::Integer(9_007_199_254_740_993)),
    ("9223372036854775807", || Value::Integer(i64::MAX)),
    ("0x8000000000000000", || Value::Integer(i64::MIN)),
    ("0.0", || Value::Float(0.0)),
    ("0.5", || Value::Float(0.5)),
    ("1.0", || Value::Float(1.0)),
    ("2.5", || Value::Float(2.5)),
    ("1e308", || Value::Float(1e308)),
    ("1e-310", || Value::Float(1e-310)),
    ("1e309", || Value::Float(f64::INFINITY)),
    ("''", || Value::String(Vec::new())),
    ("'ab'", || Value::String(b"ab".to_vec())),
    ("'0123456789012345678901234'", || {
        Value::String(b"0123456789012345678901234".to_vec())
    }),
    ("true", || Value::Boolean(true)),
    ("nil", || Value::Nil),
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
/// `at`, the `n`th of the expression in the order of the source.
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
    write(expr, &mut out, &mut |at| String::from(LITERALS[at].0));
    out
}

/// Returns the source that returns `expr` with each literal in a local of its own.
fn unfolded(expr: &Expr) -> String {
    let mut values = Vec::new();
    let mut body = String::new();
    write(expr, &mut body, &mut |at| {
        values.push(LITERALS[at].0);
        format!("v{}", values.len() - 1)
    });
    let names: Vec<String> = (0..values.len()).map(|at| format!("v{at}")).collect();
    format!(
        "local {} = {} return {body}",
        names.join(", "),
        values.join(", ")
    )
}

/// Returns the constant that `expr` folds to by the compiler spec's rules, or `None` where it
/// doesn't fold.
fn model(expr: &Expr) -> Option<Value> {
    // A float a fold keeps: not a NaN, whose sign depends on the processor, nor a zero.
    let kept = |value: Value| match value {
        Value::Float(float) if float.is_nan() || float == 0.0 => None,
        value => Some(value),
    };
    match expr {
        Expr::Literal(at) => Some(LITERALS[*at].1()),
        Expr::Unary(op, operand) => kept(unary(UNARY[*op], &model(operand)?).ok()?),
        Expr::Binary(op, left, right) => {
            let left = model(left);
            match BINARY[*op] {
                // `and` goes on to its right operand when its left is a constant that is true,
                // and `or` when it is one that is false; otherwise neither folds.
                "and" => left.filter(truth).and_then(|_| model(right)),
                "or" => left
                    .filter(|value| !truth(value))
                    .and_then(|_| model(right)),
                op => {
                    let value = arithmetic(op, &left?, &model(right)?).ok()?;
                    let infinite_power =
                        op == "**" && matches!(value, Value::Float(float) if float.is_infinite());
                    let long_string = matches!(&value, Value::String(bytes) if bytes.len() > 40);
                    if infinite_power || long_string {
                        return None;
                    }
                    kept(value)
                }
            }
        }
    }
}

// Running code.

/// Compiles `source`.
fn compiled(source: &str) -> Prototype {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(bytes, &lexed, &parse(bytes, &lexed))
        .expect("the source has no syntax error");
    compile(bytes, &lexed, &tree).expect("the source compiles")
}

fn constant(prototype: &Prototype, index: usize) -> Value {
    match &prototype.constants[index] {
        Constant::Nil => Value::Nil,
        Constant::Boolean(value) => Value::Boolean(*value),
        Constant::Integer(value) => Value::Integer(*value),
        Constant::Float(value) => Value::Float(*value),
        Constant::String(bytes) => Value::String(bytes.to_vec()),
    }
}

/// Runs the main function of `prototype`, which returns one value from the instructions the cases
/// compile to, and returns that value or the error an operation raised.
fn run(prototype: &Prototype) -> Result<Value, Fault> {
    use Instruction as I;
    let code: Vec<Instruction> = prototype
        .code
        .iter()
        .map(|&word| Instruction::decode(word).expect("each word decodes"))
        .collect();
    let mut r = vec![Value::Nil; usize::from(prototype.max_registers)];
    let mut pc = 0;
    loop {
        let instruction = code[pc];
        pc += 1;
        let (op, dst, lhs, rhs) = match instruction {
            I::LoadI { dst, value } => {
                r[usize::from(dst)] = Value::Integer(i64::from(value));
                continue;
            }
            I::LoadF { dst, value } => {
                r[usize::from(dst)] = Value::Float(f64::from(value));
                continue;
            }
            I::LoadK { dst, constant: k } => {
                r[usize::from(dst)] = constant(prototype, usize::from(k));
                continue;
            }
            I::LoadNil { first, count } => {
                for at in first..first + count {
                    r[usize::from(at)] = Value::Nil;
                }
                continue;
            }
            I::LoadTrue { dst } => {
                r[usize::from(dst)] = Value::Boolean(true);
                continue;
            }
            I::LoadFalse { dst } => {
                r[usize::from(dst)] = Value::Boolean(false);
                continue;
            }
            I::LFalseSkip { dst } => {
                r[usize::from(dst)] = Value::Boolean(false);
                pc += 1;
                continue;
            }
            I::Move { dst, src } => {
                r[usize::from(dst)] = r[usize::from(src)].clone();
                continue;
            }
            I::Test { src, jump_if } => {
                if truth(&r[usize::from(src)]) != jump_if {
                    pc += 1;
                }
                continue;
            }
            I::TestSet { dst, src, jump_if } => {
                if truth(&r[usize::from(src)]) == jump_if {
                    r[usize::from(dst)] = r[usize::from(src)].clone();
                } else {
                    pc += 1;
                }
                continue;
            }
            I::Jmp { offset } => {
                let target = i64::try_from(pc).expect("small") + i64::from(offset.get());
                pc = usize::try_from(target).expect("a jump lands in the code");
                continue;
            }
            I::Return1 { src } => return Ok(r[usize::from(src)].clone()),
            I::Unm { dst, src } => ("-", dst, r[usize::from(src)].clone(), None),
            I::Plus { dst, src } => ("+", dst, r[usize::from(src)].clone(), None),
            I::BNot { dst, src } => ("~", dst, r[usize::from(src)].clone(), None),
            I::Not { dst, src } => ("not", dst, r[usize::from(src)].clone(), None),
            I::Add { dst, lhs, rhs } => binary("+", dst, &r, lhs, rhs),
            I::Sub { dst, lhs, rhs } => binary("-", dst, &r, lhs, rhs),
            I::Mul { dst, lhs, rhs } => binary("*", dst, &r, lhs, rhs),
            I::Mod { dst, lhs, rhs } => binary("%", dst, &r, lhs, rhs),
            I::Pow { dst, lhs, rhs } => binary("**", dst, &r, lhs, rhs),
            I::Div { dst, lhs, rhs } => binary("/", dst, &r, lhs, rhs),
            I::IDiv { dst, lhs, rhs } => binary("//", dst, &r, lhs, rhs),
            I::BAnd { dst, lhs, rhs } => binary("&", dst, &r, lhs, rhs),
            I::BOr { dst, lhs, rhs } => binary("|", dst, &r, lhs, rhs),
            I::BXor { dst, lhs, rhs } => binary("^", dst, &r, lhs, rhs),
            I::Shl { dst, lhs, rhs } => binary("<<", dst, &r, lhs, rhs),
            I::Shr { dst, lhs, rhs } => binary(">>", dst, &r, lhs, rhs),
            I::AddK {
                dst,
                lhs,
                constant: k,
            } => with_constant("+", dst, &r, lhs, prototype, k),
            I::SubK {
                dst,
                lhs,
                constant: k,
            } => with_constant("-", dst, &r, lhs, prototype, k),
            I::MulK {
                dst,
                lhs,
                constant: k,
            } => with_constant("*", dst, &r, lhs, prototype, k),
            I::ModK {
                dst,
                lhs,
                constant: k,
            } => with_constant("%", dst, &r, lhs, prototype, k),
            I::PowK {
                dst,
                lhs,
                constant: k,
            } => with_constant("**", dst, &r, lhs, prototype, k),
            I::DivK {
                dst,
                lhs,
                constant: k,
            } => with_constant("/", dst, &r, lhs, prototype, k),
            I::IDivK {
                dst,
                lhs,
                constant: k,
            } => with_constant("//", dst, &r, lhs, prototype, k),
            I::BAndK {
                dst,
                lhs,
                constant: k,
            } => with_constant("&", dst, &r, lhs, prototype, k),
            I::BOrK {
                dst,
                lhs,
                constant: k,
            } => with_constant("|", dst, &r, lhs, prototype, k),
            I::BXorK {
                dst,
                lhs,
                constant: k,
            } => with_constant("^", dst, &r, lhs, prototype, k),
            I::ShlK {
                dst,
                lhs,
                constant: k,
            } => with_constant("<<", dst, &r, lhs, prototype, k),
            I::ShrK {
                dst,
                lhs,
                constant: k,
            } => with_constant(">>", dst, &r, lhs, prototype, k),
            I::AddI { dst, lhs, value } => (
                "+",
                dst,
                r[usize::from(lhs)].clone(),
                Some(Value::Integer(i64::from(value))),
            ),
            other => panic!("the evaluator doesn't run {other:?}"),
        };
        r[usize::from(dst)] = match rhs {
            Some(rhs) => arithmetic(op, &lhs, &rhs)?,
            None => unary(op, &lhs)?,
        };
    }
}

/// Returns the operands of a binary operator on two registers.
fn binary(
    op: &'static str,
    dst: u8,
    r: &[Value],
    lhs: u8,
    rhs: u8,
) -> (&'static str, u8, Value, Option<Value>) {
    (
        op,
        dst,
        r[usize::from(lhs)].clone(),
        Some(r[usize::from(rhs)].clone()),
    )
}

/// Returns the operands of a binary operator on a register and a constant.
fn with_constant(
    op: &'static str,
    dst: u8,
    r: &[Value],
    lhs: u8,
    prototype: &Prototype,
    k: u8,
) -> (&'static str, u8, Value, Option<Value>) {
    (
        op,
        dst,
        r[usize::from(lhs)].clone(),
        Some(constant(prototype, usize::from(k))),
    )
}

/// Returns whether `prototype` only loads a constant and returns it: a fully folded expression.
fn is_one_load(prototype: &Prototype) -> bool {
    let code: Vec<Instruction> = prototype
        .code
        .iter()
        .map(|&word| Instruction::decode(word).expect("each word decodes"))
        .collect();
    matches!(
        code[..],
        [
            Instruction::LoadI { dst: 0, .. }
                | Instruction::LoadF { dst: 0, .. }
                | Instruction::LoadK { dst: 0, .. }
                | Instruction::LoadNil { first: 0, count: 1 }
                | Instruction::LoadTrue { dst: 0 }
                | Instruction::LoadFalse { dst: 0 },
            Instruction::Return1 { src: 0 },
            Instruction::Return0
        ]
    )
}

/// Checks one case, and returns what went wrong.
fn agrees(expr: &Expr) -> Result<(), String> {
    let folded_source = folded(expr);
    let unfolded_source = unfolded(expr);
    let folded = compiled(&folded_source);
    let unfolded = compiled(&unfolded_source);
    let (from_folded, from_unfolded) = (run(&folded), run(&unfolded));
    if from_folded != from_unfolded {
        return Err(format!(
            "{folded_source} gave {from_folded:?}, and {unfolded_source} {from_unfolded:?}"
        ));
    }
    match model(expr) {
        Some(value) if !is_one_load(&folded) || from_folded != Ok(value.clone()) => Err(format!(
            "{folded_source} should fold to {value:?}, but compiles to {:?}",
            folded.code
        )),
        None if is_one_load(&folded) => Err(format!("{folded_source} shouldn't fold")),
        _ => Ok(()),
    }
}

#[test]
fn folded_and_unfolded_constant_expressions_give_the_same_values() {
    Config::default()
        .with_cases(5_000)
        .assert(|source| generate(source, 4), agrees);
}

#[test]
fn the_compiler_spec_s_cases_fold_or_raise_as_they_run() {
    let cases = [
        ("0x8000000000000000 // -1", Some(Value::Integer(i64::MIN))),
        ("1 // 0", None),
        ("2 ** 63", Some(Value::Integer(i64::MIN))),
        ("-1 >> 1", Some(Value::Integer(-1))),
        ("1 << -1", None),
        ("1 / 0", None),
        ("1.0 % 0.0", None),
        ("3.0 | 1", None),
        ("'10' + 1", None),
        ("2 ** 10", Some(Value::Integer(1024))),
        ("2 ** -1", Some(Value::Float(0.5))),
        ("0 ** -1", None),
        ("1e309 - 1e309", None),
        ("9223372036854775807 + 1", Some(Value::Integer(i64::MIN))),
        ("0x8000000000000000 % -1", Some(Value::Integer(0))),
    ];
    for (text, expected) in cases {
        let source = format!("return {text}");
        let prototype = compiled(&source);
        assert_eq!(is_one_load(&prototype), expected.is_some(), "{text}");
        if let Some(value) = expected {
            assert_eq!(run(&prototype), Ok(value), "{text}");
        }
    }
    // The cases that don't fold raise their errors when they run.
    let faults = [
        ("1 // 0", Fault::DivideByZero),
        ("1 << -1", Fault::NegativeShift),
        ("1 / 0", Fault::DivideByZero),
        ("1.0 % 0.0", Fault::DivideByZero),
        ("3.0 | 1", Fault::NotAnInteger),
        ("'10' + 1", Fault::WrongType),
    ];
    for (text, fault) in faults {
        assert_eq!(
            run(&compiled(&format!("return {text}"))),
            Err(fault),
            "{text}"
        );
    }
    assert_eq!(
        run(&compiled("return 0 ** -1")),
        Ok(Value::Float(f64::INFINITY))
    );
}
