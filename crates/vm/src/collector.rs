//! The loop collector: the candidates that decrements record, the trial deletion that finds the
//! objects only loops keep alive, the ephemeron rule, the removal of dead entries from weak tables,
//! the schedule by allocation count, and the collection log. It is a module of its own because it
//! looks at every kind of object that can be in a loop at once, and its rules come from the memory
//! spec's "The loop collector" rather than from any one kind of object.
//!
//! A collection follows the synchronous cycle collection of Bacon and Rajan's "Concurrent Cycle
//! Collection in Reference Counted Systems" (2001), with its trial counts in a table of its own, so
//! the real counts never change while it looks. Each object it visits names its entry in that
//! table through its slot's collector field, which outside a collection says only whether the
//! object is in the list of candidates.

use std::fmt;
use std::mem;

use crate::arena::{IDENTIFIED, Left};
use crate::function::Cell;
use crate::meta::Marked;
use crate::meter;
use crate::table::{Mode, Table};
use crate::{Error, Handle, Heap, Value};

/// The bytes each entry of the list of candidates counts: a [`Collectable`] takes 12, and the
/// charge is a value's 16 (ADR-0049: the collector's lists are counted).
const CANDIDATE_CHARGE: u64 = 16;

/// The bytes each entry of the list of weak tables counts: a [`Handle`].
const WEAK_CHARGE: u64 = 8;

/// The most entries the list of candidates or the list of weak tables holds.
const MAX_ENTRIES: usize = u32::MAX as usize;

/// The collector field of an object that is neither a candidate nor visited.
const UNLISTED: u32 = 0;

/// The collector field of an object in the list of candidates.
const CANDIDATE: u32 = 1;

/// The collector field of the object at entry 0 of a collection's table: each entry's position
/// plus this.
const FIRST_ENTRY: u32 = 2;

/// The value of each parameter of [`CollectorParam`] in a new heap, in its order: those PUC-Rio Lua
/// 5.5.1 starts with, apart from `pause`, which is Lunaferra's, and `stepsize`, which is 200
/// tables of Lunaferra's charge where PUC-Rio's is 200 of its own `Table`, whose size depends on
/// the target.
const PARAMS: [u32; 6] = [20, 50, 70, 100, 200, 200 * 104];

/// An object of a kind that can be in a loop: a table, a list, a tuple, a set, a Lua function, a
/// native function, the cell of a captured local, a userdata, or a thread. The loop collector looks
/// only at these;
/// strings and prototypes refer to nothing that refers back to them, so they are never in a loop.
///
/// Its text, which the collection log writes, is the kind and the handle's slot and generation,
/// such as `table 3.0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Collectable {
    /// A table.
    Table(Handle),
    /// A list.
    List(Handle),
    /// A tuple, which can't change but can hold a list that holds it.
    Tuple(Handle),
    /// A set.
    Set(Handle),
    /// A Lua function.
    Function(Handle),
    /// A native function.
    Native(Handle),
    /// The cell of a local that a closure captured.
    Cell(Handle),
    /// A userdata, which refers to its metatable and its user values.
    Userdata(Handle),
    /// A thread: a coroutine, which refers to the values of its stack, and which each cell open on
    /// one of its locals refers to.
    Thread(Handle),
}

impl Collectable {
    /// Returns the object `value` names, if it is of a kind that can be in a loop.
    pub(crate) const fn of(value: Value) -> Option<Self> {
        match value {
            Value::Table(handle) => Some(Self::Table(handle)),
            Value::List(handle) => Some(Self::List(handle)),
            Value::Tuple(handle) => Some(Self::Tuple(handle)),
            Value::Set(handle) => Some(Self::Set(handle)),
            Value::Function(handle) => Some(Self::Function(handle)),
            Value::Native(handle) => Some(Self::Native(handle)),
            Value::Userdata(handle) => Some(Self::Userdata(handle)),
            Value::Thread(handle) => Some(Self::Thread(handle)),
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Unassigned => None,
        }
    }

    /// Returns the name of the object's kind, the position of its arena in the memory spec's table
    /// of arenas, and its handle. Lists and tuples share an arena.
    const fn kind(self) -> (&'static str, u8, Handle) {
        match self {
            Self::Table(handle) => ("table", 0, handle),
            Self::List(handle) => ("list", 1, handle),
            Self::Tuple(handle) => ("tuple", 1, handle),
            Self::Set(handle) => ("set", 2, handle),
            Self::Function(handle) => ("function", 3, handle),
            Self::Native(handle) => ("native", 4, handle),
            Self::Cell(handle) => ("cell", 5, handle),
            Self::Userdata(handle) => ("userdata", 6, handle),
            Self::Thread(handle) => ("thread", 7, handle),
        }
    }

    /// Returns the position of the object's arena in the memory spec's table of arenas, and its slot
    /// and generation, by which the collector sorts the objects it frees.
    const fn order(self) -> (u8, u32, u32) {
        let (_, arena, handle) = self.kind();
        (arena, handle.index, handle.generation)
    }
}

impl fmt::Display for Collectable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, _, handle) = self.kind();
        write!(f, "{name} {}.{}", handle.index, handle.generation)
    }
}

/// What one loop collection did, as the collection log records it: where it ran, the bytes the
/// heap counted before and after it, and the objects it freed, in the order it freed them.
///
/// Its text is one line, such as `instruction 152: 9400 -> 8200 bytes, freed table 12.0 table
/// 13.0`, or `freed nothing`. Two runs of a script with the same hash seed, inputs, and calls give
/// the same log on every target (the memory spec's "Determinism").
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Collection {
    /// The number of instructions the state's interpreter had run when the collection ran.
    pub instruction: u64,
    /// The bytes the heap counted when the collection started.
    pub before: u64,
    /// The bytes the heap counted when it ended.
    pub after: u64,
    /// The objects it freed, in the order it freed them: by kind, in the order of the memory spec's
    /// table of arenas, then by slot.
    pub freed: Vec<Collectable>,
}

impl fmt::Display for Collection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "instruction {}: {} -> {} bytes, freed",
            self.instruction, self.before, self.after
        )
        .and_then(|()| {
            if self.freed.is_empty() {
                f.write_str(" nothing")
            } else {
                self.freed
                    .iter()
                    .try_for_each(|object| write!(f, " {object}"))
            }
        })
    }
}

/// The mode `collectgarbage("incremental")` and `collectgarbage("generational")` set and report.
/// The loop collector has one way of working, so the mode is only stored (the memory spec's
/// `collectgarbage`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CollectorMode {
    /// `"incremental"`, the mode a new heap reports.
    #[default]
    Incremental,
    /// `"generational"`.
    Generational,
}

/// A parameter that `collectgarbage("param", name, value)` reads and sets, named as in Lua 5.5.
/// Only [`CollectorParam::Pause`] changes what the loop collector does; the others are stored and
/// returned (the memory spec's `collectgarbage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectorParam {
    /// `"minormul"`, 20 at first.
    MinorMul,
    /// `"majorminor"`, 50 at first.
    MajorMinor,
    /// `"minormajor"`, 70 at first.
    MinorMajor,
    /// `"pause"`: a collection runs once the bytes allocated since the last one pass this percent
    /// of the bytes in use after it; 100 at first.
    Pause,
    /// `"stepmul"`, 200 at first.
    StepMul,
    /// `"stepsize"`, 20,800 at first.
    StepSize,
}

/// The loop collector's part of a heap.
#[derive(Debug)]
pub(crate) struct Collector {
    /// The candidates, in the order their decrements happened. An entry whose object was since
    /// freed stays until the list is next compacted or a collection takes it.
    candidates: Vec<Collectable>,
    /// The tables whose mode is weak, uncounted. An entry whose table was since freed stays until
    /// the list is next compacted or swept.
    weak: Vec<Handle>,
    /// Whether the schedule by allocation count runs collections: `false` after
    /// `collectgarbage("stop")`.
    automatic: bool,
    /// The mode `collectgarbage` reports.
    mode: CollectorMode,
    /// The parameters, in the order of [`CollectorParam`].
    params: [u32; 6],
    /// The meter's total of charges when the last collection ended, or when the schedule started.
    allocated: u64,
    /// The bytes in use then.
    in_use: u64,
    /// The number of instructions the interpreter has run.
    pub(crate) instructions: u64,
    /// The collection log, when the host asked for one.
    log: Option<Vec<Collection>>,
    /// How many objects at the front of the part of the queue of pending finalizers that isn't held
    /// have left the tables of weak values already.
    pub(crate) cleared: usize,
    /// Whether the list of candidates couldn't grow for a decrement that left a count above 0, so
    /// that it lacks a candidate, and the next collection looks at every object instead.
    overflowed: bool,
}

impl Collector {
    /// Returns the collector of a new heap, with automatic collections on and no log.
    pub(crate) const fn new() -> Self {
        Self {
            candidates: Vec::new(),
            weak: Vec::new(),
            automatic: true,
            mode: CollectorMode::Incremental,
            params: PARAMS,
            allocated: 0,
            in_use: 0,
            instructions: 0,
            log: None,
            cleared: 0,
            overflowed: false,
        }
    }
}

/// How far a collection got with a visited object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Visited; garbage unless something outside reaches it.
    Visited,
    /// Something outside the visited objects reaches it.
    Survivor,
    /// Garbage, kept for a finalizer: an object marked for finalization, or one it reaches.
    Kept,
}

/// A visited object and its trial count.
#[derive(Clone, Copy, Debug)]
struct Entry {
    object: Collectable,
    /// The object's count, less one for each reference to it from a visited object.
    trial: u32,
    /// The object's collector field before the visit, which a look outside a collection puts back.
    field: u32,
    state: State,
}

/// The table a collection keeps of the objects it visits, and its working lists.
#[derive(Debug, Default)]
struct Analysis {
    entries: Vec<Entry>,
    /// The entries of every ephemeron table whose key and value are objects, sorted by key.
    ephemerons: Vec<Ephemeron>,
    /// The positions in `ephemerons`, sorted by table.
    by_table: Vec<usize>,
    /// Whether each entry of `ephemerons` has had its value's reference subtracted.
    followed: Vec<bool>,
    /// The entries whose references wait to be followed.
    stack: Vec<usize>,
    /// The references of the entry being followed.
    children: Vec<Collectable>,
    /// The positions in `ephemerons` of the entries of the object being followed.
    pairs: Vec<usize>,
}

/// An entry of an ephemeron table whose key and value are objects. The table holds a counted
/// reference to the value, which keeps the value alive only while both the table and the key are
/// alive (§2.5.4 of the Lua 5.5 manual).
#[derive(Clone, Copy, Debug)]
struct Ephemeron {
    table: Collectable,
    key: Collectable,
    value: Collectable,
}

/// A reference that an object the collector freed held.
#[derive(Clone, Copy, Debug)]
enum Reference {
    Value(Value),
    Cell(Handle),
    Proto(Handle),
}

/// Returns the items of `items` in a vector, growing it with `try_reserve`, so that a refused
/// allocation is an error instead of an abort. The collector's working lists live only while it
/// runs, so they aren't counted.
fn gather<T>(items: impl Iterator<Item = T>) -> Result<Vec<T>, Error> {
    let mut list = Vec::new();
    push_all(&mut list, items).map(|()| list)
}

/// Adds the items of `items` to `list`, making room for each with `try_reserve`.
fn push_all<T>(list: &mut Vec<T>, mut items: impl Iterator<Item = T>) -> Result<(), Error> {
    items.try_for_each(|item| {
        list.try_reserve(1)
            .map_err(Error::from)
            .map(|()| list.push(item))
    })
}

/// Takes `by` from the trial count of the entry at `found`, if the object had one: a root that
/// names no live object, as a candidate freed since it was recorded does, has none.
fn lower(analysis: &mut Analysis, found: Option<usize>, by: u32) {
    if let Some(found) = found {
        let entry = &mut analysis.entries[found];
        entry.trial = entry.trial.saturating_sub(by);
    }
}

/// Returns the length `list` must have room for to take one more entry. A full list first drops
/// the entries that `keep` rejects, and grows only when more than half of it is left, so that
/// compacting a list costs a constant time for each entry added.
fn room_for_one<T>(list: &mut Vec<T>, keep: impl FnMut(&T) -> bool) -> usize {
    let capacity = list.capacity();
    let full = list.len() == capacity;
    if full {
        list.retain(keep);
    }
    if full && list.len() * 2 > capacity {
        capacity + 1
    } else {
        list.len() + 1
    }
}

impl Heap {
    /// Runs one loop collection, unless a finalizer is running, as PUC-Rio Lua 5.5.1 runs none
    /// inside a finalizer. Returns whether it ran.
    ///
    /// A collection frees every object that only loops keep alive, by trial deletion: it visits
    /// the candidates that decrements recorded and every object they reach, subtracts the
    /// references among them from their counts, keeps whatever something outside still reaches,
    /// and frees the rest, in the order of the memory spec's table of arenas and then by slot. It
    /// needs no list of roots: every register, the host's values, and the heap's own references
    /// hold counts. Objects marked for finalization, and what they reach, are kept instead and
    /// queued for their finalizers, in the reverse of the order they were marked; a
    /// [`Vm`](crate::Vm) runs them at its next safe point. A table with weak keys and strong
    /// values is an ephemeron table: its value of an object key counts as referenced by the key,
    /// not by the table, so a value that refers back to its own key keeps neither alive. Before
    /// and after, the collection removes the dead entries of every weak table and releases what
    /// they held.
    ///
    /// The list of candidates is freed, and the schedule by allocation count starts again from
    /// the bytes in use after the collection. The finalizers that a limit held for the next
    /// collection may run again, first, at the next safe point (ADR-0059).
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the collection's own table of the objects it visits
    /// can't grow, and [`Error::StaleHandle`] when a reference names no live object, which only a
    /// bug in Lunaferra makes.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(9);
    /// let before = heap.bytes();
    /// // A table that refers to itself keeps a count after its last other reference goes.
    /// let table = heap.create_table(0, 1)?;
    /// let key = heap.create_string(b"self")?;
    /// if let Value::Table(handle) = table {
    ///     heap.table_set(handle, key, table)?;
    /// }
    /// heap.release(key)?;
    /// heap.release(table)?;
    /// assert!(heap.bytes() > before);
    ///
    /// assert!(heap.collect()?);
    /// assert_eq!(heap.bytes(), before);
    /// # Ok(())
    /// # }
    /// ```
    pub fn collect(&mut self) -> Result<bool, Error> {
        if self.finalizing {
            return Ok(false);
        }
        self.release_finalizers();
        let before = self.bytes();
        let swept = self.sweep_weak();
        let roots = self.take_candidates();
        let (mut analysis, traced) = self.analyze(roots.as_deref().unwrap_or_default(), 0);
        let traced = roots.and(traced);
        let found = traced.and_then(|()| self.find_garbage(&mut analysis));
        let unvisited = self.unvisit(&analysis, true);
        swept
            .and(unvisited)
            .and(found)
            .and_then(|(marked, garbage)| {
                let mut queued = Ok(());
                for object in marked {
                    queued = queued.and(self.queue_for_finalizer(object));
                }
                queued
                    .and_then(|()| self.free_objects(&garbage))
                    .and_then(|()| self.sweep_weak())
                    .map(|()| garbage)
            })
            .map(|garbage| {
                self.finish(before, garbage);
                true
            })
    }

    /// Returns whether the schedule by allocation count calls for a collection: automatic
    /// collections are on, no finalizer runs, and the bytes allocated since the last collection
    /// pass `pause` percent of the bytes in use after it.
    pub(crate) fn collection_due(&self) -> bool {
        let collector = &self.collector;
        let pause = u64::from(collector.params[CollectorParam::Pause as usize]);
        let since = self.meter.allocated().saturating_sub(collector.allocated);
        collector.automatic
            && !self.finalizing
            && since > collector.in_use.saturating_mul(pause) / 100
    }

    /// Starts the schedule by allocation count from the bytes in use now, as if a collection had
    /// just ended.
    pub(crate) const fn restart_schedule(&mut self) {
        self.collector.allocated = self.meter.allocated();
        self.collector.in_use = self.meter.bytes();
    }

    /// Turns the collections that the schedule by allocation count runs on or off, as
    /// `collectgarbage("restart")` and `collectgarbage("stop")` do. Collections on request still
    /// run while they are off.
    pub const fn set_automatic(&mut self, on: bool) {
        self.collector.automatic = on;
    }

    /// Returns whether the schedule by allocation count runs collections, as
    /// `collectgarbage("isrunning")` does.
    #[must_use]
    pub const fn is_automatic(&self) -> bool {
        self.collector.automatic
    }

    /// Returns whether a finalizer is running, when [`Heap::collect`] runs nothing, and
    /// `collectgarbage` returns `fail` for every option, as PUC-Rio Lua 5.5.1's `lua_gc` does
    /// while its collector is stopped to run one.
    #[must_use]
    pub const fn is_finalizing(&self) -> bool {
        self.finalizing
    }

    /// Stores `mode` as the collector's mode and returns the mode before, as
    /// `collectgarbage("incremental")` and `collectgarbage("generational")` do. The loop
    /// collector works the same in both.
    pub const fn set_collector_mode(&mut self, mode: CollectorMode) -> CollectorMode {
        mem::replace(&mut self.collector.mode, mode)
    }

    /// Returns the value of the collector's parameter `param`.
    #[must_use]
    pub const fn collector_param(&self, param: CollectorParam) -> u32 {
        self.collector.params[param as usize]
    }

    /// Sets the collector's parameter `param` to `value` and returns its value before, as
    /// `collectgarbage("param", name, value)` does. [`CollectorParam::Pause`] sets the percent
    /// that the schedule by allocation count uses from its next check on.
    pub const fn set_collector_param(&mut self, param: CollectorParam, value: u32) -> u32 {
        mem::replace(&mut self.collector.params[param as usize], value)
    }

    /// Starts the collection log anew: from now on, each collection adds a [`Collection`] to the
    /// list [`Heap::collections`] returns. The log is for tests, and its memory isn't counted.
    pub fn record_collections(&mut self) {
        self.collector.log = Some(Vec::new());
    }

    /// Returns the collections logged since [`Heap::record_collections`], in the order they ran,
    /// or none when the log isn't on.
    #[must_use]
    pub fn collections(&self) -> &[Collection] {
        self.collector.log.as_deref().unwrap_or_default()
    }

    /// Returns the number of instructions the state's interpreter has run, which places each
    /// collection in the log.
    #[must_use]
    pub const fn instructions(&self) -> u64 {
        self.collector.instructions
    }

    /// Records `object`, whose count a decrement left above 0, as a candidate, unless it is one
    /// already, as [`Left::Candidate`] says it isn't. When the list can't grow, at the memory limit
    /// or when the system refuses the allocation, the decrement still goes through: a decrement
    /// runs while counts and references are apart, so it can't fail or run a collection, and the
    /// next collection looks at every object instead of the candidates.
    fn record(&mut self, object: Collectable) -> Result<(), Error> {
        let mut list = mem::take(&mut self.collector.candidates);
        let len = room_for_one(&mut list, |&candidate| {
            self.slot_field(candidate) == Some(CANDIDATE)
        });
        let room = meter::reserve(
            &mut list,
            len,
            MAX_ENTRIES,
            CANDIDATE_CHARGE,
            &mut self.meter,
        );
        let recorded = match room {
            Ok(()) => self
                .set_field(object, CANDIDATE)
                .map(|()| list.push(object)),
            Err(_) => {
                self.collector.overflowed = true;
                Ok(())
            }
        };
        self.collector.candidates = list;
        recorded
    }

    /// Takes one from the count of `value`'s object, and settles what that left: a short string
    /// whose last reference goes leaves the intern table, a marked table or userdata goes to the
    /// queue of pending finalizers, and an object whose count stays above 0 becomes a candidate
    /// when `record` is set.
    pub(crate) fn decrement_value(&mut self, value: Value, record: bool) -> Result<(), Error> {
        match value {
            Value::Nil
            | Value::Boolean(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Unassigned => Ok(()),
            Value::String(handle) => {
                self.strings
                    .decrement(handle, &mut self.meter, &mut self.work)
            }
            Value::Table(handle) => {
                self.decrement_object(Collectable::Table(handle), value, record)
            }
            Value::List(handle) => self.decrement_object(Collectable::List(handle), value, record),
            Value::Tuple(handle) => {
                self.decrement_object(Collectable::Tuple(handle), value, record)
            }
            Value::Set(handle) => self.decrement_object(Collectable::Set(handle), value, record),
            Value::Function(handle) => {
                self.decrement_object(Collectable::Function(handle), value, record)
            }
            Value::Native(handle) => {
                self.decrement_object(Collectable::Native(handle), value, record)
            }
            Value::Userdata(handle) => {
                self.decrement_object(Collectable::Userdata(handle), value, record)
            }
            Value::Thread(handle) => {
                self.decrement_object(Collectable::Thread(handle), value, record)
            }
        }
    }

    /// Takes one from the count of the cell `cell`, and records it as a candidate when its count
    /// stays above 0 and `record` is set.
    pub(crate) fn decrement_cell(&mut self, cell: Handle, record: bool) -> Result<(), Error> {
        self.decrement_object(Collectable::Cell(cell), Value::Nil, record)
    }

    /// Takes one from the count of `object`, which `value` names when it is a value, and settles
    /// what that left.
    fn decrement_object(
        &mut self,
        object: Collectable,
        value: Value,
        record: bool,
    ) -> Result<(), Error> {
        let left = match object {
            Collectable::Table(handle) => self.tables.decrement_counted(handle),
            Collectable::List(handle) | Collectable::Tuple(handle) => {
                self.sequences.decrement_counted(handle)
            }
            Collectable::Set(handle) => self.sets.decrement_counted(handle),
            Collectable::Function(handle) => self.closures.decrement_counted(handle),
            Collectable::Native(handle) => self.natives.decrement_counted(handle),
            Collectable::Cell(handle) => self.cells.decrement_counted(handle),
            Collectable::Userdata(handle) => self.userdata.decrement_counted(handle),
            Collectable::Thread(handle) => self.threads.decrement_counted(handle),
        };
        left.and_then(|left| match left {
            Left::Dying | Left::Held => Ok(()),
            Left::Queued => {
                // The queue takes over the last reference, and has room for every object marked,
                // so this doesn't allocate.
                self.marked -= 1;
                self.finalizers.push_back(value);
                Ok(())
            }
            Left::Candidate if record => self.record(object),
            Left::Candidate => Ok(()),
        })
    }

    /// Returns the collector field of `object`, or `None` when it names no live object.
    fn slot_field(&self, object: Collectable) -> Option<u32> {
        match object {
            Collectable::Table(handle) => self.tables.collector(handle),
            Collectable::List(handle) | Collectable::Tuple(handle) => {
                self.sequences.collector(handle)
            }
            Collectable::Set(handle) => self.sets.collector(handle),
            Collectable::Function(handle) => self.closures.collector(handle),
            Collectable::Native(handle) => self.natives.collector(handle),
            Collectable::Cell(handle) => self.cells.collector(handle),
            Collectable::Userdata(handle) => self.userdata.collector(handle),
            Collectable::Thread(handle) => self.threads.collector(handle),
        }
    }

    /// Sets the collector field of the live object `object`.
    fn set_field(&mut self, object: Collectable, value: u32) -> Result<(), Error> {
        match object {
            Collectable::Table(handle) => self.tables.set_collector(handle, value),
            Collectable::List(handle) | Collectable::Tuple(handle) => {
                self.sequences.set_collector(handle, value)
            }
            Collectable::Set(handle) => self.sets.set_collector(handle, value),
            Collectable::Function(handle) => self.closures.set_collector(handle, value),
            Collectable::Native(handle) => self.natives.set_collector(handle, value),
            Collectable::Cell(handle) => self.cells.set_collector(handle, value),
            Collectable::Userdata(handle) => self.userdata.set_collector(handle, value),
            Collectable::Thread(handle) => self.threads.set_collector(handle, value),
        }
    }

    /// Returns the count of the live object `object`.
    fn count(&self, object: Collectable) -> Result<u32, Error> {
        match object {
            Collectable::Table(handle) => self.tables.count(handle),
            Collectable::List(handle) | Collectable::Tuple(handle) => self.sequences.count(handle),
            Collectable::Set(handle) => self.sets.count(handle),
            Collectable::Function(handle) => self.closures.count(handle),
            Collectable::Native(handle) => self.natives.count(handle),
            Collectable::Cell(handle) => self.cells.count(handle),
            Collectable::Userdata(handle) => self.userdata.count(handle),
            Collectable::Thread(handle) => self.threads.count(handle),
        }
    }

    /// Returns whether `value` names a live object, or no object at all.
    fn names_live(&self, value: Value) -> bool {
        Collectable::of(value).is_none_or(|object| self.slot_field(object).is_some())
    }

    /// Takes the list of candidates, and refunds the capacity it counted. When the list lacks a
    /// candidate because it couldn't grow, the roots are every live object that can be in a loop
    /// instead, in the order of the memory spec's table of arenas and then by slot.
    fn take_candidates(&mut self) -> Result<Vec<Collectable>, Error> {
        let list = mem::take(&mut self.collector.candidates);
        self.meter
            .refund(meter::charge(list.capacity(), CANDIDATE_CHARGE));
        if !self.collector.overflowed {
            return Ok(list);
        }
        let objects = self
            .tables
            .live_objects()
            .map(|(handle, _)| Collectable::Table(handle))
            .chain(self.sequences.live_objects().map(|(handle, sequence)| {
                if sequence.is_tuple() {
                    Collectable::Tuple(handle)
                } else {
                    Collectable::List(handle)
                }
            }))
            .chain(
                self.sets
                    .live_objects()
                    .map(|(handle, _)| Collectable::Set(handle)),
            )
            .chain(
                self.closures
                    .live_objects()
                    .map(|(handle, _)| Collectable::Function(handle)),
            )
            .chain(
                self.natives
                    .live_objects()
                    .map(|(handle, _)| Collectable::Native(handle)),
            )
            .chain(
                self.cells
                    .live_objects()
                    .map(|(handle, _)| Collectable::Cell(handle)),
            )
            .chain(
                self.userdata
                    .live_objects()
                    .map(|(handle, _)| Collectable::Userdata(handle)),
            )
            .chain(
                self.threads
                    .live_objects()
                    .map(|(handle, _)| Collectable::Thread(handle)),
            );
        gather(objects).inspect(|_| self.collector.overflowed = false)
    }

    /// Makes room in the list of weak tables for one more, for a table whose mode is to become
    /// weak.
    pub(crate) fn reserve_weak(&mut self) -> Result<(), Error> {
        let mut list = mem::take(&mut self.collector.weak);
        let len = room_for_one(&mut list, |&weak| self.tables.is_live(weak));
        let room = meter::reserve(&mut list, len, MAX_ENTRIES, WEAK_CHARGE, &mut self.meter);
        self.collector.weak = list;
        room
    }

    /// Puts `table`, whose mode has just become weak, in the list of weak tables, which
    /// [`Heap::reserve_weak`] made room in.
    pub(crate) fn list_weak(&mut self, table: Handle) {
        self.collector.weak.push(table);
    }

    /// Takes `table`, whose mode has just become strong, out of the list of weak tables.
    pub(crate) fn unlist_weak(&mut self, table: Handle) {
        self.collector.weak.retain(|&weak| weak != table);
    }

    /// Removes the dead entries of every weak table, and releases the parts of them that the
    /// tables counted, recording what stays alive as candidates. A part that names an object the
    /// running collection freed is skipped: the collection already let go of it.
    fn sweep_weak(&mut self) -> Result<(), Error> {
        let mut list = mem::take(&mut self.collector.weak);
        list.retain(|&table| self.tables.is_live(table));
        let mut dropped = Vec::new();
        let mut removed = Ok(());
        for &table in &list {
            removed = removed.and(self.remove_dead(table, &mut dropped));
        }
        self.collector.weak = list;
        let mut released = Ok(());
        for part in dropped {
            if self.names_live(part) {
                released = released.and(self.decrement_value(part, true));
            }
        }
        removed.and(released).and(self.free_pending())
    }

    /// Removes the dead entries of the weak table `table`, adding the parts it counted to
    /// `dropped`. The table leaves its slot meanwhile, as [`Heap::with_table`] takes it.
    fn remove_dead(&mut self, table: Handle, dropped: &mut Vec<Value>) -> Result<(), Error> {
        let mut taken = self
            .tables
            .get_mut(table)
            .map_or(Table::default(), mem::take);
        let (_, mut cx, _) = self.reading();
        let removed = taken.remove_dead(&mut cx);
        let parts = cx.dropped;
        let restored = self.tables.get_mut(table).map(|place| *place = taken);
        restored
            .and(removed)
            .and(push_all(dropped, parts.into_iter()))
    }

    /// Puts in `analysis` the entries of every ephemeron table whose key and value are objects,
    /// sorted by key, and their positions sorted by table, so that the collector finds the entries
    /// of an object whether it is their table or their key.
    fn ephemerons(&self, analysis: &mut Analysis) -> Result<(), Error> {
        let entries = self
            .collector
            .weak
            .iter()
            .filter_map(|&handle| self.tables.get(handle).ok().map(|table| (handle, table)))
            .flat_map(|(handle, table)| {
                table
                    .ephemerons()
                    .map(move |(key, value)| (handle, key, value))
            })
            .filter_map(|(table, key, value)| {
                Collectable::of(key)
                    .zip(Collectable::of(value))
                    .map(|(key, value)| Ephemeron {
                        table: Collectable::Table(table),
                        key,
                        value,
                    })
            });
        gather(entries)
            .and_then(|mut entries| {
                entries.sort_unstable_by_key(|entry| (entry.key.order(), entry.table.order()));
                gather(0..entries.len()).map(|mut by_table| {
                    by_table.sort_unstable_by_key(|&position| {
                        (entries[position].table.order(), position)
                    });
                    (entries, by_table)
                })
            })
            .and_then(|(entries, by_table)| {
                gather(entries.iter().map(|_| false)).map(|followed| {
                    analysis.ephemerons = entries;
                    analysis.by_table = by_table;
                    analysis.followed = followed;
                })
            })
    }

    /// Puts in `analysis.pairs` the positions of the ephemeron entries whose key or table is
    /// `object`.
    fn pairs_of(object: Collectable, analysis: &mut Analysis) -> Result<(), Error> {
        let (ephemerons, by_table) = (&analysis.ephemerons, &analysis.by_table);
        let order = object.order();
        let keys = ephemerons.partition_point(|entry| entry.key.order() < order);
        let by_key =
            (keys..ephemerons.len()).take_while(|&position| ephemerons[position].key == object);
        let tables =
            by_table.partition_point(|&position| ephemerons[position].table.order() < order);
        let as_table = by_table[tables..]
            .iter()
            .copied()
            .take_while(|&position| ephemerons[position].table == object);
        analysis.pairs.clear();
        push_all(&mut analysis.pairs, by_key.chain(as_table))
    }

    /// Visits `roots` and every object they reach, with each root's count less `discount`, and
    /// finds which of them something outside reaches: the trial deletion's first two phases.
    /// Every object visited holds its entry's position in its collector field until
    /// [`Heap::unvisit`] gives the fields back.
    ///
    /// It returns the analysis even when it fails partway, so that the caller gives the fields
    /// back either way.
    fn analyze(&mut self, roots: &[Collectable], discount: u32) -> (Analysis, Result<(), Error>) {
        let mut analysis = Analysis::default();
        let traced = self
            .ephemerons(&mut analysis)
            .and_then(|()| {
                roots.iter().try_for_each(|&root| {
                    self.visit(root, &mut analysis)
                        .map(|found| lower(&mut analysis, found, discount))
                })
            })
            .and_then(|()| self.subtract(&mut analysis))
            .and_then(|()| self.restore(&mut analysis));
        (analysis, traced)
    }

    /// Returns the position of `object`'s entry in the running collection's table, if it was
    /// visited.
    fn entry_of(&self, object: Collectable) -> Option<usize> {
        self.slot_field(object)
            .and_then(|field| field.checked_sub(FIRST_ENTRY))
            .and_then(|position| usize::try_from(position).ok())
    }

    /// Gives `object` an entry in `analysis`, with its count as its trial count, and queues it to
    /// have its references followed, unless it has one already. Returns the position of its entry,
    /// or `None` when `object` names no live object, as a candidate freed since it was recorded
    /// does.
    fn visit(
        &mut self,
        object: Collectable,
        analysis: &mut Analysis,
    ) -> Result<Option<usize>, Error> {
        let Some(field) = self.slot_field(object) else {
            return Ok(None);
        };
        if let Some(position) = self.entry_of(object) {
            return Ok(Some(position));
        }
        let position = analysis.entries.len();
        // The marker stays below the bit that says an object has an ID.
        let marker = u32::try_from(position)
            .ok()
            .and_then(|position| position.checked_add(FIRST_ENTRY))
            .filter(|&marker| marker < IDENTIFIED)
            .ok_or(Error::OutOfMemory);
        marker
            .and_then(|marker| {
                self.count(object).and_then(|count| {
                    analysis
                        .entries
                        .try_reserve(1)
                        .and_then(|()| analysis.stack.try_reserve(1))
                        .map_err(Error::from)
                        .and_then(|()| self.set_field(object, marker))
                        .map(|()| {
                            analysis.entries.push(Entry {
                                object,
                                trial: count,
                                field,
                                state: State::Visited,
                            });
                            analysis.stack.push(position);
                        })
                })
            })
            .map(|()| Some(position))
    }

    /// Follows the references of each visited object, visiting what they reach, and takes one from
    /// the trial count of each object for each reference to it: the trial deletion's first phase.
    /// An ephemeron entry's reference to its value is taken once, when the first of its table and
    /// its key is followed: from then on either may be all that holds it.
    fn subtract(&mut self, analysis: &mut Analysis) -> Result<(), Error> {
        let mut done = Ok(());
        while let Some(position) = analysis.stack.pop() {
            let object = analysis.entries[position].object;
            done = done
                .and_then(|()| self.children(object, analysis))
                .and_then(|()| {
                    let children = mem::take(&mut analysis.children);
                    let visited = children
                        .iter()
                        .try_for_each(|&child| self.take_reference(child, analysis));
                    analysis.children = children;
                    visited
                })
                .and_then(|()| Self::pairs_of(object, analysis))
                .and_then(|()| {
                    let pairs = mem::take(&mut analysis.pairs);
                    let followed = pairs.iter().try_for_each(|&pair| {
                        if analysis.followed[pair] {
                            return Ok(());
                        }
                        analysis.followed[pair] = true;
                        self.take_reference(analysis.ephemerons[pair].value, analysis)
                    });
                    analysis.pairs = pairs;
                    followed
                });
        }
        done
    }

    /// Visits `object`, which a visited object refers to, and takes that reference from its trial
    /// count.
    fn take_reference(
        &mut self,
        object: Collectable,
        analysis: &mut Analysis,
    ) -> Result<(), Error> {
        self.visit(object, analysis)
            .map(|found| lower(analysis, found, 1))
    }

    /// Marks as survivors the visited objects whose trial count is still above 0, which something
    /// outside the visited objects reaches, and every visited object they reach: the trial
    /// deletion's second phase.
    fn restore(&self, analysis: &mut Analysis) -> Result<(), Error> {
        let mut done = Ok(());
        for position in 0..analysis.entries.len() {
            let entry = &mut analysis.entries[position];
            if entry.trial > 0 && entry.state == State::Visited {
                entry.state = State::Survivor;
                done = done.and(self.spread(position, State::Visited, State::Survivor, analysis));
            }
        }
        done
    }

    /// Gives the state `to` to the entry at `position`'s references that are in the state `from`,
    /// and to theirs in turn: the survivors of a collection, or what its finalized objects keep. An
    /// ephemeron entry passes the state to its value once its table and its key are both alive:
    /// outside the visited objects, or no longer in the state `from`.
    ///
    /// Each entry goes on the stack at most once, when its state changes, so the stack never needs
    /// more room than the table has entries.
    fn spread(
        &self,
        position: usize,
        from: State,
        to: State,
        analysis: &mut Analysis,
    ) -> Result<(), Error> {
        let mut done = analysis
            .stack
            .try_reserve(analysis.entries.len())
            .map_err(Error::from)
            .map(|()| analysis.stack.push(position));
        while let Some(position) = analysis.stack.pop() {
            let object = analysis.entries[position].object;
            done = done
                .and_then(|()| self.children(object, analysis))
                .and_then(|()| Self::pairs_of(object, analysis))
                .map(|()| {
                    let Analysis {
                        entries,
                        ephemerons,
                        stack,
                        children,
                        pairs,
                        ..
                    } = analysis;
                    let alive = |object: Collectable, entries: &[Entry]| {
                        self.entry_of(object).map_or_else(
                            || self.slot_field(object).is_some(),
                            |found| entries[found].state != from,
                        )
                    };
                    let reach =
                        |object: Collectable, entries: &mut [Entry], stack: &mut Vec<usize>| {
                            if let Some(found) = self.entry_of(object)
                                && entries[found].state == from
                            {
                                entries[found].state = to;
                                stack.push(found);
                            }
                        };
                    for &child in children.iter() {
                        reach(child, entries, stack);
                    }
                    for &pair in pairs.iter() {
                        let entry = ephemerons[pair];
                        if alive(entry.table, entries) && alive(entry.key, entries) {
                            reach(entry.value, entries, stack);
                        }
                    }
                });
        }
        done
    }

    /// Puts the objects `object` refers to with a counted reference, and that can be in a loop, in
    /// `analysis.children`: a table's metatable, keys, and values, as [`Table::edges`] gives them,
    /// which leaves out an ephemeron table's values of object keys; a list's or a tuple's values; a
    /// set's members; a Lua function's cells; a native function's upvalues; a closed cell's value,
    /// or an open cell's coroutine; a userdata's metatable and user values; and a thread's stack values, the values of its
    /// comparisons in progress, and its error. A running thread's parts are the state's own, so its
    /// object refers to nothing.
    fn children(&self, object: Collectable, analysis: &mut Analysis) -> Result<(), Error> {
        let children = &mut analysis.children;
        children.clear();
        match object {
            Collectable::Table(handle) => self
                .tables
                .get(handle)
                .and_then(|table| push_all(children, table.edges().filter_map(Collectable::of))),
            Collectable::List(handle) | Collectable::Tuple(handle) => {
                self.sequences.get(handle).and_then(|sequence| {
                    push_all(
                        children,
                        sequence.values.iter().copied().filter_map(Collectable::of),
                    )
                })
            }
            Collectable::Set(handle) => self
                .sets
                .get(handle)
                .and_then(|set| push_all(children, set.edges().filter_map(Collectable::of))),
            Collectable::Function(handle) => self.closures.get(handle).and_then(|closure| {
                push_all(
                    children,
                    closure.cells.iter().map(|&cell| Collectable::Cell(cell)),
                )
            }),
            Collectable::Native(handle) => self.natives.get(handle).and_then(|native| {
                push_all(children, native.references().filter_map(Collectable::of))
            }),
            Collectable::Cell(handle) => self.cells.get(handle).and_then(|&cell| {
                let child = match cell {
                    Cell::Closed(value) => Collectable::of(value),
                    Cell::Open { thread, .. } => thread.map(Collectable::Thread),
                };
                push_all(children, child.into_iter())
            }),
            Collectable::Userdata(handle) => self.userdata.get(handle).and_then(|userdata| {
                push_all(children, userdata.references().filter_map(Collectable::of))
            }),
            Collectable::Thread(handle) => self.threads.get(handle).and_then(|thread| {
                push_all(children, thread.references().filter_map(Collectable::of))
            }),
        }
    }

    /// Gives every visited object back its collector field: [`UNLISTED`] after a collection, which
    /// took every candidate, or the field it had before for a look outside one.
    fn unvisit(&mut self, analysis: &Analysis, collected: bool) -> Result<(), Error> {
        let mut done = Ok(());
        for entry in &analysis.entries {
            let field = if collected { UNLISTED } else { entry.field };
            done = done.and(self.set_field(entry.object, field));
        }
        done
    }

    /// Returns the garbage `analysis` found, sorted in the order to free it, and the tables and
    /// userdata marked for finalization among it, in the reverse of the order they were marked.
    /// Those objects, and every garbage object they reach, are kept for the finalizers instead of
    /// freed.
    fn find_garbage(
        &self,
        analysis: &mut Analysis,
    ) -> Result<(Vec<Marked>, Vec<Collectable>), Error> {
        let marked = gather(
            analysis
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.state == State::Visited)
                .filter_map(|(position, entry)| {
                    let object = match entry.object {
                        Collectable::Table(table) => Some(Marked::Table(table)),
                        Collectable::Userdata(userdata) => Some(Marked::Userdata(userdata)),
                        Collectable::List(_)
                        | Collectable::Tuple(_)
                        | Collectable::Set(_)
                        | Collectable::Function(_)
                        | Collectable::Native(_)
                        | Collectable::Cell(_)
                        | Collectable::Thread(_) => None,
                    };
                    object.and_then(|object| {
                        self.mark_of(object).map(|mark| (mark, position, object))
                    })
                }),
        );
        marked
            .and_then(|mut marked| {
                let mut done = Ok(());
                for &(_, position, _) in &marked {
                    if analysis.entries[position].state == State::Visited {
                        analysis.entries[position].state = State::Kept;
                        done =
                            done.and(self.spread(position, State::Visited, State::Kept, analysis));
                    }
                }
                marked.sort_unstable_by_key(|&(mark, _, _)| std::cmp::Reverse(mark));
                done.map(|()| marked.into_iter().map(|(_, _, object)| object).collect())
            })
            .and_then(|marked| {
                gather(
                    analysis
                        .entries
                        .iter()
                        .filter(|entry| entry.state == State::Visited)
                        .map(|entry| entry.object),
                )
                .map(|mut garbage| {
                    garbage.sort_unstable_by_key(|object| object.order());
                    (marked, garbage)
                })
            })
    }

    /// Moves the marked `object`, which a collection keeps for its finalizer, to the queue of
    /// pending finalizers, with a counted reference of its own.
    fn queue_for_finalizer(&mut self, object: Marked) -> Result<(), Error> {
        self.unmark_for_queue(object).map(|()| {
            self.marked -= 1;
            // The queue has room for every marked object, so this doesn't allocate.
            self.finalizers.push_back(object.value());
        })
    }

    /// Frees each of `garbage` at once, in order, then releases the references they held to
    /// objects that live on, without recording those as candidates: something outside reaches
    /// each of them.
    fn free_objects(&mut self, garbage: &[Collectable]) -> Result<(), Error> {
        let mut dropped = Vec::new();
        let mut done = Ok(());
        for &object in garbage {
            done = done.and_then(|()| self.free_object(object, &mut dropped));
        }
        let mut released = Ok(());
        for reference in dropped {
            released = released.and(match reference {
                Reference::Value(value) if self.names_live(value) => {
                    self.decrement_value(value, false)
                }
                Reference::Cell(cell) if self.cells.is_live(cell) => {
                    self.decrement_cell(cell, false)
                }
                Reference::Proto(proto) => self.prototypes.decrement(proto),
                Reference::Value(_) | Reference::Cell(_) => Ok(()),
            });
        }
        done.and(released).and(self.free_pending())
    }

    /// Frees `object` at once, refunding its charges, and adds the references it held to
    /// `dropped`.
    fn free_object(
        &mut self,
        object: Collectable,
        dropped: &mut Vec<Reference>,
    ) -> Result<(), Error> {
        match object {
            Collectable::Table(handle) => {
                self.tables
                    .take_live(handle, &mut self.meter)
                    .and_then(|(table, identified)| {
                        self.forget(identified.then_some(object));
                        self.meter.refund(table.parts_charge());
                        push_all(dropped, table.into_references().map(Reference::Value))
                    })
            }
            Collectable::List(handle) | Collectable::Tuple(handle) => self
                .sequences
                .take_live(handle, &mut self.meter)
                .and_then(|(sequence, identified)| {
                    self.forget(identified.then_some(object));
                    self.meter.refund(sequence.parts_charge());
                    push_all(dropped, sequence.values.into_iter().map(Reference::Value))
                }),
            Collectable::Set(handle) => {
                self.sets
                    .take_live(handle, &mut self.meter)
                    .and_then(|(set, identified)| {
                        self.forget(identified.then_some(object));
                        self.meter.refund(set.parts_charge());
                        push_all(dropped, set.into_references().map(Reference::Value))
                    })
            }
            Collectable::Function(handle) => self
                .closures
                .take_live(handle, &mut self.meter)
                .and_then(|(closure, identified)| {
                    self.forget(identified.then_some(object));
                    self.meter.refund(closure.parts_charge());
                    let cells = closure.cells.into_iter().map(Reference::Cell);
                    push_all(
                        dropped,
                        std::iter::once(Reference::Proto(closure.proto)).chain(cells),
                    )
                }),
            Collectable::Native(handle) => self
                .natives
                .take_live(handle, &mut self.meter)
                .and_then(|(native, identified)| {
                    self.forget(identified.then_some(object));
                    self.forget_upvalues(identified.then_some(handle), native.upvalues().len());
                    self.meter.refund(native.parts_charge());
                    push_all(
                        dropped,
                        native.take_references().into_iter().map(Reference::Value),
                    )
                }),
            Collectable::Cell(handle) => {
                self.cells
                    .take_live(handle, &mut self.meter)
                    .and_then(|(cell, identified)| {
                        self.forget(identified.then_some(object));
                        let reference = match cell {
                            Cell::Closed(value) => Some(value),
                            Cell::Open { thread, .. } => thread.map(Value::Thread),
                        };
                        push_all(dropped, reference.into_iter().map(Reference::Value))
                    })
            }
            Collectable::Userdata(handle) => self
                .userdata
                .take_live(handle, &mut self.meter)
                .and_then(|(userdata, identified)| {
                    self.forget(identified.then_some(object));
                    self.meter.refund(userdata.parts_charge());
                    push_all(dropped, userdata.references().map(Reference::Value))
                }),
            Collectable::Thread(handle) => self
                .threads
                .take_live(handle, &mut self.meter)
                .and_then(|(thread, identified)| {
                    self.forget(identified.then_some(object));
                    self.meter.refund(thread.parts_charge());
                    push_all(dropped, thread.references().map(Reference::Value))
                }),
        }
    }

    /// Ends a collection that started with `before` bytes and freed `freed`: restarts the schedule
    /// and adds the collection to the log, if it is on.
    fn finish(&mut self, before: u64, freed: Vec<Collectable>) {
        self.restart_schedule();
        let (instruction, after) = (self.collector.instructions, self.bytes());
        if let Some(log) = &mut self.collector.log {
            log.push(Collection {
                instruction,
                before,
                after,
                freed,
            });
        }
    }

    /// Takes `object`, which the queue of pending finalizers held and whose finalizer runs next,
    /// out of every table of weak values, along with every object only it and the other objects
    /// waiting for their finalizers reach, as §2.5.4 of the Lua 5.5 manual says (ADR-0049). The
    /// objects behind it in the queue leave with it, once, so a batch of finalizers takes one look.
    /// The finalizers that run when the state is dropped take nothing out, as `lua_close` does.
    pub(crate) fn leave_weak_values(&mut self, object: Value) -> Result<(), Error> {
        if self.collector.cleared > 0 {
            self.collector.cleared -= 1;
            return Ok(());
        }
        // The objects held for the next collection stay in the tables of weak values until then.
        self.collector.cleared = self.finalizers.len() - self.held;
        let weak_values = self.collector.weak.iter().any(|&table| {
            self.tables
                .get(table)
                .is_ok_and(|table| matches!(table.mode(), Mode::Values | Mode::Both))
        });
        if self.closing || !weak_values {
            return Ok(());
        }
        let batch = gather(
            std::iter::once(object)
                .chain(self.finalizers.iter().skip(self.held).copied())
                .filter_map(Collectable::of),
        );
        batch
            .and_then(|batch| {
                let (analysis, traced) = self.analyze(&batch, 1);
                let entries = traced.and_then(|()| self.resurrected_entries(&analysis));
                self.unvisit(&analysis, false).and(entries)
            })
            .and_then(|entries| {
                let mut done = Ok(());
                for (table, key) in entries {
                    done = done.and(self.table_set(table, key, Value::Nil));
                }
                done
            })
    }

    /// Returns the table and the key of every entry of a table of weak values whose value is an
    /// object `analysis` found that nothing outside reaches.
    fn resurrected_entries(&self, analysis: &Analysis) -> Result<Vec<(Handle, Value)>, Error> {
        let resurrected = |value: Value| {
            Collectable::of(value)
                .and_then(|object| self.entry_of(object))
                .is_some_and(|position| analysis.entries[position].state != State::Survivor)
        };
        let live = self.live();
        let mut entries = Vec::new();
        let mut found = Ok(());
        for &handle in &self.collector.weak {
            let table = self
                .tables
                .get(handle)
                .ok()
                .filter(|table| matches!(table.mode(), Mode::Values | Mode::Both));
            let keys = table
                .into_iter()
                .flat_map(|table| table.present(&live))
                .filter(|&(_, value)| resurrected(value))
                .map(|(key, _)| (handle, key));
            found = found.and(push_all(&mut entries, keys));
        }
        found.map(|()| entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_candidate_entry_takes_no_more_than_its_charge() {
        assert!(size_of::<Collectable>() as u64 <= CANDIDATE_CHARGE);
        assert!(size_of::<Handle>() as u64 <= WEAK_CHARGE);
    }

    #[test]
    fn an_object_prints_its_kind_slot_and_generation() {
        let handle = Handle {
            index: 3,
            generation: 1,
        };
        let texts = [
            Collectable::Table(handle),
            Collectable::List(handle),
            Collectable::Tuple(handle),
            Collectable::Set(handle),
            Collectable::Function(handle),
            Collectable::Native(handle),
            Collectable::Cell(handle),
            Collectable::Thread(handle),
        ]
        .map(|object| object.to_string());
        assert_eq!(
            texts,
            [
                "table 3.1",
                "list 3.1",
                "tuple 3.1",
                "set 3.1",
                "function 3.1",
                "native 3.1",
                "cell 3.1",
                "thread 3.1"
            ]
        );
    }

    #[test]
    fn a_collection_prints_as_one_line() {
        let handle = Handle {
            index: 12,
            generation: 0,
        };
        let mut collection = Collection {
            instruction: 152,
            before: 9400,
            after: 8200,
            freed: vec![Collectable::Table(handle), Collectable::Cell(handle)],
        };
        assert_eq!(
            collection.to_string(),
            "instruction 152: 9400 -> 8200 bytes, freed table 12.0 cell 12.0"
        );
        collection.freed.clear();
        assert_eq!(
            collection.to_string(),
            "instruction 152: 9400 -> 8200 bytes, freed nothing"
        );
    }

    #[test]
    fn a_full_list_drops_what_it_no_longer_needs_before_it_grows() {
        let mut list: Vec<u32> = Vec::with_capacity(4);
        // Room left: one more entry needs no change.
        assert_eq!(room_for_one(&mut list, |_| false), 1);
        list.extend([1, 2, 3, 4]);
        // Full of entries it keeps: it grows.
        assert_eq!(room_for_one(&mut list, |_| true), 5);
        list.reserve_exact(4);
        list.extend([5, 6, 7, 8]);
        // Full, and compacting leaves half: it keeps its capacity.
        assert_eq!(room_for_one(&mut list, |&entry| entry % 2 == 0), 5);
        assert_eq!(list, [2, 4, 6, 8]);
    }
}
