//! What name resolution gives the code generator: a [`Resolution`], which says what each name in a
//! chunk means, which variables each function has, and where each function's upvalues come from.
//! A module of its own because the code generator reads these types and never the resolver's own.

use std::collections::HashMap;
use std::fmt;
use std::ops::Index;

use lunaferra_bytecode::Constant;
use lunaferra_syntax::Span;
use lunaferra_syntax::compact::{Attrib, ExprId, FunctionId};

/// The names of one chunk, resolved: what each name means where it appears, each variable, and
/// each function's function-wide locals and upvalues.
///
/// [`resolve`](crate::resolve) builds one from a chunk's compact tree. Indexing it with a
/// [`VarId`] gives that [`Variable`]. Two resolutions of the same source are equal, so the code
/// generated from them is the same.
#[derive(Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Every variable, by [`VarId`]. The first is the chunk's `_ENV`.
    pub(crate) variables: Vec<Variable>,
    /// The main chunk's scope.
    pub(crate) chunk: FunctionScope,
    /// Each function body and its scope, in the order the source defines them.
    pub(crate) functions: Vec<(FunctionId, FunctionScope)>,
    /// The position of each function body's scope in `functions`.
    pub(crate) function_index: HashMap<FunctionId, usize>,
    /// What each name means, by the offset where its token starts, in the order of the source.
    pub(crate) names: Vec<(u32, Meaning)>,
    /// The value of each `<const>` local whose value is a constant, a [`VariableKind::Constant`].
    pub(crate) constants: HashMap<VarId, Constant>,
}

impl Resolution {
    /// Returns the main chunk's scope.
    #[must_use]
    pub fn chunk(&self) -> &FunctionScope {
        &self.chunk
    }

    /// Returns the scope of the function body `id`, or `None` for an id that isn't one of the
    /// resolved tree's.
    #[must_use]
    pub fn function(&self, id: FunctionId) -> Option<&FunctionScope> {
        let at = *self.function_index.get(&id)?;
        self.functions.get(at).map(|(_, scope)| scope)
    }

    /// Returns each function body and its scope, in the order the source defines them: the order
    /// of their `function` keywords.
    #[must_use]
    pub fn functions(&self) -> &[(FunctionId, FunctionScope)] {
        &self.functions
    }

    /// Returns what the name whose token starts at byte `offset` of the source means, or `None`
    /// if no name that the code generator reads starts there.
    ///
    /// Every name in an expression, an assignment, a function statement, a declaration of a local,
    /// a parameter, a `for` variable, and a `global` declaration that assigns has a meaning.
    /// A `nonlocal` declaration and a `global` declaration without `=` generate no code, so their
    /// names have none.
    #[must_use]
    pub fn meaning(&self, offset: u32) -> Option<Meaning> {
        let at = self
            .names
            .binary_search_by_key(&offset, |&(start, _)| start)
            .ok()?;
        self.names.get(at).map(|&(_, meaning)| meaning)
    }

    /// Returns every variable, by [`VarId`], the chunk's `_ENV` first.
    #[must_use]
    pub fn variables(&self) -> &[Variable] {
        &self.variables
    }

    /// Returns the value of `var`, if it is a `<const>` local whose value is a constant.
    pub(crate) fn constant(&self, var: VarId) -> Option<&Constant> {
        self.constants.get(&var)
    }
}

impl Index<VarId> for Resolution {
    type Output = Variable;

    /// Returns the variable `id` names.
    ///
    /// # Panics
    ///
    /// Panics for an id from another resolution that this one has no variable for.
    fn index(&self, id: VarId) -> &Variable {
        &self.variables[id.index()]
    }
}

impl fmt::Debug for Resolution {
    /// Writes the variables, the scopes, and the meanings, leaving out the index of the scopes,
    /// whose order changes from run to run.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolution")
            .field("variables", &self.variables)
            .field("chunk", &self.chunk)
            .field("functions", &self.functions)
            .field("names", &self.names)
            .field("constants", &self.constants)
            .finish_non_exhaustive()
    }
}

/// The id of a [`Variable`] in a [`Resolution`], which indexing the resolution with gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub(crate) u32);

impl VarId {
    /// The chunk's `_ENV`, which the host provides as the main chunk's one upvalue.
    pub const ENV: Self = Self(0);

    /// Returns the id's position in a resolution's variables.
    pub(crate) fn index(self) -> usize {
        // A `u32` fits in a `usize` on every target Lunaferra supports, which are 32 or 64 bits.
        usize::try_from(self.0).unwrap_or(usize::MAX)
    }
}

/// A variable: a parameter, a local, a loop's variable, a function-wide local, or the chunk's
/// `_ENV`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variable {
    /// The variable's name.
    pub name: Box<[u8]>,
    /// What kind of variable it is.
    pub kind: VariableKind,
    /// The function whose frame holds it, or `None` for `_ENV`, which the host holds.
    pub function: Option<FunctionRef>,
    /// Where it is declared: its name in its declaration, or, for a function-wide local, in the
    /// function's first assignment to it. `_ENV`'s is empty, at the start of the source.
    pub span: Span,
    /// Whether a closure captures it as an upvalue, so the code generator closes it when its
    /// block ends.
    pub captured: bool,
}

/// What kind of variable a [`Variable`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum VariableKind {
    /// The chunk's `_ENV`, which the host provides.
    Environment,
    /// A named parameter.
    Parameter,
    /// The table of a named vararg, such as `args` in `function f(...args)`, which is read-only.
    VarargTable,
    /// A `local`, with its attribute, if it has one. `<const>` and `<close>` make it read-only.
    Local(Option<Attrib>),
    /// A `<const>` local whose value is a constant, such as `local n <const> = 10`, the last name
    /// of its declaration. It takes no register, and its value is the expression given: a
    /// literal, a name of another such local, or either in parentheses. Constant folding (M2.6)
    /// will add the expressions it folds.
    Constant(ExprId),
    /// The name of a `local function`.
    LocalFunction,
    /// A numeric `for` loop's variable, or a generic `for` loop's first, which are read-only.
    ForControl,
    /// A generic `for` loop's variable after its first.
    ForVariable,
    /// A local of a whole function, which an assignment makes (ADR-0025). It is unassigned until
    /// the function assigns it.
    FunctionWide,
}

impl VariableKind {
    /// Returns whether an assignment to a variable of this kind is a compile error.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::VarargTable | Self::Local(Some(_)) | Self::Constant(_) | Self::ForControl
        )
    }
}

/// A function of a chunk: the main chunk, or a function body in its compact tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FunctionRef {
    /// The main chunk.
    Chunk,
    /// A function body.
    Body(FunctionId),
}

/// What one function needs from name resolution: its function-wide locals and its upvalues.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionScope {
    /// The function's function-wide locals, in the order of their first assignments. Each takes a
    /// register for the whole call and starts out unassigned.
    pub locals: Vec<VarId>,
    /// The function's upvalues, in the order the function first names them, which is PUC-Rio Lua
    /// 5.5.1's order. The main chunk's one upvalue is `_ENV`.
    pub upvalues: Vec<Upvalue>,
    /// The function's named parameters, in order, with a method's `self` first.
    pub(crate) params: Vec<VarId>,
    /// Whether a closure nested in the function takes the function's running closure as an
    /// upvalue, so the function keeps its running closure in a register for the whole call.
    pub(crate) keeps_running: bool,
    /// The variable whose name is the function's running closure inside its body, for a
    /// self-recursive function.
    pub(crate) running: Option<VarId>,
}

/// One upvalue of a function: the variable it holds, and where the closure gets it from when the
/// enclosing function creates the closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Upvalue {
    /// The variable the upvalue holds, which names it. For an upvalue from
    /// [`UpvalueSource::Running`], it is the self-recursive function's name.
    pub var: VarId,
    /// Where the closure gets it.
    pub source: UpvalueSource,
}

/// Where a closure's upvalue comes from, in the function that creates the closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UpvalueSource {
    /// The host, which provides the main chunk's `_ENV`.
    Host,
    /// The enclosing function's own variable, in its register.
    Local,
    /// The enclosing function's upvalue with this index.
    Upvalue(u8),
    /// The enclosing function's running closure, which `SELF` loads: a self-recursive function's
    /// name, used in a closure nested inside it.
    Running,
}

/// What a name means where it appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Meaning {
    /// A variable, a constant, or the running function.
    Bound(Binding),
    /// A global: the field of `_ENV` that the name names, with `_ENV` as `env` gives it.
    Global {
        /// What `_ENV` means at the name.
        env: Binding,
    },
}

/// What a name that a variable binds means where it appears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Binding {
    /// A variable, in a register or an upvalue.
    Variable(Place),
    /// A local whose value is a constant, which takes no register, so the code generator writes
    /// its value in place.
    Constant(VarId),
    /// The running closure, which `SELF` loads: a self-recursive function's name inside its own
    /// body.
    Running,
}

/// Where a variable is, from the function that names it, and whether a read must check that it
/// is assigned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    /// The variable.
    pub var: VarId,
    /// The register or the upvalue that holds it.
    pub slot: Slot,
    /// Whether a read must run `CHECKASSIGNED`: true for a read of a function-wide local that some
    /// path reaches before any assignment to it, and false for every write.
    pub check: bool,
}

/// Where a function finds a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// A register of the function's frame: the function's own variable.
    Register,
    /// The function's upvalue with this index: a variable of an enclosing function.
    Upvalue(u8),
}
