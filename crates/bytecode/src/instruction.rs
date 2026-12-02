//! Instructions: [`Instruction`] gives each opcode's operands by name, and encodes to and decodes
//! from the 32-bit words a [`Prototype`](crate::Prototype)'s code holds. [`I24`] and [`U24`] hold
//! the 24-bit operands that a word has room for.
//!
//! This is a module of its own because it is the one place that knows where each operand sits in
//! a word, so the compiler, the interpreter, and the verifier never pack or unpack bits themselves.

use crate::{Error, Opcode};

/// A signed number of 24 bits, from -8,388,608 to 8,388,607: a `JMP` offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct I24(i32);

impl I24 {
    /// The smallest value, -8,388,608, which is -2²³.
    pub const MIN: Self = Self(-(1 << 23));
    /// The largest value, 8,388,607, which is 2²³ − 1.
    pub const MAX: Self = Self((1 << 23) - 1);

    /// Returns `value` as an `I24`, or `None` if it is below [`I24::MIN`] or above [`I24::MAX`].
    #[must_use]
    pub const fn new(value: i32) -> Option<Self> {
        if value >= Self::MIN.0 && value <= Self::MAX.0 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Returns the value.
    #[must_use]
    pub const fn get(self) -> i32 {
        self.0
    }
}

/// An unsigned number of 24 bits, from 0 to 16,777,215: the operand of an `EXTRA` word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct U24(u32);

impl U24 {
    /// The largest value, 16,777,215, which is 2²⁴ − 1.
    pub const MAX: Self = Self((1 << 24) - 1);

    /// Returns `value` as a `U24`, or `None` if it is above [`U24::MAX`].
    #[must_use]
    pub const fn new(value: u32) -> Option<Self> {
        if value <= Self::MAX.0 {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Returns the value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// One instruction, with its operands named.
///
/// [`Instruction::encode`] packs it into the 32-bit word that a prototype's code holds, and
/// [`Instruction::decode`] unpacks a word, refusing one that no instruction encodes to.
/// [`Opcode`] gives each opcode's byte, and the [bytecode spec] lists every opcode in one place.
///
/// # Notation
///
/// Each variant's documentation gives the opcode's operands as the bytecode spec writes them, then
/// its effect:
///
/// - `R[x]` is the register `x` of the running function's frame, `K[x]` the constant at index `x`
///   of its prototype, and `U[x]` its upvalue `x`.
/// - `sB`, `sC`, and `sBx` are signed operands; `k` is a flag, 0 or 1, always held in `C`.
/// - "The top" is the register after the last value that the latest `CALL`, `VARARG`, or
///   `VARARGTAB` with a count of 0 wrote, so an instruction that reads "up to the top" takes every
///   one of them.
/// - "Skip the next instruction" means go on at the instruction after it. Jump offsets count from
///   the instruction after the jump, so `JMP` with an offset of 0 does nothing.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::{Instruction, Opcode};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // `R[1] := R[2] + R[3]`
/// let add = Instruction::Add { dst: 1, lhs: 2, rhs: 3 };
/// let word = add.encode();
/// assert_eq!(word.to_le_bytes(), [Opcode::Add.byte(), 1, 2, 3]);
/// assert_eq!(Instruction::decode(word)?, add);
/// # Ok(())
/// # }
/// ```
///
/// [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md#instructions
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Instruction {
    /// `MOVE A B`: `R[A] := R[B]`.
    Move {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `LOADI A sBx`: `R[A] := sBx`, an integer.
    LoadI {
        /// `A`, the register written.
        dst: u8,
        /// `sBx`, the integer.
        value: i16,
    },
    /// `LOADF A sBx`: `R[A] := sBx`, as a float.
    LoadF {
        /// `A`, the register written.
        dst: u8,
        /// `sBx`, the float's integer value.
        value: i16,
    },
    /// `LOADK A Bx`: `R[A] := K[Bx]`.
    LoadK {
        /// `A`, the register written.
        dst: u8,
        /// `Bx`, the constant's index.
        constant: u16,
    },
    /// `LOADKX A`: `R[A] := K[Ax]`, where `Ax` is the operand of the `EXTRA` word that follows.
    LoadKx {
        /// `A`, the register written.
        dst: u8,
    },
    /// `LOADFALSE A`: `R[A] := false`.
    LoadFalse {
        /// `A`, the register written.
        dst: u8,
    },
    /// `LFALSESKIP A`: `R[A] := false`, then skip the next instruction.
    LFalseSkip {
        /// `A`, the register written.
        dst: u8,
    },
    /// `LOADTRUE A`: `R[A] := true`.
    LoadTrue {
        /// `A`, the register written.
        dst: u8,
    },
    /// `LOADNIL A B`: `R[A], ..., R[A+B-1] := nil`.
    LoadNil {
        /// `A`, the first register written.
        first: u8,
        /// `B`, how many registers are written.
        count: u8,
    },
    /// `UNASSIGN A B`: marks `R[A], ..., R[A+B-1]` as function-wide locals not yet assigned.
    Unassign {
        /// `A`, the first register marked.
        first: u8,
        /// `B`, how many registers are marked.
        count: u8,
    },
    /// `CHECKASSIGNED A Bx`: if `R[A]` is a local not yet assigned, raises
    /// `local 'name' read before assignment`, with the name `K[Bx-1]`, or `?` when `Bx` is 0.
    CheckAssigned {
        /// `A`, the register checked.
        src: u8,
        /// `Bx`, the index of the local's name among the constants plus 1, or 0 for none.
        name: u16,
    },
    /// `CHECKGLOBAL A Bx`: if `R[A]` isn't `nil`, raises `global 'name' already defined`, with the
    /// name `K[Bx-1]`, or `?` when `Bx` is 0.
    CheckGlobal {
        /// `A`, the register that holds the global's value.
        src: u8,
        /// `Bx`, the index of the global's name among the constants plus 1, or 0 for none.
        name: u16,
    },
    /// `GETUPVAL A B`: `R[A] := U[B]`.
    GetUpval {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the upvalue read.
        upvalue: u8,
    },
    /// `SETUPVAL A B`: `U[B] := R[A]`.
    SetUpval {
        /// `A`, the register read.
        src: u8,
        /// `B`, the upvalue written.
        upvalue: u8,
    },
    /// `SELF A`: `R[A] :=` the running closure.
    LoadSelf {
        /// `A`, the register written.
        dst: u8,
    },
    /// `GETTABUP A B C`: `R[A] := U[B][K[C]]`, where `K[C]` is a string.
    GetTabUp {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the upvalue that holds the table.
        upvalue: u8,
        /// `C`, the index of the key among the constants.
        key: u8,
    },
    /// `GETTABLE A B C`: `R[A] := R[B][R[C]]`.
    GetTable {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the value indexed.
        table: u8,
        /// `C`, the register that holds the key.
        key: u8,
    },
    /// `GETI A B sC`: `R[A] := R[B][sC]`.
    GetI {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the value indexed.
        table: u8,
        /// `sC`, the integer key.
        index: i8,
    },
    /// `GETFIELD A B C`: `R[A] := R[B][K[C]]`, where `K[C]` is a string.
    GetField {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the value indexed.
        table: u8,
        /// `C`, the index of the key among the constants.
        key: u8,
    },
    /// `SETTABUP A B C`: `U[A][K[B]] := R[C]`, where `K[B]` is a string.
    SetTabUp {
        /// `A`, the upvalue that holds the table.
        upvalue: u8,
        /// `B`, the index of the key among the constants.
        key: u8,
        /// `C`, the register read.
        src: u8,
    },
    /// `SETTABLE A B C`: `R[A][R[B]] := R[C]`.
    SetTable {
        /// `A`, the register that holds the value indexed.
        table: u8,
        /// `B`, the register that holds the key.
        key: u8,
        /// `C`, the register read.
        src: u8,
    },
    /// `SETI A sB C`: `R[A][sB] := R[C]`.
    SetI {
        /// `A`, the register that holds the value indexed.
        table: u8,
        /// `sB`, the integer key.
        index: i8,
        /// `C`, the register read.
        src: u8,
    },
    /// `SETFIELD A B C`: `R[A][K[B]] := R[C]`, where `K[B]` is a string.
    SetField {
        /// `A`, the register that holds the value indexed.
        table: u8,
        /// `B`, the index of the key among the constants.
        key: u8,
        /// `C`, the register read.
        src: u8,
    },
    /// `METHOD A B C`: `R[A+1] := R[B]`, then `R[A] := R[B][K[C]]`, where `K[C]` is a string,
    /// which sets up the call `R[B]:name(...)`.
    Method {
        /// `A`, the register that gets the method; `A+1` gets the object.
        dst: u8,
        /// `B`, the register that holds the object.
        object: u8,
        /// `C`, the index of the method's name among the constants.
        key: u8,
    },
    /// `NEWTABLE A B C`: `R[A] :=` a new table with room for `B` positional fields and `C`
    /// others.
    NewTable {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the room for positional fields.
        array: u8,
        /// `C`, the room for other fields.
        hash: u8,
    },
    /// `SETLIST A B`: `R[A][Ax+i] := R[A+1+i]` for each `i` from 0 to `B-1`, where `Ax` is the
    /// operand of the `EXTRA` word that follows; `B` of 0 stores every register up to the top.
    SetList {
        /// `A`, the register that holds the table.
        table: u8,
        /// `B`, how many values are stored, or 0 for every value up to the top.
        count: u8,
    },
    /// `NEWLIST A Bx`: `R[A] :=` a new empty list with room for `Bx` values.
    NewList {
        /// `A`, the register written.
        dst: u8,
        /// `Bx`, the room for values.
        capacity: u16,
    },
    /// `APPEND A B`: appends `R[A+1], ..., R[A+B]` to the list in `R[A]`; `B` of 0 appends every
    /// register up to the top.
    Append {
        /// `A`, the register that holds the list.
        list: u8,
        /// `B`, how many values are appended, or 0 for every value up to the top.
        count: u8,
    },
    /// `TUPLE A`: `R[A] :=` a tuple of the values of the list in `R[A]`.
    Tuple {
        /// `A`, the register that holds the list, and then the tuple.
        list: u8,
    },
    /// `ADD A B C`: `R[A] := R[B] + R[C]`.
    Add {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `SUB A B C`: `R[A] := R[B] - R[C]`.
    Sub {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `MUL A B C`: `R[A] := R[B] * R[C]`.
    Mul {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `MOD A B C`: `R[A] := R[B] % R[C]`.
    Mod {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `POW A B C`: `R[A] := R[B] ** R[C]`.
    Pow {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `DIV A B C`: `R[A] := R[B] / R[C]`.
    Div {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `IDIV A B C`: `R[A] := R[B] // R[C]`.
    IDiv {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `BAND A B C`: `R[A] := R[B] & R[C]`.
    BAnd {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `BOR A B C`: `R[A] := R[B] | R[C]`.
    BOr {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `BXOR A B C`: `R[A] := R[B] ^ R[C]`.
    BXor {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `SHL A B C`: `R[A] := R[B] << R[C]`.
    Shl {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `SHR A B C`: `R[A] := R[B] >> R[C]`.
    Shr {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the register that holds the right operand.
        rhs: u8,
    },
    /// `ADDK A B C`: `R[A] := R[B] + K[C]`.
    AddK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `SUBK A B C`: `R[A] := R[B] - K[C]`.
    SubK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `MULK A B C`: `R[A] := R[B] * K[C]`.
    MulK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `MODK A B C`: `R[A] := R[B] % K[C]`.
    ModK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `POWK A B C`: `R[A] := R[B] ** K[C]`.
    PowK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `DIVK A B C`: `R[A] := R[B] / K[C]`.
    DivK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `IDIVK A B C`: `R[A] := R[B] // K[C]`.
    IDivK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `BANDK A B C`: `R[A] := R[B] & K[C]`.
    BAndK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `BORK A B C`: `R[A] := R[B] | K[C]`.
    BOrK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `BXORK A B C`: `R[A] := R[B] ^ K[C]`.
    BXorK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `SHLK A B C`: `R[A] := R[B] << K[C]`.
    ShlK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `SHRK A B C`: `R[A] := R[B] >> K[C]`.
    ShrK {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `C`, the index of the right operand among the constants.
        constant: u8,
    },
    /// `ADDI A B sC`: `R[A] := R[B] + sC`.
    AddI {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the left operand.
        lhs: u8,
        /// `sC`, the integer added.
        value: i8,
    },
    /// `UNM A B`: `R[A] := -R[B]`.
    Unm {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `PLUS A B`: `R[A] := +R[B]`.
    Plus {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `BNOT A B`: `R[A] := ~R[B]`.
    BNot {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `NOT A B`: `R[A] := not R[B]`.
    Not {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `LEN A B`: `R[A] := #R[B]`.
    Len {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `REPR A B`: `R[A] :=` the string that an f-string field's `!r` writes for `R[B]`.
    Repr {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register read.
        src: u8,
    },
    /// `FORMAT A B C`: `R[A] :=` the string that an f-string field writes for `R[B]` with the
    /// format spec in `R[C]`.
    Format {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register that holds the value formatted.
        value: u8,
        /// `C`, the register that holds the format spec, a string.
        spec: u8,
    },
    /// `JOIN A B`: `R[A] :=` the strings that `tostring` gives for `R[A], ..., R[A+B-1]`, joined
    /// into one.
    Join {
        /// `A`, the first part, and the register written.
        first: u8,
        /// `B`, how many parts are joined.
        count: u8,
    },
    /// `JMP sJ`: jump `sJ` instructions.
    Jmp {
        /// `sJ`, the offset.
        offset: I24,
    },
    /// `EQ A B k`: if `(R[A] == R[B]) != k`, skip the next instruction.
    Eq {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `B`, the register that holds the right operand.
        rhs: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `LT A B k`: if `(R[A] < R[B]) != k`, skip the next instruction.
    Lt {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `B`, the register that holds the right operand.
        rhs: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `LE A B k`: if `(R[A] <= R[B]) != k`, skip the next instruction.
    Le {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `B`, the register that holds the right operand.
        rhs: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `EQK A B k`: if `(R[A] == K[B]) != k`, skip the next instruction.
    EqK {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `B`, the index of the right operand among the constants.
        constant: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `EQI A sB k`: if `(R[A] == sB) != k`, skip the next instruction.
    EqI {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `sB`, the integer on the right.
        value: i8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `LTI A sB k`: if `(R[A] < sB) != k`, skip the next instruction.
    LtI {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `sB`, the integer on the right.
        value: i8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `LEI A sB k`: if `(R[A] <= sB) != k`, skip the next instruction.
    LeI {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `sB`, the integer on the right.
        value: i8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `GTI A sB k`: if `(R[A] > sB) != k`, skip the next instruction.
    GtI {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `sB`, the integer on the right.
        value: i8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `GEI A sB k`: if `(R[A] >= sB) != k`, skip the next instruction.
    GeI {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `sB`, the integer on the right.
        value: i8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `IN A B k`: if `(R[A] in R[B]) != k`, skip the next instruction.
    In {
        /// `A`, the register that holds the value looked for.
        lhs: u8,
        /// `B`, the register that holds the value looked in.
        rhs: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `IS A B k`: if `(R[A] is R[B]) != k`, skip the next instruction.
    Is {
        /// `A`, the register that holds the left operand.
        lhs: u8,
        /// `B`, the register that holds the right operand.
        rhs: u8,
        /// `k`, the result that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `TEST A k`: if the truth of `R[A]` isn't `k`, skip the next instruction.
    Test {
        /// `A`, the register tested.
        src: u8,
        /// `k`, the truth that lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `TESTSET A B k`: if the truth of `R[B]` isn't `k`, skip the next instruction; otherwise
    /// `R[A] := R[B]`.
    TestSet {
        /// `A`, the register written.
        dst: u8,
        /// `B`, the register tested.
        src: u8,
        /// `k`, the truth that copies the value and lets the next instruction, a jump, run.
        jump_if: bool,
    },
    /// `CALL A B C`: `R[A], ..., R[A+C-2] := R[A](R[A+1], ..., R[A+B-1])`. `B` of 0 passes every
    /// register up to the top; `C` of 0 keeps every result and sets the top after the last.
    Call {
        /// `A`, the register that holds the function, and the first result.
        func: u8,
        /// `B`, the number of arguments plus 1, or 0 for every value up to the top.
        args: u8,
        /// `C`, the number of results kept plus 1, or 0 for every result.
        results: u8,
    },
    /// `TAILCALL A B`: `return R[A](R[A+1], ..., R[A+B-1])`, reusing the running function's
    /// frame. `B` of 0 passes every register up to the top.
    TailCall {
        /// `A`, the register that holds the function.
        func: u8,
        /// `B`, the number of arguments plus 1, or 0 for every value up to the top.
        args: u8,
    },
    /// `RETURN A B`: `return R[A], ..., R[A+B-2]`, after closing the frame's upvalues and
    /// `<close>` variables. `B` of 0 returns every register up to the top.
    Return {
        /// `A`, the first register returned.
        first: u8,
        /// `B`, the number of values plus 1, or 0 for every value up to the top.
        values: u8,
    },
    /// `RETURN0`: `return`, with no value.
    Return0,
    /// `RETURN1 A`: `return R[A]`.
    Return1 {
        /// `A`, the register returned.
        src: u8,
    },
    /// `VARARG A C`: `R[A], ..., R[A+C-2] :=` the call's extra arguments. `C` of 0 copies every
    /// one and sets the top after the last.
    Vararg {
        /// `A`, the first register written.
        dst: u8,
        /// `C`, the number of values plus 1, or 0 for every one.
        results: u8,
    },
    /// `VARARGTAB A B C`: `R[A], ..., R[A+C-2] := R[B][0], ..., R[B][n-1]`, where `R[B]` is the
    /// function's vararg table and `n` its field `n`. `C` of 0 copies all `n` and sets the top
    /// after the last.
    VarargTab {
        /// `A`, the first register written.
        dst: u8,
        /// `B`, the register that holds the vararg table.
        table: u8,
        /// `C`, the number of values plus 1, or 0 for every one.
        results: u8,
    },
    /// `VARARGPACK A`: `R[A] :=` a new table that holds the call's extra arguments at 0 to `n-1`,
    /// and `n`, their count, in its field `n`: the vararg table of a named `...`.
    VarargPack {
        /// `A`, the register written.
        dst: u8,
    },
    /// `FORPREP A Bx`: checks a numeric `for`'s start, stop, and step in `R[A]`, `R[A+1]`, and
    /// `R[A+2]`. If the loop makes no pass, jump `Bx+1` instructions, past its `FORLOOP`;
    /// otherwise keep the loop's state in `R[A]` and `R[A+1]`, and `R[A+2] :=` the first value.
    ForPrep {
        /// `A`, the first of the loop's three registers: two of its state, then its variable.
        base: u8,
        /// `Bx`, the number of instructions in the loop's body.
        skip: u16,
    },
    /// `FORLOOP A Bx`: steps a numeric `for`. If the loop makes another pass, `R[A+2] :=` the next
    /// value, and jump back `Bx` instructions.
    ForLoop {
        /// `A`, the first of the loop's three registers.
        base: u8,
        /// `Bx`, the number of instructions to jump back.
        back: u16,
    },
    /// `TFORPREP A Bx`: swaps a generic `for`'s control value, `R[A+2]`, and its closing value,
    /// `R[A+3]`, marks the closing value, now in `R[A+2]`, as a `<close>` variable, and jumps
    /// `Bx` instructions, to its `TFORCALL`.
    TForPrep {
        /// `A`, the first of the loop's four registers: its iterator, its state, and its control
        /// value and closing value, which it swaps.
        base: u8,
        /// `Bx`, the number of instructions to jump.
        skip: u16,
    },
    /// `TFORCALL A C`: `R[A+3], ..., R[A+2+C] := R[A](R[A+1], R[A+3])`, a generic `for`'s next
    /// values, of which the first is its new control value.
    TForCall {
        /// `A`, the first of the loop's registers.
        base: u8,
        /// `C`, the number of the loop's variables.
        results: u8,
    },
    /// `TFORLOOP A Bx`: if `R[A+3]`, a generic `for`'s control value, isn't `nil`, jump back `Bx`
    /// instructions.
    TForLoop {
        /// `A`, the first of the loop's registers.
        base: u8,
        /// `Bx`, the number of instructions to jump back.
        back: u16,
    },
    /// `CLOSURE A Bx`: `R[A] :=` a new closure of the prototype's child `Bx`.
    Closure {
        /// `A`, the register written.
        dst: u8,
        /// `Bx`, the index of the child prototype.
        child: u16,
    },
    /// `CLOSE A`: closes every upvalue and `<close>` variable from `R[A]` up.
    Close {
        /// `A`, the first register closed.
        first: u8,
    },
    /// `TBC A`: marks `R[A]` as a `<close>` variable.
    Tbc {
        /// `A`, the register marked.
        src: u8,
    },
    /// `EXTRA Ax`: no effect of its own; `Ax` is the wider operand of the `LOADKX` or `SETLIST`
    /// before it.
    Extra {
        /// `Ax`, the operand.
        value: U24,
    },
}

impl Instruction {
    /// Returns the instruction's opcode.
    #[must_use]
    pub fn opcode(self) -> Opcode {
        self.parts().0
    }

    /// Packs the instruction into a 32-bit word: the opcode's byte in the low byte, and the
    /// operands in the other three as its [`Form`](crate::Form) places them.
    #[must_use]
    pub fn encode(self) -> u32 {
        let (opcode, [a, b, c]) = self.parts();
        u32::from_le_bytes([opcode.byte(), a, b, c])
    }

    /// Unpacks a 32-bit word into the instruction that encodes to it.
    ///
    /// Every instruction encodes to exactly one word, so a word that decodes encodes back to
    /// itself, and every word decodes to an instruction or an error, never a panic.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownOpcode`] if the word's low byte names no [`Opcode`], and
    /// [`Error::InvalidOperand`] if an operand that the opcode doesn't use isn't 0, or a flag
    /// operand `k` is neither 0 nor 1.
    pub fn decode(word: u32) -> Result<Self, Error> {
        let [byte, a, b, c] = word.to_le_bytes();
        let opcode = Opcode::from_byte(byte).ok_or(Error::UnknownOpcode { byte })?;
        let instruction = Self::from_fields(opcode, [a, b, c]);
        if instruction.encode() == word {
            Ok(instruction)
        } else {
            Err(Error::InvalidOperand { opcode, word })
        }
    }

    /// Builds the instruction of `opcode` from a word's three operand bytes, reading each operand
    /// its form gives the opcode, and ignoring the bits it doesn't use; [`Instruction::decode`]
    /// checks that the instruction encodes back to the word.
    fn from_fields(opcode: Opcode, [a, b, c]: [u8; 3]) -> Self {
        let bx = u16::from_le_bytes([b, c]);
        let sbx = i16::from_le_bytes([b, c]);
        let sb = i8::from_le_bytes([b]);
        let sc = i8::from_le_bytes([c]);
        let k = c != 0;
        // The 24 bits of `sJ` sit at the top of the word, so an arithmetic shift of the word as an
        // `i32` extends the sign of the highest one.
        let sj = I24(i32::from_le_bytes([0, a, b, c]) >> 8);
        let ax = U24(u32::from_le_bytes([a, b, c, 0]));
        match opcode {
            Opcode::Move => Self::Move { dst: a, src: b },
            Opcode::LoadI => Self::LoadI { dst: a, value: sbx },
            Opcode::LoadF => Self::LoadF { dst: a, value: sbx },
            Opcode::LoadK => Self::LoadK {
                dst: a,
                constant: bx,
            },
            Opcode::LoadKx => Self::LoadKx { dst: a },
            Opcode::LoadFalse => Self::LoadFalse { dst: a },
            Opcode::LFalseSkip => Self::LFalseSkip { dst: a },
            Opcode::LoadTrue => Self::LoadTrue { dst: a },
            Opcode::LoadNil => Self::LoadNil { first: a, count: b },
            Opcode::Unassign => Self::Unassign { first: a, count: b },
            Opcode::CheckAssigned => Self::CheckAssigned { src: a, name: bx },
            Opcode::CheckGlobal => Self::CheckGlobal { src: a, name: bx },
            Opcode::GetUpval => Self::GetUpval { dst: a, upvalue: b },
            Opcode::SetUpval => Self::SetUpval { src: a, upvalue: b },
            Opcode::LoadSelf => Self::LoadSelf { dst: a },
            Opcode::GetTabUp => Self::GetTabUp {
                dst: a,
                upvalue: b,
                key: c,
            },
            Opcode::GetTable => Self::GetTable {
                dst: a,
                table: b,
                key: c,
            },
            Opcode::GetI => Self::GetI {
                dst: a,
                table: b,
                index: sc,
            },
            Opcode::GetField => Self::GetField {
                dst: a,
                table: b,
                key: c,
            },
            Opcode::SetTabUp => Self::SetTabUp {
                upvalue: a,
                key: b,
                src: c,
            },
            Opcode::SetTable => Self::SetTable {
                table: a,
                key: b,
                src: c,
            },
            Opcode::SetI => Self::SetI {
                table: a,
                index: sb,
                src: c,
            },
            Opcode::SetField => Self::SetField {
                table: a,
                key: b,
                src: c,
            },
            Opcode::Method => Self::Method {
                dst: a,
                object: b,
                key: c,
            },
            Opcode::NewTable => Self::NewTable {
                dst: a,
                array: b,
                hash: c,
            },
            Opcode::SetList => Self::SetList { table: a, count: b },
            Opcode::NewList => Self::NewList {
                dst: a,
                capacity: bx,
            },
            Opcode::Append => Self::Append { list: a, count: b },
            Opcode::Tuple => Self::Tuple { list: a },
            Opcode::Add => Self::Add {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Sub => Self::Sub {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Mul => Self::Mul {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Mod => Self::Mod {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Pow => Self::Pow {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Div => Self::Div {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::IDiv => Self::IDiv {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::BAnd => Self::BAnd {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::BOr => Self::BOr {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::BXor => Self::BXor {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Shl => Self::Shl {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::Shr => Self::Shr {
                dst: a,
                lhs: b,
                rhs: c,
            },
            Opcode::AddK => Self::AddK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::SubK => Self::SubK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::MulK => Self::MulK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::ModK => Self::ModK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::PowK => Self::PowK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::DivK => Self::DivK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::IDivK => Self::IDivK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::BAndK => Self::BAndK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::BOrK => Self::BOrK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::BXorK => Self::BXorK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::ShlK => Self::ShlK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::ShrK => Self::ShrK {
                dst: a,
                lhs: b,
                constant: c,
            },
            Opcode::AddI => Self::AddI {
                dst: a,
                lhs: b,
                value: sc,
            },
            Opcode::Unm => Self::Unm { dst: a, src: b },
            Opcode::Plus => Self::Plus { dst: a, src: b },
            Opcode::BNot => Self::BNot { dst: a, src: b },
            Opcode::Not => Self::Not { dst: a, src: b },
            Opcode::Len => Self::Len { dst: a, src: b },
            Opcode::Repr => Self::Repr { dst: a, src: b },
            Opcode::Format => Self::Format {
                dst: a,
                value: b,
                spec: c,
            },
            Opcode::Join => Self::Join { first: a, count: b },
            Opcode::Jmp => Self::Jmp { offset: sj },
            Opcode::Eq => Self::Eq {
                lhs: a,
                rhs: b,
                jump_if: k,
            },
            Opcode::Lt => Self::Lt {
                lhs: a,
                rhs: b,
                jump_if: k,
            },
            Opcode::Le => Self::Le {
                lhs: a,
                rhs: b,
                jump_if: k,
            },
            Opcode::EqK => Self::EqK {
                lhs: a,
                constant: b,
                jump_if: k,
            },
            Opcode::EqI => Self::EqI {
                lhs: a,
                value: sb,
                jump_if: k,
            },
            Opcode::LtI => Self::LtI {
                lhs: a,
                value: sb,
                jump_if: k,
            },
            Opcode::LeI => Self::LeI {
                lhs: a,
                value: sb,
                jump_if: k,
            },
            Opcode::GtI => Self::GtI {
                lhs: a,
                value: sb,
                jump_if: k,
            },
            Opcode::GeI => Self::GeI {
                lhs: a,
                value: sb,
                jump_if: k,
            },
            Opcode::In => Self::In {
                lhs: a,
                rhs: b,
                jump_if: k,
            },
            Opcode::Is => Self::Is {
                lhs: a,
                rhs: b,
                jump_if: k,
            },
            Opcode::Test => Self::Test { src: a, jump_if: k },
            Opcode::TestSet => Self::TestSet {
                dst: a,
                src: b,
                jump_if: k,
            },
            Opcode::Call => Self::Call {
                func: a,
                args: b,
                results: c,
            },
            Opcode::TailCall => Self::TailCall { func: a, args: b },
            Opcode::Return => Self::Return {
                first: a,
                values: b,
            },
            Opcode::Return0 => Self::Return0,
            Opcode::Return1 => Self::Return1 { src: a },
            Opcode::Vararg => Self::Vararg { dst: a, results: c },
            Opcode::VarargTab => Self::VarargTab {
                dst: a,
                table: b,
                results: c,
            },
            Opcode::VarargPack => Self::VarargPack { dst: a },
            Opcode::ForPrep => Self::ForPrep { base: a, skip: bx },
            Opcode::ForLoop => Self::ForLoop { base: a, back: bx },
            Opcode::TForPrep => Self::TForPrep { base: a, skip: bx },
            Opcode::TForCall => Self::TForCall {
                base: a,
                results: c,
            },
            Opcode::TForLoop => Self::TForLoop { base: a, back: bx },
            Opcode::Closure => Self::Closure { dst: a, child: bx },
            Opcode::Close => Self::Close { first: a },
            Opcode::Tbc => Self::Tbc { src: a },
            Opcode::Extra => Self::Extra { value: ax },
        }
    }

    /// Returns the instruction's opcode and the three operand bytes of its word, `A`, `B`, and
    /// `C`, with every operand the opcode doesn't use at 0.
    fn parts(self) -> (Opcode, [u8; 3]) {
        match self {
            Self::Move { dst, src } => (Opcode::Move, [dst, src, 0]),
            Self::LoadI { dst, value } => (Opcode::LoadI, wide(dst, value.to_le_bytes())),
            Self::LoadF { dst, value } => (Opcode::LoadF, wide(dst, value.to_le_bytes())),
            Self::LoadK { dst, constant } => (Opcode::LoadK, wide(dst, constant.to_le_bytes())),
            Self::LoadKx { dst } => (Opcode::LoadKx, [dst, 0, 0]),
            Self::LoadFalse { dst } => (Opcode::LoadFalse, [dst, 0, 0]),
            Self::LFalseSkip { dst } => (Opcode::LFalseSkip, [dst, 0, 0]),
            Self::LoadTrue { dst } => (Opcode::LoadTrue, [dst, 0, 0]),
            Self::LoadNil { first, count } => (Opcode::LoadNil, [first, count, 0]),
            Self::Unassign { first, count } => (Opcode::Unassign, [first, count, 0]),
            Self::CheckAssigned { src, name } => {
                (Opcode::CheckAssigned, wide(src, name.to_le_bytes()))
            }
            Self::CheckGlobal { src, name } => (Opcode::CheckGlobal, wide(src, name.to_le_bytes())),
            Self::GetUpval { dst, upvalue } => (Opcode::GetUpval, [dst, upvalue, 0]),
            Self::SetUpval { src, upvalue } => (Opcode::SetUpval, [src, upvalue, 0]),
            Self::LoadSelf { dst } => (Opcode::LoadSelf, [dst, 0, 0]),
            Self::GetTabUp { dst, upvalue, key } => (Opcode::GetTabUp, [dst, upvalue, key]),
            Self::GetTable { dst, table, key } => (Opcode::GetTable, [dst, table, key]),
            Self::GetI { dst, table, index } => (Opcode::GetI, [dst, table, signed(index)]),
            Self::GetField { dst, table, key } => (Opcode::GetField, [dst, table, key]),
            Self::SetTabUp { upvalue, key, src } => (Opcode::SetTabUp, [upvalue, key, src]),
            Self::SetTable { table, key, src } => (Opcode::SetTable, [table, key, src]),
            Self::SetI { table, index, src } => (Opcode::SetI, [table, signed(index), src]),
            Self::SetField { table, key, src } => (Opcode::SetField, [table, key, src]),
            Self::Method { dst, object, key } => (Opcode::Method, [dst, object, key]),
            Self::NewTable { dst, array, hash } => (Opcode::NewTable, [dst, array, hash]),
            Self::SetList { table, count } => (Opcode::SetList, [table, count, 0]),
            Self::NewList { dst, capacity } => (Opcode::NewList, wide(dst, capacity.to_le_bytes())),
            Self::Append { list, count } => (Opcode::Append, [list, count, 0]),
            Self::Tuple { list } => (Opcode::Tuple, [list, 0, 0]),
            Self::Add { dst, lhs, rhs } => (Opcode::Add, [dst, lhs, rhs]),
            Self::Sub { dst, lhs, rhs } => (Opcode::Sub, [dst, lhs, rhs]),
            Self::Mul { dst, lhs, rhs } => (Opcode::Mul, [dst, lhs, rhs]),
            Self::Mod { dst, lhs, rhs } => (Opcode::Mod, [dst, lhs, rhs]),
            Self::Pow { dst, lhs, rhs } => (Opcode::Pow, [dst, lhs, rhs]),
            Self::Div { dst, lhs, rhs } => (Opcode::Div, [dst, lhs, rhs]),
            Self::IDiv { dst, lhs, rhs } => (Opcode::IDiv, [dst, lhs, rhs]),
            Self::BAnd { dst, lhs, rhs } => (Opcode::BAnd, [dst, lhs, rhs]),
            Self::BOr { dst, lhs, rhs } => (Opcode::BOr, [dst, lhs, rhs]),
            Self::BXor { dst, lhs, rhs } => (Opcode::BXor, [dst, lhs, rhs]),
            Self::Shl { dst, lhs, rhs } => (Opcode::Shl, [dst, lhs, rhs]),
            Self::Shr { dst, lhs, rhs } => (Opcode::Shr, [dst, lhs, rhs]),
            Self::AddK { dst, lhs, constant } => (Opcode::AddK, [dst, lhs, constant]),
            Self::SubK { dst, lhs, constant } => (Opcode::SubK, [dst, lhs, constant]),
            Self::MulK { dst, lhs, constant } => (Opcode::MulK, [dst, lhs, constant]),
            Self::ModK { dst, lhs, constant } => (Opcode::ModK, [dst, lhs, constant]),
            Self::PowK { dst, lhs, constant } => (Opcode::PowK, [dst, lhs, constant]),
            Self::DivK { dst, lhs, constant } => (Opcode::DivK, [dst, lhs, constant]),
            Self::IDivK { dst, lhs, constant } => (Opcode::IDivK, [dst, lhs, constant]),
            Self::BAndK { dst, lhs, constant } => (Opcode::BAndK, [dst, lhs, constant]),
            Self::BOrK { dst, lhs, constant } => (Opcode::BOrK, [dst, lhs, constant]),
            Self::BXorK { dst, lhs, constant } => (Opcode::BXorK, [dst, lhs, constant]),
            Self::ShlK { dst, lhs, constant } => (Opcode::ShlK, [dst, lhs, constant]),
            Self::ShrK { dst, lhs, constant } => (Opcode::ShrK, [dst, lhs, constant]),
            Self::AddI { dst, lhs, value } => (Opcode::AddI, [dst, lhs, signed(value)]),
            Self::Unm { dst, src } => (Opcode::Unm, [dst, src, 0]),
            Self::Plus { dst, src } => (Opcode::Plus, [dst, src, 0]),
            Self::BNot { dst, src } => (Opcode::BNot, [dst, src, 0]),
            Self::Not { dst, src } => (Opcode::Not, [dst, src, 0]),
            Self::Len { dst, src } => (Opcode::Len, [dst, src, 0]),
            Self::Repr { dst, src } => (Opcode::Repr, [dst, src, 0]),
            Self::Format { dst, value, spec } => (Opcode::Format, [dst, value, spec]),
            Self::Join { first, count } => (Opcode::Join, [first, count, 0]),
            Self::Jmp { offset } => (Opcode::Jmp, low_three(offset.0.to_le_bytes())),
            Self::Eq { lhs, rhs, jump_if } => (Opcode::Eq, [lhs, rhs, u8::from(jump_if)]),
            Self::Lt { lhs, rhs, jump_if } => (Opcode::Lt, [lhs, rhs, u8::from(jump_if)]),
            Self::Le { lhs, rhs, jump_if } => (Opcode::Le, [lhs, rhs, u8::from(jump_if)]),
            Self::EqK {
                lhs,
                constant,
                jump_if,
            } => (Opcode::EqK, [lhs, constant, u8::from(jump_if)]),
            Self::EqI {
                lhs,
                value,
                jump_if,
            } => (Opcode::EqI, [lhs, signed(value), u8::from(jump_if)]),
            Self::LtI {
                lhs,
                value,
                jump_if,
            } => (Opcode::LtI, [lhs, signed(value), u8::from(jump_if)]),
            Self::LeI {
                lhs,
                value,
                jump_if,
            } => (Opcode::LeI, [lhs, signed(value), u8::from(jump_if)]),
            Self::GtI {
                lhs,
                value,
                jump_if,
            } => (Opcode::GtI, [lhs, signed(value), u8::from(jump_if)]),
            Self::GeI {
                lhs,
                value,
                jump_if,
            } => (Opcode::GeI, [lhs, signed(value), u8::from(jump_if)]),
            Self::In { lhs, rhs, jump_if } => (Opcode::In, [lhs, rhs, u8::from(jump_if)]),
            Self::Is { lhs, rhs, jump_if } => (Opcode::Is, [lhs, rhs, u8::from(jump_if)]),
            Self::Test { src, jump_if } => (Opcode::Test, [src, 0, u8::from(jump_if)]),
            Self::TestSet { dst, src, jump_if } => (Opcode::TestSet, [dst, src, u8::from(jump_if)]),
            Self::Call {
                func,
                args,
                results,
            } => (Opcode::Call, [func, args, results]),
            Self::TailCall { func, args } => (Opcode::TailCall, [func, args, 0]),
            Self::Return { first, values } => (Opcode::Return, [first, values, 0]),
            Self::Return0 => (Opcode::Return0, [0, 0, 0]),
            Self::Return1 { src } => (Opcode::Return1, [src, 0, 0]),
            Self::Vararg { dst, results } => (Opcode::Vararg, [dst, 0, results]),
            Self::VarargTab {
                dst,
                table,
                results,
            } => (Opcode::VarargTab, [dst, table, results]),
            Self::VarargPack { dst } => (Opcode::VarargPack, [dst, 0, 0]),
            Self::ForPrep { base, skip } => (Opcode::ForPrep, wide(base, skip.to_le_bytes())),
            Self::ForLoop { base, back } => (Opcode::ForLoop, wide(base, back.to_le_bytes())),
            Self::TForPrep { base, skip } => (Opcode::TForPrep, wide(base, skip.to_le_bytes())),
            Self::TForCall { base, results } => (Opcode::TForCall, [base, 0, results]),
            Self::TForLoop { base, back } => (Opcode::TForLoop, wide(base, back.to_le_bytes())),
            Self::Closure { dst, child } => (Opcode::Closure, wide(dst, child.to_le_bytes())),
            Self::Close { first } => (Opcode::Close, [first, 0, 0]),
            Self::Tbc { src } => (Opcode::Tbc, [src, 0, 0]),
            Self::Extra { value } => (Opcode::Extra, low_three(value.0.to_le_bytes())),
        }
    }
}

/// Returns the operand bytes of a word that holds the 8-bit operand `a` and a 16-bit operand,
/// `Bx` or `sBx`, given as its two bytes in little-endian order.
const fn wide(a: u8, [low, high]: [u8; 2]) -> [u8; 3] {
    [a, low, high]
}

/// Returns the operand bytes of a word that holds a 24-bit operand, `sJ` or `Ax`, given as the four
/// bytes of a 32-bit number in little-endian order whose value fits in 24 bits.
const fn low_three([low, middle, high, _]: [u8; 4]) -> [u8; 3] {
    [low, middle, high]
}

/// Returns the byte that holds the signed 8-bit operand `value`, in two's complement.
const fn signed(value: i8) -> u8 {
    let [byte] = value.to_le_bytes();
    byte
}
