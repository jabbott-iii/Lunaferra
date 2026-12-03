//! Expression descriptors and the code that settles them: [`Exp`] says where an expression's value
//! is, or how to get it, until the code generator knows where it must go, as PUC-Rio Lua 5.5.1's
//! `expdesc` does. The methods here on [`Function`] port `lcode.c`'s, with Lunaferra's operators:
//! a constant operand is always on the right, a value stored is always in a register, and truth
//! is Python's (ADR-0025).
//!
//! A module of its own because these methods are where the code for an expression is chosen, and
//! they need only the function being built, not the tree or the resolution.
//!
//! A descriptor also holds its expression's span, so the code that settles its value takes that
//! span, however late the generator emits it; an operator's code takes the span of the whole
//! operation.

use lunaferra_bytecode::{ByteRange, Constant, Instruction};
use lunaferra_syntax::compact::{BinaryOp, CompareOp, UnaryOp};

use super::function::{Fail, Function};
use crate::error::Limit;
use crate::fold;

/// Where an expression's value is, or how to get it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    /// No value: an empty list of expressions.
    Void,
    /// A constant, which no code loads yet.
    Const(Constant),
    /// A value in a register that the code can't move: a local, or a temporary.
    Fixed(u8),
    /// A value that the instruction at this position writes, to a register not chosen yet.
    Reloc(usize),
    /// A variable: something a value can be read from and stored into.
    Var(Place),
    /// A comparison, the test before the jump at this position, which jumps when it is true.
    Jump(usize),
    /// A call at this position, whose function is in the register `base`, which keeps one
    /// result there unless the code asks for another count.
    Call { pc: usize, base: u8 },
    /// `...` at this position, which keeps one value unless the code asks for another count.
    Vararg(usize),
}

/// A variable: where a value can be read from and stored into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// A local in this register.
    Local(u8),
    /// An upvalue.
    Upvalue(u8),
    /// A field of the upvalue `table`, whose name is the string constant `key`: a global, when
    /// `_ENV` is an upvalue.
    UpvalueField { table: u8, key: u8 },
    /// A field of the table in the register `table`, whose name is the string constant `key`.
    Field { table: u8, key: u8 },
    /// The element of the table in the register `table` at a small integer.
    Element { table: u8, index: i8 },
    /// The element of the table in the register `table` at the key in the register `key`.
    Indexed { table: u8, key: u8 },
}

/// A call or `...`: an expression that gives as many values as the code asks for, which
/// [`Exp::multiple`] finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Multiple {
    /// The call at this position.
    Call(usize),
    /// The `...` at this position.
    Vararg(usize),
}

/// Where a table that is being indexed is: what [`Function::table`] gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Table {
    /// In a register.
    Register(u8),
    /// In an upvalue, read by the expression at this span.
    Upvalue(u8, ByteRange),
}

/// An expression's descriptor: where its value is, and the jumps that leave it when it is true
/// and when it is false, which go to the code that produces `true` or `false`, or the value a
/// `TESTSET` keeps, once they are patched.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Exp {
    /// Where the value is.
    pub(super) kind: Kind,
    /// The jumps taken when the expression is true.
    pub(super) t: Option<usize>,
    /// The jumps taken when the expression is false.
    pub(super) f: Option<usize>,
    /// The bytes of the source the expression comes from, which the code that settles its value
    /// takes.
    pub(super) span: ByteRange,
}

impl Exp {
    /// Returns a descriptor of the expression at `span`, with no jumps.
    pub(super) const fn new(kind: Kind, span: ByteRange) -> Self {
        Self {
            kind,
            t: None,
            f: None,
            span,
        }
    }

    /// Returns the call or the `...` the expression is, if it is one, as PUC-Rio's `hasmultret`
    /// finds it.
    pub(super) const fn multiple(&self) -> Option<Multiple> {
        match self.kind {
            Kind::Call { pc, .. } => Some(Multiple::Call(pc)),
            Kind::Vararg(pc) => Some(Multiple::Vararg(pc)),
            _ => None,
        }
    }

    /// Returns whether a jump leaves the expression, as PUC-Rio's `hasjumps` does.
    fn has_jumps(&self) -> bool {
        self.t != self.f
    }

    /// Returns the constant the expression is, if it is one with no jumps.
    pub(super) const fn constant(&self) -> Option<&Constant> {
        match (&self.kind, self.t, self.f) {
            (Kind::Const(value), None, None) => Some(value),
            _ => None,
        }
    }

    /// Returns the integer the expression is, if it is a constant integer, with no jumps, that
    /// fits in a signed 8-bit operand.
    fn small_integer(&self) -> Option<i8> {
        match self.constant() {
            Some(Constant::Integer(value)) => i8::try_from(*value).ok(),
            _ => None,
        }
    }

    /// Returns whether the expression is a number constant with no jumps, which an arithmetic
    /// operator may fold, as PUC-Rio's `tonumeral` does.
    fn is_number(&self) -> bool {
        matches!(
            self.constant(),
            Some(Constant::Integer(_) | Constant::Float(_))
        )
    }
}

/// An arithmetic or bitwise operator, which produces a value from two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Modulo,
    Power,
    Divide,
    FloorDivide,
    BitAnd,
    BitOr,
    BitXor,
    ShiftLeft,
    ShiftRight,
}

impl Arithmetic {
    /// Returns the operator `operator` is, or `None` for `and` and `or`.
    const fn of(operator: BinaryOp) -> Option<Self> {
        Some(match operator {
            BinaryOp::Or | BinaryOp::And => return None,
            BinaryOp::Add => Self::Add,
            BinaryOp::Subtract => Self::Subtract,
            BinaryOp::Multiply => Self::Multiply,
            BinaryOp::Modulo => Self::Modulo,
            BinaryOp::Power => Self::Power,
            BinaryOp::Divide => Self::Divide,
            BinaryOp::FloorDivide => Self::FloorDivide,
            BinaryOp::BitAnd => Self::BitAnd,
            BinaryOp::BitOr => Self::BitOr,
            BinaryOp::BitXor => Self::BitXor,
            BinaryOp::ShiftLeft => Self::ShiftLeft,
            BinaryOp::ShiftRight => Self::ShiftRight,
        })
    }

    /// Returns the instruction that applies the operator to two registers.
    const fn registers(self, dst: u8, lhs: u8, rhs: u8) -> Instruction {
        match self {
            Self::Add => Instruction::Add { dst, lhs, rhs },
            Self::Subtract => Instruction::Sub { dst, lhs, rhs },
            Self::Multiply => Instruction::Mul { dst, lhs, rhs },
            Self::Modulo => Instruction::Mod { dst, lhs, rhs },
            Self::Power => Instruction::Pow { dst, lhs, rhs },
            Self::Divide => Instruction::Div { dst, lhs, rhs },
            Self::FloorDivide => Instruction::IDiv { dst, lhs, rhs },
            Self::BitAnd => Instruction::BAnd { dst, lhs, rhs },
            Self::BitOr => Instruction::BOr { dst, lhs, rhs },
            Self::BitXor => Instruction::BXor { dst, lhs, rhs },
            Self::ShiftLeft => Instruction::Shl { dst, lhs, rhs },
            Self::ShiftRight => Instruction::Shr { dst, lhs, rhs },
        }
    }

    /// Returns the instruction that applies the operator to a register and a constant.
    const fn constant(self, dst: u8, lhs: u8, constant: u8) -> Instruction {
        match self {
            Self::Add => Instruction::AddK { dst, lhs, constant },
            Self::Subtract => Instruction::SubK { dst, lhs, constant },
            Self::Multiply => Instruction::MulK { dst, lhs, constant },
            Self::Modulo => Instruction::ModK { dst, lhs, constant },
            Self::Power => Instruction::PowK { dst, lhs, constant },
            Self::Divide => Instruction::DivK { dst, lhs, constant },
            Self::FloorDivide => Instruction::IDivK { dst, lhs, constant },
            Self::BitAnd => Instruction::BAndK { dst, lhs, constant },
            Self::BitOr => Instruction::BOrK { dst, lhs, constant },
            Self::BitXor => Instruction::BXorK { dst, lhs, constant },
            Self::ShiftLeft => Instruction::ShlK { dst, lhs, constant },
            Self::ShiftRight => Instruction::ShrK { dst, lhs, constant },
        }
    }
}

/// Returns `value` as the operand of a `LOADF`: a float with an integer value that fits in 16
/// signed bits, other than `-0.0`, whose sign the integer would lose.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the float has an integer value within the range of an i16"
)]
fn small_float(value: f64) -> Option<i16> {
    let fits = value.fract() == 0.0
        && (-32_768.0..=32_767.0).contains(&value)
        && !(value == 0.0 && value.is_sign_negative());
    fits.then_some(value as i16)
}

impl Function {
    // Registers of expressions.

    /// Frees the register of `e`, if it holds a temporary value, as PUC-Rio's `freeexp` does.
    pub(super) fn free_exp(&mut self, e: &Exp) {
        if let Kind::Fixed(register) = e.kind {
            self.free_register(register);
        }
    }

    /// Frees the registers of `e1` and `e2`, the higher first, as PUC-Rio's `freeexps` does.
    fn free_exps(&mut self, e1: &Exp, e2: &Exp) {
        let register = |e: &Exp| match e.kind {
            Kind::Fixed(register) => Some(register),
            _ => None,
        };
        let (low, high) = match (register(e1), register(e2)) {
            (Some(a), Some(b)) => (Some(a.min(b)), Some(a.max(b))),
            (a, b) => (a.or(b), None),
        };
        for register in [high, low].into_iter().flatten() {
            self.free_register(register);
        }
    }

    // Loading values.

    /// Loads `value` into `register`, as PUC-Rio's `discharge2reg` does for a constant.
    fn load(&mut self, register: u8, value: &Constant) {
        let small = match value {
            Constant::Nil => return self.load_nil(register, 1),
            Constant::Boolean(false) => Some(Instruction::LoadFalse { dst: register }),
            Constant::Boolean(true) => Some(Instruction::LoadTrue { dst: register }),
            Constant::Integer(integer) => {
                i16::try_from(*integer)
                    .ok()
                    .map(|value| Instruction::LoadI {
                        dst: register,
                        value,
                    })
            }
            Constant::Float(float) => small_float(*float).map(|value| Instruction::LoadF {
                dst: register,
                value,
            }),
            Constant::String(_) => None,
        };
        match small {
            Some(instruction) => {
                self.emit(instruction);
            }
            None => {
                let index = self.constant(value.clone());
                self.load_constant(register, index);
            }
        }
    }

    /// Settles a variable or a call into a value, as PUC-Rio's `luaK_dischargevars` does: a local
    /// becomes its register, and a read of anything else becomes the instruction that reads it.
    pub(super) fn discharge_vars(&mut self, e: &mut Exp) {
        let instruction = match e.kind {
            Kind::Var(Place::Local(register)) => {
                e.kind = Kind::Fixed(register);
                return;
            }
            Kind::Var(Place::Upvalue(upvalue)) => Instruction::GetUpval { dst: 0, upvalue },
            Kind::Var(Place::UpvalueField { table, key }) => Instruction::GetTabUp {
                dst: 0,
                upvalue: table,
                key,
            },
            Kind::Var(Place::Element { table, index }) => {
                self.free_register(table);
                Instruction::GetI {
                    dst: 0,
                    table,
                    index,
                }
            }
            Kind::Var(Place::Field { table, key }) => {
                self.free_register(table);
                Instruction::GetField { dst: 0, table, key }
            }
            Kind::Var(Place::Indexed { table, key }) => {
                self.free_exps(
                    &Exp::new(Kind::Fixed(table), e.span),
                    &Exp::new(Kind::Fixed(key), e.span),
                );
                Instruction::GetTable { dst: 0, table, key }
            }
            Kind::Call { base, .. } => {
                e.kind = Kind::Fixed(base);
                return;
            }
            Kind::Vararg(pc) => {
                self.set_count(pc, 2);
                e.kind = Kind::Reloc(pc);
                return;
            }
            Kind::Void | Kind::Const(_) | Kind::Fixed(_) | Kind::Reloc(_) | Kind::Jump(_) => {
                return;
            }
        };
        e.kind = Kind::Reloc(self.emit_at(instruction, e.span));
    }

    /// Puts the value of `e` in `register`, leaving its jumps, as PUC-Rio's `discharge2reg` does.
    /// The code it emits, and the code that follows it until another span is set, takes the span
    /// of `e`.
    fn discharge_to(&mut self, e: &mut Exp, register: u8) {
        self.discharge_vars(e);
        self.span = e.span;
        match &e.kind {
            Kind::Const(value) => {
                let value = value.clone();
                self.load(register, &value);
            }
            Kind::Reloc(pc) => self.set_destination(*pc, register),
            Kind::Fixed(from) => {
                if *from != register {
                    self.emit(Instruction::Move {
                        dst: register,
                        src: *from,
                    });
                }
            }
            // A comparison has no value until its jumps are patched; nothing else is left once
            // the variables are settled.
            Kind::Jump(_) | Kind::Void | Kind::Var(_) | Kind::Call { .. } | Kind::Vararg(_) => {
                return;
            }
        }
        e.kind = Kind::Fixed(register);
    }

    /// Puts the value of `e` in a register, the next free one if it isn't in one yet, as
    /// PUC-Rio's `discharge2anyreg` does.
    fn discharge_to_any(&mut self, e: &mut Exp) -> u8 {
        if let Kind::Fixed(register) = e.kind {
            return register;
        }
        self.reserve(1);
        let register = self.free.saturating_sub(1);
        self.discharge_to(e, register);
        register
    }

    /// Emits `instruction`, which loads a boolean at a jump target.
    fn load_boolean(&mut self, instruction: Instruction) -> usize {
        self.label();
        self.emit(instruction)
    }

    /// Puts the value of `e`, its jumps included, in `register`, as PUC-Rio's `exp2reg` does: a
    /// jump that keeps a value with `TESTSET` keeps it in `register`, and every other goes to
    /// code that loads `false` or `true` there.
    fn put(&mut self, e: &mut Exp, register: u8) -> u8 {
        self.discharge_to(e, register);
        if let Kind::Jump(pc) = e.kind {
            self.concat(&mut e.t, Some(pc));
        }
        if e.has_jumps() {
            let mut load_false = None;
            let mut load_true = None;
            if self.need_value(e.t) || self.need_value(e.f) {
                let around = match e.kind {
                    Kind::Jump(_) => None,
                    _ => Some(self.jump()),
                };
                load_false = Some(self.load_boolean(Instruction::LFalseSkip { dst: register }));
                load_true = Some(self.load_boolean(Instruction::LoadTrue { dst: register }));
                self.patch_to_here(around);
            }
            let end = self.label();
            self.patch_list_with(e.f, end, Some(register), load_false.unwrap_or(end));
            self.patch_list_with(e.t, end, Some(register), load_true.unwrap_or(end));
        }
        *e = Exp::new(Kind::Fixed(register), e.span);
        register
    }

    /// Puts the value of `e` in the next free register, as PUC-Rio's `luaK_exp2nextreg` does, and
    /// returns that register.
    pub(super) fn put_next(&mut self, e: &mut Exp) -> u8 {
        self.discharge_vars(e);
        self.free_exp(e);
        self.reserve(1);
        let register = self.free.saturating_sub(1);
        self.put(e, register)
    }

    /// Puts the value of `e` in a register, as PUC-Rio's `luaK_exp2anyreg` does: the one it is
    /// in if it has no jumps, or if it is a temporary, and the next free one otherwise.
    pub(super) fn put_any(&mut self, e: &mut Exp) -> u8 {
        self.discharge_vars(e);
        if let Kind::Fixed(register) = e.kind {
            if !e.has_jumps() {
                return register;
            }
            if register >= self.active {
                return self.put(e, register);
            }
        }
        self.put_next(e)
    }

    /// Puts the value of `e` where indexing can read it: an upvalue stays one, and anything
    /// else goes to a register, as PUC-Rio's `luaK_exp2anyregup` does.
    pub(super) fn table(&mut self, e: &mut Exp) -> Table {
        if let (Kind::Var(Place::Upvalue(upvalue)), false) = (&e.kind, e.has_jumps()) {
            return Table::Upvalue(*upvalue, e.span);
        }
        Table::Register(self.put_any(e))
    }

    /// Settles `e` into a value that is in a register or a constant, as PUC-Rio's
    /// `luaK_exp2val` does.
    pub(super) fn settle(&mut self, e: &mut Exp) {
        if matches!(e.kind, Kind::Jump(_)) || e.has_jumps() {
            self.put_any(e);
        } else {
            self.discharge_vars(e);
        }
    }

    /// Returns the index of the constant `e` is, if it is one with no jumps whose index fits in a
    /// `B` or `C` operand, as PUC-Rio's `luaK_exp2K` does.
    fn constant_operand(&mut self, e: &Exp) -> Option<u8> {
        let value = e.constant()?.clone();
        u8::try_from(self.constant(value)).ok()
    }

    /// Returns the index of the string constant `e` is, if it is one whose index fits in a `B` or
    /// `C` operand: a key that `GETFIELD`, `SETFIELD`, `GETTABUP`, and `SETTABUP` take.
    fn string_operand(&mut self, e: &Exp) -> Option<u8> {
        match e.constant() {
            Some(Constant::String(_)) => self.constant_operand(e),
            _ => None,
        }
    }

    /// Returns the variable `table[key]`, as PUC-Rio's `luaK_indexed` does: a field when `key` is a
    /// string constant within reach, an element when it is a small integer, and an indexed
    /// variable with the key in a register otherwise. An upvalue indexed by anything but such a
    /// string goes to a register first.
    pub(super) fn indexed(&mut self, table: Table, key: &mut Exp) -> Place {
        let string = self.string_operand(key);
        let register = match (table, string) {
            (Table::Upvalue(table, _), Some(key)) => return Place::UpvalueField { table, key },
            (Table::Upvalue(upvalue, span), None) => {
                self.put_any(&mut Exp::new(Kind::Var(Place::Upvalue(upvalue)), span))
            }
            (Table::Register(register), _) => register,
        };
        if let Some(key) = string {
            return Place::Field {
                table: register,
                key,
            };
        }
        if let Some(index) = key.small_integer() {
            return Place::Element {
                table: register,
                index,
            };
        }
        let key = self.put_any(key);
        Place::Indexed {
            table: register,
            key,
        }
    }

    /// Stores the value of `e` into `place`, whose target is at `span`, as PUC-Rio's
    /// `luaK_storevar` does, always from a register. The store takes the target's span.
    pub(super) fn store(&mut self, place: Place, e: &mut Exp, span: ByteRange) {
        if let Place::Local(register) = place {
            self.free_exp(e);
            self.put(e, register);
            return;
        }
        let src = self.put_any(e);
        self.span = span;
        self.emit(match place {
            // A local was stored above.
            Place::Upvalue(upvalue) | Place::Local(upvalue) => {
                Instruction::SetUpval { src, upvalue }
            }
            Place::UpvalueField { table, key } => Instruction::SetTabUp {
                upvalue: table,
                key,
                src,
            },
            Place::Field { table, key } => Instruction::SetField { table, key, src },
            Place::Element { table, index } => Instruction::SetI { table, index, src },
            Place::Indexed { table, key } => Instruction::SetTable { table, key, src },
        });
        self.free_exp(e);
    }

    /// Makes `e` the method `name` of the object `e` was, with the object in the register after
    /// it, as PUC-Rio's `luaK_self` does, and returns the method's register, where its call
    /// starts. The code that reads the method takes `span`, from the object to the method's name.
    pub(super) fn method(&mut self, e: &mut Exp, name: &[u8], span: ByteRange) -> u8 {
        let object = self.put_any(e);
        self.free_exp(e);
        let base = self.free;
        self.reserve(2);
        let key = self.string(name);
        if let Ok(key) = u8::try_from(key) {
            self.emit_at(
                Instruction::Method {
                    dst: base,
                    object,
                    key,
                },
                span,
            );
        } else {
            let mut name = Exp::new(Kind::Const(Constant::String(Box::from(name))), span);
            let key = self.put_any(&mut name);
            self.emit(Instruction::Move {
                dst: base.saturating_add(1),
                src: object,
            });
            self.emit(Instruction::GetTable {
                dst: base,
                table: object,
                key,
            });
            self.free_exp(&name);
        }
        *e = Exp::new(Kind::Fixed(base), span);
        base
    }

    /// Makes a call or `...` keep the values that the operand `C` asks for: `C - 1` of them, or
    /// every one it gives for 0. `...` puts them from the next free register.
    pub(super) fn keep(&mut self, multiple: Multiple, operand: u8) {
        match multiple {
            Multiple::Call(pc) => self.set_count(pc, operand),
            Multiple::Vararg(pc) => {
                self.set_count(pc, operand);
                self.set_destination(pc, self.free);
                self.reserve(1);
            }
        }
    }

    /// Makes a call or `...` keep `count` values, as PUC-Rio's `luaK_setreturns` does. For 255
    /// values or more, which the operand can't count, it records [`Limit::MultipleResults`].
    pub(super) fn set_returns(&mut self, multiple: Multiple, count: usize) {
        let operand = u8::try_from(count.saturating_add(1)).unwrap_or_else(|_| {
            self.fail(Fail::TooMany(Limit::MultipleResults));
            u8::MAX
        });
        self.keep(multiple, operand);
    }

    // Conditions.

    /// Emits `test`, then a jump that its result decides, and returns the jump's position.
    fn condition_jump(&mut self, test: Instruction) -> usize {
        self.emit(test);
        self.jump()
    }

    /// Emits a jump taken when `e` is `jump_if`, as PUC-Rio's `jumponcond` does. A `NOT` just
    /// emitted is dropped, and the test turned around instead, with the `NOT`'s span.
    fn jump_on(&mut self, e: &mut Exp, jump_if: bool) -> usize {
        if let Kind::Reloc(pc) = e.kind
            && let Instruction::Not { src, .. } = self.at(pc)
        {
            self.span = self.span_at(pc);
            self.remove_last();
            return self.condition_jump(Instruction::Test {
                src,
                jump_if: !jump_if,
            });
        }
        let src = self.discharge_to_any(e);
        self.free_exp(e);
        self.span = e.span;
        self.condition_jump(Instruction::TestSet {
            dst: src,
            src,
            jump_if,
        })
    }

    /// Emits code that goes on when `e` is true and jumps when it is false, as PUC-Rio's
    /// `luaK_goiftrue` does. A constant that is true needs no code.
    pub(super) fn go_if_true(&mut self, e: &mut Exp) {
        self.discharge_vars(e);
        let jump = match &e.kind {
            Kind::Jump(pc) => {
                self.negate(*pc);
                Some(*pc)
            }
            Kind::Const(value) if fold::truth(value) => None,
            _ => Some(self.jump_on(e, false)),
        };
        self.concat(&mut e.f, jump);
        self.patch_to_here(e.t.take());
    }

    /// Emits code that goes on when `e` is false and jumps when it is true, as PUC-Rio's
    /// `luaK_goiffalse` does. A constant that is false needs no code.
    fn go_if_false(&mut self, e: &mut Exp) {
        self.discharge_vars(e);
        let jump = match &e.kind {
            Kind::Jump(pc) => Some(*pc),
            Kind::Const(value) if !fold::truth(value) => None,
            _ => Some(self.jump_on(e, true)),
        };
        self.concat(&mut e.t, jump);
        self.patch_to_here(e.f.take());
    }

    /// Makes `e` its negation, `not e`, whose span is `span`, as PUC-Rio's `codenot` does: a
    /// constant folds, a comparison turns around, and anything else gets a `NOT`.
    fn not(&mut self, e: &mut Exp, span: ByteRange) {
        match &e.kind {
            Kind::Const(value) => e.kind = Kind::Const(Constant::Boolean(!fold::truth(value))),
            Kind::Jump(pc) => self.negate(*pc),
            _ => {
                let src = self.discharge_to_any(e);
                self.free_exp(e);
                e.kind = Kind::Reloc(self.emit_at(Instruction::Not { dst: 0, src }, span));
            }
        }
        e.span = span;
        std::mem::swap(&mut e.t, &mut e.f);
        self.remove_values(e.f);
        self.remove_values(e.t);
    }

    // Operators.

    /// Applies the unary `operator` to `e`, on `line`, as PUC-Rio's `luaK_prefix` does: `not`,
    /// `-`, `+`, and `~` fold on a constant, and `#` never does. The operation's span is `span`.
    pub(super) fn prefix(&mut self, operator: UnaryOp, e: &mut Exp, line: u32, span: ByteRange) {
        self.discharge_vars(e);
        let make: fn(u8, u8) -> Instruction = match operator {
            UnaryOp::Not => return self.not(e, span),
            UnaryOp::Negate => |dst, src| Instruction::Unm { dst, src },
            UnaryOp::Plus => |dst, src| Instruction::Plus { dst, src },
            UnaryOp::BitNot => |dst, src| Instruction::BNot { dst, src },
            UnaryOp::Length => |dst, src| Instruction::Len { dst, src },
        };
        if let Some(value) = e.constant().and_then(|value| fold::unary(operator, value)) {
            *e = Exp::new(Kind::Const(value), span);
            return;
        }
        let src = self.put_any(e);
        self.free_exp(e);
        *e = Exp::new(Kind::Reloc(self.emit_at(make(0, src), span)), span);
        self.fix_line(line);
    }

    /// Prepares the left operand `e` of the binary `operator` before its right operand is
    /// compiled, as PUC-Rio's `luaK_infix` does: `and` and `or` test it, and an arithmetic
    /// operator puts it in a register unless it is a constant that may fold.
    pub(super) fn infix(&mut self, operator: BinaryOp, e: &mut Exp) {
        self.discharge_vars(e);
        let keep = match operator {
            BinaryOp::And => return self.go_if_true(e),
            BinaryOp::Or => return self.go_if_false(e),
            BinaryOp::Add => e.is_number() || matches!(e.constant(), Some(Constant::String(_))),
            _ => e.is_number(),
        };
        if !keep {
            self.put_any(e);
        }
    }

    /// Finishes the binary `operator` on `e1` and `e2`, on `line`, leaving the result in `e1`, as
    /// PUC-Rio's `luaK_posfix` does. The operation's span is `span`.
    pub(super) fn posfix(
        &mut self,
        operator: BinaryOp,
        e1: &mut Exp,
        mut e2: Exp,
        line: u32,
        span: ByteRange,
    ) {
        self.discharge_vars(&mut e2);
        let Some(arithmetic) = Arithmetic::of(operator) else {
            if operator == BinaryOp::And {
                self.concat(&mut e2.f, e1.f);
            } else {
                self.concat(&mut e2.t, e1.t);
            }
            *e1 = Exp { span, ..e2 };
            return;
        };
        if let (Some(left), Some(right)) = (e1.constant(), e2.constant())
            && let Some(value) = fold::binary(operator, left, right)
        {
            *e1 = Exp::new(Kind::Const(value), span);
            return;
        }
        let instruction = if let (Arithmetic::Add, Some(value)) = (arithmetic, e2.small_integer()) {
            let lhs = self.put_any(e1);
            Instruction::AddI { dst: 0, lhs, value }
        } else if let Some(constant) = self.constant_operand(&e2) {
            let lhs = self.put_any(e1);
            arithmetic.constant(0, lhs, constant)
        } else {
            let rhs = self.put_any(&mut e2);
            let lhs = self.put_any(e1);
            arithmetic.registers(0, lhs, rhs)
        };
        let pc = self.emit_at(instruction, span);
        self.free_exps(e1, &e2);
        *e1 = Exp::new(Kind::Reloc(pc), span);
        self.fix_line(line);
    }

    /// Prepares the left operand `e` of a comparison with `operator` before its right operand is
    /// compiled, as PUC-Rio's `luaK_infix` does: equality and identity keep a constant, an
    /// ordering keeps a small integer, and anything else goes to a register.
    pub(super) fn compare_infix(&mut self, operator: CompareOp, e: &mut Exp) {
        self.discharge_vars(e);
        let keep = match operator {
            CompareOp::Equal | CompareOp::NotEqual | CompareOp::Is | CompareOp::IsNot => {
                e.constant().is_some()
            }
            CompareOp::Less
            | CompareOp::LessEqual
            | CompareOp::Greater
            | CompareOp::GreaterEqual => e.small_integer().is_some(),
            CompareOp::In | CompareOp::NotIn => false,
        };
        if !keep {
            self.put_any(e);
        }
    }

    /// Emits the comparison `e1 operator e2`, whose span is `span`, and the jump taken when it is
    /// true, and returns the comparison, as PUC-Rio's `codeeq` and `codeorder` do. It frees the
    /// registers of both operands.
    pub(super) fn compare(
        &mut self,
        operator: CompareOp,
        mut e1: Exp,
        mut e2: Exp,
        span: ByteRange,
    ) -> Exp {
        self.discharge_vars(&mut e2);
        let test = match operator {
            CompareOp::Equal | CompareOp::NotEqual | CompareOp::Is | CompareOp::IsNot => {
                if !matches!(e1.kind, Kind::Fixed(_)) {
                    std::mem::swap(&mut e1, &mut e2);
                }
                let lhs = self.put_any(&mut e1);
                let jump_if = matches!(operator, CompareOp::Equal | CompareOp::Is);
                if let Some(value) = e2.small_integer() {
                    Instruction::EqI {
                        lhs,
                        value,
                        jump_if,
                    }
                } else if let Some(constant) = self.constant_operand(&e2) {
                    Instruction::EqK {
                        lhs,
                        constant,
                        jump_if,
                    }
                } else {
                    let rhs = self.put_any(&mut e2);
                    if matches!(operator, CompareOp::Is | CompareOp::IsNot) {
                        Instruction::Is { lhs, rhs, jump_if }
                    } else {
                        Instruction::Eq { lhs, rhs, jump_if }
                    }
                }
            }
            CompareOp::Less | CompareOp::LessEqual => self.order(operator, &mut e1, &mut e2),
            CompareOp::Greater => self.order(CompareOp::Less, &mut e2, &mut e1),
            CompareOp::GreaterEqual => self.order(CompareOp::LessEqual, &mut e2, &mut e1),
            CompareOp::In | CompareOp::NotIn => {
                let lhs = self.put_any(&mut e1);
                let rhs = self.put_any(&mut e2);
                Instruction::In {
                    lhs,
                    rhs,
                    jump_if: operator == CompareOp::In,
                }
            }
        };
        self.free_exps(&e1, &e2);
        self.span = span;
        Exp::new(Kind::Jump(self.condition_jump(test)), span)
    }

    /// Returns the test of `e1 < e2`, or of `e1 <= e2` when `operator` says so, with a small
    /// integer as an immediate operand on either side, as PUC-Rio's `codeorder` does.
    fn order(&mut self, operator: CompareOp, e1: &mut Exp, e2: &mut Exp) -> Instruction {
        let less = operator == CompareOp::Less;
        if let Some(value) = e2.small_integer() {
            let lhs = self.put_any(e1);
            if less {
                Instruction::LtI {
                    lhs,
                    value,
                    jump_if: true,
                }
            } else {
                Instruction::LeI {
                    lhs,
                    value,
                    jump_if: true,
                }
            }
        } else if let Some(value) = e1.small_integer() {
            let lhs = self.put_any(e2);
            if less {
                Instruction::GtI {
                    lhs,
                    value,
                    jump_if: true,
                }
            } else {
                Instruction::GeI {
                    lhs,
                    value,
                    jump_if: true,
                }
            }
        } else {
            let lhs = self.put_any(e1);
            let rhs = self.put_any(e2);
            if less {
                Instruction::Lt {
                    lhs,
                    rhs,
                    jump_if: true,
                }
            } else {
                Instruction::Le {
                    lhs,
                    rhs,
                    jump_if: true,
                }
            }
        }
    }
}
