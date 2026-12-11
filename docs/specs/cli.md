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
| `lunaferra run <script> [args...]` | Runs a Lunaferra script with every library, like PUC-Rio's `lua`, with `arg` set the same way; `-W`, `-e`, `-l`, `--sandbox`, and `--jit`. With no script, inside a package, runs its `src/main.lua` | M2.15, M3.14, M14.6 |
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
and the help on standard error, and exits with 2. Until the prompt of M3.19, `lunaferra` with no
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
script run as `lua` runs one). `lunaferra run [-W] <script> [args...]` runs a script as PUC-Rio's
`lua` runs one, in a state with the base library, the only library built then, made with the
embedding API's `Options::default()`. Since M3.20 it makes the state with `Options::trusted()`:
every library, every file, and no memory, instruction, or source-size limit, as `lua` has them
(ADR-0030: finite limits by default, with `Options::trusted()` for `run`; ADR-0075: a trusted
state reaches every file). The script's own file is still read under `lunaferra-syntax`'s default
limits, as the next points say.

- The options come before the script: `-W` turns warnings on, and `--help` prints the help. The
  script's name ends them, and every argument after it goes to the script, whatever it looks like,
  so `lunaferra run main.lua --help` gives `--help` to `main.lua`. After `--`, the next argument is
  the script. Without a script, `run` is the usage error `no script to run`, until M14.6 makes it
  run a package's `src/main.lua`. A lone `-` names a file, as the rule above says, where `lua` reads
  standard input.
- It reads the script as `parse` reads a file, so a file over 16 MB is one it can't read, with
  status 2. As `lua` does, it skips a UTF-8 byte order mark and a first line that starts with `#`,
  such as a `#!` line, and keeps that line's line feed, so line numbers stay the file's. The chunk's
  name is `@` and the path as the command line gives it, so messages name the script as the user
  wrote it: `lunaferra run src/main.lua` reports `src/main.lua:3:`.
- The global `arg` holds the command line as `lua` sets it: the script at `arg[0]`, the arguments
  after it at `arg[1]` and up, and the program's name and the arguments before the script at
  `arg[-1]` and down (ADR-0024: `arg` keeps Lua's layout). The script also gets the arguments after
  it as `...`. Each is a string of the bytes the operating system gives, so an argument that isn't
  valid UTF-8 keeps its bytes on Unix. For `lunaferra run -W main.lua a b`, `...` holds `a` and
  `b`, and `arg` holds:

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
  as `Lua warning: ` and the warning, and `warn("@off")` turns them off again.
- A script that doesn't compile, or raises an error that nothing catches, writes `lunaferra:` and
  the message to standard error, after its output, and exits with 1. `lua` adds a stack traceback,
  which `run` doesn't print.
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
  hint alone. A chunk that the script loads under the script's own chunk name, `@` and its path,
  can't be told apart from the script, so an error in it shows the script's line at its offsets.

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

`lunaferra` reads `NO_COLOR`, which turns off colored output, and, from M3.14, `LUNAFERRA_INIT`
for `lunaferra run`, which works as `LUA_INIT` does for PUC-Rio's `lua`: a chunk of Lunaferra code,
or `@` followed by a file name, run before the script. It doesn't read `LUA_INIT_5_5` or `LUA_INIT`,
which hold Lua 5.5 code (ADR-0024: the details Python's operators and 0-based indexes
leave open). The package commands read `LUNAFERRA_HOME`, the folder of the package cache, and
when it isn't set, `HOME`, or `USERPROFILE` on Windows, to find `.lunaferra` in the home folder.
They start `git` from the `PATH`. `lunaferra` reads no other environment variable.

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
  and a missing folder for temporary files and a command too long to start. The binary pass runs
  each conformance script from a copy in a folder of its own, where the files it makes go, and since
  M3.10 beside a copy of the folder of the modules it requires, named after it. `tests/cli.rs`
  checks the help, each usage error, and a standard output that is a closed pipe, both when the
  buffer is flushed and while the tree is written. Unit tests beside the code check the argument
  parser, the text format, the tree printer, the bounded read, and the parts of `run`: where a
  script's code starts, what `arg` gets, the chunk's name, and the warnings.
- Invariants 1 and 2: the property test `exits_with_a_status_from_the_table_for_every_argument_list`
  in `crates/cli/tests/cli.rs` runs the binary on 256 generated lists of up to five arguments, built
  from every command and option and from files of each kind `parse` and `run` meet, and checks that
  each exits with 0, 1, or 2, never with the 101 of a panic.
- Invariant 3: the conformance runner's binary pass,
  `every_conformance_script_prints_what_puc_rio_printed_for_its_twin` in `crates/cli/tests/run.rs`,
  runs each conformance script through the binary from the script's folder, and checks that it
  prints its twin's `.out` file, writes nothing to standard error, and exits with 0.
- Invariant 4: an end-to-end test pipes lines into `lunaferra -i`, assigning in one line and reading
  in the next (M3.19).
- Invariants 5 and 6: end-to-end tests run the package commands on local Git repositories that the
  tests create, as [`package.md`](package.md#tests) describes (M14.6, M14.7).
