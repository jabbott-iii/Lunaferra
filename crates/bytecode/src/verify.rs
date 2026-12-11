//! The verifier: [`verify`] checks that a prototype, and every prototype nested in it, holds code
//! that the VM and the JIT can run without checking it again, and debug information that matches
//! the code.
//!
//! It is a module of its own because a precompiled chunk can come from anywhere, so
//! [`read_chunk`](crate::read_chunk) runs it on every chunk it reads, and the JIT relies on its
//! rules instead of checking them itself (ADR-0013), which makes a hole in it a memory-safety bug.
//! The compiler emits only code that passes, which the compiler's tests check.

use std::fmt;

use crate::{Constant, Error, Instruction, Prototype, UpvalueDesc};

/// The lowest byte of the specialized opcodes, which exist only inside a state (ADR-0031:
/// instructions specialized in place), so no prototype outside one holds them.
const SPECIALIZED: u8 = 128;

/// Checks `main`, and every prototype nested in it, against the verifier's rules, as the
/// [bytecode spec] lists them, and returns the first rule it finds broken.
///
/// The rules are what the VM and the JIT rely on: each word is an instruction of a defined,
/// generic opcode; an `EXTRA` word follows exactly the instructions that take one; each register
/// an instruction names is inside the frame; each constant, upvalue, and child it names exists, and
/// a constant that names a field or a variable is a string; each jump and skip lands on an
/// instruction inside the code, never on an `EXTRA` word; each test is followed by its `JMP`; each
/// loop's instructions jump to each other; the code ends with a return, so no path runs past its
/// end; the frame holds the parameters; each child's upvalues come from its parent; and the debug
/// information matches the code, with as many lines and spans as words, or none, and its locals,
/// spans, and hints inside the code and the frame. A path that no jump reaches is allowed, such as
/// the `CLOSE` after a `goto`'s `JMP`.
///
/// It works from a list of its own instead of recursing, so a prototype nested however deeply
/// takes no more of the call stack than one.
///
/// # Errors
///
/// Returns a [`VerifyError`] that names the prototype, by the child indexes that lead to it, and
/// the [`Rule`] it breaks.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::{Instruction, Prototype, Rule, verify};
///
/// let mut add = Prototype::default();
/// add.code = vec![Instruction::Return1 { src: 0 }.encode()];
/// add.max_registers = 1;
/// assert_eq!(verify(&add), Ok(()));
///
/// // A frame of no registers can't hold `R[0]`.
/// add.max_registers = 0;
/// let error = verify(&add).unwrap_err();
/// assert!(matches!(error.rule, Rule::Register { pc: 0, .. }));
/// ```
///
/// [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md#verifier
pub fn verify(main: &Prototype) -> Result<(), VerifyError> {
    check_function(main).map_err(|rule| VerifyError {
        function: Vec::new(),
        rule,
    })?;
    // Each entry is a prototype whose children are being checked, and the index of the next one.
    let mut stack = vec![(main, 0)];
    while let Some(top) = stack.last_mut() {
        let (prototype, next) = *top;
        match prototype.children.get(next) {
            Some(child) => {
                top.1 += 1;
                check_function(child).map_err(|rule| VerifyError {
                    function: stack.iter().map(|&(_, next)| next - 1).collect(),
                    rule,
                })?;
                stack.push((child, 0));
            }
            None => {
                stack.pop();
            }
        }
    }
    Ok(())
}

/// A rule of the verifier that a prototype breaks, and the prototype that breaks it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifyError {
    /// The prototype that breaks the rule, by the index of each child on the way from the main
    /// prototype to it: empty for the main prototype, `[2]` for its third child, and `[2, 0]` for
    /// that child's first.
    pub function: Vec<usize>,
    /// The rule.
    pub rule: Rule,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rule = &self.rule;
        match self.function.split_first() {
            None => write!(f, "invalid code in the main function: {rule}"),
            Some((first, rest)) => {
                let path = rest
                    .iter()
                    .fold(first.to_string(), |path, index| format!("{path}.{index}"));
                write!(f, "invalid code in function {path}: {rule}")
            }
        }
    }
}

impl std::error::Error for VerifyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.rule {
            Rule::Undecodable { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// A rule of the verifier, as a prototype breaks it. `pc` is the index of the word of code where
/// the rule is broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rule {
    /// The frame has fewer registers than the function has parameters, which arrive in registers
    /// 0 to `params - 1`.
    Params {
        /// The number of parameters.
        params: u8,
        /// The number of registers in the frame.
        registers: u8,
    },
    /// A word decodes to no instruction: its opcode byte is one no opcode has yet, or it sets an
    /// operand its opcode doesn't allow.
    Undecodable {
        /// Where the word is.
        pc: usize,
        /// Why it isn't an instruction.
        error: Error,
    },
    /// A word holds one of the specialized opcodes, bytes 128 to 255, which exist only inside a
    /// state (ADR-0031).
    Specialized {
        /// Where the word is.
        pc: usize,
        /// The opcode's byte.
        byte: u8,
    },
    /// A `LOADKX` or a `SETLIST` isn't followed by an `EXTRA` word.
    MissingExtra {
        /// Where the instruction is.
        pc: usize,
    },
    /// An `EXTRA` word follows an instruction that takes none, or starts the code.
    StrayExtra {
        /// Where the `EXTRA` word is.
        pc: usize,
    },
    /// An instruction reads or writes a register past the frame.
    Register {
        /// Where the instruction is.
        pc: usize,
        /// The instruction.
        instruction: Instruction,
    },
    /// An instruction names a constant that the prototype doesn't have.
    Constant {
        /// Where the instruction is.
        pc: usize,
        /// The constant's index.
        index: usize,
    },
    /// An instruction that names a field or a variable names a constant that isn't a string.
    NotAString {
        /// Where the instruction is.
        pc: usize,
        /// The constant's index.
        index: usize,
    },
    /// An instruction names an upvalue that the prototype doesn't have.
    Upvalue {
        /// Where the instruction is.
        pc: usize,
        /// The upvalue's index.
        index: u8,
    },
    /// A `CLOSURE` names a child that the prototype doesn't have.
    Child {
        /// Where the `CLOSURE` is.
        pc: usize,
        /// The child's index.
        index: u16,
    },
    /// A jump lands outside the code, or on an `EXTRA` word.
    Jump {
        /// Where the jump is.
        pc: usize,
    },
    /// A test or an `LFALSESKIP` skips to a word outside the code, or to an `EXTRA` word.
    Skip {
        /// Where the instruction that skips is.
        pc: usize,
    },
    /// A test isn't followed by the `JMP` it skips.
    NoJmp {
        /// Where the test is.
        pc: usize,
    },
    /// An instruction of a loop doesn't jump to the others of its loop, as the bytecode spec lays
    /// them out: a `FORPREP` skips to its `FORLOOP`, which jumps back to the instruction after the
    /// `FORPREP`, and a `TFORPREP` jumps to its `TFORCALL`, whose `TFORLOOP` jumps back the same
    /// way, each with the same base.
    Unpaired {
        /// Where the instruction is.
        pc: usize,
    },
    /// The code is empty, or its last word isn't a `RETURN`, a `RETURN0`, or a `RETURN1`, so a
    /// path could run past its end.
    NoReturn,
    /// The debug information has a number of lines other than none or one for each word.
    Lines {
        /// The number of lines.
        lines: usize,
        /// The number of words of code.
        words: usize,
    },
    /// The debug information has a number of spans other than none or one for each word.
    Spans {
        /// The number of spans.
        spans: usize,
        /// The number of words of code.
        words: usize,
    },
    /// A span ends before it starts.
    Span {
        /// The index of the span, which is the index of its word.
        index: usize,
    },
    /// A local variable's register is past the frame, or its range of code ends before it starts
    /// or past the code's end.
    Local {
        /// The index of the local among the debug information's locals.
        index: usize,
    },
    /// The debug information has a number of upvalue names other than none or one for each
    /// upvalue.
    UpvalueNames {
        /// The number of names.
        names: usize,
        /// The number of upvalues.
        upvalues: usize,
    },
    /// A type hint's register is past the frame, or its range of code ends before it starts or
    /// past the code's end.
    Hint {
        /// The index of the hint.
        index: usize,
    },
    /// A child's upvalue comes from a register past this prototype's frame, or from an upvalue this
    /// prototype doesn't have.
    ChildUpvalue {
        /// The index of the child.
        child: usize,
        /// Where the upvalue comes from.
        upvalue: UpvalueDesc,
    },
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Params { params, registers } => write!(
                f,
                "a frame of {registers} registers can't hold {params} parameters"
            ),
            Self::Undecodable { pc, error } => write!(f, "word {pc} is no instruction: {error}"),
            Self::Specialized { pc, byte } => write!(
                f,
                "word {pc} holds byte {byte}, an opcode that exists only inside a state"
            ),
            Self::MissingExtra { pc } => {
                write!(
                    f,
                    "instruction {pc} takes an EXTRA word that doesn't follow it"
                )
            }
            Self::StrayExtra { pc } => write!(
                f,
                "word {pc} is an EXTRA word after an instruction that takes none"
            ),
            Self::Register { pc, instruction } => write!(
                f,
                "instruction {pc}, {}, names a register past the frame",
                instruction.opcode().name()
            ),
            Self::Constant { pc, index } => {
                write!(
                    f,
                    "instruction {pc} names constant {index}, which doesn't exist"
                )
            }
            Self::NotAString { pc, index } => write!(
                f,
                "instruction {pc} names constant {index} as a name, which isn't a string"
            ),
            Self::Upvalue { pc, index } => {
                write!(
                    f,
                    "instruction {pc} names upvalue {index}, which doesn't exist"
                )
            }
            Self::Child { pc, index } => {
                write!(
                    f,
                    "instruction {pc} names child {index}, which doesn't exist"
                )
            }
            Self::Jump { pc } => write!(
                f,
                "instruction {pc} jumps outside the code or onto an EXTRA word"
            ),
            Self::Skip { pc } => write!(
                f,
                "instruction {pc} skips outside the code or onto an EXTRA word"
            ),
            Self::NoJmp { pc } => write!(f, "test {pc} isn't followed by a JMP"),
            Self::Unpaired { pc } => write!(
                f,
                "instruction {pc} doesn't pair with the other instructions of its loop"
            ),
            Self::NoReturn => f.write_str("the code doesn't end with a return"),
            Self::Lines { lines, words } => write!(f, "{lines} lines for {words} words of code"),
            Self::Spans { spans, words } => write!(f, "{spans} spans for {words} words of code"),
            Self::Span { index } => write!(f, "span {index} ends before it starts"),
            Self::Local { index } => {
                write!(f, "local {index} lies outside the frame or the code")
            }
            Self::UpvalueNames { names, upvalues } => {
                write!(f, "{names} upvalue names for {upvalues} upvalues")
            }
            Self::Hint { index } => write!(f, "hint {index} lies outside the frame or the code"),
            Self::ChildUpvalue { child, upvalue } => write!(
                f,
                "child {child} has the upvalue {upvalue:?}, which this function lacks"
            ),
        }
    }
}

/// Checks one prototype: its frame, its code, its debug information, and the upvalues of its
/// children, which come from its registers and its own upvalues.
fn check_function(prototype: &Prototype) -> Result<(), Rule> {
    if prototype.params > prototype.max_registers {
        return Err(Rule::Params {
            params: prototype.params,
            registers: prototype.max_registers,
        });
    }
    let code = prototype
        .code
        .iter()
        .enumerate()
        .map(|(pc, &word)| decode(pc, word))
        .collect::<Result<Vec<_>, _>>()?;
    for (pc, &instruction) in code.iter().enumerate() {
        check_instruction(prototype, &code, pc, instruction)?;
    }
    if !matches!(
        code.last(),
        Some(Instruction::Return { .. } | Instruction::Return0 | Instruction::Return1 { .. })
    ) {
        return Err(Rule::NoReturn);
    }
    check_debug(prototype)?;
    for (child, nested) in prototype.children.iter().enumerate() {
        if let Some(&upvalue) = nested
            .upvalues
            .iter()
            .find(|&&upvalue| !captures(prototype, upvalue))
        {
            return Err(Rule::ChildUpvalue { child, upvalue });
        }
    }
    Ok(())
}

/// Decodes `word`, the word of code at `pc`, into its instruction.
fn decode(pc: usize, word: u32) -> Result<Instruction, Rule> {
    Instruction::decode(word).map_err(|error| match error {
        Error::UnknownOpcode { byte } if byte >= SPECIALIZED => Rule::Specialized { pc, byte },
        error => Rule::Undecodable { pc, error },
    })
}

/// Checks `instruction`, at `pc` in `code`, the code of `prototype`.
fn check_instruction(
    prototype: &Prototype,
    code: &[Instruction],
    pc: usize,
    instruction: Instruction,
) -> Result<(), Rule> {
    let after_extra_taker = pc
        .checked_sub(1)
        .and_then(|before| code.get(before))
        .is_some_and(|&before| takes_extra(before));
    match (instruction, after_extra_taker) {
        (Instruction::Extra { .. }, false) => return Err(Rule::StrayExtra { pc }),
        (Instruction::Extra { .. }, true) => return Ok(()),
        (_, true) => return Err(Rule::MissingExtra { pc: pc - 1 }),
        (_, false) => {}
    }
    if takes_extra(instruction) && code.get(pc + 1).is_none() {
        return Err(Rule::MissingExtra { pc });
    }
    if frame_end(instruction) > u32::from(prototype.max_registers) {
        return Err(Rule::Register { pc, instruction });
    }
    if let Some((index, name)) = constant(instruction, code.get(pc + 1)) {
        match prototype.constants.get(index) {
            None => return Err(Rule::Constant { pc, index }),
            Some(found) if name && !matches!(found, Constant::String(_)) => {
                return Err(Rule::NotAString { pc, index });
            }
            Some(_) => {}
        }
    }
    if let Some(index) = upvalue(instruction)
        && usize::from(index) >= prototype.upvalues.len()
    {
        return Err(Rule::Upvalue { pc, index });
    }
    if let Instruction::Closure { child, .. } = instruction
        && usize::from(child) >= prototype.children.len()
    {
        return Err(Rule::Child { pc, index: child });
    }
    if let Some(offset) = jump(instruction)
        && !at(code, pc, offset).is_some_and(not_extra)
    {
        return Err(Rule::Jump { pc });
    }
    let test = is_test(instruction);
    if (test || matches!(instruction, Instruction::LFalseSkip { .. }))
        && !at(code, pc, 1).is_some_and(not_extra)
    {
        return Err(Rule::Skip { pc });
    }
    if test && !matches!(code.get(pc + 1), Some(Instruction::Jmp { .. })) {
        return Err(Rule::NoJmp { pc });
    }
    if !paired(code, pc, instruction) {
        return Err(Rule::Unpaired { pc });
    }
    Ok(())
}

/// Checks the debug information and the type hints of `prototype` against its code and its
/// frame.
fn check_debug(prototype: &Prototype) -> Result<(), Rule> {
    let debug = &prototype.debug;
    let words = prototype.code.len();
    if !debug.lines.is_empty() && debug.lines.len() != words {
        return Err(Rule::Lines {
            lines: debug.lines.len(),
            words,
        });
    }
    if !debug.spans.is_empty() && debug.spans.len() != words {
        return Err(Rule::Spans {
            spans: debug.spans.len(),
            words,
        });
    }
    if let Some(index) = debug.spans.iter().position(|span| span.start > span.end) {
        return Err(Rule::Span { index });
    }
    let inside = |register: u8, start: u32, end: u32| {
        register < prototype.max_registers
            && start <= end
            && usize::try_from(end).is_ok_and(|end| end <= words)
    };
    if let Some(index) = debug
        .locals
        .iter()
        .position(|local| !inside(local.register, local.start, local.end))
    {
        return Err(Rule::Local { index });
    }
    if !debug.upvalue_names.is_empty() && debug.upvalue_names.len() != prototype.upvalues.len() {
        return Err(Rule::UpvalueNames {
            names: debug.upvalue_names.len(),
            upvalues: prototype.upvalues.len(),
        });
    }
    if let Some(index) = prototype
        .hints
        .iter()
        .position(|hint| !inside(hint.register, hint.start, hint.end))
    {
        return Err(Rule::Hint { index });
    }
    Ok(())
}

/// One past the highest register that `instruction` reads or writes, or 0 for none, so the
/// instruction stays in a frame of `max_registers` registers when this is at most that.
///
/// The registers are the ones the bytecode spec's tables give. A count of 0 that means "up to the
/// top" names the first register and no other, because the values past the frame are the VM's to
/// keep, as PUC-Rio's keeps them past `maxstacksize`. A `TFORCALL` may copy its iterator, its
/// state, and its control value to the three registers after the control value's, so those are in
/// the frame however many variables the loop has.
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
        I::Vararg { dst, results } => values(dst, results),
        I::VarargTab {
            dst,
            table,
            results,
        } => values(dst, results).max(past([table])),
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
        I::Call {
            func,
            args,
            results,
        } => past_range(func, u32::from(args.max(1))).max(values(func, results)),
        I::TailCall { func, args } => past_range(func, u32::from(args.max(1))),
        I::Return {
            first,
            values: count,
        } => values(first, count),
        // A numeric loop's state and its variable are in the three registers from `base`, and a
        // generic loop's state and its control value in the four, with its other variables after
        // them.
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

/// One past the registers of the values that a count of `count` gives from `first`: a `CALL`'s
/// results, a `RETURN`'s values, or a `VARARG`'s, which are one fewer than the count, or every
/// value up to the top for a count of 0, of which only `first` is sure to be in the frame.
fn values(first: u8, count: u8) -> u32 {
    match count {
        0 => past([first]),
        count => past_range(first, u32::from(count) - 1),
    }
}

/// One past the last of the `count` registers from `first`, or 0 for none.
fn past_range(first: u8, count: u32) -> u32 {
    if count == 0 {
        0
    } else {
        u32::from(first) + count
    }
}

/// The constant that `instruction` names, if any: its index, and whether it names a field or a
/// variable, which makes it a string. `next` is the word after the instruction, whose `EXTRA`
/// holds the index that a `LOADKX` names. A `CHECKASSIGNED` or `CHECKGLOBAL` whose `Bx` is 0 names
/// none, because the name's index doesn't fit in 16 bits.
fn constant(instruction: Instruction, next: Option<&Instruction>) -> Option<(usize, bool)> {
    use Instruction as I;
    let (index, name) = match (instruction, next) {
        (I::LoadK { constant, .. }, _) => (u32::from(constant), false),
        (I::LoadKx { .. }, Some(I::Extra { value })) => (value.get(), false),
        (
            I::GetTabUp { key, .. }
            | I::GetField { key, .. }
            | I::SetTabUp { key, .. }
            | I::SetField { key, .. }
            | I::Method { key, .. },
            _,
        ) => (u32::from(key), true),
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
        ) => (u32::from(constant), false),
        (I::CheckAssigned { name, .. } | I::CheckGlobal { name, .. }, _) if name > 0 => {
            (u32::from(name) - 1, true)
        }
        _ => return None,
    };
    // An index past `usize` names no constant a prototype can hold, as one past the last doesn't.
    Some((usize::try_from(index).unwrap_or(usize::MAX), name))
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

/// Whether `instruction`, at `pc` in `code`, pairs with the other instructions of its loop, as
/// [`Rule::Unpaired`] describes. Any other instruction pairs with nothing.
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
