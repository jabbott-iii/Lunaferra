# Subsystem: `sandbox`

This spec is the contract between a host and the scripts it runs: which libraries a script can
reach, which limits stop it, and what a hostile script can and can't do. The VM is the sandbox
(ADR-0014: hosts allowlist libraries, and the VM enforces limits that `pcall` can't catch).
`lunaferra-vm` enforces the limits, `lunaferra-stdlib` honors the library choices, and `lunaferra`
exposes both to hosts. M3.2 built the limits, and M3.13 the library allowlist.

## Why the VM is the sandbox

Hosts embed Lua to run code they didn't write: game mods, user plugins, rules in a server. An
operating system sandbox, such as a separate process, is strong but heavy for a host that runs
thousands of small scripts, and differs on every platform. Lunaferra instead gives a script only the
functions its host grants, and counts every resource a script uses inside the VM, including the
work done inside library functions, so a host never depends on a script's cooperation. The cost is
a check on each counted resource, and a limit error that `pcall` can't catch, unlike PUC-Rio Lua's
catchable `not enough memory`.

## Libraries

A host picks each state's libraries when it creates the state. Nothing outside this table exists in
a state unless the host registers it.

| Library | Default | Notes |
| :- | :- | :- |
| Base | On | `load` reads text only; `dofile` and `loadfile` exist only when `io` is granted; `print` writes to the host's output, which defaults to discarding it |
| `string` | On | `string.dump` exists only when precompiled chunks are allowed |
| `table`, `list`, `tuple`, `set`, `math`, `utf8`, `coroutine` | On | Pure computation |
| `os` time functions | On | `os.time`, `os.clock`, `os.date`, and `os.difftime` |
| Rest of `os` | Off | `os.execute`, `os.remove`, `os.rename`, `os.tmpname`, `os.getenv`, `os.setlocale`, and `os.exit` |
| `io` | Off | Granted with a file access policy, below |
| `require` | On | Finds only the modules the host added with `add_module` and `add_source_module` (ADR-0036: modules a host adds for `require`), and the packages it installed with `add_packages`, each within the namespaces its manifest gives (ADR-0038, proposed: packages and modules) |
| `package` | Off | Granted with a module loader the host supplies, whose searchers `require` tries after the host's modules; never loads C modules (ADR-0017) |
| `debug` | Off | Can read and change any local and upvalue, so it breaks every other boundary |
| Precompiled chunks | Off | `load` with mode `"b"` and `string.dump` (ADR-0010) |

Built in M3.12, as `Libraries::BINARY_CHUNKS` since M3.13 (ADR-0073: precompiled chunks only when
the host grants them). With it, `load`, `loadfile`, `dofile`, and `require` read a precompiled
chunk when their mode allows `b`, and the string library has `dump`. Without it, each reads text
only, whatever its mode, and a precompiled chunk gives
`attempt to load a binary chunk (mode is 't')`. A host's own `Lua::load` reads text unless the host
asks for another mode with `Chunk::mode`, whatever the grant, so a host that passes a script's
bytes on never runs a binary chunk it didn't ask for. Every chunk is verified before any of it
runs, and reading one takes at most 64 bytes of memory for each byte, within the memory limit
([`bytecode.md`](bytecode.md#chunk-format)). A verified chunk whose code breaks a rule about what a
register holds, which the verifier can't check, ends the host's call with an internal error that
no protected call catches, `InvalidCode` (ADR-0051).

Two presets cover common cases: `Libraries::SAFE`, the defaults above, and `Libraries::ALL`,
everything, which the `lunaferra run` command uses because its user runs their own script. Since
M3.14, `lunaferra run --sandbox` runs a script in a state made with `Options::default()` instead, so
a person can see what a script does with the defaults
([`cli.md`](cli.md#lunaferra-run)). Since
M3.20, `Options::trusted()` grants `Libraries::ALL` with `FileAccess::Unrestricted` and no limits,
as [Limits](#limits) describes (ADR-0075: a trusted state reaches every file).

Built in M3.13 as `lunaferra::Libraries`, a set of flags that `|` combines and `-` takes apart,
which `Options::libraries` sets, `SAFE` by default (ADR-0074: libraries granted with a set of
flags, beside one file access policy and a loader). Each row of the table above has a flag, so a
host can turn off a library that is on by default too, and no two flags grant the same function:

| Flag | Grants |
| :- | :- |
| `BASE` | The base library, without `dofile` and `loadfile` |
| `STRING`, `TABLE`, `LIST`, `TUPLE`, `SET`, `MATH`, `UTF8`, `COROUTINE` | Each library, with the metatable that gives its type methods, for `string`, `list`, `tuple`, and `set` |
| `OS_TIME` | `os.clock`, `os.date`, `os.difftime`, and `os.time` |
| `OS_SYSTEM` | The rest of `os` |
| `IO` | `io`, `dofile`, and `loadfile` |
| `PACKAGE` | `package`, and the searchers `require` tries after the host's modules |
| `DEBUG` | `debug` |
| `BINARY_CHUNKS` | Precompiled chunks: `string.dump` with `STRING`, and binary chunks for `load` with `BASE`, for `dofile` and `loadfile` with `IO`, and for `require` with `PACKAGE` |

`SAFE` holds the flags from `BASE` to `OS_TIME`, `ALL` all 15, and `NONE` none, which leaves a
state `require` alone. A state has the `os` table when it has either `os` flag. What `IO`,
`OS_SYSTEM`, and `PACKAGE` reach is set apart from the flags, below, so `ALL` alone reaches no
file.

### File access

A host that grants `io` also picks a policy: no files, read-only under one directory, read-write
under one directory, or unrestricted. Under a directory policy, every path is resolved to an
absolute path with symbolic links followed, and refused unless it is inside the directory. A path
that leaves it, such as `../secret`, raises an error. Between that check and the open, another
process could replace a directory with a symbolic link; Lunaferra documents this race rather than
claim to close it. On the web the standard library has no file system, so a host that grants `io`
there supplies its own loader.

Built in M3.9 as `lunaferra_stdlib::FileAccess` (ADR-0068: the paths a directory policy allows),
which `Options::file_access` takes, `NoFiles` by default. Since M3.13 it grants no library: it
sets the files that every function that names one reaches, those of `io`, `dofile`, `loadfile`,
and `os`, and the modules of `package` unless the host gives a loader of its own (ADR-0074):

- `NoFiles` raises `no file access` for every path, though `io.stdin`, `io.stdout`, and
  `io.stderr`, which go through the host, still work. `ReadOnly(dir)` raises `path is read-only`
  for a write, and `ReadWrite(dir)` allows reading, writing, making, renaming, and removing files
  in the directory. `Unrestricted` reaches what the process may, as PUC-Rio's `io` and `os` do.
- Under a directory policy, the longest part of a path that exists is resolved with its symbolic
  links followed, and must lie inside the directory, and at most one name after it may be new, so a
  script can make a file but follows no symbolic link that points nowhere. A path that leaves the
  directory raises `path outside the allowed directory`, an argument error of the function that
  named it. A path ends at its first zero byte, as C reads it, and an empty path meets the system's
  error, as `fopen("")` does.
- `io.popen`, `io.tmpfile`, `os.tmpname`, and `os.execute` with a command reach outside any
  directory, so only `Unrestricted` allows them; under a directory policy they raise
  `no unrestricted file access`, and `os.execute()` gives `false`, as on a system without a shell.

### Modules

A host that grants `package` gives it a loader, which opens the files that `require` and
`package.searchpath` look for. Built in M3.10 as `lunaferra_stdlib::Loader`, which `FileAccess`
implements (ADR-0070: the host's loader, the default path, and two searchers). Since M3.13,
`Libraries::PACKAGE` grants `package`, and its loader is the one `Options::loader` gives, or else
the `Options::file_access` policy (ADR-0074):

- A file the loader can't open is a file that isn't there, so a module outside a directory policy's
  directory, whatever form its path takes, is not found, and under `NoFiles` no file is, though the
  loaders a script puts in `package.preload` still run. A host on the web implements `Loader` over
  the sources it holds.
- `package.loadlib` never loads a library, and `package.searchers` has no C searcher (ADR-0017).

Every state has `require`, which finds the modules the host added first. Built in M3.23 as
`Lua::add_module` and `Lua::add_source_module` (ADR-0036: modules a host adds for `require`;
ADR-0071: their cache, and the error of a module not found):

- Without `package`, `require` finds the host's modules and no others: a library such as `string`
  is a global, not a module, so `require("string")` isn't found. With `package`, it looks through
  `package.loaded` and `package.searchers` after the host's modules.
- The host's modules load into a table in the registry that no script reaches, so a script can't
  replace or unload one, even through `package.loaded`. A script can still test which names its
  host added, by calling `require`.
- A source module is read as a file's module is: at most the state's source length, with a work
  unit for each byte, and with room made under the memory limit before the source grows. Its bytes
  stay outside the memory the state counts until a script requires it.
- A name no module answers raises `module 'x' not found`, with what `package`'s searchers said
  after it when the state has `package`. When the error leaves the script, its kind is
  `ModuleNotFound`, and its hint names the module the host added whose name is closest, such as
  ``did you mean `game`?``; a script that catches it gets the string of its message.

### Exiting

`os.exit` never ends the host process. It stops the script and returns an exit error with the
status to the host, which the command-line tool turns into the process's exit status.

Built in M3.9 as `lunaferra::Error::Exit { status, close }` (ADR-0068): like a limit's error, it
passes every protected call, coroutine, metamethod, and finalizer, with no message handler or
`__close` run for it, and the state takes another call afterward. `close` is the truth of
`os.exit`'s second argument, which asks the host to drop the state, running its finalizers, before
it ends.

The host can stop a script too: since M3.18, an output sink that returns `ControlFlow::Break`
stops the script with `lunaferra::Error::Stopped`, which passes every protected call, coroutine,
metamethod, and finalizer as `Error::Exit` does (ADR-0079: an output sink may stop the script).

## Limits

| Limit | Counts | Default without a host limit |
| :- | :- | :- |
| Memory | Bytes the state has allocated ([`memory.md`](memory.md)) | 256 MB. Without a limit, as under `Options::trusted()`, a failed allocation runs the loop collector, then raises a catchable `not enough memory` |
| Instructions | Bytecode instructions one call from the host runs, plus work units inside library calls and table operations | 1,000,000,000 |
| Call depth | Nested calls, Lua and native | PUC-Rio Lua 5.5.1's fixed limits: 1,000,000 stack slots, and 200 nested calls of native functions, metamethods, and finalizers |
| String size | Bytes in one string | `2^63 - 1`, limited by memory in practice |
| Source size | Bytes of one chunk passed to `load` | 16 MB, 16,777,216 bytes |
| Nesting depth | Nested blocks and expressions in the parser | 197 levels, PUC-Rio Lua 5.5.1's limit for `load` called from a script, which no host can raise |

These defaults come from ADR-0030 (finite limits by default), so a host that sets no limits still
bounds every script. `Options::trusted()` sets no memory, instruction, or source-size limit, grants
every library, and reaches every file, for a host that runs only its own scripts, and each limit
error names the setting that raises it. With no source-size limit, a chunk may still be at most
4,294,967,294 bytes, the most `lunaferra-syntax` reads. The nesting depth has no setting, because
the parser calls itself for each level, and a call stack that overflows would end the host's
process (ADR-0041: 197 levels of nesting everywhere, and a host's limit on a source's length;
[`syntax.md`](syntax.md#limits)).

Reading a source takes memory of its own, at most 176 bytes for each byte of source, so reading a
16 MB chunk takes at most 2.75 GiB (ADR-0042: reading a source takes at most 176 bytes per byte,
counted by a state's memory limit; [`syntax.md`](syntax.md#the-memory-of-reading-a-source)).
`lunaferra-syntax` counts it by fixed charges, as the heap is counted, against a budget of bytes,
and refuses a source whose reading would pass it
([`syntax.md`](syntax.md#the-budget-for-the-memory-of-reading-a-source)). `Lua::load` and `load`
pass the bytes the memory limit leaves as that budget, after a loop collection when the first
reading is refused, and report a refusal as the memory limit's error. `load` stops calling a
reader function once its pieces pass the source size, so a reader that never ends is refused
like a source that is too long.

Library functions that can run long count their work against the instruction limit: one unit per
byte that `string.sub`, `string.lower`, `string.upper`, `string.reverse`, `string.rep`,
`string.char`, `string.gsub`, `table.concat`, `string.format`, `string.join`, `format`, and f-string
fields produce, one per value that `string.byte` returns, one per element that joining, repeating,
comparing, or combining lists, tuples, and sets visits or produces (ADR-0025: lists, tuples, and
sets), and one per step of the pattern matcher in `string.find`, `string.match`, `string.gmatch`,
and `string.gsub`, which [`stdlib.md`](stdlib.md#libraries) defines (ADR-0060: every string function
counts the work it does). `string.pack`, `string.packsize`, and `string.unpack` count one unit per
item of the format they read, `string.pack` one more per byte it writes, and `string.unpack` one per
byte of each string it returns ([`stdlib.md`](stdlib.md#packing-binary-data)). A pattern built to
make the matcher backtrack is stopped like a loop. Table operations count too (ADR-0020): each probe
step past the first is one unit, so keys crafted to collide are stopped the same way.

The instruction limit counts each call from the host on its own (ADR-0021: instructions are limited
per call, a collection's finalizers included, and bytes are counted alike on every target). Its
count starts at zero when the host calls into a state that is running nothing: `exec`, `eval`, a
call of a Lua function or a resume from Rust, or `Lua::collect`. Everything that call runs counts
against it, including the finalizers that run during it and the Lua code that the host's Rust
functions call in turn. Since M3.22, a task that the host made with `pause_on_limit` pauses where
the budget runs out between two instructions, instead of stopping, and goes on in the host's next
resume with that call's budget; a budget that runs out inside a library call still stops it
(ADR-0037: scripts that wait on the host; [`lunaferra.md`](lunaferra.md#tasks-as-m322-built-them)).
The host can change the limits between calls, so a collection can have a budget other than its
scripts'. The memory limit counts the bytes the state holds, across calls.

The call depth has no setting (ADR-0059: no Lua code runs after a limit stops a call, a stopped
call's finalizers wait for the next collection, a dropped state's finalizers run under its limits,
and call depth keeps PUC-Rio's fixed limits). Its errors, `stack overflow` and `C stack overflow`,
are ordinary errors that `pcall` catches, and the memory and instruction limits bound deep
recursion for a host. A string is limited by the memory limit alone, and the nesting depth by the
parser.

Built in M3.2 as described here, and the defaults in the table in M3.20 (ADR-0075: a trusted state
reaches every file, every heap starts at the finite defaults, and a limit's error names its
setting). `lunaferra::Limits`, which re-exports `lunaferra_vm::Limits`, holds the memory limit in
bytes, the instruction limit, and the source size; `Options::limits` sets them when a state is made,
and `Lua::set_limits` between calls ([`lunaferra.md`](lunaferra.md)). `Limits::default()` holds the
defaults, 268,435,456 bytes of memory, 1,000,000,000 instructions, and 16,777,216 bytes of source,
and a new heap starts with them, so a `lunaferra_vm::Vm` is bounded as a `Lua` is. `Limits::none()`
holds no memory or instruction limit and a source size of 4,294,967,294 bytes; `Options::trusted()`
sets it, with `Libraries::ALL` and `FileAccess::Unrestricted`, as PUC-Rio's `lua` gives a script
every library and file. A host that only wants the limits off sets `Limits::none()` on
`Options::default()`, which keeps `Libraries::SAFE` and `FileAccess::NoFiles`. The memory limit is
checked before each allocation, against the charges of [`memory.md`](memory.md#charges-and-growth),
so the count never passes it. The instruction limit counts each instruction the interpreter runs,
and each work unit that a table, the intern table, or an operator on lists, tuples, and sets counts.
An operator that knows its work before it starts, such as `[0] * n`, takes all its units at once, so
it stops before it allocates. The library functions that count work units land with their libraries:
the string functions in M3.3, which count their work before they start it wherever they know its
size first, `string.format`, `format`, and f-string fields with a format spec in M3.4, and the
table functions in M3.6, which count a unit for each element they read or write, for each byte
`table.concat` makes, and for each slot `table.create` makes, and `table.sort` as it goes
(ADR-0062: the table functions count each element they touch), and the `utf8` functions in M3.7,
which count a unit for each byte they read or make, with `math.min` and `math.max`, which count one
for each argument after the first (ADR-0064: a work unit for each byte the `utf8` functions
touch).

### When a limit is reached

Before the memory limit stops a script, the VM runs the loop collector once, so garbage loops
never cause a limit error. The VM then stops the script and returns `Error::Limit` to the host,
naming the limit. `pcall` and `xpcall` don't catch it, so a script can't catch the error and keep
going. Since M3.20, each limit's message names the method of `Limits` that raises it (ADR-0075):

- `memory limit of 268435456 bytes reached (Limits::memory)`;
- `instruction limit of 1000000000 reached in one call (Limits::instructions)`;
- `source of 16777217 bytes is longer than the limit of 16777216 bytes (Limits::source_len)`, for a
  source that `Lua::load` refuses, as a syntax error, or that `load` refuses, as its message.

The nesting depth has no setting, so its `C stack overflow` names none.

No Lua code runs in a call after a limit stops it (ADR-0059):

- The blocks the call leaves don't call their `<close>` variables' `__close`, and `xpcall`'s
  message handler doesn't run for the limit's error. The values the call held are released.
- The finalizers that wait when a limit stops a call, those that releasing its values queues, and
  the rest of a stopped collection's are held, in their order, for the next collection: the next
  `Lua::collect`, `collectgarbage`, or collection the schedule or the memory limit runs. It runs
  them first, before its own, and no other call's safe point runs them
  ([`memory.md`](memory.md#finalizers)).
- Dropping a state runs the held finalizers, the waiting ones, and those of every object still
  marked as one call under the limits set last. When a limit stops them, its error goes to the
  warning sink as `error in __gc (` and its message and `)`, as a finalizer's error does, and the
  rest are skipped. Every object is still freed.

After a limit error, the host may call into the state again, with the same limits or others.

## Isolation

States share nothing. Each has its own registry, globals, string metatable, loaded modules, and
string hash seed, so one script changing `getmetatable("").__index` affects only its own state.
By default the seed comes from the standard library's `RandomState`, so a script can't predict hash
collisions to slow its table lookups. A host that fixes the seed with `Options::hash_seed` keeps
that defense as long as it sets an instruction limit: each probe step past the first counts against
it (ADR-0020), so no set of keys makes one table operation run long. On `wasm32-unknown-unknown`,
where the standard library has no source of randomness, a state given no seed takes the fixed seed
0, so a web host that runs scripts it didn't write passes one from the browser's
`crypto.getRandomValues`, or relies on its instruction limit (ADR-0028, ADR-0067). No output reveals
a memory address: objects print as IDs (ADR-0019), so a script learns nothing about where the host's
memory is.

## Invariants

1. A script reaches no library function its host didn't grant.
2. Each limit stops the first script that passes it by one unit.
3. A limit error passes through every `pcall` and `xpcall` to the host.
4. Under a directory policy, no path outside the directory opens, whatever its form.
5. `os.exit` never ends the host process.
6. A change to one state's globals, metatables, or modules is invisible to every other state.
7. Nothing a script can print or compute contains a memory address.
8. Each call from the host starts its instruction count at zero, and a finalizer counts against
   the call it runs in.
9. A state made with `Options::default()` stops an endless loop at the instruction limit and an
   endlessly growing table at the memory limit.
10. A module in a package reaches only the modules its package's namespaces hold, and no script
    can read or replace a module another package loaded (ADR-0038, proposed).

## Tests

`crates/lunaferra/tests/hostile_sandbox.rs` holds the escape attempts, each with its exact error:

- Invariant 1: for every function in the full standard library, a script in a `SAFE` state checks
  that it is absent unless the table above lists it. Built in M3.12 for precompiled chunks: a
  state without the grant has no `string.dump` and reads no binary chunk with `load` in any mode,
  and a chunk whose code breaks a rule of the verifier never runs. Built in M3.13 for every
  library: the host lists every global of a `SAFE` state and every field of its libraries'
  tables, and they are exactly the names written in the test from this spec and
  [`stdlib.md`](stdlib.md#libraries); a script finds each of the 48 other names of the full
  library absent; each flag alone, `NONE`, and `ALL` give exactly their names; a string, a list, a
  tuple, or a set has methods only with its library; and a script reaches no withheld library
  through `require`, `_ENV`, `rawget`, the string metatable, `load`, or a coroutine.
  `crates/lunaferra/tests/libraries.rs` checks how the sets combine and print.
- Invariant 2: for each limit, scripts at the limit and one past it; for instructions, an infinite
  loop, deep recursion, and a backtracking pattern in each pattern function.
- Invariant 3: limits reached inside `pcall`, inside `xpcall` with a handler that loops, inside a
  metamethod, and inside a coroutine.
- Invariant 4: `..`, absolute paths, symbolic links that leave the directory, empty paths, and paths
  with NUL bytes, and on Windows also drive letters, backslashes, `..\`, and `\\?\` prefixes
  (ADR-0028: the targets, host services, math, and tests of the six platforms). Built in M3.9 for
  every function that names a file, under `ReadWrite`, `ReadOnly`, and `NoFiles`, with the
  symbolic links on Unix. M3.18 adds paths outside the directory whose folders don't exist, on
  every target, and a test that runs only on Windows, with `..\`, both separators in one path,
  drive letters, a path from the root of the drive, and `\\.\` and `\\?\` prefixes.
  `tests/extensions/files.lua` prints the refusals of a folder's policy in a script, against
  output written from this spec. Built in M3.10 for `package.searchpath` and `require` with
  `ReadOnly` and `ReadWrite` as the loader, each of which finds no file outside the directory, and
  `tests/extensions/package.lua` prints one in a script.
- Invariant 5: `os.exit` with and without a status, inside `pcall` and a coroutine. Built in M3.9,
  with the status of `true`, `false`, and integers past 32 bits, and `os.exit` inside `xpcall`, a
  `<close>` block, `coroutine.resume`, a function of `coroutine.wrap`, `__index`, `__tostring`, a
  finalizer, a chunk from `load`, `string.gsub`'s replacement function, and a Rust function that
  returns the error of the Lua function it called.
- Invariant 6: two states in one test, one changing shared names, the other checking them. Built
  in M3.23 for the host's modules: in `crates/lunaferra/tests/modules.rs`, a module one state adds
  and loads is not found in another. Built in M3.13 for the rest: one state changes globals, the
  string library, the metatables of strings, lists, and the globals, `package.loaded`, and
  `package.preload`, and another sees none of it.
- Invariant 7: scripts pass every kind of object to `tostring`, `print`, `string.format` with
  `%p` and `%s`, `debug.upvalueid`, and error messages, and check that no result contains an
  address of the test process, read from `/proc/self/maps`. Built in M3.13 as described, with
  f-string fields, `error`'s value, `debug.traceback`, and the host's error messages too, on
  Linux and Android, which have `/proc/self/maps`: each run of decimal or hexadecimal digits in a
  result is read as a number, and none lies in a mapped range.
- Invariant 8: a script that runs just under the limit in each of several calls; and a
  `Lua::collect` whose finalizers pass its limit, one of them looping forever, which stops at the
  limit, after which the host's next call runs none of the rest and the next `Lua::collect` runs
  them first, in order.
- Invariant 9: `hostile_sandbox.rs` runs both scripts in a state made with `Options::default()`, and
  checks each error and the setting it names. Built in M3.20 as described: the endless loop is
  `while true do end`, and the table stores a string of 1 MB in each pass. A test build runs about
  2.7 million instructions a second on x86-64 Linux, so the loop alone would take about 6 minutes to
  reach 1,000,000,000; `string.rep` of a 64 KB piece first counts 999,948,288 work units in about
  0.7 s, a unit for each byte it makes, and the loop runs the rest (ADR-0075). The same file runs a
  script past each default limit, memory, instructions, and source size, in a state made with
  `Options::trusted()` to its end, after the same script stops at that limit in a default state.
- Invariant 10: in a `SAFE` state, a module requires a private module of a dependency, a package
  its manifest doesn't list, and a module after changing `package.loaded`, and each fails or
  changes nothing (M14.5).

Built in M3.2 for invariants 2, 3, and 8, apart from the patterns, which M3.3 built, and a
coroutine that a script resumes, which M3.8 built with the `coroutine` library. M3.3 stops a pattern
that backtracks 2^25 ways at the instruction limit in `find`, `match`, `gmatch`'s iteration
function, and `gsub`, each inside `pcall`, and runs the same pattern to its match where the first
way it tries matches. For each of the
memory and instruction limits, `hostile_sandbox.rs` finds the least limit that a piece of work runs
within, by bisection, in a plain call, inside `pcall`, inside `xpcall` with `print` as its message
handler, and inside a `__tostring` metamethod, and since M3.8 inside a coroutine that
`coroutine.resume` runs and one that a function of `coroutine.wrap` runs. The host calls `pcall`,
`xpcall`, `tostring`, `coroutine.resume`, and the wrapped function itself, so the only Lua code the
call runs is the work's, and one unit less stops it inside them.
It stops endless loops, recursion, a doubling string, and growing tables in each context, keys
crafted to collide under a known seed, and a list repeated past the limit before it is made. Every
allocation of scripts that make tables, closures, cells, strings, IDs, lists, tuples, sets, and
frames stops at the memory limit under 1,024 limits in a row. It also checks the source size
through `Lua::load` and `load`, a reader that never ends, the memory of reading a source, a
finalizer that counts against the call it runs in, and the warning of a dropped state whose
finalizers a limit stops. `crates/vm/tests/coroutines.rs` checks both limits one unit past a
coroutine that the host resumes, and limits inside a coroutine inside protected calls.
