//! The compiler's errors: [`Error`], with the message PUC-Rio Lua 5.5.1 gives for the same mistake
//! where the code is Lua's. A module of its own because each pass of the compiler reports them.

use std::fmt;

use lunaferra_syntax::{Near, Span};

/// A mistake that the compiler finds in a source with no syntax error, such as an assignment to a
/// `<const>` variable.
///
/// PUC-Rio Lua stops at its first error, and so does the compiler: it reports the error that comes
/// first in the source, as PUC-Rio's parser meets them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Error {
    /// What the mistake is.
    pub kind: ErrorKind,
    /// The name at fault: the variable assigned to, the name in the declaration, the name whose
    /// upvalue is one too many, or the label's name in a label or a `goto`; or the token a limit's
    /// error is near.
    pub span: Span,
    /// The line that the message names, which for an error Lunaferra shares with Lua 5.5 is the
    /// line PUC-Rio Lua 5.5.1 names. For an error found once the names are known, that is the
    /// line where the last token its parser used ends, such as the name of a `<const>` variable
    /// assigned to, or the last token of the block where a `goto`'s label is looked for; for a
    /// limit, the line where the token after it ends, which the message is near. Lunaferra's own
    /// errors name the line of the declaration at fault.
    pub line: u32,
    /// What the message says the error is near, as PUC-Rio writes its limit errors, or `None` for
    /// an error that PUC-Rio writes without it, as it writes each error that its parser finds
    /// once the names are known.
    pub near: Option<Near>,
}

impl Error {
    /// Returns the message for this error, as PUC-Rio Lua 5.5.1 writes it after the chunk name and
    /// the line, such as `attempt to assign to const variable 'x'`.
    ///
    /// The message is bytes, because the text after `near` is a copy of the source, which need
    /// not be valid UTF-8.
    #[must_use]
    pub fn message(&self) -> Vec<u8> {
        let mut message = Vec::new();
        match &self.kind {
            ErrorKind::AssignToConst { name } => {
                quote(
                    &mut message,
                    b"attempt to assign to const variable ",
                    name,
                    b"",
                );
            }
            ErrorKind::NoEnclosingVariable { name } => {
                quote(
                    &mut message,
                    b"no enclosing variable for nonlocal ",
                    name,
                    b"",
                );
            }
            ErrorKind::DeclaredAfterUse {
                declaration,
                name,
                line,
            } => {
                let after = format!(" declared after its use on line {line}");
                quote(&mut message, declaration.keyword(), name, after.as_bytes());
            }
            ErrorKind::EnvIsGlobal { name } => {
                quote(
                    &mut message,
                    b"_ENV is global when accessing variable ",
                    name,
                    b"",
                );
            }
            ErrorKind::TooManyUpvalues { line_defined } => message.extend_from_slice(
                format!("too many upvalues (limit is 255) in function at line {line_defined}")
                    .as_bytes(),
            ),
            ErrorKind::TooMany {
                limit,
                line_defined,
            } => {
                let place = match line_defined {
                    0 => String::from("main function"),
                    line => format!("function at line {line}"),
                };
                let text = format!(
                    "too many {} (limit is {}) in {place}",
                    limit.what(),
                    limit.value()
                );
                message.extend_from_slice(text.as_bytes());
            }
            ErrorKind::ControlStructureTooLong => {
                message.extend_from_slice(b"control structure too long");
            }
            ErrorKind::LabelAlreadyDefined { name, line } => {
                let after = format!(" already defined on line {line}");
                quote(&mut message, b"label ", name, after.as_bytes());
            }
            ErrorKind::NoVisibleLabel { name, line } => {
                let after = format!(" for <goto> at line {line}");
                quote(&mut message, b"no visible label ", name, after.as_bytes());
            }
            ErrorKind::JumpIntoScope { label, line, name } => {
                message.extend_from_slice(b"<goto ");
                message.extend_from_slice(label);
                let at = format!("> at line {line} jumps into the scope of ");
                quote(&mut message, at.as_bytes(), name, b"");
            }
            ErrorKind::BreakOutsideLoop { line } => {
                message
                    .extend_from_slice(format!("break outside a loop at line {line}").as_bytes());
            }
        }
        if let Some(near) = &self.near {
            near.append_to(&mut message);
        }
        message
    }
}

/// Appends `before`, `name` in single quotes, and `after` to `message`.
fn quote(message: &mut Vec<u8>, before: &[u8], name: &[u8], after: &[u8]) {
    message.extend_from_slice(before);
    message.push(b'\'');
    message.extend_from_slice(name);
    message.push(b'\'');
    message.extend_from_slice(after);
}

impl fmt::Display for Error {
    /// Writes [`Error::message`], with each sequence of bytes that isn't valid UTF-8 replaced by
    /// U+FFFD, the replacement character.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.message()))
    }
}

impl std::error::Error for Error {}

/// The kinds of [`Error`], each with the words of its message.
///
/// Eight kinds come from PUC-Rio Lua 5.5.1's parser and code generator, `lparser.c` and
/// `lcode.c`, with the same words. Two report Lunaferra's own scoping rules, which the [language
/// spec] gives, in words modeled on PUC-Rio's, and one a tree that no source parses to.
///
/// [language spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/language.md#scoping-adr-0025
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// `attempt to assign to const variable 'x'`: an assignment to a variable that is read-only:
    /// a `<const>` or `<close>` local, a loop's control variable, a named vararg table, or a
    /// global that a `global` declaration with `<const>` names.
    AssignToConst {
        /// The variable's name.
        name: Vec<u8>,
    },
    /// `no enclosing variable for nonlocal 'x'`: a `nonlocal` declaration whose name no enclosing
    /// function has a variable for. Lunaferra's own.
    NoEnclosingVariable {
        /// The name the declaration names.
        name: Vec<u8>,
    },
    /// `global 'x' declared after its use on line N`, or `nonlocal ...`: a declaration that comes
    /// after its function's first use of the name, or after an earlier declaration of the name
    /// that says otherwise. Lunaferra's own.
    DeclaredAfterUse {
        /// Which declaration it is.
        declaration: Declaration,
        /// The name the declaration names.
        name: Vec<u8>,
        /// The line of the earlier use.
        line: u32,
    },
    /// `_ENV is global when accessing variable 'x'`: a global accessed where `_ENV` itself names a
    /// global, which a `global _ENV` declaration makes it.
    EnvIsGlobal {
        /// The global's name.
        name: Vec<u8>,
    },
    /// `too many upvalues (limit is 255) in function at line N`: a function that would need a 256th
    /// upvalue, PUC-Rio's limit, which a `u8` operand also sets.
    TooManyUpvalues {
        /// The line PUC-Rio counts the function from: its `function` keyword in a function
        /// statement, and its `(` otherwise. The main chunk, whose one upvalue is `_ENV`, never
        /// has too many.
        line_defined: u32,
    },
    /// `too many registers (limit is 255) in main function`, or another [`Limit`]: a function
    /// that needs more of something than its instructions' operands or PUC-Rio's parser allow.
    TooMany {
        /// What there are too many of.
        limit: Limit,
        /// The line PUC-Rio counts the function from, as in
        /// [`ErrorKind::TooManyUpvalues`], or 0 for the main chunk, which the message calls the
        /// main function.
        line_defined: u32,
    },
    /// `control structure too long`: a jump farther than its instruction's operand reaches, as
    /// PUC-Rio's `fixjump` and `fixforjump` report it.
    ControlStructureTooLong,
    /// `label 'x' already defined on line N`: a label with the name of another that is visible
    /// where it is, in its own block or one around it in the same function.
    LabelAlreadyDefined {
        /// The label's name.
        name: Vec<u8>,
        /// The line of the other label's `::`.
        line: u32,
    },
    /// `no visible label 'x' for <goto> at line N`: a `goto` whose label is in no block around
    /// it in its function.
    NoVisibleLabel {
        /// The label's name.
        name: Vec<u8>,
        /// The line of the `goto`.
        line: u32,
    },
    /// `<goto x> at line N jumps into the scope of 'y'`: a `goto` to a label in the scope of a
    /// local declared after the `goto`, which the jump would skip.
    JumpIntoScope {
        /// The label's name.
        label: Vec<u8>,
        /// The line of the `goto`.
        line: u32,
        /// The first local whose scope the jump enters.
        name: Vec<u8>,
    },
    /// `break outside a loop at line N`: a `break` that no loop holds. The parser reports such a
    /// `break` as a syntax error, so only a tree built without that error has one; the message is
    /// PUC-Rio Lua 5.4's for the same mistake.
    BreakOutsideLoop {
        /// The line of the `break`.
        line: u32,
    },
}

/// What a function has too many of, in an [`ErrorKind::TooMany`].
///
/// PUC-Rio Lua 5.5.1 sets the first four limits, and the message gives its words. Lunaferra's
/// instructions set the other three, which are higher than any source that PUC-Rio can compile
/// reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Limit {
    /// Registers in a function's frame: 255.
    Registers,
    /// Registers that local variables hold at once: 200.
    LocalVariables,
    /// Values one `return` gives: 254, which the message gives as a limit of 255, as PUC-Rio's
    /// check of the operand that holds one more does.
    Returns,
    /// Results that one call keeps for an assignment: 254, given as 255 for the same reason.
    MultipleResults,
    /// Constants in a function: 16,777,216, the most that `LOADKX` reaches.
    Constants,
    /// Functions defined directly in a function: 65,536, the most that `CLOSURE` reaches.
    Functions,
    /// Fields of a table constructor: 16,777,216, so that each batch of positional fields starts
    /// at a position that `SETLIST` reaches.
    ConstructorItems,
}

impl Limit {
    /// Returns the words for what there are too many of.
    #[must_use]
    pub const fn what(self) -> &'static str {
        match self {
            Self::Registers => "registers",
            Self::LocalVariables => "local variables",
            Self::Returns => "returns",
            Self::MultipleResults => "multiple results",
            Self::Constants => "constants",
            Self::Functions => "functions",
            Self::ConstructorItems => "items in a constructor",
        }
    }

    /// Returns the limit that the message gives.
    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::Registers | Self::Returns | Self::MultipleResults => 255,
            Self::LocalVariables => 200,
            Self::Constants | Self::ConstructorItems => 1 << 24,
            Self::Functions => 1 << 16,
        }
    }
}

/// A declaration that a [`ErrorKind::DeclaredAfterUse`] reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Declaration {
    /// A `global` declaration.
    Global,
    /// A `nonlocal` declaration.
    Nonlocal,
}

impl Declaration {
    /// Returns the keyword that writes the declaration.
    const fn keyword(self) -> &'static [u8] {
        match self {
            Self::Global => b"global ",
            Self::Nonlocal => b"nonlocal ",
        }
    }
}
