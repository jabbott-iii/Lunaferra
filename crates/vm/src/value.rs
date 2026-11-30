//! Values: what a register, a table entry, an upvalue, or the host holds. A value is either held
//! whole, such as a number, or a counted reference to an object in the heap, such as a string.

use crate::Handle;

/// A value of Lunaferra's language.
///
/// A number, a boolean, or `nil` is held whole. A string or a table is an object in a [`Heap`],
/// and the value holds its [`Handle`]. Each place that holds a value that refers to an object holds
/// one counted reference to it: copying the value into another place calls [`Heap::increment`],
/// and dropping it calls [`Arenas::release`] (see the [memory spec]).
///
/// The lists, tuples, sets, functions, userdata, and threads of the memory spec join as variants
/// when the tasks that build their objects land, from M2.8 on, so the enum is `#[non_exhaustive]`
/// until then. A `Value` takes 16 bytes, as PUC-Rio Lua's does.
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
}
