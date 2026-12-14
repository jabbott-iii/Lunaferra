//! `lunaferra-vm` runs Lunaferra's bytecode. It holds the heap: the arenas of counted slots that
//! hold objects, the handles that name them, the counts of references to them, the count of the
//! bytes they take, and the values that refer to them, with the heap's strings, tables, lists,
//! tuples, sets, functions, userdata, and threads, with their metatables, and the deterministic
//! loop collector, which frees the objects only loops of references keep alive. It holds the
//! interpreter, which runs the prototypes the compiler emits, with the operators on numbers,
//! strings, and collections, metamethods, finalizers, errors as values, protected calls, and
//! coroutines, under the memory and instruction limits a host sets, and the stack levels and hooks
//! the `debug` library reads and sets, as the [VM spec] and the [memory spec] describe.
//!
//! It depends on `lunaferra-bytecode`, whose prototypes and instructions it runs, and on
//! `lunaferra-syntax` and `lunaferra-compiler`, with which it compiles source text, and contains no
//! `unsafe` code (ADR-0011: the heap is safe Rust, with generational handles). The standard
//! library builds on it, and the `lunaferra` crate, which hosts depend on, and the JIT will.
//!
//! # The parts
//!
//! - [`Vm`] is a state that runs code: it loads a compiled
//!   [`Prototype`](lunaferra_bytecode::Prototype) into its heap as a function, or compiles source
//!   text with [`Vm::load_text`], which uses `lunaferra-syntax` and `lunaferra-compiler`
//!   (ADR-0054), and calls functions with [`Vm::call`]. Its interpreter runs every instruction. An
//!   f-string writes a value's text as `tostring` gives it, with a table, a function, a userdata,
//!   or a thread named by its object ID, as in `table: #1`, never by an address (ADR-0019), and a
//!   field with a spec by Python's format specification mini-language, or the value's `__format`
//!   (ADR-0061); [`quote`] writes a string as `!r` and `string.format("%q")` do, and
//!   [`format_float`] writes a float's digits in a [`Notation`], as `string.format` does. Its
//!   operators give Python's results on numbers, `+` joins strings, and nothing converts between
//!   strings and numbers (ADR-0023). Lists and tuples compare element by element, calling their
//!   elements' metamethods (ADR-0050). It calls the metamethods the VM reads, runs finalizers at
//!   its safe points and when it is dropped, and sends their errors as warnings to the host's sink
//!   (ADR-0048). It runs the protected calls native functions ask for, as `pcall` and `xpcall` do,
//!   as frames of its one loop, with their message handlers and the `__close` calls an error makes
//!   (ADR-0051). It runs coroutines in the same loop, switching between their stacks and frames
//!   when a native function resumes, yields, or closes one, and [`Vm::thread_status`] gives a
//!   coroutine's [`ThreadStatus`] (ADR-0053). [`Vm::main_thread`] gives the main thread a thread
//!   value of its own, and [`Vm::is_yieldable`] says whether a thread could yield (ADR-0065).
//!   [`Vm::resume_coroutine`] resumes a coroutine as a call from the host, which ends with a
//!   [`Resumed`] and can pause it when the call's instruction budget runs out, as [`OnLimit`] says,
//!   and [`Vm::close_coroutine`] closes one (ADR-0037). It sends `print`'s output to the sink
//!   [`Vm::set_output_sink`] sets, holds the clock [`Vm::set_clock`] gives it, and keeps a registry
//!   for the standard library's own values ([`Vm::registry`]).
//! - [`Heap`] is the heap of one state. It holds strings, interning the short ones so that two
//!   with the same bytes share one handle, and hashes them under a seed of its own, random unless
//!   its caller gives one, and 0 on `wasm32-unknown-unknown`, whose standard library has no source
//!   of randomness. It holds tables, whose array part holds the keys 0 to n − 1 and whose
//!   hash part is laid out as PUC-Rio Lua 5.5.1's, so that `#` gives PUC-Rio's border, and it
//!   counts a work unit for each probe step past the first in a hash table. It holds lists and
//!   tuples, which index from 0 with an exact length, and sets, which keep their members as a table
//!   keeps its keys; a tuple used as a key is found by its values. A list grows, shrinks, and
//!   reverses in place, and lends its values to a sort with [`Heap::list_take`], and
//!   [`Heap::set_operation`] gives a [`SetOp`] of two sets. It holds functions: the
//!   prototypes of compiled code, Lua closures of them, and native functions. It holds userdata, a
//!   host's Rust values that [`Heap::create_userdata`] makes, with their user values. It holds
//!   threads, the coroutines [`Heap::create_thread`] makes. It gives values metatables with
//!   [`Heap::set_metatable`], which also makes a table weak or marks a table or a userdata for
//!   finalization. [`Heap::collect`] runs the loop collector, by trial deletion from the
//!   [`Collectable`] objects whose counts a decrement left above 0, and logs each [`Collection`]
//!   when [`Heap::record_collections`] asks; [`CollectorMode`] and [`CollectorParam`] are what
//!   `collectgarbage` sets. [`Value`] is what a register or a table holds: a number, a boolean,
//!   `nil`, or a counted reference to an object in a heap. [`Heap::truth`] tests a value's truth by
//!   Python's rule (ADR-0025), [`Value::to_number_text`] writes a number as `tostring` does, and
//!   [`Value::from_number_text`] reads one as `tonumber` does. [`Heap::object_id`] gives an object
//!   the ID that its text and `string.format("%p")` show, and [`Heap::metamethod`] reads a value's
//!   metamethod for an [`Event`].
//! - [`NativeFunction`] is a Rust function that scripts call, and [`NativeCall`] what it gets: its
//!   arguments, the heap, the place for its results, plain calls of functions, ways to end its call
//!   with a protected call of the values it pushed or of its own arguments, where they lie
//!   ([`NativeCall::protected_call_of_arguments`], ADR-0069), or with a coroutine's resume, yield,
//!   or close, or with the resume that a function of `coroutine.wrap` makes
//!   ([`NativeCall::resume_wrapped`]), the positions of the Lua functions that called it, and what
//!   the standard library needs: a value's text, its text by a format spec, an index and a test of
//!   truth through metamethods, the name its call gives it, and loading text.
//! - [`NativeCall::stack_levels`] reads a thread's [`StackLevels`], the frames of its Lua functions
//!   and the native functions whose calls are in progress, as `debug.getinfo` numbers them, with
//!   the host's level at the bottom of the main thread, and [`NativeCall::level_info`] gives a
//!   level's [`Info`]. [`NativeCall::set_hook`] sets a thread's hook from a [`HookSpec`], which runs
//!   as a plain call on calls, returns, new lines, and counts of instructions (ADR-0072).
//! - [`Clock`] is the clock a host gives a state: a wall clock, a processor clock, and the local
//!   time [`Zone`], UTC unless the clock gives another, which native functions read with
//!   [`NativeCall::clock`], as the `os` library's time functions do (ADR-0068). [`SystemClock`] is
//!   the standard library's, which reads the system's time and
//!   counts the time since it was made as its processor time; it doesn't exist on
//!   `wasm32-unknown-unknown`, whose standard library has no clock (ADR-0067).
//! - [`Arena`] holds the objects of one kind, each an [`Object`], in slots it reuses, and names
//!   each with a [`Handle`]. It counts the references to each object, and moves an object whose
//!   count reaches 0 to its dying list.
//! - [`Arenas`] is the set of a heap's arenas. [`Arenas::release`] drops one reference and frees
//!   every object left unreferenced, walking the dying lists instead of recursing.
//! - [`Meter`] counts the heap's bytes by fixed charges, so the count is the same on every target.
//! - [`Limits`] are the limits a host sets on a state with [`Heap::set_limits`]: the bytes the
//!   meter may count, the instructions and work units each call from the host may run, and the
//!   longest source [`Vm::load_text`] reads (ADR-0014: the VM is the sandbox).
//! - [`Error`] is the error the heap and the interpreter return: a stale handle, a refused
//!   allocation, a runtime error, with PUC-Rio Lua 5.5.1's message where Lua 5.5 has the same
//!   error, or a Lua value raised as an error. A runtime error an instruction raises is an
//!   [`Error::Runtime`], a [`RuntimeError`] with its kind, its [`Position`], and the [`Variable`]
//!   its message names, of a [`VariableKind`], such as `(global 'x')`. [`Error::Exit`] is the
//!   error of `os.exit`, which stops a script for its host with a status (ADR-0068).
//! - [`Vm::set_output_sink`], [`Vm::set_error_sink`], and [`Vm::set_warning_sink`] take what
//!   `print` and `io.stdout`, `io.stderr`, and `warn` write, and [`Vm::set_input_source`] gives
//!   `io.stdin` a reader; a native function reaches them through [`NativeCall`]. An output sink
//!   may return a `ControlFlow` ([`SinkFlow`]), whose `Break` stops the script with
//!   [`Error::Stopped`] (ADR-0079).
//!
//! # Example
//!
//! ```
//! use lunaferra_vm::{Arenas, Error, Heap, Value};
//!
//! # fn main() -> Result<(), Error> {
//! let mut heap = Heap::with_seed(7);
//! let greeting = heap.create_string(b"hello")?;
//! assert_eq!(heap.create_string(b"hello")?, greeting);
//! // A string counts 48 bytes, 1 for each of its bytes, and 32 for its entry in the intern table.
//! assert_eq!(heap.bytes(), 85);
//!
//! // Two heaps with the same seed hash every string alike.
//! let mut other = Heap::with_seed(7);
//! if let (Value::String(here), Value::String(there)) = (greeting, other.create_string(b"hello")?) {
//!     assert_eq!(heap.string_hash(here)?, other.string_hash(there)?);
//! }
//!
//! // Two references were made, so two releases free the string.
//! heap.release(greeting)?;
//! heap.release(greeting)?;
//! assert_eq!(heap.bytes(), 0);
//! # Ok(())
//! # }
//! ```
//!
//! [`Vm`] has an example that compiles a chunk and runs it.
//!
//! # What the heap guarantees
//!
//! - A handle to a freed object returns [`Error::StaleHandle`], never another object's data, even
//!   after its slot is reused. A slot is retired once its generation reaches `u32::MAX`, so its
//!   handles never match again.
//! - Freeing uses no recursion, so it takes the same stack for a chain of objects of any length.
//! - The same sequence of insertions and frees gives the same slots, handles, and byte counts on
//!   every target.
//! - The same seed gives the same string hashes on every target and with every Rust release: the
//!   hash is SipHash-1-3 of Lunaferra's own (ADR-0043). The same seed and the same operations give
//!   the same order of every table's keys, because a table or a function used as a key hashes by
//!   its handle.
//! - A table holds a counted reference to its metatable, to each value it holds, and to each
//!   entry's key, and drops them when the entry is deleted or the table freed, apart from a weak
//!   table's weak keys or values, which it doesn't count.
//! - Dropping an arena drops every object it holds, whatever their counts.
//! - A loop collection frees every object that only loops keep alive, and none that a register,
//!   the host, or the heap's own references reach, following references with lists of its own
//!   instead of recursion. It frees the same objects in the same order on every target, given the
//!   same seed and the same operations.
//! - Each kind's [`Object::CHARGE`] is no smaller than the slot that holds it, which
//!   [`Arena::new`] checks at compile time.
//!
//! # What the interpreter guarantees
//!
//! - A Lua function that calls another takes no native stack: a script nests calls as deep as
//!   the register stack's 1,000,000 slots allow, and raises [`Error::StackOverflow`] past them.
//! - A tail call reuses its caller's frame, so a loop of tail calls of any length runs in the
//!   stack of one call.
//! - No compiled prototype, and no prototype built by hand, makes the interpreter panic: code that
//!   breaks the bytecode's rules raises [`Error::InvalidCode`] or reads `nil`.
//! - A metamethod that is a Lua function runs in a frame of its own, so metamethods nest without
//!   using the native stack; more than 200 waiting at once raise [`Error::CStackOverflow`].
//! - Finalizers run only at safe points, one at a time, in the order their objects were queued,
//!   and an error in one becomes a warning instead of stopping the script. A loop collection queues
//!   the finalizers of the marked tables and userdata it finds in the reverse of the order they
//!   were marked.
//! - A protected call catches every error raised inside it but [`Error::StaleHandle`],
//!   [`Error::InvalidCode`], and a limit's error, and its handler, its callee, and the `__close` calls of an error run
//!   as frames of the one loop, so they nest without using the native stack; more than 200
//!   protected calls nested at once end with `C stack overflow`.
//! - A coroutine runs in the same loop, so it needs no native stack of its own, and yields across
//!   protected calls and metamethods; a yield where a call that can't yield runs raises
//!   [`Error::YieldAcrossBoundary`]. More than 200 resumes nested at once are refused with
//!   `C stack overflow`.
//! - A plain call, [`NativeCall::call`], runs a loop of the interpreter inside the native's call,
//!   so it uses the native stack: on x86-64 Linux each of the 200 levels it may nest takes about
//!   2.7 KB in a release build and 13.6 KB in a debug build, so a thread that runs a state needs
//!   room for 200 of them.
//! - A loop collection runs at a safe point, after the instruction whose allocations pass the
//!   schedule's pause, when a script or the host asks for one, or inside an allocation that the
//!   memory limit or the system refuses, which it then tries once more; never inside a finalizer.
//! - The bytes the heap counts never pass its memory limit: an allocation that would pass it after
//!   that collection returns [`Error::MemoryLimit`]. A call from the host, [`Vm::call`],
//!   [`Vm::collect`], [`Vm::resume_coroutine`], or [`Vm::close_coroutine`], stops at the first
//!   instruction past its instruction limit with [`Error::InstructionLimit`], counting from 0 at
//!   its start, finalizers included (ADR-0021), unless a coroutine that the host resumed with
//!   [`OnLimit::Pause`] pauses there.
//!   Neither error is caught by a protected call or a `resume`, and no Lua code runs after one
//!   stops a call: no `__close`, no message handler, and no finalizer, which wait for the next
//!   collection (ADR-0059). [`Error::Exit`], from `os.exit`, and [`Error::Stopped`], from the
//!   host's output sink, stop a call the same way.
//!
//! [VM spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/vm.md
//! [memory spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/memory.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod arena;
mod arenas;
mod clock;
mod collection;
mod collector;
mod error;
mod float;
mod format;
mod function;
mod hash;
mod heap;
mod limits;
mod meta;
mod meter;
mod number;
mod stack;
mod string;
mod table;
mod userdata;
mod value;
mod vm;
mod work;

pub use arena::{Arena, Handle, Object};
pub use arenas::Arenas;
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
pub use clock::SystemClock;
pub use clock::{Clock, Zone};
pub use collection::SetOp;
pub use collector::{Collectable, Collection, CollectorMode, CollectorParam};
pub use error::{Error, Hint, Position, RuntimeError, Variable, VariableKind};
pub use float::{Notation, format_float};
pub use function::{NativeClosure, NativeFunction};
pub use heap::Heap;
pub use limits::Limits;
pub use lunaferra_bytecode::{ByteRange, Detail};
pub use lunaferra_compiler::TopLevel;
pub use meta::Event;
pub use meter::Meter;
pub use value::Value;
pub use vm::{
    HookSpec, Info, NativeCall, OnLimit, Resumed, SinkFlow, StackLevels, ThreadStatus, Vm, quote,
    quoted_len,
};
