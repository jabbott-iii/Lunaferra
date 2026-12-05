//! Loading a chunk of source text: [`Vm::load_text`] reads it with `lunaferra-syntax`'s lexer and
//! parser, compiles it with `lunaferra-compiler`, and puts it in the heap as a function, or gives
//! PUC-Rio Lua 5.5.1's message for its first error, as `load` returns it. It is a module of its own
//! because it is the one place where the VM uses the parser and the compiler (ADR-0054: the VM
//! compiles `load`'s text).

use std::iter;

use lunaferra_bytecode::Prototype;
use lunaferra_compiler::compile;
use lunaferra_syntax::{
    CompactTree, Limits, Origin, ParseErrorKind, SourceError, SourceId, lex, parse, source_errors,
};

use super::Vm;
use crate::error::chunk_id;
use crate::function::{Cell, closure_charge};
use crate::meter::charge;
use crate::{Error, Object, Value};

impl Vm {
    /// Compiles `source`, a chunk of source text named `chunk`, and returns a Lua function of it,
    /// as a counted reference that the caller owns, as PUC-Rio Lua 5.5.1's `load` does for text.
    ///
    /// The chunk's name goes in the debug information of each of its prototypes, so that its
    /// errors name it as PUC-Rio's `luaO_chunkid` writes it: `=input` as `input`, `@main.lua` as
    /// `main.lua`, and any other name as `[string "..."]`. The function's first upvalue, its
    /// `_ENV`, is `env`, or the table of globals for `None`, and any other upvalue is `nil`, as
    /// [`Vm::load`] sets them. The source is read under the state's
    /// [`Limits`](crate::Limits): its length under the source length, and the memory reading it
    /// takes under the bytes the memory limit leaves (ADR-0042: reading a source takes at most 176
    /// bytes per byte). When that memory is more than the bytes left, a loop collection runs, and
    /// the source is read once more.
    ///
    /// # Examples
    ///
    /// ```
    /// use lunaferra_vm::{Error, Value, Vm};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let function = vm.load_text(b"return 6 * 7", b"=answer", None)?;
    /// assert_eq!(vm.call(function, &[])?, [Value::Integer(42)]);
    ///
    /// let broken = vm.load_text(b"x = = 1", b"=input", None);
    /// assert_eq!(
    ///     broken,
    ///     Err(Error::Syntax(Box::from(&b"input:1: unexpected symbol near '='"[..])))
    /// );
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::Syntax`] with PUC-Rio's message for the source's first lexical, syntax, or
    /// compile error, such as `input:1: unexpected symbol near '='`, or `C stack overflow` for
    /// nesting too deep, which PUC-Rio writes with no chunk name or line, and with the lexer's
    /// message for a source longer than the state's source length, such as `source of 20 bytes is
    /// longer than the limit of 16 bytes`; [`Error::MemoryLimit`] when reading the source, or the
    /// function made of it, would pass the memory limit after a loop collection;
    /// [`Error::StaleHandle`] when `env` refers to no live object; and [`Error::OutOfMemory`] when
    /// the system refuses an allocation.
    pub fn load_text(
        &mut self,
        source: &[u8],
        chunk: &[u8],
        env: Option<Value>,
    ) -> Result<Value, Error> {
        let env = env.unwrap_or_else(|| self.globals());
        self.heap
            .with_room(|heap| {
                let mut limits = Limits::default();
                limits.source_len = heap.limits().source_len;
                limits.memory = heap.meter.left();
                compile_text(source, chunk, &limits, heap.meter.limit())
            })
            .and_then(|prototype| self.load_with(prototype, env))
    }

    /// Puts `prototype`, a chunk's main prototype, and every prototype nested in it in the heap,
    /// and returns a Lua function of it, as a counted reference that the caller owns, whose first
    /// upvalue is `env` and whose other upvalues are `nil`, as [`Vm::load`] describes.
    pub(super) fn load_with(&mut self, prototype: Prototype, env: Value) -> Result<Value, Error> {
        let upvalues = prototype.upvalues.len();
        // The cells and the closure are counted on top of the prototypes, so their room comes
        // first, and then neither can be refused for want of memory.
        let room = charge(upvalues, Cell::CHARGE).saturating_add(closure_charge(upvalues));
        self.heap
            .load(prototype)
            .and_then(|proto| self.heap.make_room(room).map(|()| proto))
            .and_then(|proto| {
                iter::once(env)
                    .chain(iter::repeat(Value::Nil))
                    .take(upvalues)
                    .map(|value| {
                        self.heap
                            .increment(value)
                            .and_then(|()| self.heap.create_cell(Cell::Closed(value)))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .and_then(|cells| self.heap.create_closure(proto, cells))
            })
            .map(Value::Function)
    }
}

/// Returns the main prototype of `source`, a chunk named `chunk`, read under `limits`, with the name
/// in the debug information of each of its prototypes, or [`Error::Syntax`] with the message of its
/// first error, or [`Error::MemoryLimit`] naming `memory_limit` when reading it would take more
/// memory than the budget of `limits`.
fn compile_text(
    source: &[u8],
    chunk: &[u8],
    limits: &Limits,
    memory_limit: u64,
) -> Result<Prototype, Error> {
    let syntax = |error| syntax(error, memory_limit);
    // `lex` refuses a source longer than the limit, and `lex` and `parse` one whose reading would
    // take more memory than the budget.
    let (lexed, events) = lex(source, SourceId::new(0), Origin::String, limits)
        .and_then(|lexed| parse(source, &lexed).map(|events| (lexed, events)))
        .map_err(syntax)?;
    if let Some(first) = source_errors(&lexed, &events).first() {
        return Err(source_error(chunk, first));
    }
    // A source with no error builds a tree, unless the budget refuses it, so the tree's error is
    // one of the syntax crate's own, as the lexer's is.
    CompactTree::build(source, &lexed, &events)
        .map_err(syntax)
        .and_then(|tree| {
            compile(source, &lexed, &tree)
                .map_err(|error| located(chunk, error.line, &error.message()))
        })
        .map(|mut prototype| {
            name_chunk(&mut prototype, chunk);
            prototype
        })
}

/// Returns an error of the syntax crate as the VM's: a refusal of the budget for the memory of
/// reading a source as the memory limit's error, naming `memory_limit`, and any other as
/// [`Error::Syntax`], with its message.
fn syntax(error: lunaferra_syntax::Error, memory_limit: u64) -> Error {
    match error {
        lunaferra_syntax::Error::OverBudget { .. } => Error::MemoryLimit {
            limit: memory_limit,
        },
        other => Error::Syntax(other.to_string().into_bytes().into_boxed_slice()),
    }
}

/// Returns `error`, the first of a source named `chunk`, as [`Error::Syntax`] with PUC-Rio's
/// message: `C stack overflow` alone for nesting too deep, and any other with the chunk and line.
fn source_error(chunk: &[u8], error: &SourceError<'_>) -> Error {
    match error {
        SourceError::Parse(parse) if parse.kind == ParseErrorKind::NestingTooDeep => {
            Error::Syntax(parse.message().into_boxed_slice())
        }
        other => located(chunk, other.line(), &other.message()),
    }
}

/// Returns [`Error::Syntax`] with `message` after the name of the chunk `chunk` and `line`, as
/// PUC-Rio's `luaO_chunkid` and `luaX_syntaxerror` write them: `input:3: message`.
fn located(chunk: &[u8], line: u32, message: &[u8]) -> Error {
    let text = [
        chunk_id(chunk).as_slice(),
        format!(":{line}: ").as_bytes(),
        message,
    ]
    .concat();
    Error::Syntax(text.into_boxed_slice())
}

/// Names the chunk of `prototype` `chunk` in its debug information and in that of every prototype
/// nested in it, working from a list of its own instead of recursing.
fn name_chunk(prototype: &mut Prototype, chunk: &[u8]) {
    let mut pending = vec![prototype];
    while let Some(prototype) = pending.pop() {
        prototype.debug.source = Box::from(chunk);
        pending.extend(prototype.children.iter_mut());
    }
}
