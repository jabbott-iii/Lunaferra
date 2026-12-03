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
    /// from being made, with its message, where it points in the source, and a hint, as
    /// [`RuntimeError`] describes. `Display` writes the message alone.
    Runtime(RuntimeError),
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

/// A runtime error that reached the host: its message, unchanged from what a script that caught
/// it would see, and beside it, where the error points in the source and a hint, a likely fix
/// (ADR-0029: runtime errors with their source line, a caret, and a hint; ADR-0056).
///
/// The struct may gain fields, such as the error's kind and its Lua value in M3.1, so a host reads
/// its fields and never builds one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RuntimeError {
    /// The message as PUC-Rio's `lua` writes it: the message of an error that an instruction
    /// raised, such as `main.lua:3: attempt to index a nil value (global 'config')`; a string or a
    /// number that `error` raised; or `(error object is a table value)` for any other value.
    pub message: Vec<u8>,
    /// Where the error points, for an error that an instruction raised: the expression whose
    /// value the message names, such as `pirnt` in `pirnt("hi")`, or else the whole failing
    /// expression, such as `a < b`. An error that `error` or a library function raised, or that
    /// stopped the state from being made, has none.
    pub location: Option<Location>,
    /// A likely fix, when Lunaferra can work one out, such as ``did you mean `print`?``. The VM
    /// works it out only for an error that no protected call, coroutine, or finalizer in the
    /// script can catch, so a script that catches its errors never pays for one (ADR-0056).
    pub hint: Option<String>,
}

/// Where a runtime error points: a span of a chunk's source, and the line it is on.
///
/// The struct may gain fields, so a host reads its fields and never builds one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Location {
    /// The chunk's name, as [`Chunk::name`](crate::Chunk::name) gave it, such as `@main.lua`, or
    /// the source itself, cut to 60 bytes, for a chunk without a name.
    pub chunk: Vec<u8>,
    /// The line, counted from 1, of the instruction that raised the error.
    pub line: u32,
    /// The offset in the chunk's source of the span's first byte.
    pub start: usize,
    /// The offset in the chunk's source just past the span's last byte.
    pub end: usize,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) | Self::Runtime(RuntimeError { message, .. }) => {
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
                .map_or_else(runtime, |()| message(text))
        }
        other => runtime(other),
    }
}

/// Returns the VM's `error`, which holds no value, as a runtime error with its text, and with the
/// location and the hint of an error that an instruction raised.
pub(crate) fn runtime(error: lunaferra_vm::Error) -> Error {
    let context = error.as_runtime();
    let location = context
        .and_then(|context| context.position.as_ref())
        .and_then(|position| {
            position
                .line
                .zip(position.span)
                .map(|(line, span)| Location {
                    chunk: position.source.to_vec(),
                    line,
                    start: offset(span.start),
                    end: offset(span.end),
                })
        });
    let hint = context
        .and_then(|context| context.hint.as_ref())
        .map(ToString::to_string);
    Error::Runtime(RuntimeError {
        message: error.to_string().into_bytes(),
        location,
        hint,
    })
}

/// Returns a runtime error with `text` as its message, and no location or hint.
const fn message(text: Vec<u8>) -> Error {
    Error::Runtime(RuntimeError {
        message: text,
        location: None,
        hint: None,
    })
}

/// Returns a span's offset as a `usize`, which holds every offset of a source on the targets
/// Lunaferra runs on.
fn offset(offset: u32) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}
