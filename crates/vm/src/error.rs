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
    /// The interpreter met an instruction that a later task builds: an f-string field's with a
    /// format spec, which M3.4 builds, or an f-string's `JOIN` or `REPR` of a value other than
    /// `nil`, a boolean, a number, or a string, which M2.13 builds (ADR-0047). M3.4 removes this
    /// kind.
    NotRunYet(Opcode),
    /// The interpreter met code that breaks a rule the bytecode verifier checks, such as a word
    /// that decodes to no instruction, a jump past the code's end, or an index past a prototype's
    /// constants or children. The compiler emits no such code, so this is an internal error.
    InvalidCode,
    /// A call of a value that isn't a function and has no `__call` metamethod, whose type the
    /// error names. Its message is PUC-Rio Lua 5.5.1's.
    NotCallable(&'static str),
    /// An index of a value that isn't a table and has no `__index` or `__newindex` metamethod,
    /// whose type the error names. Its message is PUC-Rio Lua 5.5.1's.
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
    /// that has no `__close` metamethod. Its message is PUC-Rio Lua 5.5.1's.
    NonClosable(Box<str>),
    /// A read of `...` from a named vararg table whose field `n` isn't an integer from 0 to
    /// 1,073,741,823. Its message is PUC-Rio Lua 5.5.1's.
    VarargCount,
    /// A call that would need more than 1,000,000 slots of the register stack, PUC-Rio Lua 5.5.1's
    /// `LUAI_MAXSTACK`. Its message is PUC-Rio Lua 5.5.1's.
    StackOverflow,
    /// An arithmetic operator, unary `-`, or unary `+` given a value it can't take, none of them a
    /// string, whose type the error names: the first operand that isn't a number. Its message is
    /// PUC-Rio Lua 5.5.1's.
    Arithmetic(&'static str),
    /// An arithmetic operator or unary `-` given a string and a value it can't take with it, such
    /// as `"10" + 1`, since nothing converts between strings and numbers (ADR-0023). Its message is
    /// the one PUC-Rio Lua 5.5.1's string library gives for a string that isn't a numeral.
    StringArithmetic {
        /// The operator's event, the name of its metamethod without `__`, such as `add`.
        event: &'static str,
        /// The type of the left operand, or of the only one.
        left: &'static str,
        /// The type of the right operand, or of the only one again.
        right: &'static str,
    },
    /// A bitwise operator given a value that isn't a number, whose type the error names: the first
    /// operand that isn't one. Its message is PUC-Rio Lua 5.5.1's.
    Bitwise(&'static str),
    /// A bitwise operator given a float with no integer equal to it, such as `3.5`, an infinity,
    /// or a NaN. Its message is PUC-Rio Lua 5.5.1's.
    NoIntegerRepresentation,
    /// A bitwise operator given a float that has an integer value, such as `3.0`, which Lunaferra
    /// rejects as Python does (ADR-0024).
    BitwiseOnFloat,
    /// `/` or `//` with a divisor of zero, an integer or a float (ADR-0023). Its message is the
    /// one PUC-Rio Lua 5.5.1 gives for an integer `//`.
    DivideByZero,
    /// `%` with a divisor of zero, an integer or a float (ADR-0023). Its message is the one PUC-Rio
    /// Lua 5.5.1 gives for an integer `%`.
    ModuloByZero,
    /// A shift by a negative count (ADR-0023).
    NegativeShift,
    /// An ordering, `<`, `<=`, `>`, or `>=`, of two values that aren't two numbers or two strings.
    /// Its message is PUC-Rio Lua 5.5.1's, with the types in the order the instruction compares
    /// them.
    Compare {
        /// The type of the value on the left of the instruction's `<` or `<=`.
        left: &'static str,
        /// The type of the value on its right.
        right: &'static str,
    },
    /// `#` of a value that isn't a string, a table, or a collection, whose type the error names. Its
    /// message is PUC-Rio Lua 5.5.1's.
    Length(&'static str),
    /// `in` looking in a value that isn't a table, a string, or a collection, whose type the error
    /// names (ADR-0024).
    Membership(&'static str),
    /// `in` looking for a value that isn't a string, whose type the error names, in a string
    /// (ADR-0024).
    MembershipInString(&'static str),
    /// An index that went through 2,000 `__index` metamethods that are tables or other values,
    /// none of them a function, without finding a value: PUC-Rio Lua 5.5.1's `MAXTAGLOOP`. Its
    /// message is PUC-Rio Lua 5.5.1's.
    IndexChain,
    /// An assignment that went through 2,000 `__newindex` metamethods that aren't functions
    /// without storing its value: PUC-Rio Lua 5.5.1's `MAXTAGLOOP`. Its message is PUC-Rio Lua
    /// 5.5.1's.
    NewIndexChain,
    /// A call of a value whose `__call` metamethods, one leading to the next, passed 15 objects
    /// before reaching a function, as §8.1 of the Lua 5.5 manual allows. Its message is PUC-Rio
    /// Lua 5.5.1's.
    CallChain,
    /// A metamethod or a finalizer called while 200 others wait for theirs to return: PUC-Rio Lua
    /// 5.5.1's `LUAI_MAXCCALLS`, the limit on calls that its C code nests. A metamethod that runs
    /// itself again without end stops here. Its message is PUC-Rio Lua 5.5.1's.
    CStackOverflow,
    /// A `__bool` metamethod that returned a value other than a boolean, whose type the error
    /// names (ADR-0026: the details of truth).
    BoolNotBoolean(&'static str),
    /// An index of a list or a tuple, whose type the error names, outside `-#c` to `#c - 1`, in a
    /// read or an assignment. Its message is Python's `IndexError`'s (ADR-0050: Python's messages
    /// for collections).
    IndexOutOfRange(&'static str),
    /// A list or a set, whose type the error names, used as a table key or a set member, alone or
    /// inside a tuple, since only a value that never changes hashes by value. Its message is
    /// Python's `unhashable type` (ADR-0050).
    Unhashable(&'static str),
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
            Self::Arithmetic(name) => write!(f, "attempt to perform arithmetic on a {name} value"),
            Self::StringArithmetic { event, left, right } => {
                write!(f, "attempt to {event} a '{left}' with a '{right}'")
            }
            Self::Bitwise(name) => {
                write!(f, "attempt to perform bitwise operation on a {name} value")
            }
            Self::NoIntegerRepresentation => f.write_str("number has no integer representation"),
            Self::BitwiseOnFloat => {
                f.write_str("attempt to perform bitwise operation on a float value")
            }
            Self::DivideByZero => f.write_str("attempt to divide by zero"),
            Self::ModuloByZero => f.write_str("attempt to perform 'n%0'"),
            Self::NegativeShift => f.write_str("attempt to shift by a negative count"),
            Self::Compare { left, right } if left == right => {
                write!(f, "attempt to compare two {left} values")
            }
            Self::Compare { left, right } => write!(f, "attempt to compare {left} with {right}"),
            Self::Length(name) => write!(f, "attempt to get length of a {name} value"),
            Self::Membership(name) => write!(f, "attempt to test membership in a {name} value"),
            Self::MembershipInString(name) => {
                write!(
                    f,
                    "attempt to test membership of a {name} value in a string"
                )
            }
            Self::IndexChain => f.write_str("'__index' chain too long; possible loop"),
            Self::NewIndexChain => f.write_str("'__newindex' chain too long; possible loop"),
            Self::CallChain => f.write_str("'__call' chain too long"),
            Self::CStackOverflow => f.write_str("C stack overflow"),
            Self::BoolNotBoolean(name) => {
                write!(f, "'__bool' must return a boolean, not a {name} value")
            }
            Self::IndexOutOfRange(name) => write!(f, "{name} index out of range"),
            Self::Unhashable(name) => write!(f, "unhashable type: '{name}'"),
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
    fn the_operators_errors_have_the_messages_lua_gives() {
        let messages = [
            Error::Arithmetic("nil"),
            Error::StringArithmetic {
                event: "add",
                left: "string",
                right: "number",
            },
            Error::Bitwise("table"),
            Error::NoIntegerRepresentation,
            Error::DivideByZero,
            Error::ModuloByZero,
            Error::Compare {
                left: "number",
                right: "string",
            },
            Error::Compare {
                left: "table",
                right: "table",
            },
            Error::Length("nil"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "attempt to perform arithmetic on a nil value",
                "attempt to add a 'string' with a 'number'",
                "attempt to perform bitwise operation on a table value",
                "number has no integer representation",
                "attempt to divide by zero",
                "attempt to perform 'n%0'",
                "attempt to compare number with string",
                "attempt to compare two table values",
                "attempt to get length of a nil value",
            ]
        );
    }

    #[test]
    fn the_operators_own_errors_follow_lua_s_wording() {
        let messages = [
            Error::BitwiseOnFloat,
            Error::NegativeShift,
            Error::Membership("number"),
            Error::MembershipInString("number"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "attempt to perform bitwise operation on a float value",
                "attempt to shift by a negative count",
                "attempt to test membership in a number value",
                "attempt to test membership of a number value in a string",
            ]
        );
    }

    #[test]
    fn the_metamethods_errors_have_the_messages_lua_gives() {
        let messages = [
            Error::IndexChain,
            Error::NewIndexChain,
            Error::CallChain,
            Error::CStackOverflow,
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "'__index' chain too long; possible loop",
                "'__newindex' chain too long; possible loop",
                "'__call' chain too long",
                "C stack overflow",
            ]
        );
    }

    #[test]
    fn a_bool_metamethod_that_returns_another_type_names_it() {
        assert_eq!(
            Error::BoolNotBoolean("number").to_string(),
            "'__bool' must return a boolean, not a number value"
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
    fn the_collections_errors_have_python_s_messages() {
        assert_eq!(
            Error::IndexOutOfRange("list").to_string(),
            "list index out of range"
        );
        assert_eq!(
            Error::IndexOutOfRange("tuple").to_string(),
            "tuple index out of range"
        );
        assert_eq!(
            Error::Unhashable("list").to_string(),
            "unhashable type: 'list'"
        );
        assert_eq!(
            Error::Unhashable("set").to_string(),
            "unhashable type: 'set'"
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
