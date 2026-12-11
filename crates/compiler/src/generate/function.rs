//! The builder of one function's prototype: [`Function`] holds the code emitted so far, with its
//! lines and spans, constants, children, and debug locals, the registers in use, and the lists of jumps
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
//!
//! The builder also keeps the function's blocks, its labels, and its `goto` and `break` statements
//! whose labels aren't known yet, and joins each `goto` to its label when the label's block ends, as
//! PUC-Rio's `leaveblock` does: that is when every label the `goto` could reach is known.

use std::collections::HashMap;

use lunaferra_bytecode::{
    ByteRange, Constant, I24, Instruction, LocalVar, Opcode, Prototype, U24, UpvalueDesc,
};
use lunaferra_syntax::Span;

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

/// What a block is to `break`: a loop's block, which a `break` leaves, or any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockKind {
    /// A block that isn't a loop's.
    Plain,
    /// The block of a loop with no `break` yet.
    Loop,
    /// The block of a loop that a `break` leaves, which needs a label where it ends.
    BrokenLoop,
}

/// An open block of a function: the registers its locals start at, and whether a closure
/// captures one of them, as PUC-Rio's `BlockCnt`.
#[derive(Clone, Copy, Debug)]
struct Block {
    /// The registers active locals held when it opened.
    active: u8,
    /// The number of locals in scope when it opened, so it can end the ranges of its own.
    open: usize,
    /// The number of variables in scope when it opened, as PUC-Rio's `nactvar` counts them.
    variables: usize,
    /// The function's labels before its own.
    first_label: usize,
    /// The function's pending gotos before its own.
    first_goto: usize,
    /// Whether it ends with a `CLOSE`: a closure captures one of its locals, or it holds a
    /// `<close>` variable.
    captured: bool,
    /// Whether it is a loop's.
    kind: BlockKind,
    /// Whether it is in the scope of a `<close>` variable, where a `return` makes no tail call.
    inside_to_be_closed: bool,
}

/// A label of the function, which the `goto` statements in its block and the blocks nested in it
/// may jump to, as PUC-Rio's `Labeldesc`.
#[derive(Clone, Debug)]
struct Label {
    name: Box<[u8]>,
    /// The line of its `::`.
    line: u32,
    /// Where it is in the code.
    pc: usize,
    /// The variables in scope where it is.
    variables: usize,
    /// The registers those variables hold, from which a `goto` to the label closes the rest.
    level: u8,
}

/// A `goto` or `break` whose label isn't known yet: a `JMP`, and a dead `CLOSE` after it that
/// trades places with it if the jump leaves the scope of a variable that must be closed.
#[derive(Clone, Debug)]
struct Goto {
    /// The label's name, which is `break` for a `break`.
    name: Box<[u8]>,
    /// The span of the name, or of the `break`.
    span: Span,
    /// The line of the `goto` or `break`.
    line: u32,
    /// The position of the `JMP`.
    pc: usize,
    /// The variables in scope at the `goto`, or in the block it has left last.
    variables: usize,
    /// The registers those variables hold.
    level: u8,
    /// Whether it leaves a block whose `CLOSE` it jumps over.
    close: bool,
}

/// Why a block's `goto` statements couldn't be joined to their labels, as PUC-Rio's
/// `jumpscopeerror` and `undefgoto` report it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum JumpError {
    /// A `goto` before a local's declaration jumps to a label in the local's scope.
    IntoScope {
        /// The label's name.
        label: Box<[u8]>,
        /// The span of the name in the `goto`.
        span: Span,
        /// The line of the `goto`.
        line: u32,
        /// The first local whose scope the jump enters.
        local: Box<[u8]>,
    },
    /// A `goto` whose label no block around it has.
    NoLabel {
        /// The label's name.
        label: Box<[u8]>,
        /// The span of the name in the `goto`.
        span: Span,
        /// The line of the `goto`.
        line: u32,
    },
    /// A `break` that no loop holds, which only a tree built without the parser's error has.
    Break {
        /// The span of the `break`.
        span: Span,
        /// Its line.
        line: u32,
    },
}

/// The name a `break` stands for, as `goto` that name: a reserved word, so no label has it.
const BREAK: &[u8] = b"break";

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
    spans: Vec<ByteRange>,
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
    /// The names of the variables in scope, as PUC-Rio's `actvar` holds them: the locals and
    /// the `<const>` locals that take no register.
    variables: Vec<Box<[u8]>>,
    blocks: Vec<Block>,
    /// The labels of the open blocks, the innermost last.
    labels: Vec<Label>,
    /// The position in `labels` of the label with each name. No label is put where another of
    /// its name is visible, so the names in `labels` differ, and a `goto`'s label is found
    /// without a search, however many labels a source has.
    label_index: HashMap<Box<[u8]>, usize>,
    /// The `goto` and `break` statements whose labels aren't known yet, in the order of the
    /// source.
    gotos: Vec<Goto>,
    /// The register of each local in scope.
    registers: HashMap<VarId, u8>,
    caps: Caps,
    params: u8,
    /// How the function takes extra arguments.
    pub(super) varargs: Varargs,
    /// The register that holds the running closure, for the closures nested in it that take it
    /// as an upvalue, if any does.
    pub(super) running: Option<u8>,
    /// The name of the variable that is the running closure in the function's body, for a
    /// self-recursive function, which the debug information keeps when the code has a `SELF`.
    pub(super) running_name: Option<Box<str>>,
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
    /// The span each new instruction gets: the bytes of the source it comes from.
    pub(super) span: ByteRange,
    /// The line PUC-Rio counts the function from, which its limit errors name, or 0 for the main
    /// chunk.
    pub(super) line_defined: u32,
    /// The line of the function's `end`, once it is read, or 0 for the main chunk.
    pub(super) last_line_defined: u32,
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
            spans: Vec::new(),
            offsets: Vec::new(),
            constants: Vec::new(),
            constant_index: HashMap::new(),
            children: Vec::new(),
            upvalues,
            upvalue_names,
            locals: Vec::new(),
            open: Vec::new(),
            variables: Vec::new(),
            blocks: Vec::new(),
            labels: Vec::new(),
            label_index: HashMap::new(),
            gotos: Vec::new(),
            registers: HashMap::new(),
            caps,
            params: 0,
            varargs: Varargs::None,
            running: None,
            running_name: None,
            hidden: 0,
            active: 0,
            free: 0,
            max: 0,
            last_target: 0,
            line: line_defined,
            span: ByteRange::default(),
            line_defined,
            last_line_defined: 0,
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

    /// Emits `instruction` on the current line, with the current span, and returns its position.
    pub(super) fn emit(&mut self, instruction: Instruction) -> usize {
        self.code.push(instruction);
        self.lines.push(self.line);
        self.spans.push(self.span);
        self.offsets.push(0);
        self.code.len() - 1
    }

    /// Emits `instruction` as [`Function::emit`] does, with `span` as its span and the span of
    /// the instructions after it, until another is set.
    pub(super) fn emit_at(&mut self, instruction: Instruction, span: ByteRange) -> usize {
        self.span = span;
        self.emit(instruction)
    }

    /// Gives the last instruction `line`, as PUC-Rio's `luaK_fixline` does.
    pub(super) fn fix_line(&mut self, line: u32) {
        *self
            .lines
            .last_mut()
            .expect("a line is fixed only after an instruction is emitted") = line;
    }

    /// Returns the span of the instruction at `pc`.
    pub(super) fn span_at(&self, pc: usize) -> ByteRange {
        self.spans[pc]
    }

    /// Removes the last instruction, as PUC-Rio's `removelastinstruction` does.
    pub(super) fn remove_last(&mut self) {
        self.code.pop();
        self.lines.pop();
        self.spans.pop();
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
        self.variables.push(Box::from(name));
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

    /// Brings a `<const>` local named `name` whose value is a constant into scope: it takes no
    /// register, but it is a variable that a `goto` may jump into the scope of, as in PUC-Rio.
    pub(super) fn declare_constant(&mut self, name: &[u8]) {
        self.variables.push(Box::from(name));
    }

    /// Returns the register of `var`, a local in scope.
    pub(super) fn register(&self, var: VarId) -> u8 {
        *self
            .registers
            .get(&var)
            .expect("the resolution names only the locals in scope where they are used")
    }

    /// Opens a block of `kind`, as PUC-Rio's `enterblock` does.
    pub(super) fn open_block(&mut self, kind: BlockKind) {
        let inside_to_be_closed = self
            .blocks
            .last()
            .is_some_and(|block| block.inside_to_be_closed);
        self.blocks.push(Block {
            active: self.active,
            open: self.open.len(),
            variables: self.variables.len(),
            first_label: self.labels.len(),
            first_goto: self.gotos.len(),
            captured: false,
            kind,
            inside_to_be_closed,
        });
    }

    /// Closes the innermost block, as PUC-Rio's `leaveblock` does: emits a `CLOSE` if `nested`
    /// says it is a block inside the function's body and it has a local to close, ends the ranges
    /// of its locals and frees their registers, puts the label that its `break` statements jump
    /// to after it if it is a loop's, and joins its pending `goto` statements to its labels. Those
    /// with no label in it are left to the block around it.
    ///
    /// # Errors
    ///
    /// Returns a [`JumpError`] for the first `goto` that jumps into the scope of a local, or, in
    /// the function's outermost block, has no label.
    pub(super) fn close_block(&mut self, nested: bool) -> Result<(), JumpError> {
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
        if block.kind == BlockKind::BrokenLoop {
            let pc = self.label();
            self.push_label(Label {
                name: Box::from(BREAK),
                line: 0,
                pc,
                variables: block.variables,
                level: block.active,
            });
        }
        let solved = self.solve_gotos(&block);
        self.variables.truncate(block.variables);
        solved?;
        match self.gotos.get(block.first_goto) {
            Some(goto) if !nested => Err(if *goto.name == *BREAK {
                JumpError::Break {
                    span: goto.span,
                    line: goto.line,
                }
            } else {
                JumpError::NoLabel {
                    label: goto.name.clone(),
                    span: goto.span,
                    line: goto.line,
                }
            }),
            _ => Ok(()),
        }
    }

    /// Joins each pending `goto` of `block`, which is ending, to the label of the same name in it,
    /// and moves the rest out to the block around it, in the order of the source, as PUC-Rio's
    /// `solvegotos` does. A `goto` that leaves the block over its `CLOSE` must close its locals
    /// itself. Then it removes the block's labels.
    fn solve_gotos(&mut self, block: &Block) -> Result<(), JumpError> {
        let pending = self.gotos.split_off(block.first_goto);
        let mut solved = Ok(());
        for mut goto in pending {
            let label = self
                .label_index
                .get(&goto.name)
                .filter(|&&at| at >= block.first_label)
                .map(|&at| self.labels[at].clone());
            match label {
                Some(label) => {
                    solved = solved.and_then(|()| self.close_goto(goto, &label, block.captured));
                }
                None => {
                    if block.captured && goto.level > block.active {
                        goto.close = true;
                    }
                    goto.variables = block.variables;
                    goto.level = block.active;
                    self.gotos.push(goto);
                }
            }
        }
        for label in self.labels.drain(block.first_label..) {
            self.label_index.remove(&label.name);
        }
        solved
    }

    /// Makes `goto` jump to `label`, as PUC-Rio's `closegoto` does. It closes the locals from the
    /// label's level up first when it leaves a block whose `CLOSE` it jumps over, or, in a block
    /// that `captured` says has locals to close, the scope of one of its locals.
    fn close_goto(&mut self, goto: Goto, label: &Label, captured: bool) -> Result<(), JumpError> {
        if goto.variables < label.variables {
            return Err(JumpError::IntoScope {
                label: goto.name,
                span: goto.span,
                line: goto.line,
                local: self.variables[goto.variables].clone(),
            });
        }
        let mut pc = goto.pc;
        if goto.close || (label.variables < goto.variables && captured) {
            // The jump moves onto the dead `CLOSE` after it, which takes its place.
            self.code[pc + 1] = self.code[pc];
            self.offsets[pc + 1] = self.offsets[pc];
            self.offsets[pc] = 0;
            self.code[pc] = Instruction::Close { first: label.level };
            pc += 1;
        }
        self.patch_list(Some(pc), label.pc);
        Ok(())
    }

    /// Adds `label` to the labels of the innermost block.
    fn push_label(&mut self, label: Label) {
        self.label_index
            .insert(label.name.clone(), self.labels.len());
        self.labels.push(label);
    }

    /// Returns the line of the label named `name` that is visible here, if there is one, as
    /// PUC-Rio's `checkrepeated` finds it.
    pub(super) fn label_line(&self, name: &[u8]) -> Option<u32> {
        self.label_index.get(name).map(|&at| self.labels[at].line)
    }

    /// Puts a label named `name`, whose `::` is on `line`, at the next instruction, as PUC-Rio's
    /// `createlabel` does. A label that is `last` in its block, with nothing after it but other
    /// labels and `;`, is out of the scope of the block's locals, so a `goto` from before them may
    /// jump to it.
    pub(super) fn create_label(&mut self, name: &[u8], line: u32, last: bool) {
        let pc = self.label();
        let block = self
            .blocks
            .last()
            .expect("every label is in a block, which the function's body opens");
        let (variables, level) = if last {
            (block.variables, block.active)
        } else {
            (self.variables.len(), self.active)
        };
        self.push_label(Label {
            name: Box::from(name),
            line,
            pc,
            variables,
            level,
        });
    }

    /// Emits a `goto` to the label `name`, on `line`, whose name is at `span`, as PUC-Rio's
    /// `newgotoentry` does: a `JMP`, patched once the label is known, and a dead `CLOSE` after it.
    /// The `CLOSE` names register 0, so the frame holds at least one register.
    pub(super) fn goto(&mut self, name: &[u8], span: Span, line: u32) {
        let pc = self.jump();
        self.emit(Instruction::Close { first: 0 });
        self.max = self.max.max(1);
        self.gotos.push(Goto {
            name: Box::from(name),
            span,
            line,
            pc,
            variables: self.variables.len(),
            level: self.active,
            close: false,
        });
    }

    /// Emits a `break`, on `line`, at `span`: a `goto` to the end of the innermost loop, whose
    /// block then puts a label there, as PUC-Rio's `breakstat` does. With no loop around it, which
    /// only a tree built without the parser's error has, its function's outermost block reports
    /// it.
    pub(super) fn break_loop(&mut self, span: Span, line: u32) {
        if let Some(block) = self
            .blocks
            .iter_mut()
            .rev()
            .find(|block| block.kind != BlockKind::Plain)
        {
            block.kind = BlockKind::BrokenLoop;
        }
        self.goto(BREAK, span, line);
    }

    /// Makes the innermost block end with a `CLOSE` of its locals and make no tail call, for a
    /// `<close>` variable in it, as PUC-Rio's `marktobeclosed` does.
    pub(super) fn mark_to_be_closed(&mut self) {
        let block = self
            .blocks
            .last_mut()
            .expect("every local is in a block, which the function's body opens");
        block.captured = true;
        block.inside_to_be_closed = true;
    }

    /// Returns whether the code is in the scope of a `<close>` variable, where a `return` makes
    /// no tail call.
    pub(super) fn inside_to_be_closed(&self) -> bool {
        self.blocks
            .last()
            .is_some_and(|block| block.inside_to_be_closed)
    }

    /// Returns whether a closure captures a local of the innermost block, or it holds a `<close>`
    /// variable.
    pub(super) fn block_captured(&self) -> bool {
        self.blocks.last().is_some_and(|block| block.captured)
    }

    /// Returns the registers that the locals in scope held when the innermost block opened.
    pub(super) fn block_level(&self) -> u8 {
        self.blocks.last().map_or(0, |block| block.active)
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

    /// Patches every jump in `list` to go to `target`, as PUC-Rio's `luaK_patchlist` does.
    pub(super) fn patch_list(&mut self, list: Option<usize>, target: usize) {
        self.patch_list_with(list, target, None, target);
    }

    /// Emits a jump to `target`, as PUC-Rio's `luaK_jumpto` does.
    pub(super) fn jump_to(&mut self, target: usize) {
        let jump = self.jump();
        self.patch_list(Some(jump), target);
    }

    /// Returns the distance from the loop instruction at `pc` to `destination`, ahead or back, which
    /// its operand holds, as PUC-Rio's `fixforjump` computes it. Past the reach of the operand, it
    /// records that the loop is too long, and returns 0.
    pub(super) fn loop_distance(&mut self, pc: usize, destination: usize) -> u16 {
        u16::try_from(destination.abs_diff(pc + 1)).unwrap_or_else(|_| {
            self.fail(Fail::TooLong);
            0
        })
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
        prototype.debug.spans = self.spans;
        prototype.debug.locals = self.locals;
        prototype.debug.upvalue_names = self.upvalue_names;
        let loads_self = self
            .code
            .iter()
            .any(|instruction| matches!(instruction, Instruction::LoadSelf { .. }));
        prototype.debug.running_name = self.running_name.filter(|_| loads_self);
        prototype.debug.line_defined = self.line_defined;
        prototype.debug.last_line_defined = self.last_line_defined;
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
