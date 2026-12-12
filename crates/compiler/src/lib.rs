//! `lunaferra-compiler` turns the compact syntax tree of `lunaferra-syntax` into the bytecode of
//! `lunaferra-bytecode`, as the [compiler spec] describes. It resolves names: it finds what each
//! name in a chunk means under Lunaferra's scoping rules, which the [language spec] gives
//! (ADR-0025: locals by default, for the whole function). Then it generates each function's
//! prototype from that resolution: it allocates registers, compiles every expression and
//! statement, and folds operations on constants.
//!
//! It depends on `lunaferra-syntax`, `lunaferra-bytecode`, `lunaferra-math`, which computes float
//! powers for folding, and the standard library. The `lunaferra` crate, which hosts depend on,
//! will call it from `load`.
//!
//! # The parts
//!
//! - [`compile`] compiles a chunk from its source, its tokens, and its compact tree, and returns
//!   its main [`Prototype`].
//! - [`resolve`] resolves the names of a chunk from the same three inputs, and returns a
//!   [`Resolution`].
//! - [`compile_with`] and [`resolve_with`] do the same with a [`TopLevel`], which says whether
//!   the names that the chunk's main function assigns are its locals, as in a file, or globals,
//!   as at the interactive prompt.
//! - A [`Resolution`] gives the [`Meaning`] of each name where it appears: a [`Binding`] of a
//!   variable, which is a [`Place`] in a register or an upvalue ([`Slot`]), a constant, or the
//!   running function; or a global, a field of `_ENV`. Indexing it with a [`VarId`] gives a
//!   [`Variable`], of a [`VariableKind`], in a function a [`FunctionRef`] names, and each
//!   function's [`FunctionScope`] lists its function-wide locals and its [`Upvalue`]s, each with
//!   its [`UpvalueSource`].
//! - [`Error`] is a compile error, of an [`ErrorKind`], with PUC-Rio Lua 5.5.1's message and line
//!   where the code is Lua's, such as a `goto` with no visible label. [`Declaration`] names the declaration that a
//!   [`ErrorKind::DeclaredAfterUse`] reports, and [`Limit`] what an [`ErrorKind::TooMany`] has too
//!   many of.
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
//! let tree = CompactTree::build(source, &lexed, &parse(source, &lexed)?)?;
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
//! # What compiling guarantees
//!
//! - Compiling the same source twice gives equal prototypes.
//! - An operation on constants folds only where it gives the value the VM computes: never where it
//!   would raise an error, give a NaN or a zero float, or join strings into more than 40 bytes.
//! - Every operand is within the reach of its instruction: a source that needs more registers,
//!   local variables, constants, nested functions, or longer jumps than an instruction reaches is
//!   an [`ErrorKind::TooMany`] or an [`ErrorKind::ControlStructureTooLong`]. A numeric `for`
//!   loop's body may be at most 65,534 instructions long, and a generic one's 65,533, because the
//!   `FORLOOP` or `TFORLOOP` at its end jumps back over it with a 16-bit operand.
//! - Every `goto` and `break` jumps to its label, closing the upvalues and `<close>` variables of
//!   the blocks it leaves, as PUC-Rio's does.
//! - Like resolution, code generation keeps a stack of tasks of its own instead of recursing.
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
mod fold;
mod generate;
mod resolution;
mod resolve;

pub use error::{Declaration, Error, ErrorKind, Limit};
pub use resolution::{
    Binding, FunctionRef, FunctionScope, Meaning, Place, Resolution, Slot, Upvalue, UpvalueSource,
    VarId, Variable, VariableKind,
};

use lunaferra_bytecode::Prototype;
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
    resolve::resolve(source, lexed, tree, TopLevel::Locals)
}

/// Resolves every name of a chunk as [`resolve`] does, with `top_level` saying what the names the
/// chunk's main function assigns become.
///
/// With [`TopLevel::Globals`], the names that the main function assigns where no local of its own
/// is in scope, and that no declaration names, are globals instead of its function-wide locals, as
/// if `global *` covered the main function's own body. The functions nested in it resolve as
/// they do in any chunk, so a name one of them assigns is a function-wide local of its own:
///
/// ```
/// use lunaferra_compiler::{Binding, Meaning, TopLevel, resolve_with};
/// use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let source = b"x = 1 function f() y = 2 end";
/// let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())?;
/// let tree = CompactTree::build(source, &lexed, &parse(source, &lexed)?)?;
/// let resolution = resolve_with(source, &lexed, &tree, TopLevel::Globals)?;
///
/// // `x` and `f` are globals, and the chunk has no function-wide local.
/// assert!(matches!(resolution.meaning(0), Some(Meaning::Global { .. })));
/// assert!(matches!(resolution.meaning(15), Some(Meaning::Global { .. })));
/// assert!(resolution.chunk().locals.is_empty());
/// // `y` is a local of `f`.
/// assert!(matches!(resolution.meaning(19), Some(Meaning::Bound(Binding::Variable(_)))));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the errors of [`resolve`].
pub fn resolve_with(
    source: &[u8],
    lexed: &Lexed,
    tree: &CompactTree,
    top_level: TopLevel,
) -> Result<Resolution, Error> {
    resolve::resolve(source, lexed, tree, top_level)
}

/// Compiles a chunk into its main prototype: resolves its names, then generates the code of each
/// function, as the [compiler spec] describes.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::{Constant, Instruction};
/// use lunaferra_compiler::compile;
/// use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let source = b"return 2 ** 10, f(x)";
/// let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())?;
/// let tree = CompactTree::build(source, &lexed, &parse(source, &lexed)?)?;
/// let chunk = compile(source, &lexed, &tree)?;
///
/// // `2 ** 10` folds to the integer 1024, and the call keeps every result it gives.
/// let code = chunk
///     .code
///     .iter()
///     .map(|&word| Instruction::decode(word))
///     .collect::<Result<Vec<_>, _>>()?;
/// assert_eq!(code[0], Instruction::LoadI { dst: 0, value: 1024 });
/// assert_eq!(code[3], Instruction::Call { func: 1, args: 2, results: 0 });
/// let names = [Constant::String(Box::from(&b"f"[..])), Constant::String(Box::from(&b"x"[..]))];
/// assert_eq!(chunk.constants, names);
/// # Ok(())
/// # }
/// ```
///
/// `source` is the chunk's source, `lexed` its tokens, and `tree` its compact tree, as for
/// [`resolve`]. The prototype's debug information names no chunk: the caller sets each
/// prototype's `debug.source`.
///
/// # Errors
///
/// Returns the first error that [`resolve`] finds, and otherwise the first that the code
/// generator meets, in the order of the source:
///
/// - [`ErrorKind::TooMany`] for a function that needs more registers, local variables, returned
///   values, results of a call, constants, nested functions, or fields of a table constructor
///   than its [`Limit`] allows.
/// - [`ErrorKind::ControlStructureTooLong`] for a jump past the reach of a `JMP`, or a loop body
///   longer than its loop's instructions reach.
/// - [`ErrorKind::LabelAlreadyDefined`] for a label with the name of another that is visible
///   where it is.
/// - [`ErrorKind::NoVisibleLabel`] for a `goto` whose label is in no block around it.
/// - [`ErrorKind::JumpIntoScope`] for a `goto` that jumps into the scope of a local.
/// - [`ErrorKind::BreakOutsideLoop`] for a `break` that no loop holds, which only a tree built
///   without the parser's error has.
///
/// [compiler spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/compiler.md
pub fn compile(source: &[u8], lexed: &Lexed, tree: &CompactTree) -> Result<Prototype, Error> {
    compile_with(source, lexed, tree, TopLevel::Locals)
}

/// Compiles a chunk into its main prototype as [`compile`] does, with its names resolved as
/// [`resolve_with`] resolves them under `top_level`.
///
/// # Errors
///
/// Returns the errors of [`compile`].
pub fn compile_with(
    source: &[u8],
    lexed: &Lexed,
    tree: &CompactTree,
    top_level: TopLevel,
) -> Result<Prototype, Error> {
    let resolution = resolve::resolve(source, lexed, tree, top_level)?;
    generate::generate(source, lexed, tree, &resolution)
}

/// What a chunk's main function makes of the names it assigns where no local of its own is in
/// scope and no `global` or `nonlocal` declaration names them, which [`resolve_with`] and
/// [`compile_with`] take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TopLevel {
    /// Function-wide locals of the main function, as in any function, by the language's rule
    /// (ADR-0025: locals by default, for the whole function). This is how [`resolve`] and
    /// [`compile`] resolve a chunk, such as a file's.
    #[default]
    Locals,
    /// Globals, as if `global *` covered the main function's own body but not the functions nested
    /// in it, which keep the language's rule. The interactive prompt compiles each line it reads
    /// so, so that a name one line assigns is there on the next (ADR-0033).
    Globals,
}
