# 04 — Quality

Lunaferra's tests guard three things: that it runs its language as the specs define it, and the part
it keeps from Lua 5.5 exactly as PUC-Rio Lua 5.5.1 does; that a hostile script can't break memory
safety or the host; and that it stays within its performance budgets. This document lists the test
layers, the test tools Lunaferra writes for itself, the checks every change passes, and the review
checklists. The rules behind it are [`.claude/rules/testing.md`](../.claude/rules/testing.md), which
forbids weakening a test to make it pass and sets coverage at 100% of lines and regions.

## Test layers

| Layer | Where | What it checks |
| :- | :- | :- |
| Unit tests | `#[cfg(test)] mod tests` beside the code | Each function's outcomes and edges |
| Integration tests | Each crate's `tests/` | The crate through its public API only |
| Conformance scripts | `tests/conformance/` | Behavior Lunaferra keeps from Lua 5.5, against the output PUC-Rio Lua 5.5.1 printed for each script's Lua 5.5 twin, interpreted and with the JIT forced on |
| Extension scripts | `tests/extensions/` | Behavior with no Lua 5.5 counterpart: Python's operators, indexes, ranges, f-strings, scoping, collections, and truth, the language extensions, and the intended differences, against output written from the spec |
| Differential tests | `crates/lunaferra/tests/` and a fuzz target | The interpreter and the JIT print the same output, raise the same errors, and give the same collection log |
| Determinism tests | `crates/lunaferra/tests/` | Two runs with a fixed hash seed give the same collection log, which matches the log stored for the script, on every target ([`specs/memory.md`](specs/memory.md#determinism)) |
| Property tests | Beside the code, using `lunaferra-testkit` | Laws that hold for every input, such as "formatting doesn't change the bytecode" |
| Hostile-input tests | `tests/hostile_*.rs` in each crate that reads outside data | Empty, oversized, malformed, truncated, and deeply nested input, and each limit one past its value |
| Fuzzing | `fuzz/`, with crashes saved in `fuzz/regressions/` | Every parser and loader of outside data, and the interpreter, for crashes and hangs |
| Benchmarks | `benches/` in each crate, and `benches/lua/` | Run time and memory against the budgets in [`00-overview.md`](00-overview.md) |
| Doc tests | The examples in doc comments | Every example in the API reference compiles and runs |

`cargo test --workspace --locked` runs every layer except fuzzing and benchmarks. It does replay
every saved fuzz input.

### Conformance scripts

PUC-Rio Lua can't run Lunaferra's scripts (ADR-0023: a language of its own, with Python's operators
and 0-based indexes), so each feature Lunaferra keeps from Lua 5.5 has a pair of scripts, named
after the feature, such as `goto.lua`:

- `tests/conformance/goto.lua`, written in Lunaferra;
- `tests/conformance/reference/goto.lua`, its twin in plain Lua 5.5, with `goto.out` beside it,
  holding what PUC-Rio Lua 5.5.1 printed for the twin.

The twins make the same calls in the same order, keep each statement on the same line so that line
numbers in messages agree, and print the same text. Where a value means something different in
the two languages, the reference script prints it in Lunaferra's terms. A Lua position `i` prints as
`i - 1`. The end `j` of a Lua range from `i` to `j` prints unchanged, because Lunaferra's range for
the same elements stops before `j`. Both scripts run under their file name alone as the chunk name,
such as `goto.lua`, so messages name the same chunk. A script without a twin or recorded output,
or a twin or output without a script, fails the runner.

A feature only Lunaferra has, which Lua 5.5 has no twin for, gets an extension script in
`tests/extensions/`, or a folder inside it, with its written output beside it, such as
`tests/extensions/gc/weak.lua` and `weak.out`, written from the specs. An extension script without
its output, or an output without a script, fails the runner too.

The conformance runner, a Rust test in `crates/lunaferra/tests/conformance.rs` (M2.14), runs each
script through the embedding API in a fresh state with hash seed 0 and the standard library, which
is the base library until M3 builds the rest. Since M3.9, the state has every function of `os` and
`io` under a read-write file access policy on an empty folder of the run's own, so the files a
script makes by name go there, as its twin's go to its folder under `lua`; local time is UTC, as
the state's clock gives it (ADR-0068), and the state has no error sink and no input source, so
what a script writes to `io.stderr` is dropped and `io.stdin` reads an empty file. Since M3.10,
it also has `package` and `require`, whose loader is a read-only file access policy on the
script's folder, so a script finds its modules in a folder named after it beside it, such as
`tests/conformance/require/`, and its twin finds copies of them in a folder beside the twin, such
as `tests/conformance/reference/require/`, as `./require/counter.lua` under both. Since M3.20, it has no limits, `Limits::none()`, as `lua`
has none, so a script gets the `not enough memory` that its twin gets (ADR-0075). It names the
chunk `@` and the script's file name,
captures what the script prints, drops the state so that the finalizers that run then print too,
and compares the bytes with the expected output. It writes each warning into the output as
`lua -W` writes one to standard error, `Lua warning: ` and the warning, with `@on` and `@off`
turning warnings on and off, and fails when the output holds `0x` and 12 or more hexadecimal
digits, a memory address (ADR-0055: every script runs through the embedding API). From M5, it also
runs each script with the JIT compiling every function on its first call. That run needs the
`lunaferra` crate's `jit` feature, which is off by default (ADR-0022: the JIT is an optional
feature), so CI will run the runner with the feature on.

The runner's binary pass, `every_conformance_script_prints_what_puc_rio_printed_for_its_twin` in
`crates/cli/tests/run.rs` (M2.15), runs each conformance script through `lunaferra run` instead,
under the script's file name, as `cargo xtask record` runs each twin, from a copy of the script in
a folder of its own, where the files it makes go, beside a copy of the folder of the modules it
requires. It passes
when the binary prints the twin's `.out` file, writes nothing to standard error, and exits with 0.
`run` starts with warnings off and writes them to standard error, as `lua` does, so the pass leaves
out the extension scripts, whose written output can hold the warnings that the runner turns on, as
`tests/extensions/gc/finalizers.out` does.

A script's output must not depend on what Lua leaves unspecified, or the recorded output won't
repeat:

- the order `pairs` and `next` visit keys, so scripts sort keys before printing them;
- how objects print: `tostring` shows an ID for a table or a function on Lunaferra (ADR-0019:
  objects print as IDs, never addresses) but an address on PUC-Rio, so conformance scripts never
  print one, while extension scripts may;
- the time, and `math.random` without a fixed seed;
- the sign of a NaN, which PUC-Rio prints as `-nan` or `nan` by processor while Lunaferra always
  prints `nan`, and the last digits of `math` functions, which come from the C library on PUC-Rio
  and from `lunaferra-math` on Lunaferra (ADR-0027), so scripts print those with `%.12g`;
- when a value outside a loop is freed, which is earlier on Lunaferra by design (ADR-0018:
  reference counting plus a deterministic loop collector). A script that observes freeing only
  after calling `collectgarbage()` behaves as on PUC-Rio and stays in `tests/conformance/`;
  one that observes it earlier goes in `tests/extensions/`;
- which register a statement leaves a value in after it ends: PUC-Rio and Lunaferra both keep such
  a value until the register is used again, so a script that drops a loop builds it inside a
  function that returns, as `gc.lua` does.

Never edit a `.out` file by hand. Record it again with `cargo xtask record`, and read the
difference before committing it.

#### Collection logs

Each conformance script also has a stored collection log, `tests/conformance/logs/<name>.log`: one
line for each loop collection the script ran with hash seed 0, with the number of instructions run
before it, the bytes the heap counted before and after it, and the objects it freed, in order
([`specs/memory.md`](specs/memory.md#determinism); ADR-0021: bytes count alike on every target). A
script with no collection has an empty log. The runner runs each script twice and fails when the two
logs differ, or differ from the stored one, so a change in what a script allocates, frees, or
counts shows in review. The runner reads each log through the embedding API's
`Lua::record_collections` and `Lua::collections`, and compares the logs of extension scripts only
with each other (ADR-0049: collection logs; ADR-0055). Each log counts the base library's own
setup, so a change to what the library allocates when it opens changes every log.

Never edit a log by hand. When a change is meant to alter one, record the logs again and read the
difference before committing it:

```bash
LUNAFERRA_RECORD_LOGS=1 cargo test -p lunaferra --test conformance --locked
```

```bash
git diff tests/conformance/logs/
```

## The project's own test tools

ADR-0002 (Lunaferra uses no third-party code) rules out test libraries, so Lunaferra writes these.
Each is tested like any other code.

### `lunaferra-testkit`

A dev-dependency of the other crates and a dependency of the fuzzer, never published (M0.2):

- a seeded generator of random numbers (SplitMix64 to expand the seed, xoshiro256** to generate),
  so every test that uses random input repeats exactly. Its tests check both against the output
  of the reference code that their authors publish at <https://prng.di.unimi.it/>;
- a property-test runner: it checks a property against a fixed number of generated cases, and on a
  failure, shrinks the case to a smaller one that still fails and reports the seed;
- a generator of valid Lunaferra programs, `generate_program` (M1.9), which writes Lua 5.5's
  statements and every expression of the grammar in [`specs/syntax.md`](specs/syntax.md) and
  [`specs/language.md`](specs/language.md), under a depth limit of three that each nested block and
  each nested expression counts against. The property tests of `lunaferra-syntax` and the fuzzer
  share it, and the fuzzer makes each `Source` it needs with `Source::from_seed`, which gives the
  choices of a property test's case with the same seed.

A generator is a function that builds a case from the random choices of a `Source`, which records
each choice. To shrink a failing case, the runner edits that record: it deletes runs of choices and
lowers each choice toward zero, then runs the generator again on the edited record. It keeps each
edit that still fails and leaves a smaller record. Every generator therefore shrinks without a
shrinking function of its own, as in Hypothesis, a property-testing library for Python, provided
that choices nearer zero give simpler cases. A property returns `true`, `false`, or a `Result`, and
a property that panics fails too.

A run checks 256 cases from seed 0 unless its `Config` says otherwise, and tries at most 10,000
edits while shrinking. Case `i` uses seed `seed + i`, so the seed of a failing case reruns that case
alone. `Config::check` returns the failure, and `Config::assert` panics with a report of the seed,
the shrunk case, and the original case, which the test harness prints.

### `lunaferra-fuzz`

The fuzzer, a program in `fuzz/` that `cargo xtask fuzz` builds and runs (M0.4). A fuzzer feeds a
target, such as the parser, a large number of inputs, and reports each one that makes the target
fail. Lunaferra's fuzzer isn't coverage-guided, because stable Rust offers no way to read coverage
counters while a program runs. It makes up for that in three ways:

- **Mutation:** a run takes an input from `fuzz/corpus/<target>/` and changes it with one to eight
  edits. An edit flips one bit, inserts one byte, or splices: it keeps the input up to a random
  point and appends the end of a corpus input from another random point. A corpus input close to the
  inputs that reach deep code does the work that coverage guidance would. A target without a corpus
  starts from the empty input. The `parser` target's corpus holds five constructs nested at the
  parser's limit of 197 levels, so one edit can reach the error for nesting one level too deep, and
  the `lexer` target's holds a source of each kind of token and trivia (the spaces, line breaks, and
  comments between tokens). The `compiler` target's holds sources at four of the compiler's limits:
  200 locals in a function, 255 upvalues, 255 registers, and a return of 254 values. A run's edits
  can pass each limit and reach its error. The corpus also holds constructors and an f-string long
  enough that `SETLIST`, `APPEND`, and `JOIN` take their parts in more than one batch, and a source
  of the statements that control flow. The `interpreter` target's corpus holds programs that call
  the base, string, table, `list`, `tuple`, `set`, `math`, `utf8`, `coroutine`, `io`, `package`,
  and `debug` libraries and the time functions of `os`, which generated programs never do. Fifteen
  run to their end under the target's limits, one for each of these:
  errors and protected calls; the metamethods of the operators, of indexing, and of calls;
  finalizers and weak tables with the loop collector; lists, tuples, sets, f-strings, and `load`;
  each string function with each kind of pattern item and the errors of bad patterns; each
  conversion of `string.format`, f-string fields with specs, `format`, and `__format`, with their
  errors; each option of `string.pack` and `string.unpack`, with the errors of bad formats; each
  table function, with a sort of more than 100 elements and the errors of bad positions, ranges,
  lengths, and order functions; each function of the `list`, `tuple`, and `set` libraries, with a
  sort of more than 100 elements, collections that hold themselves, and the errors of bad arguments
  and missing values; each math function at its edges, with `math.random` from a script's seed and
  from the state's, and the errors of bad arguments, empty ranges, and comparisons; each `utf8`
  function, with `lax`, positions at both ends, and the errors of bad positions and of bytes that
  start no character; and each `coroutine` function, with generators that `wrap` makes, yields
  across protected calls and metamethods, `close` with pending `<close>` variables, resumes nested
  past their limit, and coroutines left suspended or holding themselves; `io` with no file access,
  with reads of every format, writes to the standard files, refused paths, and dates written by
  each conversion of `os.date`; and `package` with no file access, with loaders in
  `package.preload`, searchers of the program's own, `package.searchpath` with each separator,
  and the errors of bad names, paths, and searchers; and `debug`, with tracebacks and `getinfo` of
  each level, of a coroutine, and of functions, locals and upvalues read, set, and joined, hooks
  of each event that raise errors and set other hooks, metatables past `__metatable`, and the
  errors of bad levels, options, and upvalues. The sixteenth runs to the memory limit, with loops
  of garbage for the collector on the way. The `chunk` target's corpus holds the precompiled
  chunks of the `compiler` target's programs, each function named `=fuzz`, as `string.dump`
  writes the function that `load` gives for the program named `=fuzz`. `fuzz/tests/corpus.rs`
  checks that each chunk is the one its program compiles to, so a change to the chunk format fails
  it; running that test with `LUNAFERRA_RECORD_CORPUS=1` writes the chunks again instead, and the
  difference needs reading before it is committed.
- **Generation:** a target with a generator, which every target that checks Lunaferra's code has,
  makes each run's input in one of three ways, each about as likely: a valid input, such a valid
  input changed by one to eight edits, or a mutated corpus input, as above. For the `lexer`,
  `parser`, `compiler`, and `interpreter` targets, a valid input is a program that
  `generate_program` writes; for `chunk`, it is the precompiled chunk of the first of up to 16 such
  programs that compiles, stripped one time in four. A valid input reaches what only valid input
  reaches, such as the compact tree that the compiler reads, and an edited one reaches the parser's
  recovery from each error, or each refusal of the chunk reader and the verifier.
- **Differential checks:** from M5.8, it will run each program interpreted and with the JIT forced
  on, and report any difference.

A target fails an input when it panics, crashes the process, or runs longer than the time limit,
1,000 ms unless `--time-limit` says otherwise. Run `n` of a campaign from seed `s` makes its input
from the seed `s + n`, so every run repeats, on every target. The fuzzer runs each batch of 1,000
inputs in a child process: its own program, started again with `--child`, so a crash or a hang ends
only the child. The child writes a newline to a file before each input, so the parent knows which
input was running when the child stopped, and the parent stops a child once one input runs past the
time limit. Neither process needs a thread.

On Linux, the time limit counts the processor (CPU) time that the child uses on an input, which the
parent reads from `/proc/<pid>/stat` in steps of 10 ms. A child that the system pauses, while it
waits for the disk or while other programs use every processor, uses none of its limit, so a busy
machine doesn't turn a fast input into a hang. By the wall clock, fast inputs once failed while
swap kept the disk busy, most likely because a write that grows the progress file waited more than
a second (see M2.16 in the [roadmap](roadmap.md)). A child that sleeps for 30 times the time limit
without progress, 30 s by default, is stopped too, and its input is reported as `stalled`, so a
child that waits forever, for a lock or a read that never ends, can't stop the fuzzer. Only the time
that `/proc/<pid>/stat` shows the child sleeping, in its state `S`, counts toward a stall. Time it
spends waiting for the disk (`D`) or for a processor (`R`), or stopped by another process (`T`),
doesn't. The parent looks at the child about once a millisecond, and each look adds at most 10 ms,
so a long gap while the parent itself was held up counts as no more than that. On other systems both
limits count wall-clock time, because `std` can't read another process's CPU time or state there.

The targets that check Lunaferra's code today are in `fuzz/src/syntax.rs` (M1.9),
`fuzz/src/compiler.rs` (M2.16), `fuzz/src/interpreter.rs` (M3.25), and `fuzz/src/chunk.rs`
(M3.12), and each reads each input under the default limits of a sandbox, except that
`interpreter` and `chunk` count the memory of reading it against their own memory limit:

- `lexer` lexes the input both as a string and as a file, and checks that the spans of its tokens
  and trivia cover it in order, with no gap and no overlap, so that writing them out gives back
  the input byte for byte, that the last token is the end of the input, and that each lexical error
  lies within it.
- `parser` lexes the input as a string, as `load` reads one, parses it, and checks that the
  lossless tree, which keeps every byte of the source for the tools, gives back the input byte for
  byte, that each diagnostic and each edit of its fixes lies within the input, that the
  compact tree is built exactly when the input has no error, and that the compiler resolves the
  names of each compact tree it builds the same way twice (M2.5), and compiles it the same way
  twice (M2.6).
- `compiler` lexes and parses the input as `parser` does, and compiles each input with no error.
  It checks every prototype of the code against the rules of the verifier, as
  [`specs/bytecode.md`](specs/bytecode.md#verifier) lists them, both itself and by running the
  verifier, so a rule the verifier misses still fails an input: each word an instruction; each
  register within the frame; each constant, upvalue, and child there, with a string constant for
  each field's or variable's name; each jump and skip inside the code and never onto an `EXTRA`
  word; an `EXTRA` word after exactly the instructions that take one; each test followed by its
  `JMP`; each loop's instructions jumping to each other; and a return at the end. It also checks
  that each upvalue has a name and each child's upvalues come from its parent, that each word has
  a line and a span inside the input, and that each compile error's span lies inside it. Last, it
  checks that `Vm::load_text` gives a function for each input that compiles and a syntax error for
  any other.
- `interpreter` runs the input in a new state with the base, string, table, `list`, `tuple`, `set`,
  `math`, `utf8`, `coroutine`, and `debug` libraries, the time functions of `os`, and `io` and
  `package` with no file access, under a memory limit of 1 MiB and an instruction limit of 10,000 instructions and
  work units for each call (M3.2), so that a program that loops forever, as many generated programs
  do, stops at a limit. So does a pattern that makes the matcher backtrack, since each of its steps
  is a work unit (ADR-0060: the string functions count their work, and the fuzzer runs the string
  library), and so does a table function given a long range, since each element it reads or writes
  is a work unit (ADR-0062: the table functions count each element they touch). It loads the input
  as `load` reads a string, and checks that this gives a function, a syntax error, or the memory
  limit's error. It calls the function twice, since the state must be ready for another call however
  a call ends, releases each call's results or error value, releases the function, and runs a
  collection. It checks that no step gives an internal error, which only a bug in Lunaferra raises,
  and that the heap counts no more bytes than the memory limit after each call and after the
  collection. A hang shows work that the instruction limit doesn't count. Joining strings with `+`
  is such work: it copies the strings' bytes and counts no work units, so one instruction can copy
  up to the memory limit's bytes. Under the target's limits, 10,000 instructions of it take 0.14 s
  in a debug build on an Intel Core i7-11800H, a seventh of the time limit, which is why the
  instruction limit is that low.
- `chunk` reads the input as a precompiled chunk, as `load` reads one in binary mode, with no
  budget but the reader's own of 64 bytes for each byte of the chunk, which runs the verifier. For a
  chunk it reads, it checks that the prototype written with all its debug information reads back
  the same, and that a stripped chunk of it reads back and writes the same stripped chunk again.
  It loads the input with `Vm::load_binary` in a state with the `interpreter` target's libraries
  and limits, checks that the VM loads exactly the chunks the reader reads, or stops at the memory
  limit, and runs the function as `interpreter` does. It checks that no step gives a stale handle,
  which only a bug in Lunaferra raises. A step may give `InvalidCode`: the verifier checks the
  code's structure, not what a register holds when it runs, so a verified chunk can still break a
  rule about one, such as an `APPEND` to a register that holds a string, and the VM refuses that
  code as it runs (ADR-0073). One million runs from seed 0 took about 30 minutes in a debug build
  on an Intel Core i7-11800H.

At the first input that fails, the fuzzer stops and shrinks the input. It runs each smaller
candidate in a child process of its own: it deletes runs of bytes and lowers each byte toward 0,
and keeps each edit after which the input still fails in the same way (a panic, a crash, or a
hang). It saves the result as `fuzz/regressions/<target>/<hash>.bin`, where `<hash>` is the 64-bit
Fowler–Noll–Vo (FNV-1a) hash of its bytes in hex, so finding a failure again doesn't save a second
copy. Then it prints the command that replays the input in one process, where a panic shows its
location.

`cargo test` replays every saved input, each in a child process under the time limit, through the
test `every_input_saved_in_the_repository_runs_as_it_should` in `fuzz/tests/fuzzer.rs`. A saved
input of a target that checks Lunaferra's code must pass. The two fixture targets, `fixture-panic`
and `fixture-hang`, fail on purpose, to give the fuzzer's own tests something to find, and their
saved inputs must still fail as each is built to.

```bash
cargo xtask fuzz <target> --seed 0 --runs 100000
cargo xtask fuzz <target> --seed 0 --seconds 60
cargo xtask fuzz <target> --replay fuzz/regressions/<target>/<hash>.bin
cargo xtask fuzz --replay-saved
cargo xtask fuzz --list
```

Without a failure, a campaign stops once it has made its runs: 100,000, unless `--runs` says
otherwise. With `--seconds <n>`, it also stops once `n` seconds have passed, and with no `--runs`,
only the time stops it. It checks the time before each batch, so it can run past `n` seconds by up
to one batch. How many runs fit in the time depends on the machine, but run `n` still makes its
input from the seed `s + n`, so the seed in a report, with the same corpus, makes the failing input
again.
`cargo xtask fuzz --list` prints the name of each target that checks Lunaferra's code, one per
line, leaving out the fixtures, and CI fuzzes each one (see "Continuous integration" below).

`cargo xtask fuzz` with nothing after it lists every option and target. A target is a function in
`fuzz/src/target.rs` that takes an input's bytes, and it must keep no state from one input to the
next, because a child runs many inputs, and shrinking runs one again alone.

### `lunaferra-webtest`

The WebAssembly test module of the browser harness, in `xtask/webtest/` (M3.17). Rust's test harness
can't run in a browser, so this module, built for `wasm32-unknown-unknown`, runs the conformance and
extension scripts, the saved fuzz inputs, and the stored collection logs through `lunaferra`'s API,
and reports each result to the page that loaded it, `xtask/webtest/page.html`.
`cargo xtask test --target wasm32-unknown-unknown` serves the module and the page from a local HTTP
server written with the standard library, opens the page in a headless browser, and collects the
results (ADR-0027: a browser harness of Lunaferra's own). ADR-0076 settles how it reports and what
it leaves out:

- Its build script builds in the files it reads: `tests/conformance/`, with each twin's recorded
  `.out` file but not the twin, `tests/extensions/`, and `fuzz/regressions/`.
- It checks each script as the conformance runner does: it runs the script twice, each time from a
  state with the hash seed 0, no limits, every library, a clock fixed at the start of 1970, and a
  loader over the script's folder, and compares the output with the `.out` file, the two runs'
  collection logs with each other, and the log with the one stored in `logs/`.
- It runs each saved fuzz input under the limits of the fuzzer's `interpreter` target, and an
  input of the `chunk` target as a precompiled chunk, and passes it when it doesn't trap. It
  reports the inputs of the fuzzer's two fixtures, and `io.lua`, `os.lua`, and `files.lua`, which
  open files, as skipped.
- It exports only `main`, and each call returns the next byte of its report, or 0 after its end.
  The report is a line `run <path>` before each case, then `pass <path>`, `fail <path>: <why>`, or
  `skip <path>: <why>`, with the line feeds and other control characters of `<why>` escaped. The
  page calls `main` until it returns 0, and posts each line to the server.
- Its own tests run natively with `cargo test`, and check that every case passes there, except the
  ones it leaves out.

### `xtask`

Build tasks run with `cargo xtask`, written with the standard library alone:

- `cargo xtask coverage` (M0.3): builds the tests with `-C instrument-coverage` in
  `target/coverage/`, runs every test program with `--no-fail-fast`, even after one fails, merges
  the profiles with `llvm-profdata` from the `llvm-tools` component, and reads which lines and
  regions ran from `llvm-cov export`. A region is a span of code that the compiler counts as one
  unit, such as the body of one `if` branch. The command prints each crate's lines and regions,
  then each line and region that no test ran, and exits with status 1 unless the tests ran all of
  them. Stable Rust can't measure branch coverage, so regions stand in for it. Its rules for what
  counts:
  - It counts each crate's files outside its `tests/`, `benches/`, and `examples/` folders, so a
    `#[cfg(test)]` module beside the code counts, and an integration test doesn't. Doc tests don't
    run, because stable Rust can't instrument them.
  - A region counts as covered when any copy of its function ran it. A generic function has a copy
    for each type it is used with, and a library's code is compiled once for its unit tests and
    once for its integration tests. `llvm-cov report` scores a function by its one copy that ran
    the most regions, so a region that only another copy ran shows as missed there. A line counts
    as covered when `llvm-cov`'s view of the whole file, which adds up the counts of every copy,
    shows that it ran.
  - Every `?` is a region of its own, which runs only when it returns an error, so each `?` needs a
    test that makes it return one.
  - A program writes its profile when it ends through C's `exit`, as it does when `main` returns.
    On Windows, `std::process::exit` calls `ExitProcess`, which skips that step, so a binary whose
    code must count there returns its status from `main` (ADR-0078: `lunaferra` returns from
    `main`), and stops a script whose output fails through its output sink, not with an exit
    (ADR-0079: an output sink may stop the script).
  - On `aarch64-pc-windows-msvc`, the toolchain's `llvm-profdata` merges none of the profiles that
    the target's programs write, so no CI job measures coverage there, and the tests in
    `xtask/tests/coverage.rs` that measure a workspace are left out on it (M3.18).
- `cargo xtask record [script]` (M0.5): runs PUC-Rio Lua 5.5.1 on the reference scripts in
  `tests/conformance/reference/`, or on the one script named, and saves what each prints to
  standard output in a `.out` file beside it, such as `goto.out` for `goto.lua`. It reads the
  interpreter's path from `LUNAFERRA_PUC_LUA`, or finds `lua` on the `PATH`, and refuses an
  interpreter whose `lua -v` doesn't report 5.5.1. Its rules:
  - It runs each script as `lua -E goto.lua` from that folder, so Lua names the chunk `goto.lua`,
    as the twins require. `-E` makes Lua ignore `LUA_INIT`, `LUA_PATH`, and its other
    environment variables, which could change what a script prints, and each script reads an empty
    standard input. Since M3.9, it sets `TZ=UTC`, so a twin's local time is UTC, as the
    conformance runner's state has it (ADR-0068).
  - A named script must be one of the `.lua` files in `tests/conformance/reference/`, so it
    refuses the Lunaferra script `tests/conformance/goto.lua`.
  - It saves the `.out` files only after Lua has run every script and exited with status 0 each
    time. If any script stops with an error, it saves no `.out` file, and Lua's message appears on
    standard error.
  - It prints one line for each `.out` file, which says whether the file is `new`, `changed`, or
    `unchanged`, and leaves an unchanged file as it is.
- `cargo xtask fuzz [arguments]` (M0.4): builds `lunaferra-fuzz` and runs it with the arguments
  after `fuzz`, as the section above describes, and exits with its status. Unlike the other tasks,
  it leaves the report to the fuzzer.
- `cargo xtask test --target <triple>` (M3.17): runs the tests on any target in
  [`03-platforms.md`](03-platforms.md#how-tests-run-on-each-target), natively, in the Android
  emulator or on a device, in the iOS simulator, or in a headless browser through the harness
  above, and exits with status 1 unless every test passes.
  [`CONTRIBUTING.md`](../CONTRIBUTING.md#testing-on-other-targets) lists what each target needs
  installed. Its rules:
  - On Linux, Windows, and macOS, it runs
    `cargo test --workspace --locked --no-fail-fast --target <triple>`, which runs every test
    program even after one fails, so that its output names each one that failed, and prints
    whether it passed.
  - On Android and iOS, Cargo builds the test programs without running them, leaving out
    `lunaferra-cli`, `lunaferra-dap`, `lunaferra-lsp`, `lunaferra-webtest`, and `xtask`, and the
    task runs each one, from its crate's folder, with `CARGO_MANIFEST_DIR` naming that folder. It
    prints `pass` or `fail`, the program's name, and its crate's folder for each, then the counts.
    A test reads `CARGO_MANIFEST_DIR`, `CARGO_TARGET_TMPDIR`, and `CARGO_BIN_EXE_<name>` when it
    runs, and uses the path Cargo fixed when it compiled the test only when the variable isn't
    set, so that the same test finds its files on the host and on a device.
  - For Android, it finds the SDK through `ANDROID_HOME`, and the NDK through `ANDROID_NDK_HOME` or
    as the newest in the SDK's `ndk/` folder. Cargo links with the NDK's `clang` for API level 21,
    the oldest that NDK 28 links for. On the device, the task empties
    `/data/local/tmp/lunaferra`, copies into it every file and folder at the top of the workspace
    except the target folder and those whose names start with `.`, and copies into its `bin/` the
    test programs and the programs of the binary targets that Cargo built for them, today the
    fuzzer's. Each test program runs with `CARGO_TARGET_TMPDIR` naming the folder's `tmp/` and
    `CARGO_BIN_EXE_<name>` naming each binary's copy, set with `env`, because the shell can't set
    a name such as `CARGO_BIN_EXE_lunaferra-fuzz`. `adb` reaches the one device attached, or the
    one `ANDROID_SERIAL` names.
  - For iOS, it builds for `aarch64-apple-ios-sim` and runs each program with
    `xcrun simctl spawn`, in the simulator that is running, or the one that
    `LUNAFERRA_IOS_SIMULATOR` names.
  - For the web, it builds `lunaferra-webtest` in the release profile, serves the page and the
    module from 127.0.0.1 on a port the system picks, and opens the page in the browser that
    `LUNAFERRA_BROWSER` names, or the first it finds on the `PATH`, headless, with a new profile in
    `target/webtest/profile`. It prints each case's line, with the escapes of its reason written
    out, and the counts of cases passed, failed, and skipped. The run fails when a case fails, when
    the module traps, when the browser exits before the page posts the end, and when the browser
    sends nothing for 60 s, the time limit that stops a script that never ends.
- `cargo xtask bench` (M5.1): runs each script in `benches/lua/` on Lunaferra, and its Lua 5.5
  twin in `benches/lua/reference/` on PUC-Rio Lua 5.5.1, and reports the median of several runs.

## Automated checks

Every change passes these, locally and in CI, with the same flags:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo xtask coverage
cargo tree --workspace --edges normal,build,dev --target all --prefix none
```

The last command must list only Lunaferra's own crates, and CI fails when it lists any other
package. Once M7 lands, `lunaferra fmt --check` and
`lunaferra lint` also check every Lunaferra script in `tests/` and `benches/`, skipping the Lua 5.5
twins in `reference/` folders.

## Continuous integration

CodeQL scans the workflows and the Rust code on every push and pull request to `main`, and once a
week (`.github/workflows/codeql.yml`). Dependabot proposes each new Rust release for
`rust-toolchain.toml`, and each new release of an action that the workflows use, as a pull request
(`.github/dependabot.yml`).

The CI workflow, `.github/workflows/ci.yml` (M0.6), runs on the same pushes and pull requests. Each
automated check above is a job of its own on `ubuntu-latest`, so a pull request shows which check
failed:

| Job | What it runs |
| :- | :- |
| Format | `cargo fmt --all --check` |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Test | `cargo test --workspace --locked` |
| Documentation | `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` |
| Coverage | `cargo xtask coverage` |
| Dependencies | The `cargo tree` command above, and a check that each package it lists is named `lunaferra`, `lunaferra-<part>`, or `xtask` and is in this repository |
| Fuzz | `cargo xtask fuzz <target> --seed 0 --seconds 60` for each target that `cargo xtask fuzz --list` prints |

Each job installs the Rust version that `rust-toolchain.toml` pins, with its components, may only
read the repository's contents, and fails if it runs longer than 30 minutes. Every action is pinned
to a full commit hash. A target that checks Lunaferra's code joins the Fuzz job once it is in
`TARGETS` in `fuzz/src/target.rs`; today those are the `lexer`, `parser`, `compiler`,
`interpreter`, and `chunk` targets.

A job for each other target in [`03-platforms.md`](03-platforms.md#targets) runs
`cargo xtask test --target <triple>` there, or for `aarch64-linux-android` only builds the test
programs, and coverage also runs on Windows and macOS (ADR-0027: six platforms). The Test job
covers `x86_64-unknown-linux-gnu`:

| Job | Runner | What it runs |
| :- | :- | :- |
| Test (`aarch64-unknown-linux-gnu`) | `ubuntu-24.04-arm` | `cargo test` natively |
| Test (`x86_64-pc-windows-msvc`) | `windows-latest` | `cargo test` natively |
| Test (`aarch64-pc-windows-msvc`) | `windows-11-arm` | `cargo test` natively |
| Test (`aarch64-apple-darwin`) | `macos-latest` | `cargo test` natively |
| Test (`x86_64-apple-darwin`) | `macos-15-intel` | `cargo test` natively |
| Test (`x86_64-linux-android`) | `ubuntu-latest` | Each test program in the Android emulator |
| Build (`aarch64-linux-android`) | `ubuntu-latest` | `cargo test --no-run`, with the NDK's linker and the packages a device gets |
| Test (`aarch64-apple-ios-sim`) | `macos-latest` | A build of `lunaferra` for `aarch64-apple-ios`, then each test program in an iPhone simulator |
| Test (`wasm32-unknown-unknown`) | `ubuntu-latest` | The web harness in headless Google Chrome |
| Coverage (Windows) | `windows-latest` | `cargo xtask coverage` |
| Coverage (macOS) | `macos-latest` | `cargo xtask coverage` |

The Android jobs install NDK 28.2.13676358 with the SDK's `sdkmanager`. The x86-64 job also installs
the emulator and Google's system image for API level 36 on x86-64, gives the emulator KVM, makes the
virtual device in the folder that `ANDROID_AVD_HOME` names, where `avdmanager` and the emulator both
look, and boots it before the tests run: it prints whether the emulator can use KVM and the virtual
devices it finds, stops when the emulator quits or Android hasn't booted after 10 minutes, and
prints the emulator's log when a step fails. GitHub's AArch64 runners give no KVM, so the AArch64
job only builds the test programs, and the owner runs them on a device before each release
(ADR-0077: build the `aarch64-linux-android` tests in CI without running them), as
[`03-platforms.md`](03-platforms.md#what-each-target-needs) explains. The iOS job boots the first
iPhone simulator that Xcode lists. From M13.6 on, each JIT target also runs the forced pass and a
short differential fuzz run. The owner makes each job required before a merge to `main`. CI never
installs PUC-Rio Lua: it compares against the recorded `.out` files.

## Review checklists

**Every change:**

- The tests came with the code, assert exact results, and pass alone and in any order.
- No test was weakened, skipped, or deleted, and coverage is still 100%.
- The spec, the roadmap, and the status locations agree with the code, as the update map in
  [`CONTRIBUTING.md`](../CONTRIBUTING.md#documentation) lists.

**`unsafe` code:**

- It is inside a module that an accepted decision record allows (ADR-0013).
- Each block has a `// SAFETY:` comment that names the invariant it relies on.
- A test exercises it, and a test checks each invariant it relies on.

**Behavior kept from Lua 5.5:**

- A conformance script and its Lua 5.5 twin cover the change, with output recorded from PUC-Rio
  Lua 5.5.1, and the review reads the two side by side.
- An intended difference from PUC-Rio names its decision record, and its script is in
  `tests/extensions/`.

**The language:**

- The precedence property test in `crates/syntax/tests/expression.rs` still passes.
- [`specs/language.md`](specs/language.md) describes the change, its decision record is accepted,
  and a script in `tests/extensions/` covers it, with output written from the spec.

**Parsers, loaders, and limits:**

- Hostile-input tests cover the new path, a fuzz target reaches it, and each limit has a test one
  past its value.

**Diagnostics:**

- A new diagnostic takes the next free code, and no code is renamed or reused
  ([`specs/diagnostics.md`](specs/diagnostics.md)).

**Public API:**

- Each public item has a doc comment with an example, and a breaking change names its decision
  record.
