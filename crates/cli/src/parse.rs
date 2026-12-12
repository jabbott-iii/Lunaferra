//! `lunaferra parse <file>`: reads a file, prints its lossless tree when `--tree` asks for it,
//! and reports each of its lexical and syntax errors in the text format, as the
//! [command-line spec] describes. Each command has a module of its own, which the entry point
//! calls.
//!
//! [command-line spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md#commands

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use lunaferra_syntax::{Error, Limits, Origin, Severity, SourceId, SyntaxTree, diagnostics, lex};

use crate::{Report, Status, text, tree};

/// Reads the file at `path` as a file of Lunaferra source, under the default [`Limits`], which
/// refuse a file over 16 MB, or one whose reading would take more than 176 bytes of memory for
/// each of those bytes, and writes its lossless tree to `out` when `print_tree` is set. It
/// reports each diagnostic in the text format, in the order PUC-Rio Lua 5.5.1's parser meets the
/// errors.
///
/// The report's status is [`Status::Failure`] when a diagnostic is an error, [`Status::Trouble`]
/// when the file couldn't be read, with the reason, and [`Status::Success`] otherwise.
///
/// # Errors
///
/// Returns the error of the first write to `out` that fails.
pub(crate) fn run(path: &Path, print_tree: bool, out: &mut impl Write) -> io::Result<Report> {
    let limits = Limits::default();
    let source = match read(path, limits.source_len) {
        Ok(source) => source,
        Err(error) => {
            return Ok(Report::trouble(format!(
                "lunaferra: cannot read '{}': {error}\n",
                path.display()
            )));
        }
    };
    // `lex` fails for a source longer than the limit, which `read` stops reading one byte past,
    // and `lex` and `parse` for one whose reading would take more memory than the budget.
    let read = lex(&source, SourceId::new(0), Origin::File, &limits)
        .and_then(|lexed| lunaferra_syntax::parse(&source, &lexed).map(|events| (lexed, events)));
    let (lexed, events) = match read {
        Ok(read) => read,
        Err(error) => {
            return Ok(Report::trouble(format!(
                "lunaferra: cannot read '{}': {}\n",
                path.display(),
                refusal(&error)
            )));
        }
    };
    // The parser's events make a tree over every token of every source, as the syntax spec's
    // invariant 10 says and its tests and fuzz target check, so `build` returns one.
    if print_tree && let Ok(tree) = SyntaxTree::build(&source, &lexed, &events) {
        tree::write(&tree, out)?;
    }
    let found = diagnostics(&lexed, &events);
    let errors: String = found
        .iter()
        .map(|diagnostic| text::render(path, &source, lexed.lines(), diagnostic))
        .collect();
    let status = if found
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        Status::Failure
    } else {
        Status::Success
    };
    Ok(Report { status, errors })
}

/// Returns why a file couldn't be read, for `error`, the error that `lex` or `parse` refused it
/// with: the length of a file over the limit, which `run` writes the same way, or the error's own
/// message.
fn refusal(error: &Error) -> String {
    match error {
        Error::SourceTooLong { limit, .. } => {
            format!("the file is longer than the limit of {limit} bytes")
        }
        other => other.to_string(),
    }
}

/// Reads the file at `path`, as [`read_limited`] reads it. `run` reads a script the same way.
pub(crate) fn read(path: &Path, limit: u32) -> io::Result<Vec<u8>> {
    File::open(path).and_then(|file| read_limited(file, limit))
}

/// Reads `input` to its end, or to one byte past `limit` bytes, whichever comes first, so an
/// input far longer than the limit, or one that never ends, such as `/dev/zero`, takes no more
/// memory than that.
pub(crate) fn read_limited(input: impl Read, limit: u32) -> io::Result<Vec<u8>> {
    let mut source = Vec::new();
    input
        .take(u64::from(limit) + 1)
        .read_to_end(&mut source)
        .map(|_| source)
}

#[cfg(test)]
mod tests {
    use lunaferra_syntax::Error;

    use super::{read_limited, refusal};

    #[test]
    fn says_why_the_syntax_crate_refused_a_file() {
        let long = Error::SourceTooLong { len: 9, limit: 8 };
        assert_eq!(
            refusal(&long),
            "the file is longer than the limit of 8 bytes"
        );
        let over = Error::OverBudget { budget: 100 };
        assert_eq!(
            refusal(&over),
            "reading the source takes more memory than the budget of 100 bytes"
        );
    }

    #[test]
    fn reads_an_input_up_to_its_limit() {
        assert_eq!(read_limited(&b"x = 1\n"[..], 6).unwrap(), b"x = 1\n");
        assert_eq!(read_limited(&b"x = 1\n"[..], 100).unwrap(), b"x = 1\n");
        assert_eq!(read_limited(&b""[..], 0).unwrap(), b"");
    }

    #[test]
    fn stops_reading_one_byte_past_the_limit() {
        assert_eq!(read_limited(&b"x = 1\n"[..], 4).unwrap(), b"x = 1");
        assert_eq!(read_limited(&b"x = 1\n"[..], 0).unwrap(), b"x");
    }

    #[test]
    fn stops_reading_an_input_that_never_ends() {
        let limit = 1024 * 1024;
        let read = read_limited(std::io::repeat(b'x'), limit).unwrap();
        assert_eq!(read.len(), 1024 * 1024 + 1);
    }
}
