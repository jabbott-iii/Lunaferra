//! Tests of the code generator through `compile`: the exact instructions, constants, upvalues,
//! registers, and debug information it gives each construct, and its errors.
//!
//! Each listing writes an instruction as its name and its operands in order, as the bytecode
//! spec's tables give them: `LoadI 0 1` is `R[0] := 1`, and `Jmp 2` jumps two instructions past
//! the next. For the code Lunaferra shares with Lua 5.5, the registers and the order of the
//! instructions are the ones PUC-Rio Lua 5.5.1's `luac -l` printed for the same source on
//! 2026-12-01, apart from the differences the bytecode spec lists: a value stored is always in a
//! register, a constant operand is always on the right, and only an integer is an immediate
//! operand. Every prototype a test compiles also passes the structural checks of [`check`].

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Instant;

use lunaferra_bytecode::{
    ByteRange, Constant, Detail, Instruction, Prototype, UpvalueDesc, read_chunk, verify,
    write_chunk,
};
use lunaferra_compiler::{Error, ErrorKind, Limit, TopLevel, compile, compile_with};
use lunaferra_syntax::{CompactTree, Event, Limits, Origin, SourceId, lex, parse};

// Helpers.

/// Compiles `source`, which must have no syntax error.
fn compiled(source: &str) -> Result<Prototype, Error> {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    compile(bytes, &lexed, &tree)
}

/// Compiles `source`, checks the prototype and its children, with the verifier too, and that a
/// precompiled chunk carries it unchanged, and returns it.
fn prototype(source: &str) -> Prototype {
    let prototype = compiled(source).expect("the source compiles");
    check(&prototype);
    check_spans(&prototype, source.len());
    assert_eq!(verify(&prototype), Ok(()));
    assert_eq!(
        read_chunk(&write_chunk(&prototype, Detail::Full), u64::MAX).as_ref(),
        Ok(&prototype)
    );
    // Compiling the same source twice gives the same prototype.
    assert_eq!(compiled(source).expect("the source compiles"), prototype);
    prototype
}

/// Returns the listing of `source`'s main function.
fn code(source: &str) -> Vec<String> {
    listing(&prototype(source))
}

/// Returns the listing of `prototype`'s code.
fn listing(prototype: &Prototype) -> Vec<String> {
    decoded(prototype).into_iter().map(short).collect()
}

/// Returns `prototype`'s code, decoded.
fn decoded(prototype: &Prototype) -> Vec<Instruction> {
    prototype
        .code
        .iter()
        .map(|&word| Instruction::decode(word).expect("each word decodes"))
        .collect()
}

/// Writes `instruction` as its name and operands: `Add { dst: 3, lhs: 1, rhs: 2 }` is `Add 3 1 2`.
fn short(instruction: Instruction) -> String {
    let debug = format!("{instruction:?}");
    debug
        .split([' ', ',', '{', '}'])
        .filter(|part| !part.is_empty() && !part.ends_with(':'))
        .map(|part| {
            part.trim_start_matches("I24(")
                .trim_start_matches("U24(")
                .trim_end_matches(')')
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns the error `source` gives, as `load` will write it after the chunk name `input`.
fn message(source: &str) -> String {
    let error = compiled(source).expect_err("the source has a compile error");
    format!("input:{}: {error}", error.line)
}

fn string(text: &str) -> Constant {
    Constant::String(Box::from(text.as_bytes()))
}

/// Returns the registers that `instruction` reads or writes.
fn registers(instruction: Instruction) -> Vec<u8> {
    use Instruction as I;
    match instruction {
        I::Move { dst, src }
        | I::Unm { dst, src }
        | I::Plus { dst, src }
        | I::BNot { dst, src }
        | I::Not { dst, src }
        | I::Len { dst, src }
        | I::Repr { dst, src }
        | I::TestSet { dst, src, .. } => vec![dst, src],
        I::LoadI { dst, .. }
        | I::LoadF { dst, .. }
        | I::LoadK { dst, .. }
        | I::LoadKx { dst }
        | I::LoadFalse { dst }
        | I::LFalseSkip { dst }
        | I::LoadTrue { dst }
        | I::GetUpval { dst, .. }
        | I::LoadSelf { dst }
        | I::GetTabUp { dst, .. }
        | I::NewTable { dst, .. }
        | I::NewList { dst, .. }
        | I::Closure { dst, .. }
        | I::VarargPack { dst } => vec![dst],
        I::Vararg { dst, results } => (dst..dst + results.saturating_sub(1)).collect(),
        I::VarargTab {
            dst,
            table,
            results,
        } => (dst..dst + results.saturating_sub(1))
            .chain([table])
            .collect(),
        I::LoadNil { first, count } | I::Unassign { first, count } => {
            (first..first + count).collect()
        }
        I::CheckAssigned { src, .. }
        | I::CheckGlobal { src, .. }
        | I::SetUpval { src, .. }
        | I::SetTabUp { src, .. }
        | I::Return1 { src }
        | I::Test { src, .. }
        | I::Tbc { src } => vec![src],
        I::GetTable { dst, table, key } => vec![dst, table, key],
        I::GetI { dst, table, .. } | I::GetField { dst, table, .. } => vec![dst, table],
        I::SetTable { table, key, src } => vec![table, key, src],
        I::SetI { table, src, .. } | I::SetField { table, src, .. } => vec![table, src],
        I::Method { dst, object, .. } => vec![dst, dst + 1, object],
        I::SetList { table, count } => (table..=table + count).collect(),
        I::Append { list, count } => (list..=list + count).collect(),
        I::Tuple { list } => vec![list],
        I::Add { dst, lhs, rhs }
        | I::Sub { dst, lhs, rhs }
        | I::Mul { dst, lhs, rhs }
        | I::Mod { dst, lhs, rhs }
        | I::Pow { dst, lhs, rhs }
        | I::Div { dst, lhs, rhs }
        | I::IDiv { dst, lhs, rhs }
        | I::BAnd { dst, lhs, rhs }
        | I::BOr { dst, lhs, rhs }
        | I::BXor { dst, lhs, rhs }
        | I::Shl { dst, lhs, rhs }
        | I::Shr { dst, lhs, rhs } => vec![dst, lhs, rhs],
        I::AddK { dst, lhs, .. }
        | I::SubK { dst, lhs, .. }
        | I::MulK { dst, lhs, .. }
        | I::ModK { dst, lhs, .. }
        | I::PowK { dst, lhs, .. }
        | I::DivK { dst, lhs, .. }
        | I::IDivK { dst, lhs, .. }
        | I::BAndK { dst, lhs, .. }
        | I::BOrK { dst, lhs, .. }
        | I::BXorK { dst, lhs, .. }
        | I::ShlK { dst, lhs, .. }
        | I::ShrK { dst, lhs, .. }
        | I::AddI { dst, lhs, .. } => vec![dst, lhs],
        I::Format { dst, value, spec } => vec![dst, value, spec],
        I::Join { first, count } => (first..first + count).collect(),
        I::Eq { lhs, rhs, .. }
        | I::Lt { lhs, rhs, .. }
        | I::Le { lhs, rhs, .. }
        | I::In { lhs, rhs, .. }
        | I::Is { lhs, rhs, .. } => vec![lhs, rhs],
        I::EqK { lhs, .. }
        | I::EqI { lhs, .. }
        | I::LtI { lhs, .. }
        | I::LeI { lhs, .. }
        | I::GtI { lhs, .. }
        | I::GeI { lhs, .. } => vec![lhs],
        I::Call { func, args, .. } | I::TailCall { func, args } => {
            (func..func + args.max(1)).collect()
        }
        I::Return { first, values } => (first..first + values.saturating_sub(1)).collect(),
        // A numeric loop's state and its variable are in the three registers from `base`, and a
        // generic loop's state and its control value in the four, with its other variables after
        // them. `TFORCALL` calls the iterator in the three registers from the control value's.
        I::ForPrep { base, .. } | I::ForLoop { base, .. } => (base..=base + 2).collect(),
        I::TForPrep { base, .. } | I::TForLoop { base, .. } => (base..=base + 3).collect(),
        I::TForCall { base, results } => (base..base + 3 + results.max(3)).collect(),
        I::Close { first } => vec![first],
        I::Jmp { .. } | I::Return0 | I::Extra { .. } => Vec::new(),
    }
}

/// Returns where the jump at `pc` goes when it jumps `offset` instructions from the next.
fn target(pc: usize, offset: i64) -> usize {
    let target = i64::try_from(pc).expect("small") + 1 + offset;
    usize::try_from(target).expect("a jump lands in the code")
}

/// Checks the facts about a prototype and its children that the verifier checks too, each on its
/// own, so that a test fails on code the VM couldn't run: each register within the frame, each
/// constant, upvalue, and child there, each `EXTRA` word after the instruction that takes it, each
/// jump within the code and never onto an `EXTRA` word, each loop's instructions jumping to each
/// other, the code ending with a return, and one line for each word.
fn check(prototype: &Prototype) {
    let code = decoded(prototype);
    assert_eq!(prototype.debug.lines.len(), code.len());
    assert!(matches!(
        code.last(),
        Some(Instruction::Return0 | Instruction::Return { .. } | Instruction::Return1 { .. })
    ));
    for (pc, &instruction) in code.iter().enumerate() {
        for register in registers(instruction) {
            assert!(register < prototype.max_registers, "{pc}: {instruction:?}");
        }
        let extra = matches!(
            instruction,
            Instruction::LoadKx { .. } | Instruction::SetList { .. }
        );
        assert_eq!(
            matches!(code.get(pc + 1), Some(Instruction::Extra { .. })),
            extra,
            "{pc}: {instruction:?}"
        );
        match instruction {
            Instruction::LoadK { constant, .. } => {
                assert!(usize::from(constant) < prototype.constants.len());
            }
            Instruction::GetUpval { upvalue, .. }
            | Instruction::SetUpval { upvalue, .. }
            | Instruction::GetTabUp { upvalue, .. }
            | Instruction::SetTabUp { upvalue, .. } => {
                assert!(usize::from(upvalue) < prototype.upvalues.len());
            }
            Instruction::Closure { child, .. } => {
                assert!(usize::from(child) < prototype.children.len());
            }
            Instruction::Jmp { offset } => {
                let target = target(pc, i64::from(offset.get()));
                assert!(target < code.len(), "{pc}");
                assert!(!matches!(code[target], Instruction::Extra { .. }), "{pc}");
            }
            // A `FORPREP` skips past its `FORLOOP`, which jumps back to the instruction after the
            // `FORPREP`; a `TFORPREP` jumps to its `TFORCALL`, whose `TFORLOOP` jumps back the same
            // way.
            Instruction::ForPrep { base, skip } => {
                let end = target(pc, i64::from(skip));
                assert_eq!(
                    code.get(end),
                    Some(&Instruction::ForLoop {
                        base,
                        back: skip + 1
                    }),
                    "{pc}"
                );
            }
            Instruction::TForPrep { base, skip } => {
                let call = target(pc, i64::from(skip));
                assert!(
                    matches!(code.get(call), Some(&Instruction::TForCall { base: b, .. }) if b == base),
                    "{pc}"
                );
                assert_eq!(
                    code.get(call + 1),
                    Some(&Instruction::TForLoop {
                        base,
                        back: skip + 2
                    }),
                    "{pc}"
                );
            }
            Instruction::ForLoop { back, .. } | Instruction::TForLoop { back, .. } => {
                let start = target(pc, -i64::from(back));
                assert!(
                    matches!(
                        code.get(start - 1),
                        Some(Instruction::ForPrep { .. } | Instruction::TForPrep { .. })
                    ),
                    "{pc}"
                );
            }
            _ => {}
        }
    }
    assert_eq!(
        prototype.debug.upvalue_names.len(),
        prototype.upvalues.len()
    );
    for child in &prototype.children {
        check(child);
    }
}

/// Checks that `prototype` and its children have a span for each word of code, inside a source of
/// `length` bytes.
fn check_spans(prototype: &Prototype, length: usize) {
    assert_eq!(prototype.debug.spans.len(), prototype.code.len());
    for span in &prototype.debug.spans {
        let end = usize::try_from(span.end).expect("a span's end fits in a usize");
        assert!(span.start <= span.end && end <= length, "{span:?}");
    }
    for child in &prototype.children {
        check_spans(child, length);
    }
}

// Loads.

#[test]
fn constants_load_with_the_smallest_instruction_that_holds_them() {
    assert_eq!(
        code("local a, b, c, d, e = nil, true, false, 1, -32768"),
        [
            "LoadNil 0 1",
            "LoadTrue 1",
            "LoadFalse 2",
            "LoadI 3 1",
            "LoadI 4 -32768",
            "Return0"
        ]
    );
    let p = prototype("local a, b, c = 32767, 32768, -32769");
    assert_eq!(
        listing(&p),
        ["LoadI 0 32767", "LoadK 1 0", "LoadK 2 1", "Return0"]
    );
    assert_eq!(
        p.constants,
        [Constant::Integer(32768), Constant::Integer(-32769)]
    );
    let p = prototype("local a, b, c, d = 1.5, 2.0, -3.0, 1e300");
    assert_eq!(
        listing(&p),
        [
            "LoadK 0 0",
            "LoadF 1 2",
            "LoadF 2 -3",
            "LoadK 3 1",
            "Return0"
        ]
    );
    assert_eq!(p.constants, [Constant::Float(1.5), Constant::Float(1e300)]);
    let p = prototype("local a = 'abc'");
    assert_eq!(listing(&p), ["LoadK 0 0", "Return0"]);
    assert_eq!(p.constants, [string("abc")]);
}

#[test]
fn locals_with_no_value_share_one_loadnil() {
    assert_eq!(
        code("local a local b local c = 1"),
        ["LoadNil 0 2", "LoadI 2 1", "Return0"]
    );
    assert_eq!(
        code("local a, b = 1 local c, d"),
        ["LoadI 0 1", "LoadNil 1 3", "Return0"]
    );
    // A `nil` into the register before the last one loaded joins it too.
    assert_eq!(
        code("local a, b = ... a, b = nil, nil"),
        ["Vararg 0 3", "LoadNil 1 2", "Move 0 2", "Return0"]
    );
    // A jump target between two loads of `nil` keeps them apart.
    assert_eq!(
        code("local a = ... local b = a and nil local c"),
        [
            "Vararg 0 2",
            "TestSet 1 0 false",
            "Jmp 1",
            "LoadNil 1 1",
            "LoadNil 2 1",
            "Return0"
        ]
    );
}

#[test]
fn a_constant_past_the_first_65_536_loads_with_loadkx() {
    let mut source = String::from("local a = 0.5\n");
    for at in 1..=65_536 {
        source.push_str(&format!("a = {at}.5\n"));
    }
    let p = prototype(&source);
    let code = listing(&p);
    assert_eq!(code[65_535..65_536], ["LoadK 0 65535"]);
    assert_eq!(code[65_536..65_538], ["LoadKx 0", "Extra 65536"]);
    assert_eq!(p.constants[65_536], Constant::Float(65_536.5));
}

// Operators.

#[test]
fn arithmetic_takes_a_constant_on_the_right_and_a_small_integer_with_addi() {
    let p = prototype(
        "local a, b = f(), 1 local c = a + b local d = a - 1 local e = a * 2.5 local g = 1 + a",
    );
    assert_eq!(
        listing(&p),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 2",
            "LoadI 1 1",
            "Add 2 0 1",
            "SubK 3 0 1",
            "MulK 4 0 2",
            "LoadI 5 1",
            "Add 5 5 0",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [string("f"), Constant::Integer(1), Constant::Float(2.5)]
    );
    assert_eq!(
        code("local a = ... return a + 127, a + 128, a + -128, a + -129"),
        [
            "Vararg 0 2",
            "AddI 1 0 127",
            "AddK 2 0 0",
            "AddI 3 0 -128",
            "AddK 4 0 1",
            "Return 1 5",
            "Return0"
        ]
    );
}

#[test]
fn each_binary_operator_has_a_constant_form_and_a_register_form() {
    assert_eq!(
        code(
            "local a = ... return a % 2, a ** 2, a / 2, a // 2, a & 1, a | 1, a ^ 1, a << 1, a >> 1"
        ),
        [
            "Vararg 0 2",
            "ModK 1 0 0",
            "PowK 2 0 0",
            "DivK 3 0 0",
            "IDivK 4 0 0",
            "BAndK 5 0 1",
            "BOrK 6 0 1",
            "BXorK 7 0 1",
            "ShlK 8 0 1",
            "ShrK 9 0 1",
            "Return 1 10",
            "Return0"
        ]
    );
    assert_eq!(
        code(
            "local a, b = ... return a % b, a ** b, a / b, a // b, a & b, a | b, a ^ b, a << b, \
             a >> b, a - b, a * b"
        ),
        [
            "Vararg 0 3",
            "Mod 2 0 1",
            "Pow 3 0 1",
            "Div 4 0 1",
            "IDiv 5 0 1",
            "BAnd 6 0 1",
            "BOr 7 0 1",
            "BXor 8 0 1",
            "Shl 9 0 1",
            "Shr 10 0 1",
            "Sub 11 0 1",
            "Mul 12 0 1",
            "Return 2 12",
            "Return0"
        ]
    );
}

#[test]
fn any_constant_can_be_a_right_operand_and_a_left_one_goes_to_a_register() {
    let p = prototype("local a = ... return a + '!', 'x' + a, a + nil, a + true");
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "AddK 1 0 0",
            "LoadK 2 1",
            "Add 2 2 0",
            "AddK 3 0 2",
            "AddK 4 0 3",
            "Return 1 5",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [
            string("!"),
            string("x"),
            Constant::Nil,
            Constant::Boolean(true)
        ]
    );
}

#[test]
fn unary_operators_have_an_instruction_each() {
    assert_eq!(
        code("local a = ... return -a, +a, ~a, #a, not a"),
        [
            "Vararg 0 2",
            "Unm 1 0",
            "Plus 2 0",
            "BNot 3 0",
            "Len 4 0",
            "Not 5 0",
            "Return 1 6",
            "Return0"
        ]
    );
}

// Folding.

#[test]
fn operations_on_constants_fold_with_python_s_results() {
    let p = prototype(
        "return 2 ** 10, 7 // 2, -7 // 2, 7 % -2, 1 / 2, 6 & 3, 6 | 3, 6 ^ 3, 1 << 63, -8 >> 1, \
         ~0, -(-1)",
    );
    assert_eq!(
        listing(&p),
        [
            "LoadI 0 1024",
            "LoadI 1 3",
            "LoadI 2 -4",
            "LoadI 3 -1",
            "LoadK 4 0",
            "LoadI 5 2",
            "LoadI 6 7",
            "LoadI 7 5",
            "LoadK 8 1",
            "LoadI 9 -4",
            "LoadI 10 -1",
            "LoadI 11 1",
            "Return 0 13",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [Constant::Float(0.5), Constant::Integer(i64::MIN)]
    );
}

#[test]
fn an_operation_that_would_raise_an_error_or_give_a_nan_or_a_zero_float_does_not_fold() {
    let p = prototype(
        "return 1 // 0, 1 / 0, 1 % 0, 1.0 % 0.0, 3.0 | 1, 1 << -1, '10' + 1, 1.5 - 1.5, -0.0",
    );
    assert_eq!(
        listing(&p),
        [
            "LoadI 0 1",
            "IDivK 0 0 0",
            "LoadI 1 1",
            "DivK 1 1 0",
            "LoadI 2 1",
            "ModK 2 2 0",
            "LoadF 3 1",
            "ModK 3 3 1",
            "LoadF 4 3",
            "BOrK 4 4 2",
            "LoadI 5 1",
            "ShlK 5 5 3",
            "LoadK 6 4",
            "AddI 6 6 1",
            "LoadK 7 5",
            "SubK 7 7 5",
            "LoadF 8 0",
            "Unm 8 8",
            "Return 0 10",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [
            Constant::Integer(0),
            Constant::Float(0.0),
            Constant::Integer(1),
            Constant::Integer(-1),
            string("10"),
            Constant::Float(1.5)
        ]
    );
}

#[test]
fn a_float_power_with_an_infinite_result_folds_but_one_of_a_negative_zero_runs() {
    // `**` raises no error for any pair of numbers (ADR-0047), so an infinite power folds, as
    // PUC-Rio's `constfolding` folds `0^-1`. `-0.0` never folds, so its power runs, as in PUC-Rio.
    let p = prototype("return 0 ** -1, 10.0 ** 400, (-0.0) ** -1");
    assert_eq!(
        listing(&p),
        [
            "LoadK 0 0",
            "LoadK 1 0",
            "LoadF 2 0",
            "Unm 2 2",
            "PowK 2 2 1",
            "Return 0 4",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [Constant::Float(f64::INFINITY), Constant::Integer(-1)]
    );
}

#[test]
fn strings_join_at_compile_time_up_to_40_bytes() {
    let forty = "0123456789".repeat(4);
    let p = prototype(&format!("return 'ab' + 'cd', '{forty}' + 'x', '' + ''"));
    assert_eq!(
        listing(&p),
        [
            "LoadK 0 0",
            "LoadK 1 2",
            "AddK 1 1 1",
            "LoadK 2 3",
            "Return 0 4",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [string("abcd"), string("x"), string(&forty), string("")]
    );
}

#[test]
fn not_folds_on_a_constant_with_python_s_truth() {
    assert_eq!(
        code("return not nil, not 0, not '', not 1, not 'x', not not nil"),
        [
            "LoadTrue 0",
            "LoadTrue 1",
            "LoadTrue 2",
            "LoadFalse 3",
            "LoadFalse 4",
            "LoadFalse 5",
            "Return 0 7",
            "Return0"
        ]
    );
}

#[test]
fn a_const_local_whose_value_folds_is_a_constant_with_no_register() {
    let p = prototype(
        "local x <const> = 2 ** 10\nlocal y <const> = x + 1\nlocal z <const> = 'a' + 'b'\n\
         local w <const> = -0.0\nreturn x, y, z, w",
    );
    // `w` keeps a register: a zero float doesn't fold.
    assert_eq!(
        listing(&p),
        [
            "LoadF 0 0",
            "Unm 0 0",
            "LoadI 1 1024",
            "LoadI 2 1025",
            "LoadK 3 0",
            "Move 4 0",
            "Return 1 5",
            "Return0"
        ]
    );
    assert_eq!(p.debug.locals.len(), 1);
    assert_eq!(&*p.debug.locals[0].name, "w");
    // A closure reads a constant without an upvalue.
    let p = prototype("local function f() local x <const> = 10 return function() return x end end");
    let inner = &p.children[0].children[0];
    assert!(inner.upvalues.is_empty());
    assert_eq!(listing(inner), ["LoadI 0 10", "Return1 0", "Return0"]);
}

// Comparisons.

#[test]
fn comparisons_of_two_registers_jump_when_true() {
    assert_eq!(
        code("local a, b = ... return a < b, a <= b, a > b, a >= b, a == b, a != b"),
        [
            "Vararg 0 3",
            "Lt 0 1 true",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "Le 0 1 true",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "Lt 1 0 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "Le 1 0 true",
            "Jmp 1",
            "LFalseSkip 5",
            "LoadTrue 5",
            "Eq 0 1 true",
            "Jmp 1",
            "LFalseSkip 6",
            "LoadTrue 6",
            "Eq 0 1 false",
            "Jmp 1",
            "LFalseSkip 7",
            "LoadTrue 7",
            "Return 2 7",
            "Return0"
        ]
    );
}

#[test]
fn an_ordering_takes_a_small_integer_on_either_side_as_an_immediate() {
    assert_eq!(
        code("local a = ... return a < 1, a <= 1, a > 1, a >= 1, 1 < a, 1 <= a, 1 > a, 1 >= a"),
        [
            "Vararg 0 2",
            "LtI 0 1 true",
            "Jmp 1",
            "LFalseSkip 1",
            "LoadTrue 1",
            "LeI 0 1 true",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "GtI 0 1 true",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "GeI 0 1 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "GtI 0 1 true",
            "Jmp 1",
            "LFalseSkip 5",
            "LoadTrue 5",
            "GeI 0 1 true",
            "Jmp 1",
            "LFalseSkip 6",
            "LoadTrue 6",
            "LtI 0 1 true",
            "Jmp 1",
            "LFalseSkip 7",
            "LoadTrue 7",
            "LeI 0 1 true",
            "Jmp 1",
            "LFalseSkip 8",
            "LoadTrue 8",
            "Return 1 9",
            "Return0"
        ]
    );
}

#[test]
fn equality_takes_a_constant_on_either_side() {
    let p = prototype(
        "local a = ... return a == 1, a != 1, 1 == a, a == 's', a == nil, a == 1.5, a == 200",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "EqI 0 1 true",
            "Jmp 1",
            "LFalseSkip 1",
            "LoadTrue 1",
            "EqI 0 1 false",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "EqI 0 1 true",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "EqK 0 0 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "EqK 0 1 true",
            "Jmp 1",
            "LFalseSkip 5",
            "LoadTrue 5",
            "EqK 0 2 true",
            "Jmp 1",
            "LFalseSkip 6",
            "LoadTrue 6",
            "EqK 0 3 true",
            "Jmp 1",
            "LFalseSkip 7",
            "LoadTrue 7",
            "Return 1 8",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [
            string("s"),
            Constant::Nil,
            Constant::Float(1.5),
            Constant::Integer(200)
        ]
    );
}

#[test]
fn membership_tests_two_registers_and_identity_with_a_constant_is_equality() {
    assert_eq!(
        code(
            "local a, b = ... return a in b, a not in b, a is b, a is not b, a is nil, nil is a, \
             a is not 1"
        ),
        [
            "Vararg 0 3",
            "In 0 1 true",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "In 0 1 false",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "Is 0 1 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "Is 0 1 false",
            "Jmp 1",
            "LFalseSkip 5",
            "LoadTrue 5",
            "EqK 0 0 true",
            "Jmp 1",
            "LFalseSkip 6",
            "LoadTrue 6",
            "EqK 0 0 true",
            "Jmp 1",
            "LFalseSkip 7",
            "LoadTrue 7",
            "EqI 0 1 false",
            "Jmp 1",
            "LFalseSkip 8",
            "LoadTrue 8",
            "Return 2 8",
            "Return0"
        ]
    );
}

#[test]
fn a_chain_of_comparisons_leaves_at_the_first_that_is_false() {
    assert_eq!(
        code("local a, b, c = ... return a < b < c"),
        [
            "Vararg 0 4",
            "Lt 0 1 false",
            "Jmp 2",
            "Lt 1 2 true",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "Return1 3",
            "Return0"
        ]
    );
    assert_eq!(
        code("local a, b, c, d = ... return a < b <= c == d"),
        [
            "Vararg 0 5",
            "Lt 0 1 false",
            "Jmp 4",
            "Le 1 2 false",
            "Jmp 2",
            "Eq 2 3 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "Return1 4",
            "Return0"
        ]
    );
    // A constant between two comparisons needs no register.
    assert_eq!(
        code("local a = ... return 1 < a < 3, a == 1 == a"),
        [
            "Vararg 0 2",
            "GtI 0 1 false",
            "Jmp 2",
            "LtI 0 3 true",
            "Jmp 1",
            "LFalseSkip 1",
            "LoadTrue 1",
            "EqI 0 1 false",
            "Jmp 2",
            "EqI 0 1 true",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "Return 1 3",
            "Return0"
        ]
    );
}

#[test]
fn a_chain_evaluates_its_middle_operand_once_and_keeps_it_in_the_lowest_free_register() {
    assert_eq!(
        code("return f() < g() < h()"),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 2",
            "GetTabUp 1 0 1",
            "Call 1 1 2",
            "Lt 0 1 false",
            "Jmp 5",
            "Move 0 1",
            "GetTabUp 1 0 2",
            "Call 1 1 2",
            "Lt 0 1 true",
            "Jmp 1",
            "LFalseSkip 0",
            "LoadTrue 0",
            "Return1 0",
            "Return0"
        ]
    );
    // A middle operand below a constant that the comparison loaded stays where it is.
    let constants: String = (0..256).map(|at| format!("{at}.5, ")).collect();
    let code = code(&format!(
        "local f = ... local t = {{{constants}}} return 256.5 == f() == 1"
    ));
    assert_eq!(
        code[code.len() - 11..],
        [
            "Move 2 0",
            "Call 2 1 2",
            "LoadK 3 256",
            "Eq 2 3 false",
            "Jmp 2",
            "EqI 2 1 true",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "Return1 2",
            "Return0"
        ]
    );
}

#[test]
fn not_turns_a_comparison_or_a_chain_around() {
    assert_eq!(
        code("local a, b = ... return not (a < b), not (a < b < 1)"),
        [
            "Vararg 0 3",
            "Lt 0 1 false",
            "Jmp 1",
            "LFalseSkip 2",
            "LoadTrue 2",
            "Lt 0 1 false",
            "Jmp 3",
            "LtI 1 1 false",
            "Jmp 1",
            "LFalseSkip 3",
            "LoadTrue 3",
            "Return 2 3",
            "Return0"
        ]
    );
}

// Logic.

#[test]
fn and_and_or_keep_the_operand_they_return_with_testset() {
    assert_eq!(
        code("local a, b, c = ... return a and b, a or b, a and b or c"),
        [
            "Vararg 0 4",
            "TestSet 3 0 false",
            "Jmp 1",
            "Move 3 1",
            "TestSet 4 0 true",
            "Jmp 1",
            "Move 4 1",
            "Test 0 false",
            "Jmp 2",
            "TestSet 5 1 true",
            "Jmp 1",
            "Move 5 2",
            "Return 3 4",
            "Return0"
        ]
    );
}

#[test]
fn and_and_or_need_no_test_of_a_constant_that_decides_them() {
    let p = prototype(
        "local a = ... return true and a, nil or a, 0 or a, 1 and 2, nil and a, true or a, \
         '' and a",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "Move 1 0",
            "Move 2 0",
            "Move 3 0",
            "LoadI 4 2",
            "LoadNil 5 1",
            "Test 5 false",
            "Jmp 1",
            "Move 5 0",
            "LoadTrue 6",
            "Test 6 true",
            "Jmp 1",
            "Move 6 0",
            "LoadK 7 0",
            "Test 7 false",
            "Jmp 1",
            "Move 7 0",
            "Return 1 8",
            "Return0"
        ]
    );
}

#[test]
fn a_not_before_a_test_turns_the_test_around_instead() {
    assert_eq!(
        code("local a, b = ... return not a and b"),
        [
            "Vararg 0 3",
            "Test 0 true",
            "Jmp 2",
            "Move 2 1",
            "Jmp 2",
            "LFalseSkip 2",
            "LoadTrue 2",
            "Return1 2",
            "Return0"
        ]
    );
}

#[test]
fn a_conditional_expression_evaluates_one_branch_into_one_register() {
    assert_eq!(
        code("local a, b, c = ... return b if a else c"),
        [
            "Vararg 0 4",
            "Test 0 false",
            "Jmp 2",
            "Move 3 1",
            "Jmp 1",
            "Move 3 2",
            "Return1 3",
            "Return0"
        ]
    );
    assert_eq!(
        code("return 1 if true else 2, f() if g() else h()"),
        [
            "LoadI 0 1",
            "Jmp 1",
            "LoadI 0 2",
            "GetTabUp 1 0 0",
            "Call 1 1 2",
            "Test 1 false",
            "Jmp 3",
            "GetTabUp 1 0 1",
            "Call 1 1 2",
            "Jmp 2",
            "GetTabUp 1 0 2",
            "Call 1 1 2",
            "Return 0 3",
            "Return0"
        ]
    );
    assert_eq!(
        code("local a, b, c, d = ... return (a < b) if c else d"),
        [
            "Vararg 0 5",
            "Test 2 false",
            "Jmp 5",
            "Lt 0 1 true",
            "Jmp 1",
            "LFalseSkip 4",
            "LoadTrue 4",
            "Jmp 1",
            "Move 4 3",
            "Return1 4",
            "Return0"
        ]
    );
}

// Calls and varargs.

#[test]
fn a_call_keeps_one_result_and_a_call_statement_none() {
    let p = prototype("f() f(1, 2) f(g()) f(1, ...) f 'x' f{1}");
    assert_eq!(
        listing(&p),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 1",
            "GetTabUp 0 0 0",
            "LoadI 1 1",
            "LoadI 2 2",
            "Call 0 3 1",
            "GetTabUp 0 0 0",
            "GetTabUp 1 0 1",
            "Call 1 1 0",
            "Call 0 0 1",
            "GetTabUp 0 0 0",
            "LoadI 1 1",
            "Vararg 2 0",
            "Call 0 0 1",
            "GetTabUp 0 0 0",
            "LoadK 1 2",
            "Call 0 2 1",
            "GetTabUp 0 0 0",
            "NewTable 1 1 0",
            "LoadI 2 1",
            "SetList 1 1",
            "Extra 0",
            "Call 0 2 1",
            "Return0"
        ]
    );
    assert_eq!(p.constants, [string("f"), string("g"), string("x")]);
}

#[test]
fn a_method_call_puts_its_object_after_the_method() {
    assert_eq!(
        code("local t = ... return t:m(1), t:m(g())"),
        [
            "Vararg 0 2",
            "Method 1 0 0",
            "LoadI 3 1",
            "Call 1 3 2",
            "Method 2 0 0",
            "GetTabUp 4 0 1",
            "Call 4 1 0",
            "Call 2 0 0",
            "Return 1 0",
            "Return0"
        ]
    );
    // A method whose name is past the 256th constant loads the name, then indexes.
    let constants: String = (0..256).map(|at| format!("{at}.5, ")).collect();
    let code = code(&format!("local t = ... local k = {{{constants}}} t:m()"));
    assert_eq!(
        code[code.len() - 5..],
        [
            "LoadK 4 256",
            "Move 3 0",
            "GetTable 2 0 4",
            "Call 2 2 1",
            "Return0"
        ]
    );
}

#[test]
fn parentheses_keep_one_value_of_a_call_or_varargs() {
    assert_eq!(
        code("return (f()), (...), ..."),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 2",
            "Vararg 1 2",
            "Vararg 2 0",
            "Return 0 0",
            "Return0"
        ]
    );
}

#[test]
fn a_named_vararg_table_is_packed_first_and_read_by_vararg_tab() {
    let p = prototype("local function v(a, ...args) return ..., args, (...) end");
    let v = &p.children[0];
    assert_eq!(
        listing(v),
        [
            "VarargPack 1",
            "VarargTab 2 1 2",
            "Move 3 1",
            "VarargTab 4 1 2",
            "Return 2 4",
            "Return0"
        ]
    );
    assert_eq!((v.params, v.is_vararg), (1, true));
}

// Indexing.

#[test]
fn indexing_uses_a_field_a_small_integer_or_a_register_for_its_key() {
    let p = prototype(
        "local t, k = ... return t.x, t[1], t[-1], t[127], t[128], t[-129], t[k], t['y'], \
         t[1.5], t[nil]",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 3",
            "GetField 2 0 0",
            "GetI 3 0 1",
            "GetI 4 0 -1",
            "GetI 5 0 127",
            "LoadI 6 128",
            "GetTable 6 0 6",
            "LoadI 7 -129",
            "GetTable 7 0 7",
            "GetTable 8 0 1",
            "GetField 9 0 1",
            "LoadK 10 2",
            "GetTable 10 0 10",
            "LoadNil 11 1",
            "GetTable 11 0 11",
            "Return 2 11",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [string("x"), string("y"), Constant::Float(1.5)]
    );
}

#[test]
fn a_store_into_an_indexed_variable_takes_its_value_from_a_register() {
    assert_eq!(
        code("local t, k, v = ... t.x = 1 t[1] = v t[k] = v t[k + 1] = 2"),
        [
            "Vararg 0 4",
            "LoadI 3 1",
            "SetField 0 0 3",
            "SetI 0 1 2",
            "SetTable 0 1 2",
            "AddI 3 1 1",
            "LoadI 4 2",
            "SetTable 0 3 4",
            "Return0"
        ]
    );
}

#[test]
fn chains_of_fields_index_the_register_of_the_last() {
    assert_eq!(
        code("return x.y.z, x[1].y"),
        [
            "GetTabUp 0 0 0",
            "GetField 0 0 1",
            "GetField 0 0 2",
            "GetTabUp 1 0 0",
            "GetI 1 1 1",
            "GetField 1 1 1",
            "Return 0 3",
            "Return0"
        ]
    );
}

#[test]
fn an_upvalue_is_indexed_in_place_by_a_string_and_from_a_register_otherwise() {
    let p = prototype("local u = ... return function() return u.x, u[1], u[u] end");
    assert_eq!(
        listing(&p.children[0]),
        [
            "GetTabUp 0 0 0",
            "GetUpval 1 0",
            "GetI 1 1 1",
            "GetUpval 3 0",
            "GetUpval 2 0",
            "GetTable 2 2 3",
            "Return 0 4",
            "Return0"
        ]
    );
    // A field name past the 256th constant goes to a register, and so does an upvalue it
    // indexes: `x` is constant 256, and `y` 257.
    let constants: String = (0..256).map(|at| format!("{at}.5, ")).collect();
    let code = code(&format!("local k = {{{constants}}} return x, k.y"));
    assert_eq!(
        code[code.len() - 7..],
        [
            "GetUpval 1 0",
            "LoadK 2 256",
            "GetTable 1 1 2",
            "LoadK 2 257",
            "GetTable 2 0 2",
            "Return 1 3",
            "Return0"
        ]
    );
}

// Constructors.

#[test]
fn a_table_constructor_stores_named_fields_at_once_and_positional_ones_in_batches() {
    let p =
        prototype("return {}, {1, 2, 3}, {x = 1, [2] = 3, 4}, {f()}, {...}, {f(), 5}, {1, x = 2}");
    assert_eq!(
        listing(&p),
        [
            "NewTable 0 0 0",
            "NewTable 1 3 0",
            "LoadI 2 1",
            "LoadI 3 2",
            "LoadI 4 3",
            "SetList 1 3",
            "Extra 0",
            "NewTable 2 1 2",
            "LoadI 3 1",
            "SetField 2 0 3",
            "LoadI 3 3",
            "SetI 2 2 3",
            "LoadI 3 4",
            "SetList 2 1",
            "Extra 0",
            "NewTable 3 0 0",
            "GetTabUp 4 0 1",
            "Call 4 1 0",
            "SetList 3 0",
            "Extra 0",
            "NewTable 4 0 0",
            "Vararg 5 0",
            "SetList 4 0",
            "Extra 0",
            "NewTable 5 2 0",
            "GetTabUp 6 0 1",
            "Call 6 1 2",
            "LoadI 7 5",
            "SetList 5 2",
            "Extra 0",
            "NewTable 6 1 1",
            "LoadI 7 1",
            "LoadI 8 2",
            "SetField 6 0 8",
            "SetList 6 1",
            "Extra 0",
            "Return 0 8",
            "Return0"
        ]
    );
}

/// Returns `count` names declared as locals with no values, `l0` to `lN`.
fn locals(count: usize) -> String {
    let names: Vec<String> = (0..count).map(|at| format!("l{at}")).collect();
    format!("local {}\n", names.join(", "))
}

/// Returns the `SETLIST`, `APPEND`, and `JOIN` instructions of `source`'s main function, with
/// their `EXTRA` words.
fn batches(source: &str) -> Vec<String> {
    code(source)
        .into_iter()
        .filter(|line| {
            ["SetList", "Extra", "Append", "Join"]
                .iter()
                .any(|name| line.starts_with(name))
        })
        .collect()
}

#[test]
fn constructors_store_a_fifth_of_the_free_registers_10_or_1_at_a_time() {
    let values: String = (0..120).map(|at| format!("{at}, ")).collect();
    // With 254 registers free, the batches are 50.
    assert_eq!(
        batches(&format!("local t = {{{values}}}")),
        [
            "SetList 0 50",
            "Extra 0",
            "SetList 0 50",
            "Extra 50",
            "SetList 0 20",
            "Extra 100"
        ]
    );
    // With 154 free, they are 10.
    let tens: Vec<String> = (0..12)
        .flat_map(|at| [String::from("SetList 100 10"), format!("Extra {}", at * 10)])
        .collect();
    assert_eq!(
        batches(&format!("{}local t = {{{values}}}", locals(100))),
        tens
    );
    // With 74 free, they are 1, and a list appends one value at a time too.
    let ones: Vec<String> = (0..3)
        .flat_map(|at| [String::from("SetList 180 1"), format!("Extra {at}")])
        .collect();
    assert_eq!(
        batches(&format!("{}local t = {{1, 2, 3}}", locals(180))),
        ones
    );
    assert_eq!(
        batches(&format!("{}local t = [1, 2, 3]", locals(180))),
        ["Append 180 1", "Append 180 1", "Append 180 1"]
    );
}

#[test]
fn a_constructor_asks_for_at_most_the_sizes_its_operands_hold() {
    let values: String = (0..300).map(|at| format!("{at}, ")).collect();
    let fields: String = (0..300).map(|at| format!("x{at} = 1, ")).collect();
    let code = code(&format!("return {{{values}{fields}}}"));
    assert_eq!(code[0], "NewTable 0 255 255");
    let code = prototype(&format!("return [{}]", "0, ".repeat(65_536)));
    assert_eq!(listing(&code)[0], "NewList 0 65535");
}

#[test]
fn lists_append_their_values_and_tuples_are_made_from_lists() {
    assert_eq!(
        code("return [], [1, 2], [f()], (), (1, 2), (...,)"),
        [
            "NewList 0 0",
            "NewList 1 2",
            "LoadI 2 1",
            "LoadI 3 2",
            "Append 1 2",
            "NewList 2 0",
            "GetTabUp 3 0 0",
            "Call 3 1 0",
            "Append 2 0",
            "NewList 3 0",
            "Tuple 3",
            "NewList 4 2",
            "LoadI 5 1",
            "LoadI 6 2",
            "Append 4 2",
            "Tuple 4",
            "NewList 5 0",
            "Vararg 6 0",
            "Append 5 0",
            "Tuple 5",
            "Return 0 7",
            "Return0"
        ]
    );
}

// f-strings.

#[test]
fn an_f_string_puts_its_parts_in_registers_and_joins_them() {
    let p = prototype(
        "local a = ... return f'', f'text', f'{a}', f'a{a}b', f'{a!r}', f'{a!s}', f'{a=}', \
         f'{a:>8}', f'{a!r:>8}', f'{a!s:>8}', f'{a=:>8}', f'{a:{a}}', f'{a=!s}'",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "LoadK 1 0",
            "LoadK 2 1",
            "Move 3 0",
            "Join 3 1",
            "LoadK 4 2",
            "Move 5 0",
            "LoadK 6 3",
            "Join 4 3",
            "Move 5 0",
            "Repr 5 5",
            "Join 5 1",
            "Move 6 0",
            "Join 6 1",
            "LoadK 7 4",
            "Move 8 0",
            "Repr 8 8",
            "Join 7 2",
            "Move 8 0",
            "LoadK 9 5",
            "Format 8 8 9",
            "Join 8 1",
            "Move 9 0",
            "Repr 9 9",
            "LoadK 10 5",
            "Format 9 9 10",
            "Join 9 1",
            "Move 10 0",
            "Join 10 1",
            "LoadK 11 5",
            "Format 10 10 11",
            "Join 10 1",
            "LoadK 11 4",
            "Move 12 0",
            "LoadK 13 5",
            "Format 12 12 13",
            "Join 11 2",
            "Move 12 0",
            "Move 13 0",
            "Join 13 1",
            "Format 12 12 13",
            "Join 12 1",
            "LoadK 13 4",
            "Move 14 0",
            "Join 13 2",
            "Return 1 14",
            "Return0"
        ]
    );
    assert_eq!(
        p.constants,
        [
            string(""),
            string("text"),
            string("a"),
            string("b"),
            string("a="),
            string(">8")
        ]
    );
}

#[test]
fn each_plain_field_another_field_follows_is_joined_alone() {
    // A field with no `!r` and no spec, `!s` included, becomes text before the next field is
    // evaluated, inside a spec too, as in Python (ADR-0061). `REPR` and `FORMAT` write the others
    // when they are evaluated, and the f-string's `JOIN` writes the last field.
    assert_eq!(
        code("local a = ... return f'{a}{a!s} {a!r}{a:x}{a}{a:{a}{a}}-{a}'"),
        [
            "Vararg 0 2",
            "Move 1 0",
            "Join 1 1",
            "Move 2 0",
            "Join 2 1",
            "LoadK 3 0",
            "Move 4 0",
            "Repr 4 4",
            "Move 5 0",
            "LoadK 6 1",
            "Format 5 5 6",
            "Move 6 0",
            "Join 6 1",
            "Move 7 0",
            "Move 8 0",
            "Join 8 1",
            "Move 9 0",
            "Join 8 2",
            "Format 7 7 8",
            "LoadK 8 2",
            "Move 9 0",
            "Join 1 9",
            "Return1 1",
            "Return0"
        ]
    );
}

#[test]
fn a_long_f_string_joins_its_parts_in_batches() {
    let fields = "{a}".repeat(120);
    // Each field but the last is joined alone, into its text, before the next is evaluated
    // (ADR-0061), and each batch of 51 parts is joined into the first.
    let alone = |registers: std::ops::RangeInclusive<u32>| {
        registers.map(|register| format!("Join {register} 1"))
    };
    let expected: Vec<String> = alone(1..=51)
        .chain(["Join 1 51".to_owned()])
        .chain(alone(2..=51))
        .chain(["Join 1 51".to_owned()])
        .chain(alone(2..=19))
        .chain(["Join 1 20".to_owned()])
        .collect();
    assert_eq!(
        batches(&format!("local a = ... return f'{fields}'")),
        expected
    );
    assert_eq!(
        batches(&format!("{}return f'{{l0}}{{l0}}{{l0}}'", locals(180))),
        ["Join 180 1", "Join 181 1", "Join 180 2", "Join 180 2"]
    );
}

// Functions.

#[test]
fn a_self_recursive_function_loads_itself_with_self() {
    let p = prototype("local function f(n) return f(n - 1) end");
    assert_eq!(listing(&p), ["Closure 0 0", "Return0"]);
    let f = &p.children[0];
    assert_eq!(
        listing(f),
        [
            "LoadSelf 1",
            "SubK 2 0 0",
            "TailCall 1 2",
            "Return 1 0",
            "Return0"
        ]
    );
    assert!(f.upvalues.is_empty());
}

#[test]
fn a_closure_in_a_self_recursive_function_takes_it_from_a_register_kept_for_the_call() {
    let p = prototype("function f(n) return function() return f end end");
    assert_eq!(
        listing(&p),
        ["Unassign 0 1", "Closure 1 0", "Move 0 1", "Return0"]
    );
    let f = &p.children[0];
    assert_eq!(
        listing(f),
        ["LoadSelf 1", "Closure 2 0", "Return1 2", "Return0"]
    );
    assert_eq!(f.max_registers, 3);
    let inner = &f.children[0];
    assert_eq!(inner.upvalues, [UpvalueDesc::Register(1)]);
    assert_eq!(&*inner.debug.upvalue_names[0], "f");
    assert_eq!(listing(inner), ["GetUpval 0 0", "Return1 0", "Return0"]);
    // The register holds no local variable, so the debug information names none.
    assert_eq!(f.debug.locals.len(), 1);
    assert_eq!(&*f.debug.locals[0].name, "n");
    let p = prototype("local function f() local function g() return f end return g end");
    let f = &p.children[0];
    assert_eq!(
        listing(f),
        ["LoadSelf 0", "Closure 1 0", "Return1 1", "Return0"]
    );
    assert_eq!(f.children[0].upvalues, [UpvalueDesc::Register(0)]);
}

#[test]
fn closures_capture_locals_from_registers_and_upvalues_from_upvalues() {
    let p = prototype("local a, b = 1, 2 return function() return function() return b, a end end");
    let outer = &p.children[0];
    assert_eq!(
        outer.upvalues,
        [UpvalueDesc::Register(1), UpvalueDesc::Register(0)]
    );
    let inner = &outer.children[0];
    assert_eq!(
        inner.upvalues,
        [UpvalueDesc::Upvalue(0), UpvalueDesc::Upvalue(1)]
    );
    assert_eq!(inner.debug.upvalue_names, [Box::from("b"), Box::from("a")]);
    assert_eq!(p.upvalues, [UpvalueDesc::Register(0)]);
    assert_eq!(&*p.debug.upvalue_names[0], "_ENV");
}

#[test]
fn a_function_wide_local_starts_unassigned_and_a_read_that_may_come_first_is_checked() {
    let p = prototype("local x = 1 local function f() x = 2 return x end");
    assert_eq!(
        listing(&p.children[0]),
        ["Unassign 0 1", "LoadI 0 2", "Return1 0", "Return0"]
    );
    let p = prototype("function g() y = 1 return function() return y end end");
    let g = &p.children[0];
    assert_eq!(
        listing(g),
        [
            "Unassign 0 1",
            "LoadI 0 1",
            "Closure 1 0",
            "Return1 1",
            "Return0"
        ]
    );
    // A read before the assignment checks the local's register, or the upvalue's value.
    let p = prototype("print(z) z = 1 return function() return z end");
    assert_eq!(
        listing(&p),
        [
            "Unassign 0 1",
            "GetTabUp 1 0 0",
            "CheckAssigned 0 2",
            "Move 2 0",
            "Call 1 2 1",
            "LoadI 0 1",
            "Closure 1 0",
            "Return1 1",
            "Return0"
        ]
    );
    assert_eq!(p.constants, [string("print"), string("z")]);
    let p = prototype("local function f() return w end w = 1");
    assert_eq!(
        listing(&p.children[0]),
        ["GetUpval 0 0", "CheckAssigned 0 1", "Return1 0", "Return0"]
    );
    assert_eq!(p.children[0].constants, [string("w")]);
}

#[test]
fn a_check_names_a_constant_past_the_reach_of_its_operand_as_zero() {
    let mut source = String::from("print(x)\n");
    for at in 0..65_535 {
        source.push_str(&format!("y = {at}.5\n"));
    }
    source.push_str("print(z) x = 1 z = 2\n");
    let p = prototype(&source);
    let checks: Vec<String> = listing(&p)
        .into_iter()
        .filter(|line| line.starts_with("CheckAssigned"))
        .collect();
    // `y`, `x`, and `z` take registers 0, 1, and 2, in the order of their first assignments.
    assert_eq!(checks, ["CheckAssigned 1 2", "CheckAssigned 2 0"]);
}

#[test]
fn a_method_takes_self_as_its_first_parameter() {
    let p = prototype(
        "local t = {} function t.a.b() end function t:m() return self end function u.v() end",
    );
    assert_eq!(
        listing(&p),
        [
            "NewTable 0 0 0",
            "GetField 1 0 0",
            "Closure 2 0",
            "SetField 1 1 2",
            "Closure 1 1",
            "SetField 0 2 1",
            "GetTabUp 1 0 3",
            "Closure 2 2",
            "SetField 1 4 2",
            "Return0"
        ]
    );
    let method = &p.children[1];
    assert_eq!(method.params, 1);
    assert_eq!(listing(method), ["Return1 0", "Return0"]);
    assert_eq!(&*method.debug.locals[0].name, "self");
}

#[test]
fn a_vararg_function_keeps_a_register_for_its_extra_arguments() {
    // The `b` after `=` is a global: the local's scope starts after the declaration.
    let p = prototype("function g(a, ...) local b = a and b or 3 return ... end");
    let g = &p.children[0];
    assert_eq!(
        listing(g),
        [
            "Test 0 false",
            "Jmp 3",
            "GetTabUp 2 0 0",
            "Test 2 true",
            "Jmp 1",
            "LoadI 2 3",
            "Vararg 3 0",
            "Return 3 0",
            "Return0"
        ]
    );
    let names: Vec<&str> = g.debug.locals.iter().map(|local| &*local.name).collect();
    assert_eq!(names, ["a", "(vararg table)", "b"]);
    assert_eq!((g.params, g.is_vararg), (1, true));
}

#[test]
fn global_function_and_global_declarations_check_each_global_before_storing() {
    let p = prototype("global function h() end global p, q = 1");
    assert_eq!(
        listing(&p),
        [
            "Closure 0 0",
            "GetTabUp 1 0 0",
            "CheckGlobal 1 1",
            "SetTabUp 0 0 0",
            "LoadI 0 1",
            "LoadNil 1 1",
            "GetTabUp 2 0 2",
            "CheckGlobal 2 3",
            "SetTabUp 0 2 1",
            "GetTabUp 1 0 1",
            "CheckGlobal 1 2",
            "SetTabUp 0 1 0",
            "Return0"
        ]
    );
    assert_eq!(p.constants, [string("h"), string("p"), string("q")]);
    assert_eq!(
        code("global r = f()"),
        [
            "GetTabUp 0 0 1",
            "Call 0 1 2",
            "GetTabUp 1 0 0",
            "CheckGlobal 1 1",
            "SetTabUp 0 0 0",
            "Return0"
        ]
    );
    // A declaration without values, `global *`, and `nonlocal` emit nothing.
    let p = prototype("global s global * local v function f() nonlocal v end");
    assert_eq!(
        listing(&p),
        ["LoadNil 0 1", "Closure 1 0", "SetTabUp 0 0 1", "Return0"]
    );
    assert_eq!(listing(&p.children[0]), ["Return0"]);
}

// Globals and `_ENV`.

#[test]
fn a_global_indexes_env_wherever_env_is() {
    // A local `_ENV` in a register.
    assert_eq!(
        code("local _ENV = {} global x x = 1 return x"),
        [
            "NewTable 0 0 0",
            "LoadI 1 1",
            "SetField 0 0 1",
            "GetField 1 0 0",
            "Return1 1",
            "Return0"
        ]
    );
    // A `<const>` `_ENV` whose value is a constant.
    assert_eq!(
        code("local _ENV <const> = nil return x"),
        ["LoadNil 0 1", "GetField 0 0 0", "Return1 0", "Return0"]
    );
    // A function-wide `_ENV`, read before it is assigned. The check names `_ENV`, constant 0,
    // before `print` is constant 1.
    let p = prototype("print(1) _ENV = {}");
    assert_eq!(p.constants, [string("_ENV"), string("print")]);
    assert_eq!(
        listing(&p),
        [
            "Unassign 0 1",
            "CheckAssigned 0 1",
            "GetField 1 0 1",
            "LoadI 2 1",
            "Call 1 2 1",
            "NewTable 1 0 0",
            "Move 0 1",
            "Return0"
        ]
    );
    // A self-recursive function named `_ENV`, whose globals index the running closure.
    let p = prototype("local function _ENV() return x end");
    assert_eq!(
        listing(&p.children[0]),
        ["LoadSelf 0", "GetField 0 0 0", "Return1 0", "Return0"]
    );
}

// Statements.

#[test]
fn an_assignment_adjusts_its_values_to_its_targets_and_stores_the_last_first() {
    assert_eq!(
        code("a, b = 1 c, d = f() e = 1, 2 g, h = 1, 2, 3"),
        [
            "Unassign 0 7",
            "LoadI 7 1",
            "LoadNil 8 1",
            "Move 1 8",
            "Move 0 7",
            "GetTabUp 7 0 0",
            "Call 7 1 3",
            "Move 3 8",
            "Move 2 7",
            "LoadI 7 1",
            "LoadI 8 2",
            "Move 4 7",
            "LoadI 7 1",
            "LoadI 8 2",
            "LoadI 9 3",
            "Move 6 8",
            "Move 5 7",
            "Return0"
        ]
    );
    assert_eq!(
        code("local a, b, c = f() local d = 1, 2 local e, g = ... local h = 1, f()"),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 4",
            "LoadI 3 1",
            "LoadI 4 2",
            "Vararg 4 3",
            "LoadI 6 1",
            "GetTabUp 7 0 0",
            "Call 7 1 1",
            "Return0"
        ]
    );
}

#[test]
fn an_assignment_saves_a_variable_that_an_earlier_target_indexes() {
    assert_eq!(
        code("local t, i = ... t[i], i = 1, 2 t.x, t = 1, 2 t[1], t = 3, 4"),
        [
            "Vararg 0 3",
            "Move 2 1",
            "LoadI 3 1",
            "LoadI 1 2",
            "SetTable 0 2 3",
            "Move 2 0",
            "LoadI 3 1",
            "LoadI 0 2",
            "SetField 2 0 3",
            "Move 2 0",
            "LoadI 3 3",
            "LoadI 0 4",
            "SetI 2 1 3",
            "Return0"
        ]
    );
    // A global through an upvalue `_ENV` that the assignment stores into.
    let p = prototype("function f() global x nonlocal _ENV x, _ENV = 1, {} end");
    assert_eq!(
        listing(&p.children[0]),
        [
            "GetUpval 0 0",
            "LoadI 1 1",
            "NewTable 2 0 0",
            "SetUpval 2 0",
            "SetField 0 0 1",
            "Return0"
        ]
    );
    // Targets that index nothing a later target stores into need no copy.
    assert_eq!(
        code("global x local t, i, k = ... x, t.y, t[1], t[k], i = 1, 2, 3, 4, 5"),
        [
            "Vararg 0 4",
            "LoadI 3 1",
            "LoadI 4 2",
            "LoadI 5 3",
            "LoadI 6 4",
            "LoadI 1 5",
            "SetTable 0 2 6",
            "SetI 0 1 5",
            "SetField 0 1 4",
            "SetTabUp 0 0 3",
            "Return0"
        ]
    );
}

#[test]
fn a_do_block_closes_a_captured_local_when_it_ends() {
    let p = prototype("do local x = 1 f = function() return x end end do local y = 2 end");
    assert_eq!(
        listing(&p),
        [
            "Unassign 0 1",
            "LoadI 1 1",
            "Closure 2 0",
            "Move 0 2",
            "Close 1",
            "LoadI 1 2",
            "Return0"
        ]
    );
    // A function-wide local is in scope from the start, and a block's locals until it ends.
    let ranges: Vec<(&str, u8, u32, u32)> = p
        .debug
        .locals
        .iter()
        .map(|local| (&*local.name, local.register, local.start, local.end))
        .collect();
    assert_eq!(ranges, [("f", 0, 0, 7), ("x", 1, 2, 5), ("y", 1, 6, 6)]);
}

#[test]
fn a_return_of_one_call_is_a_tail_call() {
    assert_eq!(
        code("return f()"),
        ["GetTabUp 0 0 0", "TailCall 0 1", "Return 0 0", "Return0"]
    );
    assert_eq!(code("return"), ["Return0", "Return0"]);
    assert_eq!(
        code("local a = ... return a"),
        ["Vararg 0 2", "Return1 0", "Return0"]
    );
    assert_eq!(
        code("return x, f()"),
        [
            "GetTabUp 0 0 0",
            "GetTabUp 1 0 1",
            "Call 1 1 0",
            "Return 0 0",
            "Return0"
        ]
    );
}

// Statements that control flow.

#[test]
fn an_if_statement_tests_each_condition_and_jumps_past_the_branches_after_it() {
    let p = prototype(
        "local a, b = ...\nif a then\n  b = 1\nelseif b then\n  b = 2\nelse\n  b = 3\nend\nreturn b",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 3",
            "Test 0 false",
            "Jmp 2",
            "LoadI 1 1",
            "Jmp 5",
            "Test 1 false",
            "Jmp 2",
            "LoadI 1 2",
            "Jmp 1",
            "LoadI 1 3",
            "Return1 1",
            "Return0"
        ]
    );
    // A test is on the line where its condition ends, and the jump past the rest on the line
    // where its branch ends.
    assert_eq!(p.debug.lines, [1, 2, 2, 3, 3, 4, 4, 5, 5, 7, 9, 9]);
    // The last branch needs no jump past the rest.
    assert_eq!(
        code("local a = ...\nif a == 2 then a = 3 end"),
        [
            "Vararg 0 2",
            "EqI 0 2 false",
            "Jmp 1",
            "LoadI 0 3",
            "Return0"
        ]
    );
    // An empty branch still jumps past the rest, on the line of its `then`, and a branch's jump is
    // on the line of the `;` that ends it.
    let p = prototype("local a, b = ...\nif a then\nelseif b then\n  a = 1;\n;\nelse\nend");
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 3",
            "Test 0 false",
            "Jmp 1",
            "Jmp 4",
            "Test 1 false",
            "Jmp 2",
            "LoadI 0 1",
            "Jmp 0",
            "Return0"
        ]
    );
    assert_eq!(p.debug.lines, [1, 2, 2, 2, 3, 3, 4, 5, 7]);
}

#[test]
fn a_condition_of_nil_is_tested_as_false_and_a_true_one_needs_no_test() {
    // As PUC-Rio's `cond` does, `nil` loads as `false`, and a constant that is true goes on with
    // no test. A constant that Python's truth makes false, such as 0, is tested.
    assert_eq!(
        code("local a\nwhile true do a = 1 end\nwhile nil do a = 2 end\nif 0 then a = 3 end"),
        [
            "LoadNil 0 1",
            "LoadI 0 1",
            "Jmp -2",
            "LoadFalse 1",
            "Test 1 false",
            "Jmp 2",
            "LoadI 0 2",
            "Jmp -5",
            "LoadI 1 0",
            "Test 1 false",
            "Jmp 1",
            "LoadI 0 3",
            "Return0"
        ]
    );
}

#[test]
fn a_while_loop_tests_its_condition_before_each_pass_and_jumps_back() {
    let p = prototype("local a = ...\nwhile a < 10 do\n  a = a + 1\nend\nreturn a");
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "LtI 0 10 false",
            "Jmp 2",
            "AddI 0 0 1",
            "Jmp -4",
            "Return1 0",
            "Return0"
        ]
    );
    // The jump back is on the line where the body ends.
    assert_eq!(p.debug.lines, [1, 2, 2, 3, 3, 5, 5]);
}

#[test]
fn a_repeat_loop_tests_its_condition_in_the_scope_of_its_body() {
    let p = prototype("local a = ...\nrepeat\n  local b = a\n  a = b - 1\nuntil b == 0\nreturn a");
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "Move 1 0",
            "SubK 0 1 0",
            "EqI 1 0 false",
            "Jmp -4",
            "Return1 0",
            "Return0"
        ]
    );
    assert_eq!(p.debug.lines, [1, 3, 4, 5, 5, 6, 6]);
    // The body's local stays in scope through the condition.
    assert_eq!(
        (
            &*p.debug.locals[1].name,
            p.debug.locals[1].start,
            p.debug.locals[1].end
        ),
        ("b", 2, 5)
    );
}

#[test]
fn a_repeat_loop_closes_a_captured_local_before_it_repeats_and_when_it_ends() {
    let p = prototype(
        "local a\nrepeat\n  local x = a\n  a = function() return x end\nuntil x\nreturn a",
    );
    assert_eq!(
        listing(&p),
        [
            "LoadNil 0 1",
            "Move 1 0",
            "Closure 2 0",
            "Move 0 2",
            "Test 1 false",
            "Jmp 1",
            "Jmp 2",
            "Close 1",
            "Jmp -8",
            "Close 1",
            "Return1 0",
            "Return0"
        ]
    );
    assert_eq!(p.debug.lines, [1, 3, 4, 4, 5, 5, 5, 5, 5, 5, 6, 6]);
}

#[test]
fn a_numeric_for_keeps_its_state_before_its_variable_and_a_step_of_1_by_default() {
    let p = prototype(
        "local s = 0\nfor i = 0, 10 do\n  s = s + i\nend\nfor i = 10, 0, -2 do s = s - i end\nreturn s",
    );
    assert_eq!(
        listing(&p),
        [
            "LoadI 0 0",
            "LoadI 1 0",
            "LoadI 2 10",
            "LoadI 3 1",
            "ForPrep 1 1",
            "Add 0 0 3",
            "ForLoop 1 2",
            "LoadI 1 10",
            "LoadI 2 0",
            "LoadI 3 -2",
            "ForPrep 1 1",
            "Sub 0 0 3",
            "ForLoop 1 2",
            "Return1 0",
            "Return0"
        ]
    );
    // The `FORPREP` is on the line of the `do`, and the `FORLOOP` on the line of the `for`.
    assert_eq!(p.debug.lines, [1, 2, 2, 2, 2, 3, 2, 5, 5, 5, 5, 5, 5, 6, 6]);
    let locals: Vec<(&str, u8, u32, u32)> = p
        .debug
        .locals
        .iter()
        .map(|local| (&*local.name, local.register, local.start, local.end))
        .collect();
    // The loop's variable takes the register of its step, as in PUC-Rio Lua 5.5.1.
    assert_eq!(
        locals,
        [
            ("s", 0, 1, 15),
            ("(for state)", 1, 4, 7),
            ("(for state)", 2, 4, 7),
            ("i", 3, 5, 6),
            ("(for state)", 1, 10, 13),
            ("(for state)", 2, 10, 13),
            ("i", 3, 11, 12)
        ]
    );
    assert_eq!(p.max_registers, 4);
}

#[test]
fn a_generic_for_adjusts_its_values_to_four_and_closes_its_closing_value_when_it_ends() {
    let p = prototype("local t = ...\nfor k, v in next, t do\n  t[k] = v\nend");
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "GetTabUp 1 0 0",
            "Move 2 0",
            "LoadNil 3 2",
            "TForPrep 1 1",
            "SetTable 0 4 5",
            "TForCall 1 2",
            "TForLoop 1 3",
            "Close 1",
            "Return0"
        ]
    );
    // The `TFORCALL` and the `TFORLOOP` are on the line of the loop's first value.
    assert_eq!(p.debug.lines, [1, 2, 2, 2, 2, 3, 2, 2, 4, 4]);
    // The first variable takes the register of the closing value, which `TFORPREP` swaps with
    // the control value, and `TFORCALL` calls the iterator in the three registers from it.
    assert_eq!(p.max_registers, 7);
    // Values past the fourth are evaluated and dropped.
    assert_eq!(
        code("for k in a, b, c, d, e do end"),
        [
            "GetTabUp 0 0 0",
            "GetTabUp 1 0 1",
            "GetTabUp 2 0 2",
            "GetTabUp 3 0 3",
            "GetTabUp 4 0 4",
            "TForPrep 0 0",
            "TForCall 0 1",
            "TForLoop 0 2",
            "Close 0",
            "Return0"
        ]
    );
}

#[test]
fn a_loop_variable_that_a_closure_captures_is_closed_at_the_end_of_each_pass() {
    let p =
        prototype("local a = {}\nfor i = 0, 2 do\n  a[i] = function() return i end\nend\nreturn a");
    assert_eq!(
        listing(&p),
        [
            "NewTable 0 0 0",
            "LoadI 1 0",
            "LoadI 2 2",
            "LoadI 3 1",
            "ForPrep 1 3",
            "Closure 4 0",
            "SetTable 0 3 4",
            "Close 3",
            "ForLoop 1 4",
            "Return1 0",
            "Return0"
        ]
    );
    assert_eq!(p.children[0].upvalues, [UpvalueDesc::Register(3)]);
}

#[test]
fn break_jumps_past_its_innermost_loop() {
    let p = prototype(
        "local t = ...\nwhile t do\n  for i = 0, 1 do\n    if i then break end\n  end\n  break\nend",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "Test 0 false",
            "Jmp 12",
            "LoadI 1 0",
            "LoadI 2 1",
            "LoadI 3 1",
            "ForPrep 1 4",
            "Test 3 false",
            "Jmp 2",
            // Each `break` is a jump followed by a `CLOSE` that never runs, for a `break` that
            // leaves a local to close.
            "Jmp 5",
            "Close 0",
            "ForLoop 1 5",
            "Jmp 2",
            "Close 0",
            "Jmp -14",
            "Return0"
        ]
    );
    assert_eq!(
        p.debug.lines,
        [1, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 3, 6, 6, 6, 7]
    );
}

#[test]
fn break_closes_the_locals_of_the_blocks_it_leaves() {
    // The `break` leaves the loop's closing value and the captured `v`, so its `CLOSE` comes
    // before its jump.
    let p = prototype(
        "local t = ...\nfor k, v in t do\n  if v then break end\n  t[k] = function() return v end\nend",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "Move 1 0",
            "LoadNil 2 3",
            "TForPrep 1 7",
            "Test 5 false",
            "Jmp 2",
            "Close 1",
            "Jmp 6",
            "Closure 6 0",
            "SetTable 0 4 6",
            "Close 4",
            "TForCall 1 2",
            "TForLoop 1 9",
            "Close 1",
            "Return0"
        ]
    );
    assert_eq!(p.debug.lines, [1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 2, 2, 5, 5]);
}

#[test]
fn a_break_that_never_runs_still_leaves_a_frame_with_the_register_its_close_names() {
    let p = prototype("return function() while true do break end end");
    let child = &p.children[0];
    // The jump back goes straight to where the `break` goes.
    assert_eq!(listing(child), ["Jmp 2", "Close 0", "Jmp 0", "Return0"]);
    assert_eq!(child.max_registers, 1);
}

#[test]
fn goto_jumps_to_a_label_ahead_or_back_and_closes_the_locals_it_leaves() {
    let p = prototype(
        "local a = ...\nfor i = 0, 2 do\n  local f = function() return i end\n  if a then goto continue end\n  a = f\n  ::continue::\nend\ndo\n  ::top::\n  local x = a\n  a = function() return x end\n  if a then goto top end\nend\nreturn a",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "LoadI 1 0",
            "LoadI 2 2",
            "LoadI 3 1",
            "ForPrep 1 7",
            "Closure 4 0",
            "Test 0 false",
            "Jmp 2",
            // A jump ahead, to the label at the end of the body, which is out of the scope of `f`.
            "Jmp 2",
            "Close 0",
            "Move 0 4",
            "Close 3",
            "ForLoop 1 8",
            "Move 1 0",
            "Closure 2 1",
            "Move 0 2",
            "Test 0 false",
            "Jmp 2",
            // A jump back, which leaves the scope of the captured `x`, so it closes it first.
            "Close 1",
            "Jmp -7",
            "Close 1",
            "Return1 0",
            "Return0"
        ]
    );
    assert_eq!(
        p.debug.lines,
        [
            1, 2, 2, 2, 2, 3, 4, 4, 4, 4, 5, 6, 2, 10, 11, 11, 12, 12, 12, 12, 12, 14, 14
        ]
    );
}

#[test]
fn a_goto_may_jump_past_locals_to_a_label_that_ends_its_block() {
    // The label is last in its block, with only `;` and other labels after it, so it is out of
    // the scope of the block's locals, `<const>` and `<close>` ones included.
    assert_eq!(
        code("goto skip\nlocal a <const> = 1\nlocal b <close> = ...\n::skip:: ::other:: ;"),
        ["Jmp 3", "Close 0", "Vararg 0 2", "Tbc 0", "Return0"]
    );
    for source in [
        "do ::a:: end ::a::",
        "function f() ::a:: end ::a::",
        "::a:: function f() ::a:: end",
        "while x do goto continue; local y = 1; ::continue:: end",
        "do goto l; local a; ::l:: ; ; end",
        "do goto a; local x = 1; end ::a::",
    ] {
        prototype(source);
    }
}

#[test]
fn a_close_variable_is_marked_and_a_return_of_a_call_in_its_scope_is_no_tail_call() {
    let p = prototype(
        "local a <close>, b <const> = ..., 1\ndo\n  local c <close> = ...\n  return a(c)\nend",
    );
    assert_eq!(
        listing(&p),
        [
            "Vararg 0 2",
            "Tbc 0",
            "Vararg 1 2",
            "Tbc 1",
            "Move 2 0",
            "Move 3 1",
            "Call 2 2 0",
            "Return 2 0",
            "Close 1",
            "Return0"
        ]
    );
    assert_eq!(p.debug.lines, [1, 1, 3, 3, 4, 4, 4, 4, 4, 5]);
    // Nor is one in a generic `for`, whose closing value is a `<close>` variable.
    assert_eq!(
        code("for k in t do return f() end"),
        [
            "GetTabUp 0 0 0",
            "LoadNil 1 3",
            "TForPrep 0 3",
            "GetTabUp 4 0 1",
            "Call 4 1 0",
            "Return 4 0",
            "TForCall 0 1",
            "TForLoop 0 5",
            "Close 0",
            "Return0"
        ]
    );
    // A self-recursive function calls itself through `SELF`.
    let p = prototype("local function g()\n  local c <close> = nil\n  return g()\nend");
    assert_eq!(
        listing(&p.children[0]),
        [
            "LoadNil 0 1",
            "Tbc 0",
            "LoadSelf 1",
            "Call 1 1 0",
            "Return 1 0",
            "Return0"
        ]
    );
}

#[test]
fn labels_and_gotos_give_puc_rio_s_errors_on_its_lines() {
    // The messages and lines PUC-Rio Lua 5.5.1's `load` gave for the same sources on 2026-12-01.
    // A label is checked once its run of labels and `;` is read, and a `goto` once the block that
    // holds its label ends, or its function does.
    let cases = [
        (
            "::x::\n::x::",
            "input:2: label 'x' already defined on line 2",
        ),
        (
            "::a:: do ::a:: end",
            "input:1: label 'a' already defined on line 1",
        ),
        (
            "::l1::\n::l2::\n::l1::",
            "input:3: label 'l1' already defined on line 3",
        ),
        (
            "::a::\nx=1\n::a::",
            "input:3: label 'a' already defined on line 1",
        ),
        (
            "::a:: ;\n;\n::b::\n;\n::a::\n;\nx = 1",
            "input:6: label 'a' already defined on line 5",
        ),
        (
            "do goto a end",
            "input:1: no visible label 'a' for <goto> at line 1",
        ),
        (
            "local function f()\n goto b\nend",
            "input:3: no visible label 'b' for <goto> at line 2",
        ),
        (
            "function g()\n  goto x\nend\n::x::",
            "input:3: no visible label 'x' for <goto> at line 2",
        ),
        (
            "goto a; local x = 1; do ::a:: end",
            "input:1: no visible label 'a' for <goto> at line 1",
        ),
        (
            "do local x; goto a end do ::a:: end",
            "input:1: no visible label 'a' for <goto> at line 1",
        ),
        (
            "goto a; local x; ::a:: print(x)",
            "input:1: <goto a> at line 1 jumps into the scope of 'x'",
        ),
        (
            "goto a\nlocal x <const> = 1\n::a:: print(x)",
            "input:3: <goto a> at line 1 jumps into the scope of 'x'",
        ),
        (
            "repeat goto c; local y = 1; ::c:: until y",
            "input:1: <goto c> at line 1 jumps into the scope of 'y'",
        ),
        (
            "goto l; local a; ::l:: ::m:: x = 1",
            "input:1: <goto l> at line 1 jumps into the scope of 'a'",
        ),
        (
            "do\n goto l\n local a\n ::l::\n x = 1\nend",
            "input:5: <goto l> at line 2 jumps into the scope of 'a'",
        ),
        (
            "if x then goto l end\nlocal a\n::l::\nprint(a)",
            "input:4: <goto l> at line 1 jumps into the scope of 'a'",
        ),
        (
            "for i = 1, 2 do\n goto l\n local z\n ::l:: x = z\nend",
            "input:4: <goto l> at line 2 jumps into the scope of 'z'",
        ),
        (
            "local t = {}\nfor k, v in t do\n goto l\n local z\n ::l:: x = z\n end",
            "input:5: <goto l> at line 3 jumps into the scope of 'z'",
        ),
        (
            "repeat local a = 1 if a then goto e end local b = 2 ::e:: until a",
            "input:1: <goto e> at line 1 jumps into the scope of 'b'",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source), expected, "{source}");
    }
    let error = compiled("goto a\nlocal x\n::a:: f()").expect_err("the goto enters a scope");
    assert_eq!(
        error.kind,
        ErrorKind::JumpIntoScope {
            label: b"a".to_vec(),
            line: 1,
            name: b"x".to_vec()
        }
    );
    // The error is at the label's name in the `goto`, and is near nothing.
    assert_eq!((error.span.start, error.span.end), (5, 6));
    assert_eq!(error.near, None);
    let error = compiled("::b::\n::b::").expect_err("the label is defined twice");
    assert_eq!(
        error.kind,
        ErrorKind::LabelAlreadyDefined {
            name: b"b".to_vec(),
            line: 2
        }
    );
    assert_eq!((error.span.start, error.span.end), (2, 3));
    let error = compiled("goto c").expect_err("the label is missing");
    assert_eq!(
        error.kind,
        ErrorKind::NoVisibleLabel {
            name: b"c".to_vec(),
            line: 1
        }
    );
}

/// This crate's folder, as `CARGO_MANIFEST_DIR` names it when the test runs. Cargo sets the
/// variable then, and so does `cargo xtask test` on a device, where the folder that Cargo fixed
/// when it compiled the test doesn't exist.
fn crate_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::path::PathBuf::from,
    )
}

#[test]
fn every_conformance_script_compiles_to_prototypes_that_pass_the_checks() {
    // Each prototype compiled from the conformance scripts passes the checks and the verifier,
    // and a precompiled chunk carries it unchanged.
    let folder = crate_folder().join("../../tests/conformance");
    let mut scripts: Vec<_> = std::fs::read_dir(folder)
        .expect("the conformance folder exists")
        .map(|entry| entry.expect("the folder lists").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "lua"))
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 4, "{scripts:?}");
    for script in scripts {
        let source = std::fs::read_to_string(&script).expect("the script reads");
        prototype(&source);
    }
}

// Limits.

/// Returns the numbers or the names with `prefix` from `first` to `last`, joined by commas.
fn sequence(prefix: &str, first: usize, last: usize) -> String {
    let parts: Vec<String> = (first..=last).map(|at| format!("{prefix}{at}")).collect();
    parts.join(", ")
}

#[test]
fn each_limit_is_puc_rio_s_error_near_the_token_puc_rio_names() {
    // The messages PUC-Rio Lua 5.5.1 printed for the same sources on 2026-12-01.
    let cases = [
        (
            format!("f({})", sequence("", 1, 300)),
            "input:1: too many registers (limit is 255) in main function near '256'",
        ),
        (
            format!("f({})", sequence("", 1, 255)),
            "input:1: too many registers (limit is 255) in main function near <eof>",
        ),
        (
            format!("local a = {}", sequence("", 1, 260)),
            "input:1: too many registers (limit is 255) in main function near '257'",
        ),
        (
            format!(
                "local x = 1\nlocal function g()\n  f({})\nend",
                sequence("", 1, 300)
            ),
            "input:3: too many registers (limit is 255) in function at line 2 near '256'",
        ),
        (
            format!("local {}", sequence("a", 1, 201)),
            "input:1: too many local variables (limit is 200) in main function near <eof>",
        ),
        (
            format!("local {} = 1", sequence("a", 1, 201)),
            "input:1: too many local variables (limit is 200) in main function near <eof>",
        ),
        (
            format!("local function f({}) end", sequence("a", 1, 201)),
            "input:1: too many local variables (limit is 200) in function at line 1 near ')'",
        ),
        (
            format!("local function f({}, ...) end", sequence("a", 1, 200)),
            "input:1: too many local variables (limit is 200) in function at line 1 near ')'",
        ),
        (
            format!("local {}\nlocal function f() end", sequence("a", 1, 200)),
            "input:2: too many local variables (limit is 200) in main function near '('",
        ),
        (
            format!("return {}", sequence("", 1, 255)),
            "input:1: too many returns (limit is 255) in main function near <eof>",
        ),
        (
            format!(
                "local x = function()\n  return {}\nend",
                sequence("", 1, 255)
            ),
            "input:3: too many returns (limit is 255) in function at line 1 near 'end'",
        ),
        (
            format!("local {} = f()", sequence("a", 1, 255)),
            "input:1: too many multiple results (limit is 255) in main function near <eof>",
        ),
    ];
    for (source, expected) in &cases {
        assert_eq!(message(source), *expected, "{source}");
    }
    // One short of each limit compiles. No source is one short of the limit on multiple results:
    // the limit on local variables comes first.
    for source in [
        format!("f({})", sequence("", 1, 254)),
        format!("local {}", sequence("a", 1, 200)),
        format!("return {}", sequence("", 1, 254)),
    ] {
        assert!(compiled(&source).is_ok(), "{source}");
    }
    let error = compiled(&cases[0].0).expect_err("too many registers");
    assert_eq!(
        error.kind,
        ErrorKind::TooMany {
            limit: Limit::Registers,
            line_defined: 0
        }
    );
}

#[test]
fn function_wide_locals_and_a_named_vararg_table_count_toward_the_200_local_variables() {
    // Lunaferra's own: the error is near the token after the 201st local's first assignment.
    let assignments: Vec<String> = (1..=201).map(|at| format!("a{at} = 1")).collect();
    assert_eq!(
        message(&assignments.join("\n")),
        "input:201: too many local variables (limit is 200) in main function near '='"
    );
    assert_eq!(
        message(&format!(
            "local function f({}, ...args) end",
            sequence("a", 1, 200)
        )),
        "input:1: too many local variables (limit is 200) in function at line 1 near ')'"
    );
    // The register that keeps the running closure isn't a local variable.
    let locals: Vec<String> = (1..=199).map(|at| format!("a{at} = 1")).collect();
    assert!(
        compiled(&format!(
            "function f(p) {} return function() return f end end",
            locals.join(" ")
        ))
        .is_ok()
    );
}

// Lines.

#[test]
fn each_instruction_takes_the_line_puc_rio_gives_it() {
    let p = prototype("local a, b = ...\nlocal c = a\n+\nb\nf(\na\n)\nreturn -\na");
    let lines: Vec<(String, u32)> = listing(&p)
        .into_iter()
        .zip(p.debug.lines.iter().copied())
        .collect();
    let expected = [
        ("Vararg 0 3", 1),
        // An operator's line is its own.
        ("Add 2 0 1", 3),
        ("GetTabUp 3 0 0", 5),
        ("Move 4 0", 6),
        // A call's line is the line of its arguments' `(`.
        ("Call 3 2 1", 5),
        ("Unm 3 0", 8),
        ("Return1 3", 9),
        // The last return is on the line of the last token.
        ("Return0", 9),
    ];
    let expected: Vec<(String, u32)> = expected
        .iter()
        .map(|&(line, number)| (String::from(line), number))
        .collect();
    assert_eq!(lines, expected);
    // A closure is made on the line of its `end`, a function statement's store is on the line of
    // its `function` keyword, and the body's last return is on the line of its `end`.
    let p = prototype("local t = {}\nfunction\nt.f()\nend");
    assert_eq!(p.debug.lines, [1, 4, 2, 4]);
    assert_eq!(p.children[0].debug.lines, [4]);
    // A global function's checks are on the line of its `global` keyword.
    let p = prototype("global\nfunction\nh() end");
    assert_eq!(
        listing(&p)[..4],
        [
            "Closure 0 0",
            "GetTabUp 1 0 0",
            "CheckGlobal 1 1",
            "SetTabUp 0 0 0"
        ]
    );
    assert_eq!(p.debug.lines[..4], [3, 1, 1, 1]);
    // An empty chunk's return is on line 1.
    assert_eq!(prototype("").debug.lines, [1]);
}

#[test]
fn each_function_records_the_lines_it_starts_and_ends_on_as_puc_rio_does() {
    // PUC-Rio Lua 5.5.1's `debug.getinfo` gave these `linedefined` and `lastlinedefined` for the
    // same source on 2026-12-10: a function statement starts on its `function` keyword, and a
    // local function and an anonymous one on the `(` of their parameters.
    let p = prototype(
        "local t = {}\nfunction\nt.f\n(\n)\nend\nlocal function\ng\n(\n)\n\nend\nlocal h = function\n(\n) end",
    );
    let lines: Vec<(u32, u32)> = p
        .children
        .iter()
        .map(|child| (child.debug.line_defined, child.debug.last_line_defined))
        .collect();
    assert_eq!(lines, [(2, 6), (9, 12), (14, 15)]);
    // A main chunk has neither.
    assert_eq!((p.debug.line_defined, p.debug.last_line_defined), (0, 0));
}

// Spans.

/// Returns each instruction of `prototype`'s code beside the text of `source` that its span
/// covers.
fn spans<'a>(prototype: &Prototype, source: &'a str) -> Vec<(String, &'a str)> {
    let text = |span: &ByteRange| {
        let start = usize::try_from(span.start).expect("a span's start fits in a usize");
        let end = usize::try_from(span.end).expect("a span's end fits in a usize");
        &source[start..end]
    };
    listing(prototype)
        .into_iter()
        .zip(prototype.debug.spans.iter().map(text))
        .collect()
}

/// Returns `pairs` as [`spans`] gives them.
fn owned<'a>(pairs: &[(&str, &'a str)]) -> Vec<(String, &'a str)> {
    pairs
        .iter()
        .map(|&(instruction, text)| (String::from(instruction), text))
        .collect()
}

#[test]
fn an_expression_s_code_takes_its_span_and_an_operator_s_the_whole_operation() {
    let source = "local x = a.b + c\npirnt(\"hi\")\nreturn t[i] < 2";
    assert_eq!(
        spans(&prototype(source), source),
        owned(&[
            // A read takes the span of what it reads, however late it is emitted.
            ("GetTabUp 0 0 0", "a"),
            ("GetField 0 0 1", "a.b"),
            ("GetTabUp 1 0 2", "c"),
            ("Add 0 0 1", "a.b + c"),
            ("GetTabUp 1 0 3", "pirnt"),
            ("LoadK 2 4", "\"hi\""),
            ("Call 1 2 1", "pirnt(\"hi\")"),
            ("GetTabUp 1 0 5", "t"),
            ("GetTabUp 2 0 6", "i"),
            ("GetTable 1 1 2", "t[i]"),
            // A comparison's jumps and the code that makes its value take its span.
            ("LtI 1 2 true", "t[i] < 2"),
            ("Jmp 1", "t[i] < 2"),
            ("LFalseSkip 1", "t[i] < 2"),
            ("LoadTrue 1", "t[i] < 2"),
            ("Return1 1", "return t[i] < 2"),
            // The chunk's last return is at the end of the source.
            ("Return0", ""),
        ])
    );
}

#[test]
fn stores_methods_tests_and_jumps_take_the_part_of_the_statement_they_run() {
    let source = "local t = {}\nt.x, t[1] = f(), -t\nobj:draw(1)\n\
                  if a and not b then t = 1 elseif c then t = 2 else t = 3 end";
    assert_eq!(
        spans(&prototype(source), source),
        owned(&[
            ("NewTable 0 0 0", "{}"),
            ("GetTabUp 1 0 1", "f"),
            ("Call 1 1 2", "f()"),
            ("Unm 2 0", "-t"),
            // A store takes the span of its target.
            ("SetI 0 1 2", "t[1]"),
            ("SetField 0 0 1", "t.x"),
            ("GetTabUp 1 0 2", "obj"),
            ("Method 1 1 3", "obj:draw"),
            ("LoadI 3 1", "1"),
            ("Call 1 3 1", "obj:draw(1)"),
            // A test takes the span of what it tests, a `not` included.
            ("GetTabUp 1 0 4", "a"),
            ("Test 1 false", "a"),
            ("Jmp 5", "a"),
            ("GetTabUp 1 0 5", "b"),
            ("Test 1 true", "not b"),
            ("Jmp 2", "not b"),
            ("LoadI 0 1", "1"),
            // A jump past the other branches takes the span of the keyword where it is.
            ("Jmp 6", "elseif"),
            ("GetTabUp 1 0 6", "c"),
            ("Test 1 false", "c"),
            ("Jmp 2", "c"),
            ("LoadI 0 2", "2"),
            ("Jmp 1", "else"),
            ("LoadI 0 3", "3"),
            ("Return0", ""),
        ])
    );
}

#[test]
fn loops_constructors_f_strings_and_conditionals_take_their_own_spans() {
    let source = "for i = 1, n do print(i) end\nfor k, v in pairs(t) do end\n\
                  local s = f'{a}-{b!r}'\nlocal l = [1, 2, ...]\nreturn x if c else y";
    assert_eq!(
        spans(&prototype(source), source),
        owned(&[
            ("LoadI 0 1", "1"),
            ("GetTabUp 1 0 0", "n"),
            // A loop's own code, its default step included, takes the span of its header.
            ("LoadI 2 1", "for i = 1, n"),
            ("ForPrep 0 3", "for i = 1, n"),
            ("GetTabUp 3 0 1", "print"),
            ("Move 4 2", "i"),
            ("Call 3 2 1", "print(i)"),
            ("ForLoop 0 4", "for i = 1, n"),
            ("GetTabUp 0 0 2", "pairs"),
            ("GetTabUp 1 0 3", "t"),
            ("Call 0 2 5", "pairs(t)"),
            ("TForPrep 0 0", "for k, v in pairs(t)"),
            ("TForCall 0 2", "for k, v in pairs(t)"),
            ("TForLoop 0 2", "for k, v in pairs(t)"),
            // A block's `CLOSE` takes the span of the token that ends it.
            ("Close 0", "end"),
            ("GetTabUp 0 0 4", "a"),
            // A field's conversion takes the field's span: the `JOIN` that writes a field another
            // field follows (ADR-0061), and `REPR`. An f-string's text and its own `JOIN` take
            // its span.
            ("Join 0 1", "a"),
            ("LoadK 1 5", "f'{a}-{b!r}'"),
            ("GetTabUp 2 0 6", "b"),
            ("Repr 2 2", "b"),
            ("Join 0 3", "f'{a}-{b!r}'"),
            ("NewList 1 2", "[1, 2, ...]"),
            ("LoadI 2 1", "1"),
            ("LoadI 3 2", "2"),
            ("Vararg 4 0", "..."),
            ("Append 1 0", "[1, 2, ...]"),
            ("GetTabUp 2 0 7", "c"),
            ("Test 2 false", "c"),
            ("Jmp 2", "c"),
            ("GetTabUp 2 0 8", "x"),
            ("Jmp 1", "x if c else y"),
            ("GetTabUp 2 0 9", "y"),
            ("Return1 2", "return x if c else y"),
            ("Return0", ""),
        ])
    );
}

#[test]
fn functions_their_names_checks_and_closes_take_their_own_spans() {
    let source = "function m.a.b(self) return self.x end\n\
                  local function g(...) count = count + 1 return 1 < x <= 3 end\n\
                  while x do local y <close> = z break end";
    let p = prototype(source);
    assert_eq!(
        spans(&p, source),
        owned(&[
            ("GetTabUp 0 0 0", "m"),
            ("GetField 0 0 1", "m.a"),
            // A closure takes the span of the statement or the expression that makes it, and a
            // function statement's store the span of its name.
            ("Closure 1 0", "function m.a.b(self) return self.x end"),
            ("SetField 0 2 1", "m.a.b"),
            (
                "Closure 0 1",
                "local function g(...) count = count + 1 return 1 < x <= 3 end"
            ),
            ("GetTabUp 1 0 3", "x"),
            ("Test 1 false", "x"),
            ("Jmp 6", "x"),
            ("GetTabUp 1 0 4", "z"),
            // A `<close>` variable's mark takes the span of its name, and a `break` its own.
            ("Tbc 1", "y"),
            ("Close 1", "break"),
            ("Jmp 2", "break"),
            ("Close 1", "end"),
            ("Jmp -9", "end"),
            ("Return0", ""),
        ])
    );
    assert_eq!(
        spans(&p.children[0], source),
        owned(&[
            ("GetField 1 0 0", "self.x"),
            ("Return1 1", "return self.x"),
            // A function's last return takes the span of its `end`.
            ("Return0", "end"),
        ])
    );
    assert_eq!(
        spans(&p.children[1], source),
        owned(&[
            // The code that starts a function takes the function's span, from its `(`.
            (
                "Unassign 1 1",
                "(...) count = count + 1 return 1 < x <= 3 end"
            ),
            // A check of a local takes the span of its name.
            ("CheckAssigned 1 1", "count"),
            ("AddI 1 1 1", "count + 1"),
            ("GetTabUp 2 0 1", "x"),
            // Each comparison of a chain takes its own span, and the chain's value the whole
            // chain's.
            ("GtI 2 1 false", "1 < x"),
            ("Jmp 2", "1 < x"),
            ("LeI 2 3 true", "x <= 3"),
            ("Jmp 1", "x <= 3"),
            ("LFalseSkip 2", "1 < x <= 3"),
            ("LoadTrue 2", "1 < x <= 3"),
            ("Return1 2", "return 1 < x <= 3"),
            ("Return0", "end"),
        ])
    );
}

#[test]
fn a_for_loop_s_state_counts_toward_the_200_local_variables_as_puc_rio_s_does() {
    // The messages PUC-Rio Lua 5.5.1's `load` gave for the same sources on 2026-12-01. A numeric
    // loop's state counts as two locals and a generic loop's as three, as in PUC-Rio.
    let cases = [
        (
            197,
            "for i = 0, 1 do local z end",
            "input:2: too many local variables (limit is 200) in main function near 'end'",
        ),
        (
            198,
            "for i = 0, 1 do\nend",
            "input:3: too many local variables (limit is 200) in main function near 'end'",
        ),
        (
            199,
            "for i = 0, 1\ndo end",
            "input:3: too many local variables (limit is 200) in main function near 'do'",
        ),
        (
            197,
            "for k, v in x do\nend",
            "input:3: too many local variables (limit is 200) in main function near 'end'",
        ),
        (
            198,
            "for k in x\ndo end",
            "input:3: too many local variables (limit is 200) in main function near 'do'",
        ),
        (
            195,
            "for k, v, w in x do local y end",
            "input:2: too many local variables (limit is 200) in main function near 'local'",
        ),
    ];
    for (count, rest, expected) in cases {
        let source = format!("local {}\n{rest}", sequence("a", 1, count));
        assert_eq!(message(&source), expected, "{rest}");
    }
    prototype(&format!(
        "local {}\nfor k in x do end",
        sequence("a", 1, 196)
    ));
}

#[test]
fn nested_numeric_for_loops_reach_the_200_local_variables_at_puc_rio_s_67th_loop() {
    // Each numeric loop takes three registers, as in PUC-Rio Lua 5.5.1, whose `luac` gave the
    // same frame and the same message for the same sources on 2026-12-01.
    let nested = |depth: usize| {
        format!(
            "{}f() {}",
            "for i = 0, 1 do\n".repeat(depth),
            "end ".repeat(depth)
        )
    };
    // 66 loops take registers 0 to 197, and the call takes 198.
    let p = prototype(&nested(66));
    assert_eq!(p.max_registers, 199);
    let error = compiled(&nested(67)).expect_err("the loops need 201 local variables");
    assert_eq!(
        error.kind,
        ErrorKind::TooMany {
            limit: Limit::LocalVariables,
            line_defined: 0
        }
    );
    assert_eq!(
        message(&nested(67)),
        "input:68: too many local variables (limit is 200) in main function near 'f'"
    );
}

#[test]
fn a_loop_body_longer_than_a_loop_instruction_reaches_is_too_long() {
    // A `FORLOOP` jumps back over its body and itself, and a `TFORLOOP` over its `TFORCALL` too,
    // at most 65,535 instructions. Each `x = 1` is one instruction.
    let numeric =
        |count: usize| format!("local x\nfor i = 0, 1 do\n{}end", "x = 1\n".repeat(count));
    let generic = |count: usize| format!("local x\nfor k in x do\n{}end", "x = 1\n".repeat(count));
    let p = prototype(&numeric(65_534));
    // `LOADNIL`, the three values, then the `FORPREP`.
    assert!(matches!(
        decoded(&p)[4],
        Instruction::ForPrep {
            base: 1,
            skip: 65_534
        }
    ));
    prototype(&generic(65_533));
    assert_eq!(
        message(&numeric(65_535)),
        "input:65538: control structure too long near 'end'"
    );
    let error = compiled(&generic(65_534)).expect_err("the loop is too long");
    assert_eq!(error.kind, ErrorKind::ControlStructureTooLong);
    assert_eq!(error.line, 65_537);
}

// Hostile input.

#[test]
fn chains_of_100_000_operators_fields_calls_and_logic_compile_without_recursion() {
    for (unit, end) in [
        ("a + ", "b"),
        ("a.", "b"),
        ("a().", "b"),
        ("a and ", "b"),
        ("a or ", "b"),
        ("a < ", "b"),
    ] {
        let source = format!("return {}{end}", unit.repeat(100_000));
        let p = prototype(&source);
        let registers = if matches!(unit, "a + " | "a < ") {
            2
        } else {
            1
        };
        assert_eq!(p.max_registers, registers, "{unit}");
    }
}

/// Compiles `small` five times and `large` once, on a thread of its own, and returns `large`'s
/// prototype. It panics once `large` has taken 64 times the shortest time for `small`.
///
/// Each test gives `large` 16 times as many of a construct as `small`. A compiler linear in their
/// number takes about 16 times as long for `large`, and a quadratic one 256 times. The bound of 64
/// is four times the first and a quarter of the second. On the x86-64 Linux development machine,
/// `large` took 14 to 26 times as long, in a debug build and under `cargo xtask coverage`, alone
/// and beside the other tests.
///
/// A bound relative to `small` holds on a machine of any speed. The fixed limit of 30 s that it
/// replaced left about 1.7 times room under coverage on that machine, and failed there once. The
/// shortest of five runs leaves out a run that other tests slowed. The deadline makes a quadratic
/// step fail in about a minute instead of running for hours.
fn prototype_in_proportional_time(small: &str, large: String) -> Prototype {
    let shortest = (0..5)
        .map(|_| {
            let start = Instant::now();
            let prototype = prototype(small);
            let time = start.elapsed();
            drop(prototype);
            time
        })
        .min()
        .expect("five runs");
    let (sender, receiver) = mpsc::channel();
    // The thread may still run when the test fails; the process ends it when it exits. The box
    // keeps the error that a failed send returns small.
    thread::spawn(move || sender.send(Box::new(prototype(&large))));
    match receiver.recv_timeout(shortest * 64) {
        Ok(prototype) => *prototype,
        Err(RecvTimeoutError::Timeout) => panic!(
            "{shortest:?} for the small source, and more than {:?} for the large one",
            shortest * 64
        ),
        Err(RecvTimeoutError::Disconnected) => {
            panic!("compiling the large source panicked, as the message above says")
        }
    }
}

#[test]
fn a_long_chain_of_and_joins_its_jumps_in_time_in_proportion_to_its_length() {
    // Appending each jump at the end of a list that grows, as PUC-Rio does, would take five
    // billion steps for these 100,000 jumps.
    let chain = |count: usize| format!("local a = ... return {}a", "a and ".repeat(count));
    let p = prototype_in_proportional_time(&chain(6_250), chain(100_000));
    assert_eq!(listing(&p).len(), 200_004);
}

#[test]
fn a_hundred_thousand_labels_and_gotos_compile_in_time_in_proportion_to_their_number() {
    // Searching the visible labels for each label and each `goto`, as PUC-Rio does, would take
    // ten billion steps for these.
    let source = |count: usize| {
        let labels: String = (0..count).map(|at| format!("::l{at}:: ")).collect();
        let gotos: String = (0..count).map(|at| format!("goto l{at} ")).collect();
        format!("{labels}{gotos}")
    };
    let p = prototype_in_proportional_time(&source(6_250), source(100_000));
    assert_eq!(p.code.len(), 200_001);
    // The last `goto` jumps back to the first label.
    assert_eq!(listing(&p)[199_998], "Jmp -199999");
}

/// Returns the source that starts with `prefix` and nests `open` and `close` around `middle` as
/// deep as the parser accepts, at most `deepest` times, and how deep that is.
fn deepest(prefix: &str, open: &str, middle: &str, close: &str, deepest: usize) -> (String, usize) {
    (0..=deepest)
        .rev()
        .map(|depth| {
            (
                format!(
                    "{prefix}{}{middle}{}",
                    open.repeat(depth),
                    close.repeat(depth)
                ),
                depth,
            )
        })
        .find(|(source, _)| {
            let bytes = source.as_bytes();
            lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).is_ok_and(|lexed| {
                CompactTree::build(
                    bytes,
                    &lexed,
                    &parse(bytes, &lexed).expect("the source reads within the budget"),
                )
                .is_ok()
            })
        })
        .expect("a source with no nesting parses")
}

/// Checks that each construct nested as deep as the parser accepts compiles.
fn compile_each_construct_at_the_parser_s_limit() {
    for (prefix, open, middle, close, limit) in [
        ("", "do ", "x = y ", "end ", 195),
        ("", "function f() ", "x = y ", "end ", 195),
        ("", "return function() ", "return x ", "end ", 97),
        ("", "local function f() ", "return x ", "end ", 195),
        ("", "x = f(function() ", "x = y ", "end) ", 65),
        ("x = ", "{ ", "x", "} ", 195),
        ("x = ", "[ ", "x", "] ", 195),
        ("x = ", "(", "y", ") ", 195),
        ("x = ", "- ", "y", "", 195),
        ("x = ", "y + (", "y", ") ", 97),
        ("x = ", "y if (", "y", ") else z ", 195),
        ("x = ", "f'{", "y", "}' ", 195),
    ] {
        let (source, depth) = deepest(prefix, open, middle, close, 197);
        assert_eq!(depth, limit, "{open}");
        assert!(compiled(&source).is_ok(), "{open}");
    }
}

/// Checks that each statement that controls flow, nested as deep as the parser accepts, compiles,
/// or, for loops, which need more registers than a function has at that depth, is an error.
fn compile_each_statement_at_the_parser_s_limit() {
    for (open, middle, close) in [
        ("if x then ", "x = y ", "end "),
        ("if x then else ", "x = y ", "end "),
        ("while x do ", "x = y ", "end "),
        ("repeat ", "x = y ", "until x "),
        ("do goto a ", "x = y ", "end ::a:: "),
    ] {
        let (source, depth) = deepest("", open, middle, close, 197);
        assert_eq!(depth, 195, "{open}");
        assert!(compiled(&source).is_ok(), "{open}");
    }
    for open in ["for i = 0, 1 do ", "for k in x do "] {
        let (source, depth) = deepest("", open, "f() ", "end ", 197);
        assert_eq!(depth, 196, "{open}");
        let error = compiled(&source).expect_err("the loops need too many local variables");
        assert_eq!(
            error.kind,
            ErrorKind::TooMany {
                limit: Limit::LocalVariables,
                line_defined: 0
            },
            "{open}"
        );
    }
}

#[test]
fn nesting_at_the_parser_s_limit_compiles() {
    compile_each_construct_at_the_parser_s_limit();
}

#[test]
fn nesting_at_the_parser_s_limit_compiles_on_a_thread_with_a_256_kb_stack() {
    // Mobile threads and browsers give smaller stacks than desktop threads, so the compiler must
    // fit one that size at the nesting limit (ADR-0028). A stack that overflows ends the test
    // process.
    let thread = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(compile_each_construct_at_the_parser_s_limit)
        .expect("a thread starts");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn statements_nested_at_the_parser_s_limit_compile() {
    compile_each_statement_at_the_parser_s_limit();
}

#[test]
fn statements_nested_at_the_parser_s_limit_compile_on_a_thread_with_a_256_kb_stack() {
    let thread = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(compile_each_statement_at_the_parser_s_limit)
        .expect("a thread starts");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

// More shapes.

#[test]
fn a_temporary_with_jumps_takes_its_value_in_its_own_register() {
    assert_eq!(
        code("return f() or g()"),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 2",
            "Test 0 true",
            "Jmp 2",
            "GetTabUp 0 0 1",
            "Call 0 1 2",
            "Return1 0",
            "Return0"
        ]
    );
    // A comparison before `or` jumps to the code that loads `true`.
    assert_eq!(
        code("local a, b, c = ... return (a < b) or c"),
        [
            "Vararg 0 4",
            "Lt 0 1 true",
            "Jmp 3",
            "Move 3 2",
            "Jmp 2",
            "LFalseSkip 3",
            "LoadTrue 3",
            "Return1 3",
            "Return0"
        ]
    );
}

#[test]
fn loads_of_nil_into_registers_apart_stay_apart() {
    assert_eq!(
        code("local a, b, c = ... c, a = nil, nil"),
        [
            "Vararg 0 4",
            "LoadNil 3 1",
            "LoadNil 0 1",
            "Move 2 3",
            "Return0"
        ]
    );
}

#[test]
fn two_lists_of_jumps_join_into_one_that_every_jump_leaves_by() {
    assert_eq!(
        code("local a, b, c, d, e = ... return (a and b) and ((c and d) and e)"),
        [
            "Vararg 0 6",
            "TestSet 5 0 false",
            "Jmp 7",
            "TestSet 5 1 false",
            "Jmp 5",
            "TestSet 5 2 false",
            "Jmp 3",
            "TestSet 5 3 false",
            "Jmp 1",
            "Move 5 4",
            "Return1 5",
            "Return0"
        ]
    );
}

#[test]
fn a_jump_to_a_jump_goes_straight_to_the_final_target() {
    // The inner conditional's jump past its second value lands on the outer one's, and goes to
    // the `Return1` instead.
    assert_eq!(
        code("local a, b, c, d, e = ... return (a if b else c) if d else e"),
        [
            "Vararg 0 6",
            "Test 3 false",
            "Jmp 6",
            "Test 1 false",
            "Jmp 2",
            "Move 5 0",
            "Jmp 3",
            "Move 5 2",
            "Jmp 1",
            "Move 5 4",
            "Return1 5",
            "Return0"
        ]
    );
}

#[test]
fn the_names_before_a_constant_local_take_their_values_in_order() {
    assert_eq!(
        code("local a, b <const> = f(), 10 return a, b"),
        [
            "GetTabUp 0 0 0",
            "Call 0 1 2",
            "Move 1 0",
            "LoadI 2 10",
            "Return 1 3",
            "Return0"
        ]
    );
    // They count toward the 200 local variables.
    let names = sequence("a", 1, 201);
    let values = vec!["1"; 201].join(", ");
    assert_eq!(
        message(&format!("local {names}, z <const> = {values}, 5")),
        "input:1: too many local variables (limit is 200) in main function near <eof>"
    );
}

#[test]
fn a_break_in_a_tree_built_without_the_parser_s_error_is_an_error_at_the_end_of_its_function() {
    // The parser reports a `break` outside a loop, but the events of such a source without their
    // error build a tree, which must compile without a panic.
    let source = b"x = 1\nbreak\nx = 2";
    let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())
        .expect("the source lexes");
    let events: Vec<Event> = parse(source, &lexed)
        .expect("the source reads within the budget")
        .into_iter()
        .filter(|event| !matches!(event, Event::Error(_)))
        .collect();
    let tree = CompactTree::build(source, &lexed, &events).expect("the events build a tree");
    let error = compile(source, &lexed, &tree).expect_err("a `break` needs a loop");
    assert_eq!(error.kind, ErrorKind::BreakOutsideLoop { line: 2 });
    assert_eq!(error.line, 3);
    assert_eq!(error.near, None);
    assert_eq!(error.to_string(), "break outside a loop at line 2");
}

#[test]
fn the_prompt_s_top_level_stores_what_it_assigns_in_globals() {
    // At the prompt, `x` is a field of `_ENV`, as if `global *` covered the main function, while
    // `f` keeps `y` in a register of its own.
    let source = "x = 1 function f() y = x return y end";
    let lexed = lex(
        source.as_bytes(),
        SourceId::new(0),
        Origin::String,
        &Limits::default(),
    )
    .expect("the source lexes");
    let events = parse(source.as_bytes(), &lexed).expect("the source reads within the budget");
    let tree = CompactTree::build(source.as_bytes(), &lexed, &events).expect("the source parses");
    let p = compile_with(source.as_bytes(), &lexed, &tree, TopLevel::Globals)
        .expect("the source compiles");
    check(&p);
    check_spans(&p, source.len());
    assert_eq!(verify(&p), Ok(()));
    assert_eq!(
        listing(&p),
        [
            "LoadI 0 1",
            "SetTabUp 0 0 0",
            "Closure 0 0",
            "SetTabUp 0 1 0",
            "Return0"
        ]
    );
    assert_eq!(
        listing(&p.children[0]),
        ["Unassign 0 1", "GetTabUp 0 0 0", "Return1 0", "Return0"]
    );
    // In a file, the same source keeps `x` and `f` in registers of the main function.
    assert_eq!(
        code(source),
        [
            "Unassign 0 2",
            "LoadI 0 1",
            "Closure 2 0",
            "Move 1 2",
            "Return0"
        ]
    );
}
