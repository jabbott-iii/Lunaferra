//! Lists, tuples, and sets: the heap's operations on them that call no metamethod. It is a module of
//! its own because the three types share rules that tables don't have: an index checked against an
//! exact length, a tuple's hash by value, joining and repeating, and the set operators (ADR-0025:
//! lists, tuples, and sets beside tables; ADR-0026: the details of collections).
//!
//! A list and a tuple are both a [`Sequence`], in one arena, as the memory spec's table of arenas
//! has it: a list's values can change and grow, and a tuple's never change, so a tuple keeps the
//! hash of its values once it is worked out. A set keeps its members as the keys of a [`Table`],
//! each with the value `true`, in an arena of its own, so it hashes, compares, and counts work units
//! as a table's keys do, and visits its members in an order the hash seed fixes.

use std::mem;

use crate::arena::Arena;
use crate::meter::{self, Meter};
use crate::number;
use crate::string::Strings;
use crate::table::{self, Context, KeyChange, Sizes, Table};
use crate::work::Work;
use crate::{Arenas, Error, Handle, Heap, Object, Value};

/// The bytes each slot of a list's or a tuple's buffer counts: the size of a [`Value`].
const ELEMENT_CHARGE: u64 = 16;

/// The most values a list or a tuple holds, 2^31, as a table's array part holds at most 2^31 slots.
/// A collection that would hold more raises [`Error::OutOfMemory`].
pub(crate) const MAX_LENGTH: usize = 1 << 31;

/// The most levels of collections, one inside another, that one comparison goes through, and the
/// most levels a tuple used as a key may have: PUC-Rio Lua 5.5.1's `LUAI_MAXCCALLS`, the limit on
/// nested metamethods. A deeper one raises [`Error::CStackOverflow`], as Python's recursion limit
/// stops a comparison or a hash of collections nested too deep (ADR-0050).
pub(crate) const MAX_DEPTH: usize = 200;

/// The value a set's table holds for each member.
const MEMBER: Value = Value::Boolean(true);

/// A list or a tuple: its values, each a counted reference, and, for a tuple used as a key, the
/// hash of its values and how many levels of tuples it has.
#[derive(Debug, Default)]
pub(crate) struct Sequence {
    /// The values, `nil` included.
    pub(crate) values: Vec<Value>,
    /// The hash of a tuple's values under the heap's key, once [`Sequence::depth`] isn't 0.
    hash: u64,
    /// The capacity of the buffers [`Heap::list_take`] took from the list and
    /// [`Heap::list_restore`] hasn't given back yet, which the list still counts, so that the meter
    /// stays right whatever happens to them meanwhile. It stops at `u32::MAX`, past the slots of
    /// any two buffers that fit in memory at once.
    lent: u32,
    /// The tuple's depth once its hash is worked out: 1, plus the depth of its deepest element
    /// that is a tuple. 0 until a table or a set first needs the hash, and always for a list.
    depth: u8,
    /// Whether the sequence is a tuple, for the collector, which names the objects it frees.
    tuple: bool,
}

impl Object for Sequence {
    /// The slot that holds a list or a tuple takes 56 bytes on a 64-bit target, and fewer on a
    /// 32-bit one. Its buffer counts on top of this.
    const CHARGE: u64 = 56;
}

impl Sequence {
    /// Returns whether the sequence is a tuple rather than a list.
    pub(crate) const fn is_tuple(&self) -> bool {
        self.tuple
    }

    /// Returns the bytes the sequence's buffer counts: 16 for each slot of its capacity, and of the
    /// capacity of the buffers taken from it and not given back.
    pub(crate) fn parts_charge(&self) -> u64 {
        let lent = usize::try_from(self.lent).unwrap_or(usize::MAX);
        meter::charge(self.values.capacity().saturating_add(lent), ELEMENT_CHARGE)
    }

    /// Returns the tuple's hash and depth, once they are worked out.
    pub(crate) const fn hashed(&self) -> Option<(u64, u8)> {
        if self.depth == 0 {
            None
        } else {
            Some((self.hash, self.depth))
        }
    }
}

/// Whether a set operator keeps a member of one set, given whether the other set holds it.
type Keep = fn(bool) -> bool;

/// A set operator: `|`, `&`, `-`, or `^` of two sets, which [`Heap::set_operation`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOp {
    /// `a | b`: the members of either.
    Union,
    /// `a & b`: the members of both.
    Intersection,
    /// `a - b`: the members of `a` that `b` lacks.
    Difference,
    /// `a ^ b`: the members of exactly one.
    SymmetricDifference,
}

/// Returns the position in a list or a tuple of `len` values, whose type `name` names, that the
/// integer `index` names: `index` itself from 0 to `len - 1`, or counted back from the end for
/// `-len` to -1, as Python indexes a sequence.
///
/// # Errors
///
/// Returns [`Error::IndexOutOfRange`] for any other index.
pub(crate) fn position(index: i64, len: usize, name: &'static str) -> Result<usize, Error> {
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    let from_start = if index < 0 {
        index.checked_add(len)
    } else {
        Some(index)
    };
    from_start
        .filter(|position| (0..len).contains(position))
        .and_then(|position| usize::try_from(position).ok())
        .ok_or(Error::IndexOutOfRange(name))
}

/// Returns the integer a number used as an index or a count names: an integer itself, or a float
/// with an integer value, as Lua converts a float to an integer (§3.4.3 of the Lua 5.5 manual).
///
/// # Errors
///
/// Returns [`Error::NoIntegerRepresentation`] for a float without an integer value, and
/// [`Error::InvalidCode`] for a value that isn't a number, which no caller passes.
pub(crate) fn integer_index(index: Value) -> Result<i64, Error> {
    match index {
        Value::Integer(integer) => Ok(integer),
        Value::Float(number) => table::integer_of(number).ok_or(Error::NoIntegerRepresentation),
        _ => Err(Error::InvalidCode),
    }
}

/// Returns whether the tuples `a` and `b` hold equal values, compared as table keys compare: without
/// metamethods, numbers by value, strings by their bytes, tuples by their values in turn, and every
/// other value by identity. A NaN equals nothing, so a tuple that holds one equals only itself.
///
/// Both tuples have their hashes, which the heap works out before a tuple becomes a key or is
/// looked up, so tuples whose hashes differ are unequal at once. Each pair of values looked at
/// counts one work unit. The recursion goes no deeper than [`MAX_DEPTH`], the most levels a hashed
/// tuple has.
pub(crate) fn tuples_equal(
    sequences: &Arena<Sequence>,
    strings: &Strings,
    work: &mut Work,
    a: Handle,
    b: Handle,
) -> bool {
    // A tuple that names no live tuple, which only a bug in Lunaferra makes, equals nothing.
    a == b
        || sequences
            .get(a)
            .ok()
            .zip(sequences.get(b).ok())
            .is_some_and(|(x, y)| {
                x.hashed().map(|(hash, _)| hash) == y.hashed().map(|(hash, _)| hash)
                    && x.values.len() == y.values.len()
                    && x.values.iter().zip(&y.values).all(|(&p, &q)| {
                        work.step();
                        match (p, q) {
                            (Value::String(p), Value::String(q)) => {
                                strings.equal(p, q).unwrap_or(false)
                            }
                            (Value::Tuple(p), Value::Tuple(q)) => {
                                tuples_equal(sequences, strings, work, p, q)
                            }
                            _ => number::equal(p, q).unwrap_or(p == q),
                        }
                    })
            })
}

/// Returns the tag and the word that stand for `value` in the bytes a tuple's hash is taken of:
/// a number with an integer value as that integer, so that `1` and `1.0` hash alike, a string as
/// its hash, a tuple as its hash, which its caller has worked out, and any other object as the hash
/// of its handle.
fn element_word(
    value: Value,
    sequences: &Arena<Sequence>,
    strings: &mut Strings,
    key: crate::hash::Key,
) -> (u8, u64) {
    // A string or a tuple that names no live object, which only a bug in Lunaferra makes, hashes as
    // 0, as a table's key does.
    match value {
        Value::Nil | Value::Unassigned => (0, 0),
        Value::Boolean(value) => (1, u64::from(value)),
        Value::Integer(integer) => (2, integer.cast_unsigned()),
        Value::Float(number) => match table::integer_of(number) {
            Some(integer) => (2, integer.cast_unsigned()),
            None => (3, number.to_bits()),
        },
        Value::String(handle) => (4, strings.hash(handle, key).unwrap_or(0)),
        Value::Tuple(handle) => (
            5,
            sequences
                .get(handle)
                .map_or(None, Sequence::hashed)
                .map_or(0, first),
        ),
        Value::Table(handle)
        | Value::List(handle)
        | Value::Set(handle)
        | Value::Function(handle)
        | Value::Native(handle)
        | Value::Userdata(handle)
        | Value::Thread(handle) => (6, key.hash_handle(handle)),
    }
}

/// Returns the hash of a tuple's hash and depth.
const fn first((hash, _): (u64, u8)) -> u64 {
    hash
}

/// Returns `len` as a count a list or a tuple may hold: at most [`MAX_LENGTH`].
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] for more.
fn length(len: Option<usize>) -> Result<usize, Error> {
    len.filter(|&len| len <= MAX_LENGTH)
        .ok_or(Error::OutOfMemory)
}

impl Heap {
    /// Returns a new, empty list, as a counted reference that the caller owns, with room for
    /// `capacity` values, as a list literal asks for (ADR-0025: lists, tuples, and sets beside
    /// tables).
    ///
    /// A list counts 56 bytes, and 16 for each slot of its buffer's capacity. A full buffer grows
    /// as the memory spec's rule says: to twice its capacity, and to at least 4.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when `capacity` is more than 2^31, the system refuses an
    /// allocation, or the arena of lists and tuples already holds `u32::MAX` of them.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// // `[1, nil, 3]`: a list holds `nil` and has an exact length.
    /// let list = heap.create_list(3)?;
    /// if let Value::List(handle) = list {
    ///     for value in [Value::Integer(1), Value::Nil, Value::Integer(3)] {
    ///         heap.list_append(handle, value)?;
    ///     }
    ///     assert_eq!(heap.elements(handle)?, [Value::Integer(1), Value::Nil, Value::Integer(3)]);
    /// }
    /// heap.release(list)?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_list(&mut self, capacity: usize) -> Result<Value, Error> {
        length(Some(capacity)).and_then(|capacity| {
            self.with_room(|heap| heap.new_list(capacity))
                .map(Value::List)
        })
    }

    /// Returns the handle of a new, empty list with room for `capacity` values, at most 2^31, as
    /// [`Heap::create_list`] makes it, without a loop collection.
    fn new_list(&mut self, capacity: usize) -> Result<Handle, Error> {
        let mut values = Vec::new();
        self.meter
            .admit(Sequence::CHARGE.saturating_add(meter::charge(capacity, ELEMENT_CHARGE)))
            .and_then(|()| values.try_reserve_exact(capacity).map_err(Error::from))
            .and_then(|()| {
                // The buffer holds no value yet, so an arena that refuses it leaves nothing counted.
                let charge = meter::charge(values.capacity(), ELEMENT_CHARGE);
                let sequence = Sequence {
                    values,
                    ..Sequence::default()
                };
                self.sequences
                    .insert(sequence, &mut self.meter)
                    .inspect(|_| self.meter.charge(charge))
            })
    }

    /// Returns a new list or tuple, as `kind` makes a value of it, of `count` values,
    /// `source(heap, i)` for each `i` from 0 on, each with a counted reference of its own, in a
    /// buffer of exactly that capacity. The sequence takes its slot first, so that no value is
    /// counted before the arena has taken it, and goes again when a value can't be counted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when `count` passes 2^31 or an allocation is refused, and
    /// [`Error::StaleHandle`] when a value refers to no live object; nothing stays counted then.
    fn new_sequence(
        &mut self,
        count: usize,
        source: impl Fn(&Self, usize) -> Value,
        kind: fn(Handle) -> Value,
    ) -> Result<Value, Error> {
        length(Some(count))
            .and_then(|count| self.with_room(|heap| heap.fill_sequence(count, &source, kind)))
    }

    /// Returns a new list or tuple of `count` values, at most 2^31, as [`Heap::new_sequence`] makes
    /// it, without a loop collection. The meter admits the whole charge before anything is
    /// allocated.
    fn fill_sequence(
        &mut self,
        count: usize,
        source: impl Fn(&Self, usize) -> Value,
        kind: fn(Handle) -> Value,
    ) -> Result<Value, Error> {
        self.meter
            .admit(Sequence::CHARGE.saturating_add(meter::charge(count, ELEMENT_CHARGE)))
            .and_then(|()| {
                self.sequences
                    .insert(Sequence::default(), &mut self.meter)
                    .map(|handle| (count, handle))
            })
            .and_then(|(count, handle)| {
                let sequence = kind(handle);
                let filled = self.copy_values(count, source).and_then(|values| {
                    self.sequences.get_mut(handle).map(|place| {
                        place.values = values;
                        place.tuple = matches!(sequence, Value::Tuple(_));
                    })
                });
                self.release_on_error(sequence, filled).map(|()| sequence)
            })
    }

    /// Releases `value`, an object made for a result, when `outcome` is an error, and returns
    /// `outcome`.
    fn release_on_error<T>(&mut self, value: Value, outcome: Result<T, Error>) -> Result<T, Error> {
        if outcome.is_err() {
            self.release(value).and(outcome)
        } else {
            outcome
        }
    }

    /// Returns `count` values, `source(heap, i)` for each `i` from 0 on, each with a counted
    /// reference of its own, in a buffer of exactly that capacity, which the meter counts.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses the allocation, and
    /// [`Error::StaleHandle`] when a value refers to no live object; the values counted before it
    /// are released then.
    fn copy_values(
        &mut self,
        count: usize,
        source: impl Fn(&Self, usize) -> Value,
    ) -> Result<Vec<Value>, Error> {
        let mut copy = Vec::new();
        copy.try_reserve_exact(count)
            .map_err(Error::from)
            .and_then(|()| {
                let mut counted = Ok(());
                for index in 0..count {
                    let value = source(self, index);
                    counted =
                        counted.and_then(|()| self.increment(value).map(|()| copy.push(value)));
                }
                let failed = counted.is_err();
                let mut released = Ok(());
                for &value in copy.iter().filter(|_| failed) {
                    released = released.and(self.release(value));
                }
                released.and(counted)
            })
            .map(|()| {
                self.meter
                    .charge(meter::charge(copy.capacity(), ELEMENT_CHARGE));
                copy
            })
    }

    /// Returns the value at `index` of the list or the tuple `sequence` names, or `nil` past its
    /// end, without a counted reference of its own.
    fn value_at(&self, sequence: Handle, index: usize) -> Value {
        self.sequences
            .get(sequence)
            .ok()
            .and_then(|sequence| sequence.values.get(index).copied())
            .unwrap_or(Value::Nil)
    }

    /// Returns the number of values of the list or the tuple `sequence` names, or 0 for a handle
    /// that names none, which no caller passes.
    pub(crate) fn len_of(&self, sequence: Handle) -> usize {
        self.elements(sequence).map_or(0, <[Value]>::len)
    }

    /// Adds `value` at the end of the list `list` names, which counts its own reference to it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` refers to no live object, or `list` names no
    /// live list or tuple, and [`Error::OutOfMemory`] when the list would hold more than 2^31
    /// values or its buffer can't grow. The list is unchanged after an error.
    pub fn list_append(&mut self, list: Handle, value: Value) -> Result<(), Error> {
        self.with_room(|heap| heap.append(list, value))
    }

    /// Adds `value` at the end of the list `list` names, as [`Heap::list_append`] does, without a
    /// loop collection.
    fn append(&mut self, list: Handle, value: Value) -> Result<(), Error> {
        // The value's handle is checked first, so that once the buffer has room, nothing can fail.
        self.hold(value, false)
            .and_then(|()| self.sequences.get_mut(list))
            .and_then(|sequence| {
                length(sequence.values.len().checked_add(1)).and_then(|len| {
                    meter::reserve(
                        &mut sequence.values,
                        len,
                        MAX_LENGTH,
                        ELEMENT_CHARGE,
                        &mut self.meter,
                    )
                })
            })
            .and_then(|()| self.increment(value))
            .and_then(|()| {
                self.sequences
                    .get_mut(list)
                    .map(|sequence| sequence.values.push(value))
            })
    }

    /// Inserts `value` before the value at `position` in the list `list` names, or at its end when
    /// `position` is its length or more, as Python's `list.insert` does once its index is cut to
    /// fit. The list counts its own reference to `value`, and its buffer grows as
    /// [`Heap::list_append`]'s does.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Heap::list_append`]. The list is unchanged after an error.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// let list = heap.create_list(0)?;
    /// if let Value::List(handle) = list {
    ///     heap.list_insert(handle, 0, Value::Integer(3))?;
    ///     heap.list_insert(handle, 0, Value::Integer(1))?;
    ///     heap.list_insert(handle, 9, Value::Integer(4))?;
    ///     heap.list_insert(handle, 1, Value::Integer(2))?;
    ///     let values = [1, 2, 3, 4].map(Value::Integer);
    ///     assert_eq!(heap.elements(handle)?, values);
    /// }
    /// heap.release(list)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn list_insert(
        &mut self,
        list: Handle,
        position: usize,
        value: Value,
    ) -> Result<(), Error> {
        self.with_room(|heap| heap.insert_at(list, position, value))
    }

    /// Inserts `value` at `position` in the list `list` names, as [`Heap::list_insert`] does,
    /// without a loop collection.
    fn insert_at(&mut self, list: Handle, position: usize, value: Value) -> Result<(), Error> {
        self.append(list, value).and_then(|()| {
            self.sequences.get_mut(list).map(|sequence| {
                let last = sequence.values.len() - 1;
                sequence.values[position.min(last)..].rotate_right(1);
            })
        })
    }

    /// Removes the value at `position` of the list `list` names, from 0 to its length less 1, and
    /// returns it, with the list's counted reference, which the caller now owns. The values after
    /// it move down by one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IndexOutOfRange`] for a `position` past the last value, and
    /// [`Error::StaleHandle`] when `list` names no live list.
    pub fn list_pop(&mut self, list: Handle, position: usize) -> Result<Value, Error> {
        self.sequences.get_mut(list).and_then(|sequence| {
            if position < sequence.values.len() {
                Ok(sequence.values.remove(position))
            } else {
                Err(Error::IndexOutOfRange("list"))
            }
        })
    }

    /// Removes every value of the list `list` names, and frees its buffer, as Python's `list.clear`
    /// does. Each value is released after the list no longer holds it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `list` names no live list, or a value refers to no live
    /// object; every other value is still released.
    pub fn list_clear(&mut self, list: Handle) -> Result<(), Error> {
        self.sequences
            .get_mut(list)
            .map(|sequence| mem::take(&mut sequence.values))
            .and_then(|values| {
                self.meter
                    .refund(meter::charge(values.capacity(), ELEMENT_CHARGE));
                values
                    .into_iter()
                    .map(|value| self.release(value))
                    .fold(Ok(()), Result::and)
            })
    }

    /// Reverses the order of the values of the list `list` names, in place.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `list` names no live list.
    pub fn list_reverse(&mut self, list: Handle) -> Result<(), Error> {
        self.sequences
            .get_mut(list)
            .map(|sequence| sequence.values.reverse())
    }

    /// Takes the values of the list `list` names out of it, with the list's counted references,
    /// and leaves it empty, as CPython empties a list while it sorts it. The list still counts the
    /// buffer's bytes until [`Heap::list_restore`] gives the values back, so the caller must give
    /// them back in a buffer of the same capacity, as a sort does: values dropped instead stay
    /// counted, and their objects are never freed.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `list` names no live list.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// let list = heap.create_list(2)?;
    /// if let Value::List(handle) = list {
    ///     heap.list_append(handle, Value::Integer(2))?;
    ///     heap.list_append(handle, Value::Integer(1))?;
    ///     let before = heap.bytes();
    ///     let mut values = heap.list_take(handle)?;
    ///     assert_eq!(heap.elements(handle)?, []);
    ///     values.sort_by_key(|value| value.to_number_text());
    ///     // Nothing was added meanwhile, so nothing comes back.
    ///     assert_eq!(heap.list_restore(handle, values)?, []);
    ///     assert_eq!(heap.elements(handle)?, [Value::Integer(1), Value::Integer(2)]);
    ///     assert_eq!(heap.bytes(), before);
    /// }
    /// heap.release(list)?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn list_take(&mut self, list: Handle) -> Result<Vec<Value>, Error> {
        self.sequences.get_mut(list).map(|sequence| {
            let values = mem::take(&mut sequence.values);
            let capacity = u32::try_from(values.capacity()).unwrap_or(u32::MAX);
            sequence.lent = sequence.lent.saturating_add(capacity);
            values
        })
    }

    /// Gives `values`, which [`Heap::list_take`] took from the list `list` names, back to it, and
    /// returns the values the list held in their place, with its counted references, which the
    /// caller now owns and releases: none unless something added to the list meanwhile. The list
    /// takes over the references `values` holds.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `list` names no live list; `values` is dropped then, its
    /// references still counted.
    pub fn list_restore(&mut self, list: Handle, values: Vec<Value>) -> Result<Vec<Value>, Error> {
        self.sequences.get_mut(list).map(|sequence| {
            let capacity = u32::try_from(values.capacity()).unwrap_or(u32::MAX);
            let held = mem::replace(&mut sequence.values, values);
            // The list counted the buffer while it was out, up to the capacity it lent.
            let unpaid = capacity.saturating_sub(sequence.lent);
            sequence.lent = sequence.lent.saturating_sub(capacity);
            self.meter
                .refund(meter::charge(held.capacity(), ELEMENT_CHARGE));
            self.meter.charge(meter::charge(
                usize::try_from(unpaid).unwrap_or(usize::MAX),
                ELEMENT_CHARGE,
            ));
            held
        })
    }

    /// Returns a new tuple of `values`, as a counted reference that the caller owns. The tuple
    /// counts its own reference to each value.
    ///
    /// A tuple counts 56 bytes, and 16 for each of its values.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when a value refers to no live object, and
    /// [`Error::OutOfMemory`] when there are more than 2^31 values, the system refuses an
    /// allocation, or the arena of lists and tuples already holds `u32::MAX` of them.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// // Two tuples built apart with equal values are one key in a table.
    /// let (first, second) = (
    ///     heap.create_tuple(&[Value::Integer(1), Value::Nil])?,
    ///     heap.create_tuple(&[Value::Float(1.0), Value::Nil])?,
    /// );
    /// let table = heap.create_table(0, 0)?;
    /// if let Value::Table(table) = table {
    ///     heap.table_set(table, first, Value::Integer(10))?;
    ///     assert_eq!(heap.table_get(table, second)?, Value::Integer(10));
    ///     heap.table_set(table, second, Value::Integer(20))?;
    ///     assert_eq!(heap.table_entries(table)?, 1);
    /// }
    /// for value in [first, second, table] {
    ///     heap.release(value)?;
    /// }
    /// // Dropping a tuple the table still held made it a candidate for the loop collector, whose
    /// // list a collection frees.
    /// heap.collect()?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_tuple(&mut self, values: &[Value]) -> Result<Value, Error> {
        self.new_sequence(values.len(), |_, index| values[index], Value::Tuple)
    }

    /// Returns the values of the list or the tuple `sequence` names, in order.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `sequence` names no live list or tuple.
    pub fn elements(&self, sequence: Handle) -> Result<&[Value], Error> {
        self.sequences
            .get(sequence)
            .map(|sequence| sequence.values.as_slice())
    }

    /// Returns the value of the list or the tuple `sequence`, whose type `name` names, at `index`,
    /// a number, without a counted reference of its own.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IndexOutOfRange`] for an integer outside `-#c` to `#c - 1`,
    /// [`Error::NoIntegerRepresentation`] for a float without an integer value, and
    /// [`Error::StaleHandle`] when `sequence` names no live list or tuple.
    pub(crate) fn element(
        &self,
        sequence: Handle,
        name: &'static str,
        index: Value,
    ) -> Result<Value, Error> {
        integer_index(index).and_then(|index| {
            self.elements(sequence).and_then(|values| {
                position(index, values.len(), name).map(|position| values[position])
            })
        })
    }

    /// Sets the value of the list `list` at `index`, a number, to `value`, as `xs[i] = v` does. The
    /// list counts its own reference to `value`, and drops the one to the value it replaces.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Heap::element`], and [`Error::StaleHandle`] when `value` refers to no
    /// live object. The list is unchanged after an error.
    pub(crate) fn list_store(
        &mut self,
        list: Handle,
        index: Value,
        value: Value,
    ) -> Result<(), Error> {
        integer_index(index)
            .and_then(|index| {
                self.elements(list)
                    .and_then(|values| position(index, values.len(), "list"))
            })
            .and_then(|position| self.increment(value).map(|()| position))
            .and_then(|position| {
                self.sequences
                    .get_mut(list)
                    .map(|sequence| mem::replace(&mut sequence.values[position], value))
            })
            .and_then(|old| self.release(old))
    }

    /// Returns a tuple of the values of the list `list` names, as `TUPLE` makes one from the list a
    /// tuple literal built. A list that only the caller holds gives its buffer, with its charge, to
    /// the tuple; any other is copied.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `list` names no live list, and [`Error::OutOfMemory`]
    /// when an allocation is refused. The list is unchanged after an error.
    pub(crate) fn tuple_of_list(&mut self, list: Handle) -> Result<Value, Error> {
        self.sequences.count(list).and_then(|count| {
            if count > 1 {
                let len = self.len_of(list);
                self.new_sequence(len, |heap, index| heap.value_at(list, index), Value::Tuple)
            } else {
                self.with_room(|heap| heap.sequences.insert(Sequence::default(), &mut heap.meter))
                    .and_then(|tuple| {
                        let values = self
                            .sequences
                            .get_mut(list)
                            .map(|sequence| mem::take(&mut sequence.values))
                            .unwrap_or_default();
                        self.sequences.get_mut(tuple).map(|sequence| {
                            sequence.values = values;
                            sequence.tuple = true;
                            Value::Tuple(tuple)
                        })
                    })
            }
        })
    }

    /// Returns `a + b` for two lists or two tuples: a new one of the same type with the values of
    /// `a`, then those of `b`. Each value of the result counts one work unit (the VM spec's "Lists,
    /// tuples, and sets").
    ///
    /// # Errors
    ///
    /// Returns [`Error::InstructionLimit`] when its work units would pass the instruction limit,
    /// [`Error::MemoryLimit`] when the result would pass the memory limit after a loop collection,
    /// and [`Error::OutOfMemory`] when the result would hold more than 2^31 values or an
    /// allocation is refused.
    pub(crate) fn concatenate(
        &mut self,
        a: Handle,
        b: Handle,
        kind: fn(Handle) -> Value,
    ) -> Result<Value, Error> {
        let (left, right) = (self.len_of(a), self.len_of(b));
        length(left.checked_add(right)).and_then(|count| {
            self.spend(count).and_then(|()| {
                self.new_sequence(
                    count,
                    |heap, index| match index.checked_sub(left) {
                        None => heap.value_at(a, index),
                        Some(index) => heap.value_at(b, index),
                    },
                    kind,
                )
            })
        })
    }

    /// Returns `sequence * times` for a list or a tuple: a new one of the same type with the values
    /// of `sequence` `times` times over, or none for a count of 0 or less. `times` is an integer or
    /// a float with an integer value. Each value of the result counts one work unit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoIntegerRepresentation`] for a float count without an integer value,
    /// [`Error::InstructionLimit`] when its work units would pass the instruction limit,
    /// [`Error::MemoryLimit`] when the result would pass the memory limit after a loop collection,
    /// and [`Error::OutOfMemory`] when the result would hold more than 2^31 values or an allocation
    /// is refused.
    pub(crate) fn repeat(
        &mut self,
        sequence: Handle,
        times: Value,
        kind: fn(Handle) -> Value,
    ) -> Result<Value, Error> {
        let len = self.len_of(sequence);
        integer_index(times)
            .and_then(|times| {
                let times = usize::try_from(times.max(0)).unwrap_or(usize::MAX);
                length(len.checked_mul(times))
            })
            .and_then(|count| {
                self.spend(count).and_then(|()| {
                    self.new_sequence(
                        count,
                        |heap, index| heap.value_at(sequence, index % len),
                        kind,
                    )
                })
            })
    }

    /// Checks that `key` can be a table key or a set member: a list or a set can't, nor a tuple that
    /// holds one at any depth. For a tuple, it works out the hash of its values, and of each tuple
    /// in them, which each keeps.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unhashable`] naming the list or the set found, [`Error::CStackOverflow`]
    /// for a tuple with more than 200 levels of tuples, and [`Error::OutOfMemory`] when an
    /// allocation is refused.
    pub(crate) fn hashable(&mut self, key: Value) -> Result<(), Error> {
        match key {
            Value::List(_) | Value::Set(_) => Err(Error::Unhashable(key.type_name())),
            Value::Tuple(tuple) => self.hash_tuple(tuple, 1).map(drop),
            _ => Ok(()),
        }
    }

    /// Returns the hash of the tuple `tuple`'s values and its depth, working them out the first
    /// time, from the hash of each value in turn, as [`element_word`] gives it. `level` is how many
    /// tuples contain this one in the hash being worked out, which [`MAX_DEPTH`] bounds, so the
    /// recursion goes no deeper.
    fn hash_tuple(&mut self, tuple: Handle, level: usize) -> Result<(u64, u8), Error> {
        match self.sequences.get(tuple).map_or(None, Sequence::hashed) {
            Some(found) => Ok(found),
            None if level > MAX_DEPTH => Err(Error::CStackOverflow),
            None => self.work_out_hash(tuple, level),
        }
    }

    /// Works out the hash of the tuple `tuple`, which has none yet, at `level`, as
    /// [`Heap::hash_tuple`] describes, and keeps it in the tuple.
    fn work_out_hash(&mut self, tuple: Handle, level: usize) -> Result<(u64, u8), Error> {
        let len = self.len_of(tuple);
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len.saturating_mul(9))
            .map_err(Error::from)
            .and_then(|()| {
                let mut depth = 1;
                let mut found = Ok(());
                for index in 0..len {
                    let value = self.value_at(tuple, index);
                    found = found.and_then(|()| match value {
                        Value::List(_) | Value::Set(_) => Err(Error::Unhashable(value.type_name())),
                        Value::Tuple(inner) => {
                            self.hash_tuple(inner, level + 1).map(|(_, inner)| {
                                depth = depth.max(usize::from(inner) + 1);
                            })
                        }
                        _ => Ok(()),
                    });
                    let (tag, word) =
                        element_word(value, &self.sequences, &mut self.strings, self.key);
                    bytes.push(tag);
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
                // A depth of 0 means the hash isn't worked out, and a tuple's depth is at least 1.
                found.and_then(|()| {
                    u8::try_from(depth)
                        .ok()
                        .filter(|&depth| usize::from(depth) <= MAX_DEPTH)
                        .ok_or(Error::CStackOverflow)
                })
            })
            .and_then(|depth| {
                let hash = self.key.hash(&bytes);
                self.sequences.get_mut(tuple).map(|sequence| {
                    sequence.hash = hash;
                    sequence.depth = depth;
                    (hash, depth)
                })
            })
    }

    /// Returns a new, empty set, as a counted reference that the caller owns, with room for
    /// `capacity` members (ADR-0025: lists, tuples, and sets beside tables).
    ///
    /// A set keeps its members as a table keeps its keys, and counts what a table counts: 104
    /// bytes, 16 for each slot of an array part, and 40 for each node of a hash part, whose number
    /// of nodes is the power of two at or above `capacity`, or 0 for 0.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] when `capacity` is more than 2^30, and
    /// [`Error::OutOfMemory`] when the system refuses an allocation, or the arena of sets already
    /// holds `u32::MAX` sets.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// let set = heap.create_set(2)?;
    /// let pair = heap.create_tuple(&[Value::Integer(0), Value::Integer(0)])?;
    /// if let Value::Set(handle) = set {
    ///     heap.set_add(handle, pair)?;
    ///     heap.set_add(handle, Value::Integer(7))?;
    ///     heap.set_add(handle, Value::Float(7.0))?;
    ///     assert_eq!(heap.set_len(handle)?, 2);
    ///     assert!(heap.set_contains(handle, pair)?);
    /// }
    /// heap.release(pair)?;
    /// heap.release(set)?;
    /// // Dropping the tuple while the set held it made it a candidate for the loop collector,
    /// // whose list a collection frees.
    /// heap.collect()?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_set(&mut self, capacity: usize) -> Result<Value, Error> {
        self.new_set(capacity).map(Value::Set)
    }

    /// Returns the handle of a new, empty set with room for `capacity` members, as
    /// [`Heap::create_set`] makes it.
    fn new_set(&mut self, capacity: usize) -> Result<Handle, Error> {
        Sizes::new(0, capacity).and_then(|sizes| {
            self.with_room(|heap| {
                heap.meter
                    .admit(Table::CHARGE.saturating_add(sizes.charge()))
                    .and_then(|()| Table::new(sizes))
                    .and_then(|members| heap.sets.insert(members, &mut heap.meter))
                    .inspect(|_| heap.meter.charge(sizes.charge()))
            })
        })
    }

    /// Runs `operation` on the members of the set `set` names, with what a table needs from the
    /// heap.
    fn with_set<R>(
        &mut self,
        set: Handle,
        operation: impl FnOnce(&mut Table, &mut Context<'_>, &mut Meter) -> R,
    ) -> Result<R, Error> {
        let mut cx = Context {
            strings: &mut self.strings,
            sequences: &self.sequences,
            key: self.key,
            border: self.border,
            work: &mut self.work,
            live: None,
            dropped: Vec::new(),
        };
        self.sets
            .get_mut(set)
            .map(|members| operation(members, &mut cx, &mut self.meter))
    }

    /// Adds `member` to the set `set` names, unless it holds an equal one already, as a table
    /// stores a key: a float with an integer value goes in as the integer, and a tuple is found by
    /// its values. The set counts its own reference to a member it adds.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IndexIsNil`] for `nil`, [`Error::IndexIsNan`] for NaN, and the errors of a
    /// key that can't be hashed: [`Error::Unhashable`] for a list or a set, or a tuple that holds
    /// one, and [`Error::CStackOverflow`] for a tuple with more than 200 levels. Returns
    /// [`Error::StaleHandle`] when `set` names no live set or `member` refers to no live object,
    /// and [`Error::OutOfMemory`] when the set can't grow. The set is unchanged after an error.
    pub fn set_add(&mut self, set: Handle, member: Value) -> Result<(), Error> {
        self.with_room(|heap| heap.add_member(set, member))
    }

    /// Adds `member` to the set `set` names, as [`Heap::set_add`] does, without a loop collection.
    fn add_member(&mut self, set: Handle, member: Value) -> Result<(), Error> {
        self.sets
            .get(set)
            .map(drop)
            .and_then(|()| self.hold(member, false))
            .and_then(|()| self.hashable(member))
            .and_then(|()| table::key(member))
            .and_then(|member| self.increment(member).map(|()| member))
            .and_then(|member| {
                let stored = self
                    .with_set(set, |members, cx, meter| {
                        members.set(member, MEMBER, cx, meter)
                    })
                    .and_then(|stored| stored);
                // The set keeps the reference only for a member it added.
                let added = stored
                    .as_ref()
                    .is_ok_and(|stored| stored.key == KeyChange::Added);
                let released = if added { Value::Nil } else { member };
                self.release(released).and(stored.map(drop))
            })
    }

    /// Returns whether the set `set` names holds a member equal to `member`, compared as a table
    /// compares keys. `nil` and NaN are never members.
    ///
    /// # Errors
    ///
    /// Returns the errors of a key that can't be hashed, as [`Heap::set_add`] does, and
    /// [`Error::StaleHandle`] when `set` names no live set.
    pub fn set_contains(&mut self, set: Handle, member: Value) -> Result<bool, Error> {
        self.sets
            .get(set)
            .map(drop)
            .and_then(|()| self.hashable(member))
            .and_then(|()| {
                self.with_set(set, |members, cx, _| members.get(member, cx) != Value::Nil)
            })
    }

    /// Returns the number of members of the set `set` names.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `set` names no live set.
    pub fn set_len(&self, set: Handle) -> Result<usize, Error> {
        self.sets.get(set).map(Table::entries)
    }

    /// Returns the member after `member` in the set `set` names, or its first for `nil`, as `next`
    /// gives a table's keys, as a counted reference that the caller owns. Returns `None` after the
    /// last. The order is the one a table with the same keys, made by the same operations, visits
    /// them in, which the hash seed fixes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidKeyToNext`] when the set doesn't hold `member`, the errors of a key
    /// that can't be hashed, as [`Heap::set_add`] gives them, and [`Error::StaleHandle`] when `set`
    /// names no live set.
    pub fn set_next(&mut self, set: Handle, member: Value) -> Result<Option<Value>, Error> {
        self.hashable(member)
            .and_then(|()| {
                self.with_set(set, |members, cx, _| members.next(member, cx))
                    .and_then(|next| next)
            })
            .and_then(|next| match next {
                Some((member, _)) => self.increment(member).map(|()| Some(member)),
                None => Ok(None),
            })
    }

    /// Returns the members of the set `set` names, without counted references of their own, in
    /// the order `next` visits them: none for a handle that names no set, which no caller passes.
    fn members(&self, set: Handle) -> Result<Vec<Value>, Error> {
        let members = self.sets.get(set).ok();
        let mut list = Vec::new();
        list.try_reserve_exact(members.map_or(0, Table::entries))
            .map_err(Error::from)
            .map(|()| {
                list.extend(members.into_iter().flat_map(Table::keys));
                list
            })
    }

    /// Removes the member equal to `member` from the set `set` names, compared as [`Heap::set_add`]
    /// compares them, and returns whether the set held one. `nil` and NaN are never members, so
    /// removing either returns `false`. The set drops its reference to the member it removes.
    ///
    /// # Errors
    ///
    /// Returns the errors of a key that can't be hashed, as [`Heap::set_add`] does, and
    /// [`Error::StaleHandle`] when `set` names no live set.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// let set = heap.create_set(1)?;
    /// if let Value::Set(handle) = set {
    ///     heap.set_add(handle, Value::Integer(7))?;
    ///     assert!(heap.set_remove(handle, Value::Float(7.0))?);
    ///     assert!(!heap.set_remove(handle, Value::Integer(7))?);
    ///     assert!(!heap.set_remove(handle, Value::Nil)?);
    ///     assert_eq!(heap.set_len(handle)?, 0);
    /// }
    /// heap.release(set)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_remove(&mut self, set: Handle, member: Value) -> Result<bool, Error> {
        self.sets.get(set).map(drop)?;
        self.hashable(member)?;
        let Ok(member) = table::key(member) else {
            return Ok(false);
        };
        self.with_set(set, |members, cx, meter| {
            members.set(member, Value::Nil, cx, meter)
        })
        .and_then(|stored| stored)
        .and_then(|removed| {
            let held = match removed.key {
                KeyChange::Dropped(held) => held,
                KeyChange::Same | KeyChange::Added => Value::Nil,
            };
            self.release(held).map(|()| removed.old != Value::Nil)
        })
    }

    /// Removes every member of the set `set` names, and frees its parts, as Python's `set.clear`
    /// does. Each member is released after the set no longer holds it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `set` names no live set, or a member refers to no live
    /// object; every other member is still released.
    pub fn set_clear(&mut self, set: Handle) -> Result<(), Error> {
        Sizes::new(0, 0)
            .and_then(Table::new)
            .and_then(|empty| {
                self.sets
                    .get_mut(set)
                    .map(|members| mem::replace(members, empty))
            })
            .and_then(|old| {
                self.meter.refund(old.parts_charge());
                old.into_references()
                    .map(|member| self.release(member))
                    .fold(Ok(()), Result::and)
            })
    }

    /// Returns whether every member of the set `a` is a member of `b`, as Python's `issubset`
    /// does, and as `a <= b` is. Each member of `a` looked up counts one work unit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InstructionLimit`] when its work units would pass the instruction limit,
    /// [`Error::OutOfMemory`] when an allocation is refused, and [`Error::StaleHandle`] when `a` or
    /// `b` names no live set.
    pub fn set_is_subset(&mut self, a: Handle, b: Handle) -> Result<bool, Error> {
        self.sets
            .get(a)
            .and(self.sets.get(b))
            .map(drop)
            .and_then(|()| self.subset(a, b, false))
    }

    /// Returns whether every member of the set `a` is a member of `b`, and `b` has more members
    /// when `proper` is set: `a <= b`, or `a < b`. Each member of `a` looked up counts one work
    /// unit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InstructionLimit`] when its work units would pass the instruction limit,
    /// and [`Error::OutOfMemory`] when an allocation is refused.
    pub(crate) fn subset(&mut self, a: Handle, b: Handle, proper: bool) -> Result<bool, Error> {
        let (left, right) = (self.set_len(a).unwrap_or(0), self.set_len(b).unwrap_or(0));
        if left > right || proper && left == right {
            return Ok(false);
        }
        self.members(a).and_then(|members| {
            self.spend(members.len()).and_then(|()| {
                self.with_set(b, |set, cx, _| {
                    members
                        .iter()
                        .all(|&member| set.get(member, cx) != Value::Nil)
                })
            })
        })
    }

    /// Returns whether the sets `a` and `b` have the same members: `a == b`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Heap::subset`].
    pub(crate) fn sets_equal(&mut self, a: Handle, b: Handle) -> Result<bool, Error> {
        if self.set_len(a).unwrap_or(0) == self.set_len(b).unwrap_or(0) {
            self.subset(a, b, false)
        } else {
            Ok(false)
        }
    }

    /// Returns a new set of the members `op` takes from the sets `a` and `b`, as a counted
    /// reference that the caller owns, as `a | b`, `a & b`, `a - b`, and `a ^ b` give it: the
    /// members of `a` that it keeps, in `a`'s order, then those of `b`. Each member of either set
    /// looked at counts one work unit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InstructionLimit`] when its work units would pass the instruction limit,
    /// [`Error::MemoryLimit`] when the new set would pass the memory limit after a loop
    /// collection, [`Error::OutOfMemory`] or [`Error::TableOverflow`] when the new set can't hold
    /// them, and [`Error::StaleHandle`] when `a` or `b` names no live set.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, SetOp, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(4);
    /// let (a, b) = (heap.create_set(2)?, heap.create_set(2)?);
    /// if let (Value::Set(a), Value::Set(b)) = (a, b) {
    ///     for (set, member) in [(a, 1), (a, 2), (b, 2), (b, 3)] {
    ///         heap.set_add(set, Value::Integer(member))?;
    ///     }
    ///     let both = heap.set_operation(SetOp::Intersection, a, b)?;
    ///     if let Value::Set(both) = both {
    ///         assert_eq!(heap.set_len(both)?, 1);
    ///         assert!(heap.set_contains(both, Value::Integer(2))?);
    ///     }
    ///     heap.release(both)?;
    /// }
    /// heap.release(a)?;
    /// heap.release(b)?;
    /// assert_eq!(heap.bytes(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_operation(&mut self, op: SetOp, a: Handle, b: Handle) -> Result<Value, Error> {
        self.sets.get(a).and(self.sets.get(b)).map(drop)?;
        // Whether to keep a member of `a` and a member of `b`, given whether the other set holds it.
        let (from_a, from_b): (Keep, Keep) = match op {
            SetOp::Union => (|_| true, |found| !found),
            SetOp::Intersection => (|found| found, |_| false),
            SetOp::Difference => (|found| !found, |_| false),
            SetOp::SymmetricDifference => (|found| !found, |found| !found),
        };
        let mut kept = Vec::new();
        self.members(a)
            .and_then(|left| self.members(b).map(|right| (left, right)))
            .and_then(|(left, right)| {
                let count = left.len().saturating_add(right.len());
                self.spend(count)
                    .and_then(|()| kept.try_reserve_exact(count).map_err(Error::from))
                    .map(|()| (left, right))
            })
            .and_then(|(left, right)| {
                // `kept` has room for every member of both, so these pushes don't allocate.
                self.with_set(b, |set, cx, _| {
                    kept.extend(
                        left.iter()
                            .copied()
                            .filter(|&member| from_a(set.get(member, cx) != Value::Nil)),
                    );
                })
                .and_then(|()| {
                    self.with_set(a, |set, cx, _| {
                        kept.extend(
                            right
                                .iter()
                                .copied()
                                .filter(|&member| from_b(set.get(member, cx) != Value::Nil)),
                        );
                    })
                })
            })
            .and_then(|()| self.new_set(kept.len()))
            .and_then(|handle| {
                // The new set has a node for each member it takes, so no member makes it rehash.
                let mut added = Ok(());
                for &member in &kept {
                    added = added.and_then(|()| self.set_add(handle, member));
                }
                let set = Value::Set(handle);
                self.release_on_error(set, added).map(|()| set)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_is_an_integer_or_a_float_with_an_integer_value() {
        assert_eq!(integer_index(Value::Integer(-2)), Ok(-2));
        assert_eq!(integer_index(Value::Float(3.0)), Ok(3));
        assert_eq!(
            integer_index(Value::Float(0.5)),
            Err(Error::NoIntegerRepresentation)
        );
        // No caller passes a value that isn't a number.
        assert_eq!(integer_index(Value::Nil), Err(Error::InvalidCode));
    }

    #[test]
    fn a_position_counts_from_either_end_within_the_length() {
        assert_eq!(position(0, 3, "list"), Ok(0));
        assert_eq!(position(-1, 3, "list"), Ok(2));
        assert_eq!(position(-3, 3, "list"), Ok(0));
        assert_eq!(
            position(3, 3, "tuple"),
            Err(Error::IndexOutOfRange("tuple"))
        );
        assert_eq!(position(-4, 3, "list"), Err(Error::IndexOutOfRange("list")));
        assert_eq!(
            position(i64::MIN, 3, "list"),
            Err(Error::IndexOutOfRange("list"))
        );
    }

    #[test]
    fn a_sequence_s_slot_takes_no_more_than_its_charge() {
        assert!(size_of::<Option<Sequence>>() as u64 + 16 <= Sequence::CHARGE);
        assert!(size_of::<Value>() as u64 <= ELEMENT_CHARGE);
    }
}
