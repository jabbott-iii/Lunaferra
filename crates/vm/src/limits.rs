//! The limits a host sets on a state: the memory it may hold, the instructions one call from the
//! host may run, and the length of a chunk's source. They are a type of their own because the
//! heap, the interpreter, and the loading of source text each enforce a part of them, and a host
//! changes them together between calls (ADR-0021).

/// The limits a host sets on a state, as the [sandbox spec] describes (ADR-0014: the VM is the
/// sandbox).
///
/// - **Memory:** the most bytes the heap may count, by the memory spec's fixed charges, across
///   calls. Before an allocation would pass it, the state runs one loop collection, so loops of
///   garbage never reach it; an allocation that would still pass it stops the script with
///   [`Error::MemoryLimit`](crate::Error::MemoryLimit). Reading a source counts against the bytes
///   left (ADR-0042).
/// - **Instructions:** the most instructions and work units one call from the host may run, from
///   zero at the start of each: [`Vm::call`](crate::Vm::call) and
///   [`Vm::collect`](crate::Vm::collect), finalizers included (ADR-0021). The next instruction
///   past it stops the script with [`Error::InstructionLimit`](crate::Error::InstructionLimit).
/// - **Source length:** the longest chunk of source text, in bytes, that
///   [`Vm::load_text`](crate::Vm::load_text) reads.
///
/// No protected call catches a limit's error, and no Lua code runs in a call after one stops it:
/// the `__close` of the blocks it leaves doesn't run, and the finalizers that wait run at the
/// start of the next collection (ADR-0059).
///
/// `Limits::default()` sets no memory or instruction limit, and sources of up to 16 MB, as
/// [`lunaferra_syntax::Limits`] does.
///
/// ```
/// use lunaferra_vm::Limits;
///
/// let limits = Limits::default().memory(1 << 20).instructions(10_000);
/// assert_eq!(limits.memory, Some(1 << 20));
/// assert_eq!(limits.instructions, Some(10_000));
/// assert_eq!(limits.source_len, 16 * 1024 * 1024);
/// ```
///
/// [sandbox spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/sandbox.md#limits
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Limits {
    /// The most bytes the state may hold, or `None` for no limit.
    pub memory: Option<u64>,
    /// The most instructions and work units one call from the host may run, or `None` for no
    /// limit.
    pub instructions: Option<u64>,
    /// The length of the longest chunk of source text, in bytes. Above
    /// [`lunaferra_syntax::MAX_SOURCE_LEN`], it is that.
    pub source_len: u32,
}

impl Default for Limits {
    /// Returns no memory or instruction limit, and sources of up to 16 MB, 16,777,216 bytes.
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Limits {
    /// The limits of a new heap: no memory or instruction limit, and sources of up to 16 MB, as
    /// `lunaferra_syntax::Limits::default()` reads them.
    pub(crate) const DEFAULT: Self = Self {
        memory: None,
        instructions: None,
        source_len: 16 * 1024 * 1024,
    };

    /// Returns these limits with a memory limit of `bytes`.
    #[must_use]
    pub const fn memory(self, bytes: u64) -> Self {
        Self {
            memory: Some(bytes),
            ..self
        }
    }

    /// Returns these limits with a limit of `count` instructions and work units for each call.
    #[must_use]
    pub const fn instructions(self, count: u64) -> Self {
        Self {
            instructions: Some(count),
            ..self
        }
    }

    /// Returns these limits with sources of up to `bytes` bytes.
    #[must_use]
    pub const fn source_len(self, bytes: u32) -> Self {
        Self {
            source_len: bytes,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_reads_the_sources_the_syntax_crate_reads_by_default() {
        assert_eq!(
            Limits::default().source_len,
            lunaferra_syntax::Limits::default().source_len
        );
        assert_eq!(Limits::default(), Limits::DEFAULT);
    }

    #[test]
    fn each_builder_sets_its_own_limit() {
        let limits = Limits::default().source_len(10).memory(20).instructions(30);
        assert_eq!(
            limits,
            Limits {
                memory: Some(20),
                instructions: Some(30),
                source_len: 10,
            }
        );
    }
}
