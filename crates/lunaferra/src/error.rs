//! The error type of the embedding API, and its conversion from the VM's errors. It is a module of
//! its own so that every part of the API that fails can name it.

use std::fmt;

use lunaferra_vm::{Arenas, Vm};

/// An error from the embedding API.
///
/// A message is bytes, as Lua's strings are, since a syntax error's message quotes the source,
/// which need not be valid UTF-8; `Display` writes any byte that isn't as U+FFFD. M3.1 gives errors
/// the kinds of the VM's errors, so a host can match on what went wrong without reading a message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A chunk that didn't compile, with PUC-Rio Lua 5.5.1's message for its first error, as `load`
    /// returns it: the chunk's name and line before the message, such as
    /// `input:1: unexpected symbol near '='`, or `C stack overflow` alone for nesting too deep.
    Syntax(Vec<u8>),
    /// An error that a chunk raised and no protected call in it caught, or that stopped the state
    /// from being made, with its text as PUC-Rio's `lua` writes it: the message of a runtime error,
    /// such as `main.lua:3: attempt to index a nil value (global 'config')`; a string or a number
    /// that `error` raised; or `(error object is a table value)` for any other value.
    Runtime(Vec<u8>),
    /// A Lua value of a type that the Rust type asked for can't hold, such as a string where a
    /// `bool` was asked for.
    FromLua {
        /// The Lua type of the value, as `type` names it, such as `string`.
        from: &'static str,
        /// The Rust type asked for, such as `bool`, or `Value` for a Lua type that
        /// [`Value`](crate::Value) can't hold yet.
        to: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) | Self::Runtime(message) => {
                f.write_str(&String::from_utf8_lossy(message))
            }
            Self::FromLua { from, to } => write!(f, "can't convert a {from} value to {to}"),
        }
    }
}

impl std::error::Error for Error {}

/// Returns the VM's `error`, which reached the host, as the API's error, releasing the value of an
/// error value, whose counted reference the error holds.
pub(crate) fn convert(vm: &mut Vm, error: lunaferra_vm::Error) -> Error {
    match error {
        lunaferra_vm::Error::Syntax(message) => Error::Syntax(message.into_vec()),
        lunaferra_vm::Error::Value(value) => {
            let text = vm.heap().error_text(&lunaferra_vm::Error::Value(value));
            vm.heap_mut()
                .release(value)
                .map_or_else(runtime, |()| Error::Runtime(text))
        }
        other => runtime(other),
    }
}

/// Returns the VM's `error`, which holds no value, as a runtime error with its text.
pub(crate) fn runtime(error: lunaferra_vm::Error) -> Error {
    Error::Runtime(error.to_string().into_bytes())
}
