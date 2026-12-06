//! `lunaferra-stdlib` implements Lunaferra's standard libraries: those of Lua 5.5, with positions
//! that count from 0, and the `list`, `tuple`, and `set` libraries that Lunaferra adds, as the
//! [standard library spec] describes. It builds on `lunaferra-vm`, whose native functions it
//! writes, and the `lunaferra` crate, which hosts depend on, puts the base, string, and table
//! libraries in each state.
//!
//! The base library is built (M2.13), with `set` (M2.14) and `format` (M3.4), the string library's
//! functions from `byte` to `upper` (M3.3), with `format` (M3.4) and `pack`, `packsize`, and
//! `unpack` (M3.5), and the table library (M3.6); the other libraries come in M3 of the [roadmap].
//!
//! # The parts
//!
//! - [`open_base`] puts the base library in a [`Vm`](lunaferra_vm::Vm): `assert`,
//!   `collectgarbage`, `error`, `getmetatable`, `ipairs`, `load`, `next`, `pairs`, `pcall`,
//!   `print`, `rawequal`, `rawget`, `rawlen`, `rawset`, `select`, `setmetatable`, `tonumber`,
//!   `tostring`, `type`, `warn`, `xpcall`, `_G`, and `_VERSION`, and `set` and `format`, which
//!   Lunaferra adds (ADR-0055, ADR-0026). `format(value, spec)` writes a value as an f-string's
//!   field with that spec writes it, by Python's format specification mini-language (ADR-0061).
//!   `dofile` and `loadfile` come in M3.9, with the file access policy, and `list` and `tuple` in
//!   M3.15 (ADR-0054).
//! - [`open_string`] puts the string library in a [`Vm`](lunaferra_vm::Vm): the table `string`,
//!   with `byte`, `char`, `find`, `format`, `gmatch`, `gsub`, `len`, `lower`, `match`, `rep`,
//!   `reverse`, `sub`, `upper`, `pack`, `packsize`, and `unpack`, and a metatable for strings whose
//!   `__index` is that table, so that `s:upper()` calls `string.upper(s)`. `dump` comes in M3.12,
//!   and `join` in M3.15.
//! - [`open_table`] puts the table library in a [`Vm`](lunaferra_vm::Vm): the table `table`, with
//!   `concat`, `create`, `insert`, `pack`, `unpack`, `remove`, `move`, and `sort`, whose positions
//!   are PUC-Rio's minus 1, so that a negative one names a negative key, and whose `sort` is
//!   PUC-Rio's quicksort, with its random pivots drawn from the state's seed (ADR-0062).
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
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod arguments;
mod base;
mod format;
mod pack;
mod pattern;
mod string;
mod table;

pub use arguments::argument_error;
pub use base::open_base;
pub use string::open_string;
pub use table::open_table;
