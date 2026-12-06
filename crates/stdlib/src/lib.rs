//! `lunaferra-stdlib` implements Lunaferra's standard libraries: those of Lua 5.5, with positions
//! that count from 0, and the `list`, `tuple`, and `set` libraries that Lunaferra adds, as the
//! [standard library spec] describes. It builds on `lunaferra-vm`, whose native functions it
//! writes, and the `lunaferra` crate, which hosts depend on, puts the base and string libraries in
//! each state.
//!
//! The base library is built (M2.13), with `set` (M2.14), and the string library's functions from
//! `byte` to `upper` (M3.3); the other libraries come in M3 of the [roadmap].
//!
//! # The parts
//!
//! - [`open_base`] puts the base library in a [`Vm`](lunaferra_vm::Vm): `assert`,
//!   `collectgarbage`, `error`, `getmetatable`, `ipairs`, `load`, `next`, `pairs`, `pcall`,
//!   `print`, `rawequal`, `rawget`, `rawlen`, `rawset`, `select`, `setmetatable`, `tonumber`,
//!   `tostring`, `type`, `warn`, `xpcall`, `_G`, and `_VERSION`, and `set`, which Lunaferra adds
//!   (ADR-0055). `dofile` and `loadfile` come in M3.9, with the file access policy, and `list`,
//!   `tuple`, and `format` in M3.15 and M3.4 (ADR-0054).
//! - [`open_string`] puts the string library in a [`Vm`](lunaferra_vm::Vm): the table `string`,
//!   with `byte`, `char`, `find`, `gmatch`, `gsub`, `len`, `lower`, `match`, `rep`, `reverse`,
//!   `sub`, and `upper`, and a metatable for strings whose `__index` is that table, so that
//!   `s:upper()` calls `string.upper(s)`. `format` comes in M3.4, `pack`, `packsize`, and `unpack`
//!   in M3.5, `dump` in M3.12, and `join` in M3.15.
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
//!   thread by its object ID, as in `table: #1`.
//! - Each string function counts its work against the state's instruction limit before it does
//!   it, and makes room for a result it builds under the memory limit first, so a long string or
//!   a pattern that backtracks stops at a limit (ADR-0060).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod arguments;
mod base;
mod pattern;
mod string;

pub use arguments::argument_error;
pub use base::open_base;
pub use string::open_string;
