//! `lunaferra-compiler` turns the compact syntax tree of `lunaferra-syntax` into the bytecode of
//! `lunaferra-bytecode`, as the [compiler spec] describes. Today it resolves names: it finds what
//! each name in a chunk means under Lunaferra's scoping rules, which the [language spec] gives
//! (ADR-0025: locals by default, for the whole function). The code generator, which allocates
//! registers and emits each function's prototype from that resolution, comes in tasks M2.6 and
//! M2.7 of the [roadmap].
//!
//! It depends on `lunaferra-syntax` and the standard library. The `lunaferra` crate, which hosts
//! depend on, will call it from `load`.
//!
//! # The parts
//!
//! - [`resolve`] resolves the names of a chunk from its source, its tokens, and its compact tree,
//!   and returns a [`Resolution`].
//! - A [`Resolution`] gives the [`Meaning`] of each name where it appears: a [`Binding`] of a
//!   variable, which is a [`Place`] in a register or an upvalue ([`Slot`]), a constant, or the
//!   running function; or a global, a field of `_ENV`. Indexing it with a [`VarId`] gives a
//!   [`Variable`], of a [`VariableKind`], in a function a [`FunctionRef`] names, and each
//!   function's [`FunctionScope`] lists its function-wide locals and its [`Upvalue`]s, each with
//!   its [`UpvalueSource`].
//! - [`Error`] is a compile error, of an [`ErrorKind`], with PUC-Rio Lua 5.5.1's message and line
//!   where the code is Lua's. [`Declaration`] names the declaration that a
//!   [`ErrorKind::DeclaredAfterUse`] reports.
//!
//! # Example
//!
//! ```
//! use lunaferra_compiler::{Binding, Meaning, Place, Slot, resolve};
//! use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let source = b"if c then x = 1 else x = 2 end\nprint(x)\n";
//! let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())?;
//! let tree = CompactTree::build(source, &lexed, &parse(source, &lexed))?;
//! let resolution = resolve(source, &lexed, &tree)?;
//!
//! // `x` is a local of the whole chunk, which both branches assign.
//! let [x] = resolution.chunk().locals[..] else {
//!     return Err("the chunk has one function-wide local".into());
//! };
//! assert_eq!(&*resolution[x].name, b"x");
//! // So `print(x)`, at byte 37, reads the local's register with no check.
//! let read = Meaning::Bound(Binding::Variable(Place { var: x, slot: Slot::Register, check: false }));
//! assert_eq!(resolution.meaning(37), Some(read));
//! // `print` is a global: a field of `_ENV`, the chunk's upvalue 0.
//! assert!(matches!(resolution.meaning(31), Some(Meaning::Global { .. })));
//! # Ok(())
//! # }
//! ```
//!
//! # What resolution guarantees
//!
//! - Resolving the same source twice gives equal resolutions.
//! - Every upvalue index is below 255, PUC-Rio's limit; a function that would need more is
//!   [`ErrorKind::TooManyUpvalues`].
//! - A self-recursive function's name inside its own body is [`Binding::Running`], so its closure
//!   holds no reference to itself, and the closure is freed by counting alone (ADR-0018: a
//!   deterministic loop collector on top of reference counting).
//! - A read of a function-wide local is checked unless every path to it assigns the local first.
//! - Resolution keeps a stack of tasks of its own instead of recursing, so it takes the same call
//!   stack however deeply the source nests: a chunk nested to the parser's limit of 197 levels
//!   resolves on a thread with a 256 KB stack.
//!
//! [compiler spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/compiler.md
//! [language spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/language.md#scoping-adr-0025
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod error;
mod resolution;
mod resolve;

pub use error::{Declaration, Error, ErrorKind};
pub use resolution::{
    Binding, FunctionRef, FunctionScope, Meaning, Place, Resolution, Slot, Upvalue, UpvalueSource,
    VarId, Variable, VariableKind,
};

use lunaferra_syntax::{CompactTree, Lexed};

/// Resolves every name of a chunk: finds what each one means where it appears, makes each
/// function's function-wide locals, and lists each function's upvalues.
///
/// `source` is the chunk's source, `lexed` its tokens, which [`lex`](lunaferra_syntax::lex)
/// gave for it, and `tree` its compact tree, which
/// [`CompactTree::build`](lunaferra_syntax::CompactTree::build) built from them. With a source or
/// tokens of another chunk, the lines and the text of an error mean nothing, though nothing
/// panics.
///
/// # Errors
///
/// Returns the first [`Error`] in the source, as PUC-Rio Lua 5.5.1 meets them, of these kinds:
///
/// - [`ErrorKind::AssignToConst`] for an assignment to a read-only variable or global.
/// - [`ErrorKind::NoEnclosingVariable`] for a `nonlocal` declaration of a name that no enclosing
///   function has a variable for.
/// - [`ErrorKind::DeclaredAfterUse`] for a `global` or `nonlocal` declaration after the
///   function's first use of its name, or after a declaration of it that says otherwise.
/// - [`ErrorKind::EnvIsGlobal`] for a global accessed where a `global _ENV` declaration makes
///   `_ENV` a global.
/// - [`ErrorKind::TooManyUpvalues`] for a function that would need more than 255 upvalues.
pub fn resolve(source: &[u8], lexed: &Lexed, tree: &CompactTree) -> Result<Resolution, Error> {
    resolve::resolve(source, lexed, tree)
}
