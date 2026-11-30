//! `lunaferra-vm` will run Lunaferra's bytecode. It holds the heap's counted slots: the arenas that
//! hold objects, the handles that name them, the counts of references to them, and the count of
//! the bytes they take. Later tasks of the [roadmap] add values, tables, the interpreter,
//! metamethods, coroutines, limits, and debug hooks, as the [VM spec] and the [memory spec]
//! describe.
//!
//! It depends on nothing but the standard library yet, and contains no `unsafe` code (ADR-0011:
//! the heap is safe Rust, with generational handles). The `lunaferra` crate, which hosts depend
//! on, will build on it, as will the standard library and the JIT.
//!
//! # The parts
//!
//! - [`Arena`] holds the objects of one kind, each an [`Object`], in slots it reuses, and names
//!   each with a [`Handle`]. It counts the references to each object, and moves an object whose
//!   count reaches 0 to its dying list.
//! - [`Arenas`] is the set of a heap's arenas. [`Arenas::release`] drops one reference and frees
//!   every object left unreferenced, walking the dying lists instead of recursing.
//! - [`Meter`] counts the heap's bytes by fixed charges, so the count is the same on every target.
//! - [`Error`] is the error the arenas return: a stale handle, or a refused allocation.
//!
//! # Example
//!
//! ```
//! use lunaferra_vm::{Arena, Error, Meter, Object};
//!
//! # fn main() -> Result<(), Error> {
//! struct Point(i32, i32);
//!
//! impl Object for Point {
//!     const CHARGE: u64 = 24;
//! }
//!
//! let mut meter = Meter::new();
//! let mut points = Arena::new();
//! let point = points.insert(Point(3, 4), &mut meter)?;
//! assert_eq!(points.get(point)?.0, 3);
//! assert_eq!(meter.bytes(), 24);
//!
//! // A second reference, then both dropped: the point is freed, and its handle goes stale.
//! points.increment(point)?;
//! points.decrement(point)?;
//! points.decrement(point)?;
//! assert!(points.take_dying(&mut meter).is_some());
//! assert_eq!(points.get(point).err(), Some(Error::StaleHandle(point)));
//! assert_eq!(meter.bytes(), 0);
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
mod meter;

pub use arena::{Arena, Handle, Object};
pub use arenas::Arenas;
pub use error::Error;
pub use meter::Meter;
