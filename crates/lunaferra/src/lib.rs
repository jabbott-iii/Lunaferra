//! `lunaferra` is the embedding API: the crate a Rust program adds to load and run Lunaferra
//! scripts, as the [embedding spec] describes.
//!
//! It wires `lunaferra-vm`, which compiles and runs a chunk, to `lunaferra-stdlib`, whose base
//! library each state gets, and hosts reach the rest of Lunaferra only through it. This is the
//! minimal API of M2.14 in the [roadmap]: a state, its output, chunks of source text, their
//! arguments, which M2.15 added for `lunaferra run`, and their results, each `nil`, a boolean, a
//! number, or a string. M3.1 builds the full API: handles to tables,
//! functions, and the other values, Rust functions that scripts call, userdata, the libraries and
//! limits a host grants, and errors with their kinds.
//!
//! # The parts
//!
//! - [`Lua`] is a state, made with [`Options`]. Its output sink takes what `print` writes, and its
//!   warning sink each warning.
//! - [`Lua::load`] gives a [`Chunk`] of source text, which [`Chunk::name`] names,
//!   [`Chunk::args`] gives the values it gets as `...`, and [`Chunk::exec`] or [`Chunk::eval`]
//!   runs.
//! - [`Value`] is a result the host gets, and [`FromLua`] converts one into a Rust type.
//! - [`Error`] is a syntax error, a runtime error, or a result the Rust type can't hold. A
//!   [`RuntimeError`] has its message, the [`Location`] in the source it points at, and a hint,
//!   such as ``did you mean `print`?``, when Lunaferra can work one out.
//! - [`Lua::record_collections`] and [`Lua::collections`] give the state's log of [`Collection`]s,
//!   each loop collection and the [`Collectable`] objects it freed.
//!
//! # Example
//!
//! ```
//! use std::cell::RefCell;
//! use std::rc::Rc;
//!
//! use lunaferra::{Error, Lua, Options};
//!
//! # fn main() -> Result<(), Error> {
//! let mut lua = Lua::new(Options::default())?;
//! let printed = Rc::new(RefCell::new(Vec::new()));
//! let sink = Rc::clone(&printed);
//! lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
//!
//! lua.load("print(f'{6 * 7} is the answer')").exec()?;
//! assert_eq!(*printed.borrow(), b"42 is the answer\n");
//!
//! let total: i64 = lua
//!     .load("local total = 0 for i = 0, 5 do total = total + i end return total")
//!     .eval()?;
//! assert_eq!(total, 10);
//!
//! // A runtime error keeps PUC-Rio's message, and points at the expression at fault with a hint.
//! if let Err(Error::Runtime(error)) = lua.load("pirnt('hi')").name("=example").exec() {
//!     assert_eq!(
//!         error.message,
//!         b"example:1: attempt to call a nil value (global 'pirnt')"
//!     );
//!     let location = error.location.expect("an instruction raised the error");
//!     assert_eq!((location.line, location.start, location.end), (1, 0, 5));
//!     assert_eq!(error.hint.as_deref(), Some("did you mean `print`?"));
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What a host must know
//!
//! - A state runs on the thread that made it; [`Lua`] isn't `Send`, until M3.1 decides whether it
//!   can be.
//! - No limit on memory or instructions exists yet (M3.2), so a script that loops forever or
//!   allocates without end isn't stopped: run only trusted scripts until then. A source is read
//!   with the parser's default limits: 16 MB of text and 197 levels of nesting.
//! - Every message that Lunaferra shares with Lua 5.5 has PUC-Rio Lua 5.5.1's wording, and no
//!   output holds a memory address: a table prints as `table: #1`, by its object ID (ADR-0019).
//!
//! [embedding spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/lunaferra.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod error;
mod lua;
mod value;

pub use error::{Error, Location, RuntimeError};
pub use lua::{Chunk, Lua, Options};
pub use lunaferra_vm::{Collectable, Collection};
pub use value::{FromLua, Value};
