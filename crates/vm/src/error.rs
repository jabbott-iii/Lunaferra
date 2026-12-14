//! The error type of the crate's functions, kept in a module of its own so that each module that
//! returns it can name it, with the context a runtime error carries: where a Lua function raised it,
//! the variable its message names, and the hint an error that reached the host may have.

use std::collections::TryReserveError;
use std::fmt;

use lunaferra_bytecode::ByteRange;

use crate::{Handle, Value};

/// The most bytes of a chunk's name that a message shows: PUC-Rio Lua 5.5.1's `LUA_IDSIZE`, which
/// counts the C string's terminating zero.
const ID_SIZE: usize = 60;

/// An error from one of this crate's functions.
///
/// Each variant but [`Error::Value`] and [`Error::Runtime`] is a *kind* of error. A runtime error
/// that Lunaferra shares with Lua 5.5 has PUC-Rio Lua 5.5.1's message. When an instruction of a Lua
/// function raises one, the interpreter wraps its kind in [`Error::Runtime`], with the chunk and
/// line it was raised at and the variable its message names, such as `(global 'x')`, which
/// PUC-Rio's message adds; [`Error::kind`] gives the kind of either (ADR-0051: runtime errors stay
/// typed). `error(v)` raises [`Error::Value`], which holds the Lua value.
///
/// Errors are compared by kind and by value, so `Error` is [`PartialEq`] but not [`Eq`], since a
/// float in an error value isn't.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// A handle names a slot that no longer holds the object it was made for: the object was freed,
    /// or its count reached zero and it is being freed. Only a bug in Lunaferra, such as a count
    /// decremented once too often, makes one, so the embedding API reports it as an internal error.
    StaleHandle(Handle),
    /// The system refused an allocation, or an arena already holds as many slots as a handle can
    /// name. Its message is PUC-Rio Lua's for a failed allocation.
    OutOfMemory,
    /// A table was given `nil` as the key of an entry to set. Its message is PUC-Rio Lua 5.5.1's.
    IndexIsNil,
    /// A table was given NaN as the key of an entry to set. Its message is PUC-Rio Lua 5.5.1's.
    IndexIsNan,
    /// `next` was given a key that the table doesn't hold. Its message is PUC-Rio Lua 5.5.1's.
    InvalidKeyToNext,
    /// A table was asked for an array part of more than 2^31 slots, or a hash part of more than
    /// 2^30 nodes. Its message is PUC-Rio Lua 5.5.1's.
    TableOverflow,
    /// The interpreter met code that breaks a rule the bytecode verifier checks, such as a word
    /// that decodes to no instruction, a jump past the code's end, or an index past a prototype's
    /// constants or children. The compiler emits no such code, so this is an internal error.
    InvalidCode,
    /// A call of a value that isn't a function and has no `__call` metamethod, whose type the
    /// error names. Its message is PUC-Rio Lua 5.5.1's.
    NotCallable(&'static str),
    /// An index of a value that isn't a table and has no `__index` or `__newindex` metamethod,
    /// whose type the error names. Its message is PUC-Rio Lua 5.5.1's.
    NotIndexable(&'static str),
    /// A read of a function-wide local, whose name the error holds, before any assignment to it
    /// (ADR-0025: locals by default, for the whole function).
    ReadBeforeAssignment(Box<str>),
    /// A `global` declaration that assigns a global, whose name the error holds, that already has a
    /// value. Its message is PUC-Rio Lua 5.5.1's.
    GlobalAlreadyDefined(Box<str>),
    /// A numeric `for` whose initial value, limit, or step isn't a number. Its message is PUC-Rio
    /// Lua 5.5.1's.
    ForNotNumber {
        /// What isn't a number: `initial value`, `limit`, or `step`.
        what: &'static str,
        /// The name of the type it has instead.
        got: &'static str,
    },
    /// A numeric `for` with a step of 0. Its message is PUC-Rio Lua 5.5.1's.
    ForStepZero,
    /// A `<close>` variable, whose name the error holds, given a value other than `nil` or `false`
    /// that has no `__close` metamethod. Its message is PUC-Rio Lua 5.5.1's.
    NonClosable(Box<str>),
    /// A read of `...` from a named vararg table whose field `n` isn't an integer from 0 to
    /// 1,073,741,823. Its message is PUC-Rio Lua 5.5.1's.
    VarargCount,
    /// A call that would need more than 1,000,000 slots of the register stack, PUC-Rio Lua 5.5.1's
    /// `LUAI_MAXSTACK`. Its message is PUC-Rio Lua 5.5.1's.
    StackOverflow,
    /// An arithmetic operator, unary `-`, or unary `+` given a value it can't take, none of them a
    /// string, whose type the error names: the first operand that isn't a number. Its message is
    /// PUC-Rio Lua 5.5.1's.
    Arithmetic(&'static str),
    /// An arithmetic operator or unary `-` given a string and a value it can't take with it, such
    /// as `"10" + 1`, since nothing converts between strings and numbers (ADR-0023). Its message is
    /// the one PUC-Rio Lua 5.5.1's string library gives for a string that isn't a numeral.
    StringArithmetic {
        /// The operator's event, the name of its metamethod without `__`, such as `add`.
        event: &'static str,
        /// The type of the left operand, or of the only one.
        left: &'static str,
        /// The type of the right operand, or of the only one again.
        right: &'static str,
    },
    /// A bitwise operator given a value that isn't a number, whose type the error names: the first
    /// operand that isn't one. Its message is PUC-Rio Lua 5.5.1's.
    Bitwise(&'static str),
    /// A bitwise operator given a float with no integer equal to it, such as `3.5`, an infinity,
    /// or a NaN. Its message is PUC-Rio Lua 5.5.1's.
    NoIntegerRepresentation,
    /// A bitwise operator given a float that has an integer value, such as `3.0`, which Lunaferra
    /// rejects as Python does (ADR-0024).
    BitwiseOnFloat,
    /// `/` or `//` with a divisor of zero, an integer or a float (ADR-0023). Its message is the
    /// one PUC-Rio Lua 5.5.1 gives for an integer `//`.
    DivideByZero,
    /// `%` with a divisor of zero, an integer or a float (ADR-0023). Its message is the one PUC-Rio
    /// Lua 5.5.1 gives for an integer `%`.
    ModuloByZero,
    /// A shift by a negative count (ADR-0023).
    NegativeShift,
    /// An ordering, `<`, `<=`, `>`, or `>=`, of two values that aren't two numbers or two strings.
    /// Its message is PUC-Rio Lua 5.5.1's, with the types in the order the instruction compares
    /// them.
    Compare {
        /// The type of the value on the left of the instruction's `<` or `<=`.
        left: &'static str,
        /// The type of the value on its right.
        right: &'static str,
    },
    /// `#` of a value that isn't a string, a table, or a collection, whose type the error names. Its
    /// message is PUC-Rio Lua 5.5.1's.
    Length(&'static str),
    /// `in` looking in a value that isn't a table, a string, or a collection, whose type the error
    /// names (ADR-0024).
    Membership(&'static str),
    /// `in` looking for a value that isn't a string, whose type the error names, in a string
    /// (ADR-0024).
    MembershipInString(&'static str),
    /// An index that went through 2,000 `__index` metamethods that are tables or other values,
    /// none of them a function, without finding a value: PUC-Rio Lua 5.5.1's `MAXTAGLOOP`. Its
    /// message is PUC-Rio Lua 5.5.1's.
    IndexChain,
    /// An assignment that went through 2,000 `__newindex` metamethods that aren't functions
    /// without storing its value: PUC-Rio Lua 5.5.1's `MAXTAGLOOP`. Its message is PUC-Rio Lua
    /// 5.5.1's.
    NewIndexChain,
    /// A call of a value whose `__call` metamethods, one leading to the next, passed 15 objects
    /// before reaching a function, as §8.1 of the Lua 5.5 manual allows. Its message is PUC-Rio
    /// Lua 5.5.1's.
    CallChain,
    /// A metamethod or a finalizer called while 200 others wait for theirs to return: PUC-Rio Lua
    /// 5.5.1's `LUAI_MAXCCALLS`, the limit on calls that its C code nests. A metamethod that runs
    /// itself again without end stops here. Its message is PUC-Rio Lua 5.5.1's.
    CStackOverflow,
    /// A `__bool` metamethod that returned a value other than a boolean, whose type the error
    /// names (ADR-0026: the details of truth).
    BoolNotBoolean(&'static str),
    /// A `__tostring` metamethod that returned a value other than a string or a number. Its
    /// message is PUC-Rio Lua 5.5.1's.
    TostringNotString,
    /// A format spec, on an f-string field or given to `format`, for a value that isn't a number
    /// or a string and has no `__format` metamethod, whose type the error names (ADR-0061: the
    /// details of the format mini-language).
    Format(&'static str),
    /// A `__format` metamethod that returned a value other than a string (ADR-0026).
    FormatNotString,
    /// A format spec that the mini-language refuses for its value, with CPython 3.12's message
    /// lowercased and without a final period, such as
    /// `unknown format code 'd' for object of type 'float'` (ADR-0061). The message is bytes,
    /// since it may quote the spec, which need not be valid UTF-8.
    FormatSpec(Box<[u8]>),
    /// An index of a list or a tuple, whose type the error names, outside `-#c` to `#c - 1`, in a
    /// read or an assignment. Its message is Python's `IndexError`'s (ADR-0050: Python's messages
    /// for collections).
    IndexOutOfRange(&'static str),
    /// A list or a set, whose type the error names, used as a table key or a set member, alone or
    /// inside a tuple, since only a value that never changes hashes by value. Its message is
    /// Python's `unhashable type` (ADR-0050).
    Unhashable(&'static str),
    /// A Lua value raised as an error: by `error`, by a native function, or again by a script that
    /// caught it. The value is a counted reference that whoever gets the error owns and releases
    /// with [`Arenas::release`](crate::Arenas::release); cloning the error copies the reference
    /// without counting it. Its `Display` names only the value's type, as
    /// `(error object is a string value)`, since its text is in the heap:
    /// [`Heap::error_text`](crate::Heap::error_text) gives the text.
    Value(Value),
    /// A runtime error with the context PUC-Rio Lua 5.5.1's message gives it: where a Lua function
    /// raised it, and the variable or metamethod it names (ADR-0051).
    Runtime(Box<RuntimeError>),
    /// An error raised while `xpcall`'s message handler handled one, once 220 calls are nested:
    /// PUC-Rio Lua 5.5.1's `LUAI_MAXCCALLS / 10 * 11`. Its message is PUC-Rio Lua 5.5.1's.
    ErrorInErrorHandling,
    /// A yield from a coroutine while a call that can't yield runs in it: a native function's plain
    /// call, a finalizer, a message handler, or a `__close` that an error or a `close` called
    /// (ADR-0053). Its message is PUC-Rio Lua 5.5.1's.
    YieldAcrossBoundary,
    /// A yield from the main thread, which no coroutine runs. Its message is PUC-Rio Lua 5.5.1's.
    YieldOutsideCoroutine,
    /// A resume of a coroutine that is running, or that resumed the one running. Its message is
    /// PUC-Rio Lua 5.5.1's.
    ResumeNonSuspended,
    /// A resume of a coroutine that returned, or that an error ended. Its message is PUC-Rio Lua
    /// 5.5.1's.
    ResumeDead,
    /// A resume with more values than the coroutine's stack can hold. Its message is PUC-Rio Lua
    /// 5.5.1's.
    ResumeArguments,
    /// A coroutine that yielded or returned more values than its resumer's stack can hold. Its
    /// message is PUC-Rio Lua 5.5.1's.
    ResumeResults,
    /// A `close` of a coroutine that resumed the one running, or of the main thread from a
    /// coroutine. Its message is PUC-Rio Lua 5.5.1's.
    CloseNormal,
    /// A `close` of the main thread, from the main thread (ADR-0065). Its message is PUC-Rio Lua
    /// 5.5.1's.
    CloseMain,
    /// A `require` of a module that neither the host added nor, in a state with `package`, any of
    /// `package.searchers` found. Its message is PUC-Rio Lua 5.5.1's, `module 'name' not found`,
    /// then, with `package`, a colon and what the searchers said (ADR-0071: the host's modules and
    /// the error of a module not found). `require` raises it, inside [`Error::Runtime`] with its
    /// caller's position and a hint, only when the error leaves the script, and else raises its
    /// message as a string, as PUC-Rio's `luaL_error` does. The bytes are the module's name and the
    /// searchers' messages, which need not be valid UTF-8.
    ModuleNotFound {
        /// The module's name, up to its first zero byte, as `require` reads it.
        name: Box<[u8]>,
        /// What `package.searchers` said, each message after a line feed and a tab, in a state with
        /// `package`; `None` in a state without it, whose message has no colon.
        tried: Option<Box<[u8]>>,
    },
    /// A chunk of source text that [`Vm::load_text`](crate::Vm::load_text) couldn't compile. It
    /// holds PUC-Rio Lua 5.5.1's message for the first error, as `load` returns it: the chunk's
    /// name and the line before the message, such as `input:1: unexpected symbol near '='`, or
    /// `C stack overflow` alone for nesting too deep. The message is bytes, since the text after
    /// `near` is a copy of the source, which need not be valid UTF-8.
    Syntax(Box<[u8]>),
    /// The state's memory limit stopped the script: an allocation would have made the heap count
    /// more than `limit` bytes, even after a loop collection, or reading a source would have taken
    /// more than the bytes left. No protected call catches it, and no Lua code runs after it in
    /// the call it stopped (ADR-0014: the VM is the sandbox; ADR-0059). Its message names the
    /// setting that raises the limit, as `memory limit of 1024 bytes reached (Limits::memory)`
    /// (ADR-0075).
    MemoryLimit {
        /// The limit, in bytes.
        limit: u64,
    },
    /// The state's instruction limit stopped the script: one call from the host would have run
    /// more than `limit` instructions and work units. No protected call catches it, and no Lua
    /// code runs after it in the call it stopped (ADR-0014, ADR-0021, ADR-0059). Its message names
    /// the setting that raises the limit, as
    /// `instruction limit of 1000 reached in one call (Limits::instructions)` (ADR-0075).
    InstructionLimit {
        /// The limit, in instructions and work units.
        limit: u64,
    },
    /// The script called `os.exit`, which ends no process: it stops the script and asks the host
    /// to end with `status`. No protected call catches it, and no Lua code runs after it in the
    /// call it stopped, as after a limit (ADR-0068: `os.exit` stops the script for the host).
    Exit {
        /// The status to end with, as C's `exit` takes it: 0 for `os.exit(true)` and 1 for
        /// `os.exit(false)`.
        status: i32,
        /// Whether the script asked to close the state first, as `os.exit`'s second argument does,
        /// which runs the finalizers of the objects still marked for one.
        close: bool,
    },
    /// The host stopped the script: the output sink it set returned `ControlFlow::Break` for
    /// something the script wrote ([`Vm::set_output_sink`](crate::Vm::set_output_sink)). As after
    /// a limit, no protected call catches it, and no Lua code runs after it in the call it stopped
    /// (ADR-0079: an output sink may stop the script).
    Stopped,
}

impl Error {
    /// Returns the error's kind: the error inside an [`Error::Runtime`], or the error itself.
    #[must_use]
    pub fn kind(&self) -> &Self {
        match self {
            Self::Runtime(runtime) => &runtime.kind,
            other => other,
        }
    }

    /// Returns the context of an [`Error::Runtime`], or `None` for any other error.
    #[must_use]
    pub fn as_runtime(&self) -> Option<&RuntimeError> {
        match self {
            Self::Runtime(runtime) => Some(runtime),
            _ => None,
        }
    }

    /// Returns whether the error is an internal one, which a protected call doesn't catch:
    /// [`Error::StaleHandle`] or [`Error::InvalidCode`], which only a bug in Lunaferra or code that
    /// breaks the bytecode's rules raises (ADR-0051).
    #[must_use]
    pub fn is_internal(&self) -> bool {
        matches!(self.kind(), Self::StaleHandle(_) | Self::InvalidCode)
    }

    /// Returns whether the error is a limit's: [`Error::MemoryLimit`] or
    /// [`Error::InstructionLimit`].
    #[must_use]
    pub fn is_limit(&self) -> bool {
        matches!(
            self.kind(),
            Self::MemoryLimit { .. } | Self::InstructionLimit { .. }
        )
    }

    /// Returns whether the error stops the script for the host: a limit's (ADR-0014),
    /// [`Error::Exit`], which `os.exit` raises (ADR-0068), or [`Error::Stopped`], which the host's
    /// output sink raises (ADR-0079). No Lua code runs after one in the call it stopped, and the
    /// finalizers that wait are held for the next collection (ADR-0059).
    #[must_use]
    pub fn is_stop(&self) -> bool {
        self.is_limit() || matches!(self.kind(), Self::Exit { .. } | Self::Stopped)
    }

    /// Returns whether no protected call catches the error: an internal error, which only a bug or
    /// code that breaks the bytecode's rules raises (ADR-0051), or one that stops the script for
    /// the host ([`Error::is_stop`]). `pcall`, `xpcall`, `coroutine.resume`, and a finalizer pass
    /// it on, and no message handler or `__close` runs for it.
    #[must_use]
    pub fn is_uncatchable(&self) -> bool {
        self.is_internal() || self.is_stop()
    }

    /// Returns whether the error is a want of memory, which a loop collection may cure:
    /// [`Error::OutOfMemory`] or [`Error::MemoryLimit`].
    pub(crate) fn wants_memory(&self) -> bool {
        matches!(self, Self::OutOfMemory | Self::MemoryLimit { .. })
    }

    /// Returns whether an instruction that raises this error adds its position and variable to
    /// it: every kind but [`Error::OutOfMemory`], whose message PUC-Rio gives without a position,
    /// and the internal errors. An error value, an error that has its context already, and a
    /// syntax error, whose message names its chunk and line, get no more.
    pub(crate) fn is_bare(&self) -> bool {
        !matches!(
            self,
            Self::StaleHandle(_)
                | Self::OutOfMemory
                | Self::InvalidCode
                | Self::Value(_)
                | Self::Runtime(_)
                | Self::ErrorInErrorHandling
                | Self::Syntax(_)
                | Self::MemoryLimit { .. }
                | Self::InstructionLimit { .. }
                | Self::Exit { .. }
                | Self::Stopped
        )
    }

    /// Wraps a bare kind in [`Error::Runtime`] with no position and no variable, so that the
    /// instruction that called the native function that returned it adds none, as PUC-Rio's C
    /// functions raise errors without a position. Any other error is returned as it is.
    pub(crate) fn raised_by_native(self) -> Self {
        if self.is_bare() {
            Self::Runtime(Box::new(RuntimeError::new(self, None, None)))
        } else {
            self
        }
    }
}

/// A runtime error with the context PUC-Rio Lua 5.5.1's message gives it (ADR-0051), and the hint
/// that Lunaferra works out for it once it reaches the host (ADR-0056).
///
/// Its `Display` is PUC-Rio's message: the position and `: `, when there is one, then the kind's
/// message with the variable's description, such as
/// `main.lua:3: attempt to index a nil value (global 'config')`. The hint isn't part of it, so a
/// script that catches the error sees the message alone.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RuntimeError {
    /// The error's kind, never [`Error::Runtime`], [`Error::Value`], or an internal error.
    pub kind: Error,
    /// Where a Lua function raised it, or `None` for an error that a native function or the VM
    /// raised outside an instruction, such as a protected call's callee that can't be called.
    pub position: Option<Position>,
    /// The variable or metamethod the message names, if the bytecode gives one.
    pub variable: Option<Variable>,
    /// A likely fix, when one applies, which the VM works out only for an error raised while no
    /// protected call, coroutine, or finalizer runs, which only the host sees (ADR-0056).
    pub hint: Option<Hint>,
}

impl RuntimeError {
    /// Returns a runtime error of kind `kind`, raised at `position`, whose message names
    /// `variable`, with no hint.
    #[must_use]
    pub const fn new(kind: Error, position: Option<Position>, variable: Option<Variable>) -> Self {
        Self {
            kind,
            position,
            variable,
            hint: None,
        }
    }
}

/// Where an instruction of a Lua function raised an error: its chunk, its line, and the span of
/// the expression at fault.
///
/// Its `Display` is `chunk:line`, with the chunk's name shown as PUC-Rio Lua 5.5.1's
/// `luaO_chunkid` shows it: a name that starts with `=` or `@` without that character, and any
/// other as `[string "..."]`, each cut to fit 60 bytes. A line the debug information doesn't
/// give, as in a function from a stripped chunk, shows as `-1`, as PUC-Rio's `luaG_addinfo` writes
/// it (ADR-0073).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Position {
    /// The chunk's name, as the prototype's debug information holds it, such as `@main.lua`.
    pub source: Box<[u8]>,
    /// The source line of the instruction, or `None` when the debug information has none.
    pub line: Option<u32>,
    /// The bytes of the chunk's source that the error points at, or `None` when the debug
    /// information has no spans: the expression whose value the message names, when an
    /// instruction read it, such as `pirnt` in `pirnt("hi")`, and else the whole expression of the
    /// instruction that raised the error, such as `a < b` (ADR-0056).
    pub span: Option<ByteRange>,
}

impl Position {
    /// Returns a position in the chunk named `source` at `line`, with no span.
    #[must_use]
    pub fn new(source: &[u8], line: Option<u32>) -> Self {
        Self {
            source: Box::from(source),
            line,
            span: None,
        }
    }

    /// Returns the position with `span` as its span.
    #[must_use]
    pub fn with_span(self, span: Option<ByteRange>) -> Self {
        Self { span, ..self }
    }

    /// Returns the chunk's name as a message shows it, as PUC-Rio Lua 5.5.1's `luaO_chunkid`
    /// writes it.
    #[must_use]
    pub fn chunk(&self) -> Vec<u8> {
        chunk_id(&self.source)
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let chunk = String::from_utf8_lossy(&self.chunk()).into_owned();
        match self.line {
            Some(line) => write!(f, "{chunk}:{line}"),
            None => write!(f, "{chunk}:-1"),
        }
    }
}

/// Returns the name of the chunk `source` as PUC-Rio Lua 5.5.1's `luaO_chunkid` writes it into
/// a buffer of 60 bytes.
pub(crate) fn chunk_id(source: &[u8]) -> Vec<u8> {
    const MORE: &[u8] = b"...";
    match source.split_first() {
        Some((b'=', rest)) => rest[..rest.len().min(ID_SIZE - 1)].to_vec(),
        Some((b'@', rest)) if source.len() <= ID_SIZE => rest.to_vec(),
        Some((b'@', rest)) => {
            // The buffer keeps `...` and the end of the name, with room for the zero.
            let kept = ID_SIZE - MORE.len() - 1;
            [MORE, &rest[rest.len() - kept..]].concat()
        }
        _ => {
            // Room for the prefix, `...`, the suffix, and the zero.
            let room = ID_SIZE - b"[string \"...\"]".len() - 1;
            let line = source.iter().position(|&byte| byte == b'\n');
            let mut id = b"[string \"".to_vec();
            match line {
                None if source.len() < room => id.extend_from_slice(source),
                _ => {
                    let end = line.unwrap_or(source.len()).min(room);
                    id.extend_from_slice(&source[..end]);
                    id.extend_from_slice(MORE);
                }
            }
            id.extend_from_slice(b"\"]");
            id
        }
    }
}

/// The variable or metamethod a runtime error's message names, as PUC-Rio Lua 5.5.1's
/// `varinfo` and `funcnamefromcode` find it in the bytecode, such as `(local 'x')`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variable {
    /// What the name is.
    pub kind: VariableKind,
    /// The name, such as `x`, `integer index` for a field read with a constant integer key, or the
    /// event of a metamethod without `__`, such as `index`.
    pub name: Box<str>,
}

impl Variable {
    /// Returns a variable of kind `kind` named `name`.
    #[must_use]
    pub fn new(kind: VariableKind, name: &str) -> Self {
        Self {
            kind,
            name: Box::from(name),
        }
    }
}

impl fmt::Display for Variable {
    /// Writes ` (kind 'name')`, as PUC-Rio's `formatvarinfo` does, with the space before it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, " ({} '{}')", self.kind.name(), self.name)
    }
}

/// A likely fix for a runtime error that reached the host, which its `Display` writes, such as
/// "did you mean `print`?" (ADR-0029: runtime errors with their source line, a caret, and a hint).
///
/// The VM works out a hint only for an error raised while no protected call, coroutine, or
/// finalizer runs, so a script never sees one, and an error that `pcall` catches costs only that
/// test (ADR-0056).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hint {
    /// The visible name closest to the one the message names, whose value is `nil`: a key of the
    /// table it was read from, or of the tables that table's `__index` leads to, and for a global
    /// also a local or an upvalue, within two edits; or, for [`Error::ModuleNotFound`], the closest
    /// module the host added (ADR-0071).
    DidYouMean(Box<str>),
    /// The local this name, read before any assignment, would be in the nearest enclosing function
    /// that has a local of the name, which a `nonlocal` declaration reaches.
    Nonlocal(Box<str>),
    /// `+` between a string and a number, which never converts one into the other (ADR-0023).
    Tostring,
    /// An index of `nil` through `self`, a function's first parameter, as when a method is called
    /// with `.`, which passes no object.
    CallWithColon,
    /// A list or a tuple, whose type it names, indexed out of range, with its length.
    Length {
        /// `list` or `tuple`.
        type_name: &'static str,
        /// The number of elements.
        length: usize,
    },
}

impl fmt::Display for Hint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DidYouMean(name) => write!(f, "did you mean `{name}`?"),
            Self::Nonlocal(name) => write!(f, "add `nonlocal {name}`"),
            Self::Tostring => f.write_str("convert with `tostring(n)`, or use an f-string"),
            Self::CallWithColon => f.write_str("call it with `:`"),
            Self::Length {
                type_name,
                length: 0,
            } => write!(f, "the {type_name} is empty"),
            Self::Length { type_name, length } => {
                let elements = if *length == 1 { "element" } else { "elements" };
                write!(
                    f,
                    "the {type_name} has {length} {elements}, at indexes -{length} to {}",
                    length - 1
                )
            }
        }
    }
}

/// What a name in a runtime error's message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum VariableKind {
    /// A global: a field of `_ENV` read with a constant name.
    Global,
    /// A local variable.
    Local,
    /// An upvalue.
    Upvalue,
    /// A field of a table that isn't `_ENV`, read with a constant key.
    Field,
    /// A method, read by `obj:name(...)`.
    Method,
    /// A string constant.
    Constant,
    /// A metamethod, named by its event without `__`, such as `index`, or `__gc` for a finalizer.
    Metamethod,
    /// The iterator of a generic `for`.
    ForIterator,
    /// A function a hook calls, named `?`, as PUC-Rio's `funcnamefromcall` names it (ADR-0072).
    Hook,
}

impl VariableKind {
    /// Returns the kind's name in a message, as PUC-Rio Lua 5.5.1 writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Local => "local",
            Self::Upvalue => "upvalue",
            Self::Field => "field",
            Self::Method => "method",
            Self::Constant => "constant",
            Self::Metamethod => "metamethod",
            Self::ForIterator => "for iterator",
            Self::Hook => "hook",
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let position = self
            .position
            .as_ref()
            .map_or_else(String::new, |position| format!("{position}: "));
        match (&self.kind, &self.variable) {
            // PUC-Rio's `luaG_tointerror` names the variable after `number`.
            (Error::NoIntegerRepresentation, Some(variable)) => {
                write!(
                    f,
                    "{position}number{variable} has no integer representation"
                )
            }
            (kind, Some(variable)) => write!(f, "{position}{kind}{variable}"),
            (kind, None) => write!(f, "{position}{kind}"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleHandle(handle) => write!(
                f,
                "internal error: a stale handle names slot {} at generation {}",
                handle.index, handle.generation
            ),
            Self::OutOfMemory => f.write_str("not enough memory"),
            Self::IndexIsNil => f.write_str("table index is nil"),
            Self::IndexIsNan => f.write_str("table index is NaN"),
            Self::InvalidKeyToNext => f.write_str("invalid key to 'next'"),
            Self::TableOverflow => f.write_str("table overflow"),
            Self::InvalidCode => {
                f.write_str("internal error: the code breaks a rule of the bytecode verifier")
            }
            Self::NotCallable(name) => write!(f, "attempt to call a {name} value"),
            Self::NotIndexable(name) => write!(f, "attempt to index a {name} value"),
            Self::ReadBeforeAssignment(name) => write!(f, "local '{name}' read before assignment"),
            Self::GlobalAlreadyDefined(name) => write!(f, "global '{name}' already defined"),
            Self::ForNotNumber { what, got } => {
                write!(f, "bad 'for' {what} (number expected, got {got})")
            }
            Self::ForStepZero => f.write_str("'for' step is zero"),
            Self::NonClosable(name) => write!(f, "variable '{name}' got a non-closable value"),
            Self::VarargCount => f.write_str("vararg table has no proper 'n'"),
            Self::StackOverflow => f.write_str("stack overflow"),
            Self::Arithmetic(name) => write!(f, "attempt to perform arithmetic on a {name} value"),
            Self::StringArithmetic { event, left, right } => {
                write!(f, "attempt to {event} a '{left}' with a '{right}'")
            }
            Self::Bitwise(name) => {
                write!(f, "attempt to perform bitwise operation on a {name} value")
            }
            Self::NoIntegerRepresentation => f.write_str("number has no integer representation"),
            Self::BitwiseOnFloat => {
                f.write_str("attempt to perform bitwise operation on a float value")
            }
            Self::DivideByZero => f.write_str("attempt to divide by zero"),
            Self::ModuloByZero => f.write_str("attempt to perform 'n%0'"),
            Self::NegativeShift => f.write_str("attempt to shift by a negative count"),
            Self::Compare { left, right } if left == right => {
                write!(f, "attempt to compare two {left} values")
            }
            Self::Compare { left, right } => write!(f, "attempt to compare {left} with {right}"),
            Self::Length(name) => write!(f, "attempt to get length of a {name} value"),
            Self::Membership(name) => write!(f, "attempt to test membership in a {name} value"),
            Self::MembershipInString(name) => {
                write!(
                    f,
                    "attempt to test membership of a {name} value in a string"
                )
            }
            Self::IndexChain => f.write_str("'__index' chain too long; possible loop"),
            Self::NewIndexChain => f.write_str("'__newindex' chain too long; possible loop"),
            Self::CallChain => f.write_str("'__call' chain too long"),
            Self::CStackOverflow => f.write_str("C stack overflow"),
            Self::BoolNotBoolean(name) => {
                write!(f, "'__bool' must return a boolean, not a {name} value")
            }
            Self::TostringNotString => f.write_str("'__tostring' must return a string"),
            Self::Format(name) => write!(f, "attempt to format a {name} value"),
            Self::FormatNotString => f.write_str("'__format' must return a string"),
            Self::FormatSpec(message) => f.write_str(&String::from_utf8_lossy(message)),
            Self::IndexOutOfRange(name) => write!(f, "{name} index out of range"),
            Self::Unhashable(name) => write!(f, "unhashable type: '{name}'"),
            Self::Value(value) => {
                write!(f, "(error object is a {} value)", value.type_name())
            }
            Self::Runtime(runtime) => runtime.fmt(f),
            Self::ErrorInErrorHandling => f.write_str("error in error handling"),
            Self::YieldAcrossBoundary => f.write_str("attempt to yield across a C-call boundary"),
            Self::YieldOutsideCoroutine => f.write_str("attempt to yield from outside a coroutine"),
            Self::ResumeNonSuspended => f.write_str("cannot resume non-suspended coroutine"),
            Self::ResumeDead => f.write_str("cannot resume dead coroutine"),
            Self::ResumeArguments => f.write_str("too many arguments to resume"),
            Self::ResumeResults => f.write_str("too many results to resume"),
            Self::CloseNormal => f.write_str("cannot close a normal coroutine"),
            Self::CloseMain => f.write_str("cannot close main thread"),
            Self::ModuleNotFound { name, tried } => write!(
                f,
                "module '{}' not found{}{}",
                String::from_utf8_lossy(name),
                if tried.is_some() { ":" } else { "" },
                String::from_utf8_lossy(tried.as_deref().unwrap_or_default())
            ),
            Self::Syntax(message) => f.write_str(&String::from_utf8_lossy(message)),
            Self::MemoryLimit { limit } => {
                write!(f, "memory limit of {limit} bytes reached (Limits::memory)")
            }
            Self::InstructionLimit { limit } => write!(
                f,
                "instruction limit of {limit} reached in one call (Limits::instructions)"
            ),
            Self::Exit { status, .. } => write!(f, "the script exited with status {status}"),
            Self::Stopped => f.write_str("the host stopped the script"),
        }
    }
}

impl std::error::Error for Error {}

impl From<TryReserveError> for Error {
    /// Turns a refused reservation into [`Error::OutOfMemory`].
    fn from(_: TryReserveError) -> Self {
        Self::OutOfMemory
    }
}

impl From<lunaferra_bytecode::Error> for Error {
    /// Turns a word that decodes to no instruction into [`Error::InvalidCode`].
    fn from(_: lunaferra_bytecode::Error) -> Self {
        Self::InvalidCode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_handle_is_an_internal_error_that_names_its_slot() {
        let handle = Handle {
            index: 3,
            generation: 7,
        };
        assert_eq!(
            Error::StaleHandle(handle).to_string(),
            "internal error: a stale handle names slot 3 at generation 7"
        );
    }

    #[test]
    fn out_of_memory_has_the_message_lua_gives() {
        assert_eq!(Error::OutOfMemory.to_string(), "not enough memory");
    }

    #[test]
    fn the_table_errors_have_the_messages_lua_gives() {
        assert_eq!(Error::IndexIsNil.to_string(), "table index is nil");
        assert_eq!(Error::IndexIsNan.to_string(), "table index is NaN");
        assert_eq!(Error::InvalidKeyToNext.to_string(), "invalid key to 'next'");
        assert_eq!(Error::TableOverflow.to_string(), "table overflow");
    }

    #[test]
    fn the_runtime_errors_have_the_messages_lua_gives() {
        let messages = [
            Error::NotCallable("nil"),
            Error::NotIndexable("number"),
            Error::GlobalAlreadyDefined(Box::from("x")),
            Error::ForNotNumber {
                what: "initial value",
                got: "string",
            },
            Error::ForStepZero,
            Error::NonClosable(Box::from("f")),
            Error::VarargCount,
            Error::StackOverflow,
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "attempt to call a nil value",
                "attempt to index a number value",
                "global 'x' already defined",
                "bad 'for' initial value (number expected, got string)",
                "'for' step is zero",
                "variable 'f' got a non-closable value",
                "vararg table has no proper 'n'",
                "stack overflow",
            ]
        );
    }

    #[test]
    fn the_operators_errors_have_the_messages_lua_gives() {
        let messages = [
            Error::Arithmetic("nil"),
            Error::StringArithmetic {
                event: "add",
                left: "string",
                right: "number",
            },
            Error::Bitwise("table"),
            Error::NoIntegerRepresentation,
            Error::DivideByZero,
            Error::ModuloByZero,
            Error::Compare {
                left: "number",
                right: "string",
            },
            Error::Compare {
                left: "table",
                right: "table",
            },
            Error::Length("nil"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "attempt to perform arithmetic on a nil value",
                "attempt to add a 'string' with a 'number'",
                "attempt to perform bitwise operation on a table value",
                "number has no integer representation",
                "attempt to divide by zero",
                "attempt to perform 'n%0'",
                "attempt to compare number with string",
                "attempt to compare two table values",
                "attempt to get length of a nil value",
            ]
        );
    }

    #[test]
    fn the_operators_own_errors_follow_lua_s_wording() {
        let messages = [
            Error::BitwiseOnFloat,
            Error::NegativeShift,
            Error::Membership("number"),
            Error::MembershipInString("number"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "attempt to perform bitwise operation on a float value",
                "attempt to shift by a negative count",
                "attempt to test membership in a number value",
                "attempt to test membership of a number value in a string",
            ]
        );
    }

    #[test]
    fn the_metamethods_errors_have_the_messages_lua_gives() {
        let messages = [
            Error::IndexChain,
            Error::NewIndexChain,
            Error::CallChain,
            Error::CStackOverflow,
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "'__index' chain too long; possible loop",
                "'__newindex' chain too long; possible loop",
                "'__call' chain too long",
                "C stack overflow",
            ]
        );
    }

    #[test]
    fn a_bool_metamethod_that_returns_another_type_names_it() {
        assert_eq!(
            Error::BoolNotBoolean("number").to_string(),
            "'__bool' must return a boolean, not a number value"
        );
    }

    #[test]
    fn a_tostring_metamethod_that_returns_no_string_has_lua_s_message() {
        assert_eq!(
            Error::TostringNotString.to_string(),
            "'__tostring' must return a string"
        );
    }

    #[test]
    fn the_format_errors_name_the_type_or_give_python_s_words() {
        assert_eq!(
            Error::Format("table").to_string(),
            "attempt to format a table value"
        );
        assert_eq!(
            Error::FormatNotString.to_string(),
            "'__format' must return a string"
        );
        assert_eq!(
            Error::FormatSpec(Box::from(
                &b"invalid format specifier '\xff' for object of type 'string'"[..]
            ))
            .to_string(),
            "invalid format specifier '\u{fffd}' for object of type 'string'"
        );
    }

    #[test]
    fn a_module_not_found_has_puc_rio_s_message_with_what_the_searchers_said() {
        let without_package = Error::ModuleNotFound {
            name: Box::from(&b"gmae"[..]),
            tried: None,
        };
        assert_eq!(without_package.to_string(), "module 'gmae' not found");
        let with_package = Error::ModuleNotFound {
            name: Box::from(&b"g\xffme"[..]),
            tried: Some(Box::from(&b"\n\tno field package.preload['g\xffme']"[..])),
        };
        assert_eq!(
            with_package.to_string(),
            "module 'g\u{fffd}me' not found:\n\tno field package.preload['g\u{fffd}me']"
        );
        let no_searchers = Error::ModuleNotFound {
            name: Box::from(&b"x"[..]),
            tried: Some(Box::from(&b""[..])),
        };
        assert_eq!(no_searchers.to_string(), "module 'x' not found:");
    }

    #[test]
    fn the_interpreter_s_own_errors_name_what_went_wrong() {
        assert_eq!(
            Error::ReadBeforeAssignment(Box::from("total")).to_string(),
            "local 'total' read before assignment"
        );
        assert_eq!(
            Error::InvalidCode.to_string(),
            "internal error: the code breaks a rule of the bytecode verifier"
        );
    }

    #[test]
    fn the_collections_errors_have_python_s_messages() {
        assert_eq!(
            Error::IndexOutOfRange("list").to_string(),
            "list index out of range"
        );
        assert_eq!(
            Error::IndexOutOfRange("tuple").to_string(),
            "tuple index out of range"
        );
        assert_eq!(
            Error::Unhashable("list").to_string(),
            "unhashable type: 'list'"
        );
        assert_eq!(
            Error::Unhashable("set").to_string(),
            "unhashable type: 'set'"
        );
    }

    #[test]
    fn a_chunk_s_name_shows_as_puc_rio_shows_it() {
        let shown = |source: &[u8]| String::from_utf8(chunk_id(source)).unwrap();
        assert_eq!(shown(b"=stdin"), "stdin");
        assert_eq!(shown(b"@main.lua"), "main.lua");
        assert_eq!(shown(b"x = 1"), "[string \"x = 1\"]");
        assert_eq!(shown(b""), "[string \"\"]");
        assert_eq!(shown(b"x = 1\nreturn x"), "[string \"x = 1...\"]");
        // Each kind keeps what fits in 60 bytes with the C string's zero.
        let long = "a".repeat(70);
        assert_eq!(shown(format!("={long}").as_bytes()), "a".repeat(59));
        let path = format!("@/{}/end.lua", "d".repeat(70));
        assert_eq!(
            shown(path.as_bytes()),
            format!("...{}", &path[path.len() - 56..])
        );
        assert_eq!(
            shown(format!("@{}", "f".repeat(59)).as_bytes()),
            "f".repeat(59)
        );
        assert_eq!(
            shown(long.as_bytes()),
            format!("[string \"{}...\"]", "a".repeat(45))
        );
        assert_eq!(
            shown("b".repeat(44).as_bytes()),
            format!("[string \"{}\"]", "b".repeat(44))
        );
    }

    #[test]
    fn a_runtime_error_shows_its_position_and_variable_as_puc_rio_does() {
        let position = Position::new(b"@main.lua", Some(12));
        assert_eq!(position.chunk(), b"main.lua");
        let local = Variable::new(VariableKind::Local, "x");
        let error = |kind, position, variable| {
            Error::Runtime(Box::new(RuntimeError::new(kind, position, variable))).to_string()
        };
        assert_eq!(
            error(
                Error::NotCallable("nil"),
                Some(position.clone()),
                Some(local.clone())
            ),
            "main.lua:12: attempt to call a nil value (local 'x')"
        );
        assert_eq!(
            error(Error::NoIntegerRepresentation, None, Some(local)),
            "number (local 'x') has no integer representation"
        );
        assert_eq!(
            error(
                Error::ForStepZero,
                Some(Position::new(b"=stdin", None)),
                None
            ),
            "stdin:-1: 'for' step is zero"
        );
    }

    #[test]
    fn each_kind_of_variable_has_puc_rio_s_name() {
        let names = [
            VariableKind::Global,
            VariableKind::Local,
            VariableKind::Upvalue,
            VariableKind::Field,
            VariableKind::Method,
            VariableKind::Constant,
            VariableKind::Metamethod,
            VariableKind::ForIterator,
        ]
        .map(VariableKind::name);
        assert_eq!(
            names,
            [
                "global",
                "local",
                "upvalue",
                "field",
                "method",
                "constant",
                "metamethod",
                "for iterator"
            ]
        );
        assert_eq!(
            Variable::new(VariableKind::ForIterator, "for iterator").to_string(),
            " (for iterator 'for iterator')"
        );
    }

    #[test]
    fn each_hint_writes_its_fix() {
        let hints = [
            Hint::DidYouMean(Box::from("print")),
            Hint::Nonlocal(Box::from("count")),
            Hint::Tostring,
            Hint::CallWithColon,
            Hint::Length {
                type_name: "list",
                length: 0,
            },
            Hint::Length {
                type_name: "tuple",
                length: 1,
            },
            Hint::Length {
                type_name: "list",
                length: 3,
            },
        ]
        .map(|hint| hint.to_string());
        assert_eq!(
            hints,
            [
                "did you mean `print`?",
                "add `nonlocal count`",
                "convert with `tostring(n)`, or use an f-string",
                "call it with `:`",
                "the list is empty",
                "the tuple has 1 element, at indexes -1 to 0",
                "the list has 3 elements, at indexes -3 to 2",
            ]
        );
    }

    #[test]
    fn a_position_s_span_leaves_its_text_as_it_is() {
        let span = ByteRange { start: 6, end: 11 };
        let position = Position::new(b"@main.lua", Some(2)).with_span(Some(span));
        assert_eq!(position.span, Some(span));
        assert_eq!(position.to_string(), "main.lua:2");
        assert_eq!(Position::new(b"@main.lua", Some(2)).span, None);
    }

    #[test]
    fn an_error_s_kind_and_whether_it_is_internal() {
        let wrapped = Error::Runtime(Box::new(RuntimeError::new(Error::InvalidCode, None, None)));
        assert_eq!(wrapped.kind(), &Error::InvalidCode);
        assert_eq!(
            wrapped.as_runtime(),
            Some(&RuntimeError::new(Error::InvalidCode, None, None))
        );
        assert_eq!(Error::OutOfMemory.as_runtime(), None);
        assert!(wrapped.is_internal());
        assert!(
            Error::StaleHandle(Handle {
                index: 0,
                generation: 0
            })
            .is_internal()
        );
        assert!(!Error::OutOfMemory.is_internal());
        assert_eq!(Error::OutOfMemory.kind(), &Error::OutOfMemory);
        assert_eq!(
            Error::Value(Value::Nil).to_string(),
            "(error object is a nil value)"
        );
        assert_eq!(
            Error::ErrorInErrorHandling.to_string(),
            "error in error handling"
        );
        // Only a bare kind gets a native function's empty context.
        assert_eq!(Error::OutOfMemory.raised_by_native(), Error::OutOfMemory);
        let syntax = Error::Syntax(Box::from(&b"input:1: unexpected symbol near '\x80'"[..]));
        assert_eq!(syntax.clone().raised_by_native(), syntax);
        assert_eq!(
            syntax.to_string(),
            "input:1: unexpected symbol near '\u{fffd}'"
        );
        assert_eq!(
            Error::ForStepZero.raised_by_native(),
            Error::Runtime(Box::new(RuntimeError::new(Error::ForStepZero, None, None)))
        );
    }

    #[test]
    fn a_limit_s_error_names_the_limit_and_passes_every_protected_call() {
        let memory = Error::MemoryLimit { limit: 4096 };
        let instructions = Error::InstructionLimit { limit: 1000 };
        assert_eq!(
            memory.to_string(),
            "memory limit of 4096 bytes reached (Limits::memory)"
        );
        assert_eq!(
            instructions.to_string(),
            "instruction limit of 1000 reached in one call (Limits::instructions)"
        );
        for limit in [&memory, &instructions] {
            assert!(limit.is_limit() && limit.is_uncatchable() && !limit.is_internal());
            // A limit's error gets no position from the instruction it stopped.
            assert_eq!(limit.clone().raised_by_native(), *limit);
        }
        assert!(Error::InvalidCode.is_uncatchable() && !Error::InvalidCode.is_limit());
        assert!(!Error::InvalidCode.is_stop() && memory.is_stop() && instructions.is_stop());
        assert!(!Error::OutOfMemory.is_uncatchable());
        assert!(memory.wants_memory() && Error::OutOfMemory.wants_memory());
        assert!(!instructions.wants_memory());
    }

    #[test]
    fn an_exit_stops_the_script_and_passes_every_protected_call() {
        let exit = Error::Exit {
            status: 3,
            close: true,
        };
        assert_eq!(exit.to_string(), "the script exited with status 3");
        assert!(exit.is_stop() && exit.is_uncatchable());
        assert!(!exit.is_limit() && !exit.is_internal() && !exit.wants_memory());
        // An exit gets no position from the native function that raised it.
        assert_eq!(exit.clone().raised_by_native(), exit);
    }

    #[test]
    fn the_host_s_stop_stops_the_script_and_passes_every_protected_call() {
        let stopped = Error::Stopped;
        assert_eq!(stopped.to_string(), "the host stopped the script");
        assert!(stopped.is_stop() && stopped.is_uncatchable());
        assert!(!stopped.is_limit() && !stopped.is_internal() && !stopped.wants_memory());
        // A stop gets no position from the native function that raised it.
        assert_eq!(stopped.clone().raised_by_native(), stopped);
    }

    #[test]
    fn a_word_that_decodes_to_nothing_is_invalid_code() {
        let undecodable = lunaferra_bytecode::Instruction::decode(0xff).unwrap_err();
        assert_eq!(Error::from(undecodable), Error::InvalidCode);
    }

    #[test]
    fn a_refused_reservation_is_out_of_memory() {
        let refused = Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err();
        assert_eq!(Error::from(refused), Error::OutOfMemory);
    }
}
