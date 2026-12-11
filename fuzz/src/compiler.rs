//! The `compiler` target, which checks the code that `lunaferra-compiler` emits for each input
//! with no syntax error: that every prototype follows the rules of the verifier in the [bytecode
//! spec], and that the verifier accepts it, and that the VM loads exactly the inputs that compile.
//!
//! The target checks the rules itself, as well as through the verifier, so that a fuzzed input
//! fails on code the VM couldn't run safely even where the verifier would miss it: each word
//! decodes to an instruction; each register an instruction reads or writes is within the frame;
//! each constant, upvalue, and child it names is there, and a constant that names a field or a
//! variable is a string; an `EXTRA` word follows exactly the instructions that take one; each jump
//! lands inside the code and never on an `EXTRA` word; each loop's instructions jump to each other;
//! each test is followed by the `JMP` it skips, and no skip leaves the code; the code ends with a
//! return; each upvalue has a name; each upvalue of a child comes from a register or an upvalue its
//! parent has; and each word has a line, and a span inside the input. `check` in
//! `crates/compiler/tests/generate.rs` checks most of the same rules on the prototypes that the
//! compiler's tests build, which the verifier checks too (ADR-0073).
//!
//! Like the targets in [`syntax`](crate::syntax), this one reads each input under
//! [`Limits::default`](lunaferra_syntax::Limits::default) and fails it through [`check`], so it
//! holds no branch that only a bug could take.
//!
//! [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md#verifier

use lunaferra_bytecode::{self as bytecode, Constant, Instruction, Prototype, UpvalueDesc};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Origin};
use lunaferra_vm::{Error, Value, Vm};

use crate::syntax::{check, length, lexed, parsed};

/// The name of the chunk that the target loads each input as.
const CHUNK: &[u8] = b"=fuzz";

/// Lexes `input` as a string, as `load` reads one, parses it, and compiles it when it has no
/// lexical or syntax error. Checks that each prototype of the code it compiles to follows the
/// verifier's rules, with each word's span inside the input, and that the verifier accepts it;
/// that a compile error's span lies
/// inside the input; and that `Vm::load_text` gives a function for an input that compiles and a
/// syntax error for any other.
pub(crate) fn compiler(input: &[u8]) {
    let Some(lexed) = lexed(input, Origin::String) else {
        return;
    };
    let len = length(input);
    let events = parsed(input, &lexed);
    let compiled = CompactTree::build(input, &lexed, &events)
        .ok()
        .map(|tree| compile(input, &lexed, &tree));
    match &compiled {
        Some(Ok(main)) => {
            verify(main, len);
            let verified = bytecode::verify(main);
            check(
                verified.is_ok(),
                format_args!("the verifier refuses the code: {verified:?}"),
            );
        }
        Some(Err(error)) => check(
            error.span.start <= error.span.end && error.span.end <= len,
            format_args!("the span of {error:?} lies outside the input of {len} bytes"),
        ),
        None => {}
    }
    let compiles = matches!(compiled, Some(Ok(_)));
    let loaded = Vm::with_seed(0).and_then(|mut vm| vm.load_text(input, CHUNK, None));
    check(
        agrees(compiles, &loaded),
        format_args!("`Vm::load_text` gives {loaded:?} for an input that compiles: {compiles}"),
    );
}

/// Whether `loaded`, what `Vm::load_text` gives for an input, agrees with whether the input
/// `compiles`: a function for an input that compiles, and a syntax error for any other.
fn agrees(compiles: bool, loaded: &Result<Value, Error>) -> bool {
    match loaded {
        Ok(value) => compiles && matches!(value, Value::Function(_)),
        Err(error) => !compiles && matches!(error, Error::Syntax(_)),
    }
}

/// Checks `main` and every prototype nested in it against the verifier's rules, for an input of
/// `len` bytes, working from a list of its own instead of recursing.
fn verify(main: &Prototype, len: u32) {
    let mut pending = vec![main];
    while let Some(prototype) = pending.pop() {
        verify_function(prototype, len);
        pending.extend(&prototype.children);
    }
}

/// Checks one prototype: its code, its debug information, and the upvalues of its children, which
/// come from its registers and its own upvalues.
fn verify_function(prototype: &Prototype, len: u32) {
    let code: Vec<Instruction> = prototype
        .code
        .iter()
        .enumerate()
        .map(|(pc, &word)| decoded(pc, word))
        .collect();
    let debug = &prototype.debug;
    check(
        debug.lines.len() == code.len() && debug.spans.len() == code.len(),
        format_args!(
            "the lines and spans don't match the code: words {}, lines {}, spans {}",
            code.len(),
            debug.lines.len(),
            debug.spans.len()
        ),
    );
    for span in &debug.spans {
        check(
            span.start <= span.end && span.end <= len,
            format_args!("{span:?} lies outside the input of {len} bytes"),
        );
    }
    check(
        matches!(
            code.last(),
            Some(Instruction::Return0 | Instruction::Return { .. } | Instruction::Return1 { .. })
        ),
        format_args!("the code ends with {:?}, not a return", code.last()),
    );
    check(
        debug.upvalue_names.len() == prototype.upvalues.len(),
        format_args!(
            "the upvalue names don't match the upvalues: upvalues {}, names {}",
            prototype.upvalues.len(),
            debug.upvalue_names.len()
        ),
    );
    for (pc, &instruction) in code.iter().enumerate() {
        verify_instruction(prototype, &code, pc, instruction);
    }
    for (index, child) in prototype.children.iter().enumerate() {
        for &upvalue in &child.upvalues {
            check(
                captures(prototype, upvalue),
                format_args!("child {index} has the upvalue {upvalue:?}, which its parent lacks"),
            );
        }
    }
}

/// Decodes `word`, the word of code at `pc`, and checks that it is an instruction.
fn decoded(pc: usize, word: u32) -> Instruction {
    let decoded = Instruction::decode(word);
    check(
        decoded.is_ok(),
        format_args!("{pc}: the word {word:#010x} is no instruction: {decoded:?}"),
    );
    // The check fails the input when the word is no instruction, so the fallback never takes its
    // place; it stands in for a branch that only a bug could take.
    decoded.unwrap_or(Instruction::Return0)
}

/// Checks `instruction`, at `pc` in `code`, the code of `prototype`.
fn verify_instruction(
    prototype: &Prototype,
    code: &[Instruction],
    pc: usize,
    instruction: Instruction,
) {
    let frame = prototype.max_registers;
    check(
        frame_end(instruction) <= u32::from(frame),
        format_args!("{pc}: {instruction:?} uses a register past the frame of {frame}"),
    );
    if let Some((index, kind)) = constant(instruction, code.get(pc + 1)) {
        let found = prototype.constants.get(index);
        check(
            found.is_some_and(|constant| kind.holds(constant)),
            format_args!(
                "{pc}: {instruction:?} names constant {index}, {kind:?}, and finds {found:?}"
            ),
        );
    }
    if let Some(upvalue) = upvalue(instruction) {
        check(
            usize::from(upvalue) < prototype.upvalues.len(),
            format_args!(
                "{pc}: {instruction:?} names an upvalue past the {} there are",
                prototype.upvalues.len()
            ),
        );
    }
    if let Instruction::Closure { child, .. } = instruction {
        check(
            usize::from(child) < prototype.children.len(),
            format_args!(
                "{pc}: {instruction:?} names a child past the {} there are",
                prototype.children.len()
            ),
        );
    }
    let before = pc.checked_sub(1).and_then(|before| code.get(before));
    check(
        matches!(instruction, Instruction::Extra { .. }) == before.is_some_and(|&i| takes_extra(i)),
        format_args!("{pc}: {instruction:?} comes after {before:?}"),
    );
    if let Some(offset) = jump(instruction) {
        check(
            at(code, pc, offset).is_some_and(not_extra),
            format_args!("{pc}: {instruction:?} jumps outside the code or onto an EXTRA word"),
        );
    }
    check(
        paired(code, pc, instruction),
        format_args!("{pc}: {instruction:?} doesn't pair with the other instructions of its loop"),
    );
    let test = is_test(instruction);
    let skips = test || matches!(instruction, Instruction::LFalseSkip { .. });
    check(
        !skips || at(code, pc, 1).is_some_and(not_extra),
        format_args!("{pc}: {instruction:?} skips outside the code or onto an EXTRA word"),
    );
    check(
        !test || matches!(code.get(pc + 1), Some(Instruction::Jmp { .. })),
        format_args!(
            "{pc}: {instruction:?} is followed by {:?}, not a JMP",
            code.get(pc + 1)
        ),
    );
}

/// One past the highest register that `instruction` reads or writes, or 0 for none, so the
/// instruction stays in a frame of `max_registers` registers when this is at most that.
///
/// The registers are the ones the bytecode spec's tables give, as `registers` in
/// `crates/compiler/tests/generate.rs` lists them: a count of 0 that means "up to the top" names
/// no register past the first operand, and a call's or a loop's results are left out, apart from
/// the registers a `TFORCALL` may copy its iterator to.
fn frame_end(instruction: Instruction) -> u32 {
    use Instruction as I;
    match instruction {
        I::Move { dst, src }
        | I::Unm { dst, src }
        | I::Plus { dst, src }
        | I::BNot { dst, src }
        | I::Not { dst, src }
        | I::Len { dst, src }
        | I::Repr { dst, src }
        | I::TestSet { dst, src, .. } => past([dst, src]),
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
        | I::VarargPack { dst } => past([dst]),
        I::Vararg { dst, results } => past_range(dst, u32::from(results.saturating_sub(1))),
        I::VarargTab {
            dst,
            table,
            results,
        } => past_range(dst, u32::from(results.saturating_sub(1))).max(past([table])),
        I::LoadNil { first, count } | I::Unassign { first, count } => {
            past_range(first, u32::from(count))
        }
        I::CheckAssigned { src, .. }
        | I::CheckGlobal { src, .. }
        | I::SetUpval { src, .. }
        | I::SetTabUp { src, .. }
        | I::Return1 { src }
        | I::Test { src, .. }
        | I::Tbc { src } => past([src]),
        I::GetTable { dst, table, key } => past([dst, table, key]),
        I::GetI { dst, table, .. } | I::GetField { dst, table, .. } => past([dst, table]),
        I::SetTable { table, key, src } => past([table, key, src]),
        I::SetI { table, src, .. } | I::SetField { table, src, .. } => past([table, src]),
        I::Method { dst, object, .. } => past_range(dst, 2).max(past([object])),
        I::SetList { table, count } => past_range(table, u32::from(count) + 1),
        I::Append { list, count } => past_range(list, u32::from(count) + 1),
        I::Tuple { list } => past([list]),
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
        | I::Shr { dst, lhs, rhs } => past([dst, lhs, rhs]),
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
        | I::AddI { dst, lhs, .. } => past([dst, lhs]),
        I::Format { dst, value, spec } => past([dst, value, spec]),
        I::Join { first, count } => past_range(first, u32::from(count)),
        I::Eq { lhs, rhs, .. }
        | I::Lt { lhs, rhs, .. }
        | I::Le { lhs, rhs, .. }
        | I::In { lhs, rhs, .. }
        | I::Is { lhs, rhs, .. } => past([lhs, rhs]),
        I::EqK { lhs, .. }
        | I::EqI { lhs, .. }
        | I::LtI { lhs, .. }
        | I::LeI { lhs, .. }
        | I::GtI { lhs, .. }
        | I::GeI { lhs, .. } => past([lhs]),
        I::Call { func, args, .. } | I::TailCall { func, args } => {
            past_range(func, u32::from(args.max(1)))
        }
        I::Return { first, values } => past_range(first, u32::from(values.saturating_sub(1))),
        // A numeric loop's state and its variable are in the three registers from `base`, and a
        // generic loop's state and its control value in the four, with its other variables after
        // them. `TFORCALL` calls the iterator in the three registers from the control value's.
        I::ForPrep { base, .. } | I::ForLoop { base, .. } => past_range(base, 3),
        I::TForPrep { base, .. } | I::TForLoop { base, .. } => past_range(base, 4),
        I::TForCall { base, results } => past_range(base, 3 + u32::from(results.max(3))),
        I::Close { first } => past([first]),
        I::Jmp { .. } | I::Return0 | I::Extra { .. } => 0,
    }
}

/// One past the highest of `registers`.
fn past<const N: usize>(registers: [u8; N]) -> u32 {
    registers
        .into_iter()
        .max()
        .map_or(0, |highest| u32::from(highest) + 1)
}

/// One past the last of the `count` registers from `first`, or 0 for none.
fn past_range(first: u8, count: u32) -> u32 {
    if count == 0 {
        0
    } else {
        u32::from(first) + count
    }
}

/// What a constant that an instruction names must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Any constant: a value the instruction loads or works with.
    Any,
    /// A string: the name of a field or a variable.
    String,
}

impl Kind {
    /// Whether `constant` is of this kind.
    fn holds(self, constant: &Constant) -> bool {
        match self {
            Kind::Any => true,
            Kind::String => matches!(constant, Constant::String(_)),
        }
    }
}

/// The constant that `instruction` names, if any: its index, and what it must be. `next` is the
/// word after the instruction, whose `EXTRA` holds the index that a `LOADKX` names. A
/// `CHECKASSIGNED` or `CHECKGLOBAL` whose `Bx` is 0 names none, because the name's index doesn't fit
/// in 16 bits.
fn constant(instruction: Instruction, next: Option<&Instruction>) -> Option<(usize, Kind)> {
    use Instruction as I;
    let (index, kind) = match (instruction, next) {
        (I::LoadK { constant, .. }, _) => (u32::from(constant), Kind::Any),
        (I::LoadKx { .. }, Some(I::Extra { value })) => (value.get(), Kind::Any),
        (
            I::GetTabUp { key, .. }
            | I::GetField { key, .. }
            | I::SetTabUp { key, .. }
            | I::SetField { key, .. }
            | I::Method { key, .. },
            _,
        ) => (u32::from(key), Kind::String),
        (
            I::AddK { constant, .. }
            | I::SubK { constant, .. }
            | I::MulK { constant, .. }
            | I::ModK { constant, .. }
            | I::PowK { constant, .. }
            | I::DivK { constant, .. }
            | I::IDivK { constant, .. }
            | I::BAndK { constant, .. }
            | I::BOrK { constant, .. }
            | I::BXorK { constant, .. }
            | I::ShlK { constant, .. }
            | I::ShrK { constant, .. }
            | I::EqK { constant, .. },
            _,
        ) => (u32::from(constant), Kind::Any),
        (I::CheckAssigned { name, .. } | I::CheckGlobal { name, .. }, _) if name > 0 => {
            (u32::from(name) - 1, Kind::String)
        }
        _ => return None,
    };
    usize::try_from(index).ok().map(|index| (index, kind))
}

/// The upvalue that `instruction` names, if any.
fn upvalue(instruction: Instruction) -> Option<u8> {
    use Instruction as I;
    match instruction {
        I::GetUpval { upvalue, .. }
        | I::SetUpval { upvalue, .. }
        | I::GetTabUp { upvalue, .. }
        | I::SetTabUp { upvalue, .. } => Some(upvalue),
        _ => None,
    }
}

/// Whether an `EXTRA` word follows `instruction`: `LOADKX` and `SETLIST` take one.
fn takes_extra(instruction: Instruction) -> bool {
    matches!(
        instruction,
        Instruction::LoadKx { .. } | Instruction::SetList { .. }
    )
}

/// Whether `instruction` is anything but an `EXTRA` word, so a jump may land on it.
fn not_extra(instruction: Instruction) -> bool {
    !matches!(instruction, Instruction::Extra { .. })
}

/// Whether `instruction` is a test, which skips the `JMP` after it on its condition.
fn is_test(instruction: Instruction) -> bool {
    use Instruction as I;
    matches!(
        instruction,
        I::Eq { .. }
            | I::Lt { .. }
            | I::Le { .. }
            | I::EqK { .. }
            | I::EqI { .. }
            | I::LtI { .. }
            | I::LeI { .. }
            | I::GtI { .. }
            | I::GeI { .. }
            | I::In { .. }
            | I::Is { .. }
            | I::Test { .. }
            | I::TestSet { .. }
    )
}

/// How far `instruction` jumps, counted from the instruction after it, if it jumps: a `JMP`, and
/// each instruction of a loop but `TFORCALL`. A `FORPREP` jumps one past its `FORLOOP` when the
/// loop makes no pass.
fn jump(instruction: Instruction) -> Option<i64> {
    use Instruction as I;
    match instruction {
        I::Jmp { offset } => Some(i64::from(offset.get())),
        I::ForPrep { skip, .. } => Some(i64::from(skip) + 1),
        I::TForPrep { skip, .. } => Some(i64::from(skip)),
        I::ForLoop { back, .. } | I::TForLoop { back, .. } => Some(-i64::from(back)),
        _ => None,
    }
}

/// Whether `instruction`, at `pc` in `code`, pairs with the other instructions of its loop, as the
/// bytecode spec's "Loops" lays them out: a `FORPREP` skips to its `FORLOOP`, which jumps back to
/// the instruction after the `FORPREP`, and a `TFORPREP` jumps to its `TFORCALL`, whose `TFORLOOP`
/// jumps back the same way, each with the same base. Any other instruction pairs with nothing.
fn paired(code: &[Instruction], pc: usize, instruction: Instruction) -> bool {
    use Instruction as I;
    match instruction {
        I::ForPrep { base, skip } => {
            at(code, pc, i64::from(skip))
                == skip.checked_add(1).map(|back| I::ForLoop { base, back })
        }
        I::ForLoop { base, back } => {
            at(code, pc, -i64::from(back) - 1)
                == back.checked_sub(1).map(|skip| I::ForPrep { base, skip })
        }
        I::TForPrep { base, skip } => {
            matches!(
                at(code, pc, i64::from(skip)),
                Some(I::TForCall { base: called, .. }) if called == base
            ) && at(code, pc, i64::from(skip) + 1)
                == skip.checked_add(2).map(|back| I::TForLoop { base, back })
        }
        I::TForLoop { base, back } => {
            at(code, pc, -i64::from(back) - 1)
                == back.checked_sub(2).map(|skip| I::TForPrep { base, skip })
        }
        _ => true,
    }
}

/// The instruction where a jump of `offset` from the instruction at `pc` lands, counted from the
/// instruction after it, or `None` outside `code`.
fn at(code: &[Instruction], pc: usize, offset: i64) -> Option<Instruction> {
    isize::try_from(offset)
        .ok()
        .and_then(|offset| (pc + 1).checked_add_signed(offset))
        .and_then(|target| code.get(target).copied())
}

/// Whether a child's `upvalue` comes from inside `parent`: one of the registers of its frame, or
/// one of its own upvalues.
fn captures(parent: &Prototype, upvalue: UpvalueDesc) -> bool {
    match upvalue {
        UpvalueDesc::Register(register) => register < parent.max_registers,
        UpvalueDesc::Upvalue(index) => usize::from(index) < parent.upvalues.len(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lunaferra_bytecode::{
        ByteRange, Constant, I24, Instruction, Opcode, Prototype, U24, UpvalueDesc,
    };
    use lunaferra_compiler::compile;
    use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
    use lunaferra_testkit::{Source, generate_program};
    use lunaferra_vm::{Error, Value, Vm};

    use super::{agrees, compiler, verify};

    /// Sources that, between them, compile to every opcode but `LOADKX`, which only a function of
    /// more than 65,536 constants needs.
    const SOURCES: [&str; 6] = [
        // Loads, moves, and the operators, each with a register and with a constant on the right.
        "local a, b, s, n, t, u, x = 1, 2.5, 's', nil, true, false, 3.0\n\
         local r = a + b, a - b, a * b, a % b, a ** b, a / b, a // b, a & b, a | b, a ^ b, \
         a << b, a >> b\n\
         local k = a + 1.5, a - 2, a * 3, a % 4, a ** 5, a / 6, a // 7, a & 8, a | 9, a ^ 10, \
         a << 11, a >> 12, a + 1\n\
         local m = -a, +a, ~a, not a, #s\n\
         return r, k, m, n, t, u, x",
        // Tests and jumps, with a comparison kept as a value.
        "local a, b = ...\n\
         if a == b then a = 1 end if a < b then a = 2 end if a <= b then a = 3 end\n\
         if a == 's' then a = 4 end if a == 1 then a = 5 end if a < 1 then a = 6 end\n\
         if a <= 1 then a = 7 end if a > 1 then a = 8 end if a >= 1 then a = 9 end\n\
         if a in b then a = 10 end if a is b then a = 11 end if a then a = 12 end\n\
         local c = a and b\n\
         local d = a < b\n\
         return c, d",
        // Tables, lists, tuples, globals, and methods.
        "local a, i = ...\n\
         local t = {1, 2, x = 3}\n\
         local l = [1, 2]\n\
         local p = (1, 2)\n\
         t[i] = t[a] t[0] = t[1] t.y = t.x\n\
         global g = 1\n\
         t:m(l, p)\n\
         return g",
        // Upvalues, the running function, function-wide locals, varargs, and tail calls.
        "local u = 1\n\
         local function f() nonlocal u u = u + 1 return u end\n\
         local function r(n) if n then return r() end return n, u end\n\
         local function v(...) return ... end\n\
         local function w(...rest) return ... end\n\
         function h() print(z) z = 1 return function() return z end end\n\
         return f, r, v, w",
        // f-strings.
        "local a = ... return f'{a!r} {a:>8} {a}'",
        // Loops, `break`, `<close>` variables, and the cells a loop closes.
        "local t = ...\n\
         for i = 0, 10 do t = i end\n\
         for k, v in t do t = v end\n\
         while t do local q = 1 local function c() return q end break end\n\
         local z <close> = nil\n\
         return t",
    ];

    /// The main prototype of `source`, which compiles.
    fn compiled(source: &str) -> Prototype {
        let bytes = source.as_bytes();
        let lexed = lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).unwrap();
        let tree = CompactTree::build(bytes, &lexed, &parse(bytes, &lexed).unwrap()).unwrap();
        compile(bytes, &lexed, &tree).unwrap()
    }

    /// Adds the opcodes of `prototype`, and of every prototype nested in it, to `found`.
    fn opcodes(prototype: &Prototype, found: &mut BTreeSet<u8>) {
        for &word in &prototype.code {
            found.insert(Instruction::decode(word).unwrap().opcode().byte());
        }
        for child in &prototype.children {
            opcodes(child, found);
        }
    }

    /// A prototype of `code`, with four registers and a line and an empty span for each word.
    fn function(code: &[Instruction]) -> Prototype {
        let mut prototype = Prototype::default();
        prototype.code = code
            .iter()
            .map(|instruction| instruction.encode())
            .collect();
        prototype.max_registers = 4;
        prototype.debug.lines = vec![1; code.len()];
        prototype.debug.spans = vec![ByteRange::default(); code.len()];
        prototype
    }

    /// An `EXTRA` word that holds `value`.
    fn extra(value: u32) -> Instruction {
        Instruction::Extra {
            value: U24::new(value).unwrap(),
        }
    }

    /// A `JMP` of `offset`.
    fn jmp(offset: i32) -> Instruction {
        Instruction::Jmp {
            offset: I24::new(offset).unwrap(),
        }
    }

    /// A string constant.
    fn string(text: &str) -> Constant {
        Constant::String(Box::from(text.as_bytes()))
    }

    #[test]
    fn sources_that_compile_to_every_opcode_but_loadkx_pass() {
        let mut found = BTreeSet::new();
        for source in SOURCES {
            opcodes(&compiled(source), &mut found);
            compiler(source.as_bytes());
        }
        let missing: Vec<&str> = Opcode::ALL
            .iter()
            .filter(|opcode| !found.contains(&opcode.byte()))
            .map(|opcode| opcode.name())
            .collect();
        assert_eq!(missing, ["LOADKX"]);
    }

    #[test]
    fn passes_every_generated_program() {
        for seed in 0..200 {
            compiler(generate_program(&mut Source::from_seed(seed)).as_bytes());
        }
    }

    #[test]
    fn passes_a_syntax_error_a_compile_error_and_an_input_longer_than_the_limit() {
        compiler(b"x = = 1");
        compiler(b"goto nowhere");
        compiler(b"");
        let limit = usize::try_from(Limits::default().source_len).unwrap();
        compiler(&vec![b' '; limit + 1]);
    }

    #[test]
    fn passes_a_prototype_built_by_hand_that_follows_every_rule() {
        let mut child = function(&[Instruction::Return0]);
        child.upvalues = vec![UpvalueDesc::Register(3), UpvalueDesc::Upvalue(0)];
        child.debug.upvalue_names = vec![Box::from("r"), Box::from("u")];
        let mut main = function(&[
            Instruction::LoadKx { dst: 0 },
            extra(1),
            Instruction::CheckAssigned { src: 0, name: 0 },
            Instruction::GetTabUp {
                dst: 1,
                upvalue: 0,
                key: 0,
            },
            Instruction::Closure { dst: 3, child: 0 },
            Instruction::Return0,
        ]);
        main.constants = vec![string("x"), Constant::Integer(70_000)];
        main.upvalues = vec![UpvalueDesc::Upvalue(0)];
        main.debug.upvalue_names = vec![Box::from("_ENV")];
        main.children = vec![child];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "0: the word 0xffffffff is no instruction")]
    fn fails_a_word_that_is_no_instruction() {
        let mut main = function(&[Instruction::Return0, Instruction::Return0]);
        main.code[0] = u32::MAX;
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "the lines and spans don't match the code: words 1, lines 0, spans 1"
    )]
    fn fails_code_without_a_line_for_each_word() {
        let mut main = function(&[Instruction::Return0]);
        main.debug.lines.clear();
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "the lines and spans don't match the code: words 1, lines 1, spans 0"
    )]
    fn fails_code_without_a_span_for_each_word() {
        let mut main = function(&[Instruction::Return0]);
        main.debug.spans.clear();
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "ByteRange { start: 0, end: 5 } lies outside the input of 4 bytes")]
    fn fails_a_span_that_ends_past_the_input() {
        let mut main = function(&[Instruction::Return0]);
        main.debug.spans[0] = ByteRange { start: 0, end: 5 };
        verify(&main, 4);
    }

    #[test]
    #[should_panic(expected = "ByteRange { start: 3, end: 2 } lies outside the input of 4 bytes")]
    fn fails_a_span_that_ends_before_it_starts() {
        let mut main = function(&[Instruction::Return0]);
        main.debug.spans[0] = ByteRange { start: 3, end: 2 };
        verify(&main, 4);
    }

    #[test]
    #[should_panic(
        expected = "the code ends with Some(LoadNil { first: 0, count: 1 }), not a return"
    )]
    fn fails_code_that_ends_without_a_return() {
        verify(&function(&[Instruction::LoadNil { first: 0, count: 1 }]), 0);
    }

    #[test]
    #[should_panic(expected = "the code ends with None, not a return")]
    fn fails_code_with_no_instruction() {
        verify(&function(&[]), 0);
    }

    #[test]
    #[should_panic(expected = "the code ends with Some(Move { dst: 0, src: 1 }), not a return")]
    fn fails_a_rule_broken_in_a_nested_function() {
        let mut main = function(&[Instruction::Return0]);
        let mut child = function(&[Instruction::Return0]);
        child.children = vec![function(&[Instruction::Move { dst: 0, src: 1 }])];
        main.children = vec![child];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "the upvalue names don't match the upvalues: upvalues 1, names 0")]
    fn fails_an_upvalue_without_a_name() {
        let mut main = function(&[Instruction::Return0]);
        main.upvalues = vec![UpvalueDesc::Upvalue(0)];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "0: Move { dst: 4, src: 0 } uses a register past the frame of 4")]
    fn fails_a_register_past_the_frame() {
        verify(
            &function(&[Instruction::Move { dst: 4, src: 0 }, Instruction::Return0]),
            0,
        );
    }

    #[test]
    #[should_panic(
        expected = "0: LoadNil { first: 3, count: 2 } uses a register past the frame of 4"
    )]
    fn fails_a_run_of_registers_that_ends_past_the_frame() {
        verify(
            &function(&[
                Instruction::LoadNil { first: 3, count: 2 },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(
        expected = "0: LoadK { dst: 0, constant: 0 } names constant 0, Any, and finds None"
    )]
    fn fails_a_constant_that_isnt_there() {
        verify(
            &function(&[
                Instruction::LoadK {
                    dst: 0,
                    constant: 0,
                },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(expected = "names constant 1, Any, and finds None")]
    fn fails_a_loadkx_whose_extra_word_names_a_constant_that_isnt_there() {
        let mut main = function(&[
            Instruction::LoadKx { dst: 0 },
            extra(1),
            Instruction::Return0,
        ]);
        main.constants = vec![Constant::Nil];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "names constant 0, String, and finds Some(Integer(1))")]
    fn fails_a_field_name_that_isnt_a_string() {
        let mut main = function(&[
            Instruction::GetField {
                dst: 0,
                table: 1,
                key: 0,
            },
            Instruction::Return0,
        ]);
        main.constants = vec![Constant::Integer(1)];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "names constant 1, String, and finds None")]
    fn fails_a_variables_name_that_isnt_there() {
        let mut main = function(&[
            Instruction::CheckGlobal { src: 0, name: 2 },
            Instruction::Return0,
        ]);
        main.constants = vec![string("x")];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "0: GetUpval { dst: 0, upvalue: 0 } names an upvalue past the 0 there are"
    )]
    fn fails_an_upvalue_that_isnt_there() {
        verify(
            &function(&[
                Instruction::GetUpval { dst: 0, upvalue: 0 },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(expected = "0: Closure { dst: 0, child: 0 } names a child past the 0 there are")]
    fn fails_a_child_that_isnt_there() {
        verify(
            &function(&[
                Instruction::Closure { dst: 0, child: 0 },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(expected = "1: Return0 comes after Some(LoadKx { dst: 0 })")]
    fn fails_a_loadkx_without_an_extra_word() {
        let mut main = function(&[Instruction::LoadKx { dst: 0 }, Instruction::Return0]);
        main.constants = vec![Constant::Nil];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "1: Extra { value: U24(0) } comes after Some(LoadNil { first: 0, count: 1 })"
    )]
    fn fails_an_extra_word_after_an_instruction_that_takes_none() {
        verify(
            &function(&[
                Instruction::LoadNil { first: 0, count: 1 },
                extra(0),
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(expected = "0: Extra { value: U24(0) } comes after None")]
    fn fails_an_extra_word_at_the_start() {
        verify(&function(&[extra(0), Instruction::Return0]), 0);
    }

    #[test]
    #[should_panic(
        expected = "0: Jmp { offset: I24(1) } jumps outside the code or onto an EXTRA word"
    )]
    fn fails_a_jump_past_the_end() {
        verify(&function(&[jmp(1), Instruction::Return0]), 0);
    }

    #[test]
    #[should_panic(
        expected = "0: Jmp { offset: I24(-2) } jumps outside the code or onto an EXTRA word"
    )]
    fn fails_a_jump_before_the_start() {
        verify(&function(&[jmp(-2), Instruction::Return0]), 0);
    }

    #[test]
    #[should_panic(
        expected = "0: Jmp { offset: I24(1) } jumps outside the code or onto an EXTRA word"
    )]
    fn fails_a_jump_onto_an_extra_word() {
        let mut main = function(&[
            jmp(1),
            Instruction::LoadKx { dst: 0 },
            extra(0),
            Instruction::Return0,
        ]);
        main.constants = vec![Constant::Nil];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "0: ForPrep { base: 0, skip: 0 } doesn't pair with the other \
                               instructions of its loop"
    )]
    fn fails_a_forprep_that_skips_to_no_forloop() {
        verify(
            &function(&[
                Instruction::ForPrep { base: 0, skip: 0 },
                Instruction::Return0,
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(
        expected = "1: ForLoop { base: 0, back: 1 } doesn't pair with the other \
                               instructions of its loop"
    )]
    fn fails_a_forloop_after_no_forprep() {
        verify(
            &function(&[
                Instruction::LoadNil { first: 0, count: 1 },
                Instruction::ForLoop { base: 0, back: 1 },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(
        expected = "0: TForPrep { base: 0, skip: 0 } doesn't pair with the other \
                               instructions of its loop"
    )]
    fn fails_a_tforprep_whose_tforcall_has_another_base() {
        let mut main = function(&[
            Instruction::TForPrep { base: 0, skip: 0 },
            Instruction::TForCall {
                base: 1,
                results: 1,
            },
            Instruction::TForLoop { base: 0, back: 2 },
            Instruction::Return0,
        ]);
        main.max_registers = 8;
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "0: TForPrep { base: 0, skip: 0 } doesn't pair with the other \
                               instructions of its loop"
    )]
    fn fails_a_tforprep_without_its_tforloop() {
        let mut main = function(&[
            Instruction::TForPrep { base: 0, skip: 0 },
            Instruction::TForCall {
                base: 0,
                results: 1,
            },
            Instruction::Return0,
            Instruction::Return0,
        ]);
        main.max_registers = 8;
        verify(&main, 0);
    }

    #[test]
    #[should_panic(
        expected = "2: TForLoop { base: 0, back: 2 } doesn't pair with the other \
                               instructions of its loop"
    )]
    fn fails_a_tforloop_after_no_tforprep() {
        let mut main = function(&[
            Instruction::LoadNil { first: 0, count: 1 },
            Instruction::TForCall {
                base: 0,
                results: 1,
            },
            Instruction::TForLoop { base: 0, back: 2 },
            Instruction::Return0,
        ]);
        main.max_registers = 8;
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "0: Test { src: 0, jump_if: true } is followed by \
                               Some(LoadNil { first: 0, count: 1 }), not a JMP")]
    fn fails_a_test_without_a_jump_after_it() {
        verify(
            &function(&[
                Instruction::Test {
                    src: 0,
                    jump_if: true,
                },
                Instruction::LoadNil { first: 0, count: 1 },
                Instruction::Return0,
            ]),
            0,
        );
    }

    #[test]
    #[should_panic(
        expected = "0: LFalseSkip { dst: 0 } skips outside the code or onto an EXTRA word"
    )]
    fn fails_a_skip_past_the_end() {
        verify(
            &function(&[Instruction::LFalseSkip { dst: 0 }, Instruction::Return0]),
            0,
        );
    }

    #[test]
    #[should_panic(expected = "child 0 has the upvalue Register(4), which its parent lacks")]
    fn fails_a_childs_upvalue_from_a_register_past_its_parents_frame() {
        let mut child = function(&[Instruction::Return0]);
        child.upvalues = vec![UpvalueDesc::Register(4)];
        child.debug.upvalue_names = vec![Box::from("r")];
        let mut main = function(&[Instruction::Return0]);
        main.children = vec![child];
        verify(&main, 0);
    }

    #[test]
    #[should_panic(expected = "child 0 has the upvalue Upvalue(0), which its parent lacks")]
    fn fails_a_childs_upvalue_from_an_upvalue_its_parent_lacks() {
        let mut child = function(&[Instruction::Return0]);
        child.upvalues = vec![UpvalueDesc::Upvalue(0)];
        child.debug.upvalue_names = vec![Box::from("u")];
        let mut main = function(&[Instruction::Return0]);
        main.children = vec![child];
        verify(&main, 0);
    }

    #[test]
    fn agrees_on_a_function_for_an_input_that_compiles_and_a_syntax_error_for_any_other() {
        let mut vm = Vm::with_seed(0).unwrap();
        let function = vm.load_text(b"return 1", b"=input", None);
        let broken = vm.load_text(b"x = = 1", b"=input", None);
        assert!(agrees(true, &function));
        assert!(agrees(false, &broken));
        assert!(!agrees(false, &function));
        assert!(!agrees(true, &broken));
        assert!(!agrees(true, &Ok(Value::Nil)));
        assert!(!agrees(false, &Err(Error::OutOfMemory)));
    }
}
