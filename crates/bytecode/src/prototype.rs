//! Prototypes: [`Prototype`] holds one function's compiled code, with the [`Constant`]s it loads,
//! the prototypes of the functions nested in it, where each upvalue comes from
//! ([`UpvalueDesc`]), its [`DebugInfo`], and the [`TypeHint`]s its annotations give the JIT.
//!
//! This is a module of its own because a prototype is what the compiler hands the VM, and what a
//! precompiled chunk will hold, so every part that reads or writes compiled code shares these
//! types.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// One function's compiled code, and everything its instructions refer to by index.
///
/// The compiler builds one prototype for each function in a chunk, the main chunk included, and
/// every closure of a function shares its prototype. Nothing here checks that the indexes in the
/// code are in range: the compiler emits only valid code, and the verifier, which M3.12 builds,
/// checks a precompiled chunk's prototypes before any of them runs.
///
/// The struct may gain fields, so another crate builds one from [`Prototype::default`] and sets
/// each field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Prototype {
    /// The instructions, one word each, as [`Instruction::encode`](crate::Instruction::encode)
    /// packs them.
    pub code: Vec<u32>,
    /// The constants that `K[x]` in the code names, by index.
    pub constants: Vec<Constant>,
    /// The prototypes of the functions defined in this one, which `CLOSURE` names by index.
    pub children: Vec<Self>,
    /// Where each upvalue comes from when a `CLOSURE` in the enclosing function creates a closure
    /// of this prototype, so `U[x]` in the code names `upvalues[x]`.
    pub upvalues: Vec<UpvalueDesc>,
    /// The number of fixed parameters, which arrive in registers 0 to `params - 1`.
    pub params: u8,
    /// Whether the function takes extra arguments after its fixed parameters, with `...`.
    pub is_vararg: bool,
    /// The number of registers the function's frame needs, at most 255.
    pub max_registers: u8,
    /// The names, lines, and spans that error messages and the debug library use.
    pub debug: DebugInfo,
    /// The types that annotations give some registers, which the JIT guards on first
    /// (ADR-0006). Hints never change what the code does.
    pub hints: Vec<TypeHint>,
}

/// A value that the code loads from a prototype's constants.
///
/// Two constants are equal when they have the same kind and the same value, with floats compared
/// by their bits, so `0.0` and `-0.0` are two constants, and a NaN equals a NaN with the same
/// bits. That is the equality a compiler needs to keep one copy of each constant, and it makes
/// `Constant` [`Eq`] and [`Hash`], so constants can be keys of a map.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::Constant;
///
/// assert_eq!(Constant::Float(1.5), Constant::Float(1.5));
/// assert_ne!(Constant::Float(0.0), Constant::Float(-0.0));
/// assert_ne!(Constant::Integer(1), Constant::Float(1.0));
/// assert_eq!(Constant::Float(f64::NAN), Constant::Float(f64::NAN));
/// ```
#[derive(Clone, Debug)]
pub enum Constant {
    /// `nil`.
    Nil,
    /// `true` or `false`.
    Boolean(bool),
    /// An integer.
    Integer(i64),
    /// A float.
    Float(f64),
    /// A string, which holds any bytes.
    String(Box<[u8]>),
}

/// The part of a [`Constant`] that its equality and hash compare: a float's bits instead of the
/// float, which `PartialEq` and `Hash` can derive.
#[derive(PartialEq, Eq, Hash)]
enum ConstantKey<'a> {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(u64),
    String(&'a [u8]),
}

impl Constant {
    fn key(&self) -> ConstantKey<'_> {
        match self {
            Self::Nil => ConstantKey::Nil,
            Self::Boolean(value) => ConstantKey::Boolean(*value),
            Self::Integer(value) => ConstantKey::Integer(*value),
            Self::Float(value) => ConstantKey::Float(value.to_bits()),
            Self::String(bytes) => ConstantKey::String(bytes),
        }
    }
}

impl PartialEq for Constant {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Constant {}

impl Hash for Constant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// Where a closure's upvalue comes from, in the function that runs the `CLOSURE` creating it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UpvalueDesc {
    /// A register of the enclosing function's frame: one of its locals, which the closure
    /// captures.
    Register(u8),
    /// One of the enclosing function's own upvalues, which the closure shares.
    Upvalue(u8),
}

/// The names and positions that error messages, tracebacks, and the debug library read.
///
/// A chunk that [`write_chunk`](crate::write_chunk) strips, as `string.dump(f, true)` asks, drops
/// all of it but `line_defined` and `last_line_defined`, and names its chunk `=?`, as PUC-Rio Lua
/// 5.5.1's stripped chunk does (ADR-0073).
///
/// The struct may gain fields, so another crate builds one from [`DebugInfo::default`] and sets
/// each field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DebugInfo {
    /// The chunk's name, as `load` was given it, such as `@main.lua` or `=stdin`. It is any
    /// bytes, as a Lua string is. The prototypes of one chunk share one copy of it, so that a
    /// long name, such as the whole text of a string chunk that `load` names after itself, is
    /// stored once (ADR-0073: a chunk's name is shared).
    pub source: Arc<[u8]>,
    /// The source line of each word of code, by index, so it is as long as the code, or empty.
    pub lines: Vec<u32>,
    /// The bytes of the source that each word of code comes from, by index, so it is as long as
    /// the code, or empty. M2.20 has the compiler record them.
    pub spans: Vec<ByteRange>,
    /// The function's local variables, each with its register and where in the code it holds
    /// its value.
    pub locals: Vec<LocalVar>,
    /// The name of each upvalue, by index, so it is as long as the prototype's upvalues, or empty.
    pub upvalue_names: Vec<Box<str>>,
    /// The line the function starts on, as PUC-Rio Lua 5.5.1's parser counts it: the line of
    /// `function` in a function statement, and of the `(` after the name or the keyword otherwise;
    /// 0 for a main chunk. `debug.getinfo` gives it as `linedefined`.
    pub line_defined: u32,
    /// The line of the function's `end`, or 0 for a main chunk. `debug.getinfo` gives it as
    /// `lastlinedefined`.
    pub last_line_defined: u32,
    /// The name of the local function whose running closure `SELF` loads, for a function whose
    /// code has a `SELF`, or `None`. Error messages and the debug library name the running closure
    /// as an upvalue of this name, as PUC-Rio Lua 5.5.1 names the upvalue a local function that
    /// calls itself has there.
    pub running_name: Option<Box<str>>,
}

/// A range of bytes in a chunk's source, from `start` up to but not including `end`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ByteRange {
    /// The offset of the first byte.
    pub start: u32,
    /// The offset just past the last byte.
    pub end: u32,
}

/// A local variable, for the names that error messages and the debug library give.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalVar {
    /// The variable's name.
    pub name: Box<str>,
    /// The register that holds it.
    pub register: u8,
    /// The index of the first word of code at which the register holds the variable.
    pub start: u32,
    /// The index of the word of code after the last at which the register holds the variable.
    pub end: u32,
}

/// A type that an annotation gives a register, which the JIT may guard on (ADR-0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeHint {
    /// The register, which holds a parameter or a local.
    pub register: u8,
    /// The index of the first word of code at which the hint holds.
    pub start: u32,
    /// The index of the word of code after the last at which the hint holds.
    pub end: u32,
    /// The type.
    pub ty: HintType,
}

/// The types a [`TypeHint`] can give, named as annotations write them.
///
/// M4.3, which has the compiler record hints, settles which annotations become hints, and may add
/// types, such as a table of numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HintType {
    /// `boolean`.
    Boolean,
    /// `integer`.
    Integer,
    /// `number`: an integer or a float.
    Number,
    /// `string`.
    String,
    /// `table`.
    Table,
    /// `function`.
    Function,
    /// `thread`.
    Thread,
    /// `userdata`.
    Userdata,
    /// `list`.
    List,
    /// `tuple`.
    Tuple,
    /// `set`.
    Set,
}
