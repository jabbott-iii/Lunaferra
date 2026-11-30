//! The error type of the crate's functions, kept in a module of its own so that each module that
//! returns it can name it.

use std::collections::TryReserveError;
use std::fmt;

use crate::Handle;

/// An error from one of this crate's functions.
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
    fn a_refused_reservation_is_out_of_memory() {
        let refused = Vec::<u8>::new().try_reserve_exact(usize::MAX).unwrap_err();
        assert_eq!(Error::from(refused), Error::OutOfMemory);
    }
}
