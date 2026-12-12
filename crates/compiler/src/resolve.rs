//! Name resolution: the walk that finds what each name of a chunk means, by the scoping rules of
//! the language spec (ADR-0025: locals by default, for the whole function), and the pass after it
//! that settles self-recursion and numbers each function's upvalues.
//!
//! The walk visits each function once, in the order of the source. Before it walks a function's
//! statements, [`scan`] reads them for the function's declarations and the names it assigns, which
//! reach the whole function. The walk keeps the locals in scope in each function, and the
//! variables that every path has assigned so far ([`assigned`]), so it can tell which reads of a
//! function-wide local need a check. It records each name as a variable or a global, but numbers
//! no upvalue: whether a function's name inside its own body is the running closure depends on
//! every assignment to that name, some of which may come later. The pass after the walk decides
//! that, then numbers the upvalues in the order of the source, which is PUC-Rio Lua 5.5.1's order.
//!
//! Neither the walk nor the scan recurses. Each keeps a stack of tasks: a statement, an expression,
//! or a step that ends a block, a loop, a path of an `if`, or a function, which the statement or
//! expression that holds it pushed, in reverse, so the first comes off the stack first. So the call
//! stack stays the same size however deeply the source nests, and a chunk nested to the parser's
//! limit resolves on a thread with a 256 KB stack, as ADR-0028 asks of the compiler.

mod assigned;
mod scan;

use std::collections::HashMap;
use std::mem;

use lunaferra_syntax::compact::{
    AttName, Attrib, Call, ExprId, ExprKind, FStringPart, FunctionId, List, Name, StatId, StatKind,
    TableField, TargetKind, Vararg,
};
use lunaferra_syntax::{CompactTree, Lexed, Near, Span, Token};

use lunaferra_bytecode::Constant;

use crate::TopLevel;
use crate::error::{Error, ErrorKind};
use crate::fold;
use crate::resolution::{
    Binding, FunctionRef, FunctionScope, Meaning, Place, Resolution, Slot, Upvalue, UpvalueSource,
    VarId, Variable, VariableKind,
};
use assigned::{Assigned, Checkpoint};
use scan::{Decl, DeclKind};

/// The most upvalues a function may have: PUC-Rio Lua 5.5.1's limit, which an 8-bit operand
/// also sets.
const MAX_UPVALUES: usize = 255;

/// Resolves every name of the chunk whose source is `source`, whose tokens are `lexed`, and whose
/// compact tree is `tree`, with `top_level` saying what the names its main function assigns become.
pub(crate) fn resolve(
    source: &[u8],
    lexed: &Lexed,
    tree: &CompactTree,
    top_level: TopLevel,
) -> Result<Resolution, Error> {
    let mut resolver = Resolver::new(source, lexed, tree, top_level);
    let walked = resolver.walk();
    resolver.finish(walked)
}

/// What a name refers to, as the walk finds it.
#[derive(Clone, Copy, Debug)]
enum Found {
    /// A variable.
    Var(VarId),
    /// A global, read-only when a declaration with `<const>` names it.
    Global { read_only: bool },
}

/// What a name refers to in the functions that enclose the one being walked.
#[derive(Clone, Copy, Debug)]
enum Outward {
    /// A variable.
    Var(VarId),
    /// A global that a `global` declaration names, read-only if it says `<const>`.
    Declared { read_only: bool },
    /// A global that no declaration names, with the innermost `global *` passed on the way out,
    /// if there is one, and whether it is read-only.
    Undeclared { collective: Option<bool> },
}

/// Whether a name is read or assigned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// One name that the walk resolved, which the pass after it turns into a [`Meaning`].
#[derive(Clone, Copy, Debug)]
struct Occurrence {
    /// The name's span.
    span: Span,
    /// The function the name is in, by its position in the resolver's functions.
    function: usize,
    /// The offset from which PUC-Rio's parser has read its next token when it resolves the name,
    /// the token that its error messages are near.
    after: u32,
    /// What the name refers to.
    kind: Use,
}

/// What an [`Occurrence`] refers to.
#[derive(Clone, Copy, Debug)]
enum Use {
    /// A variable, with whether the read must check that it is assigned.
    Var { var: VarId, check: bool },
    /// A global, with the variable `_ENV` is there and whether reading it must check that it is
    /// assigned.
    Global { env: VarId, check: bool },
}

/// A definition that may make a function self-recursive: a `local function`, or the one
/// assignment of a function to a function-wide local.
#[derive(Clone, Copy, Debug)]
struct Definition {
    /// The variable the definition assigns.
    var: VarId,
    /// The function it defines, by its position in the resolver's functions.
    function: usize,
    /// The number of assignments to the variable that leave the function self-recursive: none for
    /// a `local function`, whose declaration isn't one, and one, this one, for a function-wide
    /// local.
    writes: u32,
}

/// What an upvalue holds, by which a function finds an upvalue it already has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum UpKey {
    /// A variable of an enclosing function.
    Var(VarId),
    /// The running closure of the enclosing function at this position in the resolver's functions.
    Running(usize),
}

/// What the resolver keeps for each function.
#[derive(Debug)]
struct FunctionData {
    /// The function body, or `None` for the chunk.
    id: Option<FunctionId>,
    /// The function that encloses it, by its position in the resolver's functions, or `None` for
    /// the chunk.
    parent: Option<usize>,
    /// The line PUC-Rio counts it from, which its limit errors name.
    line_defined: u32,
    /// What the resolution gives for it.
    scope: FunctionScope,
    /// The index of each of its upvalues, by what the upvalue holds.
    keys: HashMap<UpKey, u8>,
}

/// What the resolver keeps for each variable, by its id, besides the [`Variable`] itself.
#[derive(Clone, Copy, Debug)]
struct VarData {
    /// The function whose frame holds it, by its position in the resolver's functions, or `None`
    /// for `_ENV`.
    owner: Option<usize>,
    /// The number of assignments to it.
    writes: u32,
}

/// The walk's state in one function: its locals in scope, its blocks, and what its scan found.
#[derive(Debug, Default)]
struct Frame<'t> {
    /// The function, by its position in the resolver's functions.
    function: usize,
    /// The locals in scope of each name, innermost last.
    visible: HashMap<&'t [u8], Vec<VarId>>,
    /// The names of the locals in scope, in the order they were declared.
    declared: Vec<&'t [u8]>,
    /// The blocks open, innermost last.
    blocks: Vec<Block>,
    /// The function's `global` and `nonlocal` declarations, from its scan.
    declarations: HashMap<&'t [u8], Decl>,
    /// Whether the function holds `global *`, and whether it is read-only, from its scan.
    collective: Option<bool>,
    /// The function's function-wide locals.
    wide: HashMap<&'t [u8], VarId>,
    /// The offset of the function's first use of each name in its own body, which a later
    /// declaration of the name is an error after.
    first_use: HashMap<&'t [u8], u32>,
    /// What each name the function has looked up refers to in the functions that enclose it.
    outward: HashMap<&'t [u8], Outward>,
    /// How many open blocks may run again in one call: loop bodies, and blocks that hold a label
    /// a `goto` can jump back to.
    repeats: usize,
}

/// An open block.
#[derive(Clone, Copy, Debug)]
struct Block {
    /// How many locals were in scope when it opened.
    declared: usize,
    /// The definite assignment at its start, which a label in it goes back to: any `goto` that
    /// reaches the label is in the block, after its start.
    entry: Checkpoint,
    /// Whether it counts in [`Frame::repeats`].
    repeats: bool,
}

/// An open loop.
#[derive(Clone, Copy, Debug)]
struct Loop {
    /// The definite assignment at its start.
    entry: Checkpoint,
    /// Whether a `break` leaves it.
    broke: bool,
}

/// An open `if` statement.
#[derive(Debug)]
struct If {
    /// The definite assignment at its start, which each path starts from.
    entry: Checkpoint,
    /// The variables that every path so far that reaches the end has assigned since `entry`, or
    /// `None` while no path does.
    common: Option<Vec<VarId>>,
}

/// A step of the walk, which [`Resolver::walk`] takes from its stack of tasks.
#[derive(Clone, Copy, Debug)]
enum Task<'t> {
    /// Walks a statement.
    Stat(StatId),
    /// Walks an expression.
    Expr(ExprId),
    /// Walks the fields of an f-string or of a field's format spec.
    Parts(List<FStringPart>),
    /// Opens a block, which may run again in one call if `repeats` says so.
    OpenBlock { repeats: bool },
    /// Closes the innermost block, whose locals go out of scope.
    CloseBlock,
    /// Declares a local in the innermost block.
    Declare(Name, VariableKind),
    /// Starts a loop, whose body follows.
    BeginLoop,
    /// Ends the innermost loop. A loop's body may run no times, so what it assigns isn't assigned
    /// after it, unless it is a `repeat` loop that no `break` may leave early.
    EndLoop { repeat: bool },
    /// Starts an `if` statement, whose paths follow.
    BeginIf,
    /// Ends one path of the innermost `if` statement.
    Merge,
    /// Ends the innermost `if` statement: what every path assigned is assigned after it.
    EndIf,
    /// Resolves the name an assignment assigns, with the value at its position, if there is one.
    Target {
        name: &'t [u8],
        span: Span,
        value: Option<ExprId>,
    },
    /// Ends an assignment, whose names, from `base` in the pending ones, are assigned once its
    /// values have been walked.
    FinishAssign { base: usize },
    /// Declares the names of a `local` declaration once its values have been walked.
    DeclareLocals {
        names: &'t [AttName],
        values: &'t [ExprId],
    },
    /// Walks a function body, which starts on `line` as PUC-Rio counts it, with a `self`
    /// parameter first if `method` says it is a method.
    Function {
        id: FunctionId,
        line: u32,
        method: bool,
    },
    /// Leaves the function body being walked, going back to the definite assignment where it was
    /// defined.
    LeaveFunction { checkpoint: Checkpoint },
    /// Records the definition of `var` by a function statement, after the function `id`.
    Defined { var: VarId, id: FunctionId },
    /// Records the definition of `var` by a `local function`, after the function `id`.
    LocalDefined { var: VarId, id: FunctionId },
    /// Marks the point after a `return` as one that no path reaches.
    Unreachable,
}

/// The resolver: the walk's state, and what it has found.
struct Resolver<'t> {
    source: &'t [u8],
    lexed: &'t Lexed,
    tree: &'t CompactTree,
    /// What the names that the main function assigns become.
    top_level: TopLevel,
    variables: Vec<Variable>,
    var_data: Vec<VarData>,
    /// Every function, the chunk first, in the order the walk enters them.
    functions: Vec<FunctionData>,
    /// The position of each function body in `functions`.
    function_index: HashMap<FunctionId, usize>,
    occurrences: Vec<Occurrence>,
    definitions: Vec<Definition>,
    /// The function the walk is in.
    frame: Frame<'t>,
    /// The functions that enclose it, outermost first.
    outer: Vec<Frame<'t>>,
    assigned: Assigned,
    /// The walk's stack of tasks.
    tasks: Vec<Task<'t>>,
    /// The loops open, innermost last.
    loops: Vec<Loop>,
    /// The `if` statements open, innermost last.
    ifs: Vec<If>,
    /// The variables that the assignments being walked assign, each with the function that the
    /// matching value defines, if it is one, until their values have been walked.
    pending: Vec<(VarId, Option<FunctionId>)>,
    /// The functions about to be walked that an assignment or a function statement assigns to a
    /// variable, each with that variable.
    defining: HashMap<FunctionId, VarId>,
    /// The value of each `<const>` local whose value is a constant.
    constants: HashMap<VarId, Constant>,
}

impl<'t> Resolver<'t> {
    fn new(source: &'t [u8], lexed: &'t Lexed, tree: &'t CompactTree, top_level: TopLevel) -> Self {
        let env = Variable {
            name: Box::from(&b"_ENV"[..]),
            kind: VariableKind::Environment,
            function: None,
            span: Span {
                source: tree.eof().source,
                start: 0,
                end: 0,
            },
            captured: false,
        };
        let chunk = FunctionData {
            id: None,
            parent: None,
            line_defined: 0,
            scope: FunctionScope {
                locals: Vec::new(),
                upvalues: vec![Upvalue {
                    var: VarId::ENV,
                    source: UpvalueSource::Host,
                }],
                ..FunctionScope::default()
            },
            keys: HashMap::from([(UpKey::Var(VarId::ENV), 0)]),
        };
        Self {
            source,
            lexed,
            tree,
            top_level,
            variables: vec![env],
            var_data: vec![VarData {
                owner: None,
                writes: 0,
            }],
            functions: vec![chunk],
            function_index: HashMap::new(),
            occurrences: Vec::new(),
            definitions: Vec::new(),
            frame: Frame::default(),
            outer: Vec::new(),
            assigned: Assigned::default(),
            tasks: Vec::new(),
            loops: Vec::new(),
            ifs: Vec::new(),
            pending: Vec::new(),
            defining: HashMap::new(),
            constants: HashMap::new(),
        }
    }

    // The walk.

    /// Walks the main chunk, a vararg function with no parameters, task by task.
    fn walk(&mut self) -> Result<(), Error> {
        self.begin_body(None, &[], Some(Vararg::Unnamed), self.tree.block());
        while let Some(task) = self.tasks.pop() {
            self.task(task)?;
        }
        Ok(())
    }

    fn task(&mut self, task: Task<'t>) -> Result<(), Error> {
        match task {
            Task::Stat(stat) => return self.statement(stat),
            Task::Expr(expr) => return self.expression(expr),
            Task::Parts(parts) => self.parts(parts),
            Task::OpenBlock { repeats } => self.open_block(repeats),
            Task::CloseBlock => self.close_block(),
            Task::Declare(name, kind) => {
                self.declare(name, kind);
            }
            Task::BeginLoop => self.loops.push(Loop {
                entry: self.assigned.checkpoint(),
                broke: false,
            }),
            Task::EndLoop { repeat } => {
                if let Some(ended) = self.loops.pop()
                    && (!repeat || ended.broke)
                {
                    self.assigned.restore(ended.entry);
                }
            }
            Task::BeginIf => self.ifs.push(If {
                entry: self.assigned.checkpoint(),
                common: None,
            }),
            Task::Merge => self.merge(),
            Task::EndIf => self.end_if(),
            Task::Target { name, span, value } => return self.target(name, span, value),
            Task::FinishAssign { base } => self.finish_assign(base),
            Task::DeclareLocals { names, values } => self.declare_locals(names, values),
            Task::Function { id, line, method } => self.enter_function(id, line, method),
            Task::LeaveFunction { checkpoint } => {
                self.assigned.restore(checkpoint);
                // The function entered pushed the frame of the one that encloses it.
                self.frame = self.outer.pop().unwrap_or_default();
            }
            // Each follows the task that entered the function `id`, which indexed it.
            Task::Defined { var, id } => {
                self.define(var, self.function_index[&id]);
                self.assigned.insert(var);
            }
            Task::LocalDefined { var, id } => self.definitions.push(Definition {
                var,
                function: self.function_index[&id],
                writes: 0,
            }),
            Task::Unreachable => self.assigned.set_unreachable(),
        }
        Ok(())
    }

    /// Pushes the tasks that walk `list`'s statements in order.
    fn push_statements(&mut self, list: List<StatId>) {
        let tree = self.tree;
        self.tasks
            .extend(tree[list].iter().rev().map(|&stat| Task::Stat(stat)));
    }

    /// Pushes the tasks that walk a block: opens it, walks its statements, and closes it.
    fn push_block(&mut self, list: List<StatId>, repeats: bool) {
        self.tasks.push(Task::CloseBlock);
        self.push_statements(list);
        self.tasks.push(Task::OpenBlock { repeats });
    }

    /// Pushes the tasks that walk `exprs` in order.
    fn push_exprs(&mut self, exprs: &[ExprId]) {
        self.tasks
            .extend(exprs.iter().rev().map(|&expr| Task::Expr(expr)));
    }

    /// Enters the function body `id`, which starts on `line_defined` as PUC-Rio counts it, and
    /// pushes the tasks that walk it and leave it. A method has a `self` parameter first.
    fn enter_function(&mut self, id: FunctionId, line_defined: u32, method: bool) {
        let tree = self.tree;
        let index = self.functions.len();
        self.functions.push(FunctionData {
            id: Some(id),
            parent: Some(self.frame.function),
            line_defined,
            scope: FunctionScope::default(),
            keys: HashMap::new(),
        });
        self.function_index.insert(id, index);
        let frame = Frame {
            function: index,
            ..Frame::default()
        };
        let enclosing = mem::replace(&mut self.frame, frame);
        self.outer.push(enclosing);
        // The body runs only once the closure is called, after this point, so what it assigns
        // tells nothing about the code after the function.
        self.tasks.push(Task::LeaveFunction {
            checkpoint: self.assigned.checkpoint(),
        });
        // Nothing can call a closure that is assigned to a variable before the assignment, which
        // the closure's value goes straight to, so its body sees the variable assigned.
        if let Some(var) = self.defining.remove(&id) {
            self.assigned.insert(var);
        }
        let function = tree[id];
        // PUC-Rio's `body` makes a method's `self` before the parameters, where the `(` is.
        let self_param = method.then_some(Span {
            end: function.span.start,
            ..function.span
        });
        self.begin_body(
            self_param,
            &tree[function.params],
            function.vararg,
            function.body,
        );
    }

    /// Begins a function's body in the frame set up for it: scans the body, makes the function's
    /// function-wide locals, which the main function has none of under [`TopLevel::Globals`],
    /// declares its parameters, with a method's `self` first, made at `self_param`, and pushes the
    /// tasks that walk its statements.
    fn begin_body(
        &mut self,
        self_param: Option<Span>,
        params: &'t [Name],
        vararg: Option<Vararg>,
        body: List<StatId>,
    ) {
        let scan = scan::scan(self.tree, self_param.is_some(), params, vararg, body);
        let function = self.frame.function;
        // Only the main function has no function around it.
        let globals = self.outer.is_empty() && self.top_level == TopLevel::Globals;
        for (name, span) in scan.assigned {
            let covered = globals
                || scan.declarations.contains_key(name)
                || scan.collective.is_some()
                || self.outer.iter().any(|frame| {
                    frame.declarations.contains_key(name) || frame.collective.is_some()
                });
            if !covered {
                let var = self.new_variable(name, VariableKind::FunctionWide, span);
                self.frame.wide.insert(name, var);
                self.functions[function].scope.locals.push(var);
            }
        }
        self.frame.declarations = scan.declarations;
        self.frame.collective = scan.collective;
        self.open_block(false);
        let mut declared = Vec::with_capacity(params.len().saturating_add(1));
        if let Some(at) = self_param {
            declared.push(self.declare_text(b"self", at, VariableKind::Parameter));
        }
        for &param in params {
            declared.push(self.declare(param, VariableKind::Parameter));
        }
        self.functions[function].scope.params = declared;
        if let Some(Vararg::Named(name)) = vararg {
            self.declare(name, VariableKind::VarargTable);
        }
        self.tasks.push(Task::CloseBlock);
        self.push_statements(body);
    }

    fn open_block(&mut self, repeats: bool) {
        let entry = self.assigned.checkpoint();
        let frame = &mut self.frame;
        frame.blocks.push(Block {
            declared: frame.declared.len(),
            entry,
            repeats,
        });
        frame.repeats += usize::from(repeats);
    }

    fn close_block(&mut self) {
        let frame = &mut self.frame;
        let block = frame
            .blocks
            .pop()
            .expect("each task that closes a block follows the one that opened it");
        for name in frame.declared.drain(block.declared..) {
            frame.visible.entry(name).and_modify(|vars| {
                vars.pop();
            });
        }
        frame.repeats -= usize::from(block.repeats);
    }

    /// Walks one statement: does what it can now, and pushes the tasks that walk its parts.
    fn statement(&mut self, stat: StatId) -> Result<(), Error> {
        let tree = self.tree;
        match tree[stat].kind {
            StatKind::Assign { targets, values } => {
                let values = &tree[values];
                self.tasks.push(Task::FinishAssign {
                    base: self.pending.len(),
                });
                self.push_exprs(values);
                for (at, target) in tree[targets].iter().enumerate().rev() {
                    match target.kind {
                        TargetKind::Name(name) => self.tasks.push(Task::Target {
                            name: &tree[name],
                            span: target.span,
                            value: values.get(at).copied(),
                        }),
                        TargetKind::Field { object, .. } => self.tasks.push(Task::Expr(object)),
                        TargetKind::Index { object, index } => self.push_exprs(&[object, index]),
                    }
                }
            }
            StatKind::Call(call) => self.push_call(call),
            StatKind::Label(_) => self.label(),
            StatKind::Break => {
                // The parser reports a `break` outside a loop, but a tree built from events
                // without that error can hold one, which leaves no loop.
                if let Some(innermost) = self.loops.last_mut() {
                    innermost.broke = true;
                }
                self.assigned.set_unreachable();
            }
            StatKind::Goto(_) => self.assigned.set_unreachable(),
            StatKind::Do(body) => self.push_block(body, false),
            StatKind::While { condition, body } => {
                self.push_loop(body, &[], false);
                self.tasks.push(Task::Expr(condition));
            }
            StatKind::Repeat { body, condition } => {
                self.tasks.push(Task::EndLoop { repeat: true });
                self.tasks.push(Task::CloseBlock);
                // The condition sees the body's locals.
                self.tasks.push(Task::Expr(condition));
                self.push_statements(body);
                self.tasks.push(Task::OpenBlock { repeats: true });
                self.tasks.push(Task::BeginLoop);
            }
            StatKind::If {
                branches,
                else_body,
            } => {
                self.tasks.push(Task::EndIf);
                // The `else` block, or the path that takes no branch.
                self.tasks.push(Task::Merge);
                if let Some(body) = else_body {
                    self.push_block(body, false);
                }
                for branch in tree[branches].iter().rev() {
                    self.tasks.push(Task::Merge);
                    self.push_block(branch.body, false);
                    self.tasks.push(Task::Expr(branch.condition));
                }
                self.tasks.push(Task::BeginIf);
            }
            StatKind::NumericFor {
                name,
                start,
                stop,
                step,
                body,
            } => {
                self.push_loop(body, &[name], false);
                match step {
                    Some(step) => self.push_exprs(&[start, stop, step]),
                    None => self.push_exprs(&[start, stop]),
                }
            }
            StatKind::GenericFor {
                names,
                values,
                body,
            } => {
                self.push_loop(body, &tree[names], false);
                self.push_exprs(&tree[values]);
            }
            StatKind::Function {
                path,
                method,
                function,
            } => return self.function_statement(stat, &tree[path], method.is_some(), function),
            StatKind::LocalFunction { name, function } => {
                let var = self.declare(name, VariableKind::LocalFunction);
                self.tasks.push(Task::LocalDefined { var, id: function });
                // PUC-Rio counts a local or global function from its `(`.
                self.push_function(function, tree[function].span.start, false);
            }
            StatKind::GlobalFunction { name, function } => {
                self.declaration(name, DeclKind::global(None))?;
                self.global(&tree[name.text], name.span, name.span.end)?;
                self.push_function(function, tree[function].span.start, false);
            }
            StatKind::Local { names, values } => {
                let values = &tree[values];
                self.tasks.push(Task::DeclareLocals {
                    names: &tree[names],
                    values,
                });
                self.push_exprs(values);
            }
            StatKind::Global { names, values } => {
                return self.global_declaration(&tree[names], &tree[values]);
            }
            StatKind::GlobalAll { .. } => {}
            StatKind::Nonlocal(names) => return self.nonlocal(&tree[names]),
            StatKind::Return(values) => {
                self.tasks.push(Task::Unreachable);
                self.push_exprs(&tree[values]);
            }
        }
        Ok(())
    }

    /// Pushes the tasks that walk a loop's body, in a block of its own that may run again, with
    /// `names` as its variables: the first is the read-only control variable, as in PUC-Rio's
    /// `fornum` and `forlist`. The caller pushes what comes before the loop after this.
    fn push_loop(&mut self, body: List<StatId>, names: &[Name], repeat: bool) {
        self.tasks.push(Task::EndLoop { repeat });
        self.tasks.push(Task::CloseBlock);
        self.push_statements(body);
        if let Some((&first, rest)) = names.split_first() {
            let rest = rest.iter().rev();
            self.tasks
                .extend(rest.map(|&name| Task::Declare(name, VariableKind::ForVariable)));
            self.tasks
                .push(Task::Declare(first, VariableKind::ForControl));
        }
        self.tasks.push(Task::OpenBlock { repeats: true });
        self.tasks.push(Task::BeginLoop);
    }

    /// Pushes the task that walks the function `id`, whose line PUC-Rio counts from `offset`, and
    /// which is a method if `method` says so.
    fn push_function(&mut self, id: FunctionId, offset: u32, method: bool) {
        let line = self.line(offset);
        self.tasks.push(Task::Function { id, line, method });
    }

    /// Walks a function statement, `stat`, whose name is `path`, with a method's name after it if
    /// `method` says so. `function f()` assigns `f`, and `function a.b()` and `function a:m()`
    /// read `a`.
    fn function_statement(
        &mut self,
        stat: StatId,
        path: &'t [Name],
        method: bool,
        function: FunctionId,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let (first, rest) = path
            .split_first()
            .expect("a function statement's name has a part, which the compact tree checks");
        let access = if rest.is_empty() && !method {
            Access::Write
        } else {
            Access::Read
        };
        let var = self.name(&tree[first.text], first.span, access)?;
        if let Some(var) = var.filter(|_| access == Access::Write) {
            self.defining.insert(function, var);
            self.tasks.push(Task::Defined { var, id: function });
        }
        // PUC-Rio counts a function statement from its `function` keyword.
        self.push_function(function, tree[stat].span.start, method);
        Ok(())
    }

    /// Resolves an assignment's target, `name`, whose span is `span`, with `value`, the value at
    /// its position, if there is one.
    fn target(&mut self, name: &'t [u8], span: Span, value: Option<ExprId>) -> Result<(), Error> {
        let tree = self.tree;
        if let Some(var) = self.name(name, span, Access::Write)? {
            let function = value.and_then(|value| {
                if let ExprKind::Function(function) = tree[value].kind {
                    Some(function)
                } else {
                    None
                }
            });
            if let Some(function) = function {
                self.defining.insert(function, var);
            }
            self.pending.push((var, function));
        }
        Ok(())
    }

    /// Ends an assignment whose values have been walked: its names, from `base` in the pending
    /// ones, are assigned now, as PUC-Rio evaluates every value before it assigns any.
    fn finish_assign(&mut self, base: usize) {
        for at in base..self.pending.len() {
            let (var, function) = self.pending[at];
            if let Some(&index) = function.and_then(|function| self.function_index.get(&function)) {
                self.define(var, index);
            }
            self.assigned.insert(var);
        }
        self.pending.truncate(base);
    }

    /// Declares the names of a `local` declaration, whose values have been walked. They come into
    /// scope after it.
    fn declare_locals(&mut self, names: &[AttName], values: &[ExprId]) {
        let (last, rest) = names
            .split_last()
            .expect("a `local` declaration has a name, which the compact tree checks");
        for &AttName { name, attrib, .. } in rest {
            self.declare(name, VariableKind::Local(attrib));
        }
        // As in PUC-Rio's `localstat`, only the last name can be a constant, when each name has a
        // value and the last is `<const>` with a constant value.
        let constant = match values.last() {
            Some(&value)
                if rest.len() + 1 == values.len() && last.attrib == Some(Attrib::Const) =>
            {
                self.constant(value).map(|constant| (value, constant))
            }
            _ => None,
        };
        match constant {
            Some((value, constant)) => {
                let var = self.declare(last.name, VariableKind::Constant(value));
                self.constants.insert(var, constant);
            }
            None => {
                self.declare(last.name, VariableKind::Local(last.attrib));
            }
        }
    }

    /// Walks a `global` declaration of names, which assigns them if it has values.
    fn global_declaration(&mut self, names: &[AttName], values: &[ExprId]) -> Result<(), Error> {
        let tree = self.tree;
        for name in names {
            self.declaration(name.name, DeclKind::global(name.attrib))?;
        }
        // PUC-Rio finds `_ENV` for each name once it has read the `=`, at the first value's first
        // token.
        if let Some(first) = values.first() {
            let after = tree[*first].span.start;
            for name in names {
                self.global(&tree[name.name.text], name.name.span, after)?;
            }
            self.push_exprs(values);
        }
        Ok(())
    }

    /// Walks a `nonlocal` declaration, each of whose names must be a variable of an enclosing
    /// function.
    fn nonlocal(&mut self, names: &[Name]) -> Result<(), Error> {
        let tree = self.tree;
        for &name in names {
            self.declaration(name, DeclKind::Nonlocal)?;
            if let Found::Global { .. } = self.lookup(&tree[name.text], false) {
                return Err(Error {
                    kind: ErrorKind::NoEnclosingVariable {
                        name: tree[name.text].to_vec(),
                    },
                    span: name.span,
                    line: self.line(name.span.start),
                    near: None,
                });
            }
        }
        Ok(())
    }

    /// Ends one path of the innermost `if` statement: narrows the variables every path so far
    /// that reaches the end has assigned to those this path has assigned too, and goes back to the
    /// start of the statement for the next path. A path that no one leaves, such as one that ends
    /// with `return`, narrows nothing.
    fn merge(&mut self) {
        let open = self
            .ifs
            .last_mut()
            .expect("each task that ends a path of an `if` follows the one that began it");
        if !self.assigned.is_unreachable() {
            match &mut open.common {
                None => open.common = Some(self.assigned.added_since(open.entry).to_vec()),
                Some(vars) => vars.retain(|&var| self.assigned.is_set(var)),
            }
        }
        self.assigned.restore(open.entry);
    }

    /// Ends the innermost `if` statement: what every path that leaves it assigned is assigned
    /// after it, and if no path leaves it, no path reaches the code after it.
    fn end_if(&mut self) {
        match self.ifs.pop().and_then(|ended| ended.common) {
            Some(vars) => {
                for var in vars {
                    self.assigned.insert(var);
                }
            }
            None => self.assigned.set_unreachable(),
        }
    }

    /// Walks a label. A `goto` may reach it from anywhere in its block, so what is assigned there
    /// is what was assigned when the block began, and the rest of the block may run again.
    fn label(&mut self) {
        let frame = &mut self.frame;
        let block = frame
            .blocks
            .last_mut()
            .expect("every statement is in a block, which its function's body opens");
        self.assigned.restore(block.entry);
        if !block.repeats {
            block.repeats = true;
            frame.repeats += 1;
        }
    }

    /// Records the definition of `var`, if it is a function-wide local of the function being
    /// walked, as one that may make `function`, the function assigned to it, self-recursive. A
    /// definition that may run more than once in a call, in a loop or after a label, assigns the
    /// local again, so it can't.
    fn define(&mut self, var: VarId, function: usize) {
        let wide = self.variables[var.index()].kind == VariableKind::FunctionWide
            && self.var_data[var.index()].owner == Some(self.frame.function)
            && self.frame.repeats == 0;
        if wide {
            self.definitions.push(Definition {
                var,
                function,
                writes: 1,
            });
        }
    }

    // Expressions.

    /// Pushes a call's parts, so that they are walked in the order of the source.
    fn push_call(&mut self, call: Call) {
        let tree = self.tree;
        let (first, args) = match call {
            Call::Function { callee, args } => (callee, args),
            Call::Method { object, args, .. } => (object, args),
        };
        self.push_exprs(&tree[args.values]);
        self.tasks.push(Task::Expr(first));
    }

    /// Walks the fields of an f-string or of a field's format spec: each field's expression, then
    /// its spec.
    fn parts(&mut self, parts: List<FStringPart>) {
        let tree = self.tree;
        for part in tree[parts].iter().rev() {
            if let FStringPart::Field(field) = part {
                self.tasks.extend(field.spec.map(Task::Parts));
                self.tasks.push(Task::Expr(field.expr));
            }
        }
    }

    /// Walks one expression: resolves it if it is a name, and pushes its parts otherwise.
    fn expression(&mut self, expr: ExprId) -> Result<(), Error> {
        let tree = self.tree;
        let span = tree[expr].span;
        match tree[expr].kind {
            ExprKind::Nil
            | ExprKind::True
            | ExprKind::False
            | ExprKind::Number(_)
            | ExprKind::String(_)
            | ExprKind::Vararg => {}
            ExprKind::Name(name) => {
                self.name(&tree[name], span, Access::Read)?;
            }
            ExprKind::Paren(inner)
            | ExprKind::Field { object: inner, .. }
            | ExprKind::Unary { operand: inner, .. } => self.tasks.push(Task::Expr(inner)),
            ExprKind::Index { object, index } => self.push_exprs(&[object, index]),
            ExprKind::Call(call) => self.push_call(call),
            ExprKind::Binary { left, right, .. } => self.push_exprs(&[left, right]),
            ExprKind::Compare { first, rest } => {
                let rest = tree[rest].iter().rev();
                self.tasks
                    .extend(rest.map(|comparison| Task::Expr(comparison.operand)));
                self.tasks.push(Task::Expr(first));
            }
            ExprKind::Conditional {
                then_value,
                condition,
                else_value,
            } => self.push_exprs(&[then_value, condition, else_value]),
            // PUC-Rio counts a function expression from its `(`.
            ExprKind::Function(function) => {
                self.push_function(function, tree[function].span.start, false);
            }
            ExprKind::Table(fields) => {
                for field in tree[fields].iter().rev() {
                    match *field {
                        TableField::Index { key, value } => self.push_exprs(&[key, value]),
                        TableField::Named { value, .. } | TableField::Positional(value) => {
                            self.tasks.push(Task::Expr(value));
                        }
                    }
                }
            }
            ExprKind::List(items) | ExprKind::Tuple(items) => self.push_exprs(&tree[items]),
            ExprKind::FString(parts) => self.tasks.push(Task::Parts(parts)),
        }
        Ok(())
    }

    /// Returns the constant that `expr` folds to, as PUC-Rio's `luaK_exp2const` accepts one once
    /// its parser has folded the expression, or `None` if it isn't one. A name in it is a
    /// constant when it names a `<const>` local whose value is one.
    fn constant(&mut self, expr: ExprId) -> Option<Constant> {
        let tree = self.tree;
        fold::evaluate(tree, expr, |name| match self.lookup(name, true) {
            Found::Var(var) => self.constants.get(&var).cloned(),
            Found::Global { .. } => None,
        })
    }

    // Names.

    /// Resolves `name`, whose span is `span`, where the walk is, and records what it refers to. An
    /// assignment to a read-only variable or global is an error. Returns the variable, if it is
    /// one.
    fn name(&mut self, name: &'t [u8], span: Span, access: Access) -> Result<Option<VarId>, Error> {
        self.note_use(name, span.start);
        match self.lookup(name, true) {
            Found::Var(var) => {
                let check = access == Access::Read && self.needs_check(var);
                self.occur(span, span.end, Use::Var { var, check });
                if access == Access::Write {
                    let data = &mut self.var_data[var.index()];
                    data.writes = data.writes.saturating_add(1);
                    if self.variables[var.index()].kind.is_read_only() {
                        return Err(self.assign_to_const(name, span));
                    }
                }
                Ok(Some(var))
            }
            Found::Global { read_only } => {
                self.global(name, span, span.end)?;
                if access == Access::Write && read_only {
                    return Err(self.assign_to_const(name, span));
                }
                Ok(None)
            }
        }
    }

    /// Records `name`, whose span is `span`, as a global, a field of `_ENV`. PUC-Rio finds
    /// `_ENV` with its next token read from `after`. Where `_ENV` itself names a global, that is an
    /// error.
    fn global(&mut self, name: &[u8], span: Span, after: u32) -> Result<(), Error> {
        match self.lookup(b"_ENV", true) {
            Found::Var(env) => {
                let check = self.needs_check(env);
                self.occur(span, after, Use::Global { env, check });
                Ok(())
            }
            Found::Global { .. } => Err(Error {
                kind: ErrorKind::EnvIsGlobal {
                    name: name.to_vec(),
                },
                span,
                line: self.last_line(after),
                near: None,
            }),
        }
    }

    /// Finds what `name` refers to where the walk is, from the innermost scope out, by the rules
    /// of the language spec: a local in scope, then the function's declarations, then its
    /// function-wide locals, in the function being walked, if `here` says to look there, and
    /// then in each enclosing function in turn, as it was where the function nested in it
    /// starts. A `nonlocal` declaration sends the name on to the next function out. A name that
    /// none of them binds is a global, read-only under the innermost `global <const> *`, or the
    /// chunk's `_ENV`.
    fn lookup(&mut self, name: &'t [u8], here: bool) -> Found {
        let mut collective = None;
        if here {
            let frame = &self.frame;
            if let Some(&var) = frame.visible.get(name).and_then(|vars| vars.last()) {
                return Found::Var(var);
            }
            match frame.declarations.get(name).map(|decl| decl.kind) {
                Some(DeclKind::Global { read_only }) => return Found::Global { read_only },
                Some(DeclKind::Nonlocal) => {}
                None => {
                    if let Some(&var) = frame.wide.get(name) {
                        return Found::Var(var);
                    }
                    collective = frame.collective;
                }
            }
        }
        match self.outward(name) {
            Outward::Var(var) => Found::Var(var),
            Outward::Declared { read_only } => Found::Global { read_only },
            Outward::Undeclared { collective: outer } => Found::Global {
                read_only: collective.or(outer).unwrap_or(false),
            },
        }
    }

    /// Returns what `name` refers to in the functions that enclose the one being walked, by the
    /// rules [`Resolver::lookup`] follows. That can't change while the walk is in this function,
    /// whose frame keeps it, so a function that names a variable many functions out finds it once,
    /// as PUC-Rio's parser finds it in the function's upvalues after the first time.
    fn outward(&mut self, name: &'t [u8]) -> Outward {
        if let Some(&known) = self.frame.outward.get(name) {
            return known;
        }
        let mut collective = None;
        let mut known = None;
        for frame in self.outer.iter().rev() {
            if let Some(&var) = frame.visible.get(name).and_then(|vars| vars.last()) {
                known = Some(Outward::Var(var));
                break;
            }
            match frame.declarations.get(name).map(|decl| decl.kind) {
                Some(DeclKind::Global { read_only }) => {
                    known = Some(Outward::Declared { read_only });
                    break;
                }
                Some(DeclKind::Nonlocal) => continue,
                None => {}
            }
            if let Some(&var) = frame.wide.get(name) {
                known = Some(Outward::Var(var));
                break;
            }
            collective = collective.or(frame.collective);
        }
        let known = known.unwrap_or(if name == b"_ENV" {
            Outward::Var(VarId::ENV)
        } else {
            Outward::Undeclared { collective }
        });
        self.frame.outward.insert(name, known);
        known
    }

    /// Checks a `global` or `nonlocal` declaration of `name`, whose kind is `kind`: it must come
    /// before the function's first use of the name in its own body, and agree with the function's
    /// first declaration of the name.
    fn declaration(&self, name: Name, kind: DeclKind) -> Result<(), Error> {
        let text = &self.tree[name.text];
        let earlier = self.frame.first_use.get(text).copied().or_else(|| {
            self.frame
                .declarations
                .get(text)
                .filter(|decl| decl.kind != kind)
                .map(|decl| decl.span.start)
        });
        match earlier {
            Some(offset) => Err(Error {
                kind: ErrorKind::DeclaredAfterUse {
                    declaration: kind.declaration(),
                    name: text.to_vec(),
                    line: self.line(offset),
                },
                span: name.span,
                line: self.line(name.span.start),
                near: None,
            }),
            None => Ok(()),
        }
    }

    /// Declares a local named `name`, of `kind`, in the innermost block, and returns it.
    fn declare(&mut self, name: Name, kind: VariableKind) -> VarId {
        let var = self.declare_text(&self.tree[name.text], name.span, kind);
        self.occur(name.span, name.span.end, Use::Var { var, check: false });
        var
    }

    /// Declares a local named `text`, of `kind`, in the innermost block, and returns it, with no
    /// meaning at its span: a method's `self`, which has no token, takes no meaning, and
    /// [`Resolver::declare`] gives a named local its own.
    fn declare_text(&mut self, text: &'t [u8], span: Span, kind: VariableKind) -> VarId {
        let var = self.new_variable(text, kind, span);
        self.frame.visible.entry(text).or_default().push(var);
        self.frame.declared.push(text);
        self.note_use(text, span.start);
        var
    }

    /// Makes a variable of the function being walked.
    fn new_variable(&mut self, name: &[u8], kind: VariableKind, span: Span) -> VarId {
        let function = self.frame.function;
        let var = VarId(u32::try_from(self.variables.len()).unwrap_or(u32::MAX));
        self.variables.push(Variable {
            name: Box::from(name),
            kind,
            function: Some(
                self.functions[function]
                    .id
                    .map_or(FunctionRef::Chunk, FunctionRef::Body),
            ),
            span,
            captured: false,
        });
        self.var_data.push(VarData {
            owner: Some(function),
            writes: 0,
        });
        var
    }

    /// Records the function's use of `name` at `offset` in its own body.
    fn note_use(&mut self, name: &'t [u8], offset: u32) {
        let first = self.frame.first_use.entry(name).or_insert(offset);
        *first = (*first).min(offset);
    }

    /// Returns whether a read of `var` where the walk is must check that it is assigned: whether
    /// it is a function-wide local that some path to here doesn't assign.
    fn needs_check(&self, var: VarId) -> bool {
        self.variables[var.index()].kind == VariableKind::FunctionWide
            && !self.assigned.contains(var)
    }

    fn occur(&mut self, span: Span, after: u32, kind: Use) {
        self.occurrences.push(Occurrence {
            span,
            function: self.frame.function,
            after,
            kind,
        });
    }

    fn assign_to_const(&self, name: &[u8], span: Span) -> Error {
        Error {
            kind: ErrorKind::AssignToConst {
                name: name.to_vec(),
            },
            span,
            line: self.last_line(span.end),
            near: None,
        }
    }

    /// Returns the line of `offset`.
    fn line(&self, offset: u32) -> u32 {
        self.tree.lines().line_col(offset).0
    }

    /// Returns the position in the tokens of the first token that starts at `offset` or after it.
    fn token_at(&self, offset: u32) -> usize {
        self.lexed
            .tokens()
            .partition_point(|token| token.span.start < offset)
    }

    /// Returns the line where the last token before `offset` ends: the line that PUC-Rio's
    /// `luaK_semerror` names, the line of the last token its parser used, for an error it finds
    /// once it has read the token from `offset`.
    fn last_line(&self, offset: u32) -> u32 {
        let last = self.token_at(offset).checked_sub(1);
        let token = last.and_then(|at| self.lexed.tokens().get(at));
        token.map_or(0, |token| self.line(token.span.end))
    }

    /// Returns the line where the first token from `offset` ends, and what a message says an
    /// error is near there: the token at which PUC-Rio's parser reports a limit, once it has read
    /// past the name that ends at `offset`.
    fn next_token(&self, offset: u32) -> (u32, Option<Near>) {
        let token: Option<&Token> = self.lexed.tokens().get(self.token_at(offset));
        token.map_or((0, None), |token| {
            (self.line(token.span.end), Near::of(token, self.source))
        })
    }

    // The pass after the walk.

    /// Settles which functions are self-recursive, numbers the upvalues, and builds the
    /// resolution, or returns the first error in the source: `walked`'s, unless an upvalue past
    /// the limit comes before it.
    fn finish(mut self, walked: Result<(), Error>) -> Result<Resolution, Error> {
        // A walk that stopped early hasn't counted every assignment, so no function is taken as
        // self-recursive, as PUC-Rio takes none.
        let complete = walked.is_ok();
        let running: HashMap<VarId, usize> = self
            .definitions
            .iter()
            .filter(|definition| {
                complete && self.var_data[definition.var.index()].writes == definition.writes
            })
            .map(|definition| (definition.var, definition.function))
            .collect();
        let mut occurrences = mem::take(&mut self.occurrences);
        occurrences.sort_by_key(|occurrence| occurrence.span.start);
        let mut names = Vec::with_capacity(occurrences.len());
        for occurrence in &occurrences {
            let meaning = match occurrence.kind {
                Use::Var { var, check } => {
                    Meaning::Bound(self.bind(&running, occurrence, var, check)?)
                }
                Use::Global { env, check } => Meaning::Global {
                    env: self.bind(&running, occurrence, env, check)?,
                },
            };
            names.push((occurrence.span.start, meaning));
        }
        walked?;
        // Each function is defined once, so at most one variable names its running closure, and
        // each definition names a function of this resolution.
        for (&var, &function) in &running {
            self.functions[function].scope.running = Some(var);
        }
        // A closure that takes its enclosing function's running closure as an upvalue captures it
        // from a register, which that function keeps for the whole call.
        for at in 0..self.functions.len() {
            let function = &self.functions[at];
            let takes_running = function
                .scope
                .upvalues
                .iter()
                .any(|upvalue| upvalue.source == UpvalueSource::Running);
            if let Some(parent) = function.parent.filter(|_| takes_running) {
                self.functions[parent].scope.keeps_running = true;
            }
        }
        let mut functions = self.functions.into_iter();
        let chunk = functions
            .next()
            .map(|function| function.scope)
            .unwrap_or_default();
        let functions = functions
            .filter_map(|function| function.id.map(|id| (id, function.scope)))
            .collect();
        // The resolution leaves the chunk out of its list of function bodies.
        let function_index = self
            .function_index
            .into_iter()
            .map(|(id, index)| (id, index.saturating_sub(1)))
            .collect();
        Ok(Resolution {
            variables: self.variables,
            chunk,
            functions,
            function_index,
            names,
            constants: self.constants,
        })
    }

    /// Returns what `var` is where `at` names it, given the self-recursive functions in
    /// `running`, each by the variable its name is: a register, the running closure, or an
    /// upvalue, which this adds to each function between the variable's and `at`'s.
    fn bind(
        &mut self,
        running: &HashMap<VarId, usize>,
        at: &Occurrence,
        var: VarId,
        check: bool,
    ) -> Result<Binding, Error> {
        if let VariableKind::Constant(_) = self.variables[var.index()].kind {
            return Ok(Binding::Constant(var));
        }
        let owner = self.var_data[var.index()].owner;
        let place = |slot, check| Binding::Variable(Place { var, slot, check });
        if owner == Some(at.function) {
            return Ok(place(Slot::Register, check));
        }
        if let Some(&function) = running.get(&var) {
            if function == at.function {
                return Ok(Binding::Running);
            }
            let key = UpKey::Running(function);
            if let Some(index) =
                self.upvalue(at, Some(function), key, UpvalueSource::Running, var)?
            {
                // The running closure is always assigned.
                return Ok(place(Slot::Upvalue(index), false));
            }
        }
        let index = self.upvalue(at, owner, UpKey::Var(var), UpvalueSource::Local, var)?;
        Ok(place(Slot::Upvalue(index.unwrap_or(0)), check))
    }

    /// Returns the index of the upvalue of `at`'s function that holds `key`, adding it, and the
    /// upvalue it comes from in each function between, if it is new. `stop` is the function that
    /// holds what `key` names, which gives the first of them `source`; `None` stops at the chunk,
    /// which has `_ENV`. Returns `None` if `stop` doesn't enclose `at`'s function.
    fn upvalue(
        &mut self,
        at: &Occurrence,
        stop: Option<usize>,
        key: UpKey,
        source: UpvalueSource,
        var: VarId,
    ) -> Result<Option<u8>, Error> {
        if let Some(&index) = self.functions[at.function].keys.get(&key) {
            return Ok(Some(index));
        }
        let mut path = vec![at.function];
        let mut current = at.function;
        loop {
            let parent = self.functions[current].parent;
            if parent == stop {
                break;
            }
            match parent {
                Some(parent) => {
                    path.push(parent);
                    current = parent;
                }
                None => return Ok(None),
            }
        }
        // Outermost first, as PUC-Rio's `singlevaraux` adds them.
        let mut source = source;
        let mut index = 0;
        for &function in path.iter().rev() {
            let data = &mut self.functions[function];
            index = match data.keys.get(&key) {
                Some(&index) => index,
                None => {
                    let count = data.scope.upvalues.len();
                    let Some(next) = u8::try_from(count).ok().filter(|_| count < MAX_UPVALUES)
                    else {
                        return Err(self.too_many_upvalues(function, at));
                    };
                    data.scope.upvalues.push(Upvalue { var, source });
                    data.keys.insert(key, next);
                    self.variables[var.index()].captured |= source == UpvalueSource::Local;
                    next
                }
            };
            source = UpvalueSource::Upvalue(index);
        }
        Ok(Some(index))
    }

    fn too_many_upvalues(&self, function: usize, at: &Occurrence) -> Error {
        let (line, near) = self.next_token(at.after);
        Error {
            kind: ErrorKind::TooManyUpvalues {
                line_defined: self.functions[function].line_defined,
            },
            span: at.span,
            line,
            near,
        }
    }
}
