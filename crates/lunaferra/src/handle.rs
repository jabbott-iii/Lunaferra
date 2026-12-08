//! Handles: the host's references to a state's tables, functions, lists, tuples, sets, and
//! threads, which keep their objects alive and check their state when used (ADR-0034: handles with
//! no lifetime, checked against their state). It is a module of its own because each handle type
//! shares the same counted reference and the same checks.

use std::rc::{Rc, Weak};

use lunaferra_vm::{Arenas, Handle, Heap};

use crate::error::Fault;
use crate::multi::call;
use crate::state::{Shared, State, within};
use crate::{Error, FromLua, FromLuaMulti, IntoLua, IntoLuaMulti, Type, TypeInfo, Value, Values};

/// A counted reference to an object in a state's heap, with a weak link to the state. Clones share
/// the one reference, which the last of them queues for its state to release when dropped.
#[derive(Clone, Debug)]
pub(crate) struct Ref(Rc<Counted>);

/// What every clone of a [`Ref`] shares.
#[derive(Debug)]
struct Counted {
    /// The object's handle in its heap, whose counted reference this holds.
    handle: Handle,
    /// Makes the VM's value of the handle, of the object's type, such as
    /// `lunaferra_vm::Value::Table`.
    value: fn(Handle) -> lunaferra_vm::Value,
    /// The state the object is in.
    state: Weak<Shared>,
}

impl Drop for Counted {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            state.release((self.value)(self.handle));
        }
    }
}

impl Ref {
    /// Returns a handle to the object `handle` names in the state `shared` links to, of the type
    /// that `value` makes, which takes over a counted reference to it.
    pub(crate) fn new(
        shared: &Rc<Shared>,
        handle: Handle,
        value: fn(Handle) -> lunaferra_vm::Value,
    ) -> Self {
        Self(Rc::new(Counted {
            handle,
            value,
            state: Rc::downgrade(shared),
        }))
    }

    /// Returns the object's handle, uncounted, once its state is checked to be the one `shared`
    /// links to.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] when the object's state was dropped, and
    /// [`Error::WrongState`] when it is another state.
    pub(crate) fn handle_in(&self, shared: &Rc<Shared>) -> Result<Handle, Fault> {
        if self.0.state.strong_count() == 0 {
            Err(Fault::Api(Error::StateDropped))
        } else if self.0.state.as_ptr() == Rc::as_ptr(shared) {
            Ok(self.0.handle)
        } else {
            Err(Fault::Api(Error::WrongState))
        }
    }

    /// Returns the link to the object's state, unless the state was dropped.
    pub(crate) fn state(&self) -> Option<Rc<Shared>> {
        self.0.state.upgrade()
    }

    /// Returns the object's value, uncounted, once its state is checked as [`Ref::handle_in`]
    /// checks it.
    pub(crate) fn value_in(&self, shared: &Rc<Shared>) -> Result<lunaferra_vm::Value, Fault> {
        self.handle_in(shared).map(self.0.value)
    }

    /// Returns the object's value as a new counted reference that the caller owns, once its state
    /// is checked as [`Ref::handle_in`] checks it.
    pub(crate) fn counted(
        &self,
        shared: &Rc<Shared>,
        heap: &mut Heap,
    ) -> Result<lunaferra_vm::Value, Fault> {
        self.value_in(shared)
            .and_then(|value| heap.increment(value).map(|()| value).map_err(Fault::Vm))
    }
}

impl PartialEq for Ref {
    /// Two references are equal when they refer to the same object of the same state.
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0.state, &other.0.state)
            && (self.0.value)(self.0.handle) == (other.0.value)(other.0.handle)
    }
}

impl Eq for Ref {}

/// Defines a handle type that holds a [`Ref`], with its conversions.
macro_rules! handle {
    ($(#[$doc:meta])* $name:ident, $variant:ident, $type:expr) => {
        $(#[$doc])*
        ///
        /// Clones refer to the same object, and `==` is true for handles to the same object. The
        /// object lives while a handle to it does; dropping the last one lets the state release
        /// it at its next operation, and does nothing once the state is gone.
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name(pub(crate) Ref);

        impl $name {
            /// Returns the handle that `value` holds.
            pub(crate) fn of(value: Value) -> Result<Self, Error> {
                match value {
                    Value::$variant(handle) => Ok(handle),
                    other => Err(Error::FromLua {
                        from: other.type_name(),
                        to: stringify!($name),
                    }),
                }
            }
        }

        impl TypeInfo for $name {
            /// Returns the Lunaferra type of the handle's values.
            fn type_info() -> Type {
                $type
            }
        }

        impl FromLua for $name {
            /// Converts a value of the handle's type; any other value fails.
            fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
                Self::of(value)
            }
        }

        impl IntoLua for $name {
            /// Returns the handle as a value.
            fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
                Ok(Value::$variant(self))
            }
        }

    };
}

handle!(
    /// A table in a state.
    Table,
    Table,
    Type::Table
);
handle!(
    /// A function in a state: a Lua function, or a native function such as `print` or a Rust
    /// function that [`Lua::create_function`](crate::Lua::create_function) made.
    Function,
    Function,
    Type::Function
);
handle!(
    /// A list in a state: a sequence of values, `nil` included, that can grow and change
    /// (ADR-0025: lists, tuples, and sets beside tables).
    List,
    List,
    Type::List(Box::new(Type::Any))
);
handle!(
    /// A tuple in a state: a sequence of values, `nil` included, that never changes.
    Tuple,
    Tuple,
    Type::Tuple
);
handle!(
    /// A set in a state: distinct values, in an order the hash seed fixes.
    Set,
    Set,
    Type::Set(Box::new(Type::Any))
);
handle!(
    /// A thread in a state: a coroutine, which
    /// [`Lua::create_thread`](crate::Lua::create_thread) makes.
    Thread,
    Thread,
    Type::Thread
);

impl Table {
    /// Returns the value of `key` in the table, without metamethods, as `rawget` reads it,
    /// converted into `V`: `nil` when the table has none.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when the table or the key isn't of
    /// `lua`'s state, a [`RuntimeError`](crate::RuntimeError) for a key that can't be hashed, such
    /// as a list, and [`Error::FromLua`] when `V` can't hold the value.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options, Table};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let config: Table = lua.load("return {width = 640, [0] = 'first'}").eval()?;
    /// let width: i64 = config.raw_get(&mut lua, "width")?;
    /// let first: String = config.raw_get(&mut lua, 0)?;
    /// let height: Option<i64> = config.raw_get(&mut lua, "height")?;
    /// assert_eq!((width, first, height), (640, "first".to_owned(), None));
    /// # Ok(())
    /// # }
    /// ```
    pub fn raw_get<S: State, K: IntoLua, V: FromLua>(
        &self,
        lua: &mut S,
        key: K,
    ) -> Result<V, Error> {
        key.into_lua(lua)
            .and_then(|key| {
                within(lua, |shared, access| {
                    let heap = access.heap();
                    self.0.handle_in(shared).and_then(|table| {
                        key.to_counted(shared, heap).and_then(|key| {
                            let value = heap.table_get(table, key);
                            heap.release(key)
                                .and(value)
                                .and_then(|value| Value::from_owned(shared, heap, value))
                                .map_err(Fault::Vm)
                        })
                    })
                })
            })
            .and_then(|value| V::from_lua(value, lua))
    }

    /// Sets the value of `key` in the table to `value`, without metamethods, as `rawset` does.
    /// Setting `nil` removes the entry.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when the table, the key, or the
    /// value isn't of `lua`'s state, and a [`RuntimeError`](crate::RuntimeError) for a key that is
    /// `nil` or NaN, or that can't be hashed, such as a list.
    pub fn raw_set<S: State, K: IntoLua, V: IntoLua>(
        &self,
        lua: &mut S,
        key: K,
        value: V,
    ) -> Result<(), Error> {
        key.into_lua(lua)
            .and_then(|key| value.into_lua(lua).map(|value| (key, value)))
            .and_then(|(key, value)| {
                within(lua, |shared, access| {
                    let heap = access.heap();
                    self.0
                        .handle_in(shared)
                        .and_then(|table| store(shared, heap, table, &key, &value))
                })
            })
    }
}

/// Sets the value of `key` in `table` to `value`, without metamethods.
pub(crate) fn store(
    shared: &Rc<Shared>,
    heap: &mut Heap,
    table: Handle,
    key: &Value,
    value: &Value,
) -> Result<(), Fault> {
    key.to_counted(shared, heap).and_then(|key| {
        let stored = value.to_counted(shared, heap).and_then(|value| {
            let stored = heap.table_set(table, key, value);
            heap.release(value).and(stored).map_err(Fault::Vm)
        });
        heap.release(key).map_err(Fault::Vm).and(stored)
    })
}

impl Function {
    /// Calls the function with `args` and returns its results, converted into `R`: one Rust type
    /// for the first result, or a tuple of them for several, as [`FromLuaMulti`] describes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when the function or an argument
    /// isn't of `lua`'s state, the error that the call raised and nothing in it caught,
    /// [`Error::Limit`] when a limit of the state's stops it, and [`Error::FromLua`] when `R` can't
    /// hold the results.
    ///
    /// ```
    /// use lunaferra::{Error, Function, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let divide: Function = lua.load("return function(a, b) return a // b, a % b end").eval()?;
    /// let (quotient, remainder): (i64, i64) = divide.call(&mut lua, (17, 5))?;
    /// assert_eq!((quotient, remainder), (3, 2));
    /// # Ok(())
    /// # }
    /// ```
    pub fn call<S: State, A: IntoLuaMulti, R: FromLuaMulti>(
        &self,
        lua: &mut S,
        args: A,
    ) -> Result<R, Error> {
        args.into_lua_multi(lua)
            .and_then(|args| {
                within(lua, |shared, access| {
                    self.0
                        .value_in(shared)
                        .and_then(|function| call(shared, access, function, &args))
                })
            })
            .and_then(|results| R::from_lua_multi(&mut Values::new(results), lua))
    }
}
