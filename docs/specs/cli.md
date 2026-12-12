# Subsystem: `lunaferra-cli`

`lunaferra-cli` builds the `lunaferra` command: one binary that runs scripts, checks them, manages
packages, and starts the editor servers, for Linux, Windows, and macOS on x86-64 and AArch64
(ADR-0027: six platforms, where the library alone serves Android, iOS, and the web). It parses its
own arguments, with no third-party parser (ADR-0002). It is the only crate that reads environment
variables, writes to standard output and standard error, or starts another program: `git`, to fetch
packages (ADR-0039, proposed: dependencies from paths and Git, pinned in a lock file). The first
command, `parse`, came in M1.10, and `run` in M2.15; each later command lands with its milestone.

## Why one binary

Users install one program and learn one set of conventions: the same flags for paths, output
format, and configuration on every command, and the same exit codes. Each command is a thin layer
over a library crate, so the binary holds little logic of its own and its behavior is tested where
the logic lives.

## Commands

| Command | Does | Lands in |
| :- | :- | :- |
| `lunaferra parse <file>` | Reports syntax errors; `--tree` prints the lossless tree | M1.10 |
| `lunaferra run [options] <script> [args...]` | Runs a Lunaferra script with every library, like PUC-Rio's `lua`, with `arg` set the same way; `-W`, `-e`, `-l`, `--sandbox`, and `--jit`. With no script, inside a package, runs its `src/main.lua` | M2.15, M3.14, M14.6 |
| `lunaferra check [paths...]` | Type checks files and reports `P`, `C`, and `T` diagnostics | M6.10 |
| `lunaferra lint [paths...]` | Runs the lint rules; `--fix` applies certain fixes | M7.6 |
| `lunaferra fmt [paths...]` | Formats files in place; `--check` reports instead | M7.6 |
| `lunaferra sast [paths...]` | Runs the security rules | M8.6 |
| `lunaferra lsp` | Starts the language server on standard input and output | M9.7 |
| `lunaferra dap` | Starts the debug adapter on standard input and output | M10.5 |
| `lunaferra new <path>` | Creates a package in a new folder: a manifest, `src/init.lua`, and `src/main.lua` | M14.6 |
| `lunaferra init` | Makes the current folder a package, leaving its files as they are | M14.6 |
| `lunaferra add <name> --path <folder>` | Adds a dependency to the manifest, keeping its comments and layout; `--git <url>` with `--version`, `--tag`, `--branch`, or `--rev`, and `--dev` for a dev-dependency | M14.6, M14.7 |
| `lunaferra remove <name>` | Removes a dependency from the manifest | M14.6 |
| `lunaferra fetch` | Resolves the dependencies, writes `Lunaferra.lock` if a choice changed, and fetches every locked commit | M14.6, M14.7 |
| `lunaferra update [names...]` | Resolves again, ignoring the lock file's choices for the named packages, or for all | M14.7 |
| `lunaferra tree` | Prints the dependency graph, with each package's version and source | M14.6 |
| `lunaferra vendor` | Copies every locked package into `vendor/`, for builds with no network and for hosts that bundle their packages | M14.8 |
| `lunaferra` | With no arguments, starts an interactive prompt when standard input is a terminal, and otherwise runs standard input as a script (ADR-0033) | M3.19 |

The checking commands share `--format text|json|sarif` and `--manifest <file>`. With no paths, they
check the files that `include` in the manifest's `[tools]` names; in a package without it, its
`src/`, `tests/`, and `examples/`; and otherwise every `.lua` file under the current directory.

The commands that read packages share `--locked`, which fails instead of changing
`Lunaferra.lock` ([`package.md`](package.md#the-lock-file-lunaferralock)), and `--offline`, which
starts no network operation and uses only the cache. They also read the `config.toml` files that
[`package.md`](package.md#configuration-configtoml) describes, as Cargo reads
`.cargo/config.toml`, and a flag wins over every file.

## Help and usage errors

Built in M1.10 as described here, in `crates/cli/src/args.rs`. `lunaferra --help`, or `-h`, prints
the help on standard output and exits with 0, and so does `--help` among a command's options. A
command line that names no command `lunaferra` has, or gives a command an option it doesn't know or
an argument too many or too few, is a usage error: the binary prints `lunaferra:`, what is wrong,
and the help on standard error, and exits with 2. So is an option of `run` that takes an argument,
`-e` or `-l`, with none after it, or with one that starts with `-`, as in `lua`:
`option '-e' needs an argument`. Until the prompt of M3.19, `lunaferra` with no
arguments is the usage error `no command given`.

The arguments are `OsString`s, so a file's name need not be valid UTF-8; a message shows each run
of bytes in a name that isn't valid UTF-8 as U+FFFD. An argument that starts with `-` and has more
after it is an option, so a lone `-` is a file's name, not standard input.

## `lunaferra parse`

Built in M1.10 as described here, in `crates/cli/src/parse.rs`. `lunaferra parse <file>` reads the
file as `lua` reads a script, so a UTF-8 byte order mark and a first line that starts with `#` are
trivia, the bytes between tokens that the parser skips, as it skips spaces and comments. It
reports each of the file's lexical and syntax errors on standard error, in the text format of
[`diagnostics.md`](diagnostics.md#the-text-format):

```text
broken.lua:2:1: error[P0013]: 'then' expected near 'print'
2 | print(x)
  | ^^^^^
```

- The errors come in the order PUC-Rio Lua 5.5.1's parser meets them, so the first is the one
  PUC-Rio's `lua` reports for the same file. The command exits with 1 when the file has an
  error, and prints nothing and exits with 0 when it has none.
- It reads under the default limits of `lunaferra-syntax`, the sandbox's, so a file over 16 MB,
  16,777,216 bytes, is one it can't read, with status 2. It stops reading one byte past the limit,
  so a file that never ends, such as `/dev/zero`, takes no more memory than that. A file whose
  lexing and parsing would take more memory than the default budget, 2,952,790,016 bytes, is
  refused the same way, with the syntax crate's message, such as
  `lunaferra: cannot read 'f.lua': reading the source takes more memory than the budget of
  2952790016 bytes`, though every kind of 16 MB input measured reads within it
  ([`syntax.md`](syntax.md#the-budget-for-the-memory-of-reading-a-source)).
- `--tree` prints the lossless tree on standard output, before the errors, for a file with errors
  too. That is the syntax tree that keeps every byte of the file, which the formatter and the
  language server will read ([`syntax.md`](syntax.md#lossless-tree)). Each node, token, and piece
  of trivia takes a line, indented two spaces for each node it is in. A node's line gives its
  kind, and a token's its kind, its span in bytes, and its bytes, quoted; the token's leading
  trivia, then its trailing trivia, follow it one level deeper, in the same form. The tree of
  `local x = 1` and a line break is:

  ```text
  Chunk
    Block
      LocalStat
        Local 0..5 "local"
          trailing Whitespace 5..6 " "
        AttNameList
          AttName
            Name 6..7 "x"
              trailing Whitespace 7..8 " "
        Equal 8..9 "="
          trailing Whitespace 9..10 " "
        ExprList
          LiteralExpr
            Integer 10..11 "1"
    Eof 12..12 ""
      leading LineBreak 11..12 "\n"
  ```

  The kinds are the names of the variants of `NodeKind`, `TokenKind`, and `TriviaKind` in
  `lunaferra-syntax`. In the quotes, `"` and `\` are escaped, each character a terminal wouldn't
  show as itself is written as Rust's `char::escape_debug` writes it, such as `\n` or `\u{feff}`,
  and each byte that isn't part of valid UTF-8 as `\x` and two hexadecimal digits, such as `\xff`.
  So writing out the quoted bytes in order, each token's leading trivia first, gives back the file.
  The printer walks the tree with a stack of its own, so no depth of nesting can overflow the call
  stack.
- The options and the file come in any order, and after `--`, every argument is the file, so
  `lunaferra parse -- --tree` reads a file named `--tree`.

A command's output, such as the help and the tree, goes to standard output, and its diagnostics and
errors go to standard error once that output is written, as `rustc` and `luac` write theirs. So
`lunaferra parse --tree f.lua > tree.txt` saves the tree and still shows the errors. Standard output
is buffered, and a write to it that fails, such as to a pipe whose reader has closed, ends the
command with `lunaferra: cannot write the output:` and the reason, and status 2.

## `lunaferra run`

Built in M2.15 as described here, in `crates/cli/src/run.rs` (ADR-0057: a chunk's arguments, and a
script run as `lua` runs one). `lunaferra run [options] <script> [args...]` runs a script as
PUC-Rio's `lua` runs one, in a state with the base library, the only library built then, made with
the embedding API's `Options::default()`. Since M3.20 it makes the state with `Options::trusted()`:
every library, every file, and no memory, instruction, or source-size limit, as `lua` has them
(ADR-0030: finite limits by default, with `Options::trusted()` for `run`; ADR-0075: a trusted
state reaches every file). The script's own file is still read under `lunaferra-syntax`'s default
limits, as the next points say.

- The options come before the script: `-e`, `-l`, and `-W`, which the points below describe,
  `--sandbox`, and `--help`, which prints the help. The script's name ends them, and every argument
  after it goes to the script, whatever it looks like, so `lunaferra run main.lua --help` gives
  `--help` to `main.lua`. After `--`, the next argument is the script. Without a script, `run` runs
  the code of its `-e` options and ends, as `lua -e` does; without an `-e` either, it is the usage
  error `no script to run`, until M14.6 makes it run a package's `src/main.lua`. A lone `-` names a
  file, as the rule above says, where `lua` reads standard input. `lua`'s `-i`, `-v`, and `-E` are
  not options of `run`, so each is the usage error `unknown option`.
- It reads the script as `parse` reads a file, so a file over 16 MB is one it can't read, with
  status 2. As `lua` does, it skips a UTF-8 byte order mark and a first line that starts with `#`,
  such as a `#!` line, and keeps that line's line feed, so line numbers stay the file's. The chunk's
  name is `@` and the path as the command line gives it, so messages name the script as the user
  wrote it: `lunaferra run src/main.lua` reports `src/main.lua:3:`.
- The global `arg` holds the command line as `lua` sets it: the script at `arg[0]`, the arguments
  after it at `arg[1]` and up, and the program's name and the arguments before the script at
  `arg[-1]` and down (ADR-0024: `arg` keeps Lua's layout). Without a script, the program's name is
  at `arg[0]`, and every argument after it at 1 and up, as `lua` puts them. The script also gets
  the arguments after it as `...`, read back from `arg` once `LUNAFERRA_INIT` and the options have
  run, as the points below say. Each is a string of the bytes the operating system gives, so an
  argument that isn't valid UTF-8 keeps its bytes on Unix. For `lunaferra run -W main.lua a b`,
  `...` holds `a` and `b`, and `arg` holds:

  ```text
  arg[-3]  lunaferra
  arg[-2]  run
  arg[-1]  -W
  arg[0]   main.lua
  arg[1]   a
  arg[2]   b
  ```

- What the script prints goes to standard output as each `print` ends, as `lua` flushes its output
  after each, and the finalizers that run when the script ends print too. A write that fails, such
  as to a pipe whose reader has closed, ends the binary at once with
  `lunaferra: cannot write the output:`, the reason, and status 2, and the finalizers still waiting
  don't run. `lua` stops there too: the signal `SIGPIPE`, which Unix sends a program that writes to
  a pipe with no reader, ends it.
- Warnings start off, as in `lua`. With `-W`, or after `warn("@on")`, each goes to standard error
  as `Lua warning: ` and the warning, and `warn("@off")` turns them off again. As `lua` does, `run`
  turns them off once `LUNAFERRA_INIT` has run, whatever it did with them, and `-W` turns them on
  where it stands among `-e` and `-l`, so `-e "warn('x')" -W` shows no warning.
- A script that doesn't compile, or raises an error that nothing catches, writes `lunaferra:` and
  the message to standard error, after its output, and exits with 1, and so does the code of `-e`,
  `-l`, or `LUNAFERRA_INIT`, which then stops the run before the script. `lua` adds a stack
  traceback, which `run` doesn't print.
- Built in M3.9 (ADR-0068: `lunaferra run` grants every file and the rest of `os`, and exits with
  the status of `os.exit`): the state gets `FileAccess::Unrestricted` and the rest of `os`, so the
  script reaches every file, command, and temporary file the process may, as under `lua`. What it
  writes to `io.stdout` or with `io.write` goes to standard output in order with what it prints,
  what it writes to `io.stderr` goes to standard error, and `io.stdin`, `io.read`, and `dofile` or
  `loadfile` without a name read standard input. `os.exit(n)` ends the binary with the status n, of
  which Unix keeps the low 8 bits. With `os.exit(n, true)` the state is dropped first, which runs
  the finalizers still waiting, as `lua_close` runs them; without it, none runs, as C's `exit` ends
  `lua`. Either way, `os.exit` writes what the open files' buffers hold first.
- Built in M3.10 (ADR-0070: the host's loader, the default path, and two searchers): the state gets
  `package` and `require` with `FileAccess::Unrestricted` as its loader, so `require` finds a
  script's modules in `./?.lua` and `./?/init.lua` from the current folder, as `lua` finds them,
  but not the modules of a Lua 5.5 installation, which `lua`'s default path also searches.
- Built in M3.11 (ADR-0072: the `debug` library, granted with `Options::debug`): the state gets
  `debug`, as `lua` has it. `debug.debug` reads its commands from standard input and writes its
  prompt and errors to standard error, and a traceback of the script's main thread ends with
  `[C]: in ?`, as under `lua`.
- Built in M3.12 (ADR-0073: precompiled chunks only when the host grants them): the state gets
  precompiled chunks, so the script may load and dump precompiled chunks, and the script
  itself may be one, as `string.dump` writes it, read with `ChunkMode::TextOrBinary`. As
  `luaL_loadfilex` does, `run` drops the line feed of a first line that starts with `#` when a
  precompiled chunk follows it, so `#!` and a chunk make a script that runs. A precompiled script
  holds no source, so its errors show their message and hint without a source line.
- Built in M3.13 (ADR-0074: libraries granted with a set of flags): the state gets
  `Libraries::ALL`, every library, with `FileAccess::Unrestricted` as the policy of every
  function that names a file, which grants what the four items above describe.
- Built in M3.14, in the order of `lua`'s `pmain`: `run` sets `arg`, runs `LUNAFERRA_INIT`, takes
  the options `-e`, `-l`, and `-W` in the order given, and only then reads the script, compiles
  it, reads its arguments from `arg`, and runs it. So an `-e` can write the script's file, and a
  script that can't be read is reported after the options' output.
- Built in M3.14: `-e code` runs the code in a chunk named `=(command line)`, as text only, as
  `lua`'s `dostring` reads it, so its errors read `(command line):1:`. The code may follow the
  option at once, as in `-eprint(1)`, and so may the name of `-l`.
- Built in M3.14: `-l mod` calls the global `require` with `mod`, and stores its first result in
  the global `mod`, and `-l g=mod` stores it in `g`. Without `=`, a version after the name's first
  `-` is left out of the global's name, as Lua 5.5.1's `lua` leaves it out, so `-l json-2` stores
  `require("json-2")` in `json`. `run` calls `require` itself, as `lua` calls it from C, so an
  error it raises names no place: `lunaferra: module 'x' not found:` and the paths it tried. It
  reads `require` and sets the global with the global table's metamethods, as `lua_getglobal` and
  `lua_setglobal` do, and a `require` that holds no function gives `attempt to call a nil value`,
  or the type of what it holds.
- Built in M3.14 (ADR-0024: `run` reads `LUNAFERRA_INIT`): the code of `LUNAFERRA_INIT` runs after
  `arg` is set and before the options, in a chunk named `=LUNAFERRA_INIT`, as text only. When the
  value is `@` and a file's name, `run` reads that file as it reads a script, a precompiled chunk
  included, in a chunk named `@` and the name, and a file it can't read ends the run with status 2.
  On Windows, a name that isn't valid Unicode names no file. `run` reads neither `LUA_INIT_5_5` nor
  `LUA_INIT`.
- Built in M3.14: the script gets as `...` the values of `arg` from `arg[1]` to `arg[#arg - 1]`,
  read raw, as `lua`'s `pushargs` reads `arg[1]` to `arg[#arg]`, since `#` counts from 0 here
  (ADR-0023: indexes that start at 0). So `-e "arg[1] = 'x'" main.lua a` gives `main.lua` the
  argument `x`. `arg` is read as a global, and its length with `__len`, as `lua` reads them, so an
  `arg` that isn't a table gives `'arg' is not a table`, and a length that isn't an integer gives
  `object length is not an integer`. `run` reads no more than 1,000,000 arguments, PUC-Rio Lua
  5.5.1's `LUAI_MAXSTACK`, and refuses more with `stack overflow (too many arguments to script)`,
  the message of `lua`'s `luaL_checkstack`. Fewer can still overflow the VM's stack of 1,000,000
  slots, which holds the function, its arguments, and the registers of the script's chunk (the
  slots for its locals and temporary values), and then give `stack overflow`: a chunk of three
  registers takes 999,996 arguments, and fails with 999,997. The point where one message gives way
  to the other differs from `lua`'s, which also counts the slots its stack already uses, a number
  the embedding API doesn't show.
- Built in M3.14 (ADR-0030: `--sandbox` uses the defaults): `--sandbox` makes the state with
  `Options::default()`: `Libraries::SAFE`, no file, and the finite limits, 256 MB of memory,
  1,000,000,000 instructions for each call `run` makes into the state, such as the one that runs
  the script, and 16 MB of source for a chunk the script loads. It keeps the process's standard
  streams, so `print` still writes to standard output. A sandboxed script has no `io`, so
  `io.open` raises `attempt to index a nil value (global 'io')`, and its `require` finds no file,
  so `-l mod` gives `module 'mod' not found`. `run` reads the script and the file of
  `LUNAFERRA_INIT` as text only, as a default state reads every chunk, so a precompiled one gives
  `attempt to load a binary chunk (mode is 't')`. `LUNAFERRA_INIT` still runs, in the sandboxed
  state.
- Built in M2.21, in `failure` in `crates/cli/src/run.rs`: after a runtime error's message come
  where it points in the script and its hint, in the text format of
  [`diagnostics.md`](diagnostics.md#the-text-format) (ADR-0029: runtime errors with their source
  line, a caret, and a hint):

  ```text
  lunaferra: main.lua:3: attempt to index a nil value (local 't')
   --> main.lua:3:7
  3 | print(t.x)
    |       ^^^
  ```

  The location's offsets count from where the code starts, after a byte order mark and a `#` line,
  so the lines are the file's, but a byte order mark takes no column, where `parse` counts its
  three bytes. Only an error in the script's own chunk shows a source line, since `run` holds no
  other chunk's source: an error in a chunk the script loaded with `load` shows its message and its
  hint alone, and so does an error in the code of `-e`, every chunk of which shares one name, or of
  `LUNAFERRA_INIT`. A chunk that the script loads under the script's own chunk name, `@` and its
  path, can't be told apart from the script, so an error in it shows the script's line at its
  offsets.

## The interactive prompt (ADR-0033)

ADR-0033 (an interactive prompt in M3) gives learners a place to try code before they write a file.

- A line that parses as an expression prints its value, written as an f-string's `!r` writes it,
  as Python's prompt does. A chunk that isn't finished continues after a `...` prompt.
- Each line compiles as if `global *` covered its top level, into a table for the session that
  falls back to the real globals, so a name one line assigns is there on the next.
- Errors print with their source line, a caret, and a hint (ADR-0029).
- `lunaferra -i` starts the prompt whatever standard input is, as `lua -i` does, so tests can pipe
  lines into it.
- Line editing is the terminal's own: arrow-key history needs raw mode, which takes `unsafe`
  system calls, and the backlog holds it.
- The prompt and `lunaferra run` use `Options::trusted()`, and `--sandbox` the defaults (ADR-0030).

## Exit status

| Status | Meaning |
| :- | :- |
| 0 | Success, and no diagnostic at error severity |
| 1 | A diagnostic at error severity, a script that raised an error, or a package command that failed: a version conflict, a lock file that `--locked` kept from changing, or a fetch that Git couldn't finish |
| 2 | A usage error, a file that couldn't be read, or output that couldn't be written, such as to a pipe whose reader has closed |
| n | `lunaferra run` passes on the status from `os.exit(n)` |

## Environment

`lunaferra` reads `NO_COLOR`, which turns off colored output, and, since M3.14, `LUNAFERRA_INIT`
for `lunaferra run`, which works as `LUA_INIT` does for PUC-Rio's `lua`: a chunk of Lunaferra code,
or `@` followed by a file name, run before the options and the script. It doesn't read
`LUA_INIT_5_5` or `LUA_INIT`, which hold Lua 5.5 code (ADR-0024: the details Python's operators and
0-based indexes leave open). The package commands read `LUNAFERRA_HOME`, the folder of the package
cache, and when it isn't set, `HOME`, or `USERPROFILE` on Windows, to find `.lunaferra` in the home
folder. They start `git` from the `PATH`. `lunaferra` reads no other environment variable.

## Invariants

1. Every command exits with a status from the table above.
2. No argument list makes the binary panic.
3. `lunaferra run` prints what PUC-Rio's `lua` prints for the script's Lua 5.5 twin and the same
   arguments.
4. At the interactive prompt, a name one line assigns has its value on every later line.
5. No package command runs code from a package: fetching, vendoring, and resolving read files
   only.
6. With `--locked`, no command changes `Lunaferra.lock`, and with `--offline`, no command starts a
   network operation.

## Tests

- End-to-end tests in `crates/cli/tests/` run the built binary with real arguments and files, and
  check its output and exit status. `tests/parse.rs` runs `parse` on valid and broken files, with
  and without `--tree`, every script in `tests/conformance/`, a missing file, and a folder.
  `tests/hostile_parse.rs` gives it a file of exactly 16 MB and one a byte longer, `/dev/zero`, a
  file whose name isn't valid UTF-8, a file with a sequence that would clear a terminal, and one
  line of 20,000 errors, whose text stays within a few hundred bytes for each. `tests/run.rs` runs
  `run` on scripts that read `arg` and `...`, with an argument that isn't valid UTF-8, that warn
  with and without `-W`, that raise an error or don't compile, that start with a `#` line or a byte
  order mark, that are precompiled chunks, alone or after a `#` line, and that leave finalizers for
  the end; on runtime errors with and without a hint, on
  an operand's line after the message's, in a chunk the script loaded, under a path the message
  cuts, and on a line that is 20,000 bytes long and holds an escape sequence; on a missing file, a
  folder, and a file of exactly 16 MB and one a byte longer; and with a standard output that is a
  closed pipe. It also checks that a line shows as soon as the script prints it. Since M3.9, it
  checks the status of `os.exit` with and without a code, its low 8 bits on Unix, the finalizers
  that run only when the script asks to close the state, and a file's buffer written before the
  binary ends; standard input read by `io.read`, `io.lines`, `dofile`, and `loadfile`, standard
  error written by `io.stderr`, and `io.write` in order with `print`; a file outside the script's
  folder, `os.execute` and `io.popen` with exit codes and a signal, `os.tmpname`, and `io.tmpfile`;
  and a missing folder for temporary files and a command too long to start. Since M3.14, it checks
  `-e` and `-l` in the order given, with their argument in the option itself, `-e` without a
  script, `-l` with `g=mod` and with a version, a module it can't find, a `require` that holds no
  function, and a global table whose `__newindex` refuses the module; an error in `-e`; a script
  that `-e` writes, and one missing after `-e` printed; the arguments read back from `arg`, an
  `arg` that isn't a table, a length that isn't an integer or is past the limit, and the
  metamethods of the global table and of `arg`; warnings turned off before the options and on at
  `-W`; `LUNAFERRA_INIT` as code, as a file, as a file that fails, and as one that is missing, and
  `LUA_INIT` and `LUA_INIT_5_5` ignored; and with `--sandbox`, `io.open` refused, each default
  limit, `-l` that finds no file, and precompiled chunks refused. The binary pass runs
  each conformance script from a copy in a folder of its own, where the files it makes go, and since
  M3.10 beside a copy of the folder of the modules it requires, named after it. `tests/cli.rs`
  checks the help, each usage error, `-e` and `-l` among them, and a standard output that is a
  closed pipe, both when the buffer is flushed and while the tree is written. Unit tests beside the
  code check the argument parser, the text format, the tree printer, the bounded read, and the
  parts of `run`: where a script's code starts, what `arg` gets, with and without a script, the
  chunk's name, the global and the module that `-l` names, and the warnings. Every test that runs
  the binary removes `LUNAFERRA_INIT` from its environment, so the tests don't depend on the
  environment they run in.
- Invariants 1 and 2: the property test `exits_with_a_status_from_the_table_for_every_argument_list`
  in `crates/cli/tests/cli.rs` runs the binary on 256 generated lists of up to five arguments, built
  from every command and option, `-e`, `-l`, and `--sandbox` among them, and from files of each kind
  `parse` and `run` meet, and checks that
  each exits with 0, 1, or 2, never with the 101 of a panic.
- Invariant 3: the conformance runner's binary pass,
  `every_conformance_script_prints_what_puc_rio_printed_for_its_twin` in `crates/cli/tests/run.rs`,
  runs each conformance script through the binary from the script's folder, and checks that it
  prints its twin's `.out` file, writes nothing to standard error, and exits with 0.
- Invariant 4: an end-to-end test pipes lines into `lunaferra -i`, assigning in one line and reading
  in the next (M3.19).
- Invariants 5 and 6: end-to-end tests run the package commands on local Git repositories that the
  tests create, as [`package.md`](package.md#tests) describes (M14.6, M14.7).
