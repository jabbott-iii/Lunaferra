//! The code generator: turns a chunk's compact tree and its [`Resolution`] into prototypes, as
//! PUC-Rio Lua 5.5.1's parser and `lcode.c` do while they read the source.
//!
//! PUC-Rio's parser emits code as it descends the grammar, and leaves each expression's value in a
//! descriptor until it knows where the value must go. The generator does the same with the tree,
//! with the descriptors of [`expression`], so it emits the same instructions as PUC-Rio for most
//! of the code Lunaferra shares with Lua 5.5, in the same registers. It doesn't recurse: it keeps
//! a stack of tasks, each a step of a statement or an expression, and a stack of the descriptors
//! the steps leave, so a chain of 100,000 additions, or a source nested to the parser's limit,
//! takes no more of the call stack than one statement does, as in the resolver.
//!
//! Statements that control flow open blocks in the builder of [`function`], which joins each
//! `goto` and `break` to its label when the label's block ends, as PUC-Rio's `leaveblock` does.
//!
//! Each instruction takes a span, the bytes of the source it comes from, as the compiler spec's
//! "Spans" lists them: an expression's code the expression's, and a statement's own code the part
//! of the statement it runs, such as an assignment's target or a loop's header. Tasks carry the
//! spans their code needs, since the descriptors and the places they leave are used later.

mod expression;
mod function;

use lunaferra_bytecode::{ByteRange, Constant, Instruction, Prototype, U24, UpvalueDesc};
use lunaferra_syntax::compact::{
    Args, AttName, Attrib, BinaryOp, Branch, Bytes, Call, Comparison, Conversion, ExprId, ExprKind,
    FStringField, FStringPart, FunctionId, List, Name, Stat, StatId, StatKind, TableField, Target,
    TargetKind, UnaryOp, Vararg,
};
use lunaferra_syntax::{CompactTree, Lexed, Near, Span, TokenKind};

use crate::error::{Error, ErrorKind, Limit};
use crate::fold;
use crate::resolution::{Binding, FunctionScope, Meaning, Resolution, Slot, UpvalueSource, VarId};
use expression::{Exp, Kind, Multiple, Place, Table};
use function::{BlockKind, Caps, Fail, Function, JumpError, Varargs};

/// Compiles the chunk whose source is `source`, whose tokens are `lexed`, whose compact tree is
/// `tree`, and whose names `resolution` resolved, and returns its main prototype.
pub(crate) fn generate(
    source: &[u8],
    lexed: &Lexed,
    tree: &CompactTree,
    resolution: &Resolution,
) -> Result<Prototype, Error> {
    generate_with(source, lexed, tree, resolution, Caps::DEFAULT)
}

/// Compiles a chunk as [`generate`] does, within the limits `caps`.
fn generate_with(
    source: &[u8],
    lexed: &Lexed,
    tree: &CompactTree,
    resolution: &Resolution,
    caps: Caps,
) -> Result<Prototype, Error> {
    let mut generator = Generator {
        source,
        lexed,
        tree,
        resolution,
        caps,
        functions: Vec::new(),
        tasks: Vec::new(),
        values: Vec::new(),
        places: Vec::new(),
        tables: Vec::new(),
        calls: Vec::new(),
        chains: Vec::new(),
        constructors: Vec::new(),
        fstrings: Vec::new(),
        ifs: Vec::new(),
        fors: Vec::new(),
        chunk: None,
        after: 0,
    };
    generator.run()
}

/// Why the generator stopped.
#[derive(Debug)]
enum Stop {
    /// A limit, which the generator reports near the token its position has reached.
    Fail(Fail),
    /// An error that says where it is.
    Error(Error),
}

impl From<Fail> for Stop {
    fn from(fail: Fail) -> Self {
        Self::Fail(fail)
    }
}

/// How a function takes extra arguments, as its source says.
#[derive(Clone, Copy, Debug)]
enum Extra {
    /// It takes none.
    None,
    /// The main chunk, which takes them with no register for them.
    Chunk,
    /// `...` alone.
    Unnamed,
    /// `...` and the name of the table that holds them.
    Named(Name),
}

/// A step of the generator, which [`Generator::run`] takes from its stack of tasks. A task that
/// compiles an expression leaves its descriptor on the stack of values.
#[derive(Clone, Copy, Debug)]
enum Task {
    // Statements.
    /// Compiles a statement.
    Stat(StatId),
    /// Frees the registers that a statement used, as PUC-Rio's `statement` does after each one.
    FreeRegisters,
    /// Closes a block once PUC-Rio's parser has read up to `at`, where the token that ends the
    /// block starts.
    CloseBlock { at: u32 },
    /// Puts the labels of the run of label statements `from` to `to` in `statements`, which is
    /// `last` in its block if nothing but `;` follows it.
    Labels {
        statements: List<StatId>,
        from: usize,
        to: usize,
        last: bool,
    },
    /// Tests the condition on top for the branch `at` of the innermost open `if` statement, and
    /// compiles the branch.
    IfTest { at: usize },
    /// Ends the branch `at` of the innermost open `if` statement, whose jumps when its condition
    /// is false are `exit`: jumps to the end of the statement past the rest, and goes on with the
    /// next branch.
    IfBranchEnd { at: usize, exit: Option<usize> },
    /// Ends the innermost open `if` statement: its jumps to its end land here.
    IfEnd,
    /// Tests the condition on top, `condition`, of a `while` loop that starts at `start` and ends
    /// at `end`, and compiles its `body`.
    WhileBody {
        condition: ExprId,
        body: List<StatId>,
        end: u32,
        start: usize,
    },
    /// Ends a `while` loop that ends at `end`, starts at `start`, and leaves by `exit`.
    WhileEnd {
        end: u32,
        start: usize,
        exit: Option<usize>,
    },
    /// Tests the condition on top, `condition`, of a `repeat` loop that starts at `start` and
    /// ends at `end`, and ends the loop.
    RepeatEnd {
        condition: ExprId,
        end: u32,
        start: usize,
    },
    /// Starts the body of the innermost open `for` loop, once its values are in the registers
    /// of its state.
    ForBody,
    /// Ends the innermost open `for` loop, whose `FORPREP` or `TFORPREP` is at `prep`, and which
    /// `header` describes.
    ForEnd { prep: usize, header: ForHeader },
    /// Brings the names of a `local` declaration at `span` into scope once its values, `values` of
    /// them, are adjusted to its names, as PUC-Rio's `localstat` does.
    Locals {
        names: List<AttName>,
        values: usize,
        after: u32,
        span: ByteRange,
    },
    /// Brings every name of a `local` declaration but its last into scope, the last being a
    /// constant that takes no register.
    ConstantLocal { names: List<AttName>, after: u32 },
    /// Resolves an assignment's target, after the targets from `base` in the places.
    Target { target: Target, base: usize },
    /// Compiles the values of an assignment at `span`, once its targets, from `base` in the places,
    /// are known.
    AssignValues {
        values: List<ExprId>,
        base: usize,
        span: ByteRange,
    },
    /// Stores the values, `values` of them, of an assignment at `span` into its targets from `base`
    /// in the places.
    Assign {
        base: usize,
        values: usize,
        span: ByteRange,
    },
    /// Stores a function into the variable its statement names, on `line`.
    StoreFunction { line: u32 },
    /// Ends a `local function`: the local's range starts after the closure.
    LocalFunctionDefined,
    /// Checks and stores a `global function` named `name`, on `line`.
    StoreGlobalFunction { name: Name, line: u32 },
    /// Checks and stores the values, `values` of them, of a `global` declaration at `span` into its
    /// names, on `line`.
    StoreGlobals {
        names: List<AttName>,
        values: usize,
        line: u32,
        span: ByteRange,
    },
    /// Returns the values, `values` of them, of the `return` at `span`, which start in the register
    /// `first`.
    Return {
        first: u8,
        values: usize,
        after: u32,
        span: ByteRange,
    },
    /// Throws away a call statement's results.
    CallStatement,
    // Expressions.
    /// Compiles an expression.
    Expr(ExprId),
    /// Puts the value on top in the next free register, as an expression list does with each
    /// value but its last, once PUC-Rio's parser has read up to `after`.
    Next { after: u32 },
    /// Leaves the descriptor of an empty list of expressions.
    Void,
    /// Settles the expression in parentheses on top into one value.
    Paren,
    /// Indexes the value on top with the name `field`, as an assignment's target if `target`
    /// says so, in the expression or the target at `span`.
    Field {
        field: Name,
        target: bool,
        span: ByteRange,
    },
    /// Prepares the value on top to be indexed by `index`, in the expression or the target at
    /// `span`.
    IndexKey {
        index: ExprId,
        target: bool,
        span: ByteRange,
    },
    /// Indexes the table prepared before with the key on top.
    Index { target: bool, span: ByteRange },
    /// Puts the function on top in the register its call, at `span`, starts from.
    CallBase { args: Args, span: ByteRange },
    /// Makes the object on top the method `method` and its first argument, in the call at `span`.
    Method {
        method: Name,
        args: Args,
        span: ByteRange,
    },
    /// Emits the call at `span`, with its last argument on top.
    CallEnd { args: Args, span: ByteRange },
    /// Prepares the left operand on top of a binary operator on `line`, in the operation at
    /// `span`.
    BinaryRight {
        operator: BinaryOp,
        line: u32,
        right: ExprId,
        span: ByteRange,
    },
    /// Applies a binary operator on `line` to the two operands on top, in the operation at `span`.
    Binary {
        operator: BinaryOp,
        line: u32,
        after: u32,
        span: ByteRange,
    },
    /// Applies a unary operator on `line` to the operand on top, in the operation at `span`.
    Unary {
        operator: UnaryOp,
        line: u32,
        span: ByteRange,
    },
    /// Prepares the left operand on top of the comparison `at` of the chain at `span`.
    CompareRight {
        rest: List<Comparison>,
        at: usize,
        span: ByteRange,
    },
    /// Emits the comparison `at` of the chain at `span` on the two operands on top.
    Compare {
        rest: List<Comparison>,
        at: usize,
        span: ByteRange,
    },
    /// Tests the condition on top of the conditional expression at `span`.
    ConditionTest {
        then_value: ExprId,
        else_value: ExprId,
        span: ByteRange,
    },
    /// Puts the first value of the conditional expression at `span` in its register.
    ConditionElse {
        else_value: ExprId,
        false_list: Option<usize>,
        span: ByteRange,
    },
    /// Puts the second value of the conditional expression at `span` in the first's register.
    ConditionEnd {
        register: u8,
        jump: usize,
        span: ByteRange,
    },
    /// Compiles a function body, which starts on `line_defined` as PUC-Rio counts it, and whose
    /// closure the expression or the statement at `span` makes.
    FunctionBody {
        id: FunctionId,
        line_defined: u32,
        span: ByteRange,
    },
    /// Ends a function body, and makes its closure in the function around it, at `span`.
    CloseFunction { id: FunctionId, span: ByteRange },
    /// Ends the main chunk.
    CloseChunk,
    // Constructors.
    /// Compiles the field `at` of a table constructor.
    TableField { fields: List<TableField>, at: usize },
    /// Compiles the element `at` of a list or a tuple.
    ListItem { items: List<ExprId>, at: usize },
    /// Keeps the positional value on top until the next field.
    Positional,
    /// Prepares the field at `span` of a table constructor, whose key is on top, then compiles
    /// `value`.
    TableKey {
        value: ExprId,
        saved: u8,
        span: ByteRange,
    },
    /// Stores the value on top into the field prepared before.
    TableStore { saved: u8 },
    /// Ends a constructor.
    ConstructorEnd,
    // f-strings.
    /// Compiles an f-string, or a field's format spec, from its parts, at `span`.
    FString {
        parts: List<FStringPart>,
        span: ByteRange,
    },
    /// Compiles the part `at` of an f-string.
    FStringPart { parts: List<FStringPart>, at: usize },
    /// Puts the value on top of an f-string's field in its register, and converts it, to text at
    /// once when another field follows it.
    FStringField { field: FStringField, followed: bool },
    /// Formats the value in `register`, of the field whose expression is at `span`, with the spec
    /// on top.
    FStringFormat { register: u8, span: ByteRange },
    /// Joins the parts of an f-string.
    FStringEnd,
}

/// What a constructor builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Building {
    Table,
    List,
    Tuple,
}

/// An open constructor: a table constructor, or a list or a tuple literal.
#[derive(Debug)]
struct Constructor {
    building: Building,
    /// The constructor's span, which its own instructions take.
    span: ByteRange,
    /// The position of its `NEWTABLE` or `NEWLIST`, whose sizes are known at its end.
    pc: usize,
    /// The register that holds the table or the list.
    register: u8,
    /// The positional values stored so far.
    stored: usize,
    /// The named fields.
    named: usize,
    /// The positional values in registers, waiting to be stored.
    pending: usize,
    /// The last positional value, not in a register yet.
    item: Option<Exp>,
    /// How many positional values wait in registers before they are stored.
    batch: usize,
}

/// An open f-string.
#[derive(Debug)]
struct FString {
    /// The f-string's span, which its `JOIN` instructions and its text take.
    span: ByteRange,
    /// The register of its first part.
    base: u8,
    /// The parts in registers from `base`.
    count: usize,
    /// How many parts may wait in registers before they are joined.
    batch: usize,
    /// The text read since the last part that went to a register.
    text: Vec<u8>,
}

/// An open `if` statement: its parts, and its jumps to its end so far.
#[derive(Clone, Copy, Debug)]
struct If {
    branches: List<Branch>,
    else_body: Option<List<StatId>>,
    /// Where the statement ends, past its `end`.
    end: u32,
    /// The jumps to the end of the statement from the branches before the last.
    escape: Option<usize>,
}

/// What kind of `for` loop a [`For`] is, with the parts its body needs.
#[derive(Clone, Copy, Debug)]
enum ForKind {
    /// A numeric loop, with its variable, its stop, and its step, if it has one.
    Numeric {
        name: Name,
        stop: ExprId,
        step: Option<ExprId>,
    },
    /// A generic loop, with its variables and its values.
    Generic {
        names: List<Name>,
        values: List<ExprId>,
    },
}

/// An open `for` loop: its parts, and the first register of its state.
#[derive(Clone, Copy, Debug)]
struct For {
    kind: ForKind,
    body: List<StatId>,
    span: Span,
    base: u8,
}

/// What a `for` loop's body needs from its header.
#[derive(Clone, Copy, Debug)]
struct ForHeader {
    /// The header's span, from the `for` to the end of its last value, which the loop's own
    /// instructions take.
    span: ByteRange,
    /// Where the `do` starts.
    at_do: u32,
    /// The line that the loop's instructions take: the line of the `for` of a numeric loop, and
    /// the line of the first value of a generic one, as PUC-Rio's `luaK_fixline` gives them.
    line: u32,
    /// The first register of the loop's state.
    base: u8,
    /// The number of a generic loop's variables, or `None` for a numeric loop.
    results: Option<u8>,
}

/// The code generator's state.
struct Generator<'a> {
    source: &'a [u8],
    lexed: &'a Lexed,
    tree: &'a CompactTree,
    resolution: &'a Resolution,
    caps: Caps,
    /// The functions being built, innermost last.
    functions: Vec<Function>,
    tasks: Vec<Task>,
    /// The descriptors of the expressions compiled and not used yet.
    values: Vec<Exp>,
    /// The variables that assignments, function statements, and table fields will store into,
    /// each with the span of its target, which the store takes.
    places: Vec<(Place, ByteRange)>,
    /// The tables being indexed, whose keys are being compiled.
    tables: Vec<Table>,
    /// The register each call being compiled starts from.
    calls: Vec<u8>,
    /// The jumps taken when a comparison of each chain being compiled is false.
    chains: Vec<Option<usize>>,
    constructors: Vec<Constructor>,
    fstrings: Vec<FString>,
    /// The `if` statements being compiled, the innermost last.
    ifs: Vec<If>,
    /// The `for` loops being compiled, the innermost last.
    fors: Vec<For>,
    /// The main chunk's prototype, once it is built.
    chunk: Option<Prototype>,
    /// The offset from which PUC-Rio's parser would have read its next token: the token a
    /// limit's error is near.
    after: u32,
}

/// Returns `span` as the range of bytes that an instruction's debug information holds.
const fn range(span: Span) -> ByteRange {
    ByteRange {
        start: span.start,
        end: span.end,
    }
}

/// Returns the range from the start of `first` to the end of `last`.
const fn from_to(first: ByteRange, last: ByteRange) -> ByteRange {
    ByteRange {
        start: first.start,
        end: last.end,
    }
}

/// Returns the variable that `binding` is, if it is one, rather than a constant or the running
/// closure.
const fn variable(binding: Binding) -> Option<crate::resolution::Place> {
    match binding {
        Binding::Variable(place) => Some(place),
        Binding::Constant(_) | Binding::Running => None,
    }
}

/// Returns the most values a constructor or an f-string keeps in registers before it stores or
/// joins them, when `free` is the first free register, as PUC-Rio's `maxtostore` does: a fifth of
/// the registers left, 10, or 1.
fn batch(free: u8) -> usize {
    let left = 255 - usize::from(free);
    if left >= 160 {
        left / 5
    } else if left >= 80 {
        10
    } else {
        1
    }
}

/// Returns the name of the label that `stat` is, if it is a label statement.
fn label_name(stat: Stat) -> Option<Name> {
    match stat.kind {
        StatKind::Label(name) => Some(name),
        _ => None,
    }
}

/// Returns the error that `error` stands for, which PUC-Rio's parser reports on `line`, where it
/// has read up to the end of the block that holds the label.
fn jump_error(error: JumpError, line: u32) -> Stop {
    let (kind, span) = match error {
        JumpError::IntoScope {
            label,
            span,
            line,
            local,
        } => (
            ErrorKind::JumpIntoScope {
                label: label.into_vec(),
                line,
                name: local.into_vec(),
            },
            span,
        ),
        JumpError::NoLabel { label, span, line } => (
            ErrorKind::NoVisibleLabel {
                name: label.into_vec(),
                line,
            },
            span,
        ),
        JumpError::Break { span, line } => (ErrorKind::BreakOutsideLoop { line }, span),
    };
    Stop::Error(Error {
        kind,
        span,
        line,
        near: None,
    })
}

impl Generator<'_> {
    /// Compiles the chunk, task by task.
    fn run(&mut self) -> Result<Prototype, Error> {
        self.tasks.push(Task::CloseChunk);
        self.push_statements(self.tree.block(), false);
        let resolution = self.resolution;
        let scope = resolution.chunk();
        let whole = ByteRange {
            start: 0,
            end: self.tree.eof().end,
        };
        if let Err(stop) = self.begin_function(0, scope, Extra::Chunk, 0, whole) {
            return Err(self.error(stop));
        }
        while let Some(task) = self.tasks.pop() {
            let done = self.task(task);
            // A limit the code passed during the task comes before any error the task returned
            // after it.
            let failed = self.functions.last_mut().and_then(|f| f.failed.take());
            if let Some(stop) = failed.map(Stop::Fail).or(done.err()) {
                return Err(self.error(stop));
            }
        }
        Ok(self
            .chunk
            .take()
            .expect("the last task ends the main chunk"))
    }

    fn task(&mut self, task: Task) -> Result<(), Stop> {
        match task {
            Task::Stat(stat) => return self.statement(stat),
            Task::FreeRegisters => {
                let f = self.f();
                f.free = f.active;
            }
            Task::CloseBlock { at } => self.close_block(self.line_before(at), at)?,
            Task::Labels {
                statements,
                from,
                to,
                last,
            } => {
                let tree = self.tree;
                self.labels(&tree[statements][from..to], last)?;
            }
            Task::IfTest { at } => self.if_test(at),
            Task::IfBranchEnd { at, exit } => self.if_branch_end(at, exit),
            Task::IfEnd => {
                let open = self
                    .ifs
                    .pop()
                    .expect("an `if` statement ends after it opens");
                self.after = open.end;
                self.f().patch_to_here(open.escape);
            }
            Task::WhileBody {
                condition,
                body,
                end,
                start,
            } => self.while_body(condition, body, end, start),
            Task::WhileEnd { end, start, exit } => self.while_end(end, start, exit)?,
            Task::RepeatEnd {
                condition,
                end,
                start,
            } => self.repeat_end(condition, end, start)?,
            Task::ForBody => self.for_body()?,
            Task::ForEnd { prep, header } => self.for_end(prep, header)?,
            Task::Locals {
                names,
                values,
                after,
                span,
            } => {
                let mut last = self.pop();
                self.after = after;
                let names = &self.tree[names];
                self.adjust(names.len(), values, &mut last, span);
                self.declare(names, after)?;
                self.check_to_close(names, after);
            }
            Task::ConstantLocal { names, after } => {
                let names = &self.tree[names];
                let (constant, rest) = names.split_last().expect("a `local` declares a name");
                self.declare(rest, after)?;
                let tree = self.tree;
                self.f().declare_constant(&tree[constant.name.text]);
                self.check_to_close(rest, after);
            }
            Task::Target { target, base } => self.target(target, base),
            Task::AssignValues { values, base, span } => {
                let values = &self.tree[values];
                self.push_list(
                    values,
                    Task::Assign {
                        base,
                        values: values.len(),
                        span,
                    },
                );
            }
            Task::Assign { base, values, span } => self.assign(base, values, span),
            Task::StoreFunction { line } => {
                let mut closure = self.pop();
                let (place, span) = self.places.pop().expect("a function statement's place");
                let f = self.f();
                f.store(place, &mut closure, span);
                f.fix_line(line);
            }
            Task::LocalFunctionDefined => {
                self.pop();
                self.f().start_last_local();
            }
            Task::StoreGlobalFunction { name, line } => {
                let mut closure = self.pop();
                let (place, span) = self.places.pop().expect("a global function's place");
                self.check_global(name, line);
                let f = self.f();
                f.store(place, &mut closure, span);
                f.fix_line(line);
            }
            Task::StoreGlobals {
                names,
                values,
                line,
                span,
            } => self.store_globals(names, values, line, span),
            Task::Return {
                first,
                values,
                after,
                span,
            } => self.return_values(first, values, after, span),
            Task::CallStatement => {
                let call = self
                    .pop()
                    .multiple()
                    .expect("a call statement's value is a call");
                self.f().keep(call, 1);
            }
            Task::Expr(expr) => self.expression(expr),
            Task::Next { after } => {
                self.after = after;
                let mut value = self.pop();
                self.f().put_next(&mut value);
            }
            Task::Void => {
                // An empty list emits no code, so its descriptor's span is never used.
                let span = self.current().span;
                self.values.push(Exp::new(Kind::Void, span));
            }
            Task::Paren => {
                let mut value = self.pop();
                self.f().discharge_vars(&mut value);
                self.values.push(value);
            }
            Task::Field {
                field,
                target,
                span,
            } => {
                let mut object = self.pop();
                let mut key = self.string(field.text, range(field.span));
                let f = self.f();
                let table = f.table(&mut object);
                let place = f.indexed(table, &mut key);
                self.place(place, target, span);
            }
            Task::IndexKey {
                index,
                target,
                span,
            } => {
                let mut object = self.pop();
                let table = self.f().table(&mut object);
                self.tables.push(table);
                self.tasks.push(Task::Index { target, span });
                self.tasks.push(Task::Expr(index));
            }
            Task::Index { target, span } => {
                let mut key = self.pop();
                let table = self
                    .tables
                    .pop()
                    .expect("an index's table is prepared first");
                let f = self.f();
                f.settle(&mut key);
                let place = f.indexed(table, &mut key);
                self.place(place, target, span);
            }
            Task::CallBase { args, span } => {
                self.after = args.span.start;
                let mut function = self.pop();
                let base = self.f().put_next(&mut function);
                self.calls.push(base);
                self.push_list(&self.tree[args.values], Task::CallEnd { args, span });
            }
            Task::Method { method, args, span } => {
                self.after = args.span.start;
                let mut object = self.pop();
                let tree = self.tree;
                // The method is read from the object's start to the end of its name.
                let read = ByteRange {
                    start: span.start,
                    end: method.span.end,
                };
                let base = self.f().method(&mut object, &tree[method.text], read);
                self.calls.push(base);
                self.push_list(&tree[args.values], Task::CallEnd { args, span });
            }
            Task::CallEnd { args, span } => self.call_end(args, span),
            Task::BinaryRight {
                operator,
                line,
                right,
                span,
            } => {
                let right_span = self.tree[right].span;
                self.after = right_span.start;
                let mut left = self.pop();
                let f = self.f();
                f.line = line;
                f.infix(operator, &mut left);
                self.values.push(left);
                self.tasks.push(Task::Binary {
                    operator,
                    line,
                    after: right_span.end,
                    span,
                });
                self.tasks.push(Task::Expr(right));
            }
            Task::Binary {
                operator,
                line,
                after,
                span,
            } => {
                self.after = after;
                let right = self.pop();
                let mut left = self.pop();
                self.f().posfix(operator, &mut left, right, line, span);
                self.values.push(left);
            }
            Task::Unary {
                operator,
                line,
                span,
            } => {
                let mut operand = self.pop();
                self.f().prefix(operator, &mut operand, line, span);
                self.values.push(operand);
            }
            Task::CompareRight { rest, at, span } => {
                let comparison = self.tree[rest][at];
                self.after = self.tree[comparison.operand].span.start;
                let mut left = self.pop();
                self.f().compare_infix(comparison.operator, &mut left);
                self.values.push(left);
                self.tasks.push(Task::Compare { rest, at, span });
                self.tasks.push(Task::Expr(comparison.operand));
            }
            Task::Compare { rest, at, span } => self.compare(rest, at, span),
            Task::ConditionTest {
                then_value,
                else_value,
                span,
            } => {
                let mut condition = self.pop();
                self.f().go_if_true(&mut condition);
                self.tasks.push(Task::ConditionElse {
                    else_value,
                    false_list: condition.f,
                    span,
                });
                self.tasks.push(Task::Expr(then_value));
            }
            Task::ConditionElse {
                else_value,
                false_list,
                span,
            } => {
                let mut value = self.pop();
                let f = self.f();
                let register = f.put_next(&mut value);
                f.span = span;
                let jump = f.jump();
                f.free = register;
                f.patch_to_here(false_list);
                self.tasks.push(Task::ConditionEnd {
                    register,
                    jump,
                    span,
                });
                self.tasks.push(Task::Expr(else_value));
            }
            Task::ConditionEnd {
                register,
                jump,
                span,
            } => {
                let mut value = self.pop();
                let f = self.f();
                f.put_next(&mut value);
                f.patch_to_here(Some(jump));
                self.values.push(Exp::new(Kind::Fixed(register), span));
            }
            Task::FunctionBody {
                id,
                line_defined,
                span,
            } => self.open_function(id, line_defined, span)?,
            Task::CloseFunction { id, span } => self.close_function(id, span)?,
            Task::CloseChunk => {
                // PUC-Rio's last line is that of the last token before the end of the source.
                let tokens = self.lexed.tokens();
                let line = tokens
                    .iter()
                    .rev()
                    .nth(1)
                    .map_or(1, |token| self.line(token.span.end));
                let mut chunk = self.functions.pop().expect("the main chunk is open");
                chunk.line = line;
                chunk.emit_at(Instruction::Return0, range(self.tree.eof()));
                self.after = self.tree.eof().start;
                let closed = chunk.close_block(false);
                if let Some(fail) = chunk.failed.take() {
                    return Err(Stop::Fail(fail));
                }
                closed.map_err(|error| jump_error(error, line))?;
                self.chunk = Some(chunk.finish());
            }
            Task::TableField { fields, at } => self.table_field(fields, at)?,
            Task::ListItem { items, at } => {
                self.close_item();
                let items_list = &self.tree[items];
                if at + 1 < items_list.len() {
                    self.tasks.push(Task::ListItem { items, at: at + 1 });
                }
                self.tasks.push(Task::Positional);
                self.tasks.push(Task::Expr(items_list[at]));
            }
            Task::Positional => {
                let item = self.pop();
                let constructor = self.constructor();
                constructor.item = Some(item);
                constructor.pending += 1;
            }
            Task::TableKey { value, saved, span } => {
                let mut key = self.pop();
                let register = self.constructor().register;
                let f = self.f();
                f.settle(&mut key);
                let place = f.indexed(Table::Register(register), &mut key);
                self.places.push((place, span));
                self.tasks.push(Task::TableStore { saved });
                self.tasks.push(Task::Expr(value));
            }
            Task::TableStore { saved } => {
                let mut value = self.pop();
                let (place, span) = self
                    .places
                    .pop()
                    .expect("a table field's place is prepared first");
                let f = self.f();
                f.store(place, &mut value, span);
                f.free = saved;
            }
            Task::ConstructorEnd => self.constructor_end(),
            Task::FString { parts, span } => self.fstring(parts, span),
            Task::FStringPart { parts, at } => self.fstring_part(parts, at),
            Task::FStringField { field, followed } => self.fstring_field(field, followed),
            Task::FStringFormat { register, span } => {
                let mut spec = self.pop();
                let f = self.f();
                let spec = f.put_next(&mut spec);
                f.emit_at(
                    Instruction::Format {
                        dst: register,
                        value: register,
                        spec,
                    },
                    span,
                );
                f.free_register(spec);
            }
            Task::FStringEnd => {
                self.flush_text();
                let fstring = self.fstrings.pop().expect("an f-string is open");
                let count = u8::try_from(fstring.count).unwrap_or(u8::MAX);
                let f = self.f();
                f.emit_at(
                    Instruction::Join {
                        first: fstring.base,
                        count,
                    },
                    fstring.span,
                );
                f.free = fstring.base + 1;
                self.values
                    .push(Exp::new(Kind::Fixed(fstring.base), fstring.span));
            }
        }
        Ok(())
    }
}

/// Stores the positional values waiting in registers into the constructor `c`'s table or list:
/// `count` of them, or every value up to the top for 0, as PUC-Rio's `luaK_setlist` does.
fn store_pending(f: &mut Function, c: &mut Constructor, count: u8) {
    f.span = c.span;
    match c.building {
        Building::Table => {
            f.emit(Instruction::SetList {
                table: c.register,
                count,
            });
            let first = u32::try_from(c.stored).unwrap_or(u32::MAX);
            f.emit(Instruction::Extra {
                value: U24::new(first).unwrap_or(U24::MAX),
            });
        }
        Building::List | Building::Tuple => {
            f.emit(Instruction::Append {
                list: c.register,
                count,
            });
        }
    }
    f.free = c.register + 1;
    c.stored += c.pending;
    c.pending = 0;
}

impl Generator<'_> {
    // Helpers.

    /// Returns the function being built.
    fn f(&mut self) -> &mut Function {
        self.functions
            .last_mut()
            .expect("code is generated in a function")
    }

    /// Returns the function being built, to read.
    fn current(&self) -> &Function {
        self.functions
            .last()
            .expect("code is generated in a function")
    }

    /// Takes the descriptor on top of the stack of values.
    fn pop(&mut self) -> Exp {
        self.values
            .pop()
            .expect("each task that takes a value follows the one that leaves it")
    }

    /// Returns the innermost open constructor.
    fn constructor(&mut self) -> &mut Constructor {
        self.constructors
            .last_mut()
            .expect("a constructor's field is in an open constructor")
    }

    /// Returns the innermost open f-string.
    fn fstring_state(&mut self) -> &mut FString {
        self.fstrings
            .last_mut()
            .expect("an f-string's part is in an open f-string")
    }

    /// Returns the line of `offset`.
    fn line(&self, offset: u32) -> u32 {
        self.tree.lines().line_col(offset).0
    }

    /// Returns the line where the last token before `at` ends: the token PUC-Rio's parser used
    /// last when the token it reads next starts at `at`.
    fn line_before(&self, at: u32) -> u32 {
        let tokens = self.lexed.tokens();
        let next = tokens.partition_point(|token| token.span.start < at);
        next.checked_sub(1)
            .map_or(1, |last| self.line(tokens[last].span.end))
    }

    /// Returns where the first token at or after `offset` starts.
    fn next_token(&self, offset: u32) -> u32 {
        let tokens = self.lexed.tokens();
        let next = tokens.partition_point(|token| token.span.start < offset);
        tokens.get(next).map_or(offset, |token| token.span.start)
    }

    /// Returns where the token that ends a block starts, when its last statement ends at
    /// `offset`: the first token after it that isn't a `;`, an empty statement.
    fn block_end(&self, offset: u32) -> u32 {
        let tokens = self.lexed.tokens();
        let next = tokens.partition_point(|token| token.span.start < offset);
        tokens[next..]
            .iter()
            .find(|token| token.kind != TokenKind::Semicolon)
            .map_or(offset, |token| token.span.start)
    }

    /// Returns where the token that starts at `start` ends.
    fn token_end(&self, start: u32) -> u32 {
        let tokens = self.lexed.tokens();
        let at = tokens.partition_point(|token| token.span.start < start);
        tokens.get(at).map_or(start, |token| token.span.end)
    }

    /// Returns the span of the token that starts at `at`, or else of the one that ends there, or
    /// else the empty span at `at`: the token, such as an `end`, where a block's own code is.
    fn token_span(&self, at: u32) -> ByteRange {
        let tokens = self.lexed.tokens();
        let next = tokens.partition_point(|token| token.span.start < at);
        let starting = tokens.get(next).filter(|token| token.span.start == at);
        let ending = next
            .checked_sub(1)
            .and_then(|last| tokens.get(last))
            .filter(|token| token.span.end == at);
        starting
            .or(ending)
            .map_or(ByteRange { start: at, end: at }, |token| range(token.span))
    }

    /// Returns where the last token of a statement that ends at `end` starts, such as its `end`.
    fn last_token_start(&self, end: u32) -> u32 {
        let tokens = self.lexed.tokens();
        let after = tokens.partition_point(|token| token.span.start < end);
        after
            .checked_sub(1)
            .map_or(end, |last| tokens[last].span.start)
    }

    /// Returns what the name whose token starts where `span` starts means.
    fn meaning(&self, span: Span) -> Meaning {
        self.resolution
            .meaning(span.start)
            .expect("the resolution gives a meaning to each name that the generator reads")
    }

    /// Returns the variable that the declaration of `name` makes, or `None` for a `<const>`
    /// local whose value is a constant, which takes no register.
    fn declared(&self, name: Name) -> Option<VarId> {
        match self.resolution.meaning(name.span.start) {
            Some(Meaning::Bound(Binding::Variable(place))) => Some(place.var),
            _ => None,
        }
    }

    /// Returns the descriptor of the string `text`, at `span`.
    fn string(&self, text: Bytes, span: ByteRange) -> Exp {
        Exp::new(
            Kind::Const(Constant::String(Box::from(&self.tree[text]))),
            span,
        )
    }

    /// Leaves `place`, at `span`, as an assignment's target, if `target` says so, or as an
    /// expression's value.
    fn place(&mut self, place: Place, target: bool, span: ByteRange) {
        if target {
            self.places.push((place, span));
        } else {
            self.values.push(Exp::new(Kind::Var(place), span));
        }
    }

    /// Pushes the tasks that compile `statements` in order, each followed by the freeing of its
    /// registers. A run of labels, with nothing but `;` between them, is one task, as PUC-Rio's
    /// `labelstat` reads the run before it puts any of its labels; the run is last in its block
    /// if the block ends after it, unless the block is a `repeat` loop's, as `repeat` says, whose
    /// condition is in the scope of its locals.
    fn push_statements(&mut self, statements: List<StatId>, repeat: bool) {
        let tree = self.tree;
        let list = &tree[statements];
        let is_label = |at: usize| label_name(tree[list[at]]).is_some();
        let mut end = list.len();
        while end > 0 {
            if is_label(end - 1) {
                let mut from = end - 1;
                while from > 0 && is_label(from - 1) {
                    from -= 1;
                }
                self.tasks.push(Task::Labels {
                    statements,
                    from,
                    to: end,
                    last: end == list.len() && !repeat,
                });
                end = from;
            } else {
                end -= 1;
                self.tasks.push(Task::FreeRegisters);
                self.tasks.push(Task::Stat(list[end]));
            }
        }
    }

    /// Pushes the tasks that compile the list `values`, then `then`: each value but the last goes
    /// to the next free register, and the last, or a void descriptor for an empty list, stays on
    /// top, as PUC-Rio's `explist` leaves it.
    fn push_list(&mut self, values: &[ExprId], then: Task) {
        self.tasks.push(then);
        let Some((&last, rest)) = values.split_last() else {
            self.tasks.push(Task::Void);
            return;
        };
        self.tasks.push(Task::Expr(last));
        let mut next = self.tree[last].span.start;
        for &value in rest.iter().rev() {
            self.tasks.push(Task::Next { after: next });
            self.tasks.push(Task::Expr(value));
            next = self.tree[value].span.start;
        }
    }

    /// Returns the error that `stop` stands for. A limit's error is near the token from which
    /// PUC-Rio's parser would have read on, on that token's line.
    fn error(&self, stop: Stop) -> Error {
        let fail = match stop {
            Stop::Error(error) => return error,
            Stop::Fail(fail) => fail,
        };
        let tokens = self.lexed.tokens();
        let token = tokens.get(tokens.partition_point(|token| token.span.start < self.after));
        let span = token.map_or(self.tree.eof(), |token| token.span);
        let kind = match fail {
            Fail::TooMany(limit) => ErrorKind::TooMany {
                limit,
                line_defined: self.functions.last().map_or(0, |f| f.line_defined),
            },
            Fail::TooLong => ErrorKind::ControlStructureTooLong,
        };
        Error {
            kind,
            span,
            line: self.line(span.end),
            near: token.and_then(|token| Near::of(token, self.source)),
        }
    }

    // Names.

    /// Returns the variable `place` names in the function being built: a local's register, or an
    /// upvalue.
    fn slot(&self, place: crate::resolution::Place) -> Place {
        match place.slot {
            Slot::Register => Place::Local(self.current().register(place.var)),
            Slot::Upvalue(index) => Place::Upvalue(index),
        }
    }

    /// Returns the descriptor of a read of what `binding` binds, by the name at `span`: a variable,
    /// which a `CHECKASSIGNED` follows where it may be unassigned; a constant's value; or the
    /// running closure.
    fn read_binding(&mut self, binding: Binding, span: ByteRange) -> Exp {
        let resolution = self.resolution;
        match (variable(binding), binding) {
            (Some(place), _) => {
                let mut e = Exp::new(Kind::Var(self.slot(place)), span);
                if place.check {
                    let f = self.f();
                    let src = f.put_any(&mut e);
                    let name = f.name_operand(&resolution[place.var].name);
                    f.emit_at(Instruction::CheckAssigned { src, name }, span);
                }
                e
            }
            (None, Binding::Constant(var)) => Exp::new(
                Kind::Const(
                    resolution
                        .constant(var)
                        .cloned()
                        .expect("a constant local has a value"),
                ),
                span,
            ),
            (None, _) => {
                let pc = self.f().emit_at(Instruction::LoadSelf { dst: 0 }, span);
                Exp::new(Kind::Reloc(pc), span)
            }
        }
    }

    /// Returns the descriptor of a read of the name `text`, whose token is at `span`.
    fn read_name(&mut self, span: Span, text: Bytes) -> Exp {
        match self.meaning(span) {
            Meaning::Bound(binding) => self.read_binding(binding, range(span)),
            Meaning::Global { env } => {
                Exp::new(Kind::Var(self.global(env, text, span)), range(span))
            }
        }
    }

    /// Returns the global named `text`, whose token is at `span`: the field of `_ENV`, which `env`
    /// binds, as PUC-Rio's `buildglobal` gives it.
    fn global(&mut self, env: Binding, text: Bytes, span: Span) -> Place {
        let mut env = self.read_binding(env, range(span));
        let mut key = self.string(text, range(span));
        let f = self.f();
        let table = f.table(&mut env);
        f.indexed(table, &mut key)
    }

    /// Returns the variable that a store into the name `text`, whose token is at `span`, writes: a
    /// local, an upvalue, or a global.
    fn assigned(&mut self, span: Span, text: Bytes) -> Place {
        match self.meaning(span) {
            // The resolver refuses a store into a constant, and the running closure is only read.
            Meaning::Bound(binding) => {
                variable(binding).map_or(Place::Local(0), |place| self.slot(place))
            }
            Meaning::Global { env } => self.global(env, text, span),
        }
    }

    /// Brings the locals that `names` declare into scope, in their registers, once PUC-Rio's
    /// parser has read up to `after`.
    fn declare(&mut self, names: &[AttName], after: u32) -> Result<(), Stop> {
        let resolution = self.resolution;
        let tree = self.tree;
        self.after = after;
        for name in names {
            let var = self
                .declared(name.name)
                .expect("a local that takes a register is a variable");
            self.f()
                .activate(Some(var), &tree[name.name.text], resolution[var].captured)?;
        }
        Ok(())
    }

    // Statements.

    /// Compiles one statement: does what it can now, and pushes the tasks that do the rest.
    fn statement(&mut self, id: StatId) -> Result<(), Stop> {
        let tree = self.tree;
        let stat = tree[id];
        let line = self.line(stat.span.start);
        let span = range(stat.span);
        self.after = stat.span.end;
        let f = self.f();
        f.line = line;
        // The code a statement emits on its own, such as a `goto`'s, takes the statement's span.
        f.span = span;
        match stat.kind {
            StatKind::Assign { targets, values } => {
                let base = self.places.len();
                self.tasks.push(Task::AssignValues { values, base, span });
                for &target in tree[targets].iter().rev() {
                    self.tasks.push(Task::Target { target, base });
                }
                return Ok(());
            }
            StatKind::Call(call) => {
                self.tasks.push(Task::CallStatement);
                self.call(call, span);
                return Ok(());
            }
            StatKind::Do(body) => {
                self.f().open_block(BlockKind::Plain);
                self.tasks.push(Task::CloseBlock {
                    at: self.last_token_start(stat.span.end),
                });
                self.push_statements(body, false);
                return Ok(());
            }
            StatKind::Function {
                path,
                method,
                function,
            } => {
                let place = self.function_name(&tree[path], method);
                self.places.push(place);
                self.tasks.push(Task::StoreFunction { line });
                // PUC-Rio counts a function statement from its `function` keyword.
                self.tasks.push(Task::FunctionBody {
                    id: function,
                    line_defined: line,
                    span,
                });
                return Ok(());
            }
            StatKind::LocalFunction { name, function } => {
                let var = self
                    .declared(name)
                    .expect("a local function's name is a variable");
                // PUC-Rio brings the local into scope with its `(` read next.
                let start = tree[function].span.start;
                self.after = start;
                let captured = self.resolution[var].captured;
                self.f().activate(Some(var), &tree[name.text], captured)?;
                self.tasks.push(Task::LocalFunctionDefined);
                self.tasks.push(Task::FunctionBody {
                    id: function,
                    line_defined: self.line(start),
                    span,
                });
                return Ok(());
            }
            StatKind::GlobalFunction { name, function } => {
                let place = self.assigned(name.span, name.text);
                self.places.push((place, range(name.span)));
                self.tasks.push(Task::StoreGlobalFunction { name, line });
                self.tasks.push(Task::FunctionBody {
                    id: function,
                    line_defined: self.line(tree[function].span.start),
                    span,
                });
                return Ok(());
            }
            StatKind::Local { names, values } => return self.local(names, values, stat.span),
            StatKind::Global { names, values } => {
                self.global_declaration(names, values, span);
                return Ok(());
            }
            // A label emits no code, and `Task::Labels` puts each run of labels, which
            // `push_statements` never leaves to this.
            StatKind::GlobalAll { .. } | StatKind::Nonlocal(_) | StatKind::Label(_) => {
                return Ok(());
            }
            StatKind::Return(values) => {
                let list = &tree[values];
                let first = self.current().active;
                match list.last() {
                    None => {
                        self.f().emit(Instruction::Return0);
                    }
                    Some(last) => self.push_list(
                        list,
                        Task::Return {
                            first,
                            values: list.len(),
                            after: tree[*last].span.end,
                            span,
                        },
                    ),
                }
                return Ok(());
            }
            StatKind::If {
                branches,
                else_body,
            } => {
                self.ifs.push(If {
                    branches,
                    else_body,
                    end: stat.span.end,
                    escape: None,
                });
                self.tasks.push(Task::IfTest { at: 0 });
                self.tasks.push(Task::Expr(tree[branches][0].condition));
            }
            StatKind::While { condition, body } => {
                let start = self.f().label();
                self.tasks.push(Task::WhileBody {
                    condition,
                    body,
                    end: stat.span.end,
                    start,
                });
                self.tasks.push(Task::Expr(condition));
            }
            StatKind::Repeat { body, condition } => {
                let f = self.f();
                let start = f.label();
                f.open_block(BlockKind::Loop);
                f.open_block(BlockKind::Plain);
                self.tasks.push(Task::RepeatEnd {
                    condition,
                    end: stat.span.end,
                    start,
                });
                self.tasks.push(Task::Expr(condition));
                self.push_statements(body, true);
            }
            StatKind::NumericFor {
                name,
                start,
                stop,
                step,
                body,
            } => {
                self.open_for(ForKind::Numeric { name, stop, step }, body, stat.span);
                self.tasks.push(Task::ForBody);
                // PUC-Rio puts each value in its register once it has read the `,` or the `do`
                // after it.
                for value in [Some(start), Some(stop), step].into_iter().flatten().rev() {
                    self.tasks.push(Task::Next {
                        after: tree[value].span.end,
                    });
                    self.tasks.push(Task::Expr(value));
                }
            }
            StatKind::GenericFor {
                names,
                values,
                body,
            } => {
                self.open_for(ForKind::Generic { names, values }, body, stat.span);
                self.push_list(&tree[values], Task::ForBody);
            }
            StatKind::Goto(name) => {
                // PUC-Rio emits the jump once it has read the label's name.
                let after = self.line(stat.span.end);
                let f = self.f();
                f.line = after;
                f.goto(&tree[name.text], name.span, line);
            }
            StatKind::Break => {
                let f = self.f();
                f.line = line;
                f.break_loop(stat.span, line);
            }
        }
        Ok(())
    }

    /// Compiles a run of label statements, `labels`, which is `last` in its block, as PUC-Rio's
    /// `labelstat` does: it reads the run and the `;` after it, then puts the labels from the last
    /// to the first, each after checking that no label of its name is visible.
    fn labels(&mut self, labels: &[StatId], last: bool) -> Result<(), Stop> {
        let tree = self.tree;
        let end = labels.last().map_or(0, |&stat| tree[stat].span.end);
        let line = self.line_before(self.block_end(end));
        let named = labels.iter().rev().filter_map(|&stat| {
            let stat = tree[stat];
            label_name(stat).map(|name| (stat, name))
        });
        for (stat, name) in named {
            let text = &tree[name.text];
            if let Some(defined) = self.current().label_line(text) {
                return Err(Stop::Error(Error {
                    kind: ErrorKind::LabelAlreadyDefined {
                        name: text.to_vec(),
                        line: defined,
                    },
                    span: name.span,
                    line,
                    near: None,
                }));
            }
            let at = self.line(stat.span.start);
            self.f().create_label(text, at, last);
        }
        Ok(())
    }

    /// Returns the innermost open `if` statement.
    fn open_if(&self) -> &If {
        self.ifs
            .last()
            .expect("an `if` statement's branch is in an open `if` statement")
    }

    /// Tests the condition on top for the branch `at` of the innermost open `if` statement, and
    /// pushes the tasks that compile the branch, as PUC-Rio's `test_then_block` does.
    fn if_test(&mut self, at: usize) {
        let branch = self.tree[self.open_if().branches][at];
        let condition = self.pop();
        let exit = self.condition(condition, branch.condition);
        self.f().open_block(BlockKind::Plain);
        self.tasks.push(Task::IfBranchEnd { at, exit });
        self.tasks.push(Task::CloseBlock {
            at: self.branch_end(branch),
        });
        self.push_statements(branch.body, false);
    }

    /// Ends the branch `at` of the innermost open `if` statement, which jumps by `exit` when its
    /// condition is false, and pushes the tasks of the next branch or the `else` block. A branch
    /// before another jumps past the rest to the end of the statement.
    fn if_branch_end(&mut self, at: usize, exit: Option<usize>) {
        let tree = self.tree;
        let &If {
            branches,
            else_body,
            end,
            mut escape,
        } = self.open_if();
        let next = tree[branches].get(at + 1);
        if next.is_some() || else_body.is_some() {
            let branch_end = self.branch_end(tree[branches][at]);
            let line = self.line_before(branch_end);
            let span = self.token_span(branch_end);
            let f = self.f();
            f.line = line;
            f.span = span;
            let jump = f.jump();
            f.concat(&mut escape, Some(jump));
            self.ifs
                .last_mut()
                .expect("an `if` statement's branch is in an open `if` statement")
                .escape = escape;
        }
        self.f().patch_to_here(exit);
        if let Some(next) = next {
            self.tasks.push(Task::IfTest { at: at + 1 });
            self.tasks.push(Task::Expr(next.condition));
        } else {
            self.tasks.push(Task::IfEnd);
            if let Some(body) = else_body {
                self.f().open_block(BlockKind::Plain);
                self.tasks.push(Task::CloseBlock {
                    at: self.last_token_start(end),
                });
                self.push_statements(body, false);
            }
        }
    }

    /// Returns where the token that ends the body of `branch` starts: the `elseif`, `else`, or
    /// `end` after it.
    fn branch_end(&self, branch: Branch) -> u32 {
        let tree = self.tree;
        match tree[branch.body].last() {
            Some(&last) => self.block_end(tree[last].span.end),
            // The `then` follows the condition, and the token that ends the body follows it.
            None => {
                let then = self.next_token(tree[branch.condition].span.end);
                self.block_end(then + 1)
            }
        }
    }

    /// Tests `condition`, the value of the expression `id`, and returns the jumps taken when it is
    /// false, as PUC-Rio's `cond` does: `nil` is tested as `false`.
    fn condition(&mut self, mut condition: Exp, id: ExprId) -> Option<usize> {
        if condition.kind == Kind::Const(Constant::Nil) {
            condition.kind = Kind::Const(Constant::Boolean(false));
        }
        // PUC-Rio tests it once it has read its last token.
        let line = self.line(self.tree[id].span.end);
        let f = self.f();
        f.line = line;
        f.go_if_true(&mut condition);
        condition.f
    }

    /// Tests the condition on top, the value of `condition`, of a `while` loop that starts at
    /// `start` and ends at `end`, and pushes the tasks that compile its `body`, as PUC-Rio's
    /// `whilestat` does.
    fn while_body(&mut self, condition: ExprId, body: List<StatId>, end: u32, start: usize) {
        let value = self.pop();
        let exit = self.condition(value, condition);
        let f = self.f();
        f.open_block(BlockKind::Loop);
        f.open_block(BlockKind::Plain);
        self.tasks.push(Task::WhileEnd { end, start, exit });
        self.tasks.push(Task::CloseBlock {
            at: self.last_token_start(end),
        });
        self.push_statements(body, false);
    }

    /// Ends a `while` loop that ends at `end`, starts at `start`, and leaves by `exit`, as
    /// PUC-Rio's `whilestat` does: jumps back once it has read the body, before the `end`, and
    /// leaves the loop's block after the `end`.
    fn while_end(&mut self, end: u32, start: usize, exit: Option<usize>) -> Result<(), Stop> {
        let at_end = self.last_token_start(end);
        let line = self.line_before(at_end);
        let span = self.token_span(at_end);
        self.after = at_end;
        let f = self.f();
        f.line = line;
        f.span = span;
        f.jump_to(start);
        self.checkpoint()?;
        let closed = self.close_block(self.line(end), end);
        self.f().patch_to_here(exit);
        closed
    }

    /// Tests the condition on top, the value of `condition`, of a `repeat` loop that starts at
    /// `start` and ends at `end`, and ends the loop, as PUC-Rio's `repeatstat` does. When a
    /// closure captures a local of the body, a pass that repeats closes it before it jumps back,
    /// and the end of the body's block closes it on the way out.
    fn repeat_end(&mut self, condition: ExprId, end: u32, start: usize) -> Result<(), Stop> {
        let value = self.pop();
        let mut exit = self.condition(value, condition);
        let span = range(self.tree[condition].span);
        let f = self.f();
        f.span = span;
        if f.block_captured() {
            let out = f.jump();
            f.patch_to_here(exit);
            let first = f.block_level();
            f.emit(Instruction::Close { first });
            exit = Some(f.jump());
            f.patch_to_here(Some(out));
        }
        f.patch_list(exit, start);
        let line = self.line(end);
        self.close_block(line, end)?;
        self.close_block(line, end)
    }

    /// Opens a `for` loop of `kind` whose span is `span`, with `body`, and the block that its
    /// `break` statements leave. Its state starts at the next free register.
    fn open_for(&mut self, kind: ForKind, body: List<StatId>, span: Span) {
        let f = self.f();
        f.open_block(BlockKind::Loop);
        let base = f.free;
        self.fors.push(For {
            kind,
            body,
            span,
            base,
        });
    }

    /// Starts the body of the innermost open `for` loop, whose values are in the registers from
    /// the first of its state on. A numeric loop does as PUC-Rio's `fornum` does: a step of 1 goes in the
    /// register after the stop when the loop has none, the first two of the three registers hold
    /// the loop's state, and its variable takes the third. A generic loop does as PUC-Rio's
    /// `forlist` does: its values are adjusted to four, the iterator, its state, the control
    /// value, and the closing value, which a `<close>` variable holds. `TFORPREP` swaps the last
    /// two, so the first three registers hold the loop's state, and its variables take the
    /// fourth on.
    fn for_body(&mut self) -> Result<(), Stop> {
        let tree = self.tree;
        let open = *self
            .fors
            .last()
            .expect("a `for` loop's body is in an open loop");
        match open.kind {
            ForKind::Numeric { name, stop, step } => {
                let last = step.unwrap_or(stop);
                let at_do = self.next_token(tree[last].span.end);
                let span = ByteRange {
                    start: open.span.start,
                    end: tree[last].span.end,
                };
                self.after = at_do;
                if step.is_none() {
                    let stop_line = self.line(tree[stop].span.end);
                    let f = self.f();
                    f.line = stop_line;
                    f.put_next(&mut Exp::new(Kind::Const(Constant::Integer(1)), span));
                }
                self.for_state(2)?;
                let header = ForHeader {
                    span,
                    at_do,
                    line: self.line(open.span.start),
                    base: open.base,
                    results: None,
                };
                self.for_names(&[name], open.body, open.span.end, header)
            }
            ForKind::Generic { names, values } => {
                let given = &tree[values];
                let (&first, &last_value) = given
                    .first()
                    .zip(given.last())
                    .expect("a generic `for` loop has a value");
                let at_do = self.next_token(tree[last_value].span.end);
                let span = ByteRange {
                    start: open.span.start,
                    end: tree[last_value].span.end,
                };
                self.after = at_do;
                let mut last = self.pop();
                self.adjust(4, given.len(), &mut last, span);
                self.for_state(3)?;
                let f = self.f();
                f.mark_to_be_closed();
                // `TFORCALL` calls the iterator in the three registers from the last of the four,
                // where `TFORPREP` puts the control value, so the frame holds two more.
                f.check_stack(2);
                let names = &tree[names];
                let header = ForHeader {
                    span,
                    at_do,
                    // The line PUC-Rio has read to once it has read the first token after `in`.
                    line: self.line(self.token_end(tree[first].span.start)),
                    base: open.base,
                    results: Some(u8::try_from(names.len()).unwrap_or(u8::MAX)),
                };
                self.for_names(names, open.body, open.span.end, header)
            }
        }
    }

    /// Brings the `count` registers of a `for` loop's state into scope, as PUC-Rio's
    /// `adjustlocalvars` does for its `(for state)` variables.
    fn for_state(&mut self, count: usize) -> Result<(), Stop> {
        let f = self.f();
        for _ in 0..count {
            f.activate(None, b"(for state)", false)?;
        }
        Ok(())
    }

    /// Starts the `body` of a `for` loop that ends at `end`, as PUC-Rio's `forbody` does: emits
    /// the `FORPREP` or `TFORPREP` that `header` calls for, brings `names` into scope in the
    /// registers from the last of the loop's values, and pushes the tasks that compile the body
    /// and end the loop.
    fn for_names(
        &mut self,
        names: &[Name],
        body: List<StatId>,
        end: u32,
        header: ForHeader,
    ) -> Result<(), Stop> {
        let tree = self.tree;
        let resolution = self.resolution;
        let ForHeader {
            span,
            at_do,
            base,
            results,
            ..
        } = header;
        // PUC-Rio emits the `FORPREP` once it has read the `do`, and brings the names into scope
        // with the token after it read next.
        let after_do = self.token_end(at_do);
        let do_line = self.line(after_do);
        let f = self.f();
        f.line = do_line;
        let prep = f.emit_at(
            match results {
                Some(_) => Instruction::TForPrep { base, skip: 0 },
                None => Instruction::ForPrep { base, skip: 0 },
            },
            span,
        );
        // Both preps free the register of the loop's last value, which its first variable takes,
        // as PUC-Rio's `forbody` frees it.
        f.free = f.active;
        f.open_block(BlockKind::Plain);
        self.after = after_do;
        for name in names {
            let var = self
                .declared(*name)
                .expect("a `for` loop's variable is a variable");
            self.f()
                .activate(Some(var), &tree[name.text], resolution[var].captured)?;
        }
        let f = self.f();
        f.reserve(names.len());
        f.open_block(BlockKind::Plain);
        self.tasks.push(Task::ForEnd { prep, header });
        self.tasks.push(Task::CloseBlock {
            at: self.last_token_start(end),
        });
        self.push_statements(body, false);
        Ok(())
    }

    /// Ends the innermost open `for` loop, whose `FORPREP` or `TFORPREP` is at `prep`, as
    /// PUC-Rio's `forbody` and `forstat` do: closes the block of its names, emits the `TFORCALL` of
    /// a generic loop and the `FORLOOP` or `TFORLOOP`, as `header` calls for, and closes the
    /// loop's block.
    fn for_end(&mut self, prep: usize, header: ForHeader) -> Result<(), Stop> {
        let end = self
            .fors
            .pop()
            .expect("a `for` loop ends after it opens")
            .span
            .end;
        let ForHeader {
            span,
            line,
            base,
            results,
            ..
        } = header;
        let at_end = self.last_token_start(end);
        let closed = self.close_block(self.line_before(at_end), at_end);
        let f = self.f();
        f.span = span;
        let here = f.label();
        let skip = f.loop_distance(prep, here);
        match results {
            Some(results) => {
                f.set(prep, Instruction::TForPrep { base, skip });
                f.emit(Instruction::TForCall { base, results });
                f.fix_line(line);
            }
            None => f.set(prep, Instruction::ForPrep { base, skip }),
        }
        let back = f.loop_distance(f.pc(), prep + 1);
        f.emit(match results {
            Some(_) => Instruction::TForLoop { base, back },
            None => Instruction::ForLoop { base, back },
        });
        f.fix_line(line);
        // A loop too long is an error near the `end`, which PUC-Rio's parser has read next.
        self.checkpoint()?;
        closed.and(self.close_block(self.line(end), end))
    }

    /// Returns the limit that the code has passed, if it has, so that its error is near the token
    /// the generator has reached now rather than at the end of the task.
    fn checkpoint(&mut self) -> Result<(), Stop> {
        match self.f().failed.take() {
            Some(fail) => Err(Stop::Fail(fail)),
            None => Ok(()),
        }
    }

    /// Brings a `<close>` variable among `names`, which a `local` declaration on the line where
    /// `after` is has brought into scope, under the `CLOSE` of its block, as PUC-Rio's
    /// `checktoclose` does.
    fn check_to_close(&mut self, names: &[AttName], after: u32) {
        let Some(name) = names.iter().find(|name| name.attrib == Some(Attrib::Close)) else {
            return;
        };
        let var = self
            .declared(name.name)
            .expect("a `<close>` local is a variable");
        let line = self.line(after);
        let f = self.f();
        let src = f.register(var);
        f.mark_to_be_closed();
        f.line = line;
        f.emit_at(Instruction::Tbc { src }, range(name.name.span));
    }

    /// Closes the innermost block, as PUC-Rio's `leaveblock` does once its last token used ends
    /// on `line` and its next starts at `at`. Its `CLOSE` takes the span of the token at `at`.
    fn close_block(&mut self, line: u32, at: u32) -> Result<(), Stop> {
        self.after = at;
        let span = self.token_span(at);
        let f = self.f();
        f.line = line;
        f.span = span;
        f.close_block(true).map_err(|error| jump_error(error, line))
    }

    /// Compiles a `local` declaration of `names` with `values`, whose span is `span`, as
    /// PUC-Rio's `localstat` does. When the last name is a `<const>` local whose value is a
    /// constant, that value needs no code and the local no register.
    fn local(
        &mut self,
        names: List<AttName>,
        values: List<ExprId>,
        span: Span,
    ) -> Result<(), Stop> {
        let tree = self.tree;
        let declared = &tree[names];
        let given = &tree[values];
        let (last, _) = declared
            .split_last()
            .expect("a `local` declaration has a name");
        if given.len() == declared.len() && self.declared(last.name).is_none() {
            self.tasks.push(Task::ConstantLocal {
                names,
                after: span.end,
            });
            for at in (0..given.len() - 1).rev() {
                self.tasks.push(Task::Next {
                    after: tree[given[at + 1]].span.start,
                });
                self.tasks.push(Task::Expr(given[at]));
            }
        } else {
            self.push_list(
                given,
                Task::Locals {
                    names,
                    values: given.len(),
                    after: span.end,
                    span: range(span),
                },
            );
        }
        Ok(())
    }

    /// Compiles a `global` declaration at `span` of `names`, which stores `values` if it has any,
    /// as PUC-Rio's `initglobal` does.
    fn global_declaration(&mut self, names: List<AttName>, values: List<ExprId>, span: ByteRange) {
        let tree = self.tree;
        let given = &tree[values];
        let Some(first) = given.first() else {
            return;
        };
        for name in &tree[names] {
            let place = self.assigned(name.name.span, name.name.text);
            self.places.push((place, range(name.name.span)));
        }
        // PUC-Rio checks each global on the line of the token after the `=`.
        let line = self.line(tree[*first].span.start);
        self.push_list(
            given,
            Task::StoreGlobals {
                names,
                values: given.len(),
                line,
                span,
            },
        );
    }

    /// Returns the variable that a function statement named `path`, and `method` after it,
    /// stores into, as PUC-Rio's `funcname` finds it, with the span of the whole name.
    fn function_name(&mut self, path: &[Name], method: Option<Name>) -> (Place, ByteRange) {
        let (first, rest) = path
            .split_first()
            .expect("a function statement's name has a part");
        if rest.is_empty() && method.is_none() {
            return (self.assigned(first.span, first.text), range(first.span));
        }
        let mut e = self.read_name(first.span, first.text);
        let mut place = Place::Local(0);
        for name in rest.iter().chain(method.as_ref()) {
            let mut key = self.string(name.text, range(name.span));
            let f = self.f();
            let table = f.table(&mut e);
            place = f.indexed(table, &mut key);
            e = Exp::new(Kind::Var(place), from_to(e.span, range(name.span)));
        }
        (place, e.span)
    }

    /// Resolves an assignment's target, whose places start at `base`.
    fn target(&mut self, target: Target, base: usize) {
        let span = range(target.span);
        match target.kind {
            TargetKind::Name(text) => {
                let place = self.assigned(target.span, text);
                self.check_conflict(place, base, span);
                self.places.push((place, span));
            }
            TargetKind::Field { object, field } => {
                self.tasks.push(Task::Field {
                    field,
                    target: true,
                    span,
                });
                self.tasks.push(Task::Expr(object));
            }
            TargetKind::Index { object, index } => {
                self.tasks.push(Task::IndexKey {
                    index,
                    target: true,
                    span,
                });
                self.tasks.push(Task::Expr(object));
            }
        }
    }

    /// Saves the local or upvalue `place`, which an assignment stores into at `span`, in a
    /// register of its own when a target before it in the assignment, from `base` in the places,
    /// indexes it, so that target uses the value from before the assignment, as PUC-Rio's
    /// `check_conflict` does.
    fn check_conflict(&mut self, place: Place, base: usize, span: ByteRange) {
        let extra = self.current().free;
        let save = match place {
            Place::Local(src) => Instruction::Move { dst: extra, src },
            Place::Upvalue(upvalue) => Instruction::GetUpval {
                dst: extra,
                upvalue,
            },
            _ => return,
        };
        let mut conflict = false;
        for (earlier, _) in &mut self.places[base..] {
            match *earlier {
                Place::UpvalueField { table, key } => {
                    if place == Place::Upvalue(table) {
                        conflict = true;
                        *earlier = Place::Field { table: extra, key };
                    }
                }
                Place::Field { ref mut table, .. }
                | Place::Element { ref mut table, .. }
                | Place::Indexed { ref mut table, .. } => {
                    if place == Place::Local(*table) {
                        conflict = true;
                        *table = extra;
                    }
                }
                Place::Local(_) | Place::Upvalue(_) => {}
            }
            if let Place::Indexed { ref mut key, .. } = *earlier
                && place == Place::Local(*key)
            {
                conflict = true;
                *key = extra;
            }
        }
        if conflict {
            let f = self.f();
            f.emit_at(save, span);
            f.reserve(1);
        }
    }

    /// Stores the values, `values` of them, the last on top, of the assignment at `span` into its
    /// targets, from `base` in the places, as PUC-Rio's `restassign` does: the last target first.
    fn assign(&mut self, base: usize, values: usize, span: ByteRange) {
        let mut last = self.pop();
        let targets = self.places.len() - base;
        if values == targets {
            let (place, target) = self.places.pop().expect("an assignment has a target");
            let f = self.f();
            f.discharge_vars(&mut last);
            f.store(place, &mut last, target);
        } else {
            self.adjust(targets, values, &mut last, span);
        }
        while self.places.len() > base {
            let (place, target) = self
                .places
                .pop()
                .expect("an assignment's targets are its places");
            self.store_top(place, target);
        }
    }

    /// Adjusts a list of `values` values, the last of which is `e`, to `variables` values in
    /// registers, as PUC-Rio's `adjust_assign` does: a last call or `...` gives the values
    /// missing, `nil` fills them in otherwise, with the span `span` of the statement, and the
    /// values too many are dropped.
    fn adjust(&mut self, variables: usize, values: usize, e: &mut Exp, span: ByteRange) {
        let more = variables.saturating_sub(values);
        let fewer = values.saturating_sub(variables);
        let f = self.f();
        f.check_stack(more);
        if let Some(multiple) = e.multiple() {
            let extra = if fewer > 0 { 0 } else { more + 1 };
            f.set_returns(multiple, extra);
        } else {
            if e.kind != Kind::Void {
                f.put_next(e);
            }
            if more > 0 {
                f.span = span;
                f.load_nil(f.free, u8::try_from(more).unwrap_or(u8::MAX));
            }
        }
        if more > 0 {
            f.reserve(more);
        } else {
            f.free = f
                .free
                .saturating_sub(u8::try_from(fewer).unwrap_or(u8::MAX));
        }
    }

    /// Stores the value in the last register taken into `place`, whose target is at `span`, and
    /// frees that register, as PUC-Rio's `storevartop` does.
    fn store_top(&mut self, place: Place, span: ByteRange) {
        let f = self.f();
        let mut top = Exp::new(Kind::Fixed(f.free.saturating_sub(1)), span);
        f.store(place, &mut top, span);
    }

    /// Checks that the global `name` has no value yet, on `line`, before a `global` declaration or
    /// a `global function` assigns it, as PUC-Rio's `checkglobal` does. The check takes the span
    /// of the name.
    fn check_global(&mut self, name: Name, line: u32) {
        let tree = self.tree;
        let place = self.assigned(name.span, name.text);
        let span = range(name.span);
        let f = self.f();
        let mut value = Exp::new(Kind::Var(place), span);
        let src = f.put_any(&mut value);
        f.fix_line(line);
        let name = f.name_operand(&tree[name.text]);
        f.emit_at(Instruction::CheckGlobal { src, name }, span);
        f.fix_line(line);
        f.free_exp(&value);
    }

    /// Checks and stores the values of a `global` declaration at `span` of `names`, `values` of
    /// them with the last on top, into their places, the last first, on `line`.
    fn store_globals(&mut self, names: List<AttName>, values: usize, line: u32, span: ByteRange) {
        let tree = self.tree;
        let declared = &tree[names];
        let mut last = self.pop();
        self.adjust(declared.len(), values, &mut last, span);
        for name in declared.iter().rev() {
            self.check_global(name.name, line);
            let (place, target) = self
                .places
                .pop()
                .expect("a global's place is resolved first");
            self.store_top(place, target);
        }
    }

    /// Returns the values of a `return`, `values` of them with the last on top, from the register
    /// `first`, as PUC-Rio's `retstat` does: a call alone becomes a tail call, unless the
    /// `return` is in the scope of a `<close>` variable, which must close after the call returns.
    /// For 255 values or more, which `RETURN` can't count, it records [`Limit::Returns`]. The
    /// return takes `span`, the statement's.
    fn return_values(&mut self, first: u8, values: usize, after: u32, span: ByteRange) {
        self.after = after;
        let mut last = self.pop();
        let f = self.f();
        let instruction = if let Some(multiple) = last.multiple() {
            f.keep(multiple, 0);
            if let (Multiple::Call(pc), 1) = (multiple, values)
                && !f.inside_to_be_closed()
            {
                f.make_tail_call(pc);
            }
            Instruction::Return { first, values: 0 }
        } else if values == 1 {
            let src = f.put_any(&mut last);
            Instruction::Return1 { src }
        } else {
            f.put_next(&mut last);
            let operand = u8::try_from(values + 1).unwrap_or_else(|_| {
                f.fail(Fail::TooMany(Limit::Returns));
                u8::MAX
            });
            Instruction::Return {
                first,
                values: operand,
            }
        };
        f.emit_at(instruction, span);
    }

    // Expressions.

    /// Compiles an expression: leaves its descriptor if it needs no part compiled first, and
    /// pushes the tasks that compile its parts otherwise.
    fn expression(&mut self, id: ExprId) {
        let tree = self.tree;
        let expr = tree[id];
        let span = range(expr.span);
        self.after = expr.span.end;
        let line = self.line(expr.span.end);
        self.f().line = line;
        let kind = match expr.kind {
            ExprKind::Nil => Kind::Const(Constant::Nil),
            ExprKind::True => Kind::Const(Constant::Boolean(true)),
            ExprKind::False => Kind::Const(Constant::Boolean(false)),
            ExprKind::Number(value) => Kind::Const(fold::number(value)),
            ExprKind::String(text) => Kind::Const(Constant::String(Box::from(&tree[text]))),
            ExprKind::Vararg => {
                let f = self.f();
                let instruction = match f.varargs {
                    Varargs::Table(table) => Instruction::VarargTab {
                        dst: 0,
                        table,
                        results: 1,
                    },
                    _ => Instruction::Vararg { dst: 0, results: 1 },
                };
                Kind::Vararg(f.emit_at(instruction, span))
            }
            ExprKind::Name(text) => {
                let value = self.read_name(expr.span, text);
                self.values.push(value);
                return;
            }
            ExprKind::Paren(inner) => {
                self.tasks.push(Task::Paren);
                self.tasks.push(Task::Expr(inner));
                return;
            }
            ExprKind::Field { object, field } => {
                self.tasks.push(Task::Field {
                    field,
                    target: false,
                    span,
                });
                self.tasks.push(Task::Expr(object));
                return;
            }
            ExprKind::Index { object, index } => {
                self.tasks.push(Task::IndexKey {
                    index,
                    target: false,
                    span,
                });
                self.tasks.push(Task::Expr(object));
                return;
            }
            ExprKind::Call(call) => {
                self.call(call, span);
                return;
            }
            ExprKind::Binary {
                left,
                operator,
                operator_span,
                right,
            } => {
                self.tasks.push(Task::BinaryRight {
                    operator,
                    line: self.line(operator_span.start),
                    right,
                    span,
                });
                self.tasks.push(Task::Expr(left));
                return;
            }
            ExprKind::Unary { operator, operand } => {
                self.tasks.push(Task::Unary {
                    operator,
                    line: self.line(expr.span.start),
                    span,
                });
                self.tasks.push(Task::Expr(operand));
                return;
            }
            ExprKind::Compare { first, rest } => {
                self.chains.push(None);
                self.tasks.push(Task::CompareRight { rest, at: 0, span });
                self.tasks.push(Task::Expr(first));
                return;
            }
            ExprKind::Conditional {
                then_value,
                condition,
                else_value,
            } => {
                self.tasks.push(Task::ConditionTest {
                    then_value,
                    else_value,
                    span,
                });
                self.tasks.push(Task::Expr(condition));
                return;
            }
            ExprKind::Function(function) => {
                // PUC-Rio counts a function expression from its `(`.
                self.tasks.push(Task::FunctionBody {
                    id: function,
                    line_defined: self.line(tree[function].span.start),
                    span,
                });
                return;
            }
            ExprKind::Table(fields) => {
                self.begin_constructor(Building::Table, span);
                self.tasks.push(Task::ConstructorEnd);
                if !tree[fields].is_empty() {
                    self.tasks.push(Task::TableField { fields, at: 0 });
                }
                return;
            }
            ExprKind::List(items) | ExprKind::Tuple(items) => {
                let building = if matches!(expr.kind, ExprKind::List(_)) {
                    Building::List
                } else {
                    Building::Tuple
                };
                self.begin_constructor(building, span);
                self.tasks.push(Task::ConstructorEnd);
                if !tree[items].is_empty() {
                    self.tasks.push(Task::ListItem { items, at: 0 });
                }
                return;
            }
            ExprKind::FString(parts) => {
                self.tasks.push(Task::FString { parts, span });
                return;
            }
        };
        self.values.push(Exp::new(kind, span));
    }

    /// Pushes the tasks that compile `call`, whose span is `span`.
    fn call(&mut self, call: Call, span: ByteRange) {
        match call {
            Call::Function { callee, args } => {
                self.tasks.push(Task::CallBase { args, span });
                self.tasks.push(Task::Expr(callee));
            }
            Call::Method {
                object,
                method,
                args,
            } => {
                self.tasks.push(Task::Method { method, args, span });
                self.tasks.push(Task::Expr(object));
            }
        }
    }

    /// Emits a call at `span` whose arguments are `args`, with the last on top, as PUC-Rio's
    /// `funcargs` does: one result, unless the code that uses it asks for another count.
    fn call_end(&mut self, args: Args, span: ByteRange) {
        self.after = args.span.end;
        let line = self.line(args.span.start);
        let mut last = self.pop();
        let base = self
            .calls
            .pop()
            .expect("a call's function is in its register first");
        let f = self.f();
        let count = if let Some(multiple) = last.multiple() {
            f.keep(multiple, 0);
            0
        } else {
            if last.kind != Kind::Void {
                f.put_next(&mut last);
            }
            f.free - base
        };
        let pc = f.emit_at(
            Instruction::Call {
                func: base,
                args: count,
                results: 2,
            },
            span,
        );
        f.fix_line(line);
        f.free = base + 1;
        self.values.push(Exp::new(Kind::Call { pc, base }, span));
    }

    /// Emits the comparison `at` of the chain at `span`, on the two operands on top. Each
    /// comparison but the last jumps out of the chain when it is false, and its right operand,
    /// evaluated once, stays for the next, as the left one; the last leaves the chain's
    /// descriptor. Each comparison takes the span from its left operand to its right one.
    fn compare(&mut self, rest: List<Comparison>, at: usize, span: ByteRange) {
        let tree = self.tree;
        let comparisons = &tree[rest];
        let operator = comparisons[at].operator;
        let mut right = self.pop();
        let left = self.pop();
        let mut chain = self.chains.pop().expect("a chain of comparisons is open");
        let one = from_to(left.span, right.span);
        let f = self
            .functions
            .last_mut()
            .expect("code is generated in a function");
        if at + 1 == comparisons.len() {
            let mut result = f.compare(operator, left, right, one);
            f.concat(&mut result.f, chain);
            result.span = span;
            self.values.push(result);
            return;
        }
        let kept = if right.constant().is_none() {
            Some(f.put_any(&mut right))
        } else {
            None
        };
        let mut result = f.compare(operator, left, right.clone(), one);
        f.go_if_true(&mut result);
        f.concat(&mut chain, result.f);
        // The comparison freed a temporary right operand; it goes back to the lowest free
        // register, which the left operand may have used.
        if let Some(register) = kept.filter(|&register| register >= f.active) {
            if f.free < register {
                f.emit_at(
                    Instruction::Move {
                        dst: f.free,
                        src: register,
                    },
                    right.span,
                );
            }
            right = Exp::new(Kind::Fixed(f.free), right.span);
            f.reserve(1);
        }
        self.chains.push(chain);
        self.values.push(right);
        self.tasks.push(Task::CompareRight {
            rest,
            at: at + 1,
            span,
        });
    }

    // Functions.

    /// Starts a function's code: makes its builder, with its upvalues taken from the function
    /// being built, and brings its parameters, the register for its extra arguments, the register
    /// of its running closure, and its function-wide locals into scope, as PUC-Rio's `open_func`
    /// and `parlist` do. The `)` after its parameters is at `close`, and the code that starts it
    /// takes `span`, the function's own.
    fn begin_function(
        &mut self,
        line_defined: u32,
        scope: &FunctionScope,
        extra: Extra,
        close: u32,
        span: ByteRange,
    ) -> Result<(), Stop> {
        let resolution = self.resolution;
        let tree = self.tree;
        let parent = self.functions.last();
        let upvalues = scope
            .upvalues
            .iter()
            .map(|upvalue| match upvalue.source {
                // The host gives the main chunk its `_ENV`.
                UpvalueSource::Host => UpvalueDesc::Register(0),
                UpvalueSource::Local => {
                    UpvalueDesc::Register(parent.map_or(0, |parent| parent.register(upvalue.var)))
                }
                UpvalueSource::Upvalue(index) => UpvalueDesc::Upvalue(index),
                UpvalueSource::Running => {
                    UpvalueDesc::Register(parent.and_then(|parent| parent.running).unwrap_or(0))
                }
            })
            .collect();
        let names = scope
            .upvalues
            .iter()
            .map(|upvalue| String::from_utf8_lossy(&resolution[upvalue.var].name).into())
            .collect();
        let mut function = Function::new(line_defined, upvalues, names, self.caps);
        function.running_name = scope
            .running
            .map(|var| String::from_utf8_lossy(&resolution[var].name).into());
        function.line = self.line(close);
        function.span = span;
        function.open_block(BlockKind::Plain);
        self.functions.push(function);
        // PUC-Rio brings the parameters into scope once it has read the `)` after them.
        self.after = close;
        for &var in &scope.params {
            let variable = &resolution[var];
            self.f()
                .activate(Some(var), &variable.name, variable.captured)?;
        }
        let params = self.current().active;
        let varargs = match extra {
            Extra::None => Varargs::None,
            Extra::Chunk => Varargs::Chunk,
            Extra::Unnamed => {
                self.f().activate(None, b"(vararg table)", false)?;
                Varargs::Unnamed
            }
            Extra::Named(name) => {
                let var = self
                    .declared(name)
                    .expect("a named vararg table is a variable");
                let captured = resolution[var].captured;
                Varargs::Table(self.f().activate(Some(var), &tree[name.text], captured)?)
            }
        };
        let f = self.f();
        f.set_params(params, varargs);
        let active = usize::from(f.active);
        f.reserve(active);
        if let Varargs::Table(register) = varargs {
            f.emit(Instruction::VarargPack { dst: register });
        }
        if scope.keeps_running {
            let register = f.hide();
            f.emit(Instruction::LoadSelf { dst: register });
            f.running = Some(register);
        }
        let first = f.active;
        for &var in &scope.locals {
            let variable = &resolution[var];
            self.after = variable.span.end;
            self.f()
                .activate(Some(var), &variable.name, variable.captured)?;
        }
        let f = self.f();
        let count = f.active - first;
        if count > 0 {
            f.reserve(usize::from(count));
            f.emit(Instruction::Unassign { first, count });
        }
        Ok(())
    }

    /// Opens the function body `id`, which starts on `line_defined`, and pushes the tasks that
    /// compile its statements and close it, making its closure at `span`.
    fn open_function(
        &mut self,
        id: FunctionId,
        line_defined: u32,
        span: ByteRange,
    ) -> Result<(), Stop> {
        let resolution = self.resolution;
        let tree = self.tree;
        let function = tree[id];
        let scope = resolution
            .function(id)
            .expect("the resolution has a scope for each function body");
        self.tasks.push(Task::CloseFunction { id, span });
        self.push_statements(function.body, false);
        let extra = match function.vararg {
            None => Extra::None,
            Some(Vararg::Unnamed) => Extra::Unnamed,
            Some(Vararg::Named(name)) => Extra::Named(name),
        };
        let tokens = self.lexed.tokens();
        let open = tokens.partition_point(|token| token.span.start < function.span.start);
        let close = tokens[open..]
            .iter()
            .find(|token| token.kind == TokenKind::RightParen)
            .map_or(function.span.start, |token| token.span.start);
        self.begin_function(line_defined, scope, extra, close, range(function.span))
    }

    /// Ends the function body `id`, and makes its closure in the next free register of the
    /// function around it, as PUC-Rio's `close_func` and `codeclosure` do. The function's last
    /// return takes the span of its `end`, and the closure `closure`, the span of the expression or
    /// the statement that makes it.
    ///
    /// PUC-Rio makes the closure before it joins the body's `goto` statements to their labels, so
    /// a limit the closure passes comes before an error in the body's jumps.
    fn close_function(&mut self, id: FunctionId, closure: ByteRange) -> Result<(), Stop> {
        let span = self.tree[id].span;
        let line = self.line(span.end);
        let end = self.token_span(self.last_token_start(span.end));
        let mut child = self.functions.pop().expect("a function body is open");
        child.line = line;
        child.last_line_defined = line;
        child.emit_at(Instruction::Return0, end);
        // PUC-Rio joins the body's `goto` statements once it has read the `end`.
        self.after = span.end;
        let closed = child.close_block(false);
        let closed = match child.failed.take() {
            Some(fail) => Err(Stop::Error(self.error(Stop::Fail(fail)))),
            None => closed.map_err(|error| jump_error(error, line)),
        };
        let prototype = child.finish();
        // PUC-Rio adds the prototype once it has read the `(` of the parameters.
        self.after = span.start;
        let f = self.f();
        f.line = line;
        let index = f.add_child(prototype);
        let pc = f.emit_at(
            Instruction::Closure {
                dst: 0,
                child: index,
            },
            closure,
        );
        let mut closure = Exp::new(Kind::Reloc(pc), closure);
        f.put_next(&mut closure);
        self.values.push(closure);
        closed
    }

    // Constructors.

    /// Opens a constructor of `building` at `span`: emits the instruction that makes the table or
    /// the list, whose sizes are set at its end, in the next free register.
    fn begin_constructor(&mut self, building: Building, span: ByteRange) {
        let f = self.f();
        let register = f.free;
        let pc = f.emit_at(
            match building {
                Building::Table => Instruction::NewTable {
                    dst: register,
                    array: 0,
                    hash: 0,
                },
                Building::List | Building::Tuple => Instruction::NewList {
                    dst: register,
                    capacity: 0,
                },
            },
            span,
        );
        f.reserve(1);
        let batch = batch(f.free);
        self.constructors.push(Constructor {
            building,
            span,
            pc,
            register,
            stored: 0,
            named: 0,
            pending: 0,
            item: None,
            batch,
        });
    }

    /// Compiles the field `at` of a table constructor, as PUC-Rio's `field` does: a positional
    /// value waits for the next field, and a named one is stored at once.
    fn table_field(&mut self, fields: List<TableField>, at: usize) -> Result<(), Stop> {
        let tree = self.tree;
        let list = &tree[fields];
        let field = list[at];
        let (TableField::Index { value, .. }
        | TableField::Named { value, .. }
        | TableField::Positional(value)) = field;
        self.after = tree[value].span.end;
        if at >= self.caps.items {
            return Err(Fail::TooMany(Limit::ConstructorItems).into());
        }
        self.close_item();
        if at + 1 < list.len() {
            self.tasks.push(Task::TableField { fields, at: at + 1 });
        }
        match field {
            TableField::Positional(value) => {
                self.tasks.push(Task::Positional);
                self.tasks.push(Task::Expr(value));
            }
            TableField::Named { name, value } => {
                let mut key = self.string(name.text, range(name.span));
                let constructor = self.constructor();
                constructor.named += 1;
                let register = constructor.register;
                let f = self.f();
                let saved = f.free;
                let place = f.indexed(Table::Register(register), &mut key);
                let span = from_to(range(name.span), range(tree[value].span));
                self.places.push((place, span));
                self.tasks.push(Task::TableStore { saved });
                self.tasks.push(Task::Expr(value));
            }
            TableField::Index { key, value } => {
                self.constructor().named += 1;
                let saved = self.current().free;
                let span = from_to(range(tree[key].span), range(tree[value].span));
                self.tasks.push(Task::TableKey { value, saved, span });
                self.tasks.push(Task::Expr(key));
            }
        }
        Ok(())
    }

    /// Puts the innermost constructor's waiting positional value in the next register, and stores
    /// the values in registers once there are as many as it keeps, as PUC-Rio's
    /// `closelistfield` does.
    fn close_item(&mut self) {
        let constructor = self
            .constructors
            .last_mut()
            .expect("a constructor's field is in an open constructor");
        let Some(mut item) = constructor.item.take() else {
            return;
        };
        let f = self
            .functions
            .last_mut()
            .expect("code is generated in a function");
        f.put_next(&mut item);
        if constructor.pending >= constructor.batch {
            let count = u8::try_from(constructor.pending).unwrap_or(u8::MAX);
            store_pending(f, constructor, count);
        }
    }

    /// Ends the innermost constructor, as PUC-Rio's `lastlistfield` and `luaK_settablesize` do:
    /// stores the values left, every value of a last call or `...` included, and sets the sizes
    /// that the table or the list starts with.
    fn constructor_end(&mut self) {
        let mut constructor = self.constructors.pop().expect("a constructor is open");
        let f = self
            .functions
            .last_mut()
            .expect("code is generated in a function");
        if constructor.pending > 0 {
            let item = constructor.item.take();
            match item.as_ref().and_then(Exp::multiple) {
                Some(multiple) => {
                    f.keep(multiple, 0);
                    store_pending(f, &mut constructor, 0);
                    // The number of values the last gives isn't known.
                    constructor.stored -= 1;
                }
                None => {
                    if let Some(mut item) = item {
                        f.put_next(&mut item);
                    }
                    let count = u8::try_from(constructor.pending).unwrap_or(u8::MAX);
                    store_pending(f, &mut constructor, count);
                }
            }
        }
        let register = constructor.register;
        f.set(
            constructor.pc,
            match constructor.building {
                Building::Table => Instruction::NewTable {
                    dst: register,
                    array: u8::try_from(constructor.stored).unwrap_or(u8::MAX),
                    hash: u8::try_from(constructor.named).unwrap_or(u8::MAX),
                },
                Building::List | Building::Tuple => Instruction::NewList {
                    dst: register,
                    capacity: u16::try_from(constructor.stored).unwrap_or(u16::MAX),
                },
            },
        );
        if constructor.building == Building::Tuple {
            f.emit_at(Instruction::Tuple { list: register }, constructor.span);
        }
        self.values
            .push(Exp::new(Kind::Fixed(register), constructor.span));
    }

    // f-strings.

    /// Compiles an f-string, or a field's format spec, at `span`, whose parts are `parts`: a
    /// constant string if it holds only text, and otherwise its parts in registers from the next
    /// free one, which one `JOIN` joins into the first.
    fn fstring(&mut self, parts: List<FStringPart>, span: ByteRange) {
        let tree = self.tree;
        if let Some(text) = fold::text_only(tree, parts) {
            self.values.push(Exp::new(Kind::Const(text), span));
            return;
        }
        let base = self.current().free;
        self.fstrings.push(FString {
            span,
            base,
            count: 0,
            batch: batch(base) + 1,
            text: Vec::new(),
        });
        self.tasks.push(Task::FStringEnd);
        self.tasks.push(Task::FStringPart { parts, at: 0 });
    }

    /// Compiles the part `at` of an f-string: text waits to join the text after it, and a field
    /// puts that text in a register, then its own value.
    fn fstring_part(&mut self, parts: List<FStringPart>, at: usize) {
        let tree = self.tree;
        let list = &tree[parts];
        if at + 1 < list.len() {
            self.tasks.push(Task::FStringPart { parts, at: at + 1 });
        }
        match list[at] {
            FStringPart::Text(text) => self.fstring_state().text.extend_from_slice(&tree[text]),
            FStringPart::Field(field) => {
                if let Some(text) = field.expr_text {
                    let state = self.fstring_state();
                    state.text.extend_from_slice(&tree[text]);
                    state.text.push(b'=');
                }
                self.flush_text();
                self.make_room();
                let followed = list[at + 1..]
                    .iter()
                    .any(|part| matches!(part, FStringPart::Field(_)));
                self.tasks.push(Task::FStringField { field, followed });
                self.tasks.push(Task::Expr(field.expr));
            }
        }
    }

    /// Joins the innermost f-string's parts in registers into its first, if it has as many as it
    /// keeps there, so the next part has room.
    fn make_room(&mut self) {
        let state = self
            .fstrings
            .last_mut()
            .expect("an f-string's part is in an open f-string");
        if state.count >= state.batch {
            let f = self
                .functions
                .last_mut()
                .expect("code is generated in a function");
            f.emit_at(
                Instruction::Join {
                    first: state.base,
                    count: u8::try_from(state.count).unwrap_or(u8::MAX),
                },
                state.span,
            );
            f.free = state.base + 1;
            state.count = 1;
        }
    }

    /// Puts the text the innermost f-string has read since its last part in the next register,
    /// as a string constant, if there is any.
    fn flush_text(&mut self) {
        let text = std::mem::take(&mut self.fstring_state().text);
        if text.is_empty() {
            return;
        }
        self.make_room();
        let span = self.fstring_state().span;
        let mut part = Exp::new(Kind::Const(Constant::String(text.into_boxed_slice())), span);
        self.f().put_next(&mut part);
        self.fstring_state().count += 1;
    }

    /// Puts the value on top of the f-string's field `field` in its register, then writes it as
    /// the field asks: with `!r`, which `=` alone implies, through `REPR`, and with a spec
    /// through `FORMAT`, after `tostring` for `!s`. A field with neither is written by a `JOIN` of
    /// its register alone when another field of the f-string follows it, `followed`, so that each
    /// field becomes text before the next is evaluated (ADR-0061); the f-string's own `JOIN`
    /// writes the last.
    fn fstring_field(&mut self, field: FStringField, followed: bool) {
        let mut value = self.pop();
        let span = value.span;
        let f = self.f();
        let register = f.put_next(&mut value);
        let repr = field.conversion == Some(Conversion::Repr)
            || (field.expr_text.is_some() && field.conversion.is_none() && field.spec.is_none());
        if repr {
            f.emit_at(
                Instruction::Repr {
                    dst: register,
                    src: register,
                },
                span,
            );
        }
        if followed && !repr && field.spec.is_none() {
            f.emit_at(
                Instruction::Join {
                    first: register,
                    count: 1,
                },
                span,
            );
        }
        if let Some(spec) = field.spec {
            if field.conversion == Some(Conversion::Str) {
                f.emit_at(
                    Instruction::Join {
                        first: register,
                        count: 1,
                    },
                    span,
                );
            }
            self.tasks.push(Task::FStringFormat { register, span });
            self.tasks.push(Task::FString { parts: spec, span });
        }
        self.fstring_state().count += 1;
    }
}

#[cfg(test)]
mod tests {
    use lunaferra_syntax::{Limits, Origin, SourceId, lex, parse};

    use super::*;
    use crate::resolve::resolve;

    /// Compiles `source` within the limits `caps`, and returns its error as `load` writes it.
    fn message(source: &str, caps: Caps) -> (ErrorKind, String) {
        let bytes = source.as_bytes();
        let lexed = lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).unwrap();
        let tree = CompactTree::build(
            bytes,
            &lexed,
            &parse(bytes, &lexed).expect("the source reads within the budget"),
        )
        .unwrap();
        let resolution = resolve(bytes, &lexed, &tree, crate::TopLevel::Locals).unwrap();
        let error = generate_with(bytes, &lexed, &tree, &resolution, caps).unwrap_err();
        let message = format!("input:{}: {error}", error.line);
        (error.kind, message)
    }

    #[test]
    fn a_function_with_more_constants_than_its_cap_is_an_error() {
        let caps = Caps {
            constants: 3,
            ..Caps::DEFAULT
        };
        let (kind, message) = message("local x = 1.5\nreturn 2.5, 3.5,\n4.5, 5.5", caps);
        assert_eq!(
            kind,
            ErrorKind::TooMany {
                limit: Limit::Constants,
                line_defined: 0
            }
        );
        assert_eq!(
            message,
            "input:3: too many constants (limit is 16777216) in main function near '5.5'"
        );
    }

    #[test]
    fn a_function_with_more_children_than_its_cap_is_an_error() {
        let caps = Caps {
            children: 1,
            ..Caps::DEFAULT
        };
        let (_, message) = message("local f = function() end\nlocal g = function() end", caps);
        assert_eq!(
            message,
            "input:2: too many functions (limit is 65536) in main function near '('"
        );
    }

    #[test]
    fn a_jump_past_its_cap_is_a_control_structure_too_long() {
        let caps = Caps {
            jump: 2,
            ..Caps::DEFAULT
        };
        let (kind, message) = message("local a = ...\nreturn a and a + a + a + a", caps);
        assert_eq!(kind, ErrorKind::ControlStructureTooLong);
        assert_eq!(message, "input:2: control structure too long near <eof>");
    }

    #[test]
    fn a_goto_past_its_cap_is_too_long_near_the_token_after_its_function() {
        let caps = Caps {
            jump: 2,
            ..Caps::DEFAULT
        };
        // The label is last in the chunk, so the jump goes past the three locals to it.
        let (kind, chunk) = message("goto a\nlocal b = 1\nlocal c = 2\nlocal d = 3\n::a::", caps);
        assert_eq!(kind, ErrorKind::ControlStructureTooLong);
        assert_eq!(chunk, "input:5: control structure too long near <eof>");
        let (_, function) = message(
            "local f = function()\ngoto a\nlocal b = 1\nlocal c = 2\nlocal d = 3\n::a::\nend\nreturn f",
            caps,
        );
        assert_eq!(
            function,
            "input:8: control structure too long near 'return'"
        );
    }

    #[test]
    fn a_jump_back_past_its_cap_is_too_long_near_the_end_of_its_loop() {
        let caps = Caps {
            jump: 2,
            ..Caps::DEFAULT
        };
        let (kind, message) = message(
            "local a = ...\nwhile a do\na = 1\na = 2\na = 3\nend\nreturn a",
            caps,
        );
        assert_eq!(kind, ErrorKind::ControlStructureTooLong);
        assert_eq!(message, "input:6: control structure too long near 'end'");
    }

    #[test]
    fn a_table_constructor_with_more_fields_than_its_cap_is_an_error() {
        let caps = Caps {
            items: 2,
            ..Caps::DEFAULT
        };
        let (_, message) = message("return {1, x = 2,\n3, 4}", caps);
        assert_eq!(
            message,
            "input:2: too many items in a constructor (limit is 16777216) in main function \
             near ','"
        );
    }
}
