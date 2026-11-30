//! The error type of the crate's functions, kept in a module of its own so that each module
//! that returns it can name it.

use std::fmt;

use crate::Opcode;

/// An error from one of this crate's functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The low byte of an instruction word names no opcode: it is above 92, the byte of
    /// [`Opcode::Extra`].
    UnknownOpcode {
        /// The word's low byte.
        byte: u8,
    },
    /// An instruction word sets an operand that its opcode doesn't allow: an operand the opcode
    /// doesn't use isn't 0, or a flag is neither 0 nor 1.
    InvalidOperand {
        /// The opcode in the word's low byte.
        opcode: Opcode,
        /// The whole word.
        word: u32,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOpcode { byte } => write!(f, "byte {byte} names no opcode"),
            Self::InvalidOperand { opcode, word } => write!(
                f,
                "word {word:#010x} sets an operand that `{}` doesn't allow",
                opcode.name()
            ),
        }
    }
}

impl std::error::Error for Error {}
