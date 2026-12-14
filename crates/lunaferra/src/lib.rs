//! `lunaferra` is the embedding API: the crate a Rust program adds to load and run Lunaferra
//! scripts, give them Rust functions, and hold their values, as the [embedding spec] describes.
//!
//! It wires `lunaferra-vm`, which compiles and runs a chunk, to `lunaferra-stdlib`, whose
//! libraries each state gets as its host grants them, and hosts reach the rest of Lunaferra only
//! through it. M2.14 in the [roadmap] built a minimal API, M3.1 the handles, the conversions, Rust
//! functions, and the errors with their kinds, M3.26 userdata, M3.21 the host's API described
//! once, M3.2 the limits a host sets, M3.22 host functions that yield and tasks, M3.16 the clock
//! and the hash seed a host gives a state, M3.9 the `io` and `os` libraries and the exit of
//! `os.exit`, M3.10 the `package` library and `require`, which load modules through a [`Loader`],
//! M3.23 the modules a host adds for the `require` every state has, M3.11 the `debug` library,
//! M3.13 the [`Libraries`] a host grants, and M3.20 finite limits by default and
//! [`Options::trusted`]. A later task adds the declaration file an [`Api`] writes (M6.12).
//!
//! # The parts
//!
//! - [`Lua`] is a state, made with [`Options`], which fix its hash seed, its loop collector's
//!   [`Gc`] schedule, its [`Limits`], which [`Lua::set_limits`] changes between calls, and its
//!   [`Clock`], the host's or else a [`SystemClock`] made with the state, which [`Lua::clock`]
//!   returns. They grant its [`Libraries`], a set of flags: [`Libraries::SAFE`] by default, the
//!   libraries that only compute and the time functions of `os`, and [`Libraries::ALL`] with `io`,
//!   the rest of `os`, `package`, `debug`, and precompiled chunks, which `string.dump` writes and
//!   `load` reads. The [`FileAccess`] policy of [`Options::file_access`] sets the files that every
//!   function that names one reaches, and [`Options::loader`] gives `package` a [`Loader`] of its
//!   own, which opens the files of modules. [`Lua::add_module`] and [`Lua::add_source_module`] add
//!   modules that `require` finds in every state, before any of `package`'s, and a name no module
//!   answers raises a [`RuntimeError`] whose [`ErrorKind`] is `ModuleNotFound`, with a hint that
//!   names the closest module the host added. Its output sink
//!   takes what `print` and `io.write` write, its error sink what `io.stderr` writes, its input
//!   source what `io.stdin` reads and `debug.debug` reads its commands from, and its warning sink
//!   each warning.
//!   [`Lua::collect`] runs the loop collector at a point the host chooses.
//! - [`Lua::load`] gives a [`Chunk`] of source text, or of a precompiled chunk when
//!   [`Chunk::mode`] allows one with a [`ChunkMode`], which [`Chunk::name`] names,
//!   [`Chunk::args`] gives the values it gets as `...`, [`Chunk::env`] gives a table of globals of
//!   its own, [`Chunk::top_level`] with a [`TopLevel`] makes the names its main function assigns
//!   globals, as the interactive prompt compiles a line, and [`Chunk::exec`], [`Chunk::eval`], or
//!   [`Chunk::into_function`] runs or compiles.
//! - [`Value`] is a value the host gets or gives: `nil`, a boolean, a number, a copy of a string's
//!   bytes, or a handle: a [`Table`], a [`Function`], a [`List`], a [`Tuple`], a [`Set`], a
//!   [`UserDataRef`], or a [`Thread`]. A handle keeps its object alive until dropped.
//!   [`Lua::globals`] and [`Lua::registry`] give the state's two tables.
//! - [`FromLua`] and [`IntoLua`] convert one value from and into a Rust type, and
//!   [`FromLuaMulti`] and [`IntoLuaMulti`] the values of a call, with tuples and [`Variadic`].
//!   Each such type has its Lunaferra [`Type`], which [`TypeInfo`] gives, and a call's values
//!   their [`Types`], which [`TypeInfoMulti`] gives: `Vec<i64>` is `list<integer>`.
//! - [`Lua::create_function`] makes a function of a Rust closure, which gets its call's
//!   [`Context`] to use handles with and make values in. Every operation of a handle takes the
//!   [`State`] it runs in: the `Lua`, or the `Context`.
//! - A Rust function that returns [`Yield`] suspends the coroutine that called it. [`Lua::spawn`]
//!   makes a [`Task`], a function in a coroutine of its own, which [`Task::resume`] runs until it
//!   yields, returns, or fails, each resume ending with a [`Poll`]; a task made with
//!   [`Task::pause_on_limit`] pauses when a call's instruction budget runs out, and goes on in the
//!   next resume (ADR-0037: scripts that wait on the host).
//! - [`UserData`] makes a Rust type a userdata type, whose methods, fields, and metamethods, each
//!   for a [`MetaMethod`], scripts use, as [`UserDataMethods`] adds them. [`Lua::create_userdata`]
//!   moves a value of the type into a state, and its [`UserDataRef`] borrows the Rust value and
//!   reads and writes the userdata's user values.
//! - [`Api`] describes, once, the functions, constants, modules, and userdata types a host gives
//!   scripts, each with its doc comment, and each function with its parameters' names and its
//!   [`Signature`]'s types, read from its Rust signature. [`Lua::install`] makes the bindings in a
//!   state, and [`Api::items`] gives each [`Item`] and its [`ItemKind`] (ADR-0035: the host's API
//!   described once).
//! - [`Error`] is a syntax error, a [`RuntimeError`] with its message, [`Location`], hint, Lua
//!   value, and [`ErrorKind`], a refused allocation, an internal error, a value a Rust type can't
//!   hold, a handle used with a state other than its own, or a userdata's Rust value borrowed while
//!   it was borrowed already.
//! - [`Lua::record_collections`] and [`Lua::collections`] give the state's log of [`Collection`]s,
//!   each loop collection and the [`Collectable`] objects it freed.
//!
//! # Example
//!
//! ```
//! use std::cell::RefCell;
//! use std::rc::Rc;
//!
//! use lunaferra::{Error, Lua, Options, Table};
//!
//! # fn main() -> Result<(), Error> {
//! let mut lua = Lua::new(Options::default())?;
//! let printed = Rc::new(RefCell::new(Vec::new()));
//! let sink = Rc::clone(&printed);
//! lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
//!
//! // A Rust function that scripts call, with its arguments and results converted.
//! let area = lua.create_function(|_, (width, height): (i64, i64)| Ok(width * height))?;
//! lua.globals()?.raw_set(&mut lua, "area", area)?;
//! lua.load("print(f'{area(6, 7)} square units')").exec()?;
//! assert_eq!(*printed.borrow(), b"42 square units\n");
//!
//! let total: i64 = lua
//!     .load("local total = 0 for i = 0, 5 do total = total + i end return total")
//!     .eval()?;
//! assert_eq!(total, 10);
//!
//! // A table the host keeps, with no lifetime, and reads field by field.
//! let config: Table = lua.load("return {width = 640, sizes = [1, 2, 3]}").eval()?;
//! let width: i64 = config.raw_get(&mut lua, "width")?;
//! let sizes: Vec<i64> = config.raw_get(&mut lua, "sizes")?;
//! assert_eq!((width, sizes), (640, vec![1, 2, 3]));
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
//! - A state runs on the thread that made it: neither [`Lua`] nor any handle is `Send`
//!   (ADR-0058), so Rust functions and sinks need not be `Send` either.
//! - A handle names its object in one state. Using it after the state is dropped returns
//!   [`Error::StateDropped`], and with another state [`Error::WrongState`] (ADR-0034). Dropping
//!   the last clone of a handle lets the state release the object at its next operation.
//! - A handle that a Rust function's closure or a userdata's Rust value holds is a reference that
//!   the loop collector can't see, so a loop through it lives until the state is dropped. A
//!   userdata keeps the Lua values it needs in its user values instead, which the collector sees.
//! - Dropping a [`Task`] closes its coroutine at the state's next operation from the host, which
//!   runs its pending `<close>` variables' `__close` metamethods then, and drops their errors.
//! - A state's [`Limits`] bound the memory it holds and the instructions each call from the host
//!   runs, and stop a script that passes one with [`Error::Limit`], which no `pcall` in the script
//!   catches (ADR-0014: the VM is the sandbox). [`Options::default`] sets finite limits, 256 MB
//!   of memory and 1,000,000,000 instructions and work units for each call, so a host that sets
//!   none still bounds every script, and a limit's error names the setting that raises it, such as
//!   `(Limits::instructions)` (ADR-0030: finite limits by default). [`Options::trusted`] sets no
//!   limits, grants every library, and reaches every file, for a host that runs only its own
//!   scripts, and [`Limits::none`] turns the limits off alone (ADR-0075). A source is read with
//!   at most 16 MB of text, which the limits change, and 197 levels of nesting.
//! - A state's scripts reach only the [`Libraries`] its host granted, and every state has
//!   `require`, which finds the modules the host added (ADR-0074: libraries granted with a set of
//!   flags). [`Libraries::DEBUG`] reads and changes every local and upvalue, and
//!   [`Libraries::BINARY_CHUNKS`] runs code the compiler didn't make, so a host that runs scripts
//!   it didn't write leaves both out.
//! - A precompiled chunk is verified before any of it runs, and a host's [`Chunk`] reads one only
//!   when [`Chunk::mode`] asks, whatever [`Libraries::BINARY_CHUNKS`] grants scripts (ADR-0073). A
//!   verified chunk whose code breaks a rule about what a register holds, which the compiler never
//!   does, ends the call with an internal error that no `pcall` catches.
//! - A state reaches no file until [`Options::file_access`] gives a policy, and then only the
//!   files it allows: under a directory's policy, a path that leaves the directory raises an
//!   error. `os.exit` ends no process: it stops the script with [`Error::Exit`], which no `pcall`
//!   catches, and the host decides what to do (ADR-0068). An output sink that returns
//!   `ControlFlow::Break` ([`SinkFlow`]) stops the script the same way, with [`Error::Stopped`]
//!   (ADR-0079).
//! - On `wasm32-unknown-unknown`, whose standard library has neither a clock nor a source of
//!   randomness, a state given no hash seed takes the fixed seed 0, and one given no clock has
//!   none, so a web host passes a seed from the browser's `crypto.getRandomValues` and a [`Clock`]
//!   that reads the browser's time (ADR-0028). [`SystemClock`] doesn't exist there.
//! - Every message that Lunaferra shares with Lua 5.5 has PUC-Rio Lua 5.5.1's wording, and no
//!   output holds a memory address: a table prints as `table: #1`, by its object ID (ADR-0019).
//!
//! [embedding spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/lunaferra.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod api;
mod collections;
mod error;
mod function;
mod handle;
mod libraries;
mod lua;
mod multi;
mod state;
mod task;
mod type_info;
mod userdata;
mod value;

pub use api::{Api, Item, ItemKind, Signature};
pub use error::{Error, Limit, Location, RuntimeError};
pub use handle::{Function, List, Set, Table, Thread, Tuple};
pub use libraries::Libraries;
pub use lua::{Chunk, ChunkMode, Gc, Lua, Options};
pub use lunaferra_stdlib::{FileAccess, Loader};
pub use lunaferra_vm::Error as ErrorKind;
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub use lunaferra_vm::SystemClock;
pub use lunaferra_vm::{Clock, Collectable, Collection, Limits, SinkFlow, TopLevel, Zone};
pub use multi::{FromLuaMulti, IntoLuaMulti, Values, Variadic};
pub use state::{Context, State};
pub use task::{Poll, Task, Yield};
pub use type_info::{Type, TypeInfo, TypeInfoMulti, Types};
pub use userdata::{MetaMethod, UserData, UserDataMethods, UserDataRef};
pub use value::{FromLua, IntoLua, Value};
