//! The conversions of Rust's collections: a `Vec` to and from a list, a `HashSet` to and from a
//! set, and a `HashMap` to and from a table (ADR-0025: lists, tuples, and sets beside tables;
//! ADR-0026). They are a module of their own because each makes or walks a collection in the
//! state's heap, which the conversions of single values never do.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash};
use std::rc::Rc;

use lunaferra_vm::{Arenas, Handle, Heap};

use crate::error::Fault;
use crate::handle::store;
use crate::multi::owned_all;
use crate::state::{Shared, State, within};
use crate::value::mismatch;
use crate::{Error, ErrorKind, FromLua, IntoLua, List, Set, Table, Type, TypeInfo, Value};

impl<T: TypeInfo> TypeInfo for Vec<T> {
    /// Returns `list<T>`. A `Vec` converts from a table's sequence too, which the type doesn't
    /// show.
    fn type_info() -> Type {
        Type::List(Box::new(T::type_info()))
    }
}

impl<T: FromLua> FromLua for Vec<T> {
    /// Converts a list, item by item, or a table's values at the keys 0 to `#t - 1`, as a list's
    /// `xs[i]` is the `Vec`'s `v[i]`. Any other value fails, a tuple included.
    fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::List(list) => within(lua, |shared, access| {
                let heap = access.heap();
                list.0
                    .handle_in(shared)
                    .and_then(|list| list_items(shared, heap, list))
            }),
            Value::Table(table) => within(lua, |shared, access| {
                let heap = access.heap();
                table
                    .0
                    .handle_in(shared)
                    .and_then(|table| table_items(shared, heap, table))
            }),
            other => mismatch(&other, "Vec"),
        }
        .and_then(|items| {
            items
                .into_iter()
                .map(|item| T::from_lua(item, lua))
                .collect()
        })
    }
}

/// Returns the items of the list `list` names.
fn list_items(shared: &Rc<Shared>, heap: &mut Heap, list: Handle) -> Result<Vec<Value>, Fault> {
    heap.elements(list)
        .map(<[lunaferra_vm::Value]>::to_vec)
        .and_then(|items| {
            items
                .iter()
                .try_for_each(|&item| heap.increment(item))
                .map(|()| items)
        })
        .map_err(Fault::Vm)
        .and_then(|items| owned_all(shared, heap, items))
}

/// Returns the values of the table `table` names at the keys 0 to `#t - 1`.
fn table_items(shared: &Rc<Shared>, heap: &mut Heap, table: Handle) -> Result<Vec<Value>, Fault> {
    heap.table_length(table)
        .and_then(|length| {
            (0..length)
                .map(|key| heap.table_get(table, lunaferra_vm::Value::Integer(key)))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(Fault::Vm)
        .and_then(|items| owned_all(shared, heap, items))
}

impl<T: IntoLua> IntoLua for Vec<T> {
    /// Returns a new list of the items, in order.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error> {
        into_values(self, lua).and_then(|items| {
            within(lua, |shared, access| {
                let heap = access.heap();
                heap.create_list(items.len())
                    .and_then(|list| Value::from_owned(shared, heap, list))
                    .map_err(Fault::Vm)
                    .and_then(|list| List::of(list).map_err(Fault::Api))
                    .and_then(|list| {
                        list.0.handle_in(shared).and_then(|handle| {
                            items
                                .iter()
                                .try_for_each(|item| {
                                    add(shared, heap, item, |heap, item| {
                                        heap.list_append(handle, item)
                                    })
                                })
                                .map(|()| Value::List(list))
                        })
                    })
            })
        })
    }
}

impl<T: TypeInfo, H> TypeInfo for HashSet<T, H> {
    /// Returns `set<T>`.
    fn type_info() -> Type {
        Type::Set(Box::new(T::type_info()))
    }
}

impl<T, H> FromLua for HashSet<T, H>
where
    T: FromLua + Eq + Hash,
    H: BuildHasher + Default,
{
    /// Converts a set, member by member. Any other value fails.
    fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Set(set) => within(lua, |shared, access| {
                let heap = access.heap();
                set.0.handle_in(shared).and_then(|set| {
                    walk(|member| {
                        heap.set_next(set, member)
                            .map(|next| next.map(|next| (next, next)))
                    })
                    .and_then(|members| {
                        owned_all(
                            shared,
                            heap,
                            members.into_iter().map(|(member, _)| member).collect(),
                        )
                    })
                })
            }),
            other => mismatch(&other, "HashSet"),
        }
        .and_then(|members| {
            members
                .into_iter()
                .map(|member| T::from_lua(member, lua))
                .collect()
        })
    }
}

impl<T: IntoLua, H> IntoLua for HashSet<T, H> {
    /// Returns a new set of the members. A Rust `HashSet` visits its members in an order that
    /// changes from one run to the next, and the set's order can follow it.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error> {
        into_values(self, lua).and_then(|members| {
            within(lua, |shared, access| {
                let heap = access.heap();
                heap.create_set(members.len())
                    .and_then(|set| Value::from_owned(shared, heap, set))
                    .map_err(Fault::Vm)
                    .and_then(|set| Set::of(set).map_err(Fault::Api))
                    .and_then(|set| {
                        set.0.handle_in(shared).and_then(|handle| {
                            members
                                .iter()
                                .try_for_each(|member| {
                                    add(shared, heap, member, |heap, member| {
                                        heap.set_add(handle, member)
                                    })
                                })
                                .map(|()| Value::Set(set))
                        })
                    })
            })
        })
    }
}

impl<K: TypeInfo, V: TypeInfo, H> TypeInfo for HashMap<K, V, H> {
    /// Returns `{[K]: V}`.
    fn type_info() -> Type {
        Type::Map(Box::new(K::type_info()), Box::new(V::type_info()))
    }
}

impl<K, V, H> FromLua for HashMap<K, V, H>
where
    K: FromLua + Eq + Hash,
    V: FromLua,
    H: BuildHasher + Default,
{
    /// Converts a table, entry by entry. Any other value fails.
    fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Table(table) => within(lua, |shared, access| {
                let heap = access.heap();
                table.0.handle_in(shared).and_then(|table| {
                    walk(|key| heap.table_next(table, key)).and_then(|entries| {
                        let flat = entries.into_iter().flat_map(|(key, value)| [key, value]);
                        owned_all(shared, heap, flat.collect())
                    })
                })
            }),
            other => mismatch(&other, "HashMap"),
        }
        .and_then(|flat| {
            let mut flat = flat.into_iter();
            std::iter::from_fn(|| flat.next().zip(flat.next()))
                .map(|(key, value)| {
                    K::from_lua(key, lua)
                        .and_then(|key| V::from_lua(value, lua).map(|value| (key, value)))
                })
                .collect()
        })
    }
}

impl<K: IntoLua, V: IntoLua, H> IntoLua for HashMap<K, V, H> {
    /// Returns a new table of the entries. A Rust `HashMap` visits its entries in an order that
    /// changes from one run to the next, and the table's order can follow it.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error> {
        let entries = self
            .into_iter()
            .map(|(key, value)| {
                key.into_lua(lua)
                    .and_then(|key| value.into_lua(lua).map(|value| (key, value)))
            })
            .collect::<Result<Vec<_>, _>>();
        entries.and_then(|entries| {
            within(lua, |shared, access| {
                let heap = access.heap();
                heap.create_table(0, entries.len())
                    .and_then(|table| Value::from_owned(shared, heap, table))
                    .map_err(Fault::Vm)
                    .and_then(|table| Table::of(table).map_err(Fault::Api))
                    .and_then(|table| {
                        table.0.handle_in(shared).and_then(|handle| {
                            entries
                                .iter()
                                .try_for_each(|(key, value)| {
                                    store(shared, heap, handle, key, value)
                                })
                                .map(|()| Value::Table(table))
                        })
                    })
            })
        })
    }
}

/// Returns each item of `items` converted into a value of `lua`'s state, or the first failure.
fn into_values<S: State, T: IntoLua>(
    items: impl IntoIterator<Item = T>,
    lua: &mut S,
) -> Result<Vec<Value>, Error> {
    items.into_iter().map(|item| item.into_lua(lua)).collect()
}

/// Adds `item` to a collection with `add`, which counts its own reference to it.
fn add(
    shared: &Rc<Shared>,
    heap: &mut Heap,
    item: &Value,
    add: impl FnOnce(&mut Heap, lunaferra_vm::Value) -> Result<(), ErrorKind>,
) -> Result<(), Fault> {
    item.to_counted(shared, heap).and_then(|item| {
        let added = add(heap, item);
        heap.release(item).and(added).map_err(Fault::Vm)
    })
}

/// Returns each step of a walk that `step` takes from `nil`, until it returns `None`, as `next`
/// walks a table or a set. Each step is a pair of counted references that the caller owns, whose
/// first is where the next step starts.
fn walk(
    mut step: impl FnMut(
        lunaferra_vm::Value,
    ) -> Result<Option<(lunaferra_vm::Value, lunaferra_vm::Value)>, ErrorKind>,
) -> Result<Vec<(lunaferra_vm::Value, lunaferra_vm::Value)>, Fault> {
    let mut steps = Vec::new();
    let mut next = step(lunaferra_vm::Value::Nil);
    while let Ok(Some(found)) = next {
        steps.push(found);
        next = step(found.0);
    }
    next.map(|_| steps).map_err(Fault::Vm)
}
