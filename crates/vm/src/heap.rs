//! The heap of one state: its arenas, the count of their bytes, the count of work units its hash
//! tables' probes take, and the seed its hashes use. The values that refer into it are its counted
//! references.

use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, DefaultHasher};
use std::mem;

use crate::collection::Sequence;
use crate::collector::{Collectable, Collector};
use crate::function::{Cell, Closure, Native, Proto};
use crate::hash::{self, Key};
use crate::limits::Limits;
use crate::meta::{EVENTS, Event, Marked, SHARED_METATABLES};
use crate::number;
use crate::string::Strings;
use crate::table::{self, Context, KeyChange, Mode, Sizes, Table};
use crate::userdata::Userdata;
use crate::vm::Thread;
use crate::work::Work;
use crate::{Arena, Arenas, Error, Handle, Meter, Object, Value};

/// The bytes each entry of the table of object IDs counts: the object, its ID, and the hash table's
/// room around them.
const ID_CHARGE: u64 = 32;

/// An object that can have an ID: one the loop collector knows, or a string, which holds no
/// references and so is never part of a loop; or an upvalue of a native function, which
/// `debug.upvalueid` names (ADR-0072).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Named {
    /// A table, a list, a tuple, a set, a function, a cell, a userdata, or a thread.
    Object(Collectable),
    /// A string.
    String(Handle),
    /// Upvalue `n`, counted from 0, of the native function of the handle.
    Upvalue(Handle, usize),
}

impl From<Collectable> for Named {
    fn from(object: Collectable) -> Self {
        Self::Object(object)
    }
}

/// The heap of one state: the objects its [`Value`]s refer to, the count of their bytes, the count
/// of the work units its hash tables' probes take, and the seed that its hashes use.
///
/// A heap holds strings, tables, lists, tuples, sets, functions: the prototypes that hold compiled
/// code, the Lua closures of them, native functions, and the cells of captured locals, userdata,
/// and threads. The memory spec's classes and instances will join it, each in an arena of its own
/// (ADR-0007). It
/// implements [`Arenas`] with [`Value`] as its counted reference, so [`Arenas::release`] drops a
/// value, and frees what only that value kept alive.
///
/// # Metatables
///
/// [`Heap::set_metatable`] gives a table or a userdata a metatable of its own, and every value of
/// another type the metatable its type shares, and [`Heap::metatable`] reads it. A table or a
/// userdata whose metatable has `__gc` is marked for finalization: when its last reference goes, it
/// waits in a queue for a [`Vm`](crate::Vm) to run its finalizer, instead of being freed. A table
/// whose metatable's
/// `__mode` holds `k` or `v` is weak: it holds no count on the tables and functions of its weak keys
/// or values, so an entry goes when nothing else holds its weak part.
///
/// # The loop collector
///
/// Counting can't free objects that refer to each other in a loop, so a decrement that leaves an
/// object's count above 0 records it as a candidate, and [`Heap::collect`] frees whatever only loops
/// keep alive, by trial deletion from the candidates. A [`Vm`](crate::Vm) runs a collection at a
/// safe point once the bytes allocated since the last one pass the pause that
/// [`Heap::set_collector_param`] sets, unless [`Heap::set_automatic`] turned that off, and on
/// request. [`Heap::record_collections`] logs each [`Collection`](crate::Collection).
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
/// # Lists, tuples, and sets
///
/// [`Heap::create_list`] makes a list, which [`Heap::list_append`] grows, and [`Heap::create_tuple`]
/// a tuple; [`Heap::elements`] reads either one's values. A tuple used as a table key, or as a
/// set's member, is found by its values, so two tuples built apart with equal values are one key
/// (ADR-0026). [`Heap::create_set`] makes a set, [`Heap::set_add`] adds a member to it, and
/// [`Heap::set_contains`] and [`Heap::set_len`] read it. A list or a set used as a key, or as a
/// member, raises [`Error::Unhashable`] (ADR-0050).
///
/// # Functions
///
/// [`Heap::create_native`] makes a native function, a Rust function that scripts call. A
/// [`Vm`](crate::Vm) loads compiled code into its heap and makes Lua closures of it.
///
/// # Userdata
///
/// [`Heap::create_userdata`] makes a userdata of a host's Rust value, which the heap holds but
/// never reads, and [`Heap::userdata`] gives the value back. A userdata has a metatable of its own,
/// and a fixed number of user values, which [`Heap::user_value`] and [`Heap::set_user_value`] read
/// and write, for the Lua values the host's value needs.
///
/// # Threads
///
/// [`Heap::create_thread`] makes a coroutine of a function, which a [`Vm`](crate::Vm) runs when a
/// native function resumes it (ADR-0053).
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
/// script can't predict which strings collide in a hash table, except on `wasm32-unknown-unknown`,
/// where it takes the fixed seed 0. [`Heap::with_seed`] fixes it, for a host that needs runs to
/// repeat exactly: two heaps with the same seed hash every string alike, on every target, and two
/// that do the same things in the same order visit each table's keys in the same order. A table
/// used as a key hashes by its handle, mixed with the seed, never by an address.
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
    pub(crate) strings: Strings,
    pub(crate) prototypes: Arena<Proto>,
    pub(crate) tables: Arena<Table>,
    /// The lists and the tuples, which share one arena, as the memory spec's table of arenas has it.
    pub(crate) sequences: Arena<Sequence>,
    /// The sets, each a table whose keys are its members.
    pub(crate) sets: Arena<Table>,
    pub(crate) closures: Arena<Closure>,
    pub(crate) natives: Arena<Native>,
    pub(crate) cells: Arena<Cell>,
    pub(crate) userdata: Arena<Userdata>,
    pub(crate) threads: Arena<Thread>,
    pub(crate) meter: Meter,
    pub(crate) work: Work,
    seed: u64,
    pub(crate) key: Key,
    pub(crate) border: u32,
    /// The SplitMix64 state from which [`Heap::pivot_bits`] draws `table.sort`'s random pivots.
    pivots: u64,
    /// The key under which [`Heap::make_seed`] hashes its count, a key apart from the hash key.
    seed_key: Key,
    /// The number of seeds [`Heap::make_seed`] has made.
    seeds_made: u64,
    /// The name of each metamethod event, such as `__index`, a counted reference made the first
    /// time a lookup needs it.
    pub(crate) events: [Option<Handle>; EVENTS],
    /// The metatable of every value of a type other than a table, a counted reference: one each
    /// for `nil`, booleans, numbers, strings, functions, lists, tuples, sets, and threads.
    pub(crate) type_metatables: [Option<Handle>; SHARED_METATABLES],
    /// The objects marked for finalization, in the order they were marked. An entry whose object
    /// was since queued or freed stays until the list is next compacted; an object's entry is the
    /// one whose position its arena's slot names.
    pub(crate) marks: Vec<Marked>,
    /// The number of objects marked for finalization.
    pub(crate) marked: usize,
    /// The objects whose finalizers wait to run, each with one counted reference, in the order
    /// they were queued. Its capacity always has room for every marked object as well, so
    /// queueing one never allocates.
    pub(crate) finalizers: VecDeque<Value>,
    /// Whether the state is being dropped, when `setmetatable` marks no object.
    pub(crate) closing: bool,
    /// Whether a finalizer is running, when the finalizers that wait don't start and no loop
    /// collection runs until it returns.
    pub(crate) finalizing: bool,
    /// The mask and the count of the running thread's hook, which a new coroutine gets, as
    /// PUC-Rio's `lua_newthread` copies them (ADR-0072).
    pub(crate) inherited_hook: (u8, i64),
    /// The loop collector's candidates, weak tables, schedule, and log.
    pub(crate) collector: Collector,
    /// The limits the state runs under, which [`Heap::set_limits`] sets.
    limits: Limits,
    /// The instructions and work units counted when the running call from the host started, from
    /// which its instruction limit counts.
    budget_start: u64,
    /// How many of the objects at the front of the queue of pending finalizers wait for the next
    /// collection, because a limit stopped the call that was to run them (ADR-0059). No safe point
    /// runs them, and the next collection runs them first.
    pub(crate) held: usize,
    /// The ID of each live object that has been given one (ADR-0019: objects print as IDs). Each
    /// object with an entry has the flag of [`IDENTIFIED`](crate::arena::IDENTIFIED) in its slot,
    /// so freeing it removes its entry. Its keys are handles the heap gives out, so a fixed hash
    /// suits it, and the table is never walked, so its order never shows.
    ids: HashMap<Named, u64, BuildHasherDefault<DefaultHasher>>,
    /// The last ID given, 0 before the first.
    last_id: u64,
}

/// Which objects of a heap are live, for the operations on a weak table, which hold no count on
/// the objects of their weak keys or values. Strings, numbers, booleans, and `nil` are always
/// live: a weak table counts them.
#[derive(Clone, Copy)]
pub(crate) struct Live<'a> {
    tables: &'a Arena<Table>,
    sequences: &'a Arena<Sequence>,
    sets: &'a Arena<Table>,
    closures: &'a Arena<Closure>,
    natives: &'a Arena<Native>,
    userdata: &'a Arena<Userdata>,
    threads: &'a Arena<Thread>,
}

impl Live<'_> {
    /// Returns whether `value` names a live object, or is a value that names no object but a
    /// string.
    pub(crate) fn holds(&self, value: Value) -> bool {
        match value {
            Value::Table(handle) => self.tables.is_live(handle),
            Value::List(handle) | Value::Tuple(handle) => self.sequences.is_live(handle),
            Value::Set(handle) => self.sets.is_live(handle),
            Value::Function(handle) => self.closures.is_live(handle),
            Value::Native(handle) => self.natives.is_live(handle),
            Value::Userdata(handle) => self.userdata.is_live(handle),
            Value::Thread(handle) => self.threads.is_live(handle),
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Unassigned => true,
        }
    }
}

impl Heap {
    /// Returns an empty heap with a random seed, taken from the standard library's `RandomState`.
    /// Two heaps get different seeds.
    ///
    /// On `wasm32-unknown-unknown`, where the standard library has no source of randomness, the
    /// seed is the fixed seed 0 instead, the same in every run, so a host there that runs scripts
    /// it didn't write passes a seed from the browser's `crypto.getRandomValues` to
    /// [`Heap::with_seed`] (ADR-0028).
    #[must_use]
    pub fn new() -> Self {
        Self::with_seed(hash::default_seed())
    }

    /// Returns an empty heap whose hashes use `seed`.
    #[must_use]
    pub const fn with_seed(seed: u64) -> Self {
        Self {
            strings: Strings::new(),
            prototypes: Arena::new(),
            tables: Arena::new(),
            sequences: Arena::new(),
            sets: Arena::new(),
            closures: Arena::new(),
            natives: Arena::new(),
            cells: Arena::new(),
            userdata: Arena::new(),
            threads: Arena::new(),
            meter: Meter::new(),
            work: Work::new(),
            seed,
            key: Key::from_seed(seed),
            border: hash::border_bits(seed),
            pivots: hash::pivot_state(seed),
            seed_key: hash::seed_key(seed),
            seeds_made: 0,
            events: [None; EVENTS],
            type_metatables: [None; SHARED_METATABLES],
            marks: Vec::new(),
            marked: 0,
            finalizers: VecDeque::new(),
            closing: false,
            finalizing: false,
            inherited_hook: (0, 0),
            collector: Collector::new(),
            limits: Limits::DEFAULT,
            budget_start: 0,
            held: 0,
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
            last_id: 0,
        }
    }

    /// Returns the seed the heap's hashes use, so that a host can record a random one and repeat a
    /// run with it.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Returns 32 random bits for `table.sort` to pick a pivot with, where PUC-Rio Lua 5.5.1's
    /// `sort` takes them from `luaL_makeseed`, the time and a stack address: the low 32 bits of
    /// the next output of a SplitMix64 stream started from the heap's seed, after the three outputs
    /// that make the hash key and the bits `#` searches with (ADR-0062). Heaps with the same seed
    /// give the same bits in the same order on every target, and a script that doesn't know the
    /// seed can't predict them.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::Heap;
    ///
    /// let (mut a, mut b) = (Heap::with_seed(7), Heap::with_seed(7));
    /// let first = a.pivot_bits();
    /// assert_eq!(b.pivot_bits(), first);
    /// assert_ne!(a.pivot_bits(), first);
    /// ```
    pub const fn pivot_bits(&mut self) -> u32 {
        hash::pivot_bits(&mut self.pivots)
    }

    /// Returns a new seed for `math.random`'s generator, where PUC-Rio Lua 5.5.1 takes one from
    /// `luaL_makeseed`, the time and an address: SipHash-1-3 of the number of seeds made before,
    /// as eight little-endian bytes, under a key that the heap makes from its seed as it makes the
    /// hash key, but from the seed's bitwise complement (ADR-0064: `math.random`'s seeds come from
    /// a keyed hash). Heaps with the same seed give the same seeds in the same order on every
    /// target, and a seed tells a script nothing of the hash key or of the next seed.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::Heap;
    ///
    /// let (mut a, mut b) = (Heap::with_seed(7), Heap::with_seed(7));
    /// let first = a.make_seed();
    /// assert_eq!(b.make_seed(), first);
    /// assert_ne!(a.make_seed(), first);
    /// assert_ne!(Heap::with_seed(8).make_seed(), first);
    /// ```
    pub fn make_seed(&mut self) -> u64 {
        let seed = self.seed_key.hash(&self.seeds_made.to_le_bytes());
        self.seeds_made = self.seeds_made.wrapping_add(1);
        seed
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

    /// Returns the limits the heap's state runs under, which [`Heap::set_limits`] set: none on
    /// memory and instructions, and sources of up to 16 MB, for a new heap.
    #[must_use]
    pub const fn limits(&self) -> Limits {
        self.limits
    }

    /// Sets the limits the heap's state runs under (ADR-0014: the VM is the sandbox). The memory
    /// limit holds from the next allocation on: one that would take the bytes the heap counts past
    /// it runs one loop collection, and fails with [`Error::MemoryLimit`] when it still would. A
    /// limit below the bytes counted already refuses every allocation until enough are freed. The
    /// instruction limit holds from the next instruction, counted from the start of the running
    /// call from the host, and the source length from the next [`Vm::load_text`](crate::Vm::load_text).
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Limits};
    ///
    /// let mut heap = Heap::with_seed(5);
    /// heap.set_limits(Limits::default().memory(100));
    /// // A string of 10 bytes counts 48 bytes, 10 for its bytes, and 32 for its entry in the
    /// // intern table: 90 in all.
    /// let ten = heap.create_string(b"0123456789")?;
    /// assert_eq!(heap.bytes(), 90);
    /// assert_eq!(heap.create_string(b"another"), Err(Error::MemoryLimit { limit: 100 }));
    /// assert_eq!(heap.bytes(), 90);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
        self.meter.set_limit(limits.memory.unwrap_or(u64::MAX));
    }

    /// Starts the count of the instruction limit at zero, for a call from the host into a state
    /// that runs nothing (ADR-0021: instructions are limited per call).
    pub(crate) const fn start_budget(&mut self) {
        self.budget_start = self.counted();
    }

    /// Returns the instructions and work units counted since the heap was made.
    const fn counted(&self) -> u64 {
        self.collector
            .instructions
            .saturating_add(self.work.units())
    }

    /// Returns the instructions and work units the running call from the host has taken.
    pub(crate) const fn spent(&self) -> u64 {
        self.counted().saturating_sub(self.budget_start)
    }

    /// Counts one more instruction, or refuses it with [`Error::InstructionLimit`] when the running
    /// call from the host has taken all its instruction limit allows, so that a call stops one
    /// unit past its limit.
    pub(crate) fn count_instruction(&mut self) -> Result<(), Error> {
        match self
            .limits
            .instructions
            .filter(|&limit| self.spent() >= limit)
        {
            Some(limit) => Err(Error::InstructionLimit { limit }),
            None => {
                self.collector.instructions = self.collector.instructions.saturating_add(1);
                Ok(())
            }
        }
    }

    /// Returns the work units and instructions that the running call from the host may still take
    /// before its instruction limit, or `None` when the state runs without one. A native function
    /// that can't count each step as it goes, such as the pattern matcher, which reads strings
    /// the heap holds while it runs, stops once its steps pass this many, then counts them with
    /// [`Heap::spend`], which refuses them.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Limits};
    ///
    /// let mut heap = Heap::with_seed(1);
    /// assert_eq!(heap.work_left(), Some(1_000_000_000));
    /// heap.set_limits(Limits::none());
    /// assert_eq!(heap.work_left(), None);
    /// heap.set_limits(Limits::default().instructions(100));
    /// heap.spend(30)?;
    /// assert_eq!(heap.work_left(), Some(70));
    /// # Ok::<(), Error>(())
    /// ```
    #[must_use]
    pub fn work_left(&self) -> Option<u64> {
        self.limits
            .instructions
            .map(|limit| limit.saturating_sub(self.spent()))
    }

    /// Counts `units` work units for work about to be done, or refuses them with
    /// [`Error::InstructionLimit`] when they would take the running call from the host past its
    /// instruction limit, so that a long operation stops before it starts. A native function
    /// counts its work with it, as the standard library's string functions count each byte they
    /// make (ADR-0060), so that the instruction limit bounds the work of one call.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InstructionLimit`], and counts nothing, when `units` are more than
    /// [`Heap::work_left`] gives.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Limits};
    ///
    /// let mut heap = Heap::with_seed(1);
    /// heap.set_limits(Limits::default().instructions(100));
    /// heap.spend(100)?;
    /// assert_eq!(heap.work_units(), 100);
    /// assert_eq!(heap.spend(1), Err(Error::InstructionLimit { limit: 100 }));
    /// assert_eq!(heap.work_units(), 100);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn spend(&mut self, units: usize) -> Result<(), Error> {
        let wanted = u64::try_from(units).unwrap_or(u64::MAX);
        let left = |limit: u64| limit.saturating_sub(self.spent());
        match self
            .limits
            .instructions
            .filter(|&limit| wanted > left(limit))
        {
            Some(limit) => Err(Error::InstructionLimit { limit }),
            None => {
                self.work.add(units);
                Ok(())
            }
        }
    }

    /// Runs `operation`, an allocation that leaves the heap as it was when it fails, and when it
    /// fails for want of memory, runs one loop collection and tries once more, so that garbage
    /// loops never stop a script at the memory limit (the sandbox spec's "When a limit is
    /// reached"). No collection runs while a finalizer does, so a finalizer's allocation fails at
    /// once.
    ///
    /// `operation` may run while values sit in registers and in the host's hands, which count
    /// their references, but never inside a release or a collection, which leave counts and
    /// references apart for a while.
    pub(crate) fn with_room<T>(
        &mut self,
        mut operation: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        match operation(self) {
            Err(error) if error.wants_memory() => self.collect().and_then(|_| operation(self)),
            done => done,
        }
    }

    /// Makes sure `bytes` more can be counted without passing the memory limit, running one loop
    /// collection when they can't yet, for allocations about to be made that can't run one
    /// themselves. It counts nothing itself. A native function that builds a large result in a
    /// buffer of its own, before [`Heap::create_string`] counts it, asks for the buffer's room
    /// first, so that the buffer never passes the limit either (ADR-0060).
    ///
    /// # Errors
    ///
    /// Returns [`Error::MemoryLimit`] when they still can't after the collection.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Limits};
    ///
    /// let mut heap = Heap::with_seed(1);
    /// heap.set_limits(Limits::default().memory(1000));
    /// heap.make_room(1000)?;
    /// assert_eq!(heap.bytes(), 0);
    /// assert_eq!(heap.make_room(1001), Err(Error::MemoryLimit { limit: 1000 }));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn make_room(&mut self, bytes: u64) -> Result<(), Error> {
        self.with_room(|heap| heap.meter.admit(bytes))
    }

    /// Holds every pending finalizer for the next collection, after a limit stopped the call that
    /// was to run them (ADR-0059). Those the objects behind them in the queue took out of the tables
    /// of weak values take their own look again when they run.
    pub(crate) fn hold_finalizers(&mut self) {
        self.held = self.finalizers.len();
        self.collector.cleared = 0;
    }

    /// Lets the finalizers held for the next collection run, first, in the order they were queued.
    pub(crate) const fn release_finalizers(&mut self) {
        self.held = 0;
        self.collector.cleared = 0;
    }

    /// Returns a string with `bytes`, as a counted reference that the caller owns.
    ///
    /// For 40 bytes or fewer, it returns the live string with those bytes, if there is one, with
    /// one more reference. Otherwise it makes a new string, which counts 48 bytes, 1 for each of
    /// its bytes, and 32 more when it is interned.
    ///
    /// # Errors
    ///
    /// Returns [`Error::MemoryLimit`] when the string would take the bytes the heap counts past its
    /// memory limit after a loop collection, and [`Error::OutOfMemory`] when the system refuses an
    /// allocation, or the strings' arena already holds `u32::MAX` strings.
    pub fn create_string(&mut self, bytes: &[u8]) -> Result<Value, Error> {
        self.with_room(|heap| {
            heap.strings
                .create(bytes, heap.key, &mut heap.meter, &mut heap.work)
        })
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

    /// Returns the text of `error`, as PUC-Rio Lua 5.5.1's `lua` writes an error that reaches it:
    /// a string value's bytes, a number value's text, `(error object is a table value)` for any
    /// other value, naming its type, and the message of any other error.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// let message = heap.create_string(b"boom")?;
    /// assert_eq!(heap.error_text(&Error::Value(message)), b"boom");
    /// assert_eq!(heap.error_text(&Error::Value(Value::Integer(42))), b"42");
    /// assert_eq!(heap.error_text(&Error::Value(Value::Nil)), b"(error object is a nil value)");
    /// assert_eq!(heap.error_text(&Error::NotCallable("nil")), b"attempt to call a nil value");
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn error_text(&self, error: &Error) -> Vec<u8> {
        match error {
            Error::Value(Value::String(handle)) => self
                .string_bytes(*handle)
                .map_or_else(|stale| stale.to_string().into_bytes(), <[u8]>::to_vec),
            Error::Value(value) => value
                .to_number_text()
                .unwrap_or_else(|| error.to_string())
                .into_bytes(),
            other => other.to_string().into_bytes(),
        }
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
            Value::List(handle) | Value::Tuple(handle) => self.sequences.increment(handle),
            Value::Set(handle) => self.sets.increment(handle),
            Value::Function(handle) => self.closures.increment(handle),
            Value::Native(handle) => self.natives.increment(handle),
            Value::Userdata(handle) => self.userdata.increment(handle),
            Value::Thread(handle) => self.threads.increment(handle),
        }
    }

    /// Returns the ID of the object `value` names, giving it the next one the first time it is
    /// asked for, as `tostring` and `print` show it after `#` (ADR-0019: objects print as IDs,
    /// never addresses). IDs start at 1 and are never given twice in a heap, even after their
    /// objects are freed, so they depend only on the order of the requests. Each object with an ID
    /// counts 32 bytes more until it is freed.
    ///
    /// Tables, Lua and native functions, userdata, and threads have IDs, which `tostring` names,
    /// and so do strings, lists, tuples, and sets, which `string.format("%p")` names; `nil`, a
    /// boolean, and a number give `None`. Two short strings with the same bytes are one object
    /// (see [Strings](Heap#strings)), so they have one ID.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` names no live object, [`Error::MemoryLimit`] when
    /// a new ID's 32 bytes would pass the memory limit after a loop collection, and
    /// [`Error::OutOfMemory`] when the system refuses an allocation.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// let (first, second) = (heap.create_table(0, 0)?, heap.create_table(0, 0)?);
    /// assert_eq!(heap.object_id(second)?, Some(1));
    /// assert_eq!(heap.object_id(first)?, Some(2));
    /// assert_eq!(heap.object_id(second)?, Some(1));
    /// heap.release(second)?;
    /// let third = heap.create_table(0, 0)?;
    /// // The third table reuses the second's slot, but never its ID.
    /// assert_eq!(heap.object_id(third)?, Some(3));
    /// # Ok(())
    /// # }
    /// ```
    pub fn object_id(&mut self, value: Value) -> Result<Option<u64>, Error> {
        self.with_room(|heap| heap.identify(value))
    }

    /// Returns the ID of the object `value` names, as [`Heap::object_id`] does, without a loop
    /// collection: the slot of an object without an ID is flagged only once its entry has room.
    fn identify(&mut self, value: Value) -> Result<Option<u64>, Error> {
        let room = self
            .meter
            .admit(ID_CHARGE)
            .and_then(|()| self.ids.try_reserve(1).map_err(Error::from));
        let (object, flagged): (Named, _) = match value {
            Value::String(handle) => (Named::String(handle), self.strings.identify(handle, room)),
            Value::Table(handle) => (
                Collectable::Table(handle).into(),
                self.tables.identify(handle, room),
            ),
            Value::List(handle) => (
                Collectable::List(handle).into(),
                self.sequences.identify(handle, room),
            ),
            Value::Tuple(handle) => (
                Collectable::Tuple(handle).into(),
                self.sequences.identify(handle, room),
            ),
            Value::Set(handle) => (
                Collectable::Set(handle).into(),
                self.sets.identify(handle, room),
            ),
            Value::Function(handle) => (
                Collectable::Function(handle).into(),
                self.closures.identify(handle, room),
            ),
            Value::Native(handle) => (
                Collectable::Native(handle).into(),
                self.natives.identify(handle, room),
            ),
            Value::Userdata(handle) => (
                Collectable::Userdata(handle).into(),
                self.userdata.identify(handle, room),
            ),
            Value::Thread(handle) => (
                Collectable::Thread(handle).into(),
                self.threads.identify(handle, room),
            ),
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Unassigned => return Ok(None),
        };
        flagged.map(|first| {
            if first {
                Some(self.assign_id(object))
            } else {
                // An object flagged in its slot has an entry.
                Some(self.ids.get(&object).copied().unwrap_or(0))
            }
        })
    }

    /// Gives `object`, whose slot was just flagged, and whose entry the table of IDs has room for,
    /// the next ID, and returns it.
    fn assign_id(&mut self, object: Named) -> u64 {
        // The count goes up by one for each object, so 64 bits never run out.
        self.last_id += 1;
        self.ids.insert(object, self.last_id);
        self.meter.charge(ID_CHARGE);
        self.last_id
    }

    /// Removes the ID of `object`, an object being freed whose slot said it had one, if any.
    pub(crate) fn forget(&mut self, object: Option<impl Into<Named>>) {
        if let Some(object) = object {
            self.ids.remove(&object.into());
            self.meter.refund(ID_CHARGE);
        }
    }

    /// Removes the IDs of the first `count` upvalues of the native function `native`, which is
    /// being freed and had an ID of its own, as each that has one does (ADR-0072).
    pub(crate) fn forget_upvalues(&mut self, native: Option<Handle>, count: usize) {
        let Some(native) = native else { return };
        for n in 0..count {
            if self.ids.remove(&Named::Upvalue(native, n)).is_some() {
                self.meter.refund(ID_CHARGE);
            }
        }
    }

    /// Returns the ID of upvalue `n`, counted from 0, of `function`, as `debug.upvalueid` gives it
    /// (ADR-0072): for a Lua function, the object ID of the cell that holds the upvalue, which the
    /// functions that share the cell share; for a native function, an ID of the upvalue's own,
    /// from the same count as object IDs, after the function gets an ID of its own, if it has
    /// none. Returns `None` for an upvalue the function doesn't have, and for a value that isn't a
    /// function. Each new ID counts 32 bytes, as an object's does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `function` names no live object, [`Error::MemoryLimit`]
    /// when a new ID's 32 bytes would pass the memory limit after a loop collection, and
    /// [`Error::OutOfMemory`] when the system refuses an allocation.
    pub fn upvalue_id(&mut self, function: Value, n: usize) -> Result<Option<u64>, Error> {
        match function {
            Value::Function(closure) => self
                .closures
                .get(closure)
                .map(|closure| closure.cells.get(n).copied())
                .and_then(|cell| {
                    cell.map_or(Ok(None), |cell| {
                        self.with_room(|heap| heap.identify_cell(cell)).map(Some)
                    })
                }),
            Value::Native(native) => self
                .natives
                .get(native)
                .map(|object| n < object.upvalues().len())
                .and_then(|exists| {
                    if exists {
                        self.object_id(function)
                            .and_then(|_| self.with_room(|heap| heap.identify_upvalue(native, n)))
                            .map(Some)
                    } else {
                        Ok(None)
                    }
                }),
            _ => Ok(None),
        }
    }

    /// Returns the object ID of `cell`, giving it the next when it has none.
    fn identify_cell(&mut self, cell: Handle) -> Result<u64, Error> {
        let room = self
            .meter
            .admit(ID_CHARGE)
            .and_then(|()| self.ids.try_reserve(1).map_err(Error::from));
        let object = Named::Object(Collectable::Cell(cell));
        self.cells.identify(cell, room).map(|first| {
            if first {
                self.assign_id(object)
            } else {
                // A cell flagged in its slot has an entry.
                self.ids.get(&object).copied().unwrap_or(0)
            }
        })
    }

    /// Returns the ID of upvalue `n` of the native function `native`, which has an ID of its own,
    /// giving it the next when it has none.
    fn identify_upvalue(&mut self, native: Handle, n: usize) -> Result<u64, Error> {
        let object = Named::Upvalue(native, n);
        match self.ids.get(&object) {
            Some(&id) => Ok(id),
            None => self
                .meter
                .admit(ID_CHARGE)
                .and_then(|()| self.ids.try_reserve(1).map_err(Error::from))
                .map(|()| self.assign_id(object)),
        }
    }

    /// Returns a new, empty table, as a counted reference that the caller owns, with an array part
    /// of `array` slots and a hash part with room for `hash` keys, as a table constructor asks for.
    ///
    /// A table counts 104 bytes, 16 for each slot of its array part, and 40 for each node of its
    /// hash part, whose number of nodes is the power of two at or above `hash`, or 0 for 0.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] when `array` is more than 2^31 or `hash` more than 2^30,
    /// [`Error::MemoryLimit`] when the table would pass the memory limit after a loop collection,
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
        Sizes::new(array, hash).and_then(|sizes| {
            self.with_room(|heap| {
                heap.meter
                    .admit(Table::CHARGE.saturating_add(sizes.charge()))
                    .and_then(|()| Table::new(sizes))
                    .and_then(|table| heap.tables.insert(table, &mut heap.meter))
                    .inspect(|_| heap.meter.charge(sizes.charge()))
            })
        })
    }

    /// Returns the value of `key` in the table `table` names, without metamethods, as a counted
    /// reference that the caller owns; `nil` when the table has none. A float with an integer
    /// value, such as `2.0`, reads the integer's entry, and `nil` and NaN read `nil`.
    ///
    /// A key that names no live object is in no table, so it reads `nil`. A tuple finds the entry
    /// of any tuple with equal values (ADR-0026).
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table, [`Error::Unhashable`] when
    /// `key` is a list or a set, or a tuple that holds one, and [`Error::CStackOverflow`] when it is
    /// a tuple with more than 200 levels of tuples.
    pub fn table_get(&mut self, table: Handle, key: Value) -> Result<Value, Error> {
        self.peek(table, key)
            .and_then(|value| self.increment(value).map(|()| value))
    }

    /// Returns the value of `key` in the table `table` names, without metamethods and without a
    /// counted reference of its own: `nil` when the table has none, or when its entry is dead.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Heap::table_get`].
    pub(crate) fn peek(&mut self, table: Handle, key: Value) -> Result<Value, Error> {
        self.hashable(key).and_then(|()| {
            let (tables, mut cx, _) = self.reading();
            tables.get(table).map(|table| table.get(key, &mut cx))
        })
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
    /// NaN, whatever `value` is, and [`Error::Unhashable`] or [`Error::CStackOverflow`] for a key
    /// [`Heap::table_get`] refuses. Returns [`Error::StaleHandle`] when `table` names no live table,
    /// or `key` or `value` refers to no live object, [`Error::MemoryLimit`] when a rehash would
    /// pass the memory limit after a loop collection, and [`Error::OutOfMemory`] when a rehash
    /// can't allocate. The table is unchanged after an error.
    pub fn table_set(&mut self, table: Handle, key: Value, value: Value) -> Result<(), Error> {
        self.with_room(|heap| heap.store(table, key, value))
    }

    /// Sets the value of `key` in the table `table` names to `value`, as [`Heap::table_set`] does,
    /// without a loop collection.
    fn store(&mut self, table: Handle, key: Value, value: Value) -> Result<(), Error> {
        self.hashable(key)?;
        let key = table::key(key)?;
        // A table that names no live table counts as strong here; the store below then fails, and
        // its references are given back.
        let mode = self.tables.get(table).map_or(Mode::Strong, Table::mode);
        let (counts_key, counts_value) = (mode.counts_key(key), mode.counts_value(value));
        // The table's own references, counted first, so that a stale key or value changes nothing.
        // A weak table holds none on its weak parts, which must still name live objects.
        self.hold(key, counts_key)?;
        self.hold(value, counts_value)
            .or_else(|error| self.let_go(key, counts_key).and(Err(error)))?;
        let stored = self.with_table(table, |table, cx, meter| table.set(key, value, cx, meter));
        match stored {
            Ok(stored) => {
                let old = self.let_go(stored.old, mode.counts_value(stored.old));
                let key = match stored.key {
                    KeyChange::Same => self.let_go(key, counts_key),
                    KeyChange::Added => Ok(()),
                    KeyChange::Dropped(held) => self
                        .let_go(key, counts_key)
                        .and(self.let_go(held, mode.counts_key(held))),
                };
                old.and(key)
            }
            Err(error) => self
                .let_go(value, counts_value)
                .and(self.let_go(key, counts_key))
                .and(Err(error)),
        }
    }

    /// Adds a counted reference to `value` when `counted` is set, as [`Heap::increment`] does, and
    /// otherwise only checks that it names a live object, for a weak table's weak part.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live object.
    pub(crate) fn hold(&mut self, value: Value, counted: bool) -> Result<(), Error> {
        // Counting the reference checks the handle; a weak part then gives the count back, which
        // leaves the object as it was, so it records no candidate.
        self.increment(value).and_then(|()| {
            if counted {
                Ok(())
            } else {
                self.decrement_value(value, false)
            }
        })
    }

    /// Drops a counted reference to `value` when `counted` is set, as [`Arenas::release`] does.
    fn let_go(&mut self, value: Value, counted: bool) -> Result<(), Error> {
        if counted { self.release(value) } else { Ok(()) }
    }

    /// Returns which of the heap's objects are live.
    pub(crate) const fn live(&self) -> Live<'_> {
        Live {
            tables: &self.tables,
            sequences: &self.sequences,
            sets: &self.sets,
            closures: &self.closures,
            natives: &self.natives,
            userdata: &self.userdata,
            threads: &self.threads,
        }
    }

    /// Runs `operation` on the table `table` names, with what a table needs from the heap, and
    /// releases the references of the dead entries it removed. A weak table leaves its slot while
    /// `operation` runs, so that the operation can tell which of the other objects are live; a
    /// table's own slot stays live meanwhile, so a weak table that holds itself sees itself live.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table, and the error of
    /// `operation`.
    pub(crate) fn with_table<R>(
        &mut self,
        table: Handle,
        operation: impl FnOnce(&mut Table, &mut Context<'_>, &mut Meter) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let mode = self.tables.get(table).map(Table::mode)?;
        if mode == Mode::Strong {
            let (tables, mut cx, meter) = self.tables_and_context();
            return tables
                .get_mut(table)
                .and_then(|table| operation(table, &mut cx, meter));
        }
        // The table was just found live, and nothing frees it while it is out of its slot.
        let mut taken = self
            .tables
            .get_mut(table)
            .map_or(Table::default(), mem::take);
        let (_, mut cx, meter) = self.reading();
        let result = operation(&mut taken, &mut cx, meter);
        let dropped = cx.dropped;
        let restored = self.tables.get_mut(table).map(|place| *place = taken);
        dropped
            .into_iter()
            .fold(restored, |released, value| {
                released.and(self.decrement(value))
            })
            .and(self.free_pending())
            .and(result)
    }

    /// Returns the tables' arena, and what a table needs from the rest of the heap to be read,
    /// with a view of which objects are live, and the meter, borrowed apart.
    pub(crate) fn reading(&mut self) -> (&Arena<Table>, Context<'_>, &mut Meter) {
        (
            &self.tables,
            Context {
                strings: &mut self.strings,
                sequences: &self.sequences,
                key: self.key,
                border: self.border,
                work: &mut self.work,
                live: Some(Live {
                    tables: &self.tables,
                    sequences: &self.sequences,
                    sets: &self.sets,
                    closures: &self.closures,
                    natives: &self.natives,
                    userdata: &self.userdata,
                    threads: &self.threads,
                }),
                dropped: Vec::new(),
            },
            &mut self.meter,
        )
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
        self.with_table(table, |table, cx, _| {
            Ok(i64::try_from(table.length(cx)).unwrap_or(i64::MAX))
        })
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
    /// Returns [`Error::InvalidKeyToNext`] when the table doesn't hold `key`, the errors of a key
    /// [`Heap::table_get`] refuses, and [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_next(
        &mut self,
        table: Handle,
        key: Value,
    ) -> Result<Option<(Value, Value)>, Error> {
        self.hashable(key)?;
        let (tables, mut cx, _) = self.reading();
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
        self.with_room(|heap| {
            heap.with_table(table, |table, cx, meter| table.grow_array(len, cx, meter))
        })
    }

    /// Returns the number of entries in the table `table` names, the keys whose value isn't `nil`.
    /// A table with no entries and no metatable is false in a truth test (ADR-0025). A weak table
    /// counts only its entries whose weak objects are still live, which takes a look at each.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `table` names no live table.
    pub fn table_entries(&self, table: Handle) -> Result<usize, Error> {
        self.tables.get(table).map(|table| match table.mode() {
            Mode::Strong => table.entries(),
            Mode::Keys | Mode::Values | Mode::Both => table.live_entries(&self.live()),
        })
    }

    /// Returns whether `value` is true when a condition tests it, by Python's rule (ADR-0025), or
    /// `None` when a call of its `__bool` metamethod decides, which only the interpreter makes.
    ///
    /// `nil`, `false`, a zero, `-0.0` included, the empty string, an empty list, tuple, or set, and
    /// a table with no entries and no metatable are false. A table or a userdata whose metatable
    /// has `__bool` is false when `__bool` returns `false` (ADR-0026: the details of truth), and
    /// every other value is true, a NaN, every function, userdata, and thread, and a table with a
    /// metatable but no `__bool` included. [`Value::Unassigned`], which no script sees, is false,
    /// as `nil` is.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live object, or a table or a
    /// userdata whose metatable names none, and [`Error::OutOfMemory`] when the name `__bool` can't
    /// be made.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// assert_eq!(heap.truth(Value::Integer(0))?, Some(false));
    /// assert_eq!(heap.truth(Value::Float(f64::NAN))?, Some(true));
    /// let empty = heap.create_string(b"")?;
    /// assert_eq!(heap.truth(empty)?, Some(false));
    ///
    /// // An empty table is false, until a metatable makes it an object.
    /// let (table, metatable) = (heap.create_table(0, 0)?, heap.create_table(0, 0)?);
    /// if let (Value::Table(table), Value::Table(metatable)) = (table, metatable) {
    ///     assert_eq!(heap.truth(Value::Table(table))?, Some(false));
    ///     heap.set_metatable(Value::Table(table), Some(metatable))?;
    ///     assert_eq!(heap.truth(Value::Table(table))?, Some(true));
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn truth(&mut self, value: Value) -> Result<Option<bool>, Error> {
        self.decide(value).map(|decided| decided.ok())
    }

    /// Returns the truth of `value`, as [`Heap::truth`] does, or the `__bool` metamethod whose
    /// call decides it, without a counted reference of its own.
    pub(crate) fn decide(&mut self, value: Value) -> Result<Result<bool, Value>, Error> {
        match value {
            Value::Nil | Value::Unassigned => Ok(Ok(false)),
            Value::Boolean(value) => Ok(Ok(value)),
            Value::Integer(value) => Ok(Ok(value != 0)),
            Value::Float(value) => Ok(Ok(value != 0.0)),
            Value::String(handle) => self.string_bytes(handle).map(|bytes| Ok(!bytes.is_empty())),
            Value::Table(handle) => match self.tables.get(handle).map(Table::meta)? {
                None => self.table_entries(handle).map(|entries| Ok(entries > 0)),
                Some(_) => self.bool_metamethod(value),
            },
            Value::Userdata(_) => self.bool_metamethod(value),
            Value::List(handle) | Value::Tuple(handle) => {
                self.elements(handle).map(|values| Ok(!values.is_empty()))
            }
            Value::Set(handle) => self.set_len(handle).map(|members| Ok(members > 0)),
            Value::Function(_) | Value::Native(_) | Value::Thread(_) => Ok(Ok(true)),
        }
    }

    /// Returns the truth of `value`, a table or a userdata, as its metatable's `__bool` decides it:
    /// true without one, or else the metamethod to call.
    fn bool_metamethod(&mut self, value: Value) -> Result<Result<bool, Value>, Error> {
        self.metamethod(value, Event::Bool).map(|bool| match bool {
            Value::Nil => Ok(true),
            bool => Err(bool),
        })
    }

    /// Returns whether `a` and `b` are equal without metamethods, as `rawequal` and `is` compare
    /// them: numbers by value, so `1` equals `1.0`, strings by their bytes, booleans and `nil` by
    /// value, and tables, lists, tuples, sets, functions, userdata, and threads by identity.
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
    pub(crate) fn free_pending(&mut self) -> Result<(), Error> {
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
                sequences: &self.sequences,
                key: self.key,
                border: self.border,
                work: &mut self.work,
                live: None,
                dropped: Vec::new(),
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
    /// bytes makes a new one, and it waits on its arena's dying list to be freed. A table marked
    /// for finalization goes to the queue of pending finalizers instead. An object that can be in
    /// a loop, whose count stays above 0, becomes a candidate for the loop collector.
    fn decrement(&mut self, reference: Value) -> Result<(), Error> {
        self.decrement_value(reference, true)
    }

    /// Frees one dying object, taking from the arenas in the order of the memory spec's table of
    /// them: strings, prototypes, tables, lists and tuples, sets, closures, native functions,
    /// cells, userdata, then threads. A string and a native function hold no references. A
    /// prototype drops its references to its constants and its children; a table to every key and
    /// value it holds; a list or a tuple to its values; a set to its members; a closure to its
    /// prototype and its cells; a closed cell to its value, and an open one to its coroutine; a
    /// userdata to its metatable and its user values, and it drops the host's value; and a thread
    /// to the values of its stack and its comparisons in progress, and to its error. Those whose
    /// count reaches 0 join their dying lists.
    ///
    /// Every reference an object held is dropped, even after one fails, so that no count is left
    /// high.
    fn free_dying(&mut self) -> Result<bool, Error> {
        if let Some(id) = self.strings.take_dying(&mut self.meter) {
            self.forget(id.map(Named::String));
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
        if let Some((table, id)) = self.tables.take_dying_identified(&mut self.meter) {
            self.forget(id.map(Collectable::Table));
            self.meter.refund(table.parts_charge());
            for value in table.into_references() {
                dropped = dropped.and(self.decrement(value));
            }
            return dropped.map(|()| true);
        }
        if let Some((sequence, id)) = self.sequences.take_dying_identified(&mut self.meter) {
            let kind = if sequence.is_tuple() {
                Collectable::Tuple
            } else {
                Collectable::List
            };
            self.forget(id.map(kind));
            self.meter.refund(sequence.parts_charge());
            for value in sequence.values {
                dropped = dropped.and(self.decrement(value));
            }
            return dropped.map(|()| true);
        }
        if let Some((set, id)) = self.sets.take_dying_identified(&mut self.meter) {
            self.forget(id.map(Collectable::Set));
            self.meter.refund(set.parts_charge());
            for member in set.into_references() {
                dropped = dropped.and(self.decrement(member));
            }
            return dropped.map(|()| true);
        }
        if let Some((closure, id)) = self.closures.take_dying_identified(&mut self.meter) {
            self.forget(id.map(Collectable::Function));
            self.meter.refund(closure.parts_charge());
            dropped = self.prototypes.decrement(closure.proto);
            for cell in closure.cells {
                dropped = dropped.and(self.decrement_cell(cell, true));
            }
            return dropped.map(|()| true);
        }
        if let Some((native, id)) = self.natives.take_dying_identified(&mut self.meter) {
            self.forget(id.map(Collectable::Native));
            self.forget_upvalues(id, native.upvalues().len());
            self.meter.refund(native.parts_charge());
            for value in native.take_references() {
                dropped = dropped.and(self.decrement(value));
            }
            return dropped.map(|()| true);
        }
        let cell = self.cells.take_dying_identified(&mut self.meter);
        if let Some((_, id)) = cell {
            self.forget(id.map(Collectable::Cell));
        }
        match cell.map(|(cell, _)| cell) {
            Some(Cell::Closed(value)) => return self.decrement(value).map(|()| true),
            Some(Cell::Open { thread, .. }) => {
                return thread
                    .map_or(Ok(()), |thread| self.decrement(Value::Thread(thread)))
                    .map(|()| true);
            }
            None => {}
        }
        if let Some((userdata, id)) = self.userdata.take_dying_identified(&mut self.meter) {
            self.forget(id.map(Collectable::Userdata));
            self.meter.refund(userdata.parts_charge());
            for value in userdata.references() {
                dropped = dropped.and(self.decrement(value));
            }
            return dropped.map(|()| true);
        }
        match self.threads.take_dying_identified(&mut self.meter) {
            Some((thread, id)) => {
                self.forget(id.map(Collectable::Thread));
                self.free_thread(&thread).map(|()| true)
            }
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_seed_is_siphash_of_the_count_before_it_under_the_seed_key() {
        let mut heap = Heap::with_seed(42);
        let key = hash::seed_key(42);
        for count in 0_u64..3 {
            assert_eq!(heap.make_seed(), key.hash(&count.to_le_bytes()));
        }
    }

    #[test]
    fn a_value_that_names_no_object_is_always_live() {
        let mut heap = Heap::with_seed(0);
        let string = heap.create_string(b"held").unwrap();
        let live = heap.live();
        assert!(
            [
                Value::Nil,
                Value::Boolean(false),
                Value::Integer(1),
                string,
                Value::Unassigned
            ]
            .into_iter()
            .all(|value| live.holds(value))
        );
    }
}
