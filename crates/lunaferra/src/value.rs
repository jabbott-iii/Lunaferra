//! The values that pass between the host and a state, and their conversion from and into Rust
//! types: [`Value`], [`FromLua`], and [`IntoLua`], with the conversions of the types that hold one
//! value. They are a module of their own because every part of the API that hands a Lua value
//! across goes through them.

use std::rc::Rc;

use lunaferra_vm::{Arenas, Heap};

use crate::error::Fault;
use crate::handle::Ref;
use crate::state::{Shared, State};
use crate::{
    Error, ErrorKind, Function, List, Set, Table, Thread, Tuple, Type, TypeInfo, UserDataRef,
};

/// A Lua value that the host gets from a state or gives one: `nil`, a boolean, a number, a
/// string, or a handle to a table, a function, a list, a tuple, a set, a userdata, or a thread.
///
/// A string's bytes are a copy, which the host owns, as a string never changes. Any other object
/// is a handle with no lifetime, which keeps the object alive and is checked against its state when
/// used (ADR-0034). `==` compares numbers and strings by value and handles by the object they
/// refer to, so `Integer(1)` and `Float(1.0)` differ, as the variants do.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// `nil`.
    Nil,
    /// `true` or `false`.
    Boolean(bool),
    /// An integer, a 64-bit two's complement number.
    Integer(i64),
    /// A float, a 64-bit IEEE 754 number.
    Float(f64),
    /// A string's bytes, which need not be valid UTF-8.
    String(Vec<u8>),
    /// A table.
    Table(Table),
    /// A function: a Lua function, a native function, or a Rust function.
    Function(Function),
    /// A list.
    List(List),
    /// A tuple.
    Tuple(Tuple),
    /// A set.
    Set(Set),
    /// A userdata: a host's Rust value of a [`UserData`](crate::UserData) type.
    UserData(UserDataRef),
    /// A thread.
    Thread(Thread),
}

impl Value {
    /// Returns the name of the value's type, as `type` gives it: `nil`, `boolean`, `number`,
    /// `string`, `table`, `function`, `list`, `tuple`, `set`, `userdata`, or `thread`.
    ///
    /// ```
    /// use lunaferra::Value;
    ///
    /// assert_eq!(Value::Float(0.5).type_name(), "number");
    /// assert_eq!(Value::String(b"text".to_vec()).type_name(), "string");
    /// ```
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Boolean(_) => "boolean",
            Self::Integer(_) | Self::Float(_) => "number",
            Self::String(_) => "string",
            Self::Table(_) => "table",
            Self::Function(_) => "function",
            Self::List(_) => "list",
            Self::Tuple(_) => "tuple",
            Self::Set(_) => "set",
            Self::UserData(_) => "userdata",
            Self::Thread(_) => "thread",
        }
    }

    /// Returns the VM's `value`, a counted reference that the caller owned, as a [`Value`]: a
    /// string's bytes copied, and the string released; any other object as a handle that takes the
    /// reference over.
    pub(crate) fn from_owned(
        shared: &Rc<Shared>,
        heap: &mut Heap,
        value: lunaferra_vm::Value,
    ) -> Result<Self, ErrorKind> {
        use lunaferra_vm::Value as Vm;
        let handle = |handle, variant| Ref::new(shared, handle, variant);
        match value {
            Vm::Boolean(boolean) => Ok(Self::Boolean(boolean)),
            Vm::Integer(integer) => Ok(Self::Integer(integer)),
            Vm::Float(float) => Ok(Self::Float(float)),
            Vm::String(string) => heap
                .string_bytes(string)
                .map(<[u8]>::to_vec)
                .and_then(|bytes| heap.release(value).map(|()| Self::String(bytes))),
            Vm::Table(table) => Ok(Self::Table(Table(handle(table, Vm::Table)))),
            Vm::Function(function) => Ok(Self::Function(Function(handle(function, Vm::Function)))),
            Vm::Native(native) => Ok(Self::Function(Function(handle(native, Vm::Native)))),
            Vm::List(list) => Ok(Self::List(List(handle(list, Vm::List)))),
            Vm::Tuple(tuple) => Ok(Self::Tuple(Tuple(handle(tuple, Vm::Tuple)))),
            Vm::Set(set) => Ok(Self::Set(Set(handle(set, Vm::Set)))),
            Vm::Userdata(userdata) => heap.userdata(userdata).map(|data| {
                Self::UserData(UserDataRef::new(
                    handle(userdata, Vm::Userdata),
                    Rc::clone(data),
                ))
            }),
            Vm::Thread(thread) => Ok(Self::Thread(Thread(handle(thread, Vm::Thread)))),
            // `nil`, and the mark of an unassigned local, which no script or host sees.
            _ => Ok(Self::Nil),
        }
    }

    /// Returns the value as the VM's value in the state `shared` links to, as a new counted
    /// reference that the caller owns: a string made in `heap`, and a handle's object counted
    /// again once its state is checked.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] for a handle of another state, and
    /// the VM's error when a string can't be made.
    pub(crate) fn to_counted(
        &self,
        shared: &Rc<Shared>,
        heap: &mut Heap,
    ) -> Result<lunaferra_vm::Value, Fault> {
        use lunaferra_vm::Value as Vm;
        match self {
            Self::Nil => Ok(Vm::Nil),
            Self::Boolean(boolean) => Ok(Vm::Boolean(*boolean)),
            Self::Integer(integer) => Ok(Vm::Integer(*integer)),
            Self::Float(float) => Ok(Vm::Float(*float)),
            Self::String(bytes) => heap.create_string(bytes).map_err(Fault::Vm),
            Self::Table(Table(handle))
            | Self::Function(Function(handle))
            | Self::List(List(handle))
            | Self::Tuple(Tuple(handle))
            | Self::Set(Set(handle))
            | Self::Thread(Thread(handle))
            | Self::UserData(UserDataRef {
                reference: handle, ..
            }) => handle.counted(shared, heap),
        }
    }
}

/// A Rust type that a Lua value converts into, as [`Chunk::eval`](crate::Chunk::eval) converts a
/// chunk's result and a Rust function converts its arguments.
///
/// It is implemented for [`Value`], `bool`, `i64`, `f64`, `String`, `Vec<u8>` for a string's
/// bytes, `Option<T>`, `Vec<T>`, `HashSet<T>`, `HashMap<K, V>`, the handles, and
/// [`UserDataRef`]. No conversion turns a string into a number or a number into a string
/// (ADR-0023), or a float into an integer, even `3.0` (ADR-0024). An integer converts into an `f64`
/// as Lua makes a float of it: the nearest float. Every `FromLua` type has its Lunaferra type, as
/// [`TypeInfo`] gives it.
///
/// ```
/// use lunaferra::{Error, Lua, Options};
///
/// # fn main() -> Result<(), Error> {
/// let mut lua = Lua::new(Options::default())?;
/// assert_eq!(lua.load("return 7").eval::<i64>()?, 7);
/// assert_eq!(lua.load("return 7").eval::<f64>()?, 7.0);
/// assert_eq!(
///     lua.load("return 7.0").eval::<i64>(),
///     Err(Error::FromLua { from: "number", to: "i64" })
/// );
/// assert_eq!(lua.load("return nil").eval::<Option<bool>>()?, None);
/// # Ok(())
/// # }
/// ```
pub trait FromLua: TypeInfo + Sized {
    /// Converts `value`, a value of `lua`'s state, into the Rust type.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FromLua`] when the Rust type can't hold a value of `value`'s type, or, for
    /// a `String`, when the string's bytes aren't valid UTF-8.
    fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error>;
}

/// A Rust type that converts into a Lua value, as a Rust function's results and the arguments of
/// [`Function::call`](crate::Function::call) do.
///
/// It is implemented for [`Value`], `bool`, `i64`, `f64`, `String`, `&str`, `Vec<u8>` and `&[u8]`
/// for a string, `Option<T>`, `Vec<T>`, `HashSet<T>`, `HashMap<K, V>`, the handles, and every
/// [`UserData`](crate::UserData) type, which becomes a new userdata. Every `IntoLua` type has its
/// Lunaferra type, as [`TypeInfo`] gives it.
pub trait IntoLua: TypeInfo {
    /// Converts the Rust value into a value of `lua`'s state, making a list, a set, or a table
    /// there for a collection.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] for a handle of another state,
    /// [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one would
    /// pass the memory limit.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error>;
}

/// Returns the error for `value`, which the Rust type `to` can't hold.
pub(crate) const fn mismatch<T>(value: &Value, to: &'static str) -> Result<T, Error> {
    Err(Error::FromLua {
        from: value.type_name(),
        to,
    })
}

impl TypeInfo for Value {
    /// Returns `any`.
    fn type_info() -> Type {
        Type::Any
    }
}

impl FromLua for Value {
    /// Returns `value` itself.
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        Ok(value)
    }
}

impl IntoLua for Value {
    /// Returns the value itself.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(self)
    }
}

impl TypeInfo for bool {
    /// Returns `boolean`.
    fn type_info() -> Type {
        Type::Boolean
    }
}

impl FromLua for bool {
    /// Converts a boolean; any other value fails, `nil` included, so truth isn't tested.
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Boolean(boolean) => Ok(boolean),
            other => mismatch(&other, "bool"),
        }
    }
}

impl IntoLua for bool {
    /// Returns the boolean.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::Boolean(self))
    }
}

impl TypeInfo for i64 {
    /// Returns `integer`.
    fn type_info() -> Type {
        Type::Integer
    }
}

impl FromLua for i64 {
    /// Converts an integer; a float fails, even one with an integer value (ADR-0024).
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Integer(integer) => Ok(integer),
            other => mismatch(&other, "i64"),
        }
    }
}

impl IntoLua for i64 {
    /// Returns the integer.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::Integer(self))
    }
}

impl TypeInfo for f64 {
    /// Returns `number`, since an integer converts into an `f64` too.
    fn type_info() -> Type {
        Type::Number
    }
}

impl FromLua for f64 {
    /// Converts a float, or an integer into the nearest float, as Lua does.
    #[expect(
        clippy::cast_precision_loss,
        reason = "an integer becomes the nearest float, as PUC-Rio's `cast_num` makes it"
    )]
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Float(float) => Ok(float),
            Value::Integer(integer) => Ok(integer as Self),
            other => mismatch(&other, "f64"),
        }
    }
}

impl IntoLua for f64 {
    /// Returns the float.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::Float(self))
    }
}

impl TypeInfo for String {
    /// Returns `string`.
    fn type_info() -> Type {
        Type::String
    }
}

impl FromLua for String {
    /// Converts a string whose bytes are valid UTF-8; a number fails (ADR-0023).
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => Self::from_utf8(bytes).or(Err(Error::FromLua {
                from: "string",
                to: "String",
            })),
            other => mismatch(&other, "String"),
        }
    }
}

impl IntoLua for String {
    /// Returns a string of the text's bytes.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::String(self.into_bytes()))
    }
}

impl TypeInfo for &str {
    /// Returns `string`.
    fn type_info() -> Type {
        Type::String
    }
}

impl IntoLua for &str {
    /// Returns a string of the text's bytes.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::String(self.as_bytes().to_vec()))
    }
}

impl TypeInfo for Vec<u8> {
    /// Returns `string`, since a `Vec<u8>` is a string's bytes.
    fn type_info() -> Type {
        Type::String
    }
}

impl FromLua for Vec<u8> {
    /// Converts a string into its bytes; a number fails (ADR-0023), and so does a list, which
    /// `Vec<T>` converts for any other `T`.
    fn from_lua<S: State>(value: Value, _lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => Ok(bytes),
            other => mismatch(&other, "Vec<u8>"),
        }
    }
}

impl IntoLua for Vec<u8> {
    /// Returns a string of the bytes.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::String(self))
    }
}

impl TypeInfo for &[u8] {
    /// Returns `string`, since a `&[u8]` is a string's bytes.
    fn type_info() -> Type {
        Type::String
    }
}

impl IntoLua for &[u8] {
    /// Returns a string of the bytes.
    fn into_lua<S: State>(self, _lua: &mut S) -> Result<Value, Error> {
        Ok(Value::String(self.to_vec()))
    }
}

impl<T: TypeInfo> TypeInfo for Option<T> {
    /// Returns `T?`, or `T`'s type itself when it already holds `nil`, as `any` and `T?` do.
    fn type_info() -> Type {
        T::type_info().optional()
    }
}

impl<T: FromLua> FromLua for Option<T> {
    /// Converts `nil` into `None`, and any other value into `Some` of what `T` converts it into.
    fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error> {
        match value {
            Value::Nil => Ok(None),
            other => T::from_lua(other, lua).map(Some),
        }
    }
}

impl<T: IntoLua> IntoLua for Option<T> {
    /// Converts `None` into `nil`, and `Some` into what its value converts into.
    fn into_lua<S: State>(self, lua: &mut S) -> Result<Value, Error> {
        self.map_or(Ok(Value::Nil), |value| value.into_lua(lua))
    }
}
