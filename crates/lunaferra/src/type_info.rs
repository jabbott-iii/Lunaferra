//! The Lunaferra types of Rust types: [`Type`] and [`Types`], and the traits that give them,
//! [`TypeInfo`] for one value and [`TypeInfoMulti`] for the values of a call. Every type that
//! converts to or from a Lua value implements them, so an [`Api`](crate::Api) reads a host
//! function's types from its Rust signature (ADR-0035: the host's API described once). They are a
//! module of their own because the conversions, the values of calls, the handles, and userdata all
//! implement them.

use std::fmt;

/// A Lunaferra type, such as `integer`, `list<string>`, or `string?`, which [`TypeInfo`] gives a
/// Rust type.
///
/// `Display` writes it as the type annotations of Lunaferra's language spec write it, so the
/// declarations of a host's API can show it.
///
/// ```
/// use lunaferra::Type;
///
/// let names = Type::Optional(Box::new(Type::List(Box::new(Type::String))));
/// assert_eq!(names.to_string(), "list<string>?");
/// let scores = Type::Map(Box::new(Type::String), Box::new(Type::Integer));
/// assert_eq!(scores.to_string(), "{[string]: integer}");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Type {
    /// `any`: any value, `nil` included, which the type checker doesn't check.
    Any,
    /// `boolean`.
    Boolean,
    /// `integer`: an integer, never a float.
    Integer,
    /// `number`: an integer or a float.
    Number,
    /// `string`.
    String,
    /// `table`: any table.
    Table,
    /// `function`: any function.
    Function,
    /// `thread`.
    Thread,
    /// `userdata`: a userdata of any type.
    Userdata,
    /// `tuple`: a tuple of any length, whose items are of any type.
    Tuple,
    /// `list<T>`: a list whose items are of the type.
    List(Box<Type>),
    /// `set<T>`: a set whose members are of the type.
    Set(Box<Type>),
    /// `{[K]: V}`: a table whose keys are of the first type and values of the second.
    Map(Box<Type>, Box<Type>),
    /// `T?`: a value of the type, or `nil`.
    Optional(Box<Type>),
    /// A userdata of the [`UserData`](crate::UserData) type with this
    /// [`NAME`](crate::UserData::NAME), such as `Point`.
    Named(&'static str),
}

impl Type {
    /// Returns the type of a value of this type or `nil`: the type itself when it already holds
    /// `nil`, as `any` and `T?` do, so `Option<Option<i64>>` is `integer?`.
    pub(crate) fn optional(self) -> Self {
        match self {
            Self::Any | Self::Optional(_) => self,
            Self::Boolean
            | Self::Integer
            | Self::Number
            | Self::String
            | Self::Table
            | Self::Function
            | Self::Thread
            | Self::Userdata
            | Self::Tuple
            | Self::List(_)
            | Self::Set(_)
            | Self::Map(..)
            | Self::Named(_) => Self::Optional(Box::new(self)),
        }
    }
}

impl fmt::Display for Type {
    /// Writes the type as a type annotation writes it, such as `list<integer>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("any"),
            Self::Boolean => f.write_str("boolean"),
            Self::Integer => f.write_str("integer"),
            Self::Number => f.write_str("number"),
            Self::String => f.write_str("string"),
            Self::Table => f.write_str("table"),
            Self::Function => f.write_str("function"),
            Self::Thread => f.write_str("thread"),
            Self::Userdata => f.write_str("userdata"),
            Self::Tuple => f.write_str("tuple"),
            Self::List(item) => write!(f, "list<{item}>"),
            Self::Set(member) => write!(f, "set<{member}>"),
            Self::Map(key, value) => write!(f, "{{[{key}]: {value}}}"),
            Self::Optional(inner) => write!(f, "{inner}?"),
            Self::Named(name) => f.write_str(name),
        }
    }
}

/// The Lunaferra types of the values of a call, its arguments or its results, which
/// [`TypeInfoMulti`] gives a Rust type: the type of each value in turn, and the type of every
/// value after them, for a Rust type that takes or gives any number more, as
/// [`Variadic`](crate::Variadic) does.
///
/// ```
/// use lunaferra::{Type, TypeInfoMulti, Types, Variadic};
///
/// assert_eq!(
///     <(i64, String)>::type_info_multi(),
///     Types::new(vec![Type::Integer, Type::String], None)
/// );
/// assert_eq!(
///     <Variadic<String>>::type_info_multi(),
///     Types::new(Vec::new(), Some(Type::String))
/// );
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Types {
    /// The type of each value, in order.
    pub values: Vec<Type>,
    /// The type of every value after them, or `None` when there are no more.
    pub rest: Option<Type>,
}

impl Types {
    /// Returns the types `values`, one for each value, and `rest`, for every value after them.
    #[must_use]
    pub const fn new(values: Vec<Type>, rest: Option<Type>) -> Self {
        Self { values, rest }
    }
}

/// A Rust type that has a Lunaferra type: the type of the Lua values it converts from, as a
/// [`FromLua`](crate::FromLua) type, and into, as an [`IntoLua`](crate::IntoLua) type, which
/// requires it.
///
/// | Rust type | Lunaferra type |
/// | :- | :- |
/// | [`Value`](crate::Value) | `any` |
/// | `bool` | `boolean` |
/// | `i64` | `integer` |
/// | `f64` | `number` |
/// | `String`, `&str`, `Vec<u8>`, and `&[u8]` | `string` |
/// | `Option<T>` | `T?`, or `T` when `T` already holds `nil` |
/// | `Vec<T>` | `list<T>` |
/// | `HashSet<T>` | `set<T>` |
/// | `HashMap<K, V>` | `{[K]: V}` |
/// | [`Table`](crate::Table) | `table` |
/// | [`Function`](crate::Function) | `function` |
/// | [`List`](crate::List) | `list<any>` |
/// | [`Tuple`](crate::Tuple) | `tuple` |
/// | [`Set`](crate::Set) | `set<any>` |
/// | [`Thread`](crate::Thread) | `thread` |
/// | [`UserDataRef`](crate::UserDataRef) | `userdata` |
/// | A [`UserData`](crate::UserData) type | its [`NAME`](crate::UserData::NAME) |
///
/// A `Vec<T>` also converts from a table's values at the keys 0 to `#t - 1`, which `list<T>`
/// doesn't show. A host type that implements [`FromLua`](crate::FromLua) or
/// [`IntoLua`](crate::IntoLua) gives its own type:
///
/// ```
/// use lunaferra::{Error, FromLua, State, Type, TypeInfo, Value};
///
/// /// An even integer.
/// struct Even(i64);
///
/// impl TypeInfo for Even {
///     fn type_info() -> Type {
///         Type::Integer
///     }
/// }
///
/// impl FromLua for Even {
///     fn from_lua<S: State>(value: Value, lua: &mut S) -> Result<Self, Error> {
///         i64::from_lua(value, lua).and_then(|n| {
///             if n % 2 == 0 { Ok(Self(n)) } else { Err(Error::runtime(format!("{n} is odd"))) }
///         })
///     }
/// }
///
/// assert_eq!(<Option<Even>>::type_info().to_string(), "integer?");
/// ```
pub trait TypeInfo {
    /// Returns the Lunaferra type of the values the Rust type converts from and into.
    fn type_info() -> Type;
}

/// A Rust type that has the Lunaferra types of a call's values: the arguments that a
/// [`FromLuaMulti`](crate::FromLuaMulti) type takes, or the results that an
/// [`IntoLuaMulti`](crate::IntoLuaMulti) type gives, both of which require it.
///
/// Any [`TypeInfo`] type is one value of its type, a tuple of up to 8 one value of each, `()`
/// none, and [`Variadic`](crate::Variadic) any number of its items' type.
pub trait TypeInfoMulti {
    /// Returns the Lunaferra types of the values the Rust type takes or gives.
    fn type_info_multi() -> Types;
}

impl<T: TypeInfo> TypeInfoMulti for T {
    fn type_info_multi() -> Types {
        Types::new(vec![T::type_info()], None)
    }
}
