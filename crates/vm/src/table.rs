//! Tables: an array part for the integer keys 0 to n − 1, a hash part for every other key, a count
//! of entries, the length operator `#`, and `next`. It is a module of its own because a table's
//! sizes and the nodes it fills follow PUC-Rio Lua 5.5.1's `ltable.c` rule by rule, so that `#`
//! gives the border PUC-Rio gives for the same table with every integer key one higher (the VM
//! spec's "Tables"), and that takes more code than the rest of the heap.
//!
//! The rules ported from PUC-Rio work in *Lua indices*: an integer key plus one, which is the key
//! the same entry has in the twin's table. The array part holds the Lua indices 1 to its length,
//! as PUC-Rio's does.
//!
//! The hash part keeps its entries in its own array of nodes, as PUC-Rio's does: a key goes in its
//! main position, the node its hash picks, and keys that share a main position form a chain
//! through the nodes, linked by index. A key whose main position holds another chain's key takes
//! that node, and the other key moves to a free node (Brent's variation). The part fills every
//! node before it grows, so it grows at the same insertions as PUC-Rio's.
//!
//! A table also holds its metatable and its weak mode, which `setmetatable` reads from the
//! metatable's `__mode` (ADR-0048: `__mode` takes effect at `setmetatable`). A weak table holds no
//! count on the objects of its weak keys or values, so an entry whose weak object was freed is
//! *dead*: every operation treats it as absent, and a rehash removes it, as PUC-Rio's collector
//! clears it.

use std::mem;
use std::num::NonZeroU32;

use crate::arena::Arena;
use crate::collection::{self, Sequence};
use crate::hash::Key;
use crate::heap::Live;
use crate::meter::Meter;
use crate::string::Strings;
use crate::work::Work;
use crate::{Error, Handle, Object, Value};

/// The most slots an array part holds, 2^31: PUC-Rio's `MAXASIZE` on a 64-bit target, and the same
/// here on every target, so that the same keys go to the array part everywhere.
const MAX_ARRAY: usize = 1 << 31;

/// The most bits in the number of a hash part's nodes, so at most 2^30 nodes: PUC-Rio's
/// `MAXHBITS`.
const MAX_NODE_BITS: u32 = 30;

/// The largest integer, `LUA_MAXINTEGER`, the largest Lua index a border can be.
const MAX_INTEGER: u64 = u64::MAX >> 1;

/// How many slots `#` looks at on either side of its hint before it searches, as PUC-Rio's
/// `maxvicinity`.
const VICINITY: usize = 4;

/// The bytes each slot of an array part counts: the size of a [`Value`].
const SLOT_CHARGE: u64 = 16;

/// The bytes each node of a hash part counts: two values and the link to the next node.
const NODE_CHARGE: u64 = 40;

/// A free node: no key, no value, and no next node.
const FREE: Node = Node {
    key: Value::Nil,
    value: Value::Nil,
    next: None,
};

/// A table: an array part for the integer keys 0 to n − 1 and a hash part for the rest.
#[derive(Debug, Default)]
pub(crate) struct Table {
    /// The values of the integer keys 0 to its length − 1, `nil` where a key has no value.
    array: Vec<Value>,
    /// The other keys.
    hash: Part,
    /// The Lua index where `#` starts to look for a border: PUC-Rio's `lenhint`.
    hint: usize,
    /// The entries whose value isn't `nil`, in both parts, dead ones included (ADR-0025: Python's
    /// truth).
    entries: usize,
    /// The metatable, a counted reference, and the weak mode it gave the table.
    meta: Option<Meta>,
}

impl Object for Table {
    /// The slot that holds a table takes 104 bytes on a 64-bit target, and fewer on a 32-bit one.
    /// Its array part and hash part count on top of this.
    const CHARGE: u64 = 104;
}

/// A table's metatable, and the weak mode its `__mode` gave the table when `setmetatable` set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Meta {
    /// The metatable.
    pub(crate) table: Handle,
    /// Which parts of the table's entries it holds weakly.
    pub(crate) mode: Mode,
}

/// Which parts of its entries a table holds weakly: none, the keys, the values, or both, as a
/// metatable's `__mode` holding `k`, `v`, or both says (§2.5.4 of the Lua 5.5 manual).
///
/// A weak table holds no counted reference to the object a weak key or value names, so the
/// object is freed when nothing else holds it, and the entry is dead from then on. Strings,
/// numbers, and booleans are never weak, as in Lua: a weak table counts them as any table does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Every reference is counted.
    #[default]
    Strong,
    /// The keys are weak.
    Keys,
    /// The values are weak.
    Values,
    /// The keys and the values are weak.
    Both,
}

impl Mode {
    /// Returns the mode that the bytes of a `__mode` string give: weak keys for a `k` among them,
    /// and weak values for a `v`.
    pub(crate) fn of(bytes: &[u8]) -> Self {
        match (bytes.contains(&b'k'), bytes.contains(&b'v')) {
            (false, false) => Self::Strong,
            (true, false) => Self::Keys,
            (false, true) => Self::Values,
            (true, true) => Self::Both,
        }
    }

    /// Returns whether a table of this mode holds a counted reference to `key`, as an entry's key.
    pub(crate) const fn counts_key(self, key: Value) -> bool {
        !(matches!(self, Self::Keys | Self::Both) && collectable(key))
    }

    /// Returns whether a table of this mode holds a counted reference to `value`, as an entry's
    /// value.
    pub(crate) const fn counts_value(self, value: Value) -> bool {
        !(matches!(self, Self::Values | Self::Both) && collectable(value))
    }
}

/// Returns whether `value` names an object that a weak table holds weakly: a table, a list, a set,
/// a function, a userdata, or a thread. A string is a value, not an object, for a weak table, as in
/// Lua, and so is a tuple, which a table finds by its value: a node must read its key's hash for as
/// long as it holds the key, which a freed tuple no longer has (ADR-0050).
pub(crate) const fn collectable(value: Value) -> bool {
    matches!(
        value,
        Value::Table(_)
            | Value::List(_)
            | Value::Set(_)
            | Value::Function(_)
            | Value::Native(_)
            | Value::Userdata(_)
            | Value::Thread(_)
    )
}

/// What a store changed in the references a table holds, for the heap to settle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stored {
    /// The value the entry held before, which the table no longer holds.
    pub(crate) old: Value,
    /// What happened to the entry's key.
    pub(crate) key: KeyChange,
}

/// What a store did to the reference a table holds to an entry's key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum KeyChange {
    /// The table holds the key as it did before: still, or not at all.
    Same,
    /// The table holds the key, and didn't before: a new entry, or a deleted one set again.
    Added,
    /// The entry was deleted, and the table no longer holds the key its node keeps, this one.
    Dropped(Value),
}

/// What a table needs from the rest of its heap: the strings, to hash and compare string keys; the
/// lists and tuples, to compare tuple keys by value, with the hash each tuple key keeps; the hash
/// key, for reference keys; the bits `#` searches a hash part with; and the count of work units, to
/// which each probe step past the first adds one (ADR-0020: probe steps bounded), as does each pair
/// of elements a comparison of tuple keys looks at.
///
/// For a weak table, `live` tells whether a weak key or value still names a live object, and
/// `dropped` collects the counted references of the dead entries an operation removes, which the
/// heap then releases.
pub(crate) struct Context<'a> {
    pub(crate) strings: &'a mut Strings,
    pub(crate) sequences: &'a Arena<Sequence>,
    pub(crate) key: Key,
    pub(crate) border: u32,
    pub(crate) work: &'a mut Work,
    pub(crate) live: Option<Live<'a>>,
    pub(crate) dropped: Vec<Value>,
}

impl Context<'_> {
    /// Returns the main position of `key` among `size` nodes, a power of two. A number or a
    /// boolean has PUC-Rio's, with an integer key at the position PUC-Rio gives its Lua index, so
    /// that a table of numbers and booleans fills the nodes its twin's does. A string has the low
    /// bits of its hash, a tuple those of the hash of its values, which the heap worked out before
    /// the tuple became a key, and a table or a function those of its handle's hash, all under the
    /// heap's seed.
    fn main_position(&mut self, key: Value, size: usize) -> usize {
        let mask = size - 1;
        match key {
            Value::Integer(integer) => modulo(integer.cast_unsigned().wrapping_add(1), size),
            Value::Float(number) => modulo(u64::from(float_hash(number)), size),
            // `nil` is never a key; it shares `false`'s position so that the match needs no arm
            // of its own. So does the mark of an unassigned local, which only code that breaks
            // the bytecode's rules can make a key of.
            Value::Nil | Value::Boolean(false) | Value::Unassigned => 0,
            Value::Boolean(true) => 1 & mask,
            // A handle that names no live string, which only a bug in Lunaferra makes, hashes as 0.
            Value::String(handle) => {
                low_bits(self.strings.hash(handle, self.key).unwrap_or(0), mask)
            }
            // A tuple that names no live tuple, or has no hash yet, which only a bug in Lunaferra
            // makes, hashes as 0.
            Value::Tuple(handle) => low_bits(
                self.sequences
                    .get(handle)
                    .ok()
                    .and_then(|tuple| tuple.hashed())
                    .map_or(0, |(hash, _)| hash),
                mask,
            ),
            // A list or a set is never a key: the heap refuses one first. They hash by handle so
            // that the match needs no arm of its own.
            Value::Table(handle)
            | Value::List(handle)
            | Value::Set(handle)
            | Value::Function(handle)
            | Value::Native(handle)
            | Value::Userdata(handle)
            | Value::Thread(handle) => low_bits(self.key.hash_handle(handle), mask),
        }
    }

    /// Returns whether `node` holds `key`: the same value, or, while the entry isn't deleted, a
    /// long string with the same bytes or a tuple with equal values. A deleted entry's key holds no
    /// reference, so its object may be gone, and it matches only the same value, as PUC-Rio's dead
    /// keys do.
    fn has_key(&mut self, node: &Node, key: Value) -> bool {
        node.key == key
            || node.value != Value::Nil
                && match (node.key, key) {
                    (Value::String(held), Value::String(wanted)) => {
                        self.strings.equal(held, wanted).unwrap_or(false)
                    }
                    (Value::Tuple(held), Value::Tuple(wanted)) => collection::tuples_equal(
                        self.sequences,
                        self.strings,
                        self.work,
                        held,
                        wanted,
                    ),
                    _ => false,
                }
    }
}

/// A node of a hash part: a key, its value, and the next node of the chain of keys whose main
/// positions are the same.
///
/// A node is free while its key is `nil`. Once it holds a key, it keeps one until the part is
/// rebuilt. Setting a value to `nil` deletes the entry but leaves its key, so that `next` can go on
/// from it, and an insertion whose main position is the node takes it over. A deleted entry's key
/// holds no counted reference.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    key: Value,
    value: Value,
    next: Option<NonZeroU32>,
}

/// A hash part: its nodes, a power of two of them or none, and where the search for a free node
/// goes on from.
#[derive(Debug, Default)]
struct Part {
    nodes: Vec<Node>,
    /// Every node from here to the end holds a key, so the search for a free node starts below.
    last_free: usize,
}

/// The sizes of a table's two parts, worked out and checked against their limits before either is
/// allocated, so that the meter can admit their charge first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sizes {
    array: usize,
    nodes: usize,
}

impl Sizes {
    /// Returns the sizes of an array part of `array` slots and a hash part with room for `keys`
    /// keys: the next power of two of nodes, or none for 0, as PUC-Rio's `setnodevector` makes it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] for more than 2^31 slots or 2^30 nodes, as PUC-Rio's
    /// `luaH_resize` does.
    pub(crate) fn new(array: usize, keys: usize) -> Result<Self, Error> {
        let nodes = if keys == 0 {
            0
        } else {
            let bits = ceil_log2(keys);
            if bits > MAX_NODE_BITS {
                return Err(Error::TableOverflow);
            }
            1 << bits
        };
        if array > MAX_ARRAY {
            return Err(Error::TableOverflow);
        }
        Ok(Self { array, nodes })
    }

    /// Returns the bytes the parts count: 16 for each slot of the array part, and 40 for each
    /// node of the hash part.
    pub(crate) fn charge(self) -> u64 {
        charge(self.array, SLOT_CHARGE).saturating_add(charge(self.nodes, NODE_CHARGE))
    }

    /// Allocates the parts, the array part's slots and the hash part's nodes all free.
    fn parts(self) -> Result<(Part, Vec<Value>), Error> {
        Part::with_nodes(self.nodes).and_then(|part| slots(self.array).map(|slots| (part, slots)))
    }
}

impl Part {
    /// Returns a part of `size` free nodes, a power of two or 0.
    fn with_nodes(size: usize) -> Result<Self, Error> {
        if size == 0 {
            return Ok(Self::default());
        }
        let mut nodes = Vec::new();
        nodes
            .try_reserve_exact(size)
            .map_err(Error::from)
            .map(|()| {
                nodes.resize(size, FREE);
                Self {
                    nodes,
                    last_free: size,
                }
            })
    }

    /// Returns the index of the node that holds `key`, walking the chain from the key's main
    /// position, as PUC-Rio's `getgeneric` does. Each link it follows counts one work unit.
    fn find(&self, key: Value, cx: &mut Context<'_>) -> Option<usize> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut index = cx.main_position(key, self.nodes.len());
        loop {
            let node = &self.nodes[index];
            if cx.has_key(node, key) {
                return Some(index);
            }
            index = index_of(node.next?);
            cx.work.step();
        }
    }

    /// Returns the value of `key`, `nil` when the part doesn't hold it.
    fn get(&self, key: Value, cx: &mut Context<'_>) -> Value {
        self.find(key, cx)
            .map_or(Value::Nil, |index| self.nodes[index].value)
    }

    /// Puts `key` and `value` in the part, which doesn't hold `key`, as PUC-Rio's `insertkey`
    /// does. Returns `false`, changing no node, when the key's main position holds an entry and
    /// no node is free.
    ///
    /// Each node the search for a free node examines counts one work unit, and so does each link
    /// followed to the node before a moved one.
    fn insert(&mut self, key: Value, value: Value, cx: &mut Context<'_>) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let size = self.nodes.len();
        let mut position = cx.main_position(key, size);
        if self.nodes[position].value != Value::Nil {
            let Some(free) = self.free_node(cx.work) else {
                return false;
            };
            let colliding = cx.main_position(self.nodes[position].key, size);
            if colliding == position {
                // The key there is in its own main position: the new key goes in the free node,
                // second in the chain.
                self.nodes[free].next = self.nodes[position].next;
                self.nodes[position].next = link_to(free);
                position = free;
            } else {
                // The key there belongs to another chain: it moves to the free node, and the new
                // key takes its main position.
                let mut previous = colliding;
                while self.nodes[previous].next != link_to(position) {
                    previous = self.nodes[previous].next.map_or(position, index_of);
                    cx.work.step();
                }
                self.nodes[previous].next = link_to(free);
                self.nodes[free] = self.nodes[position];
                self.nodes[position].next = None;
            }
        }
        self.nodes[position].key = key;
        self.nodes[position].value = value;
        true
    }

    /// Returns a free node, searching down from `last_free`, as PUC-Rio's `getfreepos` does. A
    /// node never becomes free again until the part is rebuilt, so no free node is ever left past
    /// `last_free`. Each node it examines counts one work unit.
    fn free_node(&mut self, work: &mut Work) -> Option<usize> {
        while self.last_free > 0 {
            self.last_free -= 1;
            work.step();
            if self.nodes[self.last_free].key == Value::Nil {
                return Some(self.last_free);
            }
        }
        None
    }

    /// Counts the part's entries in `counts`, as PUC-Rio's `numusehash` does. A part with no
    /// nodes counts as holding a deleted entry, as PUC-Rio's dummy node does.
    fn count(&self, counts: &mut Counts) {
        counts.deleted |= self.nodes.is_empty();
        for node in &self.nodes {
            if node.value == Value::Nil {
                counts.deleted = true;
            } else {
                counts.total += 1;
                if let Value::Integer(integer) = node.key {
                    counts.count_integer(integer);
                }
            }
        }
    }
}

/// The counts a rehash makes of a table's keys, as PUC-Rio's `Counters`.
#[derive(Debug)]
struct Counts {
    /// The keys, the one being added included.
    total: usize,
    /// The keys that are array indices, Lua indices from 1 to `MAX_ARRAY`; after
    /// [`Counts::array_size`], the ones that go to the array part.
    indices: usize,
    /// Whether the hash part holds a deleted entry.
    deleted: bool,
    /// For each i from 1, the array indices from 2^(i − 1) + 1 to 2^i, and for 0, the index 1.
    slices: [usize; 32],
}

impl Counts {
    /// Counts `integer` among the array indices, if its Lua index is one.
    fn count_integer(&mut self, integer: i64) {
        if let Some(index) = array_index(integer) {
            self.slices[slice_of(index)] += 1;
            self.indices += 1;
        }
    }

    /// Returns the size of the array part that holds the most array indices while at least a
    /// third of its slots hold one, as PUC-Rio's `computesizes` does, and leaves in `indices` the
    /// number that will go there.
    fn array_size(&mut self) -> usize {
        let (mut below, mut chosen, mut size) = (0, 0, 0);
        for (bits, &count) in self.slices.iter().enumerate() {
            let candidate = 1 << bits;
            if !worth(candidate, self.indices) {
                break;
            }
            below += count;
            if count > 0 && worth(candidate, below) {
                size = candidate;
                chosen = below;
            }
        }
        self.indices = chosen;
        size
    }
}

impl Table {
    /// Returns a table with parts of `sizes`, as PUC-Rio's `luaH_new` and `luaH_resize` make it
    /// for a constructor.
    pub(crate) fn new(sizes: Sizes) -> Result<Self, Error> {
        sizes.parts().map(|(part, slots)| Self {
            hint: slots.len() / 2,
            array: slots,
            hash: part,
            entries: 0,
            meta: None,
        })
    }

    /// Returns the metatable and the weak mode it gave the table, if the table has a metatable.
    pub(crate) const fn meta(&self) -> Option<Meta> {
        self.meta
    }

    /// Returns which parts of its entries the table holds weakly.
    pub(crate) fn mode(&self) -> Mode {
        self.meta.map_or(Mode::Strong, |meta| meta.mode)
    }

    /// Gives the table `meta` as its metatable and weak mode, and returns the ones it had. The
    /// caller counts the references to the metatables, and calls [`Table::reweigh`] first when
    /// the mode changes.
    pub(crate) const fn set_meta(&mut self, meta: Option<Meta>) -> Option<Meta> {
        mem::replace(&mut self.meta, meta)
    }

    /// Returns whether the entry of `key` and `value` is dead: a weak key or a weak value of it
    /// names an object that `live` says has been freed. Without `live`, no entry is dead.
    fn is_dead(&self, key: Value, value: Value, live: Option<&Live<'_>>) -> bool {
        let mode = self.mode();
        live.is_some_and(|live| {
            (!mode.counts_key(key) && !live.holds(key))
                || (!mode.counts_value(value) && !live.holds(value))
        })
    }

    /// Returns whether the entry of `key` holds a value: one that isn't `nil` and isn't dead.
    fn is_present(&self, key: Value, value: Value, live: Option<&Live<'_>>) -> bool {
        value != Value::Nil && !self.is_dead(key, value, live)
    }

    /// Returns the number of entries that hold a value and aren't dead.
    pub(crate) fn live_entries(&self, live: &Live<'_>) -> usize {
        let array = self
            .array
            .iter()
            .enumerate()
            .filter(|&(slot, &value)| self.is_present(integer_key(slot), value, Some(live)))
            .count();
        let nodes = self
            .hash
            .nodes
            .iter()
            .filter(|node| self.is_present(node.key, node.value, Some(live)))
            .count();
        array + nodes
    }

    /// Deletes every dead entry, as PUC-Rio's collector clears an entry of a weak table whose
    /// object it collected, and puts the counted references those entries held in `cx.dropped`.
    /// A deleted entry's node keeps its key, as any deleted entry's does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when `cx.dropped` can't grow, and changes nothing then.
    pub(crate) fn remove_dead(&mut self, cx: &mut Context<'_>) -> Result<(), Error> {
        let mode = self.mode();
        let end = self.array.len() + self.hash.nodes.len();
        let is_dead = |table: &Self, cx: &Context<'_>, position| {
            let (key, value) = table.entry(position);
            value != Value::Nil && table.is_dead(key, value, cx.live.as_ref())
        };
        let dead = (0..end)
            .filter(|&position| is_dead(self, cx, position))
            .count();
        cx.dropped
            .try_reserve(dead * 2)
            .map_err(Error::from)
            .map(|()| {
                for position in 0..end {
                    if !is_dead(self, cx, position) {
                        continue;
                    }
                    let (key, value) = self.entry(position);
                    match position.checked_sub(self.array.len()) {
                        None => self.array[position] = Value::Nil,
                        Some(index) => self.hash.nodes[index].value = Value::Nil,
                    }
                    self.entries -= 1;
                    // A dead object's handle holds no count, so only the live part of the entry
                    // is released, and only if the table counted it.
                    if mode.counts_key(key) {
                        cx.dropped.push(key);
                    }
                    if mode.counts_value(value) {
                        cx.dropped.push(value);
                    }
                }
            })
    }

    /// Returns the references that a change of the table's weak mode from its own to `to` makes
    /// it count, and those it makes it stop counting, after deleting its dead entries into
    /// `cx.dropped`. The caller increments the first and decrements the second.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when a list can't grow.
    pub(crate) fn reweigh(
        &mut self,
        to: Mode,
        cx: &mut Context<'_>,
    ) -> Result<(Vec<Value>, Vec<Value>), Error> {
        let from = self.mode();
        self.remove_dead(cx).and_then(|()| {
            // The parts of the entries whose counting goes from `before` to `after`.
            let changed = |before: bool, after: bool| {
                (0..self.array.len() + self.hash.nodes.len())
                    .map(|position| self.entry(position))
                    .filter(|&(_, value)| value != Value::Nil)
                    .flat_map(move |(key, value)| {
                        [
                            (key, from.counts_key(key), to.counts_key(key)),
                            (value, from.counts_value(value), to.counts_value(value)),
                        ]
                    })
                    .filter(move |&(_, was, will)| (was, will) == (before, after))
                    .map(|(part, _, _)| part)
            };
            gather(changed(false, true), changed(false, true).count()).and_then(|counted| {
                gather(changed(true, false), changed(true, false).count())
                    .map(|uncounted| (counted, uncounted))
            })
        })
    }

    /// Returns the bytes the table's parts count: 16 for each slot of its array part, and 40 for
    /// each node of its hash part.
    pub(crate) fn parts_charge(&self) -> u64 {
        charge(self.array.len(), SLOT_CHARGE)
            .saturating_add(charge(self.hash.nodes.len(), NODE_CHARGE))
    }

    /// Returns the number of entries whose value isn't `nil`.
    pub(crate) const fn entries(&self) -> usize {
        self.entries
    }

    /// Returns the values the table holds counted references to: its metatable, and the key and
    /// the value of every entry that isn't deleted, apart from the weak ones.
    pub(crate) fn into_references(self) -> impl Iterator<Item = Value> {
        let mode = self.mode();
        let metatable = self.meta.map(|meta| Value::Table(meta.table));
        let nodes = self
            .hash
            .nodes
            .into_iter()
            .filter(|node| node.value != Value::Nil)
            .flat_map(move |node| {
                [
                    (node.key, mode.counts_key(node.key)),
                    (node.value, mode.counts_value(node.value)),
                ]
            });
        let array = self
            .array
            .into_iter()
            .map(move |value| (value, mode.counts_value(value)));
        metatable.into_iter().chain(
            array
                .chain(nodes)
                .filter_map(|(part, counted)| counted.then_some(part)),
        )
    }

    /// Returns the references the table holds counted, as the loop collector sees them: its
    /// metatable, and the key and the value of every entry that isn't deleted, apart from the weak
    /// ones. A table with weak keys and strong values is an ephemeron table, whose value of an
    /// object key the collector takes as referenced by the key instead (see
    /// [`Table::ephemerons`]), so those values are left out here.
    pub(crate) fn edges(&self) -> impl Iterator<Item = Value> + Clone + '_ {
        let mode = self.mode();
        let metatable = self.meta.map(|meta| Value::Table(meta.table));
        let array = self
            .array
            .iter()
            .copied()
            .filter(move |&value| mode.counts_value(value));
        let nodes = self
            .hash
            .nodes
            .iter()
            .filter(|node| node.value != Value::Nil)
            .flat_map(move |node| {
                let by_key = mode == Mode::Keys && collectable(node.key);
                let value = mode.counts_value(node.value) && !by_key;
                [(node.key, mode.counts_key(node.key)), (node.value, value)]
            })
            .filter_map(|(part, counted)| counted.then_some(part));
        metatable.into_iter().chain(array).chain(nodes)
    }

    /// Returns the entries of an ephemeron table whose key is an object, as pairs of the key and
    /// the value, which the loop collector takes as referenced by the key, not by the table
    /// (§2.5.4 of the Lua 5.5 manual). A table of any other mode has none. An entry whose key was
    /// freed stays until the table removes it; its key matches no live object.
    pub(crate) fn ephemerons(&self) -> impl Iterator<Item = (Value, Value)> + Clone + '_ {
        let ephemeral = self.mode() == Mode::Keys;
        self.hash
            .nodes
            .iter()
            .filter(move |node| ephemeral && node.value != Value::Nil && collectable(node.key))
            .map(|node| (node.key, node.value))
    }

    /// Returns the key of every entry that holds a value, in the order `next` visits them, for a
    /// table that holds no weak part, such as a set's members.
    pub(crate) fn keys(&self) -> impl Iterator<Item = Value> + '_ {
        (0..self.array.len() + self.hash.nodes.len())
            .map(|position| self.entry(position))
            .filter(|&(_, value)| value != Value::Nil)
            .map(|(key, _)| key)
    }

    /// Returns the key and the value of every entry that holds a value and isn't dead, in the order
    /// `next` visits them.
    pub(crate) fn present<'a>(
        &'a self,
        live: &'a Live<'a>,
    ) -> impl Iterator<Item = (Value, Value)> + 'a {
        (0..self.array.len() + self.hash.nodes.len())
            .map(|position| self.entry(position))
            .filter(move |&(key, value)| self.is_present(key, value, Some(live)))
    }

    /// Returns the value of `key`, `nil` when the table has none, as PUC-Rio's `luaH_get` finds it.
    /// A float with an integer value reads the integer's entry.
    pub(crate) fn get(&self, key: Value, cx: &mut Context<'_>) -> Value {
        let value = match normal(key) {
            Value::Nil => Value::Nil,
            Value::Integer(integer) => match self.array_slot(integer) {
                Some(slot) => self.array[slot],
                None => self.hash.get(Value::Integer(integer), cx),
            },
            key => self.hash.get(key, cx),
        };
        // A key that a script holds is live, so only a weak value can make the entry dead.
        if self.is_dead(key, value, cx.live.as_ref()) {
            Value::Nil
        } else {
            value
        }
    }

    /// Sets the value of `key`, which [`key`] has checked, to `value`, as PUC-Rio's `luaH_set` and
    /// `luaH_newkey` do. A new key goes in the hash part; when the hash part is full, the table
    /// rehashes first, which may move keys between the parts.
    ///
    /// The table takes no references: it returns what it let go of, and the caller counts a
    /// reference to `value`, and one to `key` when it returns [`KeyChange::Added`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when a rehash can't allocate the new parts, or
    /// [`Error::TableOverflow`] when they would pass their limits, and the table is unchanged.
    pub(crate) fn set(
        &mut self,
        key: Value,
        value: Value,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) -> Result<Stored, Error> {
        if let Value::Integer(integer) = key
            && let Some(slot) = self.array_slot(integer)
        {
            let old = mem::replace(&mut self.array[slot], value);
            self.recount(old, value);
            return Ok(Stored {
                old,
                key: KeyChange::Same,
            });
        }
        if let Some(index) = self.hash.find(key, cx) {
            let node = &mut self.hash.nodes[index];
            let old = mem::replace(&mut node.value, value);
            let change = match (old == Value::Nil, value == Value::Nil) {
                (true, false) => KeyChange::Added,
                (false, true) => KeyChange::Dropped(node.key),
                (true, true) | (false, false) => KeyChange::Same,
            };
            self.recount(old, value);
            return Ok(Stored { old, key: change });
        }
        let stored = Stored {
            old: Value::Nil,
            key: KeyChange::Added,
        };
        if value == Value::Nil {
            return Ok(Stored {
                key: KeyChange::Same,
                ..stored
            });
        }
        let inserted = if self.hash.insert(key, value, cx) {
            Ok(())
        } else {
            self.rehash(key, cx, meter)
                .map(|()| self.insert_rehashed(key, value, cx))
        };
        inserted.map(|()| {
            self.entries += 1;
            stored
        })
    }

    /// Gives the array part exactly `len` slots when it has fewer, keeping the hash part's size, as
    /// PUC-Rio's `luaH_resizearray` does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TableOverflow`] for more than 2^31 slots, [`Error::MemoryLimit`] when the
    /// new parts would pass the memory limit, and [`Error::OutOfMemory`] when the system refuses
    /// the allocation, and the table is unchanged.
    pub(crate) fn grow_array(
        &mut self,
        len: usize,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        if len <= self.array.len() {
            return Ok(());
        }
        Sizes::new(len, self.hash.nodes.len()).and_then(|sizes| self.resize(sizes, cx, meter))
    }

    /// Returns a border of the table, the one PUC-Rio's `luaH_getn` finds in the twin's table. It
    /// looks first near the border it found last, then searches the array part, and searches the
    /// hash part only when the array part's last slot holds a value and the next Lua index is in
    /// the hash part. Each lookup in the hash part counts its probe steps as work units.
    pub(crate) fn length(&mut self, cx: &mut Context<'_>) -> u64 {
        let size = self.array.len();
        if size > 0 {
            let mut limit = self.hint.max(1);
            let mut steps = 0;
            if self.is_empty_at(limit, cx) {
                // A border is below the hint: look near it, then search below it.
                while steps < VICINITY && limit > 1 {
                    limit -= 1;
                    if !self.is_empty_at(limit, cx) {
                        return self.found(limit);
                    }
                    steps += 1;
                }
                let border = self.search(0, limit, cx);
                return self.found(border);
            }
            // The hint's slot holds a value: look just past it, then search up to the end.
            while steps < VICINITY && limit < size {
                limit += 1;
                if self.is_empty_at(limit, cx) {
                    return self.found(limit - 1);
                }
                steps += 1;
            }
            if self.is_empty_at(size, cx) {
                let border = self.search(limit, size, cx);
                return self.found(border);
            }
            self.hint = size;
        }
        if self.hash.nodes.is_empty() || self.hash_is_empty_at(lua_index(size) + 1, cx) {
            return lua_index(size);
        }
        self.hash_search(size, cx)
    }

    /// Returns the entry after `key` in the table's order, or its first entry for `nil`, as
    /// PUC-Rio's `luaH_next` does: the array part in order, then the hash part in node order.
    /// `key` may be a key whose entry was deleted, so a traversal can delete the entries it
    /// visits. Each slot or node it examines past the first counts one work unit, and so does each
    /// probe step of finding `key`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidKeyToNext`] when the table doesn't hold `key`. A float with an
    /// integer value doesn't name the integer's entry here, as in PUC-Rio.
    pub(crate) fn next(
        &self,
        key: Value,
        cx: &mut Context<'_>,
    ) -> Result<Option<(Value, Value)>, Error> {
        let start = self.position_after(key, cx)?;
        let end = self.array.len() + self.hash.nodes.len();
        let found = (start..end).find(|&position| {
            let (key, value) = self.entry(position);
            self.is_present(key, value, cx.live.as_ref())
        });
        let examined = found.map_or(end, |position| position + 1) - start;
        cx.work.add(examined.saturating_sub(1));
        Ok(found.map(|position| self.entry(position)))
    }

    /// Returns the slot of the array part that holds `integer`, if the array part holds that key.
    fn array_slot(&self, integer: i64) -> Option<usize> {
        usize::try_from(integer)
            .ok()
            .filter(|&slot| slot < self.array.len())
    }

    /// Keeps the count of entries as a store of `value` over `old` leaves it.
    fn recount(&mut self, old: Value, value: Value) {
        self.entries =
            self.entries - usize::from(old != Value::Nil) + usize::from(value != Value::Nil);
    }

    /// Makes room for `extra` by giving the table the parts PUC-Rio's `rehash` gives it: an array
    /// part that holds the most array indices while at least a third of its slots hold one, and a
    /// hash part for every other key, with a quarter more room when the part held a deleted entry.
    fn rehash(
        &mut self,
        extra: Value,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        // A weak table first deletes its dead entries, as PUC-Rio's collector would have, so the
        // new sizes leave them out.
        let removed = if self.mode() == Mode::Strong {
            Ok(())
        } else {
            self.remove_dead(cx)
        };
        removed.and_then(|()| self.resize_for(extra, cx, meter))
    }

    /// Gives the table the parts PUC-Rio's `rehash` gives it for its entries and `extra`.
    fn resize_for(
        &mut self,
        extra: Value,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        let mut counts = Counts {
            total: 1,
            indices: 0,
            deleted: false,
            slices: [0; 32],
        };
        if let Value::Integer(integer) = extra {
            counts.count_integer(integer);
        }
        self.hash.count(&mut counts);
        let array = if counts.indices == 0 {
            self.array.len()
        } else {
            self.count_array(&mut counts);
            counts.array_size()
        };
        let mut hash = counts.total - counts.indices;
        if counts.deleted {
            hash += hash >> 2;
        }
        Sizes::new(array, hash).and_then(|sizes| self.resize(sizes, cx, meter))
    }

    /// Gives the table parts of `sizes`, once `meter` admits the bytes they add to the parts' charge
    /// now, so that a table that would pass the memory limit stays as it was.
    fn resize(
        &mut self,
        sizes: Sizes,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        meter
            .admit(sizes.charge().saturating_sub(self.parts_charge()))
            .and_then(|()| sizes.parts())
            .map(|(part, slots)| self.rebuild(part, slots, cx, meter))
    }

    /// Counts the entries of the array part in `counts`, by slice, as PUC-Rio's `numusearray` does.
    fn count_array(&self, counts: &mut Counts) {
        let mut index = 1;
        let mut used = 0;
        for (bits, count) in counts.slices.iter_mut().enumerate() {
            let limit = self.array.len().min(1 << bits);
            if index > limit {
                break;
            }
            let in_slice = self.array[index - 1..limit]
                .iter()
                .filter(|&&value| value != Value::Nil)
                .count();
            *count += in_slice;
            used += in_slice;
            index = limit + 1;
        }
        counts.total += used;
        counts.indices += used;
    }

    /// Gives the table the new parts `part` and `array`, all `nil`, and puts every entry back, as
    /// PUC-Rio's `luaH_resize` does: first the old array part's entries past the new one's end,
    /// into the new hash part, then the old hash part's, node by node. Every count of references
    /// and entries stays as it was.
    fn rebuild(
        &mut self,
        mut part: Part,
        mut array: Vec<Value>,
        cx: &mut Context<'_>,
        meter: &mut Meter,
    ) {
        meter.refund(self.parts_charge());
        let kept = array.len().min(self.array.len());
        for (slot, &value) in self.array.iter().enumerate().skip(kept) {
            if value != Value::Nil {
                // The new part has room for every key a rehash puts in it, so this finds a node.
                part.insert(integer_key(slot), value, cx);
            }
        }
        array[..kept].copy_from_slice(&self.array[..kept]);
        let old = mem::replace(&mut self.hash, part);
        self.array = array;
        if !self.array.is_empty() {
            self.hint = self.array.len() / 2;
        }
        for node in old.nodes {
            if node.value != Value::Nil {
                self.insert_rehashed(node.key, node.value, cx);
            }
        }
        meter.charge(self.parts_charge());
    }

    /// Puts an entry in the table after a rehash made room for it, as PUC-Rio's `newcheckedkey`
    /// does: in the array part if it holds the key, and in the hash part otherwise.
    fn insert_rehashed(&mut self, key: Value, value: Value, cx: &mut Context<'_>) {
        if let Value::Integer(integer) = key
            && let Some(slot) = self.array_slot(integer)
        {
            self.array[slot] = value;
        } else {
            // The part has room for every key a rehash puts in it, so this finds a node.
            self.hash.insert(key, value, cx);
        }
    }

    /// Returns whether the array part's slot for the Lua index `index`, from 1 to its length, is
    /// `nil` or dead.
    fn is_empty_at(&self, index: usize, cx: &Context<'_>) -> bool {
        !self.is_present(
            integer_key(index - 1),
            self.array[index - 1],
            cx.live.as_ref(),
        )
    }

    /// Returns whether the hash part has no value for the Lua index `index`, from 1 to
    /// `MAX_INTEGER`.
    fn hash_is_empty_at(&self, index: u64, cx: &mut Context<'_>) -> bool {
        let key = Value::Integer(i64::try_from(index - 1).unwrap_or(i64::MAX));
        let value = self.hash.get(key, cx);
        !self.is_present(key, value, cx.live.as_ref())
    }

    /// Keeps `border` as the hint for the next `#`, and returns it.
    fn found(&mut self, border: usize) -> u64 {
        self.hint = border;
        lua_index(border)
    }

    /// Returns a border between the Lua indices `present`, 0 or one whose slot holds a value, and
    /// `absent`, whose slot is `nil`, by binary search, as PUC-Rio's `binsearch` does.
    fn search(&self, mut present: usize, mut absent: usize, cx: &Context<'_>) -> usize {
        while absent - present > 1 {
            let middle = (present + absent) / 2;
            if self.is_empty_at(middle, cx) {
                absent = middle;
            } else {
                present = middle;
            }
        }
        present
    }

    /// Returns a border in the hash part past the array part's `size` slots, when the Lua index
    /// `size + 1` has a value there, as PUC-Rio's `hash_search` does. It jumps ahead by a random
    /// amount about the width of `size`, then doubles, adding a random bit each time, until it
    /// finds an index with no value, and then searches between the two. The random bits are the
    /// heap's, so a script can't fill exactly the indices it would probe.
    fn hash_search(&self, size: usize, cx: &mut Context<'_>) -> u64 {
        let width = ceil_log2(size.max(1));
        let mut bits = cx.border;
        let mut present = lua_index(size) + 1;
        // `size` is at most 2^31, so this can't pass `MAX_INTEGER`.
        let mut absent = present + u64::from(bits & ((1 << width) - 1)) + 1;
        bits >>= width;
        while !self.hash_is_empty_at(absent, cx) {
            present = absent;
            if absent < MAX_INTEGER / 2 {
                absent = absent * 2 + u64::from(bits & 1);
                bits >>= 1;
            } else {
                absent = MAX_INTEGER;
                if self.hash_is_empty_at(absent, cx) {
                    break;
                }
                // Every integer key up to the largest has a value: the largest is a border.
                return absent;
            }
        }
        while absent - present > 1 {
            let middle = present + (absent - present) / 2;
            if self.hash_is_empty_at(middle, cx) {
                absent = middle;
            } else {
                present = middle;
            }
        }
        present
    }

    /// Returns the position where `next` starts looking after `key`: 0 for `nil`, a slot of the
    /// array part plus one, or the array part's length plus a node's index plus one, as PUC-Rio's
    /// `findindex` does.
    fn position_after(&self, key: Value, cx: &mut Context<'_>) -> Result<usize, Error> {
        if key == Value::Nil {
            return Ok(0);
        }
        if let Value::Integer(integer) = key
            && let Some(slot) = self.array_slot(integer)
        {
            return Ok(slot + 1);
        }
        self.hash
            .find(key, cx)
            .map(|index| self.array.len() + index + 1)
            .ok_or(Error::InvalidKeyToNext)
    }

    /// Returns the key and value at `position`: a slot of the array part, or past its length, a
    /// node of the hash part.
    fn entry(&self, position: usize) -> (Value, Value) {
        match position.checked_sub(self.array.len()) {
            None => (integer_key(position), self.array[position]),
            Some(index) => (self.hash.nodes[index].key, self.hash.nodes[index].value),
        }
    }
}

/// Returns the `len` values `values` yields in a vector that reserves exactly that many, so that a
/// refused allocation is an error instead of an abort.
fn gather(values: impl Iterator<Item = Value>, len: usize) -> Result<Vec<Value>, Error> {
    let mut list = Vec::new();
    list.try_reserve_exact(len).map_err(Error::from).map(|()| {
        list.extend(values);
        list
    })
}

/// Returns the key a table stores for `key` in a new entry: an integer for a float with an integer
/// value, as PUC-Rio's `luaH_finishset` makes it.
///
/// # Errors
///
/// Returns [`Error::IndexIsNil`] for `nil` and [`Error::IndexIsNan`] for NaN, the errors PUC-Rio
/// raises for them whatever the value. The heap refuses a list or a set before it gets here.
pub(crate) fn key(key: Value) -> Result<Value, Error> {
    match key {
        Value::Nil => Err(Error::IndexIsNil),
        Value::Float(number) if number.is_nan() => Err(Error::IndexIsNan),
        key => Ok(normal(key)),
    }
}

/// Returns `key` with a float that has an integer value turned into that integer.
fn normal(key: Value) -> Value {
    if let Value::Float(number) = key {
        integer_of(number).map_or(key, Value::Integer)
    } else {
        key
    }
}

/// Returns the integer equal to `number`, if there is one, as PUC-Rio's `luaV_flttointeger` does
/// with `F2Ieq`. -2^63 is a float exactly, and 2^63 is the first float past `i64::MAX`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the number is a whole number within i64's range"
)]
pub(crate) fn integer_of(number: f64) -> Option<i64> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    (number.fract() == 0.0 && (-LIMIT..LIMIT).contains(&number)).then_some(number as i64)
}

/// Returns a count of slots as a Lua index, which it always fits.
fn lua_index(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(MAX_INTEGER)
}

/// Returns the key of the array part's slot `slot`.
fn integer_key(slot: usize) -> Value {
    Value::Integer(i64::try_from(slot).unwrap_or(i64::MAX))
}

/// Returns the Lua index of `integer` if it is an array index: from 1 to `MAX_ARRAY`.
fn array_index(integer: i64) -> Option<usize> {
    usize::try_from(integer)
        .ok()
        .filter(|&slot| slot < MAX_ARRAY)
        .map(|slot| slot + 1)
}

/// Returns the slice of the counts of array indices that `index` falls in: ⌈log2(index)⌉.
fn slice_of(index: usize) -> usize {
    usize::try_from(ceil_log2(index)).unwrap_or(0)
}

/// Returns ⌈log2(n)⌉ for an `n` of 1 or more, as PUC-Rio's `luaO_ceillog2`.
const fn ceil_log2(n: usize) -> u32 {
    usize::BITS - (n - 1).leading_zeros()
}

/// Returns whether an array part of `size` slots is worth it for `used` array indices: whether at
/// least a third of its slots would hold one, as PUC-Rio's `arrayXhash`. A node takes about three
/// times the memory of a slot.
const fn worth(size: usize, used: usize) -> bool {
    size <= used.saturating_mul(3)
}

/// Returns an array part of `len` slots, all `nil`.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses the allocation.
fn slots(len: usize) -> Result<Vec<Value>, Error> {
    let mut slots = Vec::new();
    slots.try_reserve_exact(len).map_err(Error::from).map(|()| {
        slots.resize(len, Value::Nil);
        slots
    })
}

/// Returns the bytes `len` elements count at `each` bytes apiece.
fn charge(len: usize, each: u64) -> u64 {
    u64::try_from(len).map_or(u64::MAX, |len| len.saturating_mul(each))
}

/// Returns `n` modulo `size − 1`, made odd, as PUC-Rio's `hashmod`: a prime-like divisor spreads
/// numbers whose low bits are alike.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the remainder is below `size`, which is a `usize`"
)]
fn modulo(n: u64, size: usize) -> usize {
    let divisor = u64::try_from(size - 1).unwrap_or(u64::MAX) | 1;
    (n % divisor) as usize
}

/// Returns the low bits of `hash` under `mask`, as PUC-Rio's `hashpow2`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "only the hash's low bits pick the node"
)]
const fn low_bits(hash: u64, mask: usize) -> usize {
    hash as usize & mask
}

/// Returns PUC-Rio's `l_hashfloat` of `number`: its mantissa, scaled to 31 bits, plus its exponent,
/// folded into the non-negative values of a 32-bit `int`. Infinities hash as 0.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "C's conversions to `unsigned int` keep the low 32 bits"
)]
fn float_hash(number: f64) -> u32 {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    let (mantissa, exponent) = frexp(number);
    let scaled = mantissa * 2_147_483_648.0;
    if !(-LIMIT..LIMIT).contains(&scaled) {
        return 0;
    }
    let sum = (exponent as u32).wrapping_add(scaled as i64 as u32);
    if sum <= i32::MAX.cast_unsigned() {
        sum
    } else {
        !sum
    }
}

/// Splits `number` into a mantissa from 0.5 up to 1, signed as `number`, and a power of two, as C's
/// `frexp` does. An infinity, NaN, or 0 comes back whole, with the power 0.
fn frexp(number: f64) -> (f64, i32) {
    const EXPONENT: u64 = 0x7ff << 52;
    // A subnormal number is scaled by 2^64 into the normal range first.
    let (number, scale) = if number != 0.0 && number.to_bits() & EXPONENT == 0 {
        (number * 18_446_744_073_709_551_616.0, -64)
    } else {
        (number, 0)
    };
    let biased = (number.to_bits() & EXPONENT) >> 52;
    if biased == 0x7ff || number == 0.0 {
        return (number, 0);
    }
    let mantissa = f64::from_bits((number.to_bits() & !EXPONENT) | (1022 << 52));
    (mantissa, i32::try_from(biased).unwrap_or(0) - 1022 + scale)
}

/// Returns the link to the node at `index`. The index is below 2^30, so the index plus one fits.
fn link_to(index: usize) -> Option<NonZeroU32> {
    u32::try_from(index + 1).ok().and_then(NonZeroU32::new)
}

/// Returns the index of the node `link` names.
fn index_of(link: NonZeroU32) -> usize {
    usize::try_from(link.get() - 1).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;

    /// Returns a table with an array part of `array` slots and a hash part with room for `hash`
    /// keys.
    fn sized(array: usize, hash: usize) -> Result<Table, Error> {
        Sizes::new(array, hash).and_then(Table::new)
    }

    /// What a test's tables need from a heap: its strings, its meter, its count of work units, and
    /// the bits `#` searches a hash part with.
    struct Parts {
        strings: Strings,
        sequences: Arena<Sequence>,
        meter: Meter,
        work: Work,
        border: u32,
    }

    impl Parts {
        /// Returns parts whose `#` searches with `border`.
        fn new(border: u32) -> Self {
            Self {
                strings: Strings::new(),
                sequences: Arena::new(),
                meter: Meter::new(),
                work: Work::new(),
                border,
            }
        }

        /// Returns a context over the parts, hashing under seed 1.
        fn cx(&mut self) -> Context<'_> {
            Context {
                strings: &mut self.strings,
                sequences: &self.sequences,
                key: Key::from_seed(1),
                border: self.border,
                work: &mut self.work,
                live: None,
                dropped: Vec::new(),
            }
        }

        /// Sets `key` to `value` in `table`.
        fn set(&mut self, table: &mut Table, key: Value, value: Value) -> Stored {
            let mut cx = Context {
                strings: &mut self.strings,
                sequences: &self.sequences,
                key: Key::from_seed(1),
                border: self.border,
                work: &mut self.work,
                live: None,
                dropped: Vec::new(),
            };
            table.set(key, value, &mut cx, &mut self.meter).unwrap()
        }

        /// Returns `#table`.
        fn length(&mut self, table: &mut Table) -> u64 {
            table.length(&mut self.cx())
        }

        /// Returns the work units counted since the last call.
        fn units(&mut self) -> u64 {
            mem::take(&mut self.work).units()
        }
    }

    /// Returns the key whose Lua index is `index`: `index - 1`.
    const fn lua(index: i64) -> Value {
        Value::Integer(index - 1)
    }

    /// Returns the keys of `part`'s nodes, as Lua indices, with 0 for a free node.
    fn layout(part: &Part) -> Vec<i64> {
        part.nodes
            .iter()
            .map(|node| match node.key {
                Value::Integer(integer) => integer + 1,
                _ => 0,
            })
            .collect()
    }

    /// Returns the index each node of `part` links to next, if any.
    fn links(part: &Part) -> Vec<Option<usize>> {
        part.nodes
            .iter()
            .map(|node| node.next.map(index_of))
            .collect()
    }

    #[test]
    fn the_charges_cover_the_types_they_stand_for() {
        // `Arena::new` checks a table's charge against its slot when the crate builds.
        assert_eq!(u64::try_from(size_of::<Node>()).unwrap(), NODE_CHARGE);
        assert_eq!(u64::try_from(size_of::<Value>()).unwrap(), SLOT_CHARGE);
    }

    #[test]
    fn a_float_hashes_as_puc_rio_hashes_it() {
        // Each hash is what PUC-Rio Lua 5.5.1's `l_hashfloat` gives with C's `frexp`.
        let expected = [
            (1.5, 1_610_612_737),
            (-1.5, 1_610_612_734),
            (0.1, 1_717_986_915),
            (1e300, 1_603_335_685),
            (-7.75, 2_080_374_780),
            (5e-324, 1_073_740_751),
            (2.225_073_858_507_201_4e-308, 1_073_740_803),
            (1e-310, 1_235_364_286),
            (f64::INFINITY, 0),
            (f64::NEG_INFINITY, 0),
            (f64::NAN, 0),
        ];
        for (number, hash) in expected {
            assert_eq!(float_hash(number), hash, "the hash of {number}");
        }
    }

    #[test]
    fn frexp_splits_a_number_as_c_does() {
        assert_eq!(frexp(1.5), (0.75, 1));
        assert_eq!(frexp(-1.5), (-0.75, 1));
        assert_eq!(frexp(0.1), (0.8, -3));
        assert_eq!(frexp(5e-324), (0.5, -1073));
        assert_eq!(frexp(1e-310), (0.575_261_803_155_939_3, -1029));
        assert_eq!(frexp(0.0), (0.0, 0));
        assert_eq!(frexp(f64::INFINITY), (f64::INFINITY, 0));
        let (nan, power) = frexp(f64::NAN);
        assert!(nan.is_nan());
        assert_eq!(power, 0);
    }

    #[test]
    fn an_integer_takes_the_main_position_puc_rio_gives_its_lua_index() {
        let mut parts = Parts::new(0);
        let mut cx = parts.cx();
        // Among 4 nodes, PUC-Rio divides by 3; among 8, by 7.
        assert_eq!(cx.main_position(lua(10), 4), 1);
        assert_eq!(cx.main_position(lua(15), 8), 1);
        assert_eq!(cx.main_position(lua(0), 4), 0);
        // The Lua index of the largest key is 2^63, which leaves 2 divided by 3.
        assert_eq!(cx.main_position(Value::Integer(i64::MAX), 4), 2);
        // The Lua index -1 is 2^64 - 1 unsigned, which 3 divides.
        assert_eq!(cx.main_position(lua(-1), 4), 0);
        assert_eq!(cx.main_position(lua(5), 1), 0);
        assert_eq!(cx.main_position(Value::Boolean(false), 4), 0);
        assert_eq!(cx.main_position(Value::Boolean(true), 4), 1);
        assert_eq!(cx.main_position(Value::Boolean(true), 1), 0);
        assert_eq!(cx.main_position(Value::Float(1.5), 8), 1_610_612_737 % 7);
    }

    #[test]
    fn a_key_takes_over_its_main_position_from_another_chains_key() {
        let mut parts = Parts::new(0);
        let mut part = Part::with_nodes(8).unwrap();
        let mut cx = parts.cx();
        // The Lua indices 1, 8, and 15 share the main position 1 among 8 nodes. 8 and 15 go to
        // the free nodes 7 and 6, each second in the chain.
        for index in [1, 8, 15] {
            assert!(part.insert(lua(index), Value::Boolean(true), &mut cx));
        }
        assert_eq!(layout(&part), [0, 1, 0, 0, 0, 0, 15, 8]);
        assert_eq!(
            links(&part),
            [None, Some(6), None, None, None, None, Some(7), None]
        );
        // Two searches for a free node, one node each.
        assert_eq!(cx.work.units(), 2);

        // 6's main position is node 6, which holds 15: 15 moves to the free node 5, and the node
        // before it in its chain, node 1, links to it there.
        assert!(part.insert(lua(6), Value::Boolean(true), &mut cx));
        assert_eq!(layout(&part), [0, 1, 0, 0, 0, 15, 6, 8]);
        assert_eq!(
            links(&part),
            [None, Some(5), None, None, None, Some(7), None, None]
        );
        assert_eq!(cx.work.units(), 3);

        // Finding 8 follows two links, from node 1 to 5 to 7.
        assert_eq!(part.find(lua(8), &mut cx), Some(7));
        assert_eq!(cx.work.units(), 5);
    }

    #[test]
    fn moving_a_key_follows_its_chain_to_the_node_before_it() {
        let mut parts = Parts::new(0);
        let mut part = Part::with_nodes(8).unwrap();
        let mut cx = parts.cx();
        // 1, 8, 15, and 22 share node 1: 22 goes to node 5, so the chain runs 1, 5, 6, 7.
        for index in [1, 8, 15, 22] {
            assert!(part.insert(lua(index), Value::Boolean(true), &mut cx));
        }
        assert_eq!(
            links(&part),
            [None, Some(5), None, None, None, Some(6), Some(7), None]
        );
        let before = cx.work.units();
        // 7's main position is node 0, free. 14's is node 0 too: it goes to node 4.
        assert!(part.insert(lua(7), Value::Boolean(true), &mut cx));
        assert!(part.insert(lua(14), Value::Boolean(true), &mut cx));
        // 6 takes node 6 from 15, whose chain reaches node 6 from node 5: one link past node 1.
        assert!(part.insert(lua(6), Value::Boolean(true), &mut cx));
        assert_eq!(layout(&part), [7, 1, 0, 15, 14, 22, 6, 8]);
        assert_eq!(
            links(&part),
            [Some(4), Some(5), None, Some(7), None, Some(3), None, None]
        );
        // Node 4 for 14, node 3 for 15, and one link followed.
        assert_eq!(cx.work.units() - before, 3);
    }

    #[test]
    fn a_full_part_refuses_a_key_whose_main_position_is_taken() {
        let mut parts = Parts::new(0);
        let mut cx = parts.cx();
        let mut part = Part::with_nodes(1).unwrap();
        assert!(part.insert(lua(1), Value::Boolean(true), &mut cx));
        assert!(!part.insert(lua(2), Value::Boolean(true), &mut cx));
        assert_eq!(layout(&part), [1]);
        assert!(!Part::default().insert(lua(1), Value::Boolean(true), &mut cx));
    }

    #[test]
    fn a_deleted_entrys_node_goes_to_a_key_whose_main_position_it_is() {
        let mut parts = Parts::new(0);
        let mut table = sized(0, 4).unwrap();
        for index in [10, 20, 30, 40] {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        assert_eq!(layout(&table.hash), [30, 10, 20, 40]);
        parts.set(&mut table, lua(20), Value::Nil);
        parts.units();
        // 50's main position is node 2, which holds the deleted 20: it takes the node, with no
        // search for a free one and no rehash.
        parts.set(&mut table, lua(50), Value::Boolean(true));
        assert_eq!(layout(&table.hash), [30, 10, 50, 40]);
        assert_eq!(parts.units(), 0);
        assert_eq!(table.entries(), 4);
    }

    #[test]
    fn a_rehash_gives_a_part_with_a_deleted_entry_a_quarter_more_room() {
        let mut parts = Parts::new(0);
        let mut table = sized(0, 4).unwrap();
        for index in [10, 20, 30, 40] {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        parts.set(&mut table, lua(10), Value::Nil);
        // 60's main position is node 0, which holds 30, and no node is free: four keys need room
        // for five, so eight nodes.
        parts.set(&mut table, lua(60), Value::Boolean(true));
        assert_eq!((table.array.len(), table.hash.nodes.len()), (0, 8));
        assert_eq!(table.entries(), 4);
    }

    #[test]
    fn a_rehash_from_no_hash_part_counts_a_deleted_entry_as_puc_rio_does() {
        let mut parts = Parts::new(0);
        let mut table = sized(64, 0).unwrap();
        for index in [1, 33, 34, 35] {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        // 100 rehashes: the array part shrinks to 1 slot, and 33, 34, 35, and 100 need 4 nodes,
        // a quarter more for PUC-Rio's dummy node, so 8.
        parts.set(&mut table, lua(100), Value::Boolean(true));
        assert_eq!((table.array.len(), table.hash.nodes.len()), (1, 8));
        assert_eq!(table.hint, 0);
        assert_eq!(table.entries(), 5);
    }

    #[test]
    fn length_searches_below_the_hint_after_four_empty_slots() {
        let mut parts = Parts::new(0);
        let mut table = sized(16, 0).unwrap();
        assert_eq!(table.hint, 8);
        parts.set(&mut table, lua(1), Value::Boolean(true));
        parts.set(&mut table, lua(2), Value::Boolean(true));
        // 8, 7, 6, 5, and 4 are empty: the search below 4 finds 2.
        assert_eq!(parts.length(&mut table), 2);
        assert_eq!(table.hint, 2);
    }

    #[test]
    fn length_searches_to_the_start_when_the_slots_below_the_hint_are_empty() {
        let mut parts = Parts::new(0);
        let mut table = sized(4, 0).unwrap();
        assert_eq!(parts.length(&mut table), 0);
        assert_eq!(table.hint, 0);
        // A hint of 0 starts at 1.
        assert_eq!(parts.length(&mut table), 0);
    }

    #[test]
    fn length_searches_above_the_hint_after_four_full_slots() {
        let mut parts = Parts::new(0);
        let mut table = sized(16, 0).unwrap();
        for index in 1..=12 {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        // 8 to 12 hold values, and 16 doesn't: the search from 12 finds 12.
        assert_eq!(parts.length(&mut table), 12);
        assert_eq!(table.hint, 12);
    }

    #[test]
    fn length_of_a_full_array_part_looks_in_the_hash_part() {
        let mut parts = Parts::new(0);
        let mut table = sized(4, 1).unwrap();
        for index in 1..=4 {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        assert_eq!(parts.length(&mut table), 4);
        assert_eq!(table.hint, 4);
        parts.set(&mut table, lua(5), Value::Boolean(true));
        assert_eq!(table.array.len(), 4);
        // With no bits, the search tries 6, then searches between 5 and 6.
        assert_eq!(parts.length(&mut table), 5);
    }

    #[test]
    fn the_border_search_in_the_hash_part_halves_the_gap_it_jumped() {
        let mut parts = Parts::new(0);
        // Room for every key, so that no rehash gives the table an array part.
        let mut table = sized(0, 4).unwrap();
        for index in 1..=3 {
            parts.set(&mut table, lua(index), Value::Boolean(true));
        }
        assert_eq!(table.array.len(), 0);
        // With no random bits, the search jumps from 1 to 2 and on to 4, which has no value, then
        // finds 3 between 2 and 4.
        assert_eq!(parts.length(&mut table), 3);
    }

    #[test]
    fn the_border_search_in_the_hash_part_stops_at_the_largest_integer() {
        let mut parts = Parts::new(0);
        // Room for every key, so that no rehash gives the table an array part.
        let mut table = sized(0, 64).unwrap();
        // With no random bits, the search doubles from 2: it probes 2, 4, 8, and so on to 2^62.
        for power in 0..=62 {
            parts.set(&mut table, lua(1 << power), Value::Boolean(true));
        }
        assert_eq!(table.array.len(), 0);
        assert_eq!(parts.length(&mut table), 1 << 62);
        // When the largest integer has a value too, it is the border.
        parts.set(
            &mut table,
            Value::Integer(i64::MAX - 1),
            Value::Boolean(true),
        );
        assert_eq!(parts.length(&mut table), MAX_INTEGER);
    }

    #[test]
    fn next_counts_each_slot_it_examines_past_the_first() {
        let mut parts = Parts::new(0);
        let mut table = sized(4, 0).unwrap();
        parts.set(&mut table, lua(4), Value::Boolean(true));
        let first = table.next(Value::Nil, &mut parts.cx()).unwrap();
        assert_eq!(first, Some((lua(4), Value::Boolean(true))));
        assert_eq!(parts.units(), 3);
        assert_eq!(table.next(lua(4), &mut parts.cx()).unwrap(), None);
        assert_eq!(parts.units(), 0);
    }

    #[test]
    fn a_table_lets_go_of_every_value_and_the_key_of_every_live_entry() {
        let mut parts = Parts::new(0);
        let mut table = sized(2, 2).unwrap();
        parts.set(&mut table, lua(1), Value::Integer(10));
        parts.set(&mut table, Value::Boolean(true), Value::Integer(20));
        parts.set(&mut table, Value::Float(1.5), Value::Integer(30));
        parts.set(&mut table, Value::Float(1.5), Value::Nil);
        let references: Vec<Value> = table.into_references().collect();
        assert_eq!(
            references,
            [
                Value::Integer(10),
                Value::Nil,
                Value::Boolean(true),
                Value::Integer(20)
            ]
        );
    }

    #[test]
    fn a_float_names_an_integer_only_when_it_equals_one() {
        assert_eq!(integer_of(2.0), Some(2));
        assert_eq!(integer_of(-0.0), Some(0));
        assert_eq!(integer_of(-9_223_372_036_854_775_808.0), Some(i64::MIN));
        assert_eq!(integer_of(9_223_372_036_854_775_808.0), None);
        assert_eq!(integer_of(1.5), None);
        assert_eq!(integer_of(f64::INFINITY), None);
    }

    #[test]
    fn a_table_too_large_overflows() {
        assert_eq!(sized(MAX_ARRAY + 1, 0).err(), Some(Error::TableOverflow));
        assert_eq!(sized(0, (1 << 30) + 1).err(), Some(Error::TableOverflow));
        // The largest sizes pass, and count their bytes before anything is allocated.
        let largest = Sizes::new(MAX_ARRAY, 1 << 30).unwrap();
        assert_eq!(largest.charge(), (1 << 31) * 16 + (1 << 30) * 40);
    }

    #[test]
    fn a_resize_past_the_memory_limit_leaves_the_table_as_it_was() {
        let mut parts = Parts::new(0);
        let mut table = sized(4, 0).unwrap();
        parts.set(&mut table, Value::Integer(0), Value::Integer(1));
        // Four slots count 64 bytes; eight would count 64 more.
        let mut meter = mem::take(&mut parts.meter);
        meter.charge(64);
        meter.set_limit(127);
        assert_eq!(
            table.grow_array(8, &mut parts.cx(), &mut meter),
            Err(Error::MemoryLimit { limit: 127 })
        );
        assert_eq!(table.array.len(), 4);
        meter.set_limit(128);
        table.grow_array(8, &mut parts.cx(), &mut meter).unwrap();
        assert_eq!((table.array.len(), meter.bytes()), (8, 128));
    }
}
