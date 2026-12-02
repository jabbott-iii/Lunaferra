//! The interpreter's loop: it fetches each instruction of the running frame, decodes it, and runs
//! it. It is a module of its own because it holds a function for each kind of instruction, which
//! the rest of the state's code doesn't need to see.
//!
//! Every handler reads its registers through the stack's checked accessors, so code that breaks
//! the bytecode's rules reads `nil` or raises [`Error::InvalidCode`] instead of panicking.

use std::mem;

use lunaferra_bytecode::{Instruction, UpvalueDesc};

use super::{FRAME_CHARGE, Frame, Vm, for_loop, operators};
use crate::function::Cell;
use crate::meter;
use crate::number::{self, Arithmetic, Bitwise};
use crate::stack::MAX_SLOTS;
use crate::{Arenas, Error, Handle, Value};

/// The largest count a named vararg table's field `n` may hold: PUC-Rio Lua 5.5.1's `INT_MAX / 2`.
const MAX_VARARGS: i64 = 1_073_741_823;

/// Returns `None`: after the instruction, the running frame goes on.
const fn running((): ()) -> Option<usize> {
    None
}

/// Returns the stack slot of `register` in `frame`.
pub(super) fn slot(frame: &Frame, register: u8) -> usize {
    frame.base + usize::from(register)
}

/// Returns `count` as an integer value.
pub(super) fn integer(count: usize) -> Value {
    Value::Integer(i64::try_from(count).unwrap_or(i64::MAX))
}

/// Returns the index of the instruction `offset` instructions from `pc`, or one past every
/// instruction when that would be before the first.
fn jump(pc: usize, offset: i32) -> usize {
    isize::try_from(offset)
        .ok()
        .and_then(|offset| pc.checked_add_signed(offset))
        .unwrap_or(usize::MAX)
}

/// The right operand of a binary operator: a register, a constant, or a small integer in the
/// instruction itself.
#[derive(Clone, Copy, Debug)]
enum Operand {
    Register(u8),
    Constant(u8),
    Integer(i8),
}

/// A binary operator: arithmetic or bitwise.
#[derive(Clone, Copy, Debug)]
enum Binary {
    Arithmetic(Arithmetic),
    Bitwise(Bitwise),
}

impl From<Arithmetic> for Binary {
    fn from(op: Arithmetic) -> Self {
        Self::Arithmetic(op)
    }
}

impl From<Bitwise> for Binary {
    fn from(op: Bitwise) -> Self {
        Self::Bitwise(op)
    }
}

/// Returns the index of the instruction `count` instructions before `pc`, or one past every
/// instruction when that would be before the first.
fn back(pc: usize, count: u16) -> usize {
    pc.checked_sub(usize::from(count)).unwrap_or(usize::MAX)
}

impl Vm {
    /// Runs `frame`, and the frames it calls, until it returns, and returns the number of results
    /// it left at its function's slot.
    pub(super) fn execute(&mut self, mut frame: Frame) -> Result<usize, Error> {
        loop {
            if let Some(results) = self.step(&mut frame)? {
                return Ok(results);
            }
        }
    }

    /// Runs the running frame's next instruction. Returns the number of results when it returned
    /// from the frame the host called.
    fn step(&mut self, frame: &mut Frame) -> Result<Option<usize>, Error> {
        let instruction = self.fetch(frame)?;
        match instruction {
            Instruction::Move { dst, src } => self
                .copy_to(slot(frame, dst), self.register(frame, src))
                .map(running),
            Instruction::LoadI { dst, value } => self
                .put(slot(frame, dst), Value::Integer(i64::from(value)))
                .map(running),
            Instruction::LoadF { dst, value } => self
                .put(slot(frame, dst), Value::Float(f64::from(value)))
                .map(running),
            Instruction::LoadK { dst, constant } => self
                .copy_to(
                    slot(frame, dst),
                    self.constant(frame, usize::from(constant)),
                )
                .map(running),
            Instruction::LoadKx { dst } => self
                .extra(frame)
                .and_then(|index| self.copy_to(slot(frame, dst), self.constant(frame, index)))
                .map(running),
            Instruction::LoadFalse { dst } => self
                .put(slot(frame, dst), Value::Boolean(false))
                .map(running),
            Instruction::LFalseSkip { dst } => {
                frame.pc = frame.pc.saturating_add(1);
                self.put(slot(frame, dst), Value::Boolean(false))
                    .map(running)
            }
            Instruction::LoadTrue { dst } => self
                .put(slot(frame, dst), Value::Boolean(true))
                .map(running),
            Instruction::LoadNil { first, count } => {
                self.fill(frame, first, count, Value::Nil).map(running)
            }
            Instruction::Unassign { first, count } => self
                .fill(frame, first, count, Value::Unassigned)
                .map(running),
            Instruction::CheckAssigned { src, name } => {
                if self.register(frame, src) == Value::Unassigned {
                    Err(Error::ReadBeforeAssignment(self.name(frame, name)))
                } else {
                    Ok(None)
                }
            }
            Instruction::CheckGlobal { src, name } => {
                if self.register(frame, src) == Value::Nil {
                    Ok(None)
                } else {
                    Err(Error::GlobalAlreadyDefined(self.name(frame, name)))
                }
            }
            Instruction::GetUpval { dst, upvalue } => self
                .copy_to(slot(frame, dst), self.upvalue(frame, upvalue))
                .map(running),
            Instruction::SetUpval { src, upvalue } => self
                .set_upvalue(frame, upvalue, self.register(frame, src))
                .map(running),
            Instruction::LoadSelf { dst } => self
                .copy_to(slot(frame, dst), Value::Function(frame.closure))
                .map(running),
            Instruction::GetTabUp { dst, upvalue, key } => self
                .get_into(
                    slot(frame, dst),
                    self.upvalue(frame, upvalue),
                    self.constant(frame, usize::from(key)),
                )
                .map(running),
            Instruction::GetTable { dst, table, key } => self
                .get_into(
                    slot(frame, dst),
                    self.register(frame, table),
                    self.register(frame, key),
                )
                .map(running),
            Instruction::GetI { dst, table, index } => self
                .get_into(
                    slot(frame, dst),
                    self.register(frame, table),
                    Value::Integer(i64::from(index)),
                )
                .map(running),
            Instruction::GetField { dst, table, key } => self
                .get_into(
                    slot(frame, dst),
                    self.register(frame, table),
                    self.constant(frame, usize::from(key)),
                )
                .map(running),
            Instruction::SetTabUp { upvalue, key, src } => self
                .set_into(
                    self.upvalue(frame, upvalue),
                    self.constant(frame, usize::from(key)),
                    self.register(frame, src),
                )
                .map(running),
            Instruction::SetTable { table, key, src } => self
                .set_into(
                    self.register(frame, table),
                    self.register(frame, key),
                    self.register(frame, src),
                )
                .map(running),
            Instruction::SetI { table, index, src } => self
                .set_into(
                    self.register(frame, table),
                    Value::Integer(i64::from(index)),
                    self.register(frame, src),
                )
                .map(running),
            Instruction::SetField { table, key, src } => self
                .set_into(
                    self.register(frame, table),
                    self.constant(frame, usize::from(key)),
                    self.register(frame, src),
                )
                .map(running),
            Instruction::Method { dst, object, key } => {
                self.method(frame, dst, object, key).map(running)
            }
            Instruction::NewTable { dst, array, hash } => self
                .heap
                .create_table(usize::from(array), usize::from(hash))
                .and_then(|table| self.put(slot(frame, dst), table))
                .map(running),
            Instruction::SetList { table, count } => {
                self.set_list(frame, table, count).map(running)
            }
            Instruction::Jmp { offset } => {
                frame.pc = jump(frame.pc, offset.get());
                Ok(None)
            }
            Instruction::Call {
                func,
                args,
                results,
            } => {
                let at = slot(frame, func);
                let count = self.count(at + 1, args);
                self.invoke(frame, at, count, results.checked_sub(1))
                    .map(running)
            }
            Instruction::TailCall { func, args } => self.tail_call(frame, func, args),
            Instruction::Return { first, values } => {
                let start = slot(frame, first);
                let count = self.count(start, values);
                self.leave(frame, start, count)
            }
            Instruction::Return0 => {
                let base = frame.base;
                self.leave(frame, base, 0)
            }
            Instruction::Return1 { src } => {
                let at = slot(frame, src);
                self.leave(frame, at, 1)
            }
            Instruction::Vararg { dst, results } => self.vararg(frame, dst, results).map(running),
            Instruction::VarargTab {
                dst,
                table,
                results,
            } => self.vararg_table(frame, dst, table, results).map(running),
            Instruction::VarargPack { dst } => self.vararg_pack(frame, dst).map(running),
            Instruction::ForPrep { base, skip } => self.for_prep(frame, base, skip).map(running),
            Instruction::ForLoop { base, back } => self.for_loop(frame, base, back).map(running),
            Instruction::TForPrep { base, skip } => self.tfor_prep(frame, base, skip).map(running),
            Instruction::TForCall { base, results } => {
                self.tfor_call(frame, base, results).map(running)
            }
            Instruction::TForLoop { base, back: count } => {
                if self.stack.get(slot(frame, base) + 3) != Value::Nil {
                    frame.pc = back(frame.pc, count);
                }
                Ok(None)
            }
            Instruction::Closure { dst, child } => self.closure(frame, dst, child).map(running),
            Instruction::Close { first } => self.close(slot(frame, first)).map(running),
            Instruction::Tbc { src } => self.check_closable(frame, usize::from(src)).map(running),
            Instruction::Extra { .. } => Err(Error::InvalidCode),
            Instruction::Add { dst, lhs, rhs } => {
                self.binary(frame, dst, Arithmetic::Add, lhs, Operand::Register(rhs))
            }
            Instruction::Sub { dst, lhs, rhs } => self.binary(
                frame,
                dst,
                Arithmetic::Subtract,
                lhs,
                Operand::Register(rhs),
            ),
            Instruction::Mul { dst, lhs, rhs } => self.binary(
                frame,
                dst,
                Arithmetic::Multiply,
                lhs,
                Operand::Register(rhs),
            ),
            Instruction::Mod { dst, lhs, rhs } => {
                self.binary(frame, dst, Arithmetic::Modulo, lhs, Operand::Register(rhs))
            }
            Instruction::Pow { dst, lhs, rhs } => {
                self.binary(frame, dst, Arithmetic::Power, lhs, Operand::Register(rhs))
            }
            Instruction::Div { dst, lhs, rhs } => {
                self.binary(frame, dst, Arithmetic::Divide, lhs, Operand::Register(rhs))
            }
            Instruction::IDiv { dst, lhs, rhs } => self.binary(
                frame,
                dst,
                Arithmetic::FloorDivide,
                lhs,
                Operand::Register(rhs),
            ),
            Instruction::BAnd { dst, lhs, rhs } => {
                self.binary(frame, dst, Bitwise::And, lhs, Operand::Register(rhs))
            }
            Instruction::BOr { dst, lhs, rhs } => {
                self.binary(frame, dst, Bitwise::Or, lhs, Operand::Register(rhs))
            }
            Instruction::BXor { dst, lhs, rhs } => {
                self.binary(frame, dst, Bitwise::Xor, lhs, Operand::Register(rhs))
            }
            Instruction::Shl { dst, lhs, rhs } => {
                self.binary(frame, dst, Bitwise::ShiftLeft, lhs, Operand::Register(rhs))
            }
            Instruction::Shr { dst, lhs, rhs } => {
                self.binary(frame, dst, Bitwise::ShiftRight, lhs, Operand::Register(rhs))
            }
            Instruction::AddK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Add,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::SubK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Subtract,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::MulK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Multiply,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::ModK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Modulo,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::PowK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Power,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::DivK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::Divide,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::IDivK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Arithmetic::FloorDivide,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::BAndK { dst, lhs, constant } => {
                self.binary(frame, dst, Bitwise::And, lhs, Operand::Constant(constant))
            }
            Instruction::BOrK { dst, lhs, constant } => {
                self.binary(frame, dst, Bitwise::Or, lhs, Operand::Constant(constant))
            }
            Instruction::BXorK { dst, lhs, constant } => {
                self.binary(frame, dst, Bitwise::Xor, lhs, Operand::Constant(constant))
            }
            Instruction::ShlK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Bitwise::ShiftLeft,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::ShrK { dst, lhs, constant } => self.binary(
                frame,
                dst,
                Bitwise::ShiftRight,
                lhs,
                Operand::Constant(constant),
            ),
            Instruction::AddI { dst, lhs, value } => {
                self.binary(frame, dst, Arithmetic::Add, lhs, Operand::Integer(value))
            }
            Instruction::Unm { dst, src } => {
                self.unary(frame, dst, src, number::negate).map(running)
            }
            Instruction::Plus { dst, src } => {
                self.unary(frame, dst, src, number::plus).map(running)
            }
            Instruction::BNot { dst, src } => {
                self.unary(frame, dst, src, number::bit_not).map(running)
            }
            Instruction::Not { dst, src } => self.not(frame, dst, src).map(running),
            Instruction::Len { dst, src } => self.length(frame, dst, src).map(running),
            Instruction::Repr { dst, src } => self.repr(frame, dst, src).map(running),
            Instruction::Join { first, count } => self.join(frame, first, count).map(running),
            Instruction::Eq { lhs, rhs, jump_if } | Instruction::Is { lhs, rhs, jump_if } => self
                .heap
                .raw_equal(self.register(frame, lhs), self.register(frame, rhs))
                .map(|equal| operators::branch(frame, equal, jump_if)),
            Instruction::EqK {
                lhs,
                constant,
                jump_if,
            } => self
                .heap
                .raw_equal(
                    self.register(frame, lhs),
                    self.constant(frame, usize::from(constant)),
                )
                .map(|equal| operators::branch(frame, equal, jump_if)),
            Instruction::EqI {
                lhs,
                value,
                jump_if,
            } => {
                let equal = number::equal(self.register(frame, lhs), Value::Integer(value.into()));
                Ok(operators::branch(frame, equal == Some(true), jump_if))
            }
            Instruction::Lt { lhs, rhs, jump_if } => self.compare(
                frame,
                self.register(frame, lhs),
                self.register(frame, rhs),
                false,
                jump_if,
            ),
            Instruction::Le { lhs, rhs, jump_if } => self.compare(
                frame,
                self.register(frame, lhs),
                self.register(frame, rhs),
                true,
                jump_if,
            ),
            Instruction::LtI {
                lhs,
                value,
                jump_if,
            } => self.compare(
                frame,
                self.register(frame, lhs),
                Value::Integer(value.into()),
                false,
                jump_if,
            ),
            Instruction::LeI {
                lhs,
                value,
                jump_if,
            } => self.compare(
                frame,
                self.register(frame, lhs),
                Value::Integer(value.into()),
                true,
                jump_if,
            ),
            Instruction::GtI {
                lhs,
                value,
                jump_if,
            } => self.compare(
                frame,
                Value::Integer(value.into()),
                self.register(frame, lhs),
                false,
                jump_if,
            ),
            Instruction::GeI {
                lhs,
                value,
                jump_if,
            } => self.compare(
                frame,
                Value::Integer(value.into()),
                self.register(frame, lhs),
                true,
                jump_if,
            ),
            Instruction::In { lhs, rhs, jump_if } => self
                .contains(self.register(frame, lhs), self.register(frame, rhs))
                .map(|found| operators::branch(frame, found, jump_if)),
            Instruction::Test { src, jump_if } => self
                .heap
                .truth(self.register(frame, src))
                .map(|truth| operators::branch(frame, truth, jump_if)),
            Instruction::TestSet { dst, src, jump_if } => self.test_set(frame, dst, src, jump_if),
            Instruction::Format { .. }
            | Instruction::NewList { .. }
            | Instruction::Append { .. }
            | Instruction::Tuple { .. } => Err(Error::NotRunYet(instruction.opcode())),
        }
    }

    /// Puts `R[lhs] op rhs` in register `dst`, for a binary operator whose right operand is
    /// `rhs`.
    fn binary(
        &mut self,
        frame: &Frame,
        dst: u8,
        op: impl Into<Binary>,
        lhs: u8,
        rhs: Operand,
    ) -> Result<Option<usize>, Error> {
        let a = self.register(frame, lhs);
        let b = match rhs {
            Operand::Register(register) => self.register(frame, register),
            Operand::Constant(index) => self.constant(frame, usize::from(index)),
            Operand::Integer(value) => Value::Integer(value.into()),
        };
        match op.into() {
            Binary::Arithmetic(op) => self.arithmetic(frame, dst, op, a, b),
            Binary::Bitwise(op) => self.bitwise(frame, dst, op, a, b),
        }
        .map(running)
    }

    /// Runs an ordering test: `a < b`, or `a <= b` when `or_equal` is set, skipping the next
    /// instruction unless its result is `jump_if`.
    fn compare(
        &self,
        frame: &mut Frame,
        a: Value,
        b: Value,
        or_equal: bool,
        jump_if: bool,
    ) -> Result<Option<usize>, Error> {
        self.order(a, b, or_equal)
            .map(|result| operators::branch(frame, result, jump_if))
    }

    /// Returns the running frame's next instruction, and moves past it.
    fn fetch(&self, frame: &mut Frame) -> Result<Instruction, Error> {
        let word = self
            .heap
            .prototypes
            .get(frame.proto)
            .ok()
            .and_then(|proto| proto.code.get(frame.pc).copied());
        frame.pc = frame.pc.saturating_add(1);
        word.ok_or(Error::InvalidCode)
            .and_then(|word| Instruction::decode(word).map_err(Error::from))
    }

    /// Returns the operand of the `EXTRA` word that must come next, and moves past it.
    fn extra(&self, frame: &mut Frame) -> Result<usize, Error> {
        self.fetch(frame).and_then(|instruction| match instruction {
            Instruction::Extra { value } => Ok(usize::try_from(value.get()).unwrap_or(usize::MAX)),
            _ => Err(Error::InvalidCode),
        })
    }

    /// Returns the value of `register` in `frame`, without a reference of its own.
    pub(super) fn register(&self, frame: &Frame, register: u8) -> Value {
        self.stack.get(slot(frame, register))
    }

    /// Returns the running function's constant `index`, without a reference of its own: `nil`
    /// past the last.
    pub(super) fn constant(&self, frame: &Frame, index: usize) -> Value {
        self.heap
            .prototypes
            .get(frame.proto)
            .ok()
            .and_then(|proto| proto.constants.get(index).copied())
            .unwrap_or(Value::Nil)
    }

    /// Returns the number of values from `start` that an operand of `B` or `C` names: one fewer
    /// than the operand, or every value up to the top for 0.
    fn count(&self, start: usize, operand: u8) -> usize {
        match operand {
            0 => self.top.saturating_sub(start),
            operand => usize::from(operand) - 1,
        }
    }

    /// Puts `value`, a counted reference, in `slot`.
    pub(super) fn put(&mut self, slot: usize, value: Value) -> Result<(), Error> {
        self.stack.put(slot, value, &mut self.heap)
    }

    /// Puts a copy of `value` in `slot`, with a counted reference of its own.
    pub(super) fn copy_to(&mut self, slot: usize, value: Value) -> Result<(), Error> {
        self.heap
            .increment(value)
            .and_then(|()| self.put(slot, value))
    }

    /// Puts `value` in the `count` registers from `first`.
    fn fill(&mut self, frame: &Frame, first: u8, count: u8, value: Value) -> Result<(), Error> {
        let start = slot(frame, first);
        (0..usize::from(count)).try_for_each(|index| self.put(start + index, value))
    }

    /// Returns the name that the operand `operand` of `CHECKASSIGNED` or `CHECKGLOBAL` names: the
    /// string constant `operand - 1`, or `?` for 0 or a constant that isn't a string.
    fn name(&self, frame: &Frame, operand: u16) -> Box<str> {
        let constant = usize::from(operand)
            .checked_sub(1)
            .map_or(Value::Nil, |index| self.constant(frame, index));
        match constant {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .map_or(Box::from("?"), |bytes| {
                    String::from_utf8_lossy(bytes).into()
                }),
            _ => Box::from("?"),
        }
    }

    /// Returns the cell of the running function's upvalue `upvalue`, and what it holds.
    fn cell(&self, frame: &Frame, upvalue: u8) -> Option<(Handle, Cell)> {
        self.heap
            .closures
            .get(frame.closure)
            .ok()
            .and_then(|closure| closure.cells.get(usize::from(upvalue)).copied())
            .and_then(|handle| self.heap.cells.get(handle).ok().map(|&cell| (handle, cell)))
    }

    /// Returns the value of the running function's upvalue `upvalue`, without a reference of its
    /// own.
    fn upvalue(&self, frame: &Frame, upvalue: u8) -> Value {
        self.cell(frame, upvalue)
            .map_or(Value::Nil, |(_, cell)| match cell {
                Cell::Open(slot) => self.stack.get(slot),
                Cell::Closed(value) => value,
            })
    }

    /// Sets the running function's upvalue `upvalue` to a copy of `value`: the local's slot while
    /// its cell is open, or the cell itself once it is closed.
    fn set_upvalue(&mut self, frame: &Frame, upvalue: u8, value: Value) -> Result<(), Error> {
        let cell = self.cell(frame, upvalue);
        self.heap.increment(value).and_then(|()| match cell {
            Some((_, Cell::Open(slot))) => self.put(slot, value),
            Some((handle, Cell::Closed(old))) => self
                .heap
                .cells
                .get_mut(handle)
                .map(|place| *place = Cell::Closed(value))
                .and_then(|()| self.heap.release(old)),
            None => self.heap.release(value),
        })
    }

    /// Returns `table[key]`, without metamethods, as a counted reference that the caller owns.
    fn index(&mut self, table: Value, key: Value) -> Result<Value, Error> {
        match table {
            Value::Table(handle) => self.heap.table_get(handle, key),
            other => Err(Error::NotIndexable(other.type_name())),
        }
    }

    /// Puts `table[key]` in `slot`.
    fn get_into(&mut self, slot: usize, table: Value, key: Value) -> Result<(), Error> {
        self.index(table, key)
            .and_then(|value| self.put(slot, value))
    }

    /// Sets `table[key]` to `value`, without metamethods.
    fn set_into(&mut self, table: Value, key: Value, value: Value) -> Result<(), Error> {
        match table {
            Value::Table(handle) => self.heap.table_set(handle, key, value),
            other => Err(Error::NotIndexable(other.type_name())),
        }
    }

    /// Runs `METHOD`: puts the object in `dst + 1`, then its field `key` in `dst`.
    fn method(&mut self, frame: &Frame, dst: u8, object: u8, key: u8) -> Result<(), Error> {
        let object = self.register(frame, object);
        let at = slot(frame, dst);
        self.copy_to(at + 1, object)
            .and_then(|()| self.get_into(at, object, self.constant(frame, usize::from(key))))
    }

    /// Runs `SETLIST`: stores the `count` values after the table in `table` at the positions from
    /// the `EXTRA` word's operand on, first growing the table's array part to hold them all.
    fn set_list(&mut self, frame: &mut Frame, table: u8, count: u8) -> Result<(), Error> {
        let at = slot(frame, table);
        let count = match count {
            0 => self.top.saturating_sub(at + 1),
            count => usize::from(count),
        };
        let extent = frame.extent;
        self.extra(frame)
            .and_then(|start| match self.stack.get(at) {
                Value::Table(handle) => self
                    .heap
                    .table_grow_array(handle, start + count)
                    .and_then(|()| {
                        (0..count).try_for_each(|index| {
                            self.heap.table_set(
                                handle,
                                integer(start + index),
                                self.stack.get(at + 1 + index),
                            )
                        })
                    })
                    // Values up to the top past the frame's registers are no longer needed.
                    .and_then(|()| self.stack.truncate(extent, &mut self.heap)),
                _ => Err(Error::InvalidCode),
            })
    }

    /// Calls the function in slot `func` with the `count` arguments after it, keeping `wanted`
    /// results, or every result for `None`. A Lua function's frame becomes the running one, and
    /// `frame` waits for it to return; a native function runs to its end.
    fn invoke(
        &mut self,
        frame: &mut Frame,
        func: usize,
        count: usize,
        wanted: Option<u8>,
    ) -> Result<(), Error> {
        let frames = self.frames.len() + 1;
        match self.stack.get(func) {
            Value::Function(closure) => meter::reserve(
                &mut self.frames,
                frames,
                MAX_SLOTS,
                FRAME_CHARGE,
                &mut self.heap.meter,
            )
            .and_then(|()| self.enter(closure, func, count, wanted))
            .map(|callee| {
                self.frames.push(*frame);
                *frame = callee;
            }),
            Value::Native(native) => self
                .call_native(native, func, count)
                .and_then(|results| self.place_results(func, func + 1 + count, results, wanted))
                .and_then(|kept| {
                    self.top = func + kept;
                    self.stack.ensure(frame.extent, &mut self.heap.meter)
                }),
            other => Err(Error::NotCallable(other.type_name())),
        }
    }

    /// Runs `TAILCALL`: closes the running frame's cells, then calls the function in `func` in the
    /// running frame's place, so its results go to the running frame's caller.
    fn tail_call(&mut self, frame: &mut Frame, func: u8, args: u8) -> Result<Option<usize>, Error> {
        let at = slot(frame, func);
        let count = self.count(at + 1, args);
        let (target, wanted) = (frame.func, frame.wanted);
        self.close(frame.base)
            .and_then(|()| match self.stack.get(at) {
                Value::Function(closure) => (0..=count)
                    .try_for_each(|index| {
                        let value = self.stack.take(at + index);
                        self.put(target + index, value)
                    })
                    .and_then(|()| self.enter(closure, target, count, wanted))
                    .map(|callee| {
                        *frame = callee;
                        None
                    }),
                Value::Native(native) => self
                    .call_native(native, at, count)
                    .and_then(|results| self.leave(frame, at + 1 + count, results)),
                other => Err(Error::NotCallable(other.type_name())),
            })
    }

    /// Makes room for the values an instruction with open results writes from `start` when
    /// `results` is 0, and sets the top after them. Returns the number of values to write: `count`
    /// for 0, and one fewer than `results` otherwise.
    fn open_results(&mut self, start: usize, count: usize, results: u8) -> Result<usize, Error> {
        match results {
            0 => self
                .stack
                .ensure(start + count, &mut self.heap.meter)
                .map(|()| {
                    self.top = start + count;
                    count
                }),
            results => Ok(usize::from(results) - 1),
        }
    }

    /// Runs `VARARG`: copies the call's extra arguments to the registers from `dst`.
    fn vararg(&mut self, frame: &Frame, dst: u8, results: u8) -> Result<(), Error> {
        let start = slot(frame, dst);
        let count = frame.varargs;
        let first = frame.base.saturating_sub(count);
        self.open_results(start, count, results).and_then(|wanted| {
            (0..wanted).try_for_each(|index| {
                let value = if index < count {
                    self.stack.get(first + index)
                } else {
                    Value::Nil
                };
                self.copy_to(start + index, value)
            })
        })
    }

    /// Runs `VARARGPACK`: puts a new table in `dst` with the call's extra arguments at 0 to `n - 1`
    /// and their count `n` in its field `n`. Its array part holds exactly the extra arguments, and
    /// its hash part one node, for `n`.
    fn vararg_pack(&mut self, frame: &Frame, dst: u8) -> Result<(), Error> {
        let count = frame.varargs;
        let first = frame.base.saturating_sub(count);
        let at = slot(frame, dst);
        self.heap.new_table(count, 1).and_then(|table| {
            let stored = self
                .heap
                .create_string(b"n")
                .and_then(|n| {
                    self.heap
                        .table_set(table, n, integer(count))
                        .and(self.heap.release(n))
                })
                .and_then(|()| {
                    (0..count).try_for_each(|index| {
                        self.heap
                            .table_set(table, integer(index), self.stack.get(first + index))
                    })
                });
            // The register holds the table even after a failure, so the frame releases it.
            let placed = self.put(at, Value::Table(table));
            stored.and(placed)
        })
    }

    /// Runs `VARARGTAB`: copies the values at 0 to `n - 1` of the vararg table in `table`, where
    /// `n` is its field `n`, to the registers from `dst`.
    fn vararg_table(
        &mut self,
        frame: &Frame,
        dst: u8,
        table: u8,
        results: u8,
    ) -> Result<(), Error> {
        let start = slot(frame, dst);
        match self.register(frame, table) {
            Value::Table(handle) => self.vararg_count(handle).and_then(|count| {
                self.open_results(start, count, results).and_then(|wanted| {
                    (0..wanted).try_for_each(|index| {
                        let value = if index < count {
                            self.heap.table_get(handle, integer(index))
                        } else {
                            Ok(Value::Nil)
                        };
                        value.and_then(|value| self.put(start + index, value))
                    })
                })
            }),
            _ => Err(Error::VarargCount),
        }
    }

    /// Returns the count of values in the vararg table `table`: its field `n`, which must be an
    /// integer from 0 to 1,073,741,823, as PUC-Rio Lua 5.5.1's `getnumargs` requires.
    fn vararg_count(&mut self, table: Handle) -> Result<usize, Error> {
        self.heap
            .create_string(b"n")
            .and_then(|n| {
                let value = self.heap.table_get(table, n);
                self.heap.release(n).and(value)
            })
            .and_then(|value| match value {
                Value::Integer(count) if (0..=MAX_VARARGS).contains(&count) => {
                    Ok(usize::try_from(count).unwrap_or(0))
                }
                other => self.heap.release(other).and(Err(Error::VarargCount)),
            })
    }

    /// Puts a numeric loop's three values of state in the registers from `at`.
    fn store_loop(&mut self, at: usize, state: [Value; 3]) -> Result<(), Error> {
        (at..)
            .zip(state)
            .try_for_each(|(slot, value)| self.put(slot, value))
    }

    /// Runs `FORPREP`: makes the loop's state from its start, stop, and step, or jumps past its
    /// `FORLOOP` when it makes no pass.
    fn for_prep(&mut self, frame: &mut Frame, base: u8, skip: u16) -> Result<(), Error> {
        let at = slot(frame, base);
        let [start, stop, step] = [at, at + 1, at + 2].map(|slot| self.stack.get(slot));
        for_loop::prepare(start, stop, step).and_then(|state| match state {
            Some(state) => self.store_loop(at, state),
            None => {
                frame.pc = frame.pc.saturating_add(usize::from(skip) + 1);
                Ok(())
            }
        })
    }

    /// Runs `FORLOOP`: steps the loop, and jumps back `count` instructions when it makes another
    /// pass.
    fn for_loop(&mut self, frame: &mut Frame, base: u8, count: u16) -> Result<(), Error> {
        let at = slot(frame, base);
        let state = [at, at + 1, at + 2].map(|slot| self.stack.get(slot));
        for_loop::next(state).and_then(|state| match state {
            Some(state) => {
                frame.pc = back(frame.pc, count);
                self.store_loop(at, state)
            }
            None => Ok(()),
        })
    }

    /// Runs `TFORPREP`: swaps the loop's control value and closing value, checks that the closing
    /// value can be closed, and jumps `skip` instructions, to the loop's `TFORCALL`.
    fn tfor_prep(&mut self, frame: &mut Frame, base: u8, skip: u16) -> Result<(), Error> {
        let at = slot(frame, base);
        let control = self.stack.take(at + 2);
        let closing = self.stack.take(at + 3);
        self.put(at + 2, closing)
            .and(self.put(at + 3, control))
            .and_then(|()| self.check_closable(frame, usize::from(base) + 2))
            .map(|()| frame.pc = frame.pc.saturating_add(usize::from(skip)))
    }

    /// Runs `TFORCALL`: calls the iterator in `base` with the state in `base + 1` and the control
    /// value in `base + 3`, from a copy of the three in `base + 3` to `base + 5`, keeping `results`
    /// results from `base + 3`.
    fn tfor_call(&mut self, frame: &mut Frame, base: u8, results: u8) -> Result<(), Error> {
        let at = slot(frame, base);
        self.copy_to(at + 5, self.stack.get(at + 3))
            .and_then(|()| self.copy_to(at + 4, self.stack.get(at + 1)))
            .and_then(|()| self.copy_to(at + 3, self.stack.get(at)))
            .and_then(|()| self.invoke(frame, at + 3, 2, Some(results)))
    }

    /// Runs `CLOSURE`: puts a new closure of the running function's child `child` in `dst`, with a
    /// cell for each of its upvalues.
    fn closure(&mut self, frame: &Frame, dst: u8, child: u16) -> Result<(), Error> {
        let found = self
            .heap
            .prototypes
            .get(frame.proto)
            .ok()
            .and_then(|proto| proto.children.get(usize::from(child)).copied());
        let Some(child) = found else {
            return Err(Error::InvalidCode);
        };
        // The child's upvalue descriptions leave it while the cells are made, so the heap can
        // change meanwhile, and go back after.
        let descriptions = self
            .heap
            .prototypes
            .get_mut(child)
            .map(|proto| mem::take(&mut proto.upvalues))
            .unwrap_or_default();
        let mut cells = Vec::new();
        let made = cells
            .try_reserve_exact(descriptions.len())
            .map_err(Error::from)
            .and_then(|()| {
                descriptions.iter().try_for_each(|&description| {
                    self.capture(frame, description)
                        .map(|cell| cells.push(cell))
                })
            });
        let restored = self
            .heap
            .prototypes
            .get_mut(child)
            .map(|proto| proto.upvalues = descriptions);
        match made.and(restored) {
            Ok(()) => self
                .heap
                .prototypes
                .increment(child)
                .and_then(|()| self.heap.create_closure(child, cells))
                .and_then(|closure| self.put(slot(frame, dst), Value::Function(closure))),
            Err(error) => {
                let mut released = Ok(());
                for cell in cells {
                    released = released.and(self.heap.cells.decrement(cell));
                }
                // Releasing `nil` frees every object that reached a count of 0.
                released.and(self.heap.release(Value::Nil)).and(Err(error))
            }
        }
    }

    /// Returns the cell for an upvalue that `description` describes, with a counted reference of
    /// its own: the open cell of a register of the running frame, or a cell of the running
    /// function's own.
    fn capture(&mut self, frame: &Frame, description: UpvalueDesc) -> Result<Handle, Error> {
        match description {
            UpvalueDesc::Register(register) => self.open_cell(slot(frame, register)),
            UpvalueDesc::Upvalue(upvalue) => self
                .cell(frame, upvalue)
                .map_or(Err(Error::InvalidCode), |(handle, _)| {
                    self.heap.cells.increment(handle).map(|()| handle)
                }),
        }
    }

    /// Raises [`Error::NonClosable`] when `register` holds a value that a `<close>` variable can't
    /// take: anything but `nil` and `false`, until M2.10 adds `__close`.
    fn check_closable(&self, frame: &Frame, register: usize) -> Result<(), Error> {
        match self.stack.get(frame.base + register) {
            Value::Nil | Value::Boolean(false) => Ok(()),
            _ => Err(Error::NonClosable(self.local_name(frame, register))),
        }
    }

    /// Returns the name of the local variable that `register` holds at the running instruction,
    /// from the debug information, or `?` when it names none, as PUC-Rio's `luaG_findlocal` does.
    fn local_name(&self, frame: &Frame, register: usize) -> Box<str> {
        let pc = u32::try_from(frame.pc.saturating_sub(1)).unwrap_or(u32::MAX);
        self.heap
            .prototypes
            .get(frame.proto)
            .ok()
            .and_then(|proto| {
                proto
                    .debug
                    .locals
                    .iter()
                    .find(|local| {
                        usize::from(local.register) == register
                            && local.start <= pc
                            && pc < local.end
                    })
                    .map(|local| local.name.clone())
            })
            .unwrap_or(Box::from("?"))
    }
}
