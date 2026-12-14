//! The error type of the embedding API, and its conversions from the VM's errors and back: an
//! error that reaches the host becomes an [`Error`], and an `Error` that a Rust function returns
//! becomes the error the script that called it gets. It is a module of its own so that every part
//! of the API that fails can name it.

use std::convert::identity;
use std::fmt;
use std::rc::Rc;

use lunaferra_vm::Heap;

use crate::state::Shared;
use crate::{ErrorKind, Value};

/// An error from the embedding API.
///
/// A message is bytes, as Lua's strings are, since a syntax error's message quotes the source,
/// which need not be valid UTF-8; `Display` writes any byte that isn't as U+FFFD.
///
/// A Rust function returns one to raise an error in the script that called it: a
/// [`RuntimeError`] as the script would have raised it, or any other error as the string of its
/// message. [`Error::runtime`] makes one with a message of the function's own.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A chunk that didn't compile, with PUC-Rio Lua 5.5.1's message for its first error, as `load`
    /// returns it: the chunk's name and line before the message, such as
    /// `input:1: unexpected symbol near '='`, or `C stack overflow` alone for nesting too deep.
    Syntax(Vec<u8>),
    /// An error that a script raised and nothing in it caught: its message, where it points in the
    /// source, its hint, and its Lua value, as [`RuntimeError`] describes. `Display` writes the
    /// message alone. The error is boxed, so a `Result` with an `Error` stays small.
    Runtime(Box<RuntimeError>),
    /// The system refused an allocation: PUC-Rio Lua 5.5.1's `not enough memory`, which a script's
    /// `pcall` catches, but which reaches the host as this error, not as a runtime error.
    Memory,
    /// A limit of the state's [`Limits`](crate::Limits) stopped the script, as [`Limit`] names it.
    /// No protected call, coroutine, or finalizer in the script catches it, and no message handler
    /// or `__close` runs for it (ADR-0014: the VM is the sandbox; ADR-0059). The state is ready for
    /// another call afterward. A Rust function that gets one from a call it makes returns it, so
    /// that it stops the script that called the function too.
    Limit(Limit),
    /// An error that only a bug in Lunaferra, or code that breaks the bytecode's rules, raises,
    /// such as a handle to an object that was freed. No protected call catches it. `Display`
    /// writes the VM's message, such as
    /// `internal error: the code breaks a rule of the bytecode verifier`.
    Internal(ErrorKind),
    /// A Lua value of a type that the Rust type asked for can't hold, such as a string where a
    /// `bool` was asked for.
    FromLua {
        /// The Lua type of the value, as `type` names it, such as `string`.
        from: &'static str,
        /// The Rust type asked for, such as `bool`, or `Vec` for any `Vec` but `Vec<u8>`.
        to: &'static str,
    },
    /// A handle used after its state was dropped (ADR-0034).
    StateDropped,
    /// A handle used with a state other than its own.
    WrongState,
    /// A userdata's Rust value, of the [`UserData`](crate::UserData) type with this
    /// [`NAME`](crate::UserData::NAME), borrowed while it was borrowed already: mutably, or at
    /// all for a mutable borrow, as a method that is running borrows it.
    Borrowed(&'static str),
    /// A script called `os.exit`, which ends no process: the host decides what to do (ADR-0068).
    /// As a limit's error, no protected call catches it, and no message handler or `__close` runs
    /// for it, and a Rust function that gets one from a call returns it. `Display` writes
    /// `the script exited with status 3`.
    Exit {
        /// The status: 0 for `os.exit(true)` or no argument, 1 for `os.exit(false)`, or the low
        /// 32 bits of the integer given, as C's `exit` takes it.
        status: i32,
        /// Whether the script asked for the state to be closed first, which `os.exit`'s second
        /// argument says: a host that ends its process then drops the [`Lua`](crate::Lua) first,
        /// so that its finalizers run, as `lua_close` runs them.
        close: bool,
    },
    /// The host's output sink stopped the script, by returning `ControlFlow::Break` for something
    /// the script wrote ([`Lua::set_output_sink`](crate::Lua::set_output_sink)). As a limit's
    /// error, no protected call catches it, and no message handler or `__close` runs for it, and a
    /// Rust function that gets one from a call returns it (ADR-0079: an output sink may stop the
    /// script). `Display` writes `the host stopped the script`.
    Stopped,
}

impl Error {
    /// Returns a runtime error with `message`, for a Rust function to return: the script that
    /// called it gets the message's string as the error's value, as `error(message, 0)` raises
    /// one, with no chunk or line before it.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let check = lua.create_function(|_, id: i64| {
    ///     if id < 0 { Err(Error::runtime("negative id")) } else { Ok(id) }
    /// })?;
    /// lua.globals()?.raw_set(&mut lua, "check", check)?;
    /// let caught: String = lua.load("local ok, e = pcall(check, -1) return e").eval()?;
    /// assert_eq!(caught, "negative id");
    /// # Ok(())
    /// # }
    /// ```
    pub fn runtime(message: impl Into<Vec<u8>>) -> Self {
        let message = message.into();
        Self::Runtime(Box::new(RuntimeError {
            value: Value::String(message.clone()),
            message,
            location: None,
            hint: None,
            raised: None,
        }))
    }
}

/// A runtime error that reached the host: its message, unchanged from what a script that caught
/// it would see, and beside it, where the error points in the source and a hint, a likely fix
/// (ADR-0029: runtime errors with their source line, a caret, and a hint; ADR-0056), and its Lua
/// value.
///
/// The struct may gain fields, so a host reads its fields and never builds one; a Rust function
/// that raises an error of its own returns [`Error::runtime`].
#[derive(Clone, Debug, PartialEq)]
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
    /// The error's Lua value, as a protected call in the script would get it: the value that
    /// `error` raised, such as a table, or the message's string for any other error.
    pub value: Value,
    /// The VM's error, for one that an instruction or the VM raised, which keeps its kind; `None`
    /// for an error value.
    raised: Option<ErrorKind>,
}

impl RuntimeError {
    /// Returns the error's kind, such as [`ErrorKind::NotCallable`] for a call of `nil`, for an
    /// error that an instruction or the VM raised; `None` for an error value that `error`, a
    /// library function, or a Rust function raised.
    ///
    /// ```
    /// use lunaferra::{Error, ErrorKind, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// if let Err(Error::Runtime(error)) = lua.load("local f f()").exec() {
    ///     assert_eq!(error.kind(), Some(&ErrorKind::NotCallable("nil")));
    /// }
    /// if let Err(Error::Runtime(error)) = lua.load("error('boom')").exec() {
    ///     assert_eq!(error.kind(), None);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn kind(&self) -> Option<&ErrorKind> {
        self.raised.as_ref().map(ErrorKind::kind)
    }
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
            Self::Syntax(message) => f.write_str(&String::from_utf8_lossy(message)),
            Self::Runtime(error) => f.write_str(&String::from_utf8_lossy(&error.message)),
            Self::Memory => f.write_str("not enough memory"),
            Self::Limit(limit) => write!(f, "{limit}"),
            // The VM's message for an internal error starts with `internal error:` already.
            Self::Internal(kind) => write!(f, "{kind}"),
            Self::FromLua { from, to } => write!(f, "can't convert a {from} value to {to}"),
            Self::StateDropped => f.write_str("the value's state was dropped"),
            Self::WrongState => f.write_str("the value belongs to another state"),
            Self::Borrowed(name) => write!(f, "the {name} value is already borrowed"),
            Self::Exit { status, .. } => write!(f, "the script exited with status {status}"),
            Self::Stopped => f.write_str("the host stopped the script"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Internal(kind) => Some(kind),
            _ => None,
        }
    }
}

/// A limit that stopped a script, with the value it was set to.
///
/// Its text is the VM's message, which names the setting that raises the limit, such as
/// `memory limit of 1048576 bytes reached (Limits::memory)` (ADR-0075).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Limit {
    /// The memory limit, in bytes: an allocation would have taken the bytes the state counts past
    /// it, even after a loop collection.
    Memory(u64),
    /// The instruction limit of one call from the host: the call had run that many instructions
    /// and work units, and the next would have passed it.
    Instructions(u64),
}

impl Limit {
    /// Returns the VM's error for the limit.
    const fn kind(self) -> ErrorKind {
        match self {
            Self::Memory(limit) => ErrorKind::MemoryLimit { limit },
            Self::Instructions(limit) => ErrorKind::InstructionLimit { limit },
        }
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind())
    }
}

/// A failure inside an operation: the VM's error, which becomes the API's once the operation is
/// done and the heap is free to convert it, or the API's own.
#[derive(Debug)]
pub(crate) enum Fault {
    /// An error of the VM.
    Vm(ErrorKind),
    /// An error of the API, such as a handle used with another state.
    Api(Error),
}

impl Fault {
    /// Returns the failure as the API's error, converting the VM's error with the state's heap.
    pub(crate) fn into_error(self, shared: &Rc<Shared>, heap: &mut Heap) -> Error {
        match self {
            Self::Vm(error) => convert(shared, heap, error),
            Self::Api(error) => error,
        }
    }
}

/// Returns the VM's `error`, which reached the host, as the API's error. The counted reference of
/// an error value becomes the handle in [`RuntimeError::value`].
pub(crate) fn convert(shared: &Rc<Shared>, heap: &mut Heap, error: ErrorKind) -> Error {
    match error {
        ErrorKind::Value(value) => {
            let message = heap.error_text(&ErrorKind::Value(value));
            Value::from_owned(shared, heap, value).map_or_else(Error::Internal, |value| {
                Error::Runtime(Box::new(RuntimeError {
                    message,
                    location: None,
                    hint: None,
                    value,
                    raised: None,
                }))
            })
        }
        other => bare(other),
    }
}

/// Returns the VM's `error`, which holds no Lua value, as the API's error: a syntax error, not
/// enough memory, a limit's error, an internal error, or else a runtime error with its message as
/// its value, its location, and its hint.
pub(crate) fn bare(error: ErrorKind) -> Error {
    match error.kind() {
        ErrorKind::Syntax(message) => Error::Syntax(message.to_vec()),
        ErrorKind::OutOfMemory => Error::Memory,
        &ErrorKind::MemoryLimit { limit } => Error::Limit(Limit::Memory(limit)),
        &ErrorKind::InstructionLimit { limit } => Error::Limit(Limit::Instructions(limit)),
        &ErrorKind::Exit { status, close } => Error::Exit { status, close },
        ErrorKind::Stopped => Error::Stopped,
        kind if kind.is_internal() => Error::Internal(error),
        _ => runtime(error),
    }
}

/// Returns the VM's `error` as a runtime error, with the location and the hint of an error that an
/// instruction raised.
fn runtime(error: ErrorKind) -> Error {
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
    let message = error.to_string().into_bytes();
    Error::Runtime(Box::new(RuntimeError {
        value: Value::String(message.clone()),
        message,
        location,
        hint,
        raised: Some(error),
    }))
}

/// Returns `error`, which a Rust function returned, as the error its caller gets: a runtime error
/// as it was raised, with its kind, or its value again; not enough memory, a limit's error,
/// `os.exit`'s, and an internal error as the VM's own; and any other error as the string of its
/// message.
pub(crate) fn raise(shared: &Rc<Shared>, heap: &mut Heap, error: Error) -> ErrorKind {
    match error {
        Error::Runtime(error) => match *error {
            RuntimeError {
                raised: Some(raised),
                ..
            } => raised,
            RuntimeError { value, .. } => value.to_counted(shared, heap).map_or_else(
                |fault| {
                    let error = fault.into_error(shared, heap);
                    raise(shared, heap, error)
                },
                ErrorKind::Value,
            ),
        },
        Error::Memory => ErrorKind::OutOfMemory,
        Error::Limit(limit) => limit.kind(),
        Error::Exit { status, close } => ErrorKind::Exit { status, close },
        Error::Stopped => ErrorKind::Stopped,
        Error::Internal(kind) => kind,
        other => heap
            .create_string(other.to_string().as_bytes())
            .map_or_else(identity, ErrorKind::Value),
    }
}

/// Returns a span's offset as a `usize`, which holds every offset of a source on the targets
/// Lunaferra runs on.
fn offset(offset: u32) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}
