//! The error type of the crate's functions, kept in a module of its own so that each module that
//! returns it can name it.

use std::collections::TryReserveError;
use std::fmt;

use lunaferra_bytecode::Opcode;

use crate::Handle;

/// An error from one of this crate's functions.
///
/// A runtime error that Lunaferra shares with Lua 5.5 has PUC-Rio Lua 5.5.1's message, without the
/// `chunk:line:` that PUC-Rio puts before it and without the name of the variable that some
/// messages end with, such as `(global 'x')`: M2.11 turns runtime errors into Lua values with both.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// The interpreter met an instruction that a later task builds: an operator, a test of truth,
    /// an f-string's, or a list's or a tuple's (ADR-0046). M2.9 and M2.18 remove this kind.
    NotRunYet(Opcode),
    /// The interpreter met code that breaks a rule the bytecode verifier checks, such as a word
    /// that decodes to no instruction, a jump past the code's end, or an index past a prototype's
    /// constants or children. The compiler emits no such code, so this is an internal error.
    InvalidCode,
    /// A call of a value that isn't a function, whose type the error names. Its message is
    /// PUC-Rio Lua 5.5.1's.
    NotCallable(&'static str),
    /// An index of a value that isn't a table, whose type the error names. Its message is PUC-Rio
    /// Lua 5.5.1's. Until M2.10 adds metamethods, every value but a table is one.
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
    /// that has no `__close` metamethod. Until M2.10 adds metamethods, every such value is one. Its
    /// message is PUC-Rio Lua 5.5.1's.
    NonClosable(Box<str>),
    /// A read of `...` from a named vararg table whose field `n` isn't an integer from 0 to
    /// 1,073,741,823. Its message is PUC-Rio Lua 5.5.1's.
    VarargCount,
    /// A call that would need more than 1,000,000 slots of the register stack, PUC-Rio Lua 5.5.1's
    /// `LUAI_MAXSTACK`. Its message is PUC-Rio Lua 5.5.1's.
    StackOverflow,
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
            Self::NotRunYet(opcode) => {
                write!(f, "{} instructions can't be run yet", opcode.name())
            }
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
    fn the_interpreter_s_own_errors_name_what_went_wrong() {
        assert_eq!(
            Error::ReadBeforeAssignment(Box::from("total")).to_string(),
            "local 'total' read before assignment"
        );
        assert_eq!(
            Error::NotRunYet(Opcode::Add).to_string(),
            "ADD instructions can't be run yet"
        );
        assert_eq!(
            Error::InvalidCode.to_string(),
            "internal error: the code breaks a rule of the bytecode verifier"
        );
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
