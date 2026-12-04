//! The values a chunk gives the host or gets from it, and their conversion into Rust types:
//! [`Value`] and [`FromLua`]. They are a module of their own because every part of the API that
//! hands a Lua value across goes through them.

use lunaferra_vm::Heap;

use crate::Error;
use crate::error::runtime;

/// A Lua value that the minimal API gives the host, or that the host gives a chunk with
/// [`Chunk::args`](crate::Chunk::args): `nil`, a boolean, a number, or a string.
///
/// A string's bytes are a copy, which the host owns. The minimal API holds no handles, so a table,
/// a function, a collection, or a thread can't reach the host yet; M3.1 adds them, each a handle
/// with no lifetime that is checked against its state when used (ADR-0034).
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
}

impl Value {
    /// Returns the name of the value's type, as `type` gives it: `nil`, `boolean`, `number`, or
    /// `string`.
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
        }
    }

    /// Returns the VM's `value` as a [`Value`], with a copy of a string's bytes, or
    /// [`Error::FromLua`] for a type that a [`Value`] can't hold.
    pub(crate) fn from_vm(heap: &Heap, value: lunaferra_vm::Value) -> Result<Self, Error> {
        match value {
            lunaferra_vm::Value::Nil => Ok(Self::Nil),
            lunaferra_vm::Value::Boolean(boolean) => Ok(Self::Boolean(boolean)),
            lunaferra_vm::Value::Integer(integer) => Ok(Self::Integer(integer)),
            lunaferra_vm::Value::Float(float) => Ok(Self::Float(float)),
            lunaferra_vm::Value::String(handle) => heap
                .string_bytes(handle)
                .map(|bytes| Self::String(bytes.to_vec()))
                .map_err(runtime),
            other => Err(Error::FromLua {
                from: other.type_name(),
                to: "Value",
            }),
        }
    }

    /// Returns the value as the VM's value, in `heap`: a string as a new counted reference that
    /// the caller owns and releases.
    pub(crate) fn to_vm(
        &self,
        heap: &mut Heap,
    ) -> Result<lunaferra_vm::Value, lunaferra_vm::Error> {
        match self {
            Self::Nil => Ok(lunaferra_vm::Value::Nil),
            Self::Boolean(boolean) => Ok(lunaferra_vm::Value::Boolean(*boolean)),
            Self::Integer(integer) => Ok(lunaferra_vm::Value::Integer(*integer)),
            Self::Float(float) => Ok(lunaferra_vm::Value::Float(*float)),
            Self::String(bytes) => heap.create_string(bytes),
        }
    }
}

/// A Rust type that a Lua value converts into, as [`Chunk::eval`](crate::Chunk::eval) converts a
/// chunk's result.
///
/// No conversion turns a string into a number or a number into a string (ADR-0023), or a float
/// into an integer, even `3.0` (ADR-0024). An integer converts into an `f64` as Lua makes a float
/// of it: the nearest float.
///
/// ```
/// use lunaferra::{Error, FromLua, Value};
///
/// assert_eq!(i64::from_lua(Value::Integer(7)), Ok(7));
/// assert_eq!(f64::from_lua(Value::Integer(7)), Ok(7.0));
/// assert_eq!(
///     i64::from_lua(Value::Float(7.0)),
///     Err(Error::FromLua { from: "number", to: "i64" })
/// );
/// assert_eq!(Option::<bool>::from_lua(Value::Nil), Ok(None));
/// ```
pub trait FromLua: Sized {
    /// Converts `value` into the Rust type.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FromLua`] when the Rust type can't hold a value of `value`'s type, or, for
    /// a `String`, when the string's bytes aren't valid UTF-8.
    fn from_lua(value: Value) -> Result<Self, Error>;
}

/// Returns the error for `value`, which the Rust type `to` can't hold.
const fn mismatch<T>(value: &Value, to: &'static str) -> Result<T, Error> {
    Err(Error::FromLua {
        from: value.type_name(),
        to,
    })
}

impl FromLua for Value {
    /// Returns `value` itself.
    fn from_lua(value: Value) -> Result<Self, Error> {
        Ok(value)
    }
}

impl FromLua for bool {
    /// Converts a boolean; any other value fails, `nil` included, so truth isn't tested.
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Boolean(boolean) => Ok(boolean),
            other => mismatch(&other, "bool"),
        }
    }
}

impl FromLua for i64 {
    /// Converts an integer; a float fails, even one with an integer value (ADR-0024).
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Integer(integer) => Ok(integer),
            other => mismatch(&other, "i64"),
        }
    }
}

impl FromLua for f64 {
    /// Converts a float, or an integer into the nearest float, as Lua does.
    #[expect(
        clippy::cast_precision_loss,
        reason = "an integer becomes the nearest float, as PUC-Rio's `cast_num` makes it"
    )]
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Float(float) => Ok(float),
            Value::Integer(integer) => Ok(integer as Self),
            other => mismatch(&other, "f64"),
        }
    }
}

impl FromLua for String {
    /// Converts a string whose bytes are valid UTF-8; a number fails (ADR-0023).
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => Self::from_utf8(bytes).or(Err(Error::FromLua {
                from: "string",
                to: "String",
            })),
            other => mismatch(&other, "String"),
        }
    }
}

impl FromLua for Vec<u8> {
    /// Converts a string into its bytes; a number fails (ADR-0023).
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::String(bytes) => Ok(bytes),
            other => mismatch(&other, "Vec<u8>"),
        }
    }
}

impl<T: FromLua> FromLua for Option<T> {
    /// Converts `nil` into `None`, and any other value into `Some` of what `T` converts it into.
    fn from_lua(value: Value) -> Result<Self, Error> {
        match value {
            Value::Nil => Ok(None),
            other => T::from_lua(other).map(Some),
        }
    }
}
