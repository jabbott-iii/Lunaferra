//! The heap of one state: its arenas, the count of their bytes, and the seed its hashes use. The
//! values that refer into it are its counted references.

use crate::hash::{self, Key};
use crate::string::Strings;
use crate::{Arenas, Error, Handle, Meter, Value};

/// The heap of one state: the objects its [`Value`]s refer to, the count of their bytes, and the
/// seed that its string hashes use.
///
/// A heap holds strings. The memory spec's other kinds of object join it from M2.4 on, each in an
/// arena of its own. It implements [`Arenas`] with [`Value`] as its counted reference, so
/// [`Arenas::release`] drops a value, and frees what only that value kept alive.
///
/// # Strings
///
/// A string is an immutable sequence of bytes, not necessarily UTF-8. Strings of 40 bytes or fewer
/// are interned: the heap keeps one copy of each, so two short strings with the same bytes are the
/// same object, and compare by handle. Longer strings are compared by their bytes, and hashed the
/// first time [`Heap::string_hash`] asks.
///
/// # The hash seed
///
/// Every string hash depends on the heap's seed, which [`Heap::new`] takes at random, so that a
/// script can't predict which strings collide in a hash table. [`Heap::with_seed`] fixes it, for
/// a host that needs runs to repeat exactly: two heaps with the same seed hash every string alike,
/// on every target.
///
/// # Example
///
/// ```
/// use lunaferra_vm::{Arenas, Error, Heap, Value};
///
/// # fn main() -> Result<(), Error> {
/// let mut heap = Heap::with_seed(42);
/// let first = heap.create_string(b"name")?;
/// let second = heap.create_string(b"name")?;
/// // A short string is interned: both values name one object, which counts its bytes once.
/// assert_eq!(first, second);
/// if let Value::String(handle) = first {
///     assert_eq!(heap.string_bytes(handle)?, b"name");
/// }
///
/// heap.release(first)?;
/// heap.release(second)?;
/// assert_eq!(heap.bytes(), 0);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Heap {
    strings: Strings,
    meter: Meter,
    seed: u64,
    key: Key,
}

impl Heap {
    /// Returns an empty heap with a random seed, taken from the standard library's `RandomState`.
    /// Two heaps get different seeds.
    ///
    /// On `wasm32-unknown-unknown`, where the standard library has no source of randomness, the
    /// seed is predictable, so a host there passes one to [`Heap::with_seed`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_seed(hash::random_seed())
    }

    /// Returns an empty heap whose hashes use `seed`.
    #[must_use]
    pub const fn with_seed(seed: u64) -> Self {
        Self {
            strings: Strings::new(),
            meter: Meter::new(),
            seed,
            key: Key::from_seed(seed),
        }
    }

    /// Returns the seed the heap's hashes use, so that a host can record a random one and repeat a
    /// run with it.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Returns the bytes the heap counts, by the fixed charges of the memory spec.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.meter.bytes()
    }

    /// Returns a string with `bytes`, as a counted reference that the caller owns.
    ///
    /// For 40 bytes or fewer, it returns the live string with those bytes, if there is one, with
    /// one more reference. Otherwise it makes a new string, which counts 48 bytes, 1 for each of
    /// its bytes, and 32 more when it is interned.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation, or the strings' arena
    /// already holds `u32::MAX` strings.
    pub fn create_string(&mut self, bytes: &[u8]) -> Result<Value, Error> {
        self.strings
            .create(bytes, self.key, &mut self.meter)
            .map(Value::String)
    }

    /// Returns the bytes of the string `handle` names.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `handle` names no live string.
    pub fn string_bytes(&self, handle: Handle) -> Result<&[u8], Error> {
        self.strings.bytes(handle)
    }

    /// Returns the hash of the string `handle` names, under the heap's seed. A short string's hash
    /// is computed when the string is made; a long string's the first time it is asked for, and
    /// kept.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `handle` names no live string.
    pub fn string_hash(&mut self, handle: Handle) -> Result<u64, Error> {
        self.strings.hash(handle, self.key)
    }

    /// Returns whether the strings `a` and `b` name have the same bytes.
    ///
    /// Two short strings have the same bytes only when they are one interned string, so comparing
    /// them compares their handles. Long strings compare their bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `a` or `b` names no live string.
    pub fn strings_equal(&self, a: Handle, b: Handle) -> Result<bool, Error> {
        self.strings.equal(a, b)
    }

    /// Adds a counted reference to the object `value` refers to, as copying it into another place
    /// that holds values does. A number, a boolean, or `nil` refers to no object, so this does
    /// nothing for one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live object.
    pub fn increment(&mut self, value: Value) -> Result<(), Error> {
        match value {
            Value::Nil | Value::Boolean(_) | Value::Integer(_) | Value::Float(_) => Ok(()),
            Value::String(handle) => self.strings.increment(handle),
        }
    }
}

impl Default for Heap {
    /// Returns an empty heap with a random seed, as [`Heap::new`] does.
    fn default() -> Self {
        Self::new()
    }
}

impl Arenas for Heap {
    type Ref = Value;

    /// Drops a counted reference to the object `reference` refers to, if any. A short string whose
    /// last reference goes leaves the intern table at once, so that making a string with its
    /// bytes makes a new one, and it waits on its arena's dying list to be freed.
    fn decrement(&mut self, reference: Value) -> Result<(), Error> {
        match reference {
            Value::Nil | Value::Boolean(_) | Value::Integer(_) | Value::Float(_) => Ok(()),
            Value::String(handle) => self.strings.decrement(handle, &mut self.meter),
        }
    }

    /// Frees one dying object. Strings, the only kind yet, hold no references, so freeing one
    /// frees nothing else.
    fn free_dying(&mut self) -> Result<bool, Error> {
        Ok(self.strings.take_dying(&mut self.meter))
    }
}
