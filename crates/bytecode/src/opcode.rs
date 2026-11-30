//! The opcodes: [`Opcode`] names each kind of instruction by the byte that holds it in a word, and
//! [`Form`] says how the other 24 bits of the word hold its operands.
//!
//! These are a module of their own because they are the fixed part of the format: precompiled
//! chunks, the verifier, and the interpreter's dispatch all depend on each opcode keeping its byte.

/// How an instruction word's 24 operand bits hold its operands.
///
/// The opcode is always the low byte of the word. The [bytecode spec] draws each form.
///
/// [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md#instructions
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Form {
    /// Three 8-bit operands, `A`, `B`, and `C`, in bits 8–15, 16–23, and 24–31.
    Abc,
    /// An 8-bit operand `A` in bits 8–15 and a 16-bit unsigned operand `Bx` in bits 16–31.
    Abx,
    /// An 8-bit operand `A` in bits 8–15 and a 16-bit signed operand `sBx` in bits 16–31.
    AsBx,
    /// A 24-bit signed jump offset `sJ` in bits 8–31.
    Sj,
    /// A 24-bit unsigned operand `Ax` in bits 8–31.
    Ax,
}

impl Form {
    /// Returns the form's name as the bytecode spec writes it, such as `ABC` or `sJ`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Abc => "ABC",
            Self::Abx => "ABx",
            Self::AsBx => "AsBx",
            Self::Sj => "sJ",
            Self::Ax => "Ax",
        }
    }
}

/// The kind of an instruction, held in the low byte of its word.
///
/// Each variant's value is its byte, from 0 for `MOVE` to 92 for `EXTRA`, and
/// [`Instruction`](crate::Instruction)'s variant of the same name gives its operands and what it
/// does. A byte from 93 to 127 is free for opcodes that later tasks add, and a byte from 128 to 255
/// is kept for the forms that the interpreter specializes in place, which exist only inside a state
/// (ADR-0031), so no byte above 92 is an opcode here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Opcode {
    /// `MOVE`, which copies a register.
    Move,
    /// `LOADI`, which loads a small integer.
    LoadI,
    /// `LOADF`, which loads a float with a small integer value.
    LoadF,
    /// `LOADK`, which loads a constant.
    LoadK,
    /// `LOADKX`, which loads a constant whose index an `EXTRA` word holds.
    LoadKx,
    /// `LOADFALSE`, which loads `false`.
    LoadFalse,
    /// `LFALSESKIP`, which loads `false` and skips the next instruction.
    LFalseSkip,
    /// `LOADTRUE`, which loads `true`.
    LoadTrue,
    /// `LOADNIL`, which loads `nil` into a run of registers.
    LoadNil,
    /// `UNASSIGN`, which marks a run of registers as function-wide locals not yet assigned.
    Unassign,
    /// `CHECKASSIGNED`, which raises an error if a local hasn't been assigned.
    CheckAssigned,
    /// `CHECKGLOBAL`, which raises an error if a global that a declaration defines already exists.
    CheckGlobal,
    /// `GETUPVAL`, which reads an upvalue.
    GetUpval,
    /// `SETUPVAL`, which writes an upvalue.
    SetUpval,
    /// `SELF`, which loads the running closure.
    LoadSelf,
    /// `GETTABUP`, which reads a field of a table in an upvalue, such as a global from `_ENV`.
    GetTabUp,
    /// `GETTABLE`, which indexes a value with a key in a register.
    GetTable,
    /// `GETI`, which indexes a value with a small integer.
    GetI,
    /// `GETFIELD`, which indexes a value with a string constant.
    GetField,
    /// `SETTABUP`, which writes a field of a table in an upvalue, such as a global in `_ENV`.
    SetTabUp,
    /// `SETTABLE`, which assigns to a value indexed with a key in a register.
    SetTable,
    /// `SETI`, which assigns to a value indexed with a small integer.
    SetI,
    /// `SETFIELD`, which assigns to a value indexed with a string constant.
    SetField,
    /// `METHOD`, which looks up a method and keeps the object for the call.
    Method,
    /// `NEWTABLE`, which creates a table.
    NewTable,
    /// `SETLIST`, which stores a batch of a table constructor's positional fields.
    SetList,
    /// `NEWLIST`, which creates a list.
    NewList,
    /// `APPEND`, which appends a batch of values to a list.
    Append,
    /// `TUPLE`, which turns a list into a tuple.
    Tuple,
    /// `ADD`, `+` on two registers.
    Add,
    /// `SUB`, `-` on two registers.
    Sub,
    /// `MUL`, `*` on two registers.
    Mul,
    /// `MOD`, `%` on two registers.
    Mod,
    /// `POW`, `**` on two registers.
    Pow,
    /// `DIV`, `/` on two registers.
    Div,
    /// `IDIV`, `//` on two registers.
    IDiv,
    /// `BAND`, `&` on two registers.
    BAnd,
    /// `BOR`, `|` on two registers.
    BOr,
    /// `BXOR`, `^` on two registers.
    BXor,
    /// `SHL`, `<<` on two registers.
    Shl,
    /// `SHR`, `>>` on two registers.
    Shr,
    /// `ADDK`, `+` on a register and a constant.
    AddK,
    /// `SUBK`, `-` on a register and a constant.
    SubK,
    /// `MULK`, `*` on a register and a constant.
    MulK,
    /// `MODK`, `%` on a register and a constant.
    ModK,
    /// `POWK`, `**` on a register and a constant.
    PowK,
    /// `DIVK`, `/` on a register and a constant.
    DivK,
    /// `IDIVK`, `//` on a register and a constant.
    IDivK,
    /// `BANDK`, `&` on a register and a constant.
    BAndK,
    /// `BORK`, `|` on a register and a constant.
    BOrK,
    /// `BXORK`, `^` on a register and a constant.
    BXorK,
    /// `SHLK`, `<<` on a register and a constant.
    ShlK,
    /// `SHRK`, `>>` on a register and a constant.
    ShrK,
    /// `ADDI`, `+` on a register and a small integer.
    AddI,
    /// `UNM`, unary `-`.
    Unm,
    /// `PLUS`, unary `+`.
    Plus,
    /// `BNOT`, unary `~`.
    BNot,
    /// `NOT`, `not`.
    Not,
    /// `LEN`, `#`.
    Len,
    /// `REPR`, an f-string field's `!r` conversion.
    Repr,
    /// `FORMAT`, an f-string field's format spec.
    Format,
    /// `JOIN`, which joins the parts of an f-string.
    Join,
    /// `JMP`, which jumps.
    Jmp,
    /// `EQ`, `==` on two registers, then a skip.
    Eq,
    /// `LT`, `<` on two registers, then a skip.
    Lt,
    /// `LE`, `<=` on two registers, then a skip.
    Le,
    /// `EQK`, `==` on a register and a constant, then a skip.
    EqK,
    /// `EQI`, `==` on a register and a small integer, then a skip.
    EqI,
    /// `LTI`, `<` on a register and a small integer, then a skip.
    LtI,
    /// `LEI`, `<=` on a register and a small integer, then a skip.
    LeI,
    /// `GTI`, `>` on a register and a small integer, then a skip.
    GtI,
    /// `GEI`, `>=` on a register and a small integer, then a skip.
    GeI,
    /// `IN`, `in` on two registers, then a skip.
    In,
    /// `IS`, `is` on two registers, then a skip.
    Is,
    /// `TEST`, a test of truth, then a skip.
    Test,
    /// `TESTSET`, a test of truth that copies the value it tested unless it skips.
    TestSet,
    /// `CALL`, which calls a function.
    Call,
    /// `TAILCALL`, which calls a function in place of the running one.
    TailCall,
    /// `RETURN`, which returns values.
    Return,
    /// `RETURN0`, which returns no value.
    Return0,
    /// `RETURN1`, which returns one value.
    Return1,
    /// `VARARG`, which copies the call's extra arguments.
    Vararg,
    /// `VARARGTAB`, which copies the values of a vararg table.
    VarargTab,
    /// `VARARGPACK`, which creates the vararg table of a named `...`.
    VarargPack,
    /// `FORPREP`, which starts a numeric `for`.
    ForPrep,
    /// `FORLOOP`, which steps a numeric `for`.
    ForLoop,
    /// `TFORPREP`, which starts a generic `for`.
    TForPrep,
    /// `TFORCALL`, which gets a generic `for`'s next values.
    TForCall,
    /// `TFORLOOP`, which decides whether a generic `for` goes on.
    TForLoop,
    /// `CLOSURE`, which creates a closure.
    Closure,
    /// `CLOSE`, which closes upvalues and `<close>` variables.
    Close,
    /// `TBC`, which marks a `<close>` variable.
    Tbc,
    /// `EXTRA`, the wider operand of the instruction before it.
    Extra,
}

impl Opcode {
    /// Every opcode, in the order of its byte, so `Opcode::ALL[n]` is the opcode whose byte is `n`.
    pub const ALL: [Self; 93] = [
        Self::Move,
        Self::LoadI,
        Self::LoadF,
        Self::LoadK,
        Self::LoadKx,
        Self::LoadFalse,
        Self::LFalseSkip,
        Self::LoadTrue,
        Self::LoadNil,
        Self::Unassign,
        Self::CheckAssigned,
        Self::CheckGlobal,
        Self::GetUpval,
        Self::SetUpval,
        Self::LoadSelf,
        Self::GetTabUp,
        Self::GetTable,
        Self::GetI,
        Self::GetField,
        Self::SetTabUp,
        Self::SetTable,
        Self::SetI,
        Self::SetField,
        Self::Method,
        Self::NewTable,
        Self::SetList,
        Self::NewList,
        Self::Append,
        Self::Tuple,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Mod,
        Self::Pow,
        Self::Div,
        Self::IDiv,
        Self::BAnd,
        Self::BOr,
        Self::BXor,
        Self::Shl,
        Self::Shr,
        Self::AddK,
        Self::SubK,
        Self::MulK,
        Self::ModK,
        Self::PowK,
        Self::DivK,
        Self::IDivK,
        Self::BAndK,
        Self::BOrK,
        Self::BXorK,
        Self::ShlK,
        Self::ShrK,
        Self::AddI,
        Self::Unm,
        Self::Plus,
        Self::BNot,
        Self::Not,
        Self::Len,
        Self::Repr,
        Self::Format,
        Self::Join,
        Self::Jmp,
        Self::Eq,
        Self::Lt,
        Self::Le,
        Self::EqK,
        Self::EqI,
        Self::LtI,
        Self::LeI,
        Self::GtI,
        Self::GeI,
        Self::In,
        Self::Is,
        Self::Test,
        Self::TestSet,
        Self::Call,
        Self::TailCall,
        Self::Return,
        Self::Return0,
        Self::Return1,
        Self::Vararg,
        Self::VarargTab,
        Self::VarargPack,
        Self::ForPrep,
        Self::ForLoop,
        Self::TForPrep,
        Self::TForCall,
        Self::TForLoop,
        Self::Closure,
        Self::Close,
        Self::Tbc,
        Self::Extra,
    ];

    /// Returns the opcode whose byte is `byte`, or `None` if `byte` names no opcode.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_bytecode::Opcode;
    ///
    /// assert_eq!(Opcode::from_byte(0), Some(Opcode::Move));
    /// assert_eq!(Opcode::from_byte(92), Some(Opcode::Extra));
    /// assert_eq!(Opcode::from_byte(93), None);
    /// ```
    #[must_use]
    pub fn from_byte(byte: u8) -> Option<Self> {
        Self::ALL.get(usize::from(byte)).copied()
    }

    /// Returns the byte that holds this opcode in the low byte of an instruction word.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self as u8
    }

    /// Returns the opcode's name as the bytecode spec writes it, such as `MOVE` or `GETTABUP`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Move => "MOVE",
            Self::LoadI => "LOADI",
            Self::LoadF => "LOADF",
            Self::LoadK => "LOADK",
            Self::LoadKx => "LOADKX",
            Self::LoadFalse => "LOADFALSE",
            Self::LFalseSkip => "LFALSESKIP",
            Self::LoadTrue => "LOADTRUE",
            Self::LoadNil => "LOADNIL",
            Self::Unassign => "UNASSIGN",
            Self::CheckAssigned => "CHECKASSIGNED",
            Self::CheckGlobal => "CHECKGLOBAL",
            Self::GetUpval => "GETUPVAL",
            Self::SetUpval => "SETUPVAL",
            Self::LoadSelf => "SELF",
            Self::GetTabUp => "GETTABUP",
            Self::GetTable => "GETTABLE",
            Self::GetI => "GETI",
            Self::GetField => "GETFIELD",
            Self::SetTabUp => "SETTABUP",
            Self::SetTable => "SETTABLE",
            Self::SetI => "SETI",
            Self::SetField => "SETFIELD",
            Self::Method => "METHOD",
            Self::NewTable => "NEWTABLE",
            Self::SetList => "SETLIST",
            Self::NewList => "NEWLIST",
            Self::Append => "APPEND",
            Self::Tuple => "TUPLE",
            Self::Add => "ADD",
            Self::Sub => "SUB",
            Self::Mul => "MUL",
            Self::Mod => "MOD",
            Self::Pow => "POW",
            Self::Div => "DIV",
            Self::IDiv => "IDIV",
            Self::BAnd => "BAND",
            Self::BOr => "BOR",
            Self::BXor => "BXOR",
            Self::Shl => "SHL",
            Self::Shr => "SHR",
            Self::AddK => "ADDK",
            Self::SubK => "SUBK",
            Self::MulK => "MULK",
            Self::ModK => "MODK",
            Self::PowK => "POWK",
            Self::DivK => "DIVK",
            Self::IDivK => "IDIVK",
            Self::BAndK => "BANDK",
            Self::BOrK => "BORK",
            Self::BXorK => "BXORK",
            Self::ShlK => "SHLK",
            Self::ShrK => "SHRK",
            Self::AddI => "ADDI",
            Self::Unm => "UNM",
            Self::Plus => "PLUS",
            Self::BNot => "BNOT",
            Self::Not => "NOT",
            Self::Len => "LEN",
            Self::Repr => "REPR",
            Self::Format => "FORMAT",
            Self::Join => "JOIN",
            Self::Jmp => "JMP",
            Self::Eq => "EQ",
            Self::Lt => "LT",
            Self::Le => "LE",
            Self::EqK => "EQK",
            Self::EqI => "EQI",
            Self::LtI => "LTI",
            Self::LeI => "LEI",
            Self::GtI => "GTI",
            Self::GeI => "GEI",
            Self::In => "IN",
            Self::Is => "IS",
            Self::Test => "TEST",
            Self::TestSet => "TESTSET",
            Self::Call => "CALL",
            Self::TailCall => "TAILCALL",
            Self::Return => "RETURN",
            Self::Return0 => "RETURN0",
            Self::Return1 => "RETURN1",
            Self::Vararg => "VARARG",
            Self::VarargTab => "VARARGTAB",
            Self::VarargPack => "VARARGPACK",
            Self::ForPrep => "FORPREP",
            Self::ForLoop => "FORLOOP",
            Self::TForPrep => "TFORPREP",
            Self::TForCall => "TFORCALL",
            Self::TForLoop => "TFORLOOP",
            Self::Closure => "CLOSURE",
            Self::Close => "CLOSE",
            Self::Tbc => "TBC",
            Self::Extra => "EXTRA",
        }
    }

    /// Returns the form in which an instruction word holds this opcode's operands.
    #[must_use]
    pub const fn form(self) -> Form {
        match self {
            Self::LoadI | Self::LoadF => Form::AsBx,
            Self::LoadK
            | Self::CheckAssigned
            | Self::CheckGlobal
            | Self::NewList
            | Self::ForPrep
            | Self::ForLoop
            | Self::TForPrep
            | Self::TForLoop
            | Self::Closure => Form::Abx,
            Self::Jmp => Form::Sj,
            Self::Extra => Form::Ax,
            Self::Move
            | Self::LoadKx
            | Self::LoadFalse
            | Self::LFalseSkip
            | Self::LoadTrue
            | Self::LoadNil
            | Self::Unassign
            | Self::GetUpval
            | Self::SetUpval
            | Self::LoadSelf
            | Self::GetTabUp
            | Self::GetTable
            | Self::GetI
            | Self::GetField
            | Self::SetTabUp
            | Self::SetTable
            | Self::SetI
            | Self::SetField
            | Self::Method
            | Self::NewTable
            | Self::SetList
            | Self::Append
            | Self::Tuple
            | Self::Add
            | Self::Sub
            | Self::Mul
            | Self::Mod
            | Self::Pow
            | Self::Div
            | Self::IDiv
            | Self::BAnd
            | Self::BOr
            | Self::BXor
            | Self::Shl
            | Self::Shr
            | Self::AddK
            | Self::SubK
            | Self::MulK
            | Self::ModK
            | Self::PowK
            | Self::DivK
            | Self::IDivK
            | Self::BAndK
            | Self::BOrK
            | Self::BXorK
            | Self::ShlK
            | Self::ShrK
            | Self::AddI
            | Self::Unm
            | Self::Plus
            | Self::BNot
            | Self::Not
            | Self::Len
            | Self::Repr
            | Self::Format
            | Self::Join
            | Self::Eq
            | Self::Lt
            | Self::Le
            | Self::EqK
            | Self::EqI
            | Self::LtI
            | Self::LeI
            | Self::GtI
            | Self::GeI
            | Self::In
            | Self::Is
            | Self::Test
            | Self::TestSet
            | Self::Call
            | Self::TailCall
            | Self::Return
            | Self::Return0
            | Self::Return1
            | Self::Vararg
            | Self::VarargTab
            | Self::VarargPack
            | Self::TForCall
            | Self::Close
            | Self::Tbc => Form::Abc,
        }
    }
}
