//! Precompiled chunks: [`write_chunk`] writes a prototype, and every prototype nested in it, in
//! Lunaferra's binary format, as `string.dump` does, and [`read_chunk`] reads one back and checks
//! it with the [verifier](crate::verify) before anyone can run it.
//!
//! It is a module of its own because a chunk is the one input of this crate that comes from
//! outside the program, so its reader treats every byte as hostile: it checks each count against
//! the bytes left, counts each buffer it allocates against 64 bytes for each byte of the chunk and
//! against the memory its caller gives it, and bounds how deeply prototypes nest.
//!
//! # The format
//!
//! A chunk starts with [`SIGNATURE`], `\x1bLunaferra`, and the byte [`FORMAT_VERSION`], then holds
//! the main prototype. Each prototype is written depth first, its children last, as these fields:
//!
//! | Field | Encoding |
//! | :- | :- |
//! | Its chunk's name | 0 for its parent's, or for an empty name in the main prototype; else the name's length plus 1, then its bytes |
//! | `line_defined`, `last_line_defined` | a number each |
//! | `params`, flags, `max_registers` | a byte each; the flags' bit 0 is `is_vararg`, and the others are 0 |
//! | Code | the count of words, then each word in 4 bytes |
//! | Constants | the count, then each: a byte for its kind, `nil` 0, `false` 1, `true` 2, an integer 3 with its 8 bytes, a float 4 with the 8 bytes of its bits, a string 5 with its length and its bytes |
//! | Upvalues | the count, then each in two bytes: 0 for a register or 1 for an upvalue, then its index |
//! | Lines | the count, 0 or one for each word, then each line's difference from the one before, from 0 |
//! | Spans | the count, 0 or one for each word, then each start's difference from the one before, from 0, and its end's from its start |
//! | Locals | the count, then each: its name's length and bytes, its register in a byte, its start and its end |
//! | Upvalue names | the count, then each name's length and bytes |
//! | Running name | 0 for none, or its length plus 1, then its bytes |
//! | Hints | the count, then each: its register in a byte, its start, its end, and its type in a byte, in the order of [`HintType`]'s variants |
//! | Children | the count, then each child |
//!
//! A count, a length, a line, and a code index is an unsigned LEB128 number: seven bits a byte,
//! lowest first, with the top bit of each byte but the last set. A difference is a signed number
//! written zigzag (0, -1, 1, -2, ... as 0, 1, 2, 3, ...) as an unsigned one. Every number of a
//! fixed width is little-endian. Names of locals, upvalues, and the running closure are UTF-8.

use std::fmt;
use std::mem::size_of;
use std::sync::Arc;

use crate::verify::verify;
use crate::{
    ByteRange, Constant, DebugInfo, HintType, LocalVar, Prototype, TypeHint, UpvalueDesc,
    VerifyError,
};

/// The bytes every precompiled chunk starts with: the byte 27, the escape character, which no
/// source text starts with, and `Lunaferra`.
pub const SIGNATURE: &[u8; 10] = b"\x1bLunaferra";

/// The version of the format that [`write_chunk`] writes and [`read_chunk`] reads, the byte after
/// [`SIGNATURE`]. A chunk of another version doesn't load.
pub const FORMAT_VERSION: u8 = 1;

/// How deeply a chunk's prototypes may nest, the main prototype being the first level: 200, as
/// many as PUC-Rio Lua 5.5.1's C calls, which is more than the 197 levels that `load` parses, so
/// every chunk the compiler's code makes reads back.
pub const MAX_NESTING: usize = 200;

/// The most memory that [`read_chunk`] allocates for each byte of a chunk, which the bytecode spec's
/// invariant 4 bounds. A chunk whose counts are true needs at most 24 bytes for each byte, for
/// its constants, so one that would need more claims elements it doesn't hold.
pub const MEMORY_PER_BYTE: u64 = 64;

/// How much of a prototype's debug information [`write_chunk`] writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Detail {
    /// All of it.
    #[default]
    Full,
    /// Only `line_defined` and `last_line_defined`, with the chunk's name written as `=?`, as
    /// `string.dump(f, true)` asks and PUC-Rio Lua 5.5.1's stripped chunk keeps them (ADR-0073).
    Stripped,
}

/// The fewest bytes a prototype takes in a chunk: a byte for each of its 16 fields before its
/// children's, when each of its counts is 0.
const FUNCTION_BYTES: usize = 16;

/// The fewest bytes a constant takes: `nil`'s, `false`'s, or `true`'s kind alone.
const CONSTANT_BYTES: usize = 1;

/// The bytes a word of code takes.
const WORD_BYTES: usize = 4;

/// The bytes an upvalue's description takes.
const UPVALUE_BYTES: usize = 2;

/// The fewest bytes a line takes: a difference of one byte.
const LINE_BYTES: usize = 1;

/// The fewest bytes a span takes: two differences of a byte each.
const SPAN_BYTES: usize = 2;

/// The fewest bytes a local takes: an empty name's length, its register, its start, and its end.
const LOCAL_BYTES: usize = 4;

/// The fewest bytes an upvalue's name takes: an empty name's length.
const NAME_BYTES: usize = 1;

/// The fewest bytes a hint takes: its register, its start, its end, and its type.
const HINT_BYTES: usize = 4;

/// The bytes the allocator gives an [`Arc`] for its two counts, ahead of the slice it holds.
const ARC_COUNTS: u64 = 16;

/// The byte a chunk writes for a hint's type: its place among [`HintType`]'s variants.
const fn hint_byte(ty: HintType) -> u8 {
    match ty {
        HintType::Boolean => 0,
        HintType::Integer => 1,
        HintType::Number => 2,
        HintType::String => 3,
        HintType::Table => 4,
        HintType::Function => 5,
        HintType::Thread => 6,
        HintType::Userdata => 7,
        HintType::List => 8,
        HintType::Tuple => 9,
        HintType::Set => 10,
    }
}

/// The type of a hint that a chunk writes as `byte`, or `None` for a byte no type has.
const fn hint_type(byte: u8) -> Option<HintType> {
    Some(match byte {
        0 => HintType::Boolean,
        1 => HintType::Integer,
        2 => HintType::Number,
        3 => HintType::String,
        4 => HintType::Table,
        5 => HintType::Function,
        6 => HintType::Thread,
        7 => HintType::Userdata,
        8 => HintType::List,
        9 => HintType::Tuple,
        10 => HintType::Set,
        _ => return None,
    })
}

/// Writes `main`, and every prototype nested in it, as a precompiled chunk, with the debug
/// information `detail` asks for.
///
/// It writes any prototype, but [`read_chunk`] reads back only one that passes the
/// [verifier](crate::verify) and whose prototypes nest at most [`MAX_NESTING`] levels, as every
/// prototype the compiler makes does. It works from a list of its own instead of recursing.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::{Detail, Instruction, Prototype, read_chunk, write_chunk};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut main = Prototype::default();
/// main.code = vec![Instruction::Return0.encode()];
/// main.debug.lines = vec![1];
///
/// let chunk = write_chunk(&main, Detail::Full);
/// assert!(chunk.starts_with(b"\x1bLunaferra"));
/// assert_eq!(read_chunk(&chunk, u64::MAX)?, main);
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn write_chunk(main: &Prototype, detail: Detail) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SIGNATURE);
    out.push(FORMAT_VERSION);
    let name = |prototype| chunk_name(prototype, detail);
    write_function(&mut out, main, &[], name(main), detail);
    // Each entry is a prototype whose children are being written, its chunk's name as written,
    // and the index of the next child.
    let mut stack = vec![(main, name(main), 0)];
    while let Some(top) = stack.last_mut() {
        let (prototype, parent, next) = *top;
        match prototype.children.get(next) {
            Some(child) => {
                top.2 += 1;
                write_function(&mut out, child, parent, name(child), detail);
                stack.push((child, name(child), 0));
            }
            None => {
                stack.pop();
            }
        }
    }
    out
}

/// Returns the chunk name that a chunk with `detail` writes for `prototype`: its own, or `=?` for a
/// stripped chunk, as PUC-Rio's names a function whose chunk it stripped.
fn chunk_name(prototype: &Prototype, detail: Detail) -> &[u8] {
    match detail {
        Detail::Full => &prototype.debug.source,
        Detail::Stripped => b"=?",
    }
}

/// Writes every field of `prototype` but its children, down to their count, with `name` as its
/// chunk's name, which a child whose name is its `parent`'s doesn't repeat.
fn write_function(
    out: &mut Vec<u8>,
    prototype: &Prototype,
    parent: &[u8],
    name: &[u8],
    detail: Detail,
) {
    if name == parent {
        number(out, 0);
    } else {
        bytes_plus_one(out, name);
    }
    let debug = &prototype.debug;
    number(out, u64::from(debug.line_defined));
    number(out, u64::from(debug.last_line_defined));
    out.extend([
        prototype.params,
        u8::from(prototype.is_vararg),
        prototype.max_registers,
    ]);
    count(out, prototype.code.len());
    for word in &prototype.code {
        out.extend(word.to_le_bytes());
    }
    count(out, prototype.constants.len());
    for constant in &prototype.constants {
        match constant {
            Constant::Nil => out.push(0),
            Constant::Boolean(false) => out.push(1),
            Constant::Boolean(true) => out.push(2),
            Constant::Integer(value) => {
                out.push(3);
                out.extend(value.to_le_bytes());
            }
            Constant::Float(value) => {
                out.push(4);
                out.extend(value.to_bits().to_le_bytes());
            }
            Constant::String(bytes) => {
                out.push(5);
                count(out, bytes.len());
                out.extend_from_slice(bytes);
            }
        }
    }
    count(out, prototype.upvalues.len());
    for upvalue in &prototype.upvalues {
        out.extend(match *upvalue {
            UpvalueDesc::Register(register) => [0, register],
            UpvalueDesc::Upvalue(index) => [1, index],
        });
    }
    match detail {
        Detail::Full => write_debug(out, debug),
        // No lines, spans, locals, or upvalue names, and no running name.
        Detail::Stripped => out.extend([0; 5]),
    }
    count(out, prototype.hints.len());
    for hint in &prototype.hints {
        out.push(hint.register);
        number(out, u64::from(hint.start));
        number(out, u64::from(hint.end));
        out.push(hint_byte(hint.ty));
    }
    count(out, prototype.children.len());
}

/// Writes the lines, the spans, the locals, the upvalue names, and the running name of `debug`.
fn write_debug(out: &mut Vec<u8>, debug: &DebugInfo) {
    count(out, debug.lines.len());
    let mut previous = 0;
    for &line in &debug.lines {
        difference(out, previous, line);
        previous = line;
    }
    count(out, debug.spans.len());
    let mut previous = 0;
    for span in &debug.spans {
        difference(out, previous, span.start);
        difference(out, span.start, span.end);
        previous = span.start;
    }
    count(out, debug.locals.len());
    for local in &debug.locals {
        count(out, local.name.len());
        out.extend_from_slice(local.name.as_bytes());
        out.push(local.register);
        number(out, u64::from(local.start));
        number(out, u64::from(local.end));
    }
    count(out, debug.upvalue_names.len());
    for name in &debug.upvalue_names {
        count(out, name.len());
        out.extend_from_slice(name.as_bytes());
    }
    match &debug.running_name {
        None => number(out, 0),
        Some(name) => bytes_plus_one(out, name.as_bytes()),
    }
}

/// Writes `value` as an unsigned LEB128 number.
fn number(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        // The low seven bits, with the top bit set because more bytes follow.
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

/// Writes a count or a length.
fn count(out: &mut Vec<u8>, count: usize) {
    number(out, u64::try_from(count).unwrap_or(u64::MAX));
}

/// Writes `bytes` after its length plus 1, which leaves 0 to mean "none" or "the parent's".
fn bytes_plus_one(out: &mut Vec<u8>, bytes: &[u8]) {
    number(
        out,
        u64::try_from(bytes.len()).map_or(u64::MAX, |len| len.saturating_add(1)),
    );
    out.extend_from_slice(bytes);
}

/// Writes `to - from` as a zigzag number: 0, -1, 1, -2, ... as 0, 1, 2, 3, ...
fn difference(out: &mut Vec<u8>, from: u32, to: u32) {
    let difference = i64::from(to) - i64::from(from);
    number(
        out,
        ((difference << 1) ^ (difference >> 63)).cast_unsigned(),
    );
}

/// Reads `chunk`, a precompiled chunk, and returns its main prototype once the
/// [verifier](crate::verify) has checked it and every prototype nested in it.
///
/// It allocates at most [`MEMORY_PER_BYTE`] bytes for each byte of the chunk, and at most `memory`
/// bytes in all, counting each buffer it asks for by its length and the size of its elements, as
/// the allocator gets the request: a list of prototypes, constants, or lines, a string constant, a
/// name, and the shared chunk name with its two counts. Prototypes nest at most [`MAX_NESTING`]
/// levels, and the reader recurses once for each.
///
/// # Errors
///
/// Returns [`ChunkError::NotAChunk`] when `chunk` doesn't start with [`SIGNATURE`];
/// [`ChunkError::Version`] when its version isn't [`FORMAT_VERSION`];
/// [`ChunkError::Truncated`] when it ends before what it holds does, or its counts claim more
/// than its length can hold; [`ChunkError::Malformed`] when a byte holds a value the format
/// doesn't allow, or bytes follow the main prototype; [`ChunkError::TooDeep`] when prototypes nest
/// past [`MAX_NESTING`]; [`ChunkError::OverBudget`] when reading it would allocate more than
/// `memory` bytes; and [`ChunkError::Invalid`] when the verifier finds a rule broken.
///
/// # Examples
///
/// ```
/// use lunaferra_bytecode::{ChunkError, read_chunk};
///
/// assert_eq!(read_chunk(b"return 1", u64::MAX), Err(ChunkError::NotAChunk));
/// assert_eq!(read_chunk(b"\x1bLunaferra\x01", u64::MAX), Err(ChunkError::Truncated));
/// ```
pub fn read_chunk(chunk: &[u8], memory: u64) -> Result<Prototype, ChunkError> {
    if !chunk.starts_with(SIGNATURE) {
        return Err(if SIGNATURE.starts_with(chunk) {
            ChunkError::Truncated
        } else {
            ChunkError::NotAChunk
        });
    }
    let mut reader = Reader {
        chunk,
        at: SIGNATURE.len(),
        spent: 0,
        cap: u64::try_from(chunk.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(MEMORY_PER_BYTE),
        memory,
    };
    let version = reader.byte()?;
    if version != FORMAT_VERSION {
        return Err(ChunkError::Version { found: version });
    }
    let main = reader.function(None, 1)?;
    if reader.at < chunk.len() {
        return Err(malformed(reader.at, Malformed::TrailingBytes));
    }
    verify(&main).map_err(ChunkError::Invalid)?;
    Ok(main)
}

/// Why [`read_chunk`] refused a chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChunkError {
    /// The chunk doesn't start with [`SIGNATURE`].
    NotAChunk,
    /// The chunk's format version isn't [`FORMAT_VERSION`].
    Version {
        /// The chunk's version.
        found: u8,
    },
    /// The chunk ends before what it holds does, or its counts claim more elements than its
    /// length can hold.
    Truncated,
    /// A byte holds a value the format doesn't allow there.
    Malformed {
        /// The offset of the byte from the chunk's start.
        offset: usize,
        /// What is wrong there.
        problem: Malformed,
    },
    /// Prototypes nest more than [`MAX_NESTING`] levels deep.
    TooDeep,
    /// Reading the chunk would allocate more than the memory its caller gave.
    OverBudget {
        /// The bytes the caller gave.
        budget: u64,
    },
    /// The verifier found a rule broken.
    Invalid(VerifyError),
}

impl fmt::Display for ChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAChunk => f.write_str("not a binary chunk"),
            Self::Version { found } => write!(
                f,
                "version mismatch: the chunk's format is version {found}, not {FORMAT_VERSION}"
            ),
            Self::Truncated => f.write_str("truncated chunk"),
            Self::Malformed { offset, problem } => {
                write!(f, "malformed chunk at byte {offset}: {problem}")
            }
            Self::TooDeep => write!(f, "functions nest more than {MAX_NESTING} levels deep"),
            Self::OverBudget { budget } => write!(
                f,
                "reading the chunk would take more than {budget} bytes of memory"
            ),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ChunkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid(error) => Some(error),
            _ => None,
        }
    }
}

/// What is wrong with a byte that [`ChunkError::Malformed`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Malformed {
    /// A number doesn't fit in 64 bits.
    Number,
    /// A number is too large for its field, such as a line past `u32::MAX`.
    TooLarge,
    /// The flags byte sets a bit other than `is_vararg`'s.
    Flags,
    /// A constant's kind is none of the six.
    ConstantKind,
    /// An upvalue's kind is neither a register nor an upvalue.
    UpvalueKind,
    /// A hint's type is none of [`HintType`]'s.
    HintType,
    /// A name isn't UTF-8.
    Utf8,
    /// A line's difference takes it below 0 or past `u32::MAX`.
    Line,
    /// A span's difference takes its start or its end below 0 or past `u32::MAX`.
    Span,
    /// Bytes follow the main prototype.
    TrailingBytes,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Number => "a number that doesn't fit in 64 bits",
            Self::TooLarge => "a number too large for its field",
            Self::Flags => "flags other than the vararg flag",
            Self::ConstantKind => "a constant of no known kind",
            Self::UpvalueKind => "an upvalue of no known kind",
            Self::HintType => "a hint of no known type",
            Self::Utf8 => "a name that isn't UTF-8",
            Self::Line => "a line outside 0 to 4294967295",
            Self::Span => "a span outside offsets 0 to 4294967295",
            Self::TrailingBytes => "bytes after the main function",
        })
    }
}

/// The state of a read: the chunk, where the next byte is, and the bytes allocated so far.
struct Reader<'a> {
    /// The whole chunk.
    chunk: &'a [u8],
    /// The offset of the next byte to read.
    at: usize,
    /// The bytes allocated so far.
    spent: u64,
    /// [`MEMORY_PER_BYTE`] bytes for each byte of the chunk.
    cap: u64,
    /// The bytes the caller gave.
    memory: u64,
}

impl<'a> Reader<'a> {
    /// Reads one prototype at `depth`, counted from 1 for the main prototype, whose parent's chunk
    /// name is `parent`, or `None` for the main prototype.
    fn function(
        &mut self,
        parent: Option<&Arc<[u8]>>,
        depth: usize,
    ) -> Result<Prototype, ChunkError> {
        let source = self.source(parent)?;
        let line_defined = self.number_u32()?;
        let last_line_defined = self.number_u32()?;
        let params = self.byte()?;
        let flags_at = self.at;
        let is_vararg = match self.byte()? {
            0 => false,
            1 => true,
            _ => return Err(malformed(flags_at, Malformed::Flags)),
        };
        let max_registers = self.byte()?;
        let code = self.list(WORD_BYTES, |reader| reader.array().map(u32::from_le_bytes))?;
        let constants = self.list(CONSTANT_BYTES, Self::constant)?;
        let upvalues = self.list(UPVALUE_BYTES, Self::upvalue)?;
        let mut line = 0;
        let lines = self.list(LINE_BYTES, |reader| {
            line = reader.difference(line, Malformed::Line)?;
            Ok(line)
        })?;
        let mut start = 0;
        let spans = self.list(SPAN_BYTES, |reader| {
            start = reader.difference(start, Malformed::Span)?;
            let end = reader.difference(start, Malformed::Span)?;
            Ok(ByteRange { start, end })
        })?;
        let locals = self.list(LOCAL_BYTES, |reader| {
            Ok(LocalVar {
                name: reader.name()?,
                register: reader.byte()?,
                start: reader.number_u32()?,
                end: reader.number_u32()?,
            })
        })?;
        let upvalue_names = self.list(NAME_BYTES, Self::name)?;
        let running_name = match self.length()? {
            0 => None,
            length => Some(self.utf8(length - 1)?),
        };
        let hints = self.list(HINT_BYTES, Self::hint)?;
        let count = self.count(FUNCTION_BYTES)?;
        if count > 0 && depth >= MAX_NESTING {
            return Err(ChunkError::TooDeep);
        }
        self.spend(buffer::<Prototype>(count))?;
        let mut children = Vec::with_capacity(count);
        for _ in 0..count {
            children.push(self.function(Some(&source), depth + 1)?);
        }
        Ok(Prototype {
            code,
            constants,
            children,
            upvalues,
            params,
            is_vararg,
            max_registers,
            debug: DebugInfo {
                source,
                lines,
                spans,
                locals,
                upvalue_names,
                line_defined,
                last_line_defined,
                running_name,
            },
            hints,
        })
    }

    /// Reads a prototype's chunk name: its `parent`'s, shared, for 0, and else its own bytes. The
    /// main prototype, which has no parent, gets an empty name for 0.
    fn source(&mut self, parent: Option<&Arc<[u8]>>) -> Result<Arc<[u8]>, ChunkError> {
        match (self.length()?, parent) {
            (0, Some(parent)) => Ok(Arc::clone(parent)),
            (length, _) => {
                let bytes = self.take(length.saturating_sub(1))?;
                let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                // The allocator gets the two counts and the bytes, rounded up to the counts'
                // alignment of 8.
                self.spend(ARC_COUNTS.saturating_add(len.next_multiple_of(8)))?;
                Ok(Arc::from(bytes))
            }
        }
    }

    /// Reads a constant.
    fn constant(&mut self) -> Result<Constant, ChunkError> {
        let kind_at = self.at;
        match self.byte()? {
            0 => Ok(Constant::Nil),
            1 => Ok(Constant::Boolean(false)),
            2 => Ok(Constant::Boolean(true)),
            3 => self
                .array()
                .map(|bytes| Constant::Integer(i64::from_le_bytes(bytes))),
            4 => self
                .array()
                .map(|bytes| Constant::Float(f64::from_bits(u64::from_le_bytes(bytes)))),
            5 => {
                let length = self.length()?;
                let bytes = self.take(length)?;
                self.spend(buffer::<u8>(bytes.len()))?;
                Ok(Constant::String(Box::from(bytes)))
            }
            _ => Err(malformed(kind_at, Malformed::ConstantKind)),
        }
    }

    /// Reads an upvalue's description.
    fn upvalue(&mut self) -> Result<UpvalueDesc, ChunkError> {
        let kind_at = self.at;
        // Each upvalue takes exactly the two bytes that the list's count checked are there.
        self.array().and_then(|[kind, index]| match kind {
            0 => Ok(UpvalueDesc::Register(index)),
            1 => Ok(UpvalueDesc::Upvalue(index)),
            _ => Err(malformed(kind_at, Malformed::UpvalueKind)),
        })
    }

    /// Reads a type hint.
    fn hint(&mut self) -> Result<TypeHint, ChunkError> {
        let register = self.byte()?;
        let start = self.number_u32()?;
        let end = self.number_u32()?;
        let ty_at = self.at;
        let ty = self.byte()?;
        hint_type(ty)
            .map(|ty| TypeHint {
                register,
                start,
                end,
                ty,
            })
            .ok_or_else(|| malformed(ty_at, Malformed::HintType))
    }

    /// Reads a count of elements that take at least `least` bytes each, then each element with
    /// `read`, into a list whose room it counts first.
    fn list<T>(
        &mut self,
        least: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, ChunkError>,
    ) -> Result<Vec<T>, ChunkError> {
        let count = self.count(least)?;
        self.spend(buffer::<T>(count))?;
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            list.push(read(self)?);
        }
        Ok(list)
    }

    /// Reads a count of elements that take at least `least` bytes each, and checks that the bytes
    /// left can hold them.
    fn count(&mut self, least: usize) -> Result<usize, ChunkError> {
        let count = self.length()?;
        let left = self.chunk.len() - self.at;
        if count
            .checked_mul(least)
            .is_some_and(|needed| needed <= left)
        {
            Ok(count)
        } else {
            Err(ChunkError::Truncated)
        }
    }

    /// Reads a name: its length, then its bytes, which must be UTF-8.
    fn name(&mut self) -> Result<Box<str>, ChunkError> {
        let length = self.length()?;
        self.utf8(length)
    }

    /// Reads `length` bytes that must be UTF-8, and counts their box.
    fn utf8(&mut self, length: usize) -> Result<Box<str>, ChunkError> {
        let at = self.at;
        let bytes = self.take(length)?;
        let text = std::str::from_utf8(bytes).map_err(|_| malformed(at, Malformed::Utf8))?;
        self.spend(buffer::<u8>(text.len()))?;
        Ok(Box::from(text))
    }

    /// Reads a number that is a count or a length. One past `usize` is past the bytes left too,
    /// so it reads as the most `usize` holds, which no chunk holds.
    fn length(&mut self) -> Result<usize, ChunkError> {
        self.number()
            .map(|number| usize::try_from(number).unwrap_or(usize::MAX))
    }

    /// Reads a number that must fit in 32 bits.
    fn number_u32(&mut self) -> Result<u32, ChunkError> {
        let at = self.at;
        let number = self.number()?;
        u32::try_from(number).map_err(|_| malformed(at, Malformed::TooLarge))
    }

    /// Reads a zigzag difference and returns `from` plus it, which must be a `u32`.
    fn difference(&mut self, from: u32, problem: Malformed) -> Result<u32, ChunkError> {
        let at = self.at;
        let zigzag = self.number()?;
        let difference = (zigzag >> 1).cast_signed() ^ -(zigzag & 1).cast_signed();
        i64::from(from)
            .checked_add(difference)
            .and_then(|to| u32::try_from(to).ok())
            .ok_or_else(|| malformed(at, problem))
    }

    /// Reads an unsigned LEB128 number of at most 64 bits.
    fn number(&mut self) -> Result<u64, ChunkError> {
        let at = self.at;
        let mut number = 0;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            // The tenth byte holds the 64th bit alone, and ends the number.
            if shift == 63 && byte > 1 {
                return Err(malformed(at, Malformed::Number));
            }
            number |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(number);
            }
            shift += 7;
        }
    }

    /// Reads one byte.
    fn byte(&mut self) -> Result<u8, ChunkError> {
        self.array().map(|[byte]| byte)
    }

    /// Reads the next `N` bytes.
    fn array<const N: usize>(&mut self) -> Result<[u8; N], ChunkError> {
        let bytes = self.take(N)?;
        let mut array = [0; N];
        array.copy_from_slice(bytes);
        Ok(array)
    }

    /// Reads the next `length` bytes.
    fn take(&mut self, length: usize) -> Result<&'a [u8], ChunkError> {
        let bytes = self
            .at
            .checked_add(length)
            .and_then(|end| self.chunk.get(self.at..end))
            .ok_or(ChunkError::Truncated)?;
        self.at += length;
        Ok(bytes)
    }

    /// Counts `bytes` more allocated, refusing them past [`MEMORY_PER_BYTE`] bytes for each byte of
    /// the chunk, which only counts that claim more than the chunk holds pass, or past the memory
    /// the caller gave.
    fn spend(&mut self, bytes: u64) -> Result<(), ChunkError> {
        let spent = self.spent.saturating_add(bytes);
        if spent > self.cap {
            Err(ChunkError::Truncated)
        } else if spent > self.memory {
            Err(ChunkError::OverBudget {
                budget: self.memory,
            })
        } else {
            self.spent = spent;
            Ok(())
        }
    }
}

/// Returns the error for `problem` at the byte `offset`.
const fn malformed(offset: usize, problem: Malformed) -> ChunkError {
    ChunkError::Malformed { offset, problem }
}

/// The bytes a buffer of `count` elements of `T` asks the allocator for.
fn buffer<T>(count: usize) -> u64 {
    u64::try_from(size_of::<T>().saturating_mul(count)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::mem::size_of_val;

    use super::*;
    use crate::Instruction;

    /// A reader at the start of `chunk`'s main prototype, with no memory limit.
    fn reader(chunk: &[u8]) -> Reader<'_> {
        Reader {
            chunk,
            at: SIGNATURE.len() + 1,
            spent: 0,
            cap: u64::try_from(chunk.len()).unwrap() * MEMORY_PER_BYTE,
            memory: u64::MAX,
        }
    }

    /// The bytes of each buffer that `prototype` and the prototypes nested in it hold, each
    /// shared chunk name counted once, as the allocator gave them.
    fn held(main: &Prototype) -> u64 {
        fn list<T>(list: &Vec<T>) -> usize {
            list.capacity() * size_of::<T>()
        }
        let mut names = HashSet::new();
        let mut bytes = 0;
        let mut pending = vec![main];
        while let Some(prototype) = pending.pop() {
            let debug = &prototype.debug;
            if names.insert(debug.source.as_ptr()) {
                bytes += 16 + debug.source.len().next_multiple_of(8);
            }
            bytes += list(&prototype.code) + list(&prototype.constants);
            for constant in &prototype.constants {
                if let Constant::String(string) = constant {
                    bytes += size_of_val(&**string);
                }
            }
            bytes += list(&prototype.upvalues) + list(&debug.lines) + list(&debug.spans);
            bytes += list(&debug.locals) + list(&debug.upvalue_names);
            bytes += debug
                .locals
                .iter()
                .map(|local| local.name.len())
                .sum::<usize>();
            bytes += debug
                .upvalue_names
                .iter()
                .map(|name| name.len())
                .sum::<usize>();
            bytes += debug.running_name.as_ref().map_or(0, |name| name.len());
            bytes += list(&prototype.hints) + list(&prototype.children);
            pending.extend(&prototype.children);
        }
        u64::try_from(bytes).unwrap()
    }

    #[test]
    fn the_reader_counts_every_byte_it_allocates() {
        let mut child = Prototype {
            code: vec![Instruction::Return0.encode()],
            ..Prototype::default()
        };
        child.debug.source = Arc::from(&b"=other"[..]);
        child.debug.running_name = Some(Box::from("f"));
        let mut main = Prototype {
            code: vec![
                Instruction::LoadK {
                    dst: 0,
                    constant: 1,
                }
                .encode(),
                Instruction::Closure { dst: 0, child: 0 }.encode(),
                Instruction::Closure { dst: 0, child: 1 }.encode(),
                Instruction::Return0.encode(),
            ],
            max_registers: 2,
            ..Prototype::default()
        };
        main.constants = vec![
            Constant::String(Box::from(&b"seven"[..])),
            Constant::Integer(7),
        ];
        main.upvalues = vec![UpvalueDesc::Register(0)];
        main.debug.source = Arc::from(&b"@main.lua"[..]);
        main.debug.lines = vec![1, 2, 3, 3];
        main.debug.spans = vec![ByteRange { start: 0, end: 1 }; 4];
        main.debug.locals = vec![LocalVar {
            name: Box::from("x"),
            register: 0,
            start: 0,
            end: 4,
        }];
        main.debug.upvalue_names = vec![Box::from("_ENV")];
        main.hints = vec![TypeHint {
            register: 1,
            start: 0,
            end: 4,
            ty: HintType::Integer,
        }];
        let mut shared = child.clone();
        shared.debug.source = Arc::clone(&main.debug.source);
        main.children = vec![shared, child];

        let chunk = write_chunk(&main, Detail::Full);
        let mut reader = reader(&chunk);
        let read = reader.function(None, 1).unwrap();
        assert_eq!(read, main);
        assert_eq!(reader.spent, held(&read));
    }

    #[test]
    fn counts_that_claim_more_than_the_chunk_holds_stop_at_its_memory_per_byte() {
        // Each prototype claims as many children as the bytes left could hold, and the first
        // child does the same, so each level would allocate about 16 bytes for each byte of the
        // chunk. The filler after them is never read.
        const LENGTH: usize = 100_000;
        let mut chunk = [&SIGNATURE[..], &[FORMAT_VERSION]].concat();
        for _ in 0..MAX_NESTING {
            // An empty name, lines 0, no registers, a return, and no other elements.
            chunk.extend([0, 0, 0, 0, 0, 0, 1, 79, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            let mut claim = Vec::new();
            count(&mut claim, (LENGTH - chunk.len() - 3) / FUNCTION_BYTES);
            chunk.extend(claim);
        }
        chunk.resize(LENGTH, 0);
        let mut reader = reader(&chunk);
        assert_eq!(reader.function(None, 1), Err(ChunkError::Truncated));
        assert!(reader.spent <= reader.cap);
        // It stopped at the fourth level's count of children: each level takes 21 bytes.
        assert_eq!(reader.at, SIGNATURE.len() + 1 + 4 * 21);
        assert_eq!(read_chunk(&chunk, u64::MAX), Err(ChunkError::Truncated));
    }
}
