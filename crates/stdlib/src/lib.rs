//! `lunaferra-stdlib` implements Lunaferra's standard libraries: those of Lua 5.5, with positions
//! that count from 0, and the `list`, `tuple`, and `set` libraries that Lunaferra adds, as the
//! [standard library spec] describes. It builds on `lunaferra-vm`, whose native functions it
//! writes, and on `lunaferra-math` for the math functions, and the `lunaferra` crate, which hosts
//! depend on, puts the base, string, table, `list`, `tuple`, `set`, `math`, `utf8`, and
//! `coroutine` libraries and the time functions of `os` in each state, and `io`, the rest of `os`,
//! `package`, and `debug` in each state its host grants them.
//!
//! The base library is built (M2.13), with `format` (M3.4), the string library's functions from
//! `byte` to `upper` (M3.3), with `format` (M3.4), `pack`, `packsize`, and `unpack` (M3.5), and
//! `join` (M3.15), the table library (M3.6), the `math` and `utf8` libraries (M3.7), the
//! `coroutine` library (M3.8), the `list`, `tuple`, and `set` libraries (M3.15), the `io` and
//! `os` libraries, with `dofile` and `loadfile` (M3.9), the `package` library and `require`
//! (M3.10), the modules a host adds for `require` (M3.23), and the `debug` library (M3.11); the
//! other libraries come in M3 of the [roadmap].
//!
//! # The parts
//!
//! - [`open_base`] puts the base library in a [`Vm`](lunaferra_vm::Vm): `assert`,
//!   `collectgarbage`, `error`, `getmetatable`, `ipairs`, `load`, `next`, `pairs`, `pcall`,
//!   `print`, `rawequal`, `rawget`, `rawlen`, `rawset`, `select`, `setmetatable`, `tonumber`,
//!   `tostring`, `type`, `warn`, `xpcall`, `_G`, and `_VERSION`, and `format`, which Lunaferra
//!   adds (ADR-0026). `format(value, spec)` writes a value as an f-string's field with that spec
//!   writes it, by Python's format specification mini-language (ADR-0061). `ipairs` and `pairs`
//!   walk a list or a tuple to its length, `nil` included, and `rawlen` gives a collection's length
//!   (ADR-0063). [`open_io`] adds `dofile` and `loadfile`, under the file access policy
//!   (ADR-0054).
//! - [`open_string`] puts the string library in a [`Vm`](lunaferra_vm::Vm): the table `string`,
//!   with `byte`, `char`, `find`, `format`, `gmatch`, `gsub`, `len`, `lower`, `match`, `rep`,
//!   `reverse`, `sub`, `upper`, `pack`, `packsize`, `unpack`, and `join`, which Lunaferra adds, and
//!   a metatable for strings whose `__index` is that table, so that `s:upper()` calls
//!   `string.upper(s)` and `(", "):join(xs)` joins the strings of a collection. It has `dump`
//!   only when the host granted binary chunks with
//!   [`Vm::set_binary_chunks`](lunaferra_vm::Vm::set_binary_chunks) before opening it; only then do
//!   `load`, `loadfile`, `dofile`, and `require` read a precompiled chunk (ADR-0073).
//! - [`open_table`] puts the table library in a [`Vm`](lunaferra_vm::Vm): the table `table`, with
//!   `concat`, `create`, `insert`, `pack`, `unpack`, `remove`, `move`, and `sort`, whose positions
//!   are PUC-Rio's minus 1, so that a negative one names a negative key, and whose `sort` is
//!   PUC-Rio's quicksort, with its random pivots drawn from the state's seed (ADR-0062).
//! - [`open_math`] puts the math library in a [`Vm`](lunaferra_vm::Vm): the table `math`, with
//!   `abs` through `type`, `pi`, `huge`, `maxinteger`, and `mininteger`, and `random` and
//!   `randomseed`, which share PUC-Rio's xoshiro256** generator, first seeded from the state's seed
//!   (ADR-0064). `math.random(m, n)` draws from m to n − 1, as PUC-Rio's `math.random(m, n - 1)`
//!   draws.
//! - [`open_utf8`] puts the `utf8` library in a [`Vm`](lunaferra_vm::Vm): the table `utf8`, with
//!   `offset`, `codepoint`, `char`, `len`, `codes`, and `charpattern`, whose byte positions count
//!   from 0, and whose `offset` counts characters from 0 (ADR-0064).
//! - [`open_coroutine`] puts the `coroutine` library in a [`Vm`](lunaferra_vm::Vm): the table
//!   `coroutine`, with `create`, `resume`, `running`, `status`, `wrap`, `yield`, `isyieldable`, and
//!   `close`, on the VM's threads (ADR-0053). `coroutine.running()` gives the main thread as a
//!   thread value of its own, and a function that `wrap` makes raises its coroutine's error with
//!   the position of its caller, as PUC-Rio's does (ADR-0065).
//! - [`open_list`], [`open_tuple`], and [`open_set`] put the `list`, `tuple`, and `set` libraries
//!   in a [`Vm`](lunaferra_vm::Vm): each a table of Python's methods for its type, which builds a
//!   collection when called, as `list((1, 2))` does, and a metatable shared by every value of the
//!   type, whose `__index` is the table, so that `xs:append(v)` calls `list.append(xs, v)`
//!   (ADR-0063). `list.sort` is a stable merge sort, as Python's is.
//! - [`open_io`] puts the `io` library in a [`Vm`](lunaferra_vm::Vm) under a [`FileAccess`]
//!   policy: the table `io`, with `close`, `flush`, `input`, `lines`, `open`, `output`, `popen`,
//!   `read`, `tmpfile`, `type`, `write`, and the standard files, which go through the host's output
//!   sink, error sink, and input source; file handles, userdata shown by their IDs, as `file (#4)`;
//!   and the base functions `dofile` and `loadfile` (ADR-0068). Under a directory's policy, a path
//!   that leaves the directory raises `path outside the allowed directory`.
//! - [`open_os`] puts the `os` library in a [`Vm`](lunaferra_vm::Vm): its time functions, `clock`,
//!   `date`, `difftime`, and `time`, which read the state's clock and its local time zone, for
//!   [`Os::Time`]; `execute`, `exit`, `getenv`, `remove`, `rename`, `setlocale`, and `tmpname`,
//!   whose files follow the [`FileAccess`] it gets, for [`Os::System`]; and both for [`Os::All`].
//!   `os.exit` raises [`Error::Exit`](lunaferra_vm::Error::Exit), which ends no process
//!   (ADR-0068).
//! - [`open_package`] puts the `package` library and the global `require` in a
//!   [`Vm`](lunaferra_vm::Vm): the table `package`, with `loaded`, `preload`, `path`, `cpath`,
//!   `config`, `searchers`, `searchpath`, and `loadlib`. Its Lua searcher and `searchpath` open
//!   files through a [`Loader`], the host's, which [`FileAccess`] implements under its policy.
//!   `package.searchers` holds the preload searcher and the Lua searcher, at 0 and 1,
//!   `package.path` is `./?.lua;./?/init.lua`, and `package.loadlib` loads no library (ADR-0070).
//! - [`add_module`] and [`add_source_module`] add the host's modules, which `require` finds before
//!   any other, in every state, and [`open_require`] puts in a state without `package` a `require`
//!   that finds them alone. They load into the registry's `_HOST_MODULES`, which no script
//!   reaches, and a name no module answers raises `module 'x' not found`, as
//!   [`Error::ModuleNotFound`](lunaferra_vm::Error::ModuleNotFound) with the hint of the closest
//!   module the host added when the error leaves the script (ADR-0036, ADR-0071).
//! - [`open_debug`] puts the `debug` library in a [`Vm`](lunaferra_vm::Vm): the table `debug`,
//!   with every function of §6.10 of the Lua 5.5 manual, on the VM's stack levels and hooks. Its
//!   locals, upvalues, and user values count from 0, `debug.upvalueid` returns an integer ID, and
//!   a hook runs as a plain call that can't yield (ADR-0072). It reads and changes any local,
//!   upvalue, and metatable, so a host that runs untrusted scripts leaves it out.
//! - [`argument_error`] gives the error of a native function's bad argument, worded as the
//!   libraries word theirs, for a host's own native functions, such as those the `lunaferra`
//!   crate's Rust functions run in.
//!
//! # Example
//!
//! ```
//! use lunaferra_stdlib::open_base;
//! use lunaferra_vm::{Error, Value, Vm};
//!
//! # fn main() -> Result<(), Error> {
//! let mut vm = Vm::with_seed(1)?;
//! open_base(&mut vm)?;
//! let chunk = vm.load_text(b"return select('#', 1, 2, 3), select(0, 'a', 'b')", b"=demo", None)?;
//! let results = vm.call(chunk, &[])?;
//! assert_eq!(results[0], Value::Integer(3));
//! assert_eq!(results.len(), 3);
//! # Ok(())
//! # }
//! ```
//!
//! # What the libraries guarantee
//!
//! - Each function returns what PUC-Rio Lua 5.5.1's returns, and raises the errors it raises, word
//!   for word, apart from the positions that count from 0, the arguments that convert nothing
//!   between strings and numbers (ADR-0023), the floats that never stand in for integers
//!   (ADR-0024), and the object IDs that stand in for addresses (ADR-0019).
//! - An argument error is an error value: the string of PUC-Rio's message, such as
//!   `main.lua:3: bad argument #1 to 'select' (number expected, got string)`.
//! - `print` writes through the output sink the host sets with
//!   [`Vm::set_output_sink`](lunaferra_vm::Vm::set_output_sink), and drops its output without one.
//!   `warn` sends each warning to the warning sink.
//! - No result contains a memory address: `tostring` names a table, a function, a userdata, or a
//!   thread by its object ID, as in `table: #1`, and `string.format`'s `%p` writes any object's ID,
//!   as in `#1`.
//! - `string.format` and `format` write every NaN as `nan`, whatever its sign (ADR-0028).
//! - `string.pack` writes the same bytes on every target, apart from a NaN's bits: its sizes,
//!   alignment, and byte order are those PUC-Rio has on x86-64 Linux (ADR-0028).
//! - Each string function, and `format`, counts its work against the state's instruction limit
//!   before it does it, and makes room for a result it builds under the memory limit first, so a
//!   long string, a wide format, or a pattern that backtracks stops at a limit (ADR-0060).
//! - Each table function counts a work unit for each element it reads or writes, `table.concat` one
//!   for each byte it makes, and `table.create` one for each slot it makes, and a length that
//!   `__len` gives must be an integer: `2.0` is refused, though PUC-Rio takes it (ADR-0062).
//! - Each function of the `list`, `tuple`, and `set` libraries counts a work unit for each element
//!   it reads, writes, or compares, and `string.join` one for each byte it makes, and a missing
//!   value's error, such as `list.remove(x): x not in list`, doesn't write the value (ADR-0063).
//! - Each `utf8` function counts a work unit for each byte it reads or makes, and `math.min` and
//!   `math.max` one for each argument after the first (ADR-0064).
//! - The `coroutine` functions count no work units of their own, and a coroutine's instructions
//!   count against the limits of the host's call that resumed it, as the main thread's do.
//! - `require` and `package.searchpath` count a work unit for each byte they compare or make while
//!   they build the names of files, `require` one for each searcher it tries, and the Lua searcher
//!   one for each byte it reads (ADR-0070), as `require` does for a host's source module.
//! - A state with a fixed seed draws the same `math.random` numbers on every run and every target,
//!   and the math functions that IEEE 754 doesn't define exactly give the same bits on every
//!   target (ADR-0027).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod arguments;
mod base;
mod collection;
mod coroutine;
mod date;
mod debug;
mod files;
mod format;
mod io;
mod list;
mod math;
mod os;
mod pack;
mod package;
mod pattern;
mod sequence;
mod set;
mod stream;
mod string;
mod table;
mod utf8;

pub use arguments::argument_error;
pub use base::open_base;
pub use coroutine::open_coroutine;
pub use debug::open_debug;
pub use files::FileAccess;
pub use io::open_io;
pub use list::open_list;
pub use math::open_math;
pub use os::{Os, open_os};
pub use package::{Loader, add_module, add_source_module, open_package, open_require};
pub use sequence::open_tuple;
pub use set::open_set;
pub use string::open_string;
pub use table::open_table;
pub use utf8::open_utf8;
