//! Userdata: a host's Rust value that scripts use as a Lua value, with the methods, fields, and
//! metamethods that its [`UserData`] type gives it, and [`UserDataRef`], the host's handle to one.
//! It is a module of its own because each userdata type builds a metatable of Rust functions, once
//! for each state, from what [`UserData::add_methods`] adds.

use std::any::{Any, TypeId};
use std::cell::{Ref as Borrowed, RefCell, RefMut};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use lunaferra_vm::{Arenas, Event};

use crate::error::Fault;
use crate::function::{Raw, create_raw, raw};
use crate::handle::Ref;
use crate::state::{State, create_table, within};
use crate::{
    Context, Error, FromLua, FromLuaMulti, Function, IntoLua, IntoLuaMulti, Table, Type, TypeInfo,
    TypeInfoMulti, Types, Value, Values,
};

/// A Rust type whose values scripts use as userdata, with the methods, fields, and metamethods
/// that [`UserData::add_methods`] gives them.
///
/// [`Lua::create_userdata`](crate::Lua::create_userdata) moves a value of the type into a state
/// and returns a [`UserDataRef`] to it, and a Rust function can return the value itself, which
/// converts the same way. `type` gives `userdata` for it, and `tostring` writes it with the type's
/// [`NAME`](UserData::NAME) and its object ID, as in `Point: #1` (ADR-0019: object IDs in place of
/// addresses).
///
/// Each state builds the type's metatable the first time it makes a value of the type, and gives
/// it to every value of the type it makes after. The metatable holds the type's name as `__name`;
/// when the type has a field, a method, or an `__index` metamethod, a Rust function as `__index`
/// that reads the fields and finds the methods; when it has a setter or a `__newindex` metamethod,
/// one as `__newindex` that writes the fields; and the other metamethods. The state keeps it until
/// it is dropped.
///
/// A value's Rust data isn't counted in the state's bytes, as a Rust function's closure isn't, and
/// the loop collector can't see a handle inside it: a value keeps the Lua values it needs in its
/// [user values](UserData::USER_VALUES) instead.
///
/// Its Lunaferra type, as [`TypeInfo`] gives it, is its [`NAME`](UserData::NAME), and an
/// [`Api`](crate::Api) lists the type with [`Api::userdata`](crate::Api::userdata).
///
/// ```
/// use lunaferra::{Error, Lua, MetaMethod, Options, UserData, UserDataMethods};
///
/// struct Point {
///     x: f64,
///     y: f64,
/// }
///
/// impl UserData for Point {
///     const NAME: &'static str = "Point";
///
///     fn add_methods(methods: &mut UserDataMethods<Self>) {
///         methods.add_getter("x", |_, point| Ok(point.x));
///         methods.add_setter("x", |_, point, x: f64| {
///             point.x = x;
///             Ok(())
///         });
///         methods.add_method("length", |_, point, ()| Ok(point.x.hypot(point.y)));
///         methods.add_method_mut("scale", |_, point, factor: f64| {
///             point.x *= factor;
///             point.y *= factor;
///             Ok(())
///         });
///         methods.add_meta_method(MetaMethod::Tostring, |_, point, ()| {
///             Ok(format!("({}, {})", point.x, point.y))
///         });
///     }
/// }
///
/// # fn main() -> Result<(), Error> {
/// let mut lua = Lua::new(Options::default())?;
/// let point = lua.create_userdata(Point { x: 3.0, y: 4.0 })?;
/// lua.globals()?.raw_set(&mut lua, "point", point.clone())?;
/// let length: f64 = lua.load("point.x = 6.0 point:scale(0.5) return point:length()").eval()?;
/// assert_eq!(length, 3.0_f64.hypot(2.0));
/// assert_eq!(point.borrow::<Point>()?.x, 3.0);
/// assert_eq!(lua.load("return type(point), tostring(point)").eval::<(String, String)>()?,
///     ("userdata".to_owned(), "(3, 2)".to_owned()));
/// # Ok(())
/// # }
/// ```
pub trait UserData: Sized + 'static {
    /// The type's name, which its metatable holds as `__name`: `tostring` writes a value of the
    /// type as `Point: #1`, unless it has a `__tostring` metamethod, and a method called on
    /// another value raises `calling 'length' on bad self (Point expected, got table)`.
    const NAME: &'static str;

    /// How many user values each value of the type has, each `nil` until the host sets it with
    /// [`UserDataRef::set_user_value`]. A user value holds a Lua value that the Rust value needs,
    /// such as a callback, as a counted reference that the loop collector sees, so a loop through
    /// it is freed once nothing else holds it. The default is none.
    const USER_VALUES: u16 = 0;

    /// Adds the type's methods, fields, and metamethods to `methods`, which a state calls once, the
    /// first time it makes a value of the type. The default adds none, so a script can only pass
    /// the value around, compare it, and write it with `tostring`.
    fn add_methods(_methods: &mut UserDataMethods<Self>) {}
}

/// A getter of a field, as a state runs it: it borrows the Rust value, and converts the field's
/// value.
type Getter<T> = Box<dyn Fn(&mut Context<'_>, &RefCell<T>) -> Result<Value, Error>>;

/// A setter of a field, as a state runs it: it converts the value, and borrows the Rust value
/// mutably to set it.
type Setter<T> = Box<dyn Fn(&mut Context<'_>, &RefCell<T>, Value) -> Result<(), Error>>;

/// What a [`UserData`] type gives its values: methods, fields that read and write the Rust value,
/// and metamethods, which [`UserData::add_methods`] adds.
///
/// Each is a Rust function that gets its call's [`Context`], as
/// [`Lua::create_function`](crate::Lua::create_function)'s functions do, with its arguments
/// converted through [`FromLuaMulti`] and its results through [`IntoLuaMulti`], and an argument
/// that its type can't hold raises the error that PUC-Rio's `luaL_argerror` writes. A method or a
/// metamethod also gets the Rust value of the userdata it was called on, borrowed. A method, a
/// field, or a metamethod added with the name or the event of an earlier one replaces it.
pub struct UserDataMethods<T> {
    /// The methods, by name.
    methods: BTreeMap<Vec<u8>, Raw>,
    /// The getters of the fields, by name.
    getters: BTreeMap<Vec<u8>, Getter<T>>,
    /// The setters of the fields, by name.
    setters: BTreeMap<Vec<u8>, Setter<T>>,
    /// The metamethods, by their keys in the metatable, such as `__add`.
    metamethods: BTreeMap<&'static [u8], Raw>,
}

impl<T> fmt::Debug for UserDataMethods<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserDataMethods").finish_non_exhaustive()
    }
}

impl<T: UserData> UserDataMethods<T> {
    /// Returns a description with nothing in it.
    const fn new() -> Self {
        Self {
            methods: BTreeMap::new(),
            getters: BTreeMap::new(),
            setters: BTreeMap::new(),
            metamethods: BTreeMap::new(),
        }
    }

    /// Adds the method `name`, which a script calls as `value:name(...)`. `method` gets the Rust
    /// value, borrowed, and the arguments after the userdata, converted into `A`.
    ///
    /// A call on a value that isn't of the type raises
    /// `calling 'name' on bad self (Point expected, got number)`, and a call while a mutable
    /// method of the same value runs raises the message of [`Error::Borrowed`].
    pub fn add_method<A, R, F>(&mut self, name: &str, method: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, &T, A) -> Result<R, Error> + 'static,
    {
        self.methods
            .insert(name.as_bytes().to_vec(), shared_method(method));
    }

    /// Adds the method `name`, as [`UserDataMethods::add_method`] does, but with the Rust value
    /// borrowed mutably. A call while another method of the same value runs raises the message of
    /// [`Error::Borrowed`].
    pub fn add_method_mut<A, R, F>(&mut self, name: &str, method: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, &mut T, A) -> Result<R, Error> + 'static,
    {
        self.methods
            .insert(name.as_bytes().to_vec(), mutable_method(method));
    }

    /// Adds a getter for the field `name`, which a script reads as `value.name`: `getter` gets the
    /// Rust value, borrowed, and returns the field's value. A field with a getter hides a method
    /// of the same name.
    pub fn add_getter<R, F>(&mut self, name: &str, getter: F)
    where
        R: IntoLua,
        F: Fn(&mut Context<'_>, &T) -> Result<R, Error> + 'static,
    {
        let getter: Getter<T> = Box::new(move |cx, data| {
            shared(data)
                .and_then(|data| getter(cx, &data))
                .and_then(|value| value.into_lua(cx))
        });
        self.getters.insert(name.as_bytes().to_vec(), getter);
    }

    /// Adds a setter for the field `name`, which a script writes as `value.name = x`: `setter`
    /// gets the Rust value, borrowed mutably, and `x` converted into `V`.
    ///
    /// A value that `V` can't hold raises `bad value for field 'name' of Point (` and the
    /// conversion's message and `)`. A field without a setter can't be written: a script that
    /// tries raises `Point has no field 'name' to set`, unless the type has a `__newindex`
    /// metamethod, which then gets the assignment.
    pub fn add_setter<V, F>(&mut self, name: &str, setter: F)
    where
        V: FromLua,
        F: Fn(&mut Context<'_>, &mut T, V) -> Result<(), Error> + 'static,
    {
        let field = name.to_owned();
        let setter: Setter<T> = Box::new(move |cx, data, value| {
            V::from_lua(value, cx)
                .map_err(|error| {
                    Error::runtime(format!(
                        "bad value for field '{field}' of {} ({error})",
                        T::NAME
                    ))
                })
                .and_then(|value| exclusive(data).and_then(|mut data| setter(cx, &mut data, value)))
        });
        self.setters.insert(name.as_bytes().to_vec(), setter);
    }

    /// Adds the metamethod for `event`, which gets the Rust value of its first argument, borrowed,
    /// and the arguments after it, converted into `A`.
    ///
    /// An `__index` metamethod gets each key that names no field or method, and a `__newindex`
    /// metamethod each assignment to a field without a setter. A metamethod of an operator gets
    /// its operands in order, so one whose userdata may be the second operand, as in `1 + point`,
    /// is added with [`UserDataMethods::add_meta_function`].
    pub fn add_meta_method<A, R, F>(&mut self, event: MetaMethod, method: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, &T, A) -> Result<R, Error> + 'static,
    {
        self.metamethods.insert(event.key(), shared_method(method));
    }

    /// Adds the metamethod for `event`, as [`UserDataMethods::add_meta_method`] does, but with the
    /// Rust value borrowed mutably.
    pub fn add_meta_method_mut<A, R, F>(&mut self, event: MetaMethod, method: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, &mut T, A) -> Result<R, Error> + 'static,
    {
        self.metamethods.insert(event.key(), mutable_method(method));
    }

    /// Adds the metamethod for `event` as a function of all its arguments, converted into `A`,
    /// such as an `__add` that takes `(Value, Value)`, since either operand may be the userdata.
    /// [`UserDataRef::borrow`] reads the Rust value of a userdata among them.
    pub fn add_meta_function<A, R, F>(&mut self, event: MetaMethod, function: F)
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
    {
        self.metamethods.insert(event.key(), raw(function));
    }
}

/// A metamethod event, such as [`MetaMethod::Add`] for `__add`, which
/// [`UserDataMethods::add_meta_method`] adds a metamethod for.
pub use lunaferra_vm::Event as MetaMethod;

/// Returns `method` as a function whose first argument is a userdata of the type `T`, whose Rust
/// value it borrows.
fn shared_method<T, A, R, F>(method: F) -> Raw
where
    T: UserData,
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Context<'_>, &T, A) -> Result<R, Error> + 'static,
{
    raw(move |cx, this: This<T, A>| {
        shared(&this.data).and_then(|data| method(cx, &data, this.args))
    })
}

/// Returns `method` as a function whose first argument is a userdata of the type `T`, whose Rust
/// value it borrows mutably.
fn mutable_method<T, A, R, F>(method: F) -> Raw
where
    T: UserData,
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Context<'_>, &mut T, A) -> Result<R, Error> + 'static,
{
    raw(move |cx, this: This<T, A>| {
        exclusive(&this.data).and_then(|mut data| method(cx, &mut data, this.args))
    })
}

/// Borrows `data`, the Rust value of a userdata of the type `T`.
fn shared<T: UserData>(data: &RefCell<T>) -> Result<Borrowed<'_, T>, Error> {
    data.try_borrow().or(Err(Error::Borrowed(T::NAME)))
}

/// Borrows `data`, the Rust value of a userdata of the type `T`, mutably.
fn exclusive<T: UserData>(data: &RefCell<T>) -> Result<RefMut<'_, T>, Error> {
    data.try_borrow_mut().or(Err(Error::Borrowed(T::NAME)))
}

/// The arguments of a call of a method or a metamethod: the userdata it was called on, the Rust
/// value of the type `T` that the userdata holds, and the arguments after it, converted into `A`.
struct This<T, A> {
    /// The userdata.
    userdata: UserDataRef,
    /// Its Rust value.
    data: Rc<RefCell<T>>,
    /// The arguments after it.
    args: A,
}

impl<T: UserData, A: TypeInfoMulti> TypeInfoMulti for This<T, A> {
    /// Returns the type `T`, then `A`'s types.
    fn type_info_multi() -> Types {
        let Types { mut values, rest } = A::type_info_multi();
        values.insert(0, T::type_info());
        Types::new(values, rest)
    }
}

impl<T: UserData, A: FromLuaMulti> FromLuaMulti for This<T, A> {
    /// Converts the first value, which must be a userdata of the type `T`, and then the rest.
    fn from_lua_multi<S: State>(values: &mut Values, lua: &mut S) -> Result<Self, Error> {
        let found = match values.next_value() {
            Value::UserData(userdata) => userdata
                .downcast::<T>()
                .map(|data| (userdata, data))
                .ok_or("userdata"),
            other => Err(other.type_name()),
        };
        found
            .map_err(|from| Error::FromLua { from, to: T::NAME })
            .and_then(|(userdata, data)| {
                A::from_lua_multi(values, lua).map(|args| Self {
                    userdata,
                    data,
                    args,
                })
            })
    }
}

/// Returns the bytes of `key` when it is a string, which may name a field or a method.
const fn field_name(key: &Value) -> Option<&Vec<u8>> {
    match key {
        Value::String(name) => Some(name),
        _ => None,
    }
}

/// What the `__index` of a type's metatable reads: the getters of its fields and its methods, by
/// name, and the `__index` metamethod the type gave, for every other key.
struct Index<T> {
    /// The getters of the fields.
    getters: BTreeMap<Vec<u8>, Getter<T>>,
    /// The methods, each a function in the state.
    methods: BTreeMap<Vec<u8>, Function>,
    /// The type's `__index` metamethod.
    fallback: Option<Function>,
}

impl<T: UserData> Index<T> {
    /// Returns whether there is nothing to read, so the metatable needs no `__index`.
    fn is_empty(&self) -> bool {
        self.getters.is_empty() && self.methods.is_empty() && self.fallback.is_none()
    }

    /// Returns the value of the key in `this`: a field's, which its getter reads, a method, or what
    /// the type's `__index` metamethod returns, or else `nil`.
    fn get(&self, cx: &mut Context<'_>, this: This<T, Value>) -> Result<Value, Error> {
        let name = field_name(&this.args);
        let getter = name.and_then(|name| self.getters.get(name));
        let method = name.and_then(|name| self.methods.get(name));
        match (getter, method, &self.fallback) {
            (Some(getter), _, _) => getter(cx, &this.data),
            (None, Some(method), _) => Ok(Value::Function(method.clone())),
            (None, None, Some(fallback)) => fallback.call(cx, (this.userdata, this.args)),
            (None, None, None) => Ok(Value::Nil),
        }
    }
}

/// What the `__newindex` of a type's metatable writes: the setters of its fields, by name, and the
/// `__newindex` metamethod the type gave, for every other key.
struct NewIndex<T> {
    /// The setters of the fields.
    setters: BTreeMap<Vec<u8>, Setter<T>>,
    /// The type's `__newindex` metamethod.
    fallback: Option<Function>,
}

impl<T: UserData> NewIndex<T> {
    /// Returns whether there is nothing to write, so the metatable needs no `__newindex`.
    fn is_empty(&self) -> bool {
        self.setters.is_empty() && self.fallback.is_none()
    }

    /// Sets the field that the key in `this` names to the value after it, with its setter, or
    /// passes the assignment to the type's `__newindex` metamethod, or else raises an error.
    fn set(&self, cx: &mut Context<'_>, this: This<T, (Value, Value)>) -> Result<(), Error> {
        let This {
            userdata,
            data,
            args: (key, value),
        } = this;
        let setter = field_name(&key).and_then(|name| self.setters.get(name));
        match (setter, &self.fallback) {
            (Some(setter), _) => setter(cx, &data, value),
            (None, Some(fallback)) => fallback.call(cx, (userdata, key, value)),
            (None, None) => Err(Error::runtime(match &key {
                Value::String(name) => format!(
                    "{} has no field '{}' to set",
                    T::NAME,
                    String::from_utf8_lossy(name)
                ),
                other => format!(
                    "{} has no field to set at a {} key",
                    T::NAME,
                    other.type_name()
                ),
            })),
        }
    }
}

/// A userdata in a state: a host's Rust value of a [`UserData`] type, which
/// [`Lua::create_userdata`](crate::Lua::create_userdata) makes.
///
/// Clones refer to the same userdata, and `==` is true for handles to the same one. The userdata
/// lives while a handle to it does; dropping the last one lets the state release it at its next
/// operation, and does nothing once the state is gone. The Rust value lives while the userdata or
/// a handle to it does, so [`UserDataRef::borrow`] reads it even after the state is dropped.
#[derive(Clone, Debug)]
pub struct UserDataRef {
    /// The counted reference to the userdata.
    pub(crate) reference: Ref,
    /// The Rust value, a `RefCell` of the type's value, which the userdata holds too.
    data: Rc<dyn Any>,
}

impl PartialEq for UserDataRef {
    /// Two handles are equal when they refer to the same userdata of the same state.
    fn eq(&self, other: &Self) -> bool {
        self.reference == other.reference
    }
}

impl Eq for UserDataRef {}

impl UserDataRef {
    /// Returns a handle that takes over `reference`, to a userdata whose Rust value is `data`.
    pub(crate) fn new(reference: Ref, data: Rc<dyn Any>) -> Self {
        Self { reference, data }
    }

    /// Returns the handle that `value` holds.
    pub(crate) fn of(value: Value) -> Result<Self, Error> {
        match value {
            Value::UserData(userdata) => Ok(userdata),
            other => Err(Error::FromLua {
                from: other.type_name(),
                to: "UserDataRef",
            }),
        }
    }

    /// Returns the Rust value when it is of the type `T`.
    fn downcast<T: UserData>(&self) -> Option<Rc<RefCell<T>>> {
        Rc::clone(&self.data).downcast().ok()
    }

    /// Returns the Rust value's cell when it is of the type `T`.
    fn cell<T: UserData>(&self) -> Result<&RefCell<T>, Error> {
        self.data.downcast_ref().ok_or(Error::FromLua {
            from: "userdata",
            to: T::NAME,
        })
    }

    /// Returns the Rust value, borrowed, when it is of the type `T`. It needs no state, since the
    /// Rust value isn't in the state's heap.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FromLua`], with the type's [`NAME`](UserData::NAME), when the value isn't
    /// of the type `T`, and [`Error::Borrowed`] while it is borrowed mutably, as a mutable method
    /// that is running borrows it.
    pub fn borrow<T: UserData>(&self) -> Result<Borrowed<'_, T>, Error> {
        self.cell().and_then(shared)
    }

    /// Returns the Rust value, borrowed mutably, when it is of the type `T`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FromLua`], with the type's [`NAME`](UserData::NAME), when the value isn't
    /// of the type `T`, and [`Error::Borrowed`] while it is borrowed, as a method that is running
    /// borrows it.
    pub fn borrow_mut<T: UserData>(&self) -> Result<RefMut<'_, T>, Error> {
        self.cell().and_then(exclusive)
    }

    /// Returns the userdata's user value `n`, counted from 0, converted into `V`: `nil` past the
    /// last of its [`UserData::USER_VALUES`], as `lua_getiuservalue` gives.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when the userdata isn't of `lua`'s
    /// state, and [`Error::FromLua`] when `V` can't hold the value.
    pub fn user_value<S: State, V: FromLua>(&self, lua: &mut S, n: u16) -> Result<V, Error> {
        within(lua, |shared, access| {
            let heap = access.heap();
            self.reference.handle_in(shared).and_then(|userdata| {
                heap.user_value(userdata, n)
                    .map(|value| value.unwrap_or(lunaferra_vm::Value::Nil))
                    .and_then(|value| heap.increment(value).map(|()| value))
                    .and_then(|value| Value::from_owned(shared, heap, value))
                    .map_err(Fault::Vm)
            })
        })
        .and_then(|value| V::from_lua(value, lua))
    }

    /// Sets the userdata's user value `n`, counted from 0, to `value`, and returns `true`, or
    /// returns `false` and changes nothing past the last of its [`UserData::USER_VALUES`], as
    /// `lua_setiuservalue` does.
    ///
    /// The userdata holds a counted reference to the value, which the loop collector sees: a
    /// table in a user value that holds the userdata in turn is freed by [`Lua::collect`] once no
    /// handle, global, or other object reaches either, and the userdata's `__gc` runs once.
    ///
    /// [`Lua::collect`]: crate::Lua::collect
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when the userdata or the value
    /// isn't of `lua`'s state, [`Error::Memory`] when the system refuses an allocation, and
    /// [`Error::Limit`] when one would pass the memory limit.
    pub fn set_user_value<S: State, V: IntoLua>(
        &self,
        lua: &mut S,
        n: u16,
        value: V,
    ) -> Result<bool, Error> {
        value.into_lua(lua).and_then(|value| {
            within(lua, |shared, access| {
                let heap = access.heap();
                self.reference.handle_in(shared).and_then(|userdata| {
                    value.to_counted(shared, heap).and_then(|value| {
                        let set = heap.set_user_value(userdata, n, value);
                        heap.release(value).and(set).map_err(Fault::Vm)
                    })
                })
            })
        })
    }
}

impl TypeInfo for UserDataRef {
    /// Returns `userdata`: a userdata of any type.
    fn type_info() -> Type {
        Type::Userdata
    }
}

impl FromLua for UserDataRef {
    /// Converts a userdata; any other value fails.
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        Self::of(value)
    }
}

impl IntoLua for UserDataRef {
    /// Returns the handle as a value.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::UserData(self))
    }
}

impl<T: UserData> TypeInfo for T {
    /// Returns the type's [`NAME`](UserData::NAME).
    fn type_info() -> Type {
        Type::Named(T::NAME)
    }
}

impl<T: UserData> IntoLua for T {
    /// Moves the Rust value into `lua`'s state as a new userdata, as
    /// [`Lua::create_userdata`](crate::Lua::create_userdata) does.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error> {
        create(lua, self).map(Value::UserData)
    }
}

/// Returns a new userdata in `state` that holds `value`, with the metatable of `T`.
pub(crate) fn create<T: UserData, S: State>(state: &mut S, value: T) -> Result<UserDataRef, Error> {
    metatable::<T, S>(state).and_then(|metatable| {
        within(state, |shared, access| {
            let heap = access.heap();
            let data: Rc<dyn Any> = Rc::new(RefCell::new(value));
            metatable.0.handle_in(shared).and_then(|metatable| {
                heap.create_userdata(data, T::USER_VALUES)
                    .and_then(|userdata| {
                        // The handle takes the userdata's reference over even when its metatable
                        // can't be set, so that dropping it releases the userdata.
                        let set = heap.set_metatable(userdata, Some(metatable));
                        Value::from_owned(shared, heap, userdata)
                            .and_then(|userdata| set.map(|()| userdata))
                    })
                    .map_err(Fault::Vm)
                    .and_then(|userdata| UserDataRef::of(userdata).map_err(Fault::Api))
            })
        })
    })
}

/// Returns the metatable of the type `T` in `state`: the one the state keeps, or else a new one,
/// which the state then keeps.
pub(crate) fn metatable<T: UserData, S: State>(state: &mut S) -> Result<Table, Error> {
    let shared = Rc::clone(state.parts().0);
    let id = TypeId::of::<T>();
    shared.metatable(id).map_or_else(
        || build::<T, S>(state).inspect(|table| shared.keep_metatable(id, table.clone())),
        Ok,
    )
}

/// Returns a new metatable for the type `T`, built from what its [`UserData::add_methods`] adds.
fn build<T: UserData, S: State>(state: &mut S) -> Result<Table, Error> {
    let mut parts = UserDataMethods::new();
    T::add_methods(&mut parts);
    let UserDataMethods {
        methods,
        getters,
        setters,
        mut metamethods,
    } = parts;
    let index = metamethods.remove(Event::Index.key());
    let new_index = metamethods.remove(Event::NewIndex.key());
    create_table(state).and_then(|table| {
        table
            .raw_set(state, Event::Name.key(), T::NAME)
            .and_then(|()| {
                let methods = methods
                    .into_iter()
                    .map(|(name, method)| create_raw(state, method).map(|method| (name, method)))
                    .collect::<Result<_, _>>();
                methods.and_then(|methods| {
                    function(state, index).map(|fallback| Index {
                        getters,
                        methods,
                        fallback,
                    })
                })
            })
            .and_then(|index| {
                let get = (!index.is_empty())
                    .then(|| raw(move |cx, this: This<T, Value>| index.get(cx, this)));
                install(state, &table, Event::Index, get)
            })
            .and_then(|()| function(state, new_index))
            .and_then(|fallback| {
                let new_index = NewIndex { setters, fallback };
                let set = (!new_index.is_empty())
                    .then(|| raw(move |cx, this: This<T, (Value, Value)>| new_index.set(cx, this)));
                install(state, &table, Event::NewIndex, set)
            })
            .and_then(|()| {
                metamethods.into_iter().try_for_each(|(key, metamethod)| {
                    create_raw(state, metamethod)
                        .and_then(|metamethod| table.raw_set(state, key, metamethod))
                })
            })
            .map(|()| table)
    })
}

/// Returns a new function in `state` that runs `function`, if there is one.
fn function<S: State>(state: &mut S, function: Option<Raw>) -> Result<Option<Function>, Error> {
    function
        .map(|function| create_raw(state, function))
        .transpose()
}

/// Sets the metamethod for `event` in `table` to a new function that runs `function`, if there is
/// one.
fn install<S: State>(
    state: &mut S,
    table: &Table,
    event: Event,
    function: Option<Raw>,
) -> Result<(), Error> {
    function.map_or(Ok(()), |function| {
        create_raw(state, function).and_then(|function| table.raw_set(state, event.key(), function))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A userdata type with no methods.
    struct Point;

    impl UserData for Point {
        const NAME: &'static str = "Point";
    }

    #[test]
    fn a_method_s_types_start_with_its_userdata_type() {
        assert_eq!(
            This::<Point, (i64, Option<String>)>::type_info_multi(),
            Types::new(
                vec![
                    Type::Named("Point"),
                    Type::Integer,
                    Type::Optional(Box::new(Type::String)),
                ],
                None,
            )
        );
        assert_eq!(
            This::<Point, crate::Variadic<f64>>::type_info_multi(),
            Types::new(vec![Type::Named("Point")], Some(Type::Number))
        );
    }
}
