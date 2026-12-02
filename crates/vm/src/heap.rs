//! The heap of one state: its arenas, the count of their bytes, the count of work units its hash
//! tables' probes take, and the seed its hashes use. The values that refer into it are its counted
//! references.

use crate::function::{Cell, Closure, Native, Proto};
use crate::hash::{self, Key};
use crate::number;
use crate::string::Strings;
use crate::table::{self, Context, KeyChange, Table};
use crate::work::Work;
use crate::{Arena, Arenas, Error, Handle, Meter, Value};

/// The heap of one state: the objects its [`Value`]s refer to, the count of their bytes, the count
/// of the work units its hash tables' probes take, and the seed that its hashes use.
///
/// A heap holds strings, tables, and functions: the prototypes that hold compiled code, the Lua
/// closures of them, native functions, and the cells of captured locals. The memory spec's other
/// kinds of object join it from M2.12 on, each in an arena of its own. It implements [`Arenas`]
/// with [`Value`] as its counted reference, so [`Arenas::release`] drops a value, and frees what
/// only that value kept alive.
///
/// # Strings
///
/// A string is an immutable sequence of bytes, not necessarily UTF-8. Strings of 40 bytes or fewer
/// are interned: the heap keeps one copy of each, so two short strings with the same bytes are the
/// same object, and compare by handle. Longer strings are compared by their bytes, and hashed the
/// first time [`Heap::string_hash`] asks.
///
/// # Tables
///
/// A table maps keys to values. Its array part holds the values of the integer keys 0 to n − 1,
/// and its hash part every other key, as the [VM spec] describes. [`Heap::create_table`] makes
/// one, [`Heap::table_get`] and [`Heap::table_set`] read and write its entries without
/// metamethods, [`Heap::table_length`] gives `#t`, and [`Heap::table_next`] walks its entries.
///
/// Where a table has several borders, `#t` gives the one PUC-Rio Lua 5.5.1 gives for the same table
/// with every integer key one higher, built by the same operations: the table's sizes, its nodes,
/// and the hint `#` starts from follow PUC-Rio's.
///
/// A table holds a counted reference to each value it holds, and to the key of each entry. Setting
/// an entry's value to `nil` deletes the entry and drops both.
///
/// # Functions
///
/// [`Heap::create_native`] makes a native function, a Rust function that scripts call. A
/// [`Vm`](crate::Vm) loads compiled code into its heap and makes Lua closures of it.
///
/// # Work units
///
/// Each probe step past the first in a hash table, a table's hash part or the intern table of
/// short strings, counts one work unit, which [`Heap::work_units`] reports, so that the instruction
/// limit can stop a script whose keys were crafted to collide (ADR-0020, ADR-0043).
///
/// # The hash seed
///
/// Every string hash depends on the heap's seed, which [`Heap::new`] takes at random, so that a
/// script can't predict which strings collide in a hash table. [`Heap::with_seed`] fixes it, for
/// a host that needs runs to repeat exactly: two heaps with the same seed hash every string alike,
/// on every target, and two that do the same things in the same order visit each table's keys in
/// the same order. A table used as a key hashes by its handle, mixed with the seed, never by an
/// address.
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
///
/// [VM spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/vm.md#tables
#[derive(Debug)]
pub struct Heap {
    strings: Strings,
    pub(crate) prototypes: Arena<Proto>,
    tables: Arena<Table>,
    pub(crate) closures: Arena<Closure>,
    pub(crate) natives: Arena<Native>,
    pub(crate) cells: Arena<Cell>,
    pub(crate) meter: Meter,
    work: Work,
    seed: u64,
    key: Key,
    border: u32,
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
            prototypes: Arena::new(),
            tables: Arena::new(),
            closures: Arena::new(),
            natives: Arena::new(),
            cells: Arena::new(),
            meter: Meter::new(),
            work: Work::new(),
            seed,
            key: Key::from_seed(seed),
            border: hash::border_bits(seed),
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

    /// Returns the work units the heap has counted since it was made: one for each probe step past
    /// the first in a table's hash part or in the intern table of short strings. The count stops
    /// at `u64::MAX`.
    #[must_use]
    pub const fn work_units(&self) -> u64 {
        self.work.units()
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
            .create(bytes, self.key, &mut self.meter, &mut self.work)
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
    /// that holds values does. A number, a boolean, `nil`, or [`Value::Unassigned`] refers to no
    /// object, so this does nothing for one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live object.
    pub fn increment(&mut self, value: Value) -> Result<(), Error> {
        match value {
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Unassigned => Ok(()),
            Value::String(handle) => self.strings.increment(handle),
            Value::Table(handle) => self.tables.increment(handle),
            Value::Function(handle) => self.closures.increment(handle),
            Value::Native(handle) => self.natives.increment(handle),
        }
    }

    /// Returns a new, empty table, as a counted reference that the caller owns, with an array part
    /// of `array` slots and a hash part with room for `hash` keys, as a table constructor asks for.
    ///
    /// A table counts 88 bytes, 16 for each slot of its array part, and 40 for each node of its
    /// hash part, whose number of nodes is the power of two at or above `hash`, or 0 for 0.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] when `array` is more than 2^31 or `hash` more than 2^30,
    /// and [`Error::OutOfMemory`] when the system refuses an allocation, or the tables' arena
    /// already holds `u32::MAX` tables.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(3);
    /// // `{10, nil, 30}`: room for three positional fields, with the keys 0, 1, and 2.
    /// let table = heap.create_table(3, 0)?;
    /// if let Value::Table(handle) = table {
    ///     heap.table_set(handle, Value::Integer(0), Value::Integer(10))?;
    ///     heap.table_set(handle, Value::Integer(2), Value::Integer(30))?;
    ///     assert_eq!(heap.table_get(handle, Value::Float(2.0))?, Value::Integer(30));
    ///     // Both 1 and 3 are borders; PUC-Rio Lua 5.5.1 gives 1 for its twin's table.
    ///     assert_eq!(heap.table_length(handle)?, 1);
    ///     assert_eq!(heap.table_entries(handle)?, 2);
    /// }
    /// heap.release(table)?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_table(&mut self, array: usize, hash: usize) -> Result<Value, Error> {
        self.new_table(array, hash).map(Value::Table)
    }

    /// Returns the handle of a new, empty table with room for `array` and `hash` entries, as
    /// [`Heap::create_table`] makes it.
    pub(crate) fn new_table(&mut self, array: usize, hash: usize) -> Result<Handle, Error> {
        Table::new(array, hash).and_then(|table| {
            let charge = table.parts_charge();
            self.tables
                .insert(table, &mut self.meter)
                .inspect(|_| self.meter.charge(charge))
        })
    }

    /// Returns the value of `key` in the table `table` names, without metamethods, as a counted
    /// reference that the caller owns; `nil` when the table has none. A float with an integer
    /// value, such as `2.0`, reads the integer's entry, and `nil` and NaN read `nil`.
    ///
    /// A key that names no live object is in no table, so it reads `nil`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_get(&mut self, table: Handle, key: Value) -> Result<Value, Error> {
        let (tables, mut cx, _) = self.tables_and_context();
        let value = tables.get(table).map(|table| table.get(key, &mut cx))?;
        self.increment(value).map(|()| value)
    }

    /// Sets the value of `key` in the table `table` names to `value`, without metamethods. The
    /// table counts its own references to `key` and `value`, so the caller keeps its own.
    ///
    /// A float with an integer value, such as `2.0`, is stored as the integer. Setting a value to
    /// `nil` deletes the entry and drops the table's references to its key and its value. Setting
    /// a new key may rehash the table, which sizes both parts again as PUC-Rio Lua 5.5.1 would.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IndexIsNil`] when `key` is `nil`, and [`Error::IndexIsNan`] when it is
    /// NaN, whatever `value` is. Returns [`Error::StaleHandle`] when `table` names no live table,
    /// or `key` or `value` refers to no live object, and [`Error::OutOfMemory`] when a rehash
    /// can't allocate. The table is unchanged after an error.
    pub fn table_set(&mut self, table: Handle, key: Value, value: Value) -> Result<(), Error> {
        let key = table::key(key)?;
        // The table's own references, counted first, so that a stale key or value changes nothing.
        self.increment(key)?;
        self.increment(value)
            .or_else(|error| self.release(key).and(Err(error)))?;
        let (tables, mut cx, meter) = self.tables_and_context();
        let stored = tables
            .get_mut(table)
            .and_then(|table| table.set(key, value, &mut cx, meter));
        match stored {
            Ok(stored) => {
                let old = self.release(stored.old);
                let key = match stored.key {
                    KeyChange::Same => self.release(key),
                    KeyChange::Added => Ok(()),
                    KeyChange::Dropped(held) => self.release(key).and(self.release(held)),
                };
                old.and(key)
            }
            Err(error) => self.release(value).and(self.release(key)).and(Err(error)),
        }
    }

    /// Returns `#t` for the table `table` names, without metamethods: a border, an n where the key
    /// n − 1 has a value and n has none, or 0 when 0 has none. When the table has several borders,
    /// it returns the one PUC-Rio Lua 5.5.1 returns for the same table with every integer key one
    /// higher.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_length(&mut self, table: Handle) -> Result<i64, Error> {
        let (tables, mut cx, _) = self.tables_and_context();
        tables
            .get_mut(table)
            .map(|table| i64::try_from(table.length(&mut cx)).unwrap_or(i64::MAX))
    }

    /// Returns the entry after `key` in the table `table` names, or its first entry when `key` is
    /// `nil`, as `next` does, with the key and the value as counted references that the caller
    /// owns. Returns `None` after the last entry.
    ///
    /// The array part comes first, in order, then the hash part. A loop may set the value of the
    /// key it is on to `nil` and go on from that key.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidKeyToNext`] when the table doesn't hold `key`, and
    /// [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_next(
        &mut self,
        table: Handle,
        key: Value,
    ) -> Result<Option<(Value, Value)>, Error> {
        let (tables, mut cx, _) = self.tables_and_context();
        match tables
            .get(table)
            .and_then(|table| table.next(key, &mut cx))?
        {
            Some((key, value)) => self
                .increment(key)
                .and(self.increment(value))
                .map(|()| Some((key, value))),
            None => Ok(None),
        }
    }

    /// Gives the array part of the table `table` names exactly `len` slots when it has fewer, as
    /// PUC-Rio's `luaH_resizearray` does before `SETLIST` stores a constructor's values, keeping
    /// the hash part's size. Entries of the hash part that the new slots hold move to them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] when `len` is more than 2^31, [`Error::OutOfMemory`] when
    /// the system refuses the allocation, and [`Error::StaleHandle`] when `table` names no live
    /// table.
    pub(crate) fn table_grow_array(&mut self, table: Handle, len: usize) -> Result<(), Error> {
        let (tables, mut cx, meter) = self.tables_and_context();
        tables
            .get_mut(table)
            .and_then(|table| table.grow_array(len, &mut cx, meter))
    }

    /// Returns the number of entries in the table `table` names, the keys whose value isn't `nil`.
    /// A table with no entries and no metatable is false in a truth test (ADR-0025).
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_entries(&self, table: Handle) -> Result<usize, Error> {
        self.tables.get(table).map(Table::entries)
    }

    /// Returns whether `value` is true when a condition tests it, by Python's rule (ADR-0025):
    /// `nil`, `false`, a zero, `-0.0` included, the empty string, and a table with no entries are
    /// false, and every other value is true, a NaN and every function included.
    /// [`Value::Unassigned`], which no script sees, is false, as `nil` is.
    ///
    /// No value has a metatable yet, so a table with entries is true. M2.10 adds metatables, which
    /// make an empty table true and let `__bool` decide (ADR-0047).
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live string or table.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// assert!(!heap.truth(Value::Integer(0))?);
    /// assert!(heap.truth(Value::Float(f64::NAN))?);
    /// let empty = heap.create_string(b"")?;
    /// assert!(!heap.truth(empty)?);
    /// # Ok(())
    /// # }
    /// ```
    pub fn truth(&self, value: Value) -> Result<bool, Error> {
        match value {
            Value::Nil | Value::Unassigned => Ok(false),
            Value::Boolean(value) => Ok(value),
            Value::Integer(value) => Ok(value != 0),
            Value::Float(value) => Ok(value != 0.0),
            Value::String(handle) => self.string_bytes(handle).map(|bytes| !bytes.is_empty()),
            Value::Table(handle) => self.table_entries(handle).map(|entries| entries > 0),
            Value::Function(_) | Value::Native(_) => Ok(true),
        }
    }

    /// Returns whether `a` and `b` are equal without metamethods, as `rawequal` and `is` compare
    /// them: numbers by value, so `1` equals `1.0`, strings by their bytes, booleans and `nil` by
    /// value, and tables and functions by identity.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `a` and `b` are both strings and either names no live
    /// string.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let heap = Heap::with_seed(1);
    /// assert!(heap.raw_equal(Value::Integer(1), Value::Float(1.0))?);
    /// assert!(!heap.raw_equal(Value::Integer(1), Value::Boolean(true))?);
    /// # Ok(())
    /// # }
    /// ```
    pub fn raw_equal(&self, a: Value, b: Value) -> Result<bool, Error> {
        match (a, b) {
            (Value::String(a), Value::String(b)) => self.strings_equal(a, b),
            _ => Ok(number::equal(a, b).unwrap_or(a == b)),
        }
    }

    /// Frees every object on a dying list, and each object whose count reaches 0 in turn.
    fn free_pending(&mut self) -> Result<(), Error> {
        while self.free_dying()? {}
        Ok(())
    }

    /// Returns the tables' arena, what a table needs from the rest of the heap, and the meter,
    /// borrowed apart.
    fn tables_and_context(&mut self) -> (&mut Arena<Table>, Context<'_>, &mut Meter) {
        (
            &mut self.tables,
            Context {
                strings: &mut self.strings,
                key: self.key,
                border: self.border,
                work: &mut self.work,
            },
            &mut self.meter,
        )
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

    /// Drops a counted reference to the object `reference` refers to, if any, and frees each
    /// object whose count that brings to 0, as [`Arenas::release`] does. A value that refers to no
    /// object returns at once, since dropping it frees nothing.
    fn release(&mut self, reference: Value) -> Result<(), Error> {
        match reference {
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Unassigned => Ok(()),
            object => self.decrement(object).and_then(|()| self.free_pending()),
        }
    }

    /// Drops a counted reference to the object `reference` refers to, if any. A short string whose
    /// last reference goes leaves the intern table at once, so that making a string with its
    /// bytes makes a new one, and it waits on its arena's dying list to be freed.
    fn decrement(&mut self, reference: Value) -> Result<(), Error> {
        match reference {
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Unassigned => Ok(()),
            Value::String(handle) => {
                self.strings
                    .decrement(handle, &mut self.meter, &mut self.work)
            }
            Value::Table(handle) => self.tables.decrement(handle),
            Value::Function(handle) => self.closures.decrement(handle),
            Value::Native(handle) => self.natives.decrement(handle),
        }
    }

    /// Frees one dying object, taking from the arenas in the order of the memory spec's table of
    /// them: strings, prototypes, tables, closures, native functions, then cells. A string and a
    /// native function hold no references. A prototype drops its references to its constants and
    /// its children; a table to every key and value it holds; a closure to its prototype and its
    /// cells; and a closed cell to its value. Those whose count reaches 0 join their dying lists.
    ///
    /// Every reference an object held is dropped, even after one fails, so that no count is left
    /// high.
    fn free_dying(&mut self) -> Result<bool, Error> {
        if self.strings.take_dying(&mut self.meter) {
            return Ok(true);
        }
        let mut dropped = Ok(());
        if let Some(proto) = self.prototypes.take_dying(&mut self.meter) {
            self.meter.refund(proto.parts_charge());
            for value in proto.constants {
                dropped = dropped.and(self.decrement(value));
            }
            for child in proto.children {
                dropped = dropped.and(self.prototypes.decrement(child));
            }
            return dropped.map(|()| true);
        }
        if let Some(table) = self.tables.take_dying(&mut self.meter) {
            self.meter.refund(table.parts_charge());
            for value in table.into_references() {
                dropped = dropped.and(self.decrement(value));
            }
            return dropped.map(|()| true);
        }
        if let Some(closure) = self.closures.take_dying(&mut self.meter) {
            self.meter.refund(closure.parts_charge());
            dropped = self.prototypes.decrement(closure.proto);
            for cell in closure.cells {
                dropped = dropped.and(self.cells.decrement(cell));
            }
            return dropped.map(|()| true);
        }
        if self.natives.take_dying(&mut self.meter).is_some() {
            return Ok(true);
        }
        match self.cells.take_dying(&mut self.meter) {
            Some(Cell::Closed(value)) => self.decrement(value).map(|()| true),
            Some(Cell::Open(_)) => Ok(true),
            None => Ok(false),
        }
    }
}
