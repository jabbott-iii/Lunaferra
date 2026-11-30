//! `lunaferra-vm` will run Lunaferra's bytecode. It holds the heap: the arenas of counted slots
//! that hold objects, the handles that name them, the counts of references to them, the count of
//! the bytes they take, and the values that refer to them, with the heap's strings and tables.
//! Later tasks of the [roadmap] add the interpreter, metamethods, coroutines, limits, and debug
//! hooks, as the [VM spec] and the [memory spec] describe.
//!
//! It depends on nothing but the standard library yet, and contains no `unsafe` code (ADR-0011:
//! the heap is safe Rust, with generational handles). The `lunaferra` crate, which hosts depend
//! on, will build on it, as will the standard library and the JIT.
//!
//! # The parts
//!
//! - [`Heap`] is the heap of one state. It holds strings, interning the short ones so that two
//!   with the same bytes share one handle, and hashes them under a seed of its own, random unless
//!   its caller gives one. It holds tables, whose array part holds the keys 0 to n − 1 and whose
//!   hash part is laid out as PUC-Rio Lua 5.5.1's, so that `#` gives PUC-Rio's border, and it
//!   counts a work unit for each probe step past the first in a hash table. [`Value`] is what a
//!   register or a table holds: a number, a boolean, `nil`, or a counted reference to an object in
//!   a heap.
//! - [`Arena`] holds the objects of one kind, each an [`Object`], in slots it reuses, and names
//!   each with a [`Handle`]. It counts the references to each object, and moves an object whose
//!   count reaches 0 to its dying list.
//! - [`Arenas`] is the set of a heap's arenas. [`Arenas::release`] drops one reference and frees
//!   every object left unreferenced, walking the dying lists instead of recursing.
//! - [`Meter`] counts the heap's bytes by fixed charges, so the count is the same on every target.
//! - [`Error`] is the error the heap returns: a stale handle, or a refused allocation.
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
//!   the same order of every table's keys, because a table used as a key hashes by its handle.
//! - A table holds a counted reference to each value it holds and to each entry's key, and drops
//!   both when the entry is deleted or the table freed.
//! - Dropping an arena drops every object it holds, whatever their counts.
//! - Each kind's [`Object::CHARGE`] is no smaller than the slot that holds it, which
//!   [`Arena::new`] checks at compile time.
//!
//! [VM spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/vm.md
//! [memory spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/memory.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod arena;
mod arenas;
mod error;
mod hash;
mod heap;
mod meter;
mod string;
mod table;
mod value;
mod work;

pub use arena::{Arena, Handle, Object};
pub use arenas::Arenas;
pub use error::Error;
pub use heap::Heap;
pub use meter::Meter;
pub use value::Value;
