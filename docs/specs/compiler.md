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

For PUC-Rio's errors, the line is the one PUC-Rio Lua 5.5.1 names: `luaK_semerror` names the line
where the last token its parser used ends, which is the name, not the `=` after it; a limit names
the line of the token after the name. The wording of Lunaferra's own two errors follows PUC-Rio's,
such as `label 'x' already defined on line N` (the owner's choice, 2026-11-30, over Python's
`no binding for nonlocal 'x' found`). The compiler reports the error that comes first in the
source, as PUC-Rio does. Strict mode's undeclared-variable errors come in M4.6.

## Registers and expressions

Registers are allocated in a stack discipline: locals take the lowest free registers in order, and
temporaries sit above them and are released at the end of each expression. A function may use
at most 255 registers; more raises `function or expression needs too many registers`, as in
PUC-Rio. Constant folding evaluates arithmetic and bitwise operations on numeric constants at
compile time, and `+` on string constants, except where the operation would raise an error at run
time: division by zero, a negative shift count, a float in a bitwise operation, or a string with a
number ([`language.md`](language.md#meanings)). `<const>` locals with constant values are folded
too.

A chained comparison such as `a < b < c` evaluates each middle operand once into a register and
jumps past the rest of the chain at the first comparison that is false. A condition, in an `if`, a
loop, `and`, `or`, `not`, or a conditional expression, compiles to a test of truth as
[`language.md`](language.md#truth-adr-0025) defines it. An f-string compiles its text and its
fields' values in order into consecutive registers, formatting a field with a spec or `!r` as it
goes, then one `JOIN` instruction that writes every part and joins them, so a long f-string makes
one string instead of one per part ([`bytecode.md`](bytecode.md#f-strings)). A list literal
compiles as a table constructor does, with one instruction that creates it and one that appends
each batch of values from registers; a tuple literal builds a list the same way, then turns it
into a tuple ([`bytecode.md`](bytecode.md#constructors)). A conditional expression
`x if c else y` compiles to a test of `c` and two branches that each write the same register.

## Statements

Each statement in §3.3 of the manual compiles as PUC-Rio's does, including `goto` and labels with
Lua 5.5's rules on jumping into a local's scope, generic `for` with its closing value, and `<close>`
variables, which run `__close` on every exit from their block. The numeric `for`, with integer and
float loops, stops before its end ([`language.md`](language.md#indexes-and-ranges-adr-0023)).
Compound assignment evaluates the target's parts once
([`language.md`](language.md#compound-assignment-adr-0023)).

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

## Tests

- Invariants 1 and 2: the conformance runner verifies and compiles each script twice. Until it
  runs (M2.14), `crates/compiler/tests/resolve.rs` resolves sources twice and compares the
  resolutions, and the `parser` fuzz target does the same for each input with a compact tree.
- Invariant 3: `crates/compiler/tests/resolve.rs` inspects the upvalues of recursive, reassigned,
  and mutually recursive functions, which the code generator copies into each prototype
  (M2.6–M2.7).
- Invariant 4: a property test evaluates generated constant expressions both folded and at run
  time, including `math.mininteger // -1`, `1 // 0`, `2 ** 63`, `-1 >> 1`, and `1 << -1`.
- Invariant 5: `tests/conformance/compile_errors.lua` loads each error case with `load` and prints
  the message (M2.14). Until then, `crates/compiler/tests/errors.rs` and
  `crates/compiler/tests/hostile_names.rs` check each message and line against the ones PUC-Rio
  Lua 5.5.1 printed for the same sources on 2026-11-30.
- Invariant 6: `crates/compiler/tests/resolve.rs` checks the reads after each kind of statement
  that `if`, loops, labels, `return`, and closures affect.
- Invariant 7: `crates/compiler/tests/hostile_names.rs` resolves each construct nested as deep as
  the parser accepts, on the test's own thread and on one with a 256 KB stack.
- The scoping property of [`language.md`](language.md#tests) (its invariant 8):
  `crates/compiler/tests/scoping.rs` generates 2,000 programs of nested functions, assignments,
  locals, blocks, and declarations, and checks each assignment against a model of the scoping
  rules written apart from the compiler.
