//! The builder of one function's prototype: [`Function`] holds the code emitted so far, with its
//! lines, constants, children, and debug locals, the registers in use, and the lists of jumps
//! still to be patched, as PUC-Rio Lua 5.5.1's `FuncState` does.
//!
//! A module of its own because it is the one place that writes code, so the limits that the
//! operands set are checked here: the registers a frame holds, the constants and children a
//! prototype holds, and how far a jump reaches.
//!
//! PUC-Rio raises an error the moment code passes one of these limits. The builder records the
//! first instead, in [`Function::failed`], and goes on with values that keep every operand in
//! range, so the code generator's steps need no error path of their own; the generator reports the
//! failure once the step that met it ends, near the token the step reached. Only the limits a
//! function meets in a known place return an error at once: the local variables in scope.

use std::collections::HashMap;

use lunaferra_bytecode::{
    Constant, I24, Instruction, LocalVar, Opcode, Prototype, U24, UpvalueDesc,
};

use crate::error::Limit;
use crate::resolution::VarId;

/// Why emitting code failed: a limit of the function's operands or of PUC-Rio's parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fail {
    /// The function needs more of something than the limit allows.
    TooMany(Limit),
    /// A jump reaches farther than a `JMP` can.
    TooLong,
}

/// The limits that the builder and the code generator enforce. The code generator uses
/// [`Caps::DEFAULT`], the limits of the instructions' operands; a unit test can lower one to reach
/// its error without a source of many megabytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Caps {
    /// The most constants a prototype holds: those that `LOADKX` reaches.
    pub(super) constants: usize,
    /// The most prototypes nested directly in one: those that `CLOSURE` reaches.
    pub(super) children: usize,
    /// The farthest a jump goes forward; it goes one more backward.
    pub(super) jump: i32,
    /// The most fields a table constructor holds, so each batch of positional fields starts at a
    /// position that `SETLIST`'s `EXTRA` word holds.
    pub(super) items: usize,
}

impl Caps {
    /// The limits that the instructions' operands set.
    pub(super) const DEFAULT: Self = Self {
        constants: 1 << 24,
        children: 1 << 16,
        jump: I24::MAX.get(),
        items: 1 << 24,
    };
}

/// The most registers a frame holds, as PUC-Rio's `MAX_FSTACK`: registers 0 to 254.
const MAX_REGISTERS: usize = 255;
/// The most registers that local variables hold at once, as PUC-Rio's `MAXVARS`.
const MAX_LOCALS: usize = 200;
/// The offset that ends a list of jumps still to be patched, as PUC-Rio's `NO_JUMP`.
const NO_JUMP: i32 = -1;
/// The bit of an encoded word that holds `C`'s lowest bit: a test's flag `k`.
const K_BIT: u32 = 1 << 24;
/// The bits of an encoded word that hold `A`.
const A_BITS: u32 = 0xff << 8;
/// The bits of an encoded word that hold `C`.
const C_BITS: u32 = 0xff << 24;

/// An open block of a function: the registers its locals start at, and whether a closure
/// captures one of them.
#[derive(Clone, Copy, Debug)]
struct Block {
    /// The registers active locals held when it opened.
    active: u8,
    /// The number of locals in scope when it opened, so it can end the ranges of its own.
    open: usize,
    /// Whether a closure captures one of its locals, which a `CLOSE` must close when it ends.
    captured: bool,
}

/// How a function takes extra arguments, which decides what `...` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Varargs {
    /// The function takes none.
    None,
    /// The main chunk, which takes them with no register for them, as in PUC-Rio.
    Chunk,
    /// A function with `...` alone, which keeps a register for it that it doesn't use, as
    /// PUC-Rio's `(vararg table)` register, so that it takes the same registers.
    Unnamed,
    /// A function with a named `...`, whose table is in this register.
    Table(u8),
}

/// The builder of one function's prototype.
#[derive(Debug)]
pub(super) struct Function {
    code: Vec<Instruction>,
    lines: Vec<u32>,
    /// The offset of each jump, by position: the jump's own offset once it is patched, or the
    /// offset to the next jump in its list, or [`NO_JUMP`] at the list's end, until then. Other
    /// instructions hold 0.
    offsets: Vec<i32>,
    constants: Vec<Constant>,
    constant_index: HashMap<Constant, u32>,
    children: Vec<Prototype>,
    upvalues: Vec<UpvalueDesc>,
    upvalue_names: Vec<Box<str>>,
    locals: Vec<LocalVar>,
    /// The positions in `locals` of the locals in scope, whose ranges haven't ended.
    open: Vec<usize>,
    blocks: Vec<Block>,
    /// The register of each local in scope.
    registers: HashMap<VarId, u8>,
    caps: Caps,
    params: u8,
    /// How the function takes extra arguments.
    pub(super) varargs: Varargs,
    /// The register that holds the running closure, for the closures nested in it that take it
    /// as an upvalue, if any does.
    pub(super) running: Option<u8>,
    /// The registers that hold no local variable but stay in use for the whole call: the running
    /// closure's, which PUC-Rio's limit on local variables doesn't count.
    hidden: u8,
    /// The registers that active locals hold, as PUC-Rio's `luaY_nvarstack` gives them.
    pub(super) active: u8,
    /// The first free register.
    pub(super) free: u8,
    /// The most registers in use so far.
    max: u8,
    /// The position of the last jump target, before which no instruction may change the one
    /// before it.
    last_target: usize,
    /// The line each new instruction gets.
    pub(super) line: u32,
    /// The line PUC-Rio counts the function from, which its limit errors name, or 0 for the main
    /// chunk.
    pub(super) line_defined: u32,
    /// The first limit the code passed, which the code generator reports.
    pub(super) failed: Option<Fail>,
}

impl Function {
    /// Returns the builder of a function that starts on `line_defined`, as PUC-Rio counts it,
    /// with `upvalues` named by `upvalue_names`.
    pub(super) fn new(
        line_defined: u32,
        upvalues: Vec<UpvalueDesc>,
        upvalue_names: Vec<Box<str>>,
        caps: Caps,
    ) -> Self {
        Self {
            code: Vec::new(),
            lines: Vec::new(),
            offsets: Vec::new(),
            constants: Vec::new(),
            constant_index: HashMap::new(),
            children: Vec::new(),
            upvalues,
            upvalue_names,
            locals: Vec::new(),
            open: Vec::new(),
            blocks: Vec::new(),
            registers: HashMap::new(),
            caps,
            params: 0,
            varargs: Varargs::None,
            running: None,
            hidden: 0,
            active: 0,
            free: 0,
            max: 0,
            last_target: 0,
            line: line_defined,
            line_defined,
            failed: None,
        }
    }

    /// Records `fail`, unless the code has passed a limit already.
    pub(super) fn fail(&mut self, fail: Fail) {
        self.failed = self.failed.or(Some(fail));
    }

    /// Returns the position the next instruction takes.
    pub(super) fn pc(&self) -> usize {
        self.code.len()
    }

    /// Returns the instruction at `pc`.
    pub(super) fn at(&self, pc: usize) -> Instruction {
        self.code[pc]
    }

    /// Replaces the instruction at `pc`.
    pub(super) fn set(&mut self, pc: usize, instruction: Instruction) {
        self.code[pc] = instruction;
    }

    /// Emits `instruction` on the current line, and returns its position.
    pub(super) fn emit(&mut self, instruction: Instruction) -> usize {
        self.code.push(instruction);
        self.lines.push(self.line);
        self.offsets.push(0);
        self.code.len() - 1
    }

    /// Gives the last instruction `line`, as PUC-Rio's `luaK_fixline` does.
    pub(super) fn fix_line(&mut self, line: u32) {
        *self
            .lines
            .last_mut()
            .expect("a line is fixed only after an instruction is emitted") = line;
    }

    /// Removes the last instruction, as PUC-Rio's `removelastinstruction` does.
    pub(super) fn remove_last(&mut self) {
        self.code.pop();
        self.lines.pop();
        self.offsets.pop();
    }

    /// Returns the instruction before the next, if no jump may land between them, as PUC-Rio's
    /// `previousinstruction` does.
    fn previous(&self) -> Option<Instruction> {
        if self.pc() > self.last_target {
            self.code.last().copied()
        } else {
            None
        }
    }

    /// Marks the next position as a jump target, and returns it.
    pub(super) fn label(&mut self) -> usize {
        self.last_target = self.pc();
        self.last_target
    }

    // Parameters and locals.

    /// Records that the function's first `params` locals, its named parameters, take the first
    /// registers, and how it takes extra arguments.
    pub(super) fn set_params(&mut self, params: u8, varargs: Varargs) {
        self.params = params;
        self.varargs = varargs;
    }

    /// Brings a local named `name` into scope in the register after the active locals, and
    /// returns that register: the variable `var`, or a register no name reaches for `None`. Its
    /// range starts at the next instruction. Its block closes it when it ends if `captured` says
    /// a closure captures it.
    ///
    /// # Errors
    ///
    /// Returns [`Limit::LocalVariables`] for the 201st register that locals hold at once.
    pub(super) fn activate(
        &mut self,
        var: Option<VarId>,
        name: &[u8],
        captured: bool,
    ) -> Result<u8, Fail> {
        let register = self.active;
        let locals = usize::from(register) + 1 - usize::from(self.hidden);
        if locals > MAX_LOCALS {
            return Err(Fail::TooMany(Limit::LocalVariables));
        }
        self.active += 1;
        if let Some(var) = var {
            self.registers.insert(var, register);
        }
        self.open.push(self.locals.len());
        self.locals.push(LocalVar {
            name: String::from_utf8_lossy(name).into(),
            register,
            start: self.debug_pc(),
            end: 0,
        });
        if captured {
            self.blocks
                .last_mut()
                .expect("every local is in a block, which the function's body opens")
                .captured = true;
        }
        Ok(register)
    }

    /// Keeps the register after the active locals for something that is no local variable for
    /// the whole call, such as the running closure, and returns it. The locals before it are at
    /// most 202, so it is always within the frame.
    pub(super) fn hide(&mut self) -> u8 {
        let register = self.active;
        self.reserve(1);
        self.active += 1;
        self.hidden += 1;
        register
    }

    /// Returns the register of `var`, a local in scope.
    pub(super) fn register(&self, var: VarId) -> u8 {
        *self
            .registers
            .get(&var)
            .expect("the resolution names only the locals in scope where they are used")
    }

    /// Opens a block.
    pub(super) fn open_block(&mut self) {
        self.blocks.push(Block {
            active: self.active,
            open: self.open.len(),
            captured: false,
        });
    }

    /// Closes the innermost block: emits a `CLOSE` if `nested` says it is a block inside the
    /// function's body and a closure captured one of its locals, then ends the ranges of its
    /// locals and frees their registers, as PUC-Rio's `leaveblock` does.
    pub(super) fn close_block(&mut self, nested: bool) {
        let block = self.blocks.pop().expect("each block closes after it opens");
        if nested && block.captured {
            self.emit(Instruction::Close {
                first: block.active,
            });
        }
        let end = self.debug_pc();
        for at in self.open.drain(block.open..) {
            self.locals[at].end = end;
        }
        self.active = block.active;
        self.free = block.active;
    }

    /// Starts the range of the last local brought into scope at the next instruction, as
    /// PUC-Rio's `localfunc` does for a local function, whose own body doesn't see it in the
    /// debug information.
    pub(super) fn start_last_local(&mut self) {
        let start = self.debug_pc();
        self.locals
            .last_mut()
            .expect("a local function's local is brought into scope before its body")
            .start = start;
    }

    /// Returns the position of the next instruction as debug information holds it.
    fn debug_pc(&self) -> u32 {
        u32::try_from(self.pc()).unwrap_or(u32::MAX)
    }

    // Registers.

    /// Checks that `n` more registers fit in the frame, and counts them toward its size, as
    /// PUC-Rio's `luaK_checkstack` does. Past the frame, it records [`Limit::Registers`], and
    /// counts the registers that fit.
    pub(super) fn check_stack(&mut self, n: usize) {
        let top = usize::from(self.free) + n;
        if top > MAX_REGISTERS {
            self.fail(Fail::TooMany(Limit::Registers));
        }
        self.max = self
            .max
            .max(u8::try_from(top.min(MAX_REGISTERS)).unwrap_or(u8::MAX));
    }

    /// Takes `n` more registers, as PUC-Rio's `luaK_reserveregs` does. Past the frame, it
    /// records [`Limit::Registers`] and takes the registers that fit, so the code goes on with
    /// registers in range until the failure is reported.
    pub(super) fn reserve(&mut self, n: usize) {
        self.check_stack(n);
        let top = (usize::from(self.free) + n).min(MAX_REGISTERS);
        self.free = u8::try_from(top).unwrap_or(u8::MAX);
    }

    /// Frees `register` if it holds a temporary value, not a local, as PUC-Rio's `freereg`
    /// does. A temporary is always the last register taken.
    pub(super) fn free_register(&mut self, register: u8) {
        if register >= self.active {
            self.free = self.free.saturating_sub(1);
        }
    }

    // Constants.

    /// Returns the index of `value` among the constants, adding it if it is new. Past the most a
    /// prototype holds, it records [`Limit::Constants`].
    pub(super) fn constant(&mut self, value: Constant) -> u32 {
        if let Some(&index) = self.constant_index.get(&value) {
            return index;
        }
        if self.constants.len() >= self.caps.constants {
            self.fail(Fail::TooMany(Limit::Constants));
        }
        let index = u32::try_from(self.constants.len()).unwrap_or(u32::MAX);
        self.constants.push(value.clone());
        self.constant_index.insert(value, index);
        index
    }

    /// Returns the index of the string `bytes` among the constants, adding it if it is new.
    pub(super) fn string(&mut self, bytes: &[u8]) -> u32 {
        self.constant(Constant::String(Box::from(bytes)))
    }

    /// Returns the operand that names the string `name` for `CHECKASSIGNED` and `CHECKGLOBAL`:
    /// its index among the constants plus 1, or 0 when that doesn't fit, which names `?`.
    pub(super) fn name_operand(&mut self, name: &[u8]) -> u16 {
        let index = self.string(name);
        index
            .checked_add(1)
            .and_then(|operand| u16::try_from(operand).ok())
            .unwrap_or(0)
    }

    /// Loads the constant at `index` into `register`, with `LOADK`, or with `LOADKX` and an
    /// `EXTRA` word past the first 65,536 constants.
    pub(super) fn load_constant(&mut self, register: u8, index: u32) {
        match u16::try_from(index) {
            Ok(constant) => {
                self.emit(Instruction::LoadK {
                    dst: register,
                    constant,
                });
            }
            Err(_) => {
                self.emit(Instruction::LoadKx { dst: register });
                self.emit(Instruction::Extra {
                    value: U24::new(index).unwrap_or(U24::MAX),
                });
            }
        }
    }

    /// Loads `nil` into the `count` registers from `first`, merging with a `LOADNIL` just before
    /// that loads the registers next to them, as PUC-Rio's `luaK_nil` does.
    pub(super) fn load_nil(&mut self, first: u8, count: u8) {
        let last = first.saturating_add(count.saturating_sub(1));
        if let Some(Instruction::LoadNil {
            first: previous_first,
            count: previous_count,
        }) = self.previous()
        {
            let previous_last = previous_first.saturating_add(previous_count.saturating_sub(1));
            // The two ranges overlap or touch.
            let joins = first <= previous_last.saturating_add(1)
                && previous_first <= last.saturating_add(1);
            if joins {
                let first = first.min(previous_first);
                let last = last.max(previous_last);
                let pc = self.pc() - 1;
                self.code[pc] = Instruction::LoadNil {
                    first,
                    count: last - first + 1,
                };
                return;
            }
        }
        self.emit(Instruction::LoadNil { first, count });
    }

    // Children.

    /// Adds `child` to the prototypes nested in this one, and returns its index. Past the most
    /// a prototype holds, it records [`Limit::Functions`].
    pub(super) fn add_child(&mut self, child: Prototype) -> u16 {
        if self.children.len() >= self.caps.children {
            self.fail(Fail::TooMany(Limit::Functions));
        }
        let index = u16::try_from(self.children.len()).unwrap_or(u16::MAX);
        self.children.push(child);
        index
    }

    // Jumps.

    /// Emits a jump with no destination yet, the start of a new list of jumps, and returns its
    /// position.
    pub(super) fn jump(&mut self) -> usize {
        let pc = self.emit(Instruction::Jmp { offset: I24::MIN });
        self.offsets[pc] = NO_JUMP;
        pc
    }

    /// Returns the jump after the one at `pc` in its list, if there is one.
    fn next_jump(&self, pc: usize) -> Option<usize> {
        match self.offsets[pc] {
            NO_JUMP => None,
            offset => Some(target(pc, offset)),
        }
    }

    /// Returns the offset of a jump at `pc` to `destination`, if a jump reaches that far.
    fn offset(&self, pc: usize, destination: usize) -> Option<i32> {
        let from = i64::try_from(pc).unwrap_or(i64::MAX) + 1;
        let to = i64::try_from(destination).unwrap_or(i64::MAX);
        let reach = i64::from(self.caps.jump);
        i32::try_from(to - from)
            .ok()
            .filter(|&offset| (-reach - 1..=reach).contains(&i64::from(offset)))
    }

    /// Makes the jump at `pc` go to `destination`, as PUC-Rio's `fixjump` does. Past the reach of
    /// a jump, it records that the jump is too long.
    fn fix_jump(&mut self, pc: usize, destination: usize) {
        match self.offset(pc, destination) {
            Some(offset) => self.offsets[pc] = offset,
            None => self.fail(Fail::TooLong),
        }
    }

    /// Joins the list of jumps `rest` to the list `list`, as PUC-Rio's `luaK_concat` does.
    ///
    /// Every jump in a list is patched alike, so their order doesn't matter. PUC-Rio walks `list`
    /// to its end, so a chain such as `a and b and c ...`, which adds one jump at a time to a list
    /// that grows, takes time in proportion to the square of its length. This walks both lists at
    /// once and links the end of the shorter to the start of the other, so each join takes time in
    /// proportion to the shorter list.
    pub(super) fn concat(&mut self, list: &mut Option<usize>, rest: Option<usize>) {
        let (Some(first), Some(second)) = (*list, rest) else {
            *list = list.or(rest);
            return;
        };
        let (mut a, mut b) = (first, second);
        loop {
            match (self.next_jump(a), self.next_jump(b)) {
                (None, _) => return self.fix_jump(a, second),
                (_, None) => {
                    *list = Some(second);
                    return self.fix_jump(b, first);
                }
                (Some(next_a), Some(next_b)) => (a, b) = (next_a, next_b),
            }
        }
    }

    /// Returns the position of the instruction that decides whether the jump at `pc` is taken:
    /// the test before it, or the jump itself if it always jumps.
    fn control(&self, pc: usize) -> usize {
        pc.checked_sub(1)
            .filter(|&before| is_test(self.code[before]))
            .unwrap_or(pc)
    }

    /// Returns whether a jump in `list` produces no value: one whose test isn't a `TESTSET`.
    pub(super) fn need_value(&self, mut list: Option<usize>) -> bool {
        while let Some(pc) = list {
            if !matches!(self.code[self.control(pc)], Instruction::TestSet { .. }) {
                return true;
            }
            list = self.next_jump(pc);
        }
        false
    }

    /// Gives the `TESTSET` that controls the jump at `pc` the destination `register`, or turns it
    /// into a `TEST` when there is none or the value is already there, as PUC-Rio's
    /// `patchtestreg` does. Returns whether the jump's test was a `TESTSET`.
    fn patch_test_register(&mut self, pc: usize, register: Option<u8>) -> bool {
        let control = self.control(pc);
        let Instruction::TestSet { src, jump_if, .. } = self.code[control] else {
            return false;
        };
        self.code[control] = match register {
            Some(dst) if dst != src => Instruction::TestSet { dst, src, jump_if },
            _ => Instruction::Test { src, jump_if },
        };
        true
    }

    /// Turns every `TESTSET` in `list` into a `TEST`, because its value isn't needed.
    pub(super) fn remove_values(&mut self, mut list: Option<usize>) {
        while let Some(pc) = list {
            self.patch_test_register(pc, None);
            list = self.next_jump(pc);
        }
    }

    /// Patches each jump in `list`: one whose `TESTSET` produces a value goes to `value_target`
    /// and puts the value in `register`, and every other goes to `default_target`, as PUC-Rio's
    /// `patchlistaux` does.
    pub(super) fn patch_list_with(
        &mut self,
        mut list: Option<usize>,
        value_target: usize,
        register: Option<u8>,
        default_target: usize,
    ) {
        while let Some(pc) = list {
            list = self.next_jump(pc);
            let target = if self.patch_test_register(pc, register) {
                value_target
            } else {
                default_target
            };
            self.fix_jump(pc, target);
        }
    }

    /// Patches every jump in `list` to go to the next instruction, a jump target.
    pub(super) fn patch_to_here(&mut self, list: Option<usize>) {
        let here = self.label();
        self.patch_list_with(list, here, None, here);
    }

    /// Flips the flag `k` of the test that controls the jump at `pc`, so the jump is taken when
    /// the test is false instead of true, as PUC-Rio's `negatecondition` does.
    pub(super) fn negate(&mut self, pc: usize) {
        let control = self.control(pc);
        self.code[control] = recode(self.code[control], |word| word ^ K_BIT);
    }

    /// Sets the register that the instruction at `pc` writes, its `A`.
    pub(super) fn set_destination(&mut self, pc: usize, register: u8) {
        let a = u32::from(register) << 8;
        self.code[pc] = recode(self.code[pc], |word| (word & !A_BITS) | a);
    }

    /// Sets the count of results or values that the instruction at `pc` keeps, its `C`.
    pub(super) fn set_count(&mut self, pc: usize, count: u8) {
        let c = u32::from(count) << 24;
        self.code[pc] = recode(self.code[pc], |word| (word & !C_BITS) | c);
    }

    /// Turns the call at `pc` into a tail call, which keeps no count of results.
    pub(super) fn make_tail_call(&mut self, pc: usize) {
        let opcode = u32::from(Opcode::TailCall.byte());
        self.code[pc] = recode(self.code[pc], |word| (word & !C_BITS & !0xff) | opcode);
    }

    /// Ends the function and returns its prototype. Each jump to a jump goes straight to the
    /// final target, as PUC-Rio's `luaK_finish` does, when that is within its reach.
    pub(super) fn finish(mut self) -> Prototype {
        for pc in 0..self.code.len() {
            if let Instruction::Jmp { .. } = self.code[pc] {
                let own = self.offsets[pc];
                let offset = self.offset(pc, self.final_target(pc)).unwrap_or(own);
                self.code[pc] = Instruction::Jmp {
                    offset: I24::new(offset).unwrap_or(I24::MIN),
                };
            }
        }
        let mut prototype = Prototype::default();
        prototype.code = self
            .code
            .iter()
            .map(|instruction| instruction.encode())
            .collect();
        prototype.constants = self.constants;
        prototype.children = self.children;
        prototype.upvalues = self.upvalues;
        prototype.params = self.params;
        prototype.is_vararg = self.varargs != Varargs::None;
        prototype.max_registers = self.max;
        prototype.debug.lines = self.lines;
        prototype.debug.locals = self.locals;
        prototype.debug.upvalue_names = self.upvalue_names;
        prototype
    }

    /// Returns where the jump at `pc` ends up, following up to 100 jumps that it lands on, as
    /// PUC-Rio's `finaltarget` does.
    fn final_target(&self, pc: usize) -> usize {
        let mut at = target(pc, self.offsets[pc]);
        for _ in 0..100 {
            match self.code.get(at) {
                Some(Instruction::Jmp { .. }) => at = target(at, self.offsets[at]),
                _ => break,
            }
        }
        at
    }
}

/// Returns the position a jump at `pc` with `offset` goes to.
fn target(pc: usize, offset: i32) -> usize {
    let at = i64::try_from(pc).unwrap_or(i64::MAX) + 1 + i64::from(offset);
    usize::try_from(at).unwrap_or(0)
}

/// Returns whether `instruction` is a test, which decides whether the jump after it is taken.
const fn is_test(instruction: Instruction) -> bool {
    matches!(
        instruction,
        Instruction::Eq { .. }
            | Instruction::Lt { .. }
            | Instruction::Le { .. }
            | Instruction::EqK { .. }
            | Instruction::EqI { .. }
            | Instruction::LtI { .. }
            | Instruction::LeI { .. }
            | Instruction::GtI { .. }
            | Instruction::GeI { .. }
            | Instruction::In { .. }
            | Instruction::Is { .. }
            | Instruction::Test { .. }
            | Instruction::TestSet { .. }
    )
}

/// Returns `instruction` with its word changed by `change`. The changes the builder makes keep
/// the opcode, or turn a call into a tail call, and change an operand that the instruction uses
/// within its range, so the word still decodes.
fn recode(instruction: Instruction, change: impl FnOnce(u32) -> u32) -> Instruction {
    Instruction::decode(change(instruction.encode())).unwrap_or(instruction)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builder(caps: Caps) -> Function {
        Function::new(0, Vec::new(), Vec::new(), caps)
    }

    #[test]
    fn a_jump_reaches_8_388_607_ahead_and_8_388_608_back() {
        let mut function = builder(Caps::DEFAULT);
        let pc = function.jump();
        function.fix_jump(pc, 8_388_608);
        assert_eq!(function.offsets[pc], 8_388_607);
        assert_eq!(function.failed, None);
        function.fix_jump(pc, 8_388_609);
        assert_eq!(function.failed, Some(Fail::TooLong));
        let mut function = builder(Caps::DEFAULT);
        function.code = vec![Instruction::Return0; 8_388_609];
        function.offsets = vec![0; 8_388_609];
        function.fix_jump(8_388_607, 0);
        assert_eq!(function.offsets[8_388_607], -8_388_608);
        function.fix_jump(8_388_608, 0);
        assert_eq!(function.failed, Some(Fail::TooLong));
    }

    #[test]
    fn a_function_holds_at_most_its_cap_of_constants_and_children() {
        let mut function = builder(Caps {
            constants: 2,
            ..Caps::DEFAULT
        });
        assert_eq!(function.constant(Constant::Integer(1)), 0);
        assert_eq!(function.constant(Constant::Integer(2)), 1);
        assert_eq!(function.constant(Constant::Integer(1)), 0);
        assert_eq!(function.failed, None);
        assert_eq!(function.constant(Constant::Integer(3)), 2);
        assert_eq!(function.failed, Some(Fail::TooMany(Limit::Constants)));
        let mut function = builder(Caps {
            children: 1,
            ..Caps::DEFAULT
        });
        assert_eq!(function.add_child(Prototype::default()), 0);
        assert_eq!(function.failed, None);
        function.add_child(Prototype::default());
        assert_eq!(function.failed, Some(Fail::TooMany(Limit::Functions)));
    }

    #[test]
    fn registers_past_the_frame_are_recorded_and_the_frame_keeps_its_size() {
        let mut function = builder(Caps::DEFAULT);
        function.reserve(255);
        assert_eq!(
            (function.free, function.max, function.failed),
            (255, 255, None)
        );
        function.reserve(2);
        assert_eq!(
            (function.free, function.max, function.failed),
            (255, 255, Some(Fail::TooMany(Limit::Registers)))
        );
    }
}
