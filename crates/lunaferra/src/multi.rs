//! Multiple values: the arguments and results of calls, which [`FromLuaMulti`] and
//! [`IntoLuaMulti`] convert from and into Rust types, a tuple of them for several values, and the
//! calls that pass them. It is a module of its own because chunks, Lua functions, and Rust
//! functions all take and give values this way.

use std::rc::Rc;

use lunaferra_vm::{Arenas, Heap};

use crate::error::Fault;
use crate::state::{Access, Shared, State};
use crate::{Error, ErrorKind, FromLua, IntoLua, TypeInfo, TypeInfoMulti, Types, Value};

/// The values of a call's arguments or results, which [`FromLuaMulti`] takes in order.
///
/// ```
/// use lunaferra::{Value, Values};
///
/// let mut values = Values::new(vec![Value::Integer(1), Value::Boolean(true)]);
/// assert_eq!(values.len(), 2);
/// assert_eq!(values.next_value(), Value::Integer(1));
/// assert_eq!(values.next_value(), Value::Boolean(true));
/// // Past the last, each value is `nil`, as a function gets `nil` for a missing argument.
/// assert!(values.is_empty());
/// assert_eq!(values.next_value(), Value::Nil);
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values {
    /// The values not taken yet, the next one last.
    rest: Vec<Value>,
    /// How many values were taken, counting those taken past the last.
    taken: usize,
}

impl Values {
    /// Returns `values`, to take in order.
    #[must_use]
    pub fn new(mut values: Vec<Value>) -> Self {
        values.reverse();
        Self {
            rest: values,
            taken: 0,
        }
    }

    /// Takes the next value, or `nil` past the last.
    pub fn next_value(&mut self) -> Value {
        self.taken = self.taken.saturating_add(1);
        self.rest.pop().unwrap_or(Value::Nil)
    }

    /// Returns how many values are left to take.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rest.len()
    }

    /// Returns whether every value was taken.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// Returns how many values were taken, counting from 1, as an argument error counts them.
    pub(crate) const fn taken(&self) -> usize {
        self.taken
    }
}

/// A Rust type that a call's values convert into: its arguments, for a Rust function, or its
/// results, for [`Function::call`](crate::Function::call) and [`Chunk::eval`](crate::Chunk::eval).
///
/// Any [`FromLua`] type takes the first value, or `nil` when there is none, and drops the rest. A
/// tuple of up to 8 [`FromLua`] types takes one value for each, `nil` past the last; `()` takes
/// none; and [`Variadic`] takes all that are left. Every `FromLuaMulti` type has the Lunaferra
/// types of the values it takes, as [`TypeInfoMulti`] gives them.
///
/// ```
/// use lunaferra::{Error, Lua, Options, Variadic};
///
/// # fn main() -> Result<(), Error> {
/// let mut lua = Lua::new(Options::default())?;
/// let (a, b, c): (i64, String, Option<bool>) = lua.load("return 1, 'two'").eval()?;
/// assert_eq!((a, b.as_str(), c), (1, "two", None));
/// let Variadic(all): Variadic<i64> = lua.load("return 3, 4, 5").eval()?;
/// assert_eq!(all, [3, 4, 5]);
/// # Ok(())
/// # }
/// ```
pub trait FromLuaMulti: TypeInfoMulti + Sized {
    /// Converts the values it takes from `values` into the Rust type, in `lua`.
    ///
    /// # Errors
    ///
    /// Returns the error of the first value that its Rust type can't hold.
    fn from_lua_multi<S: State>(values: &mut Values, lua: &mut S) -> Result<Self, Error>;
}

/// A Rust type that converts into a call's values: its arguments, for
/// [`Function::call`](crate::Function::call), or its results, for a Rust function.
///
/// Any [`IntoLua`] type gives one value, a tuple of up to 8 [`IntoLua`] types one for each, `()`
/// none, and [`Variadic`] one for each of its items. Every `IntoLuaMulti` type has the Lunaferra
/// types of the values it gives, as [`TypeInfoMulti`] gives them.
pub trait IntoLuaMulti: TypeInfoMulti {
    /// Whether a Rust function that returns the type yields its values, suspending the coroutine
    /// that called it, in place of returning them: `true` for [`Yield`](crate::Yield), and `false`
    /// for every other type of this crate. A call's arguments ignore it.
    const YIELDS: bool = false;

    /// Converts the Rust value into values in `lua`.
    ///
    /// # Errors
    ///
    /// Returns the error of the first part that can't convert.
    fn into_lua_multi<S: State>(self, lua: &mut S) -> Result<Vec<Value>, Error>;
}

impl<T: FromLua> FromLuaMulti for T {
    fn from_lua_multi<S: State>(values: &mut Values, lua: &mut S) -> Result<Self, Error> {
        T::from_lua(values.next_value(), lua)
    }
}

impl<T: IntoLua> IntoLuaMulti for T {
    fn into_lua_multi<S: State>(self, lua: &mut S) -> Result<Vec<Value>, Error> {
        self.into_lua(lua).map(|value| vec![value])
    }
}

impl TypeInfoMulti for () {
    /// Returns no types: `()` takes and gives no value.
    fn type_info_multi() -> Types {
        Types::default()
    }
}

impl FromLuaMulti for () {
    fn from_lua_multi<S: State>(_values: &mut Values, _lua: &mut S) -> Result<Self, Error> {
        Ok(())
    }
}

impl IntoLuaMulti for () {
    fn into_lua_multi<S: State>(self, _lua: &mut S) -> Result<Vec<Value>, Error> {
        Ok(Vec::new())
    }
}

/// Any number of values of one type: all the values left, as a Rust function's last arguments or
/// a call's results, or a value for each of its items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Variadic<T>(pub Vec<T>);

impl<T: TypeInfo> TypeInfoMulti for Variadic<T> {
    /// Returns `T`'s type as the type of every value.
    fn type_info_multi() -> Types {
        Types::new(Vec::new(), Some(T::type_info()))
    }
}

impl<T: FromLua> FromLuaMulti for Variadic<T> {
    fn from_lua_multi<S: State>(values: &mut Values, lua: &mut S) -> Result<Self, Error> {
        (0..values.len())
            .map(|_| T::from_lua(values.next_value(), lua))
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl<T: IntoLua> IntoLuaMulti for Variadic<T> {
    fn into_lua_multi<S: State>(self, lua: &mut S) -> Result<Vec<Value>, Error> {
        self.0.into_iter().map(|item| item.into_lua(lua)).collect()
    }
}

/// Converts the next value of `$values` for each type, in turn, stopping at the first that fails,
/// so that [`Values`] counts the value at fault last; then makes the tuple of them.
macro_rules! take {
    ($values:ident, $lua:ident; $($done:ident)*; ) => {
        Ok(($($done,)*))
    };
    ($values:ident, $lua:ident; $($done:ident)*; $name:ident $var:ident $($rest:ident)*) => {
        $name::from_lua($values.next_value(), $lua)
            .and_then(|$var| take!($values, $lua; $($done)* $var; $($rest)*))
    };
}

/// Converts each part, in turn, stopping at the first that fails; then makes the list of them.
macro_rules! give {
    ($lua:ident; $($done:ident)*; ) => {
        Ok(vec![$($done),*])
    };
    ($lua:ident; $($done:ident)*; $var:ident $($rest:ident)*) => {
        $var.into_lua($lua)
            .and_then(|$var| give!($lua; $($done)* $var; $($rest)*))
    };
}

/// Implements [`TypeInfoMulti`], [`FromLuaMulti`], and [`IntoLuaMulti`] for a tuple of the types
/// named.
macro_rules! tuple {
    ($($name:ident $var:ident),+) => {
        impl<$($name: TypeInfo),+> TypeInfoMulti for ($($name,)+) {
            fn type_info_multi() -> Types {
                Types::new(vec![$($name::type_info()),+], None)
            }
        }

        impl<$($name: FromLua),+> FromLuaMulti for ($($name,)+) {
            fn from_lua_multi<S: State>(values: &mut Values, lua: &mut S) -> Result<Self, Error> {
                take!(values, lua; ; $($name $var)+)
            }
        }

        impl<$($name: IntoLua),+> IntoLuaMulti for ($($name,)+) {
            fn into_lua_multi<S: State>(self, lua: &mut S) -> Result<Vec<Value>, Error> {
                let ($($var,)+) = self;
                give!(lua; ; $($var)+)
            }
        }
    };
}

tuple!(A a);
tuple!(A a, B b);
tuple!(A a, B b, C c);
tuple!(A a, B b, C c, D d);
tuple!(A a, B b, C c, D d, E e);
tuple!(A a, B b, C c, D d, E e, F f);
tuple!(A a, B b, C c, D d, E e, F f, G g);
tuple!(A a, B b, C c, D d, E e, F f, G g, H h);

/// Calls `function`, a value of `access`'s state, with `args`, and returns its results.
pub(crate) fn call<A: Access + ?Sized>(
    shared: &Rc<Shared>,
    access: &mut A,
    function: lunaferra_vm::Value,
    args: &[Value],
) -> Result<Vec<Value>, Fault> {
    counted_all(shared, access.heap(), args).and_then(|args| {
        let results = access.call(function, &args);
        release_all(access.heap(), args)
            .and(results)
            .map_err(Fault::Vm)
            .and_then(|results| owned_all(shared, access.heap(), results))
    })
}

/// Returns each of `values` as a new counted reference that the caller owns, or the first failure,
/// having released those made before it.
pub(crate) fn counted_all(
    shared: &Rc<Shared>,
    heap: &mut Heap,
    values: &[Value],
) -> Result<Vec<lunaferra_vm::Value>, Fault> {
    let mut counted = Vec::with_capacity(values.len());
    let made = values.iter().try_for_each(|value| {
        value
            .to_counted(shared, heap)
            .map(|value| counted.push(value))
    });
    match made {
        Ok(()) => Ok(counted),
        Err(fault) => release_all(heap, counted)
            .map_err(Fault::Vm)
            .and(Err(fault)),
    }
}

/// Returns each of `values`, counted references that the caller owned, as the API's values.
pub(crate) fn owned_all(
    shared: &Rc<Shared>,
    heap: &mut Heap,
    values: Vec<lunaferra_vm::Value>,
) -> Result<Vec<Value>, Fault> {
    values
        .into_iter()
        .map(|value| Value::from_owned(shared, heap, value))
        .collect::<Result<_, _>>()
        .map_err(Fault::Vm)
}

/// Returns each of `values`, which the caller borrows, as the API's values, which count their own
/// references.
pub(crate) fn borrowed_all(
    shared: &Rc<Shared>,
    heap: &mut Heap,
    values: &[lunaferra_vm::Value],
) -> Result<Vec<Value>, Fault> {
    values
        .iter()
        .map(|&value| heap.increment(value).map(|()| value))
        .collect::<Result<Vec<_>, _>>()
        .map_err(Fault::Vm)
        .and_then(|values| owned_all(shared, heap, values))
}

/// Releases each of `values`, counted references that the caller owned, even after one fails, and
/// returns the first failure.
pub(crate) fn release_all(
    heap: &mut Heap,
    values: Vec<lunaferra_vm::Value>,
) -> Result<(), ErrorKind> {
    values
        .into_iter()
        .map(|value| heap.release(value))
        .fold(Ok(()), Result::and)
}
