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
    /// The name at fault: the variable assigned to, the name in the declaration, or the name
    /// whose upvalue is one too many.
    pub span: Span,
    /// The line that the message names, which for an error Lunaferra shares with Lua 5.5 is the
    /// line PUC-Rio Lua 5.5.1 names. For an error found once the names are known, that is the
    /// line where the last token its parser used ends, such as the name of a `<const>` variable
    /// assigned to; for a limit, the line where the token after it ends, which the message is
    /// near. Lunaferra's own errors name the line of the declaration at fault.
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
/// Three kinds come from PUC-Rio Lua 5.5.1's parser, `lparser.c`, with the same words. The other two
/// report Lunaferra's own scoping rules, which the [language spec] gives, in words modeled on
/// PUC-Rio's.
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
