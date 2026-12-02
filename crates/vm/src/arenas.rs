//! The freeing work list: the trait that walks the dying lists of a heap's arenas, so that dropping
//! the last reference to an object frees everything only that object kept alive, without
//! recursion.

use crate::Error;

/// The arenas of one heap, one for each kind of object, seen by the loop that frees objects.
///
/// A heap implements this trait for the set of its arenas. [`Arenas::release`] then drops one
/// counted reference, and frees each object whose count that brings to 0, along with each object
/// whose count reaches 0 in turn as those are freed. The work list is the arenas' own dying lists,
/// which link the dying objects through their slots, so it needs no memory of its own, and freeing
/// a chain of ten million objects takes the same stack as freeing one.
///
/// # Example
///
/// A heap of one kind of object, a chain link that may hold a reference to the next link:
///
/// ```
/// use lunaferra_vm::{Arena, Arenas, Error, Handle, Meter, Object};
///
/// # fn main() -> Result<(), Error> {
/// struct Link {
///     next: Option<Handle>,
/// }
///
/// impl Object for Link {
///     const CHARGE: u64 = 32;
/// }
///
/// #[derive(Default)]
/// struct Chain {
///     links: Arena<Link>,
///     meter: Meter,
/// }
///
/// impl Arenas for Chain {
///     type Ref = Handle;
///
///     fn decrement(&mut self, reference: Handle) -> Result<(), Error> {
///         self.links.decrement(reference)
///     }
///
///     fn free_dying(&mut self) -> Result<bool, Error> {
///         let Some(link) = self.links.take_dying(&mut self.meter) else {
///             return Ok(false);
///         };
///         if let Some(next) = link.next {
///             self.decrement(next)?;
///         }
///         Ok(true)
///     }
/// }
///
/// let mut chain = Chain::default();
/// let mut head = None;
/// for _ in 0..3 {
///     // Each new link takes over the reference to the previous one.
///     head = Some(chain.links.insert(Link { next: head }, &mut chain.meter)?);
/// }
/// assert_eq!(chain.meter.bytes(), 96);
///
/// // Dropping the reference to the head frees the whole chain.
/// if let Some(head) = head {
///     chain.release(head)?;
/// }
/// assert!(chain.links.is_empty());
/// assert_eq!(chain.meter.bytes(), 0);
/// # Ok(())
/// # }
/// ```
pub trait Arenas {
    /// A counted reference to an object in one of the arenas.
    type Ref;

    /// Takes one from the count of the object `reference` names, with [`Arena::decrement`], so
    /// that an object whose count reaches 0 joins its arena's dying list.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `reference` names no live object.
    ///
    /// [`Arena::decrement`]: crate::Arena::decrement
    fn decrement(&mut self, reference: Self::Ref) -> Result<(), Error>;

    /// Frees one dying object, if any arena has one, and decrements each reference it held.
    /// Returns whether it freed an object.
    ///
    /// It takes the object with [`Arena::take_dying`] from the first arena, in a fixed order, whose
    /// dying list isn't empty, so every run frees the same objects in the same order.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when a reference the freed object held names no live object.
    ///
    /// [`Arena::take_dying`]: crate::Arena::take_dying
    fn free_dying(&mut self) -> Result<bool, Error>;

    /// Drops the counted reference `reference`, and frees each object whose count then reaches 0,
    /// without recursion. Objects that refer to each other in a loop keep their counts above 0, so
    /// they stay until their arena is dropped, or, in a [`Heap`](crate::Heap), until a loop
    /// collection frees them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `reference`, or a reference that a freed object held,
    /// names no live object. The objects freed before the error stay freed, and the objects still
    /// on a dying list are freed by the next call to [`Arenas::release`] or
    /// [`Arenas::free_dying`].
    fn release(&mut self, reference: Self::Ref) -> Result<(), Error> {
        self.decrement(reference)?;
        while self.free_dying()? {}
        Ok(())
    }
}
