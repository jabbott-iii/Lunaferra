//! The limits that keep reading a source bounded: [`Limits`], which a host sets, and
//! [`MAX_DEPTH`], which no host can change.
//!
//! These are a module of their own because the lexer and the parser both read them, and the
//! embedding API and the tools set them from their own options.

use crate::MAX_SOURCE_LEN;

/// The most levels of nesting the parser reads, counted where PUC-Rio Lua 5.5.1's `lparser.c`
/// calls `enterlevel`: once for each statement and each `subexpr`, once more for each target of an
/// assignment after the first and for each name a `global` declaration gives a value, and, for
/// Lunaferra's own syntax, once for the value after each conditional expression's `else`, which
/// may be another conditional expression.
///
/// PUC-Rio stops at 200 nested C calls, and two of those are already in use when a script's
/// `load` reads a chunk, so 197 levels parse there and the 198th gives `C stack overflow`.
/// PUC-Rio allows one level more for a file that `lua` runs, and one fewer for each C call, such
/// as `pcall`, around `load`; Lunaferra allows 197 everywhere. No host can raise it, because the
/// parser calls itself for each level, and too deep a call stack would end the process.
pub const MAX_DEPTH: u32 = 197;

/// The limits a host sets on the sources it reads: the length that [`lex`](crate::lex) checks,
/// and the memory that reading a source may take, which [`lex`](crate::lex),
/// [`parse`](crate::parse), and [`CompactTree::build`](crate::CompactTree::build) count.
///
/// [`Limits::default`] gives the limits of a sandbox, and [`Limits::trusted`] the limits for
/// sources a host trusts. The nesting depth has no setting: it is always [`MAX_DEPTH`].
///
/// The memory is counted by a fixed charge for each element of each list that reading a source
/// fills, such as 28 bytes for each token, the same on every target, and its peak must stay within
/// [`memory`](Limits::memory) bytes. The
/// [syntax spec](https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/syntax.md#the-memory-of-reading-a-source)
/// lists the charges. The source's own bytes, and the lossless tree that
/// [`SyntaxTree::build`](crate::SyntaxTree::build) builds, aren't counted.
///
/// # Examples
///
/// ```
/// use lunaferra_syntax::{Error, Limits, Origin, SourceId, lex};
///
/// let mut limits = Limits::default();
/// limits.source_len = 8;
/// assert!(lex(b"x = 1", SourceId::new(0), Origin::String, &limits).is_ok());
/// assert_eq!(
///     lex(b"x = 12345", SourceId::new(0), Origin::String, &limits).err(),
///     Some(Error::SourceTooLong { len: 9, limit: 8 })
/// );
///
/// limits.memory = 100;
/// assert_eq!(
///     lex(b"x = 1", SourceId::new(0), Origin::String, &limits).err(),
///     Some(Error::OverBudget { budget: 100 })
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Limits {
    /// The length of the longest source, in bytes. A longer one is refused before it is read.
    /// Above [`MAX_SOURCE_LEN`], it is [`MAX_SOURCE_LEN`].
    pub source_len: u32,
    /// The most bytes that reading a source may hold at once, counted by fixed charges. A
    /// source whose reading would hold more is refused with
    /// [`Error::OverBudget`](crate::Error::OverBudget) as soon as a charge would pass it.
    pub memory: u64,
}

impl Limits {
    /// Returns the limits for sources a host trusts: a source of up to [`MAX_SOURCE_LEN`]
    /// bytes, the longest this crate can read, and no budget for the memory of reading it.
    #[must_use]
    pub const fn trusted() -> Self {
        Self {
            source_len: MAX_SOURCE_LEN,
            memory: u64::MAX,
        }
    }
}

impl Default for Limits {
    /// Returns the limits of a sandbox: a source of up to 16 MB, 16,777,216 bytes, and a budget
    /// of 176 bytes for each of those bytes, 2,952,790,016 bytes (2.75 GiB), for the memory of
    /// reading it (ADR-0042: reading a source takes at most 176 bytes per byte).
    fn default() -> Self {
        const SOURCE_LEN: u32 = 16 * 1024 * 1024;
        Self {
            source_len: SOURCE_LEN,
            memory: 176 * u64::from(SOURCE_LEN),
        }
    }
}
