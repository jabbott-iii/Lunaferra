//! Constant folding: what each operator gives for constant operands at compile time, and the
//! evaluator that decides whether a `<const>` local's value is a constant.
//!
//! The operators mean what the language spec's "Meanings" section says (ADR-0023: Python's
//! operators), so a folded result is the value the VM computes. An operation folds only when it
//! can't raise an error at run time and its result is one the constant table keeps exactly:
//!
//! - Division by zero, with `/`, `//`, or `%`, raises an error, so it never folds. Nor does a
//!   bitwise operation on a float, a negative shift count, or an operator on a string and a number.
//! - A float `**` folds like any other float operation, an infinite result included, because no
//!   pair of numbers makes `**` raise an error (ADR-0047), as PUC-Rio folds `0^-1` to `inf`.
//! - A float result that is a NaN or a zero doesn't fold, as in PUC-Rio Lua 5.5.1's
//!   `constfolding`: a NaN's sign depends on the processor, and a zero's sign would be lost by a
//!   `LOADF`. Keeping PUC-Rio's rule also keeps the same `<const>` locals compile-time constants
//!   as in PUC-Rio, so they take the same registers and upvalues.
//! - `+` joins two strings only when the result is 40 bytes or fewer (ADR-0045), the length of a
//!   short string that the VM interns, so folding costs at most 40 bytes for each `+`.
//!
//! A module of its own because the resolver, which decides which `<const>` locals are
//! constants, and the code generator, which folds as it emits, must agree on every result.

use lunaferra_bytecode::Constant;
use lunaferra_syntax::compact::{BinaryOp, ExprId, ExprKind, FStringPart, List, UnaryOp};
use lunaferra_syntax::{CompactTree, Number};

/// The longest string that `+` on two string constants folds to: the longest short string, which
/// the VM interns.
pub(crate) const MAX_FOLDED_JOIN: usize = 40;

/// Returns the constant that a number literal stands for.
pub(crate) const fn number(value: Number) -> Constant {
    match value {
        Number::Integer(value) => Constant::Integer(value),
        Number::Float(value) => Constant::Float(value),
    }
}

/// Returns whether `value` is true when a condition tests it: every value but `nil`, `false`, a
/// zero, and the empty string (ADR-0025: Python's truth).
pub(crate) fn truth(value: &Constant) -> bool {
    match value {
        Constant::Nil => false,
        Constant::Boolean(value) => *value,
        Constant::Integer(value) => *value != 0,
        Constant::Float(value) => *value != 0.0,
        Constant::String(bytes) => !bytes.is_empty(),
    }
}

/// Returns what `operator` gives for the constant `operand`, or `None` if it doesn't fold.
/// `#` never folds, as in PUC-Rio.
pub(crate) fn unary(operator: UnaryOp, operand: &Constant) -> Option<Constant> {
    let value = match (operator, operand) {
        (UnaryOp::Not, value) => return Some(Constant::Boolean(!truth(value))),
        (UnaryOp::Negate, Constant::Integer(value)) => Constant::Integer(value.wrapping_neg()),
        (UnaryOp::Negate, Constant::Float(value)) => Constant::Float(-value),
        (UnaryOp::Plus, Constant::Integer(value)) => Constant::Integer(*value),
        (UnaryOp::Plus, Constant::Float(value)) => Constant::Float(*value),
        (UnaryOp::BitNot, Constant::Integer(value)) => Constant::Integer(!value),
        _ => return None,
    };
    kept(value)
}

/// Returns what `operator` gives for the constants `left` and `right`, or `None` if it doesn't
/// fold. `and` and `or` aren't operations on values here: the code generator and [`evaluate`]
/// handle them, because each evaluates its right operand only sometimes.
pub(crate) fn binary(operator: BinaryOp, left: &Constant, right: &Constant) -> Option<Constant> {
    use Constant::{Float, Integer, String};
    let value = match (operator, left, right) {
        (BinaryOp::Add, String(left), String(right)) => {
            if left.len().saturating_add(right.len()) > MAX_FOLDED_JOIN {
                return None;
            }
            return Some(String([&**left, &**right].concat().into_boxed_slice()));
        }
        (BinaryOp::Add, Integer(a), Integer(b)) => Integer(a.wrapping_add(*b)),
        (BinaryOp::Subtract, Integer(a), Integer(b)) => Integer(a.wrapping_sub(*b)),
        (BinaryOp::Multiply, Integer(a), Integer(b)) => Integer(a.wrapping_mul(*b)),
        (BinaryOp::FloorDivide, Integer(a), Integer(b)) => Integer(floor_divide(*a, *b)?),
        (BinaryOp::Modulo, Integer(a), Integer(b)) => Integer(modulo(*a, *b)?),
        (BinaryOp::Power, Integer(a), Integer(b)) if *b >= 0 => Integer(power(*a, *b)),
        (BinaryOp::BitAnd, Integer(a), Integer(b)) => Integer(a & b),
        (BinaryOp::BitOr, Integer(a), Integer(b)) => Integer(a | b),
        (BinaryOp::BitXor, Integer(a), Integer(b)) => Integer(a ^ b),
        (BinaryOp::ShiftLeft, Integer(a), Integer(b)) => Integer(shift_left(*a, *b)?),
        (BinaryOp::ShiftRight, Integer(a), Integer(b)) => Integer(shift_right(*a, *b)?),
        (_, left, right) => Float(float_operation(operator, float(left)?, float(right)?)?),
    };
    kept(value)
}

/// Returns `value`, or `None` for a float that a fold doesn't keep: a NaN or a zero.
fn kept(value: Constant) -> Option<Constant> {
    match value {
        Constant::Float(float) if float.is_nan() || float == 0.0 => None,
        value => Some(value),
    }
}

/// Returns a number as a float, as an arithmetic operation on a float and an integer converts
/// the integer to the nearest float, or `None` for anything else.
const fn float(value: &Constant) -> Option<f64> {
    match value {
        Constant::Integer(value) => Some(*value as f64),
        Constant::Float(value) => Some(*value),
        _ => None,
    }
}

/// Returns what `operator` gives for two floats, or `None` if it raises an error or folds to a
/// value that another rule keeps out.
fn float_operation(operator: BinaryOp, a: f64, b: f64) -> Option<f64> {
    match operator {
        BinaryOp::Add => Some(a + b),
        BinaryOp::Subtract => Some(a - b),
        BinaryOp::Multiply => Some(a * b),
        BinaryOp::Divide => (b != 0.0).then(|| a / b),
        BinaryOp::FloorDivide => (b != 0.0).then(|| (a / b).floor()),
        BinaryOp::Modulo => (b != 0.0).then(|| float_modulo(a, b)),
        BinaryOp::Power => Some(lunaferra_math::pow(a, b)),
        BinaryOp::Or
        | BinaryOp::And
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::BitAnd
        | BinaryOp::ShiftLeft
        | BinaryOp::ShiftRight => None,
    }
}

/// Returns `a // b` for integers, rounded toward minus infinity, or `None` if `b` is 0. The one
/// result that overflows, the smallest integer divided by -1, wraps around to itself.
const fn floor_divide(a: i64, b: i64) -> Option<i64> {
    match b {
        0 => None,
        -1 => Some(a.wrapping_neg()),
        _ => {
            let quotient = a / b;
            if (a ^ b) < 0 && a % b != 0 {
                Some(quotient - 1)
            } else {
                Some(quotient)
            }
        }
    }
}

/// Returns `a % b` for integers, with the sign of `b`, or `None` if `b` is 0.
const fn modulo(a: i64, b: i64) -> Option<i64> {
    match b {
        0 => None,
        -1 => Some(0),
        _ => {
            let remainder = a % b;
            if remainder != 0 && (remainder ^ b) < 0 {
                Some(remainder + b)
            } else {
                Some(remainder)
            }
        }
    }
}

/// Returns `a % b` for floats, with the sign of `b`, as Lua's `luai_nummod` computes it. `b` isn't
/// zero.
fn float_modulo(a: f64, b: f64) -> f64 {
    let remainder = a % b;
    let adjust = if remainder > 0.0 {
        b < 0.0
    } else {
        remainder < 0.0 && b > 0.0
    };
    if adjust { remainder + b } else { remainder }
}

/// Returns `a ** b` for integers with `b` not negative, wrapping around on overflow as `*` does.
const fn power(mut base: i64, mut exponent: i64) -> i64 {
    let mut result: i64 = 1;
    while exponent > 0 {
        if exponent & 1 == 1 {
            result = result.wrapping_mul(base);
        }
        base = base.wrapping_mul(base);
        exponent >>= 1;
    }
    result
}

/// Returns `a << b`, which gives 0 for a count of 64 or more, or `None` for a negative count.
fn shift_left(a: i64, b: i64) -> Option<i64> {
    match u32::try_from(b) {
        Err(_) if b < 0 => None,
        Ok(count) if count < 64 => Some(a << count),
        _ => Some(0),
    }
}

/// Returns `a >> b`, which keeps the sign, so it gives 0 or -1 for a count of 64 or more, or
/// `None` for a negative count.
fn shift_right(a: i64, b: i64) -> Option<i64> {
    match u32::try_from(b) {
        Err(_) if b < 0 => None,
        Ok(count) if count < 64 => Some(a >> count),
        _ => Some(if a < 0 { -1 } else { 0 }),
    }
}

/// Returns the string an f-string stands for when it holds only text, or `None` if it has a
/// field.
pub(crate) fn text_only(tree: &CompactTree, parts: List<FStringPart>) -> Option<Constant> {
    let mut text = Vec::new();
    for part in &tree[parts] {
        match part {
            FStringPart::Text(bytes) => text.extend_from_slice(&tree[*bytes]),
            FStringPart::Field(_) => return None,
        }
    }
    Some(Constant::String(text.into_boxed_slice()))
}

/// A step of [`evaluate`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// Evaluates an expression.
    Visit(ExprId),
    /// Applies a unary operator to the value on top.
    Unary(UnaryOp),
    /// Applies a binary operator to the two values on top.
    Binary(BinaryOp),
    /// Decides whether `and` or `or` goes on to its right operand, from its left on top.
    Logical { operator: BinaryOp, right: ExprId },
}

/// Returns the constant that `expr` folds to, or `None` if it isn't one, looking up each name's
/// value with `name`, which gives the value of a `<const>` local that is a constant.
///
/// It gives a constant exactly where PUC-Rio's `luaK_exp2const` finds one after the parser has
/// folded the expression, with Lunaferra's operators and truth: a literal; a name of a constant;
/// either in parentheses; a unary or binary operation that folds; `c and x` where `c` is a
/// constant that is true and `x` a constant, and `c or x` where `c` is one that is false; and an
/// f-string with no field. A comparison, a conditional expression, and anything else are never
/// constants. It keeps a stack of its own, so a chain of 100,000 operations takes no more of the
/// call stack than one.
pub(crate) fn evaluate<'t>(
    tree: &'t CompactTree,
    expr: ExprId,
    mut name: impl FnMut(&'t [u8]) -> Option<Constant>,
) -> Option<Constant> {
    let mut steps = vec![Step::Visit(expr)];
    let mut values: Vec<Option<Constant>> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Visit(expr) => match tree[expr].kind {
                ExprKind::Nil => values.push(Some(Constant::Nil)),
                ExprKind::True => values.push(Some(Constant::Boolean(true))),
                ExprKind::False => values.push(Some(Constant::Boolean(false))),
                ExprKind::Number(value) => values.push(Some(number(value))),
                ExprKind::String(bytes) => {
                    values.push(Some(Constant::String(Box::from(&tree[bytes]))));
                }
                ExprKind::Name(text) => values.push(name(&tree[text])),
                ExprKind::Paren(inner) => steps.push(Step::Visit(inner)),
                ExprKind::Unary { operator, operand } => {
                    steps.push(Step::Unary(operator));
                    steps.push(Step::Visit(operand));
                }
                ExprKind::Binary {
                    left,
                    operator: operator @ (BinaryOp::And | BinaryOp::Or),
                    right,
                    ..
                } => {
                    steps.push(Step::Logical { operator, right });
                    steps.push(Step::Visit(left));
                }
                ExprKind::Binary {
                    left,
                    operator,
                    right,
                    ..
                } => {
                    steps.push(Step::Binary(operator));
                    steps.push(Step::Visit(right));
                    steps.push(Step::Visit(left));
                }
                ExprKind::FString(parts) => values.push(text_only(tree, parts)),
                ExprKind::Vararg
                | ExprKind::Field { .. }
                | ExprKind::Index { .. }
                | ExprKind::Call(_)
                | ExprKind::Compare { .. }
                | ExprKind::Conditional { .. }
                | ExprKind::Function(_)
                | ExprKind::Table(_)
                | ExprKind::List(_)
                | ExprKind::Tuple(_) => values.push(None),
            },
            Step::Unary(operator) => {
                let operand = values.pop().flatten();
                values.push(operand.and_then(|operand| unary(operator, &operand)));
            }
            Step::Binary(operator) => {
                let right = values.pop().flatten();
                let left = values.pop().flatten();
                values.push(match (left, right) {
                    (Some(left), Some(right)) => binary(operator, &left, &right),
                    _ => None,
                });
            }
            Step::Logical { operator, right } => match values.pop().flatten() {
                // `and` goes on when its left is true, and `or` when its left is false.
                Some(left) if truth(&left) == (operator == BinaryOp::And) => {
                    steps.push(Step::Visit(right));
                }
                _ => values.push(None),
            },
        }
    }
    values.pop().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(value: i64) -> Constant {
        Constant::Integer(value)
    }

    fn flt(value: f64) -> Constant {
        Constant::Float(value)
    }

    fn string(bytes: &[u8]) -> Constant {
        Constant::String(Box::from(bytes))
    }

    #[test]
    fn integer_operations_wrap_around() {
        assert_eq!(
            binary(BinaryOp::Add, &int(i64::MAX), &int(1)),
            Some(int(i64::MIN))
        );
        assert_eq!(
            binary(BinaryOp::Subtract, &int(i64::MIN), &int(1)),
            Some(int(i64::MAX))
        );
        assert_eq!(
            binary(BinaryOp::Multiply, &int(i64::MAX), &int(2)),
            Some(int(-2))
        );
        assert_eq!(
            binary(BinaryOp::Power, &int(2), &int(63)),
            Some(int(i64::MIN))
        );
        assert_eq!(binary(BinaryOp::Power, &int(2), &int(64)), Some(int(0)));
        assert_eq!(binary(BinaryOp::Power, &int(3), &int(0)), Some(int(1)));
        assert_eq!(binary(BinaryOp::Power, &int(-3), &int(3)), Some(int(-27)));
        assert_eq!(unary(UnaryOp::Negate, &int(i64::MIN)), Some(int(i64::MIN)));
    }

    #[test]
    fn floor_division_and_modulo_round_toward_minus_infinity() {
        assert_eq!(
            binary(BinaryOp::FloorDivide, &int(7), &int(2)),
            Some(int(3))
        );
        assert_eq!(
            binary(BinaryOp::FloorDivide, &int(-7), &int(2)),
            Some(int(-4))
        );
        assert_eq!(
            binary(BinaryOp::FloorDivide, &int(7), &int(-2)),
            Some(int(-4))
        );
        assert_eq!(
            binary(BinaryOp::FloorDivide, &int(-8), &int(2)),
            Some(int(-4))
        );
        assert_eq!(
            binary(BinaryOp::FloorDivide, &int(i64::MIN), &int(-1)),
            Some(int(i64::MIN))
        );
        assert_eq!(binary(BinaryOp::Modulo, &int(7), &int(-2)), Some(int(-1)));
        assert_eq!(binary(BinaryOp::Modulo, &int(-7), &int(2)), Some(int(1)));
        assert_eq!(binary(BinaryOp::Modulo, &int(-8), &int(2)), Some(int(0)));
        assert_eq!(
            binary(BinaryOp::Modulo, &int(i64::MIN), &int(-1)),
            Some(int(0))
        );
        assert_eq!(
            binary(BinaryOp::FloorDivide, &flt(7.0), &flt(-2.0)),
            Some(flt(-4.0))
        );
        assert_eq!(
            binary(BinaryOp::Modulo, &flt(5.5), &flt(-2.0)),
            Some(flt(-0.5))
        );
        assert_eq!(
            binary(BinaryOp::Modulo, &flt(-5.5), &flt(2.0)),
            Some(flt(0.5))
        );
        assert_eq!(
            binary(BinaryOp::Modulo, &flt(5.0), &flt(f64::NEG_INFINITY)),
            Some(flt(f64::NEG_INFINITY))
        );
        assert_eq!(
            binary(BinaryOp::Modulo, &flt(-5.0), &flt(f64::NEG_INFINITY)),
            Some(flt(-5.0))
        );
    }

    #[test]
    fn division_by_zero_never_folds() {
        for operator in [BinaryOp::Divide, BinaryOp::FloorDivide, BinaryOp::Modulo] {
            for zero in [int(0), flt(0.0), flt(-0.0)] {
                assert_eq!(
                    binary(operator, &int(1), &zero),
                    None,
                    "{operator:?} {zero:?}"
                );
                assert_eq!(
                    binary(operator, &flt(1.5), &zero),
                    None,
                    "{operator:?} {zero:?}"
                );
            }
        }
    }

    #[test]
    fn division_gives_a_float() {
        assert_eq!(binary(BinaryOp::Divide, &int(1), &int(2)), Some(flt(0.5)));
        assert_eq!(binary(BinaryOp::Divide, &int(4), &int(2)), Some(flt(2.0)));
    }

    #[test]
    fn bitwise_operations_take_only_integers() {
        assert_eq!(binary(BinaryOp::BitAnd, &int(6), &int(3)), Some(int(2)));
        assert_eq!(binary(BinaryOp::BitOr, &int(6), &int(3)), Some(int(7)));
        assert_eq!(binary(BinaryOp::BitXor, &int(6), &int(3)), Some(int(5)));
        assert_eq!(unary(UnaryOp::BitNot, &int(0)), Some(int(-1)));
        assert_eq!(binary(BinaryOp::BitAnd, &flt(3.0), &int(1)), None);
        assert_eq!(binary(BinaryOp::BitOr, &int(3), &flt(1.0)), None);
        assert_eq!(unary(UnaryOp::BitNot, &flt(1.0)), None);
    }

    #[test]
    fn shifts_keep_the_sign_and_refuse_negative_counts() {
        assert_eq!(
            binary(BinaryOp::ShiftLeft, &int(1), &int(63)),
            Some(int(i64::MIN))
        );
        assert_eq!(binary(BinaryOp::ShiftLeft, &int(1), &int(64)), Some(int(0)));
        assert_eq!(
            binary(BinaryOp::ShiftLeft, &int(1), &int(i64::MAX)),
            Some(int(0))
        );
        assert_eq!(binary(BinaryOp::ShiftLeft, &int(1), &int(-1)), None);
        assert_eq!(
            binary(BinaryOp::ShiftRight, &int(-8), &int(1)),
            Some(int(-4))
        );
        assert_eq!(
            binary(BinaryOp::ShiftRight, &int(-1), &int(1)),
            Some(int(-1))
        );
        assert_eq!(
            binary(BinaryOp::ShiftRight, &int(-8), &int(64)),
            Some(int(-1))
        );
        assert_eq!(
            binary(BinaryOp::ShiftRight, &int(8), &int(64)),
            Some(int(0))
        );
        assert_eq!(binary(BinaryOp::ShiftRight, &int(8), &int(-1)), None);
        assert_eq!(binary(BinaryOp::ShiftRight, &int(8), &int(i64::MIN)), None);
    }

    #[test]
    fn float_results_that_are_nan_or_zero_do_not_fold() {
        assert_eq!(binary(BinaryOp::Subtract, &flt(1.5), &flt(1.5)), None);
        assert_eq!(
            binary(BinaryOp::Subtract, &flt(f64::INFINITY), &flt(f64::INFINITY)),
            None
        );
        assert_eq!(unary(UnaryOp::Negate, &flt(0.0)), None);
        assert_eq!(unary(UnaryOp::Plus, &flt(0.0)), None);
        assert_eq!(unary(UnaryOp::Plus, &flt(2.5)), Some(flt(2.5)));
        assert_eq!(unary(UnaryOp::Plus, &int(0)), Some(int(0)));
        assert_eq!(
            binary(BinaryOp::Multiply, &flt(1e308), &int(10)),
            Some(flt(f64::INFINITY))
        );
    }

    #[test]
    fn float_powers_fold_infinite_results_too() {
        assert_eq!(binary(BinaryOp::Power, &int(2), &int(-1)), Some(flt(0.5)));
        assert_eq!(binary(BinaryOp::Power, &flt(2.0), &int(2)), Some(flt(4.0)));
        assert_eq!(
            binary(BinaryOp::Power, &int(0), &int(-1)),
            Some(flt(f64::INFINITY))
        );
        assert_eq!(
            binary(BinaryOp::Power, &flt(10.0), &int(400)),
            Some(flt(f64::INFINITY))
        );
        assert_eq!(
            binary(BinaryOp::Power, &flt(-10.0), &int(401)),
            Some(flt(f64::NEG_INFINITY))
        );
        // A NaN still doesn't fold, whatever operator makes it.
        assert_eq!(binary(BinaryOp::Power, &int(-2), &flt(0.5)), None);
    }

    #[test]
    fn strings_join_up_to_40_bytes() {
        assert_eq!(
            binary(BinaryOp::Add, &string(b"ab"), &string(b"cd")),
            Some(string(b"abcd"))
        );
        let twenty = [b'x'; 20];
        assert_eq!(
            binary(BinaryOp::Add, &string(&twenty), &string(&twenty)),
            Some(string(&[b'x'; 40]))
        );
        assert_eq!(
            binary(BinaryOp::Add, &string(&twenty), &string(&[b'x'; 21])),
            None
        );
        assert_eq!(binary(BinaryOp::Add, &string(b"1"), &int(1)), None);
        assert_eq!(
            binary(BinaryOp::Subtract, &string(b"1"), &string(b"1")),
            None
        );
        assert_eq!(binary(BinaryOp::Add, &Constant::Nil, &int(1)), None);
        assert_eq!(binary(BinaryOp::And, &int(1), &int(1)), None);
    }

    #[test]
    fn truth_is_python_truth() {
        let falsy = [
            Constant::Nil,
            Constant::Boolean(false),
            int(0),
            flt(0.0),
            flt(-0.0),
            string(b""),
        ];
        for value in falsy {
            assert!(!truth(&value), "{value:?}");
            assert_eq!(unary(UnaryOp::Not, &value), Some(Constant::Boolean(true)));
        }
        let truthy = [
            Constant::Boolean(true),
            int(-1),
            flt(f64::NAN),
            string(b"0"),
        ];
        for value in truthy {
            assert!(truth(&value), "{value:?}");
            assert_eq!(unary(UnaryOp::Not, &value), Some(Constant::Boolean(false)));
        }
        assert_eq!(unary(UnaryOp::Length, &string(b"abc")), None);
        assert_eq!(unary(UnaryOp::Negate, &string(b"1")), None);
    }
}
