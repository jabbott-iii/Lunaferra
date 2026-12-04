//! Values: what a register, a table entry, an upvalue, or the host holds. A value is either held
//! whole, such as a number, or a counted reference to an object in the heap, such as a string.

use crate::Handle;
use crate::number;

/// A value of Lunaferra's language.
///
/// A number, a boolean, or `nil` is held whole. A string, a table, a list, a tuple, a set, a
/// function, a userdata, or a thread is an object in a [`Heap`], and the value holds its
/// [`Handle`]. Each place that holds a value that refers to an object holds one counted reference
/// to it: copying the value into another place calls [`Heap::increment`], and dropping it calls
/// [`Arenas::release`] (see the [memory spec]).
///
/// The classes and instances of the memory spec join as variants once ADR-0007 settles how `type`
/// reports them, so the enum is `#[non_exhaustive]` until then. A `Value` takes 16 bytes, as
/// PUC-Rio Lua's does.
///
/// `==` on two `Value`s compares their variants and what they hold, so it isn't the language's
/// equality: `Integer(1)` and `Float(1.0)` differ, and so do two long strings with the same
/// bytes, which [`Heap::strings_equal`] finds equal.
///
/// [`Heap`]: crate::Heap
/// [`Heap::increment`]: crate::Heap::increment
/// [`Heap::strings_equal`]: crate::Heap::strings_equal
/// [`Arenas::release`]: crate::Arenas::release
/// [memory spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/memory.md
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// `nil`, the value of a variable that holds nothing.
    #[default]
    Nil,
    /// `true` or `false`.
    Boolean(bool),
    /// A 64-bit signed integer.
    Integer(i64),
    /// A 64-bit floating-point number.
    Float(f64),
    /// An immutable byte string in the heap.
    String(Handle),
    /// A table in the heap.
    Table(Handle),
    /// A list in the heap: a sequence of values, `nil` included, that can grow and change
    /// (ADR-0025: lists, tuples, and sets beside tables).
    List(Handle),
    /// A tuple in the heap: a sequence of values, `nil` included, that never changes, and that a
    /// table or a set finds by value.
    Tuple(Handle),
    /// A set in the heap: distinct values, in an order the hash seed fixes.
    Set(Handle),
    /// A Lua function: a closure of a prototype's code, with the cells of its upvalues.
    Function(Handle),
    /// A native function: a Rust function that scripts call as they call a Lua function.
    Native(Handle),
    /// A userdata: a host's Rust value, which scripts reach only through its metatable, with user
    /// values that hold Lua values for it (ADR-0058).
    Userdata(Handle),
    /// A thread: a coroutine, with its own stack and frames, which `resume` runs and `yield`
    /// suspends (ADR-0053).
    Thread(Handle),
    /// The mark that `UNASSIGN` puts in the register of a function-wide local that no assignment
    /// has reached yet, which differs from `nil` because assigning `nil` counts as assigning it.
    ///
    /// No script sees it: the compiler checks each read that may come before an assignment with
    /// `CHECKASSIGNED`, which raises [`Error::ReadBeforeAssignment`] for it. Only code that breaks
    /// the bytecode's rules can copy it anywhere else.
    ///
    /// [`Error::ReadBeforeAssignment`]: crate::Error::ReadBeforeAssignment
    Unassigned,
}

impl Value {
    /// Returns the name of the value's type, as `type` gives it and as error messages such as
    /// `attempt to call a nil value` show it: `"nil"`, `"boolean"`, `"number"`, `"string"`,
    /// `"table"`, `"list"`, `"tuple"`, `"set"`, `"function"`, which names Lua and native functions
    /// alike, `"userdata"`, or `"thread"`. [`Value::Unassigned`] is `"no value"`, the name PUC-Rio
    /// Lua gives a stack slot that holds nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_vm::Value;
    ///
    /// assert_eq!(Value::Integer(3).type_name(), "number");
    /// assert_eq!(Value::Float(0.5).type_name(), "number");
    /// assert_eq!(Value::Nil.type_name(), "nil");
    /// ```
    #[must_use]
    pub const fn type_name(self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Boolean(_) => "boolean",
            Self::Integer(_) | Self::Float(_) => "number",
            Self::String(_) => "string",
            Self::Table(_) => "table",
            Self::List(_) => "list",
            Self::Tuple(_) => "tuple",
            Self::Set(_) => "set",
            Self::Function(_) | Self::Native(_) => "function",
            Self::Userdata(_) => "userdata",
            Self::Thread(_) => "thread",
            Self::Unassigned => "no value",
        }
    }

    /// Returns the text `tostring` gives for a number, or `None` for a value that isn't one.
    ///
    /// An integer is written in decimal. A float is written as PUC-Rio Lua 5.5.1 writes it: with
    /// C's `%.15g`, or with `%.17g` when 15 significant digits don't read back as the same float,
    /// and with `.0` after it when the text would look like an integer. So every float reads back
    /// as itself. Every NaN is `nan`, whatever its sign (ADR-0028), and the infinities are `inf`
    /// and `-inf`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_vm::Value;
    ///
    /// assert_eq!(Value::Integer(-7).to_number_text().as_deref(), Some("-7"));
    /// assert_eq!(Value::Float(100.0).to_number_text().as_deref(), Some("100.0"));
    /// assert_eq!(Value::Float(0.1).to_number_text().as_deref(), Some("0.1"));
    /// assert_eq!(Value::Float(1.0 / 3.0).to_number_text().as_deref(), Some("0.33333333333333331"));
    /// assert_eq!(Value::Float(1e100).to_number_text().as_deref(), Some("1e+100"));
    /// assert_eq!(Value::Nil.to_number_text(), None);
    /// ```
    #[must_use]
    pub fn to_number_text(self) -> Option<String> {
        number::text(self)
    }

    /// Returns the number that `text` writes, as PUC-Rio Lua 5.5.1's `lua_stringtonumber` reads
    /// it for `tonumber`, or `None` when the whole text isn't one number.
    ///
    /// The text may have spaces before and after it, as C's `isspace` finds them, and a sign. Its
    /// numeral reads as the lexer reads one ([`numeral_value`](lunaferra_syntax::numeral_value)):
    /// an integer if it is one, decimal digits that fit in 64 bits or `0x` and hexadecimal digits,
    /// which wrap around, and otherwise a float, decimal or hexadecimal, rounded to the nearest.
    /// `inf` and `nan` aren't numbers, and nor is a text with a zero byte.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_vm::Value;
    ///
    /// assert_eq!(Value::from_number_text(b" 0x10 "), Some(Value::Integer(16)));
    /// assert_eq!(Value::from_number_text(b"-1e1"), Some(Value::Float(-10.0)));
    /// assert_eq!(Value::from_number_text(b"1 2"), None);
    /// ```
    #[must_use]
    pub fn from_number_text(text: &[u8]) -> Option<Self> {
        number::from_text(text)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::*;

    #[test]
    fn a_value_takes_16_bytes() {
        assert_eq!(size_of::<Value>(), 16);
    }

    #[test]
    fn the_default_value_is_nil() {
        assert_eq!(Value::default(), Value::Nil);
    }

    #[test]
    fn each_kind_of_value_names_its_type() {
        let handle = Handle {
            index: 0,
            generation: 0,
        };
        let names = [
            Value::Nil,
            Value::Boolean(false),
            Value::Integer(1),
            Value::Float(1.0),
            Value::String(handle),
            Value::Table(handle),
            Value::List(handle),
            Value::Tuple(handle),
            Value::Set(handle),
            Value::Function(handle),
            Value::Native(handle),
            Value::Userdata(handle),
            Value::Thread(handle),
            Value::Unassigned,
        ]
        .map(Value::type_name);
        assert_eq!(
            names,
            [
                "nil", "boolean", "number", "number", "string", "table", "list", "tuple", "set",
                "function", "function", "userdata", "thread", "no value"
            ]
        );
    }
}
