# Lunaferra

Lunaferra is a virtual machine with a just-in-time (JIT) compiler for a scripting language derived
from Lua 5.5, written in Rust, for Rust programs that embed one. It is designed to keep memory safe
whatever a script does, to use no third-party code, and to free memory deterministically: by
reference counting, with a loop collector that runs at points the program fixes, so every run frees
the same values in the same order.

**Status:** design and the first test tools. The design documents in [`docs/`](docs/) are
written, and the Cargo workspace has a crate for each part, at version 0.1.0, which reserves the
crates' names on crates.io: a pushed version tag publishes them, but most hold no code yet. The
parser's crate has its first seven pieces: byte spans
that mark places in source text, with line maps that turn a byte offset into a line and column,
counting lines as PUC-Rio Lua 5.5.1 does; the lexer, which splits source text into tokens, keeps
the spaces and comments around each one, and reports a malformed token with the message PUC-Rio
Lua 5.5.1 gives; the lossless syntax tree, which keeps every byte of the source and is built
from the events a parser emits, with typed views that name the parts of each node; the parser,
which reads every statement and every expression, with Python's operators and their precedence,
goes on after each syntax error, and gives the first error with the message and line PUC-Rio
Lua 5.5.1 gives where the syntax is Lua's; the compact tree that the compiler reads, built
from the same events for a source with no error, which holds each name and literal as its value
and the span of each part; the limits on reading a source, 16 MB by default and 197 levels of
nesting, PUC-Rio Lua 5.5.1's limit for `load`, and a budget for the memory that reading takes, 176
bytes for each byte of source by default, which the lexer, the parser, and the compact tree count
by a fixed charge for each element of each list they fill, refusing a source that would pass it;
and the diagnostic type that every tool reports,
with a stable code for each kind of syntax error. The command-line crate builds the `lunaferra`
binary. Its `lunaferra run` runs a script as PUC-Rio's `lua` runs one, with `arg` and `...` set the
same way and warnings on with `-W`, with every file, the process's standard streams, the
`debug` library, precompiled chunks, and no limits, and exits with the status the script gives
`os.exit`. Before the script, it runs the code of `LUNAFERRA_INIT`, then the code of each `-e` and
the module of each `-l`, as `lua` runs `LUA_INIT`, `-e`, and `-l`, and with `--sandbox` it gives
the script only the safe libraries and the default limits instead. The
script may itself be a precompiled chunk. It shows a runtime error that stops the script with its
source line, carets under the expression at fault, and its hint. Without a command, `lunaferra`
starts an interactive prompt when standard input is a terminal or `-i` asks for it: it writes the
value of each expression typed, continues a chunk that isn't finished after `...`, keeps the names
each chunk assigns at its top level for the chunks after it, and shows each error with its source
line and goes on. Otherwise it runs standard input as a script. Its `lunaferra parse` reports each
syntax error of a file with its source line and a caret under the mistake, and prints the file's
lossless syntax tree with `--tree`. The bytecode crate defines the instructions that the compiler
emits and the VM runs, each packed in a 32-bit word, and the prototypes that hold a compiled
function's code. It writes a function as a precompiled chunk in Lunaferra's own binary format and
reads one back, treating each byte as hostile: it allocates at most 64 bytes for each byte of the
chunk, and refuses a chunk unless its verifier finds that the code keeps each register inside the
function's frame, each jump inside its code, and every other rule the VM relies on. The math crate computes sine, cosine, tangent, their inverses, the exponential, the
logarithms in every base, and float powers with only the operations that IEEE 754, the
floating-point standard, defines exactly, so each result is within one unit in the last place of the
exact value and has the same bits on every target. The VM's crate has its heap: arenas that keep
objects in slots they reuse, handles that detect a freed slot, a count of the references to each
object, a loop that frees everything an object alone kept alive without recursion, and a count of
the heap's bytes by fixed charges, the same on every target. It also has the values that registers
will hold, and strings: immutable byte strings, with one copy kept of each string of 40 bytes or
fewer. Each state hashes its strings under a seed of its own, random unless the host gives one, so a
script can't choose strings that collide; on the web, whose standard library has no source of
randomness, a state given no seed takes the fixed seed 0. Its tables keep the values of the keys 0
to n − 1 in an array and the other keys in a hash part laid out as PUC-Rio Lua 5.5.1's, so that the
length operator `#` gives PUC-Rio's answer for a table with holes; each probe of a hash table past
the first counts as a unit of work, which the instruction limit will count. The VM also runs
compiled code: calls, returns, functions that take any number of arguments and return any number
of results, tail calls that run a loop of any length in the space of one call, closures that share
the locals they capture, tables, both kinds of `for` loop, and functions written in Rust. Its
operators give Python's results on numbers: integers wrap around, `//` and `%` round toward minus
infinity, and division by zero is an error. `+` joins strings, nothing converts between strings
and numbers, and truth follows Python's rule, so `0` and `""` are false. Numbers print as PUC-Rio
Lua 5.5.1 prints them, and f-strings run, writing a table, a function, or a thread as its type and
an object ID, as in `table: #1`, never an address. A field's format spec formats its value by
Python's format specification mini-language, as in `f"{x:>8.2f}"`, or by the value's `__format`,
and each field is written when it is evaluated, left to right, as in Python; a field that holds a
list, a tuple, or a set doesn't run yet. Lists, tuples, and sets run: a list
holds `nil` and has an exact length, an index outside it is an error, `in`, `==`, and the orderings
compare elements as Python does, calling their metamethods, a tuple is a key by its values, and a
`for` loop visits a collection's values. Values take
metatables, and the VM calls their metamethods, including `__contains` for `in`, `__bool` for
truth, and `__format` for a field's spec. A table marked for finalization runs its `__gc` once
its last reference goes, an error in one becomes a warning for the host, and a weak table lets go
of the tables and functions that only it holds.
A deterministic loop collector frees the tables, collections, functions, and captured
locals that only loops of references keep alive, on request or once the bytes allocated since the last
collection pass a set share of those in use. It runs the finalizers of the tables it finds, and
lets an entry of a table with weak keys keep its value only while its key lives too. Two runs with
the same hash seed collect after the same instructions and free the same objects in the same
order. A runtime error has PUC-Rio Lua 5.5.1's message, with the chunk and line it was raised at and
the variable it names, as in `attempt to index a nil value (global 'config')`, and any value can be
raised as an error. Beside the message, which a script sees unchanged, an error that reaches the
host points at the bytes of the source at fault, such as `pirnt` in `pirnt("hi")`, and may carry a
hint: the closest defined name, as in ``did you mean `print`?``, `nonlocal` for a local of an
enclosing function, `tostring` for a string added to a number, `:` for a method called with `.`, or
the length of a list indexed out of range. A protected call, which a Rust function asks the VM for, as the base library's
`pcall` does, catches an error, runs its message handler where the error was raised, and
closes the `<close>` variables the error leaves, each with the error's value. Coroutines run in
the same loop of the interpreter: a Rust function resumes, yields, or closes one, as the
`coroutine` library does, and a coroutine yields across protected calls and metamethods,
with PUC-Rio Lua 5.5.1's error for a yield where Lua 5.5 forbids one. A Rust function can also call
a Lua function and go on with its results, and keep Lua values between its calls, which the VM
counts and the loop collector follows. The VM compiles source text, as `load` needs, with
PUC-Rio Lua 5.5.1's message for its first syntax error, and loads and writes precompiled chunks,
which `load` and `string.dump` use only when the host grants them. The standard library's crate holds the base
library: Lua 5.5's base functions but `dofile` and `loadfile`, such as `print`, `pcall`, `error`,
`assert`, `load`, `tonumber`, and `tostring`, with PUC-Rio Lua 5.5.1's results and argument errors,
word for word, apart from `select` and `ipairs`, which count positions from 0, arguments that never
convert between strings and numbers, and object IDs in place of addresses, and `format`, which
formats a value as an f-string's field with that spec does. It also holds the string library's
functions from `byte` to `upper`, which every string has as methods, with PUC-Rio Lua 5.5.1's
results and errors apart from positions that count from 0 and ranges that stop before their end,
as Python's slices do, so `("Lunaferra"):sub(0, 4)` is `Luna`. The pattern functions `find`,
`match`, `gmatch`, and `gsub` match Lua 5.5's patterns, and `gsub` refuses a number as a
replacement. Each string function counts its work against the instruction limit before it does
it, so a pattern that backtracks without end stops like a loop. `string.format` writes each
conversion as PUC-Rio Lua 5.5.1 does, with every digit of a float exact, every NaN as `nan`, and
`%p` as an object ID. `pack` writes values as binary data and `unpack` reads them back, with the
sizes and byte order PUC-Rio Lua 5.5.1 has on x86-64 Linux on every target, and `packsize` gives
the length a format packs; `dump` comes in a later task. The table library's `insert`, `remove`,
`concat`, `unpack`, `move`, `pack`, `create`, and `sort` take positions from 0, read and write
through a table's metamethods, and otherwise give PUC-Rio Lua 5.5.1's results and errors, apart
from `concat`, which joins no number, and a length from `__len`, which can't be a float. `sort` is
PUC-Rio's quicksort, so equal elements end in the order PUC-Rio leaves them, but it draws its
random pivots from the state's seed, not from the clock. The `list`, `tuple`, and `set` libraries
give each collection Python's methods, such as `xs:append(v)`, `xs:sort()`, `t:count(v)`, and
`s:union(c)`, with positions from 0, and each library builds its collection when called, as
`list((1, 2))` and `set([1, 1])` do. `list.sort` keeps equal elements in their order, as Python's
does, `string.join` joins the strings of a collection, `tostring` writes a collection as
`[1, "a"]` or `set([2])`, with `...` where a collection holds itself, and `ipairs` walks a list to
its length, `nil` included. The `math` library gives PUC-Rio Lua 5.5.1's results, apart from
converting no string to a number. Its float functions come from Lunaferra's own math crate, which
gives the same bits on every target, and its random numbers from PUC-Rio's generator, xoshiro256**
(a fast generator that isn't meant for cryptography). `math.random(m, n)` stops before `n`, so
`math.randomseed(42)` followed by `math.random(1, 101)` draws what PUC-Rio's `math.random(1, 100)`
draws, and the generator's first seed comes from the state's seed. The `utf8` library counts byte
positions from 0, and `utf8.offset` counts characters from 0, so `utf8.offset(s, 1)` finds the
second character. The `coroutine` library gives PUC-Rio Lua 5.5.1's results and errors, with the
main thread as a thread value of its own, and a function that `coroutine.wrap` makes closes a
coroutine that an error ended before it raises the error with its caller's position.
The `io` library reads and writes files only under the file access policy its host grants: none,
reading or reading and writing inside one directory, or every file. Under a directory's policy, a
path that leaves the directory, through `..`, an absolute path, or a symbolic link, raises an
error. The standard files go through the host: `io.write` writes where `print` does, `io.stderr`
to an error sink, and `io.stdin` reads from a source the host gives. The `os` library gives the
time functions to every state, with local time from the host's clock, UTC by default, and the
rest of `os` to a state its host grants it. `os.exit` ends no process: it stops the script with an
error that no `pcall` catches, and the host decides what to do.
The `package` library gives `require`, which loads each module once, from a loader in
`package.preload` or from the first file that `package.path`, `./?.lua;./?/init.lua` by default,
names. A state has it when its host grants a loader, which opens those files: a file access
policy, or a type of the host's own, such as one over sources built into its binary. A module
outside a policy's directory is not found, and `package.loadlib` loads no library.
Every state has `require`. It finds the modules a host adds, each a value or source text that runs
once, before any other module, and finds only those when the host doesn't grant `package`. No
script can replace them, and a name no module answers raises `module 'x' not found`, with a hint
that names the closest module the host added, such as ``did you mean `game`?``.
The `debug` library, which a state has when its host grants it, gives tracebacks, `getinfo`, the
locals and upvalues of functions, hooks, and metatables as PUC-Rio Lua 5.5.1 gives them, with
locals, upvalues, and user values numbered from 0 and an upvalue's ID an integer. Its hooks run on
calls, returns, new lines, and counts of instructions, within the script's limits, and the main
thread's last level is the host's, which a traceback shows as `[C]: in ?`.
The embedding crate, `lunaferra`, makes a state with the libraries its host grants from an
allowlist, one flag for each: by default the base, string, table, `list`, `tuple`, `set`, `math`,
`utf8`, and `coroutine` libraries and the time functions of `os`, and `io`, the rest of `os`,
`package`, `debug`, and precompiled chunks when the host grants them, with the files a file access
policy allows. Every state has `require`, and a script reaches no library its host didn't grant.
It runs chunks of source text with the arguments the host gives them, sends what `print` writes and
each warning to closures the host sets, and gives the state's log of loop collections. A host holds a script's tables, functions, lists, tuples, sets, and
threads through handles that keep them alive, with no lifetime, and that return an error when used
after their state is gone or with another state. Values convert between Rust and Lua types, a `Vec`
to and from a list, a `HashSet` to and from a set, and a `HashMap` to and from a table among them.
Scripts call the host's Rust functions, which get their arguments converted, raise PUC-Rio's
argument errors, and can call back into the script. A Rust function can also make the script that
called it wait: the host runs a script as a task, which waits each time such a function asks and
goes on when the host resumes it, and a task can pause where its instruction budget runs out and
go on in the host's next call, printing what it would print in one run.
A host gives scripts values of its own Rust
types as userdata, with the methods, fields, and metamethods each type describes, and keeps the
Lua values such a value needs in its user values, which the loop collector sees, so a loop through
them is freed and finalized once. A host describes the functions, constants, modules, and
userdata types it gives scripts once, in an `Api`, with each one's doc comment and each function's
parameter names, and installs that description in any number of states. Each Rust type that
converts to or from a Lua value has a Lunaferra type, such as `list<integer>` for a `Vec<i64>`, so
the `Api` reads each function's parameter and result types from its Rust signature. The host reads
and writes the globals and the registry, gives a chunk a table of its own as its globals, sets the
loop collector's schedule, and runs a collection when it chooses. A host also sets a state's limits: the bytes it may hold, the instructions each
call may run, counting the work inside table and collection operations, and the longest source it
reads. A state has finite limits unless its host says otherwise: 256 MB of memory, 1,000,000,000
instructions for each call, and sources of 16 MB, and a state made with `Options::trusted()` has
every library, every file, and no limits, for a host that runs only its own scripts. A script that
passes the memory or instruction limit stops with an error that no `pcall` catches and that names
the setting that raises the limit. The memory limit runs one loop collection first, so garbage in
loops alone never stops a script. A host can give a state a clock, which the `os` library's time functions read; without
one, a state reads the system's time and counts the time since it was made as its processor time,
except on the web, where it has no clock. The compiler's crate
resolves names: it finds whether each name of a chunk is a local, a local of an enclosing function,
a global, or the running function, under Lunaferra's rule that an assignment makes a local of the
whole function unless a `global` or `nonlocal` declaration says otherwise, and which reads of such
a local must check that it is assigned. A function that calls itself needs no reference to itself,
and an assignment to a `<const>` variable gets the error PUC-Rio Lua 5.5.1 gives. The compiler
also turns every expression and statement into bytecode, `if`, the loops, `goto`, `break`, and
`<close>` variables included, with registers allocated in PUC-Rio Lua 5.5.1's order and operations
on constants worked out at compile time, records the bytes of the source that each instruction
comes from, and reports a label defined twice or a `goto` with no label it may reach with PUC-Rio
Lua 5.5.1's message. For the prompt, it can also make the names that a chunk's main function
assigns globals. The other crates
hold only their documentation, except the test tools: the test kit, which has a seeded random
generator, a property-test runner, and a generator of valid Lunaferra programs; the fuzzer, which
runs its targets on mutated and generated inputs and saves each input that makes one fail; and
`xtask`, whose `cargo xtask coverage` measures which lines and regions of code the tests run, whose
`cargo xtask fuzz` runs the fuzzer, whose `cargo xtask record` saves what PUC-Rio Lua 5.5.1
prints for the Lua 5.5 twin of each conformance script, and whose `cargo xtask test` runs the tests
on a target: natively, on an Android emulator or device, in the iOS simulator, or in a headless
browser, where a WebAssembly module of Lunaferra's own runs the conformance and extension scripts,
except the three that open files, and the saved fuzz inputs. Its iOS runner hasn't yet run on a
Mac. Five of the fuzzer's targets check
Lunaferra's code: the lexer, the parser, whose target also resolves and compiles each valid input,
the compiler, the interpreter, and the chunk reader. The compiler's target checks the bytecode of
each input that compiles against the rules of the verifier, both itself and through the verifier,
and that the VM loads exactly the inputs that compile. The chunk reader's target reads mutated
precompiled chunks, checks that each one it reads writes back the same, and runs each in the
interpreter's state, reporting each that makes the VM panic, crash, or hang. The interpreter's target runs each input with the base,
string, table, `list`, `tuple`, `set`, `math`, `utf8`, `coroutine`, and `debug` libraries, the time
functions of `os`, and `io` and `package` with no file access, under a memory limit and an
instruction limit, so that a program that loops forever stops, and reports each input that makes the
VM panic, crash, or hang, or gives an internal error. Two more targets test the fuzzer itself. The
conformance runner runs each of the 22 conformance scripts, `hello.lua`, `lexer.lua`,
`syntax_errors.lua`, `length.lua`, `arithmetic.lua`, `tostring.lua`, `metamethods.lua`, `gc.lua`,
`errors.lua`, `base.lua`, `string.lua`, `patterns.lua`, `string_format.lua`, `pack.lua`,
`table.lua`, `math.lua`, `utf8.lua`, `coroutine.lua`, `io.lua`, `os.lua`, `require.lua`, and
`debug.lua`, and the 15 extension scripts through the embedding API, twice, compares what each prints with its twin's
recorded output or its written output, and compares each conformance script's collection log with
the one stored for it. Its binary pass runs each conformance script through `lunaferra run` too. The
continuous integration (CI) workflow runs every check on each pull request, and each of its jobs
must pass before a merge. The test runners wait for a check on a Mac, and CI on every target waits
for them, so the next task in the [roadmap](docs/roadmap.md) is M14.9: the TOML parser.

## What is planned

- **A language derived from Lua 5.5:** Lua's statements, tables, and libraries, with Python's
  operators, indexes that start at 0, ranges that stop before their end, f-strings, locals by
  default, lists, tuples, and sets, and rule for which values are false, as the
  [language spec](docs/specs/language.md) defines them. Where the language keeps Lua 5.5's
  behavior, a script will print what PUC-Rio Lua 5.5.1, the reference interpreter, prints for the
  same code written in Lua, apart from the differences the [decision log](docs/decisions.md)
  records.
- **Memory safety:** the heap will be safe Rust, and `unsafe` code will be confined to the JIT's
  executable memory.
- **A sandbox:** hosts will choose which libraries each script gets, and the VM will enforce
  memory, instruction, and call-depth limits that a script can't catch. Objects will print as IDs
  such as `table: #42`, never as memory addresses.
- **Language extensions:** optional type annotations, classes, compound assignment such as `+=`, and
  a strict mode that reports wrong argument counts and undeclared variables.
- **Six platforms:** Linux, Windows, macOS, Android, iOS, and the web, with the JIT on every one
  that allows it and the same results on each, as [`docs/03-platforms.md`](docs/03-platforms.md)
  plans.
- **Packages, as Cargo has them:** a TOML manifest, `Lunaferra.toml`, will name each package, its
  version, the modules it exports, and its dependencies, from a folder or a Git repository; a lock
  file, `Lunaferra.lock`, will pin the version and commit of each; and a module will reach only
  its own package and the packages its manifest lists, as the [package spec](docs/specs/package.md)
  plans.
- **Tools in one binary:** `lunaferra run`, `check` (types), `lint`, `fmt`, and `sast` (security),
  the package commands `new`, `add`, `fetch`, `update`, `tree`, and `vendor`, plus a language
  server for editor auto complete and a debug adapter for editor debugging.

[`docs/00-overview.md`](docs/00-overview.md) lists the goals, budgets, and risks, and
[`docs/01-architecture.md`](docs/01-architecture.md) the crates and how they fit together.

## Contributing

[`CONTRIBUTING.md`](CONTRIBUTING.md) describes how to set up, check, and propose a change. Report
security vulnerabilities privately, as [`SECURITY.md`](SECURITY.md) describes.

## License

Lunaferra is released under the [MIT License](LICENSE).
