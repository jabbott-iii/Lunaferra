//! Metatables: which metatable each value has, the names of the events the interpreter looks up in
//! them, and what `setmetatable` does to a table besides storing its metatable: reading the weak
//! mode its `__mode` gives, and marking the table for finalization when the metatable has `__gc`.
//! It is a module of its own because those rules belong to the memory spec and the VM spec's
//! "Metamethods" rather than to any one kind of object.
//!
//! A table has a metatable of its own. Every value of another type shares its type's metatable,
//! one each for `nil`, booleans, numbers, strings, functions, lists, tuples, sets, and threads,
//! which the string library, the collections' libraries, and `debug.setmetatable` set, as PUC-Rio
//! Lua 5.5.1's `G(L)->mt` does.

use crate::meter;
use crate::table::{Meta, Mode};
use crate::{Arenas, Error, Handle, Heap, Value};

/// The number of events in [`Event`].
pub(crate) const EVENTS: usize = 30;

/// The most entries the list of marks holds, so that each position, plus one, fits a slot's link.
const MAX_MARKS: usize = u32::MAX as usize - 1;

/// The bytes each entry of the list of marks, and of the queue of pending finalizers, counts: a
/// [`Value`].
pub(crate) const MARK_CHARGE: u64 = 16;

/// A metamethod event: a field of a metatable that the VM or the standard library reads, named for
/// its key without the `__`, such as [`Event::Index`] for `__index`. Lunaferra adds `__contains`,
/// for `in` (ADR-0024), and `__bool`, for truth (ADR-0026), to the events of §2.4 of the Lua 5.5
/// manual, and has no `__concat`, because it has no `..`. [`Heap::metamethod`] reads one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// `__index`, which an index that finds no value goes to.
    Index,
    /// `__newindex`, which an assignment to an absent key goes to.
    NewIndex,
    /// `__gc`, the finalizer.
    Gc,
    /// `__mode`, which makes a table weak.
    Mode,
    /// `__len`, for `#`.
    Len,
    /// `__eq`, for `==` and `!=`.
    Eq,
    /// `__add`, for `+`.
    Add,
    /// `__sub`, for `-`.
    Sub,
    /// `__mul`, for `*`.
    Mul,
    /// `__mod`, for `%`.
    Mod,
    /// `__pow`, for `**`.
    Pow,
    /// `__div`, for `/`.
    Div,
    /// `__idiv`, for `//`.
    IDiv,
    /// `__band`, for `&`.
    BAnd,
    /// `__bor`, for `|`.
    BOr,
    /// `__bxor`, for `^`.
    BXor,
    /// `__shl`, for `<<`.
    Shl,
    /// `__shr`, for `>>`.
    Shr,
    /// `__unm`, for unary `-`.
    Unm,
    /// `__bnot`, for unary `~`.
    BNot,
    /// `__lt`, for `<` and `>`.
    Lt,
    /// `__le`, for `<=` and `>=`.
    Le,
    /// `__call`, for a call of a value that isn't a function.
    Call,
    /// `__close`, for a `<close>` variable.
    Close,
    /// `__contains`, for `in` (ADR-0024).
    Contains,
    /// `__bool`, which decides a table's truth (ADR-0026).
    Bool,
    /// `__tostring`, which `tostring` and `print` call.
    Tostring,
    /// `__name`, the type's name that `tostring` and argument errors show.
    Name,
    /// `__metatable`, which `getmetatable` returns in place of the metatable, and which keeps
    /// `setmetatable` from changing it.
    Metatable,
    /// `__pairs`, which `pairs` calls.
    Pairs,
}

impl Event {
    /// Returns the key of the event in a metatable, such as `__index`.
    #[must_use]
    pub const fn key(self) -> &'static [u8] {
        match self {
            Self::Index => b"__index",
            Self::NewIndex => b"__newindex",
            Self::Gc => b"__gc",
            Self::Mode => b"__mode",
            Self::Len => b"__len",
            Self::Eq => b"__eq",
            Self::Add => b"__add",
            Self::Sub => b"__sub",
            Self::Mul => b"__mul",
            Self::Mod => b"__mod",
            Self::Pow => b"__pow",
            Self::Div => b"__div",
            Self::IDiv => b"__idiv",
            Self::BAnd => b"__band",
            Self::BOr => b"__bor",
            Self::BXor => b"__bxor",
            Self::Shl => b"__shl",
            Self::Shr => b"__shr",
            Self::Unm => b"__unm",
            Self::BNot => b"__bnot",
            Self::Lt => b"__lt",
            Self::Le => b"__le",
            Self::Call => b"__call",
            Self::Close => b"__close",
            Self::Contains => b"__contains",
            Self::Bool => b"__bool",
            Self::Tostring => b"__tostring",
            Self::Name => b"__name",
            Self::Metatable => b"__metatable",
            Self::Pairs => b"__pairs",
        }
    }
}

/// The number of types whose values share a metatable: [`type_index`] gives each its position.
pub(crate) const SHARED_METATABLES: usize = 9;

/// Returns the position of the metatable that `value`'s type shares, for a value that isn't a
/// table: `nil`, booleans, numbers, strings, functions, lists, tuples, sets, then threads.
/// [`Value::Unassigned`] has none.
const fn type_index(value: Value) -> Option<usize> {
    match value {
        Value::Nil => Some(0),
        Value::Boolean(_) => Some(1),
        Value::Integer(_) | Value::Float(_) => Some(2),
        Value::String(_) => Some(3),
        Value::Function(_) | Value::Native(_) => Some(4),
        Value::List(_) => Some(5),
        Value::Tuple(_) => Some(6),
        Value::Set(_) => Some(7),
        Value::Thread(_) => Some(8),
        Value::Table(_) | Value::Unassigned => None,
    }
}

impl Heap {
    /// Returns the metatable of `value`, without a counted reference of its own: a table's own,
    /// or the one its type shares for any other value, or `None` when it has none. A caller that
    /// keeps it counts a reference with [`Heap::increment`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` is a table that names no live table.
    pub fn metatable(&self, value: Value) -> Result<Option<Handle>, Error> {
        match value {
            Value::Table(handle) => self
                .tables
                .get(handle)
                .map(|table| table.meta().map(|meta| meta.table)),
            other => Ok(type_index(other).and_then(|index| self.type_metatables[index])),
        }
    }

    /// Gives `value` the metatable `metatable`, or none for `None`, as `lua_setmetatable` does: a
    /// table its own, and any other value the one its type shares, which every value of the type
    /// then has. The table or the type holds a counted reference to it.
    ///
    /// For a table, it also does what §2.5 of the Lua 5.5 manual has `setmetatable` do:
    ///
    /// - The metatable's `__mode` at this moment sets which parts of the table's entries the table
    ///   holds weakly: the keys for a `k` in it, and the values for a `v` (ADR-0048: `__mode` takes
    ///   effect at `setmetatable`). A later change to `__mode` takes effect only at the table's
    ///   next `setmetatable`. The references the new mode makes weak lose their counts, so an
    ///   object that only those held is freed at once, and its entries are dead from then on.
    /// - When the metatable has a `__gc` field that isn't `nil` at this moment, the table is marked
    ///   for finalization, unless it is already marked or the state is being dropped. A marked
    ///   table goes to the queue of pending finalizers, instead of being freed, when its count
    ///   reaches 0.
    ///
    /// [`Value::Unassigned`] has no metatable, so giving it one does nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` is a table that names no live table, or when
    /// `metatable` names none, and [`Error::OutOfMemory`] when a list the change needs can't grow.
    /// The value keeps its metatable after an error.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(5);
    /// let (cache, metatable, key) = (heap.create_table(0, 0)?, heap.create_table(0, 1)?, heap.create_table(0, 0)?);
    /// if let (Value::Table(cache), Value::Table(metatable)) = (cache, metatable) {
    ///     let mode = heap.create_string(b"__mode")?;
    ///     let k = heap.create_string(b"k")?;
    ///     heap.table_set(metatable, mode, k)?;
    ///     heap.set_metatable(Value::Table(cache), Some(metatable))?;
    ///     assert_eq!(heap.metatable(Value::Table(cache))?, Some(metatable));
    ///
    ///     // A weak key holds no count, so dropping the key's last reference frees it, and its
    ///     // entry is gone.
    ///     heap.table_set(cache, key, Value::Integer(1))?;
    ///     assert_eq!(heap.table_entries(cache)?, 1);
    ///     heap.release(key)?;
    ///     assert_eq!(heap.table_entries(cache)?, 0);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_metatable(&mut self, value: Value, metatable: Option<Handle>) -> Result<(), Error> {
        let reference = metatable.map_or(Value::Nil, Value::Table);
        self.increment(reference).and_then(|()| {
            let set = match value {
                Value::Table(table) => self.set_table_metatable(table, metatable),
                other => {
                    let old = type_index(other).map_or(metatable, |index| {
                        std::mem::replace(&mut self.type_metatables[index], metatable)
                    });
                    self.release(old.map_or(Value::Nil, Value::Table))
                }
            };
            set.or_else(|error| self.release(reference).and(Err(error)))
        })
    }

    /// Gives the table `table` the metatable `metatable`, whose counted reference the caller has
    /// made, with the weak mode its `__mode` gives, and marks the table for finalization when the
    /// metatable has `__gc`.
    fn set_table_metatable(
        &mut self,
        table: Handle,
        metatable: Option<Handle>,
    ) -> Result<(), Error> {
        let fields = metatable.map_or(Ok((Mode::Strong, false)), |metatable| {
            self.field(metatable, Event::Mode).and_then(|mode| {
                let mode = match mode {
                    Value::String(handle) => self.string_bytes(handle).map(Mode::of),
                    _ => Ok(Mode::Strong),
                };
                mode.and_then(|mode| {
                    self.field(metatable, Event::Gc)
                        .map(|gc| (mode, gc != Value::Nil))
                })
            })
        });
        fields.and_then(|(mode, gc)| {
            // The list of weak tables gains the table when its mode becomes weak, and loses it
            // when its mode becomes strong. Its room is made first, so that a refused allocation
            // changes nothing.
            let listed = self
                .tables
                .get(table)
                .is_ok_and(|table| table.mode() != Mode::Strong);
            let weak = mode != Mode::Strong;
            let room = if weak && !listed {
                self.reserve_weak()
            } else {
                Ok(())
            };
            room.and_then(|()| self.with_table(table, |table, cx, _| table.reweigh(mode, cx)))
                .and_then(|(counted, uncounted)| {
                    let mut changed = counted
                        .into_iter()
                        .try_for_each(|part| self.increment(part));
                    let old = self.tables.get_mut(table).map(|table| {
                        table.set_meta(metatable.map(|metatable| Meta {
                            table: metatable,
                            mode,
                        }))
                    });
                    match (listed, weak) {
                        (false, true) => self.list_weak(table),
                        (true, false) => self.unlist_weak(table),
                        (false, false) | (true, true) => {}
                    }
                    for part in uncounted {
                        changed = changed.and(self.decrement(part));
                    }
                    let old = old.map(|old| old.map_or(Value::Nil, |old| Value::Table(old.table)));
                    changed
                        .and(old.and_then(|old| self.release(old)))
                        .and(self.free_pending())
                })
                .and_then(|()| if gc { self.mark(table) } else { Ok(()) })
        })
    }

    /// Returns the field of the metatable `metatable` for `event`, without a counted reference of
    /// its own: `nil` when it has none.
    fn field(&mut self, metatable: Handle, event: Event) -> Result<Value, Error> {
        self.event(event)
            .and_then(|name| self.peek(metatable, Value::String(name)))
    }

    /// Returns `value`'s metamethod for `event`, the field of its metatable read without
    /// metamethods, without a counted reference of its own: `nil` when it has no metatable or the
    /// metatable has no such field, as PUC-Rio Lua 5.5.1's `luaL_getmetafield` reads it. The heap
    /// makes the event's name the first time a metatable is searched for it, and keeps it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `value` names no live table, and [`Error::OutOfMemory`]
    /// when the event's name can't be made.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Event, Heap, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut heap = Heap::with_seed(1);
    /// let (table, metatable) = (heap.create_table(0, 0)?, heap.create_table(0, 1)?);
    /// if let Value::Table(meta) = metatable {
    ///     let (key, name) = (heap.create_string(b"__name")?, heap.create_string(b"Point")?);
    ///     heap.table_set(meta, key, name)?;
    ///     heap.set_metatable(table, Some(meta))?;
    ///     assert_eq!(heap.metamethod(table, Event::Name)?, name);
    ///     assert_eq!(heap.metamethod(table, Event::Index)?, Value::Nil);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn metamethod(&mut self, value: Value, event: Event) -> Result<Value, Error> {
        self.metatable(value).and_then(|metatable| {
            metatable.map_or(Ok(Value::Nil), |metatable| self.field(metatable, event))
        })
    }

    /// Returns the interned string that names `event`, which the heap holds a counted reference
    /// to from the first time it is asked for.
    fn event(&mut self, event: Event) -> Result<Handle, Error> {
        let index = event as usize;
        match self.events[index] {
            Some(name) => Ok(name),
            None => self
                .strings
                .create(event.key(), self.key, &mut self.meter, &mut self.work)
                .inspect(|&name| self.events[index] = Some(name)),
        }
    }

    /// Marks the table `table` for finalization, unless it is already marked or the state is
    /// being dropped, and keeps room in the queue of pending finalizers for it.
    fn mark(&mut self, table: Handle) -> Result<(), Error> {
        if self.closing || self.tables.mark_of(table).is_some() {
            return Ok(());
        }
        let queued = self.marked + self.finalizers.len() + 1;
        meter::reserve(
            &mut self.finalizers,
            queued,
            MAX_MARKS,
            MARK_CHARGE,
            &mut self.meter,
        )
        .and_then(|()| {
            let len = self.marks.len();
            if len == self.marks.capacity() && self.marked * 2 <= len {
                self.compact_marks();
            }
            let len = self.marks.len() + 1;
            meter::reserve(
                &mut self.marks,
                len,
                MAX_MARKS,
                MARK_CHARGE,
                &mut self.meter,
            )
        })
        .and_then(|()| {
            let position = u32::try_from(self.marks.len()).unwrap_or(u32::MAX);
            self.tables.mark(table, position).map(|()| {
                self.marks.push(Value::Table(table));
                self.marked += 1;
            })
        })
    }

    /// Removes from the list of marks every entry whose object is no longer marked there, and
    /// gives each object left its new position.
    fn compact_marks(&mut self) {
        let mut kept = 0;
        for position in 0..self.marks.len() {
            let entry = self.marks[position];
            if let Some(table) = self.marked_at(entry, position) {
                self.marks[kept] = entry;
                // The table was just found marked, so it is live.
                let _ = self
                    .tables
                    .mark(table, u32::try_from(kept).unwrap_or(u32::MAX));
                kept += 1;
            }
        }
        self.marks.truncate(kept);
    }

    /// Returns the table `entry` names when it is marked at `position` of the list of marks.
    fn marked_at(&self, entry: Value, position: usize) -> Option<Handle> {
        match entry {
            Value::Table(table)
                if self
                    .tables
                    .mark_of(table)
                    .and_then(|at| usize::try_from(at).ok())
                    == Some(position) =>
            {
                Some(table)
            }
            _ => None,
        }
    }

    /// Moves every object still marked for finalization to the queue of pending finalizers, in
    /// the reverse of the order they were marked, each with a counted reference of its own, as
    /// `lua_close` does before it frees a state's objects. Marking is off from then on.
    pub(crate) fn queue_marked(&mut self) {
        self.closing = true;
        let marks = std::mem::take(&mut self.marks);
        for (position, &entry) in marks.iter().enumerate().rev() {
            if let Some(table) = self.marked_at(entry, position) {
                // The table was just found marked, so it is live, and neither can fail.
                let _ = self.tables.unmark(table);
                let _ = self.tables.increment(table);
                self.marked -= 1;
                // The queue has room for every marked object, so this doesn't allocate.
                self.finalizers.push_back(entry);
            }
        }
        // The list is gone, and with it the capacity it counted.
        self.meter
            .refund(meter::charge(marks.capacity(), MARK_CHARGE));
    }

    /// Takes the object whose finalizer runs next from the queue of pending finalizers, with the
    /// counted reference the queue held, or `None` when no finalizer waits.
    pub(crate) fn next_finalizer(&mut self) -> Option<Value> {
        self.finalizers.pop_front()
    }

    /// Returns whether a finalizer waits to run.
    pub(crate) fn has_finalizers(&self) -> bool {
        !self.finalizers.is_empty()
    }
}
