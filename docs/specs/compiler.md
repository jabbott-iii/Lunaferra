# Subsystem: `lunaferra-compiler`

`lunaferra-compiler` turns the compact tree from `lunaferra-syntax` into a `Prototype` in
`lunaferra-bytecode`'s format. It resolves every name as a local, an upvalue, or a global under Lua
5.5's `global` rules; applies strict mode where it is on (ADR-0008, proposed: `--!strict` or a host
option); compiles self-recursion without an upvalue, so it makes no loop for the collector to find
(ADR-0018: reference counting plus a deterministic loop collector); folds constants; and allocates
registers. It reports compile errors in PUC-Rio's wording. It lands in M2.5–M2.7: name resolution
in M2.5, and the code generator, with registers, expressions, constant folding, and statements, in
M2.6–M2.7. Compound assignment, classes, and strict mode land in M4.

## Why a separate compiler pass

PUC-Rio Lua parses and emits code in one pass, with no tree. Lunaferra compiles from a tree because
the parser is shared with the tools (ADR-0009), and because some decisions need the whole
function first: whether a local function is ever reassigned, which locals a closure captures, and
which constants are never written. The cost is the compact tree's memory during `load`, which
the parser's benchmarks measure.

## Name resolution

Names resolve by the rules of [`language.md`](language.md#scoping-adr-0025) (ADR-0025: locals by
default, for the whole function; ADR-0026 and ADR-0044, the rules for declarations and
self-recursion that name resolution settled, give the details). Each name resolves, from the
innermost scope out, to:

- a block-scoped local or a function-wide local of the current function, which lives in a register;
- a local of an enclosing function, which becomes an upvalue;
- a `<const>` local whose value is a constant, which takes no register, as PUC-Rio's compile-time
  constants take none;
- the running function, for a self-recursive function's name inside its own body
  ([Self-recursion](#self-recursion));
- a global, which compiles to an access to the `_ENV` upvalue, as §2.2 of the manual describes.

Built in M2.5 as described here, as `resolve` in `lunaferra-compiler`, which the code generator of
M2.6 and M2.7 reads:

```rust
pub fn resolve(source: &[u8], lexed: &Lexed, tree: &CompactTree) -> Result<Resolution, Error>;

impl Resolution {
    pub fn chunk(&self) -> &FunctionScope;
    pub fn function(&self, id: FunctionId) -> Option<&FunctionScope>;
    pub fn functions(&self) -> &[(FunctionId, FunctionScope)];   // in the order of the source
    pub fn meaning(&self, offset: u32) -> Option<Meaning>;     // the name whose token starts there
    pub fn variables(&self) -> &[Variable];                    // `_ENV` first
}
impl Index<VarId> for Resolution { type Output = Variable; }

pub struct FunctionScope { pub locals: Vec<VarId>, pub upvalues: Vec<Upvalue> }   // non_exhaustive
pub struct Upvalue { pub var: VarId, pub source: UpvalueSource }
pub enum UpvalueSource { Host, Local, Upvalue(u8), Running }

pub enum Meaning { Bound(Binding), Global { env: Binding } }
pub enum Binding { Variable(Place), Constant(VarId), Running }
pub struct Place { pub var: VarId, pub slot: Slot, pub check: bool }
pub enum Slot { Register, Upvalue(u8) }

pub struct Variable {                                    // non_exhaustive
    pub name: Box<[u8]>,
    pub kind: VariableKind,
    pub function: Option<FunctionRef>,                   // `None` for `_ENV`
    pub span: Span,
    pub captured: bool,                                  // a closure captures it
}
pub enum VariableKind {                                  // non_exhaustive
    Environment, Parameter, VarargTable, Local(Option<Attrib>), Constant(ExprId),
    LocalFunction, ForControl, ForVariable, FunctionWide,
}
pub enum FunctionRef { Chunk, Body(FunctionId) }
```

`resolve` takes the source and its tokens as well as the compact tree, because PUC-Rio's limit
errors quote the token after the name at fault, which the tree doesn't keep (the owner's choice,
2026-11-30, over keeping the token's offset in each assignment target of the tree).

Built in M3.19 for the interactive prompt of [`cli.md`](cli.md#the-interactive-prompt-adr-0033)
(ADR-0033: names a line assigns persist at the prompt): `resolve_with` and `compile_with` take a
`TopLevel` as well, and `resolve` and `compile` call them with `TopLevel::Locals`.

```rust
pub enum TopLevel { Locals, Globals }   // `Locals` is the default
pub fn resolve_with(source: &[u8], lexed: &Lexed, tree: &CompactTree, top_level: TopLevel)
    -> Result<Resolution, Error>;
pub fn compile_with(source: &[u8], lexed: &Lexed, tree: &CompactTree, top_level: TopLevel)
    -> Result<Prototype, Error>;
```

With `TopLevel::Globals`, each name the main function assigns that no declaration covers is a
global, as if `global *` covered the main function's top level, so `x = 1` stores `_ENV.x`. A
`local` in scope still names the local, a `global` or `nonlocal` declaration in the chunk keeps its
meaning and its errors, and every function inside the chunk keeps locals by default, so `y = 2` in
a function's body makes `y` a local of that function. The user chose this option on 2026-12-11,
over `global *` in each chunk the prompt compiles, which would also make the names its functions
assign global.

A method, such as `function t:m(a)`, has a parameter named `self` before its own, as PUC-Rio's
`body` makes one. The resolver declares it where the method's `(` is; it has no token, so the
resolution gives it no meaning of its own, but each use of `self` in the body names it.

Resolution works in two passes. The first walks each function once, in the order of the source.
Before it walks a function's statements, it scans them for the names the function assigns and its
`global` and `nonlocal` declarations, so it knows each function-wide local and each declaration
before the first use. The walk then records each name as a variable or a global, with the locals
in scope where it appears. The second pass decides which functions are self-recursive, which
depends on every assignment to their names, and numbers each function's upvalues in the order the
function first names them, which is PUC-Rio Lua 5.5.1's order. The main chunk's one upvalue is
`_ENV`, from the host. A `local _ENV` changes where the globals in its scope are found. An
assignment to `_ENV` makes it a function-wide local, through which every global in the function
is found, checked where it may be unassigned; `nonlocal _ENV` makes the assignment change the
chunk's `_ENV` instead.

Neither the walk nor the scan recurses. Each keeps a stack of tasks: a statement, an expression, or
a step that ends a block, a loop, a path of an `if`, or a function. So a chunk nested to the
parser's limit of 197 levels resolves on a thread with a 256 KB stack, as ADR-0028 asks of the
compiler, where walking the blocks and functions by recursion took 1.8–7 KB of a debug build's
stack for each level. Each function also keeps what each name it has looked up means in the
functions around it, which can't change while the walk is inside it, so a name used many times
deep in nested functions is looked up through them once, as PUC-Rio finds it among the function's
upvalues after the first time.

### Reads of function-wide locals

A function-wide local starts out unassigned. A read that some path reaches before any assignment to
the local gets `check`, and the code generator follows it with `CHECKASSIGNED`, which raises
`local 'x' read before assignment`; a read that every path reaches after an assignment gets none.
The resolver works out which by definite assignment, the set of locals that every path to a point
has assigned:

- An assignment adds its locals after its values, which are read first. A function statement adds
  its name once the function is made.
- After an `if` statement, the set holds what every path through it assigned, the path that takes
  no branch included. A path that ends in `return`, `break`, or `goto` doesn't count, and code that
  no path reaches needs no check.
- A loop's body may run no times, so what it assigns isn't assigned after it. A `repeat` loop's
  body runs at least once, so what it assigns is assigned after it, unless a `break` may leave the
  body early.
- A label sets the set back to what was assigned when its block began, because a `goto` that
  reaches it is in the block, after its start.
- A closure's body starts with what was assigned where the closure is made, because a local, once
  assigned, never becomes unassigned. A closure assigned to a variable, by `function f()` or
  `f = function() ... end`, sees that variable assigned, because nothing can call it before the
  assignment.

This is conservative: a call that runs a closure that assigns the local, through `nonlocal`, adds
nothing, so such a local is checked where it needn't be, never the other way.

### Compile errors

| Message | Line | Where it comes from |
| :- | :- | :- |
| `attempt to assign to const variable 'x'` | The name assigned | PUC-Rio, for a `<const>` or `<close>` local, a loop's control variable, a named vararg table, or a global under `global <const>` |
| `_ENV is global when accessing variable 'x'` | The global's name, or the `=` of a `global` declaration's values | PUC-Rio, where `global _ENV` makes `_ENV` a global |
| `too many upvalues (limit is 255) in function at line N near 'x'` | The token after the name, which the message is near | PUC-Rio's limit, at the 256th upvalue of a function |
| `no enclosing variable for nonlocal 'x'` | The declaration | Lunaferra's own |
| `global 'x' declared after its use on line N`, or `nonlocal ...` | The declaration | Lunaferra's own |
| `too many registers (limit is 255) in main function near 'x'`, or `in function at line N` | The token PUC-Rio's parser has read next | PUC-Rio's limit, at the 256th register a function needs at once |
| `too many local variables (limit is 200) in ...` | The same | PUC-Rio's limit, at the 201st register that locals hold at once, function-wide locals and a vararg function's `...` included |
| `too many returns (limit is 255) in ...` | The same | PUC-Rio's limit, at a `return` of 255 values or more |
| `too many multiple results (limit is 255) in ...` | The same | PUC-Rio's limit, at a call or `...` asked for 255 values or more |
| `control structure too long near 'x'` | The same | PUC-Rio's limit, at a jump past 8,388,607 instructions ahead or 8,388,608 back; Lunaferra's own, in PUC-Rio's words, at a loop body past 65,534 instructions, or 65,533 for a generic `for` |
| `too many constants (limit is 16777216) in ...` | The same | Lunaferra's own limit, which `LOADKX` sets, in PUC-Rio's words |
| `too many functions (limit is 65536) in ...` | The same | Lunaferra's own limit, which `CLOSURE` sets, in PUC-Rio's words |
| `too many items in a constructor (limit is 16777216) in ...` | The same | Lunaferra's own limit, which `SETLIST` sets, in PUC-Rio's words |
| `label 'x' already defined on line N` | The last `::` or `;` of the run of labels that holds the label | PUC-Rio, for a label where another of its name is visible |
| `no visible label 'x' for <goto> at line N` | The `end` of the `goto`'s function, or the chunk's last token | PUC-Rio, for a `goto` whose label is in no block around it |
| `<goto x> at line N jumps into the scope of 'y'` | The last token of the block that holds the label: the token before its `end`, `else`, or `elseif`, the end of a `repeat` loop's condition, a function's `end`, or the chunk's last token | PUC-Rio, for a `goto` to a label in the scope of a local declared after the `goto` |
| `break outside a loop at line N` | The same as a `goto` with no visible label | PUC-Rio Lua 5.4's, for a `break` that no loop holds, which only a tree built without the parser's error has |

For PUC-Rio's errors, the line is the one PUC-Rio Lua 5.5.1 names: `luaK_semerror` names the line
where the last token its parser used ends, which is the name, not the `=` after it; a limit names
the line of the token after the name. The wording of Lunaferra's own two errors follows PUC-Rio's,
such as `label 'x' already defined on line N` (the owner's choice, 2026-11-30, over Python's
`no binding for nonlocal 'x' found`). The compiler reports the error that comes first in the
source, as PUC-Rio does, with one exception: it resolves every name before it generates any code,
so a resolution error later in the source comes before a limit the code passes earlier. Strict
mode's undeclared-variable errors come in M4.6.

A limit's error is near the token PUC-Rio's parser would read next where it meets the limit: for
the 256th argument of a call, the token after the comma that ends it; for a `return` or a
declaration, the token after the statement; for the parameters, the `)`. A function's function-wide
locals are Lunaferra's own, and the 201st local's error is near the token after the name of its
first assignment. `in main function` names the main chunk, and `in function at line N` a function
by the line PUC-Rio counts it from: its `function` keyword in a function statement, and its `(`
otherwise.

## Registers and expressions

Built in M2.6 as described here, as `compile` in `lunaferra-compiler`:

```rust
pub fn compile(source: &[u8], lexed: &Lexed, tree: &CompactTree) -> Result<Prototype, Error>;
```

`compile` resolves the chunk's names, then generates each function's prototype. It takes the same
three inputs as `resolve`, and leaves each prototype's `debug.source` empty for the caller to set,
because nothing in them names the chunk. It compiles every expression and statement: M2.6 built the
expressions and the statements that only evaluate and store values, and M2.7 the statements that
control flow and `<close>` variables ([Statements](#statements)), and with them removed the compile
error that marked those until then (ADR-0045: a partial `compile` in M2.6, folding checked by an
evaluator in the test, and joins folded up to 40 bytes).

### How code is generated

PUC-Rio's parser emits code as it reads, and keeps each expression's value in a descriptor, an
`expdesc`, until it knows where the value must go: a constant, a local's register, an instruction
whose destination is still open, or a comparison whose jumps are still open. The code generator
does the same with the compact tree, and ports `lcode.c`'s operations on descriptors, so it emits
the instructions PUC-Rio Lua 5.5.1 emits for the code Lunaferra shares with Lua 5.5, in the same
registers, apart from these differences:

- A constant operand is always on the right, so `1 + a` loads the 1 into a register where PUC-Rio
  swaps the operands, because `+` doesn't commute on strings or metamethods
  ([`bytecode.md`](bytecode.md#operators)). Any constant can be the right operand of an
  arithmetic instruction, so `s + "!"` is an `ADDK`.
- A value stored is always in a register, so `t.x = 1` loads the 1 first.
- Only an integer is an immediate operand, from -128 to 127, because the instructions keep no flag
  that says an immediate came from a float.
- A list of jumps, which PUC-Rio links through the `JMP` instructions' offsets and joins by walking
  the first to its end, is joined by walking both lists at once, so the 100,000 `and`s of
  `a and a and ...` take time in proportion to their number, not to its square. Every jump in a
  list is patched alike, so the order of the list doesn't matter.
- A label is found by its name in a map of the labels in scope, whose names differ, where PUC-Rio
  searches them all, so 100,000 labels and 100,000 `goto` statements take time in proportion to
  their number, not to its square.

The code generator doesn't recurse. It keeps a stack of tasks, each a step of a statement or an
expression, and a stack of the descriptors the steps leave, as the resolver keeps its stack of
tasks. A chain of 100,000 additions, fields, calls, or `and`s, each the left operand of the next,
compiles with no more of the call stack than one, and so does a source nested to the parser's limit
of 197 levels, on a thread with a 256 KB stack.

### Registers

Registers are allocated in a stack discipline: locals take the lowest free registers in order, and
temporaries sit above them and are freed as each expression's value goes where it belongs, and at
the end of each statement. A function's registers start with:

1. its named parameters, a method's `self` first;
2. the register of its `...`: a function with a named `...` keeps its table there, which
   `VARARGPACK` fills before anything else runs, and a function with `...` alone keeps a register
   that no code uses, as PUC-Rio Lua 5.5.1 keeps its `(vararg table)` register, so the two take the
   same registers and meet the same limits. The main chunk keeps none, as in PUC-Rio;
3. the register of the running closure, if a closure nested in the function takes it as an
   upvalue ([Self-recursion](#self-recursion));
4. its function-wide locals, in the order of their first assignments, which `UNASSIGN` marks
   unassigned before anything else runs.

Block locals follow, each in the register after the locals in scope, from the instruction after
its declaration's code. A `do` block whose locals a closure captures ends with a `CLOSE` of its
first register, as PUC-Rio's `leaveblock` emits one. A function may use at most 255 registers, and
its locals may hold at most 200 at once; the running closure's register isn't a local and doesn't
count toward the 200.

A table constructor stores its positional values, and a list or a tuple literal appends its values,
in batches whose size PUC-Rio's `maxtostore` picks from the registers left free: a fifth of them,
10, or 1. `NEWTABLE` asks for the number of positional values and the number of named fields, and
`NEWLIST` for the number of values, each at most what its operand holds: 255 for `NEWTABLE`'s and
65,535 for `NEWLIST`'s. An f-string joins its parts in batches of the same size plus one, the first
part each time being the string the batch before joined, so a long f-string never needs more
registers than a short one; one that fits in a batch makes its string with one `JOIN`
([`bytecode.md`](bytecode.md#f-strings)).

### Expressions

A chained comparison such as `a < b < c` compiles as `a < b and b < c` would, except that `b` is
evaluated once: a middle operand that isn't a constant goes to a register before the comparison
that reads it first, and stays for the next. When the comparison frees a register below it, a
`MOVE` takes the middle operand down to the lowest free register, so a chain of any length needs
two registers at most. The chain jumps past the rest at the first comparison that is false.

A condition, in `and`, `or`, `not`, a conditional expression, an `if`, or a loop, compiles to a
test of truth as [`language.md`](language.md#truth-adr-0025) defines it. In an `if` or a loop,
`nil` is tested as `false`, as PUC-Rio's `cond` does, and a constant that is true needs no test. A conditional expression `x if c else y` tests `c`, then puts `x` or `y` in the same
register. A comparison used as a value jumps over an `LFALSESKIP` to a `LOADTRUE`. `x is c` for a
constant `c` compiles as `x == c`, to `EQK` or `EQI`, because a constant is never a table, a
userdata, or a collection, on which the two differ.

An f-string puts its parts in consecutive registers, from left to right: each stretch of text, the
text of a field's `=` included, as one string constant, and each field's value, through `REPR` for
`!r`, which `=` with no conversion or spec implies, and through `FORMAT` for a spec, after a
`JOIN` of the value alone for `!s`, which makes it its `tostring`. A spec with fields of its own is
an f-string of its own, in the register after the value's. An f-string with no field is the string
constant of its text.

Since M3.4, each plain field, one with no `!r` and no spec, that another field follows gets a
`JOIN` of its register alone after its value, so it becomes its text before the next field is
evaluated, as Python writes each field when it is evaluated (ADR-0061). The last field needs none:
the f-string's `JOIN` writes it next, with nothing evaluated between. A field with `!r` or a spec
is already text after its `REPR` or `FORMAT`. So `f"{a} {b}"` compiles to `JOIN` of `a`'s register,
then the text and `b`, then the `JOIN` of all three.

### Constant folding

An operation on constants is evaluated at compile time where it gives the value the VM computes
when it runs, as PUC-Rio's `constfolding` does, with the meanings of
[`language.md`](language.md#meanings):

- The arithmetic and bitwise operators and unary `-`, `+`, and `~` fold on numbers. `#` never
  folds, as in PUC-Rio.
- An operation that raises an error at run time doesn't fold: division by zero with `/`, `//`, or
  `%`, a float in a bitwise operation, a negative shift count, and an operator on a string and a
  number or on any value it doesn't take.
- A float result that is a NaN or a zero doesn't fold, as in PUC-Rio: a NaN's sign depends on the
  processor, and a zero's sign would be lost by the `LOADF` that loads it.
- A float `**` folds like any other float operation, an infinite result included, because no pair
  of numbers makes `**` raise an error (ADR-0047: `**` keeps the results of IEEE 754). So
  `0 ** -1` folds to `inf`, as PUC-Rio's `constfolding` folds `0^-1`.
- `+` on two strings folds when the result is 40 bytes or fewer, the length of a short string that
  the VM interns (ADR-0045), so folding costs at most 40 bytes for each `+`, however `<const>`
  locals combine.
- `not` folds on any constant, to `true` or `false` by truth, as PUC-Rio's `codenot` does.
- `c and x` is `x` when `c` is a constant that is true, and `c or x` is `x` when `c` is one that is
  false, as PUC-Rio's `luaK_goiftrue` and `luaK_goiffalse` need no test for such a `c`. Any other
  `and` or `or`, a comparison, and a conditional expression are never constants.

A `<const>` local whose value folds to a constant is a compile-time constant: it takes no register,
its uses load its value, and no closure captures it, as PUC-Rio's `luaK_exp2const` makes a local
whose value its parser folded one. The resolver decides which locals these are, with the same
rules, so the locals and upvalues it gives match the code the generator emits.

### Self-recursion

A self-recursive function's name inside its own body is the running closure, which `SELF` loads,
so the function needs no upvalue for its own name and its closure holds no reference to itself
([`memory.md`](memory.md#recursion-without-a-loop)). A closure nested in such a function that names
it gets it from an upvalue whose source is the running closure of the function around it. An
upvalue taken from a register stays open on that register until the function returns, so a
register reused for other values would change what the closure sees. The function around it
therefore keeps its running closure, loaded with `SELF` before anything else runs, in a register of
its own for the whole call, and each such closure captures that register.

Since M3.11, a function whose code has a `SELF` records its own name in `DebugInfo::running_name`,
so that an error message and `debug.getinfo` name the running closure as PUC-Rio Lua 5.5.1 names
the upvalue it reads in its place: `upvalue 'f'` (ADR-0072: the `debug` library).

### Lines

Each instruction takes the line that PUC-Rio's gives the same instruction: the line where the last
token its parser read ends. An operator's instruction takes its operator's line, a call its `(`'s,
a unary operator its own, a closure the line of its `end`, and the store of a function statement
the line of its `function` keyword, as PUC-Rio's `luaK_fixline` gives them. A function's last
return is on the line of its `end`, and the main chunk's on the line of its last token. A test
of an `if` or a loop is on the line where its condition ends; a jump past the rest of an `if`,
the jump back of a `while`, and a block's `CLOSE` are on the line of the last token before the
`else`, `elseif`, or `end`; a `FORPREP` or `TFORPREP` is on the line of its `do`; and a
`FORLOOP` is on the line of its `for`, and a `TFORCALL` and a `TFORLOOP` on the line of their
loop's first value.

Since M3.11, each prototype also records the lines its function starts and ends on, as PUC-Rio's
parser sets `linedefined` and `lastlinedefined`: the line of `function` and the line of its `end`,
and 0 for both in the main chunk. `debug.getinfo` gives them.

### Spans

Built in M2.20, as ADR-0029 (runtime errors with their source line, a caret, and a hint) decided:
each word of code also takes a span, the byte offsets in the source of the code it comes from,
which the VM gives a runtime error so that a caret can point inside a line (ADR-0056: an error
points at the value at fault). The code generator emits much of an expression's code late, once it
knows where the value must go, so each expression's descriptor holds the expression's span, and the
code that settles the value takes that span whenever it is emitted.

- A read takes the span of what it reads: `a`, then `a.b`, for `a.b`; `t[i]` for an index; a
  literal for its constant; `...` itself; and a name for the check of a function-wide local.
- An operator takes the whole operation, such as `a.b + c`, `-t`, or `not b`. Each comparison of a
  chain takes its own span, from its left operand to its right one, and the chain's value the
  whole chain's.
- A test and its jump take the span of what they test, so a test that replaces a `not` takes the
  `not`'s.
- A call takes the whole call, `pirnt("hi")`, and a `SELF` the object and the method's name,
  `obj:draw`.
- A store takes its target: `t.x` in `t.x = 1`, a function statement's name, such as `m.a.b`, and
  a table constructor's field, such as `name = value` or `[k] = v`.
- A closure takes the function expression or the whole function statement, a constructor its
  brackets and what they hold, and an f-string the whole literal; a field's conversion and format,
  and the `JOIN` that writes a plain field another field follows, take the field's expression.
- A loop's own instructions take its header, from `for` to the end of its last value: `FORPREP`,
  `FORLOOP`, `TFORPREP`, `TFORCALL`, `TFORLOOP`, and the default step of a numeric loop. A
  `<close>` variable's `TBC` takes its name. A `goto`, a `break`, a `return`, and the `LOADNIL` that
  adjusts a statement's values take the statement.
- A jump past the rest of an `if`, the jump back of a `while`, and a block's `CLOSE` take the token
  that ends the block: `elseif`, `else`, or `end`. A function's last return takes its `end`, and
  the main chunk's the empty span at the end of the source. The code that starts a function takes
  the function, from its `(`, and the main chunk's the whole source.

A span counts 8 bytes in a prototype's memory charge, as the table of charges in
[`memory.md`](memory.md#charges-and-growth) has said since M2.8, before any span was recorded.

### Limits

The code generator keeps each operand within the reach that
[`bytecode.md`](bytecode.md#limits-that-the-operands-set) gives it: a constant past the 256th goes
to a register before a `B` or `C` operand would name it, and one past the 65,536th loads with
`LOADKX`; a name for `CHECKASSIGNED` or `CHECKGLOBAL` past the 65,535th constant is the operand 0,
which names `?`. Where a source needs more than an operand reaches, it is a compile error
([Compile errors](#compile-errors)). PUC-Rio raises each error the moment its code passes the limit;
Lunaferra's builder of a function records the first and goes on with operands in range, and the
generator reports it once the step that passed it ends, near the token that step had reached.

## Statements

Each statement in §3.3 of the manual compiles as PUC-Rio's does, including `goto` and labels with
Lua 5.5's rules on jumping into a local's scope, generic `for` with its closing value, and `<close>`
variables, which run `__close` on every exit from their block. The numeric `for`, with integer and
float loops, stops before its end ([`language.md`](language.md#indexes-and-ranges-adr-0023)); its
code is the same as for Lua's numeric `for`, and the VM's `FORPREP` counts the passes of the
half-open range. Compound assignment evaluates the target's parts once
([`language.md`](language.md#compound-assignment-adr-0023)).

Built in M2.7 as described here, apart from compound assignment, which M4.2 builds.

### Blocks

Each `do` block, each body of an `if` branch or a loop, and each function's body is a block, as in
PUC-Rio's `enterblock` and `leaveblock`. A block whose local a closure captures, or which holds a
`<close>` variable, ends with a `CLOSE` of its first register, unless it is a function's body,
whose return closes them. A loop has a block of its own around its body, which a `break` leaves:
a `while` loop's holds its body's block; a `repeat` loop's holds the block of its body and its
condition, which sees the body's locals; and a `for` loop's holds the registers of its state, the
block of its variables, and its body's block.

- `if` tests each condition in turn, and a branch whose condition is false jumps to the next. Each
  branch before another ends with a jump past the rest, and all of them land after the statement.
- `while` tests its condition before each pass and ends its body with a jump back to the test.
- `repeat` tests its condition after each pass and jumps back while it is false. When a closure
  captures a local of the body, a pass that repeats closes it with a `CLOSE` before it jumps back,
  and the end of the body's block closes it on the way out.
- A `<close>` variable is marked with `TBC` once its `local` statement has its values, and in its
  block, and every block inside it, a `return` makes no tail call: `return f()` is a `CALL` and a
  `RETURN`, because the variable must close after `f` returns.

### `for` loops

The loops take PUC-Rio Lua 5.5.1's registers, as [`bytecode.md`](bytecode.md#loops) lays them
out. A numeric `for` puts its start, its stop, and its step in three registers, a step of 1 when it
has none, and its variable takes the register of the step once its `FORPREP` has run. Its `FORPREP`
jumps past its `FORLOOP` when the loop makes no pass, and its `FORLOOP` jumps back to the body's
first instruction while the loop makes another. A generic `for` adjusts its values to four, as a
`local` statement adjusts its values to its names: the iterator, its state, the control value, and
the closing value, which is a `<close>` variable, so the loop's block ends with a `CLOSE` of them
and its body makes no tail call. Its `TFORPREP` swaps the last two and jumps to its `TFORCALL`, and
its variables take the registers from the fourth on, the first of them the control value. Its
`TFORCALL` calls the iterator in the three registers from its first variable's, so the frame holds
them, and its `TFORLOOP` jumps back while the first variable isn't `nil`.

The registers of a loop's state are locals named `(for state)` in the debug information, as in
PUC-Rio. A loop's instructions jump with a 16-bit operand, so a numeric loop's body may be at most
65,534 instructions long and a generic loop's 65,533; a longer one is `control structure too long`,
near its `end`.

### Labels, `goto`, and `break`

A label is visible in its block and the blocks inside it, in its own function, and a label may not
have the name of another visible where it is. A `goto` jumps to the visible label of its name, and
may not jump into the scope of a local, unless the label is last in its block, with nothing after
it but other labels and `;`, where the block's locals are out of scope. A `repeat` loop's
condition is in its body's scope, so a label there is never last. A `break` is a `goto` to a label
after its innermost loop. The rules and the errors are PUC-Rio Lua 5.5.1's, with one difference:
a `global` declaration covers its whole function (ADR-0044: the rules for declarations and
self-recursion that name resolution settled), so a `goto` past one enters no scope, where
PUC-Rio's error names the global.

The checks come where PUC-Rio's parser makes them, which sets the line of each error:

- PUC-Rio reads a run of labels, and the `;` after each, before it checks any of them, then
  checks and puts them from the last to the first. So `::x::` on line 1 and `::x::` on line 2 give
  `label 'x' already defined on line 2`: the second label is put first, and the error is on line 2,
  where the run's last token is.
- A `goto` is joined to its label when the block that holds the label ends, so its error is on the
  line of the block's last token, as the table of [Compile errors](#compile-errors) gives it. A
  `goto` whose label no block around it holds is an error when its function ends.

Each `goto` and `break` emits a `JMP` followed by a `CLOSE` that never runs. When the jump leaves
a block that ends with a `CLOSE`, over that `CLOSE`, or leaves the scope of a local of such a
block by jumping back, the two trade places, so the `CLOSE` closes the registers from the label's
first free one up before the `JMP` runs, as PUC-Rio's `closegoto` does. The `CLOSE` that never runs names register 0, so a
function with a `goto` or a `break` has a frame of at least one register.

## Type hints

Where an annotation gives a local or parameter a primitive type, such as `integer` or
`{number}`, the compiler records a hint in the prototype, so the JIT can guard on that type first.
Hints never change what the bytecode does.

## Invariants

1. Every prototype it emits passes the bytecode verifier.
2. Compiling the same source twice gives the same bytes.
3. A self-recursive local function that isn't reassigned has no upvalue for its own name.
4. Folding a constant gives the value the VM would compute, or isn't done.
5. Every compile error in code Lunaferra shares with Lua 5.5, Lunaferra reports with PUC-Rio
   Lua 5.5.1's message and line.
6. A read of a function-wide local is checked unless every path to it assigns the local first.
7. Compiling takes the same amount of call stack however deeply the source nests.
8. Each word of code has a span, and each span lies inside the source.

## Tests

- Invariants 1 and 2: `crates/compiler/tests/generate.rs` compiles each of its sources, and each
  script in `tests/conformance/`, twice, compares the prototypes, runs the verifier on each, and
  checks that a precompiled chunk carries each unchanged, which M3.12 added. It also checks each
  against the verifier's rules itself: every register within the frame, every `LOADK`
  constant, upvalue, and child there, every `EXTRA` word after the instruction that takes it,
  every jump within the code and never onto an `EXTRA` word, each loop's instructions jumping to
  each other, a return at the end, and one line for each word. `crates/compiler/tests/resolve.rs`
  resolves sources twice and compares the resolutions, and the `parser` fuzz target resolves and
  compiles each input with a compact tree twice. The `compiler` fuzz target, in
  `fuzz/src/compiler.rs`, checks the prototypes of each input that compiles against the same rules
  and a few more of the verifier's: every constant an instruction names, which is a string where it
  names a field or a variable; a `JMP` after each test; no skip past the end of the code; and the
  upvalues of each child, each from a register or an upvalue of its parent (M2.16), and since M3.12
  runs the verifier on them too. `crates/compiler/tests/chunks.rs` runs the verifier on the code
  of 1,000 programs that the generator of valid programs writes from seed 0, of which 582 compile,
  and checks that a chunk of each, full or stripped, reads back as it should.
- Invariant 3: `crates/compiler/tests/resolve.rs` inspects the upvalues of recursive, reassigned,
  and mutually recursive functions, and `crates/compiler/tests/generate.rs` the `SELF` and the
  upvalues of the prototypes compiled from them.
- Invariant 4: `crates/compiler/tests/folding.rs` generates 5,000 expressions of literals and
  compiles each twice: as written, where it folds, and with each literal in a local, where nothing
  folds. An evaluator written in the test from [`language.md`](language.md#meanings), apart from
  the folder, runs both, which must give the same value or raise the same error, and the written
  form must fold to one constant exactly where the rules above say it does (ADR-0045). The test
  also checks `math.mininteger // -1`, `1 // 0`, `2 ** 63`, `-1 >> 1`, and `1 << -1`.
  `crates/vm/tests/folding.rs` runs the same comparison through the VM's operators, on 5,000
  generated expressions, folded and unfolded (M2.9).
- Invariant 5: `tests/conformance/compile_errors.lua`, which no task has written yet, will load each
  error case with `load` and print the message, and the conformance runner of M2.14 will run it.
  Until then, `crates/compiler/tests/errors.rs` and
  `crates/compiler/tests/hostile_names.rs` check each message and line against the ones PUC-Rio
  Lua 5.5.1 printed for the same sources on 2026-11-30, and `crates/compiler/tests/generate.rs`
  checks those of the limits on registers, local variables, returns, and multiple results, in
  loops too, and of labels and `goto` statements, against the ones it printed on 2026-12-01. Unit
  tests in `generate.rs` lower the limits on constants, functions, jumps, and the fields of a
  constructor, which no test source of a few megabytes reaches, and check each error.
- Invariant 6: `crates/compiler/tests/resolve.rs` checks the reads after each kind of statement
  that `if`, loops, labels, `return`, and closures affect.
- `TopLevel`: `crates/compiler/tests/resolve.rs` checks that `TopLevel::Locals` resolves as
  `resolve` does, that `TopLevel::Globals` makes what the main function assigns global and leaves a
  local in scope, a nested function's names, and each declaration's errors as they are, and
  `crates/compiler/tests/generate.rs` lists the code the prompt's top level compiles to beside the
  code of the same source as a file.
- Invariant 7: `crates/compiler/tests/hostile_names.rs` resolves, and
  `crates/compiler/tests/generate.rs` compiles, each construct nested as deep as the parser
  accepts, statements that control flow included, on the test's own thread and on one with a
  256 KB stack, and `generate.rs` compiles chains of 100,000 operators, fields, calls, `and`s,
  `or`s, and comparisons, and 100,000 labels and `goto` statements. The tests of the `and`s and
  of the labels also check their time: 100,000 must compile within 64 times the time of 6,250,
  where linear time takes about 16 times and quadratic time 256.
- Invariant 8: `check_spans` in `crates/compiler/tests/generate.rs` checks the spans of every
  prototype the file compiles, the conformance scripts' included, and four tests there list the
  span of each instruction of sources that hold each kind of expression and statement. The
  `compiler` fuzz target checks the spans of every prototype it compiles, and the span of every
  compile error.
- The scoping property of [`language.md`](language.md#tests) (its invariant 8):
  `crates/compiler/tests/scoping.rs` generates 2,000 programs of nested functions, assignments,
  locals, blocks, and declarations, and checks each assignment against a model of the scoping
  rules written apart from the compiler.
