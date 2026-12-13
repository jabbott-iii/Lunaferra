# Lunaferra

Lunaferra is a virtual machine with a just-in-time (JIT) compiler for a language derived from Lua
5.5, with Python's operators and indexes that start at 0, written in Rust with no third-party code,
for Rust programs that embed a scripting language. It frees memory deterministically, by reference
counting and a loop collector that runs at points the program fixes, and adds optional types,
classes, compound assignment, and a strict mode. It also ships a type checker, a linter, a
formatter, a security scanner, a language server, and a debugger.
[`docs/00-overview.md`](docs/00-overview.md) gives the goals, and
[`docs/roadmap.md`](docs/roadmap.md) the plan.

The rules in `.claude/rules/` govern all work here: code, tests, dependencies, documents, prose, and
commits. Read the rule for each kind of file you touch.

## Status

Design and the first test tools: the documents in `docs/` exist, and the Cargo workspace has every
crate of the crate map in `docs/01-architecture.md`, at version 0.1.0. Each crate holds only its
crate docs, except `lunaferra-syntax`, which holds source IDs, spans, and line maps (M1.1), the
lexer (M1.2), the parser's events, the lossless tree built from them, and typed views of its nodes (M1.3),
the parser, which reads every statement (M1.4) and every expression, with Python's operators and
their precedence (M1.5), the parser's recovery after each syntax error, with the diagnostic
type that every tool reports and a `P` code for each kind of syntax error (M1.6), the compact
tree for the compiler, built from the same events as the lossless tree (M1.7), the limits on a
source's size and nesting depth (M1.8), a budget of 176 bytes of memory for each byte that
reading a source takes (M1.11), and the count of that memory against a budget of bytes in
`Limits`, by a fixed charge for each element of each list that the lexer, the parser, and the
compact tree's builder fill, which refuses a source with `Error::OverBudget` before a charge would
pass it (M3.24);
`lunaferra-bytecode`, which holds the instruction set, each instruction packed in a 32-bit word,
and the function prototypes that hold the code (M2.1), and precompiled chunks in Lunaferra's own
format, whose reader counts what it allocates against 64 bytes for each byte of the chunk, and the
verifier, which the reader runs on every chunk (M3.12);
`lunaferra-math`, which holds sine, cosine, tangent, their inverses, the exponential, the
logarithms in every base, and float powers, each within one unit in the last place of the exact
value and with the same bits on every target, from IEEE 754's exact operations only (M2.19);
`lunaferra-vm`, which holds the heap's arenas of counted slots, the generational handles that name
them, the freeing loop that walks their dying lists without recursion, and the count of bytes by
fixed charges (M2.2), the values, the strings, with one copy of each short string, and each
state's hash seed, which keys a SipHash-1-3 of Lunaferra's own (M2.3), and the tables, with an
array part for keys 0 to n − 1, a hash part laid out as PUC-Rio Lua 5.5.1's, `#` and `next` as
PUC-Rio's, and a work unit for each probe step past the first (M2.4), and the interpreter, with
frames, calls, returns, multiple results, varargs, named vararg tables, proper tail calls,
closures that share the cells of the locals they capture, both `for` loops, and native functions
(M2.8), and the operators, with Python's results on numbers and PUC-Rio's messages for the errors
Lua 5.5 shares, the tests of truth by Python's rule, `in`, `is`, numbers written as PUC-Rio writes
them, and f-strings (M2.9), and
metatables, a table's own or its type's, the
metamethods the VM reads, each Lua one called in a frame of its own, `__contains` and `__bool`
among them, finalizers at safe points and when a state is dropped, whose errors go as warnings to
the host's sink, and weak tables, whose `__mode` takes effect at `setmetatable` (M2.10), and the
deterministic loop collector: candidates recorded when a decrement leaves a count above 0, trial
deletion with the ephemeron rule, weak tables swept at each collection, the finalizers a collection
queues, §2.5.4's rule for finalized objects in weak tables, the schedule by allocation count, the
operations behind `collectgarbage`'s options, and the collection log (M2.17), and lists, tuples,
and sets: their arenas and charges, indexes from `-#c` to `#c - 1`, `#`, `in`, `==`, and the
orderings, which call the metamethods of their elements, `+`, `*`, the set operators, tuples
hashed by value as keys, the types' shared metatables, the generic `for` over their values, and
their place in the loop collector and weak tables (M2.18), and errors as values and protected
calls: runtime errors that keep their kind, with the chunk and line and the variable PUC-Rio's
message names, found by a symbolic execution of the bytecode, error values, the protected calls a
native function hands the VM, as `pcall` does, which run as frames of its one loop with
their message handlers, and `__close` with the error's value when an error leaves a block (M2.11),
and coroutines: threads that `resume`, `yield`, and `close` switch the one loop between, with
PUC-Rio's errors for a yield across a plain call, a finalizer, a message handler, or the `__close`
calls of an error, and plain calls, in which a native function calls a function and goes on with
its results (M2.12), and object IDs, which the text of a table, a function, or a thread shows,
the load of source text through the parser and the compiler, the registry, the output sink, and
the operations of a native function's call that the base library needs (M2.13), and each runtime
error's span, the value at fault's or else the failing expression's, and the hints it works out
when an error leaves the script (M2.20), and native functions that run a Rust closure (M3.1),
and userdata: a host's Rust value with a metatable of its own and user values, in the loop
collector, weak tables, and finalizers (M3.26), and the limits a host sets: a memory limit checked
before each allocation, which runs one loop collection before it stops a script, and an
instruction limit for each call from the host that counts work units and finalizers too, whose
errors no protected call catches and after which no `__close`, message handler, or finalizer runs,
the finalizers waiting then held for the next collection, and the source length (M3.2), and
the finite limits a new heap starts with, 256 MB of memory, 1,000,000,000 instructions for each
call, and 16 MB of source, `Limits::none()`, and errors that name the setting that raises each
limit (M3.20), and
native functions that hold Lua values, which the heap counts and the loop collector follows, and
`Heap::spend`, `Heap::work_left`, and `Heap::make_room`, with which a native function counts its
work and makes room for its memory before it starts (M3.3), and the text of a float as C's
`printf` writes it, with every digit exact, Python's format specification mini-language for an
f-string field's spec, `__format`, `NativeCall::format`, each field written when it is evaluated,
and object IDs for strings, lists, tuples, and sets, which `%p` writes (M3.4), and
`NativeCall::set_index`, `length`, `less_than`, `equal`, and `can_push`, which store, measure, and
compare as the instructions do, calling metamethods by plain calls, and `Heap::pivot_bits`, random
bits for `table.sort` from the state's seed (M3.6), and the text of a list, a tuple, or a set, with
`...` where a collection holds itself, and the heap functions that change lists and sets in place
and combine sets (M3.15), and `Heap::make_seed`, seeds for `math.random` from a keyed hash of the
state's seed (M3.7), and the main thread's thread value, `NativeCall::resume_wrapped`, which
resumes a coroutine as a function of `coroutine.wrap` does, and `is_yieldable` (M3.8), and
`Vm::resume_coroutine` and `Vm::close_coroutine`, which resume and close a coroutine as calls from
the host, the first able to pause it between two instructions when the call's instruction budget
runs out (M3.22), and `Clock`, the clock a host gives a state with `Vm::set_clock`, which native
functions read with `NativeCall::clock`, `SystemClock`, the standard library's, and the fixed seed
0 that `Heap::new` takes on `wasm32-unknown-unknown` (M3.16), and the error sink and the input
source, which `io.stderr` and `io.stdin` reach, `Clock::zone`, the local time `Zone`, UTC by
default, and `Error::Exit`, which `os.exit` raises and no protected call catches (M3.9), and
`Error::ModuleNotFound`, `NativeCall::error_leaves_script`, and `NativeCall::did_you_mean`, with
which a native function raises an error with a hint of its own when the error leaves the script
(M3.23), and what the `debug` library reads and changes: each thread's list of native functions'
calls in progress, `NativeCall::stack_levels`, which reads a thread's levels as PUC-Rio's
`lua_getstack` numbers them, with the host as the main thread's last level, a level's `Info`, its
locals from 0 and its name, the upvalues of a function, from 0, `Heap::upvalue_id`, an integer ID
from the object IDs' counter, `Heap::join_upvalues`, and hooks on calls, returns, lines, and
counts, which belong to a thread and run as plain calls within the call's limits (M3.11), and
`Vm::load_binary` and `Vm::dump`, which read and write precompiled chunks, and
`Vm::set_binary_chunks`, which lets the standard library use them, with a missing line shown as
`-1` (M3.12), and `Vm::load_text_with`, which compiles source text with a `TopLevel` (M3.19);
`lunaferra-stdlib`, which holds the base library: every base function of Lua 5.5 but `dofile` and
`loadfile`, which M3.9 built with `io`, with PUC-Rio's results and argument errors, `select` and
`ipairs` counting from 0, and no argument converted between strings and numbers (M2.13), and `set`,
built ahead of M3.15 (M2.14), which M3.15 moved to the `set` library, and `argument_error`, public
for any native function (M3.1), and `load`, which stops a reader at the source length (M3.2), and
the string library: `string.byte` through `string.upper`, with positions from 0 and ranges that stop
before their end, the pattern functions of §6.4.1, a metatable that makes them methods of every
string, the work each counts against the instruction limit, and `gsub`, which refuses numbers
(M3.3), and `string.format`, with each conversion of PUC-Rio's, every NaN as `nan`, and `%p` as an
object ID, and the base function `format` (M3.4), and `string.pack`, `string.packsize`, and
`string.unpack`, with every format option of §6.4.2, `unpack`'s positions from 0, and the sizes,
alignment, and byte order PUC-Rio has on x86-64 Linux on every target (M3.5), and the table library:
`table.concat` through `table.sort`, with positions that are PUC-Rio's minus 1, so that a negative
one names a negative key, reads, writes, and lengths through metamethods, a length that must be an
integer, a work unit for each element each function touches, and PUC-Rio's quicksort, with its
random pivots from the state's seed (M3.6), and the `list`, `tuple`, and `set` libraries: tables
that build a collection when called and hold Python's methods, which each type's shared metatable
makes methods of its values, with positions from 0, a stable merge sort, errors that don't write the
missing value, and a work unit for each element each function touches, and `string.join`, and
`ipairs`, `pairs`, and `rawlen` of a list or a tuple (M3.15), and the `math` library, with its float
functions from `lunaferra-math`, PUC-Rio's xoshiro256** with its first seed from the state's seed,
and `random`'s ranges from 0 that stop before their end, and the `utf8` library, with Lua 5.5's
`lax`, byte positions from 0, `offset`'s characters counted from 0, and a work unit for each byte
each function touches (M3.7), and the `coroutine` library: every function of §6.2 on the VM's
threads, with the main thread as a thread value of its own, and `wrap`'s errors raised with its
caller's position once the coroutine is closed (M3.8), and the `io` library under the file access
policies of `FileAccess`, with the standard files through the host's sinks and input source, file
handles shown by their IDs, and `dofile` and `loadfile`, and the `os` library, with its time
functions for `Os::Time`, local time from the clock's zone, and the rest of §6.9 for `Os::All`,
whose files follow the same policy and whose `os.exit` raises the VM's exit error (M3.9), and
`Os::System`, the rest of §6.9 without the time functions (M3.13), and
the `package` library and `require`, with the preload searcher and a Lua searcher that opens files
through the host's `Loader`, which `FileAccess` implements under its policy, the path
`./?.lua;./?/init.lua`, `package.searchpath`, and `package.loadlib`, which loads no library
(M3.10), and the host's modules, which `add_module` and `add_source_module` add and `require`
finds first, in a cache no script reaches, and `open_require`, which gives a state without
`package` a `require` that finds them alone (M3.23), and the `debug` library: every function of
§6.10, with locals, upvalues, and user values from 0, `debug.upvalueid`'s integer IDs,
`debug.debug`'s commands read from the input source, PUC-Rio's `getinfo` tables, and PUC-Rio's
tracebacks, which count a work unit for each level they read and each byte they write (M3.11),
and `string.dump`, and the precompiled chunks that `load`, `loadfile`, `dofile`, and `require`
read, only when the host grants them (M3.12);
`lunaferra`, which holds the embedding API: the minimal API, `Lua`, whose states have the base,
string, table, `list`, `tuple`, `set`, `math`, `utf8`, and `coroutine` libraries and the time
functions of `os`, its options,
output and warning sinks, and collection log, chunks of source text that `exec` runs and `eval`
converts the result of through `FromLua`, and its errors, and the conformance runner in its tests,
which runs every conformance and extension script through it, and the numeric `for` property test
(M2.14), a runtime error's location and hint in `RuntimeError` (M2.20), `Chunk::args`, the values a
chunk gets as `...` (M2.15), and handles to tables, functions, lists, tuples, sets, and threads,
checked against their state, `IntoLua` and `FromLua`, with `Vec`, `HashSet`, and `HashMap`, Rust
functions and their `Context`, the globals and the registry, `Lua::collect` and the loop collector's
options, and errors with their kinds (M3.1), and `UserData`, which makes a Rust type a userdata type
with methods, fields, and metamethods, and `UserDataRef`, which borrows a userdata's Rust value and
reads and writes its user values (M3.26), and `Api`, which describes the functions, constants,
modules, and userdata types a host gives scripts, with their docs, parameter names, and types,
`Lua::install`, which installs one in a state, and `TypeInfo` and `TypeInfoMulti`, supertraits of
the conversion traits, which give each Rust type its Lunaferra type (M3.21), and `Limits`,
`Options::limits`, `Lua::set_limits`, and `Error::Limit`, with the hostile sandbox tests (M3.2),
and `Yield`, which a Rust function returns to suspend the coroutine that called it, and
`Lua::spawn`, which makes a `Task` that the host runs with `Task::resume` until it yields, returns,
or fails, each resume ending with a `Poll`, and that `Task::pause_on_limit` makes pause at its
instruction budget and go on in the next resume, and closes when it is dropped (M3.22), and
`Options::clock` and `Lua::clock`, with a `SystemClock`, made as the state is, for a state whose
host gives no clock, except on `wasm32-unknown-unknown`, where it has none (M3.16), and
`Options::file_access`, the policy of every function that names a file,
`Lua::set_error_sink` and `Lua::set_input_source`, `Error::Exit`, and the hostile tests of
paths that leave a directory and of `os.exit` (M3.9), and `Loader`, which opens the files of
`package` and `require`, with the hostile tests of modules outside a directory (M3.10),
and `Lua::add_module` and `Lua::add_source_module`, which add modules that the `require` of every
state finds, and whose `module 'x' not found` reaches the host with the kind `ModuleNotFound` and
a hint (M3.23), and the `debug` library a host grants (M3.11), and `ChunkMode`, which lets
`Chunk::mode` read a host's chunk as binary (M3.12), and `Libraries`, the set of flags with which a
host grants each library, `SAFE` by default and `ALL` for every library, `Options::libraries`, and
`Options::loader`, which gives `package` a loader of its own, with the hostile tests of the names a
`SAFE` state and each flag give, of two states that share nothing, and of output that holds no
address (M3.13), and `Options::default()`'s finite limits, `Options::trusted()`, which grants
every library and every file and sets no limits, and `Limits::none()`, with the hostile tests of a
default state that stops an endless loop and a growing table and of a trusted state that runs past
each default limit (M3.20), and `Chunk::env`, which gives a chunk a table of the host's as its
`_ENV`, and `Chunk::top_level`, which makes the names a chunk's main function assigns globals
(M3.19);
`lunaferra-compiler`, which holds name resolution: each name as a local, an upvalue, a global, a
constant, or the running function, function-wide locals with the reads that must check them,
`global` and `nonlocal` declarations, upvalues in PUC-Rio's order, and self-recursion without an
upvalue, with PUC-Rio's errors for an assignment to a `<const>` variable and for too many upvalues
(M2.5); and the code generator, whose `compile` emits each function's prototype with every
expression and the statements that store values, registers allocated in PUC-Rio's order, constant
folding, and PUC-Rio's errors for the limits on registers, local variables, returns, and multiple
results (M2.6), and the statements that control flow, `goto`, labels, `break`, and `<close>`
variables, with PUC-Rio's errors for labels and `goto` statements (M2.7), and the span of each
instruction (M2.20), and a `JOIN` after each f-string field that another field follows, so that
each field is written when it is evaluated (M3.4), and the lines each function starts and ends on
and the name of a running closure that `SELF` loads, which `debug.getinfo` gives (M3.11), and
`resolve_with` and `compile_with`, whose `TopLevel::Globals` makes the names that a chunk's main
function assigns globals, for the interactive prompt (M3.19);
`lunaferra-cli`, which holds the `lunaferra` binary and its `parse` command, which reports a file's
syntax errors with the source line and carets and prints its lossless tree with `--tree` (M1.10),
and its `run` command, which runs a script as PUC-Rio's `lua` runs one, with `arg` and `...` set
the same way and warnings on with `-W`, with the conformance runner's binary pass in its tests
(M2.15), and prints a runtime error with its source line, carets under the expression at fault,
and its hint (M2.21), and gives a script every file, the whole `os` library, and the process's
standard streams, and exits with the status of `os.exit` (M3.9), and gives it `package` and
`require` with every file as its loader (M3.10), and `debug` (M3.11), and precompiled chunks,
and runs a script that is one (M3.12), and makes its state with `Options::trusted()` (M3.20),
and runs the code of `LUNAFERRA_INIT`, `-e`, and the modules of `-l` before the script, in
`lua`'s order, reads the script's `...` back from `arg`, and with `--sandbox` makes its state with
`Options::default()` and reads every chunk as text (M3.14), and without a command, the interactive
prompt, on a terminal or with `-i`, which writes the value of each expression as `!r` writes it,
continues a chunk after `...`, keeps the names each chunk's top level assigns in a table of the
session, and shows each error with the line of the chunk it points into, and otherwise standard
input run as a script (M3.19);
`lunaferra-testkit`, which holds the seeded random generator and the property-test runner (M0.2)
and the generator of valid programs (M1.9); `lunaferra-fuzz`, the fuzzer, with its two fixture
targets (M0.4), the `lexer` and `parser` targets, which also run generated programs (M1.9), of
which `parser` also resolves the names of each valid input (M2.5) and compiles it (M2.6), and the
`compiler` target, which checks the code of each input that compiles by the verifier's rules, and
that the VM loads exactly the inputs that compile (M2.16), and runs the verifier on it (M3.12), and the `interpreter` target, which
runs each input with the base, string, table, `list`, `tuple`, `set`, `math`, `utf8`, `coroutine`,
and `debug` libraries, the time functions of `os`, and `io` and `package` with no file access,
under a memory limit and an instruction limit (M3.25, M3.3, M3.6, M3.15, M3.7, M3.8, M3.9,
M3.10, M3.11), and the `chunk` target, which reads mutated precompiled chunks, checks their round
trip, and runs each that the verifier accepts (M3.12); and
`xtask`, which holds `cargo xtask coverage` (M0.3), `cargo xtask fuzz` (M0.4),
`cargo xtask record` (M0.5), and `cargo xtask test --target <triple>`, which runs the tests
natively, on Android through `adb`, in the iOS simulator through `xcrun simctl spawn`, and in a
headless browser through `lunaferra-webtest`, the web harness's module, which runs the conformance
and extension scripts but the three that open files, the saved fuzz inputs, and the stored
collection logs, and reports through repeated calls of its `main` (M3.17, whose iOS runner hasn't
yet run on a Mac).
`tests/conformance/` holds 22 scripts, `hello.lua`, `lexer.lua`, `syntax_errors.lua`,
`length.lua`, `arithmetic.lua`, `tostring.lua`, `metamethods.lua`, `gc.lua`, `errors.lua`,
`base.lua`, `string.lua`, `patterns.lua`, `string_format.lua`, `pack.lua`, `table.lua`, `math.lua`,
`utf8.lua`, `coroutine.lua`, `io.lua`, `os.lua`, `require.lua`, and `debug.lua`, with the modules
of `require.lua` in `require/`, and their Lua 5.5 twins with the twins' recorded `.out` files and a
copy of `require/`, and the stored collection logs of all 22 in `tests/conformance/logs/`,
and `tests/extensions/` holds `operators.lua`, `truth.lua`, `metamethods.lua`, `collections.lua`,
`object_ids.lua`, `positions.lua`, `format.lua`, `files.lua`, `package.lua`, `debug.lua`,
`chunks.lua`, `gc/finalizers.lua`,
`gc/weak.lua`, `gc/order.lua`, and `gc/resurrected.lua` with their written `.out` files.
`.github/workflows/ci.yml` runs a CI job
for each automated check and a fuzz job on every pull request, and each job must pass before a
merge to `main` (M0.6). `.github/workflows/release.yml` publishes the 19 crates that the crate map
marks for crates.io when a tag `v<version>` is pushed, and `make release VERSION=v<version>`
pushes the tag; version 0.1.0 only reserves their names (ADR-0052). M3.17 waits for its check on a
Mac, and M3.18 for M3.17, so the next task is M14.9, the TOML parser.

## Read before working

| Area | Read first |
| :- | :- |
| Anything | [`docs/00-overview.md`](docs/00-overview.md), [`docs/01-architecture.md`](docs/01-architecture.md), and the task in [`docs/roadmap.md`](docs/roadmap.md) |
| A decision, or a change to one | [`docs/decisions.md`](docs/decisions.md) |
| Dependencies, `Cargo.toml`, workflows | [`docs/02-dependency-policy.md`](docs/02-dependency-policy.md) and `.claude/rules/dependencies.md` |
| A new target or platform-specific code | [`docs/03-platforms.md`](docs/03-platforms.md) |
| Tests, fuzzing, coverage, CI | [`docs/04-quality.md`](docs/04-quality.md) and `.claude/rules/testing.md` |
| Releases, versions, the `Makefile`, and `.github/workflows/release.yml` | [`docs/05-release.md`](docs/05-release.md), and ADR-0052 in [`docs/decisions.md`](docs/decisions.md) |
| The language: syntax, semantics, operators, indexes, and extensions | [`docs/specs/language.md`](docs/specs/language.md), which says where it differs from the [Lua 5.5 Reference Manual](https://www.lua.org/manual/5.5/) |
| Memory, reference counting, the loop collector, `__gc`, weak tables | [`docs/specs/memory.md`](docs/specs/memory.md) |
| Libraries a host grants, limits, untrusted input | [`docs/specs/sandbox.md`](docs/specs/sandbox.md) |
| Diagnostics, codes, and `[lints]` and `[tools]` in `Lunaferra.toml` | [`docs/specs/diagnostics.md`](docs/specs/diagnostics.md) |
| Packages, which will be called craters (ADR-0040), modules, `require` across packages, `Lunaferra.toml`, `Lunaferra.lock`, `config.toml`, versions, and fetching with Git | [`docs/specs/package.md`](docs/specs/package.md) |
| `crates/syntax` | [`docs/specs/syntax.md`](docs/specs/syntax.md) |
| `crates/bytecode` | [`docs/specs/bytecode.md`](docs/specs/bytecode.md) |
| `crates/math` | [`docs/specs/math.md`](docs/specs/math.md) and [`docs/03-platforms.md`](docs/03-platforms.md) |
| `crates/compiler` | [`docs/specs/compiler.md`](docs/specs/compiler.md) |
| `crates/vm` | [`docs/specs/vm.md`](docs/specs/vm.md) and [`docs/specs/memory.md`](docs/specs/memory.md) |
| `crates/jit`, or any `unsafe` | [`docs/specs/jit.md`](docs/specs/jit.md), and ADR-0013 in [`docs/decisions.md`](docs/decisions.md) |
| `crates/stdlib` | [`docs/specs/stdlib.md`](docs/specs/stdlib.md) |
| `crates/lunaferra` | [`docs/specs/lunaferra.md`](docs/specs/lunaferra.md) |
| `crates/analysis` | [`docs/specs/analysis.md`](docs/specs/analysis.md) |
| `crates/types` | [`docs/specs/types.md`](docs/specs/types.md) |
| `crates/lint` | [`docs/specs/lint.md`](docs/specs/lint.md) |
| `crates/fmt` | [`docs/specs/fmt.md`](docs/specs/fmt.md) |
| `crates/sast` | [`docs/specs/sast.md`](docs/specs/sast.md) |
| `crates/json` | [`docs/specs/json.md`](docs/specs/json.md) |
| `crates/toml` | [`docs/specs/toml.md`](docs/specs/toml.md) |
| `crates/package` | [`docs/specs/package.md`](docs/specs/package.md) |
| `crates/lsp` | [`docs/specs/lsp.md`](docs/specs/lsp.md) |
| `crates/dap` | [`docs/specs/dap.md`](docs/specs/dap.md) |
| `crates/cli` | [`docs/specs/cli.md`](docs/specs/cli.md) |
| `crates/testkit`, `fuzz/`, `xtask/` | [`docs/04-quality.md`](docs/04-quality.md#the-projects-own-test-tools) |
| Lunaferra scripts and their Lua 5.5 twins in `tests/` and `benches/` | [`docs/04-quality.md`](docs/04-quality.md#conformance-scripts) |
| Documents, prose, commits | `.claude/rules/roadmap-and-docs.md`, `.claude/rules/writing.md`, and `.claude/rules/commits.md` |

## Definition of done

A task is done when every step below passes.

1. The task's `Accept` results hold, and its `Verify` commands pass.
2. The check commands of `.claude/rules/rust.md` pass:

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
   ```

3. `cargo xtask coverage` reports 100% of lines and regions, and the steps in "Before finishing" in
   `.claude/rules/testing.md` find no weakened test.
4. `cargo tree --workspace --edges normal,build,dev --target all --prefix none` lists only
   Lunaferra's own crates, and the steps in "Before finishing" in `.claude/rules/dependencies.md`
   pass.
5. Every document the change affects is updated in the same change, as "Documentation" in
   [`CONTRIBUTING.md`](CONTRIBUTING.md#documentation) lists, and the steps in "Before finishing" in
   `.claude/rules/roadmap-and-docs.md` pass.
6. The steps in "Before finishing" in `.claude/rules/writing.md` pass for every changed text.
7. The reply ends with a commit message for each commit, as `.claude/rules/commits.md` describes.
