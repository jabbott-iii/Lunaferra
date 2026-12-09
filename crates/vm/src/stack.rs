//! The register stack: the slots that hold every running Lua function's registers, and the
//! arguments and results of each call. It is a module of its own because every slot holds a
//! counted reference, so each write releases the value it replaces, and because the stack's
//! growth is counted and bounded like any other buffer's.

use std::mem;

use crate::meter::{self, Meter};
use crate::{Arenas, Error, Heap, Value};

/// The most slots the stack holds: PUC-Rio Lua 5.5.1's `LUAI_MAXSTACK`. A call that needs more
/// raises `stack overflow`, as PUC-Rio's does.
pub(crate) const MAX_SLOTS: usize = 1_000_000;

/// The slots the stack may hold past [`MAX_SLOTS`] while the error of an overflow is handled, for a
/// message handler or a `__close`: PUC-Rio Lua 5.5.1's `ERRORSTACKSIZE` less `LUAI_MAXSTACK`.
const ERROR_SLOTS: usize = 200;

/// The bytes each slot of the stack's capacity counts: a [`Value`].
const SLOT_CHARGE: u64 = 16;

/// The register stack of a state.
///
/// Its length is the end of the slots in use. Each slot below it holds a counted reference, `nil`
/// in a slot that holds nothing, and a slot past it holds nothing. Reading past the end gives
/// `nil`, and writing past it drops the value, so code that breaks the bytecode's rules can't make
/// the stack panic.
///
/// Once a call overflows it, the stack may hold 200 slots more, as PUC-Rio's grows to
/// `ERRORSTACKSIZE`, so that the error's message handler and `__close` calls can run, until
/// [`Stack::recover`] finds it back within its limit.
#[derive(Debug, Default)]
pub(crate) struct Stack {
    slots: Vec<Value>,
    /// Whether a call overflowed the stack, so that it may hold [`ERROR_SLOTS`] more.
    overflowed: bool,
}

impl Stack {
    /// Returns an empty stack, which allocates nothing until it first grows.
    pub(crate) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            overflowed: false,
        }
    }

    /// Takes the room for handling an overflow back once the stack is within its limit again, as
    /// PUC-Rio's `luaD_shrinkstack` does after a protected call ends.
    pub(crate) fn recover(&mut self) {
        if self.slots.len() <= MAX_SLOTS {
            self.overflowed = false;
        }
    }

    /// Returns the number of slots in use.
    pub(crate) const fn len(&self) -> usize {
        self.slots.len()
    }

    /// Returns the value in `slot`, without a reference of its own: `nil` past the end.
    pub(crate) fn get(&self, slot: usize) -> Value {
        self.slots.get(slot).copied().unwrap_or(Value::Nil)
    }

    /// Returns the `len` values from `start`, or as many of them as are in use.
    pub(crate) fn slice(&self, start: usize, len: usize) -> &[Value] {
        let start = start.min(self.slots.len());
        let end = start.saturating_add(len).min(self.slots.len());
        self.slots.get(start..end).unwrap_or(&[])
    }

    /// Makes the stack at least `len` slots long, filling the new slots with `nil`, and charges
    /// `meter` 16 bytes for each slot of capacity it adds. The capacity grows by the rule of the
    /// memory spec, or to `len` when that is more.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StackOverflow`] when `len` is more than 1,000,000, and from then on lets
    /// the stack hold 200 slots more, until [`Stack::recover`]; past those it returns
    /// [`Error::ErrorInErrorHandling`]. Returns [`Error::OutOfMemory`] when the system refuses the
    /// allocation.
    pub(crate) fn ensure(&mut self, len: usize, meter: &mut Meter) -> Result<(), Error> {
        if len <= self.slots.len() {
            return Ok(());
        }
        let limit = if self.overflowed {
            MAX_SLOTS + ERROR_SLOTS
        } else {
            MAX_SLOTS
        };
        if len > limit {
            // An overflow while an overflow is handled is PUC-Rio's `luaD_errerr`.
            if self.overflowed {
                return Err(Error::ErrorInErrorHandling);
            }
            self.overflowed = true;
            return Err(Error::StackOverflow);
        }
        meter::reserve(&mut self.slots, len, limit, SLOT_CHARGE, meter)
            .map(|()| self.slots.resize(len, Value::Nil))
    }

    /// Puts `value`, a counted reference that the stack takes over, in `slot`, and releases the
    /// value the slot held. A slot past the end can't hold it, so `value` is released instead.
    pub(crate) fn put(&mut self, slot: usize, value: Value, heap: &mut Heap) -> Result<(), Error> {
        heap.release(self.replace(slot, value))
    }

    /// Puts `value`, a counted reference that the stack takes over, in `slot`, and returns the
    /// value the slot held, with its counted reference. A slot past the end can't hold `value`, so
    /// it is returned instead.
    pub(crate) fn replace(&mut self, slot: usize, value: Value) -> Value {
        match self.slots.get_mut(slot) {
            Some(place) => mem::replace(place, value),
            None => value,
        }
    }

    /// Returns the bytes an empty stack's capacity counts once it first grows.
    pub(crate) fn first_charge() -> u64 {
        meter::charge(meter::grown(0, MAX_SLOTS).unwrap_or(0), SLOT_CHARGE)
    }

    /// Returns the bytes the stack's capacity counts: 16 for each slot.
    pub(crate) fn charge(&self) -> u64 {
        meter::charge(self.slots.capacity(), SLOT_CHARGE)
    }

    /// Takes the value out of `slot`, leaving `nil`, with the counted reference it held: `nil`
    /// past the end.
    pub(crate) fn take(&mut self, slot: usize) -> Value {
        self.slots.get_mut(slot).map_or(Value::Nil, mem::take)
    }

    /// Takes the value out of `slot`, with the counted reference it held, and moves the values
    /// after it down one slot, so the stack ends one slot sooner. Past the end it changes nothing
    /// and gives `None`.
    pub(crate) fn remove(&mut self, slot: usize) -> Option<Value> {
        (slot < self.slots.len()).then(|| self.slots.remove(slot))
    }

    /// Ends the slots in use at `len`, releasing the value of each slot past it. A stack no
    /// longer than `len` is left as it is. Every value is released, even after one fails.
    pub(crate) fn truncate(&mut self, len: usize, heap: &mut Heap) -> Result<(), Error> {
        let start = len.min(self.slots.len());
        let mut released = Ok(());
        for value in self.slots.drain(start..) {
            released = released.and(heap.release(value));
        }
        released
    }

    /// Puts `value`, a counted reference that the stack takes over, in a new slot at the end.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StackOverflow`] or [`Error::OutOfMemory`] as [`Stack::ensure`] does, and
    /// [`Error::MemoryLimit`] when growing would pass the memory limit after a loop collection, and
    /// releases `value` then.
    pub(crate) fn push(&mut self, value: Value, heap: &mut Heap) -> Result<(), Error> {
        let len = self.slots.len();
        match heap.with_room(|heap| self.ensure(len + 1, &mut heap.meter)) {
            Ok(()) => self.put(len, value, heap),
            Err(error) => heap.release(value).and(Err(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_takes_the_size_of_a_value() {
        assert!(size_of::<Value>() as u64 <= SLOT_CHARGE);
    }

    #[test]
    fn the_stack_grows_by_the_rule_and_counts_its_capacity() {
        let (mut stack, mut heap) = (Stack::new(), Heap::with_seed(0));
        stack.ensure(3, &mut heap.meter).unwrap();
        assert_eq!((stack.len(), heap.bytes()), (3, 4 * SLOT_CHARGE));
        stack.ensure(2, &mut heap.meter).unwrap();
        assert_eq!(stack.len(), 3);
        stack.ensure(30, &mut heap.meter).unwrap();
        assert_eq!((stack.len(), heap.bytes()), (30, 30 * SLOT_CHARGE));
        assert_eq!(stack.slice(28, 5), [Value::Nil; 2]);
    }

    #[test]
    fn the_stack_stops_at_a_million_slots() {
        let (mut stack, mut heap) = (Stack::new(), Heap::with_seed(0));
        stack.ensure(MAX_SLOTS, &mut heap.meter).unwrap();
        assert_eq!(
            stack.ensure(MAX_SLOTS + 1, &mut heap.meter),
            Err(Error::StackOverflow)
        );
        // Handling the overflow may use 200 slots more, as PUC-Rio's `ERRORSTACKSIZE` does, and
        // no more.
        stack
            .ensure(MAX_SLOTS + ERROR_SLOTS, &mut heap.meter)
            .unwrap();
        assert_eq!(
            stack.ensure(MAX_SLOTS + ERROR_SLOTS + 1, &mut heap.meter),
            Err(Error::ErrorInErrorHandling)
        );
        // The room stays while the stack is past its limit, and goes once it is back.
        stack.recover();
        assert_eq!(stack.len(), MAX_SLOTS + ERROR_SLOTS);
        stack.truncate(MAX_SLOTS, &mut heap).unwrap();
        stack.recover();
        let string = heap.create_string(b"dropped").unwrap();
        let before = heap.bytes();
        assert_eq!(stack.push(string, &mut heap), Err(Error::StackOverflow));
        // The value pushed was released.
        assert!(heap.bytes() < before);
    }

    #[test]
    fn a_write_past_the_end_releases_the_value() {
        let (mut stack, mut heap) = (Stack::new(), Heap::with_seed(0));
        let string = heap.create_string(b"lost").unwrap();
        stack.put(5, string, &mut heap).unwrap();
        assert_eq!(heap.bytes(), 0);
        assert_eq!(stack.get(5), Value::Nil);
        assert_eq!(stack.take(5), Value::Nil);
        assert_eq!(stack.slice(7, 2), []);
    }
}
