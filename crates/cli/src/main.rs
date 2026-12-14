//! `lunaferra-cli` builds `lunaferra`, the command that runs Lunaferra scripts, and will check,
//! lint, format, and scan them and start the editor servers, as the [command-line spec] describes.
//! Its commands so far are `lunaferra run`, which runs a script as PUC-Rio's `lua` runs one,
//! `lunaferra parse`, which reports the syntax errors of a file and prints its lossless tree, and
//! `lunaferra` with no command, which starts an interactive prompt; the [roadmap] adds each later
//! command with its milestone.
//!
//! It reads its own arguments, with no third-party parser (ADR-0002, which rules out third-party
//! code), and it is the only Lunaferra crate that writes to standard output and standard error.
//! Running a script is the embedding API's, `lunaferra`, and parsing is `lunaferra-syntax`'s.
//!
//! # The parts
//!
//! - [`args`] reads the command line into a command, or into the usage error that says what is
//!   wrong with it, and holds the help text.
//! - [`run`] runs `lunaferra run`.
//! - [`prompt`] runs `lunaferra` without a command: the interactive prompt, or standard input as a
//!   script.
//! - [`parse`] runs `lunaferra parse`.
//! - [`text`] writes a diagnostic, and what follows a runtime error's message, in the text format,
//!   for people.
//! - [`tree`] writes the lossless tree, one line for each node, token, and piece of trivia.
//!
//! # Output and exit status
//!
//! The command's output, such as the help text, the tree, and what a script prints, goes to
//! standard output. The diagnostics, a usage error with the help text after it, and every other
//! error go to standard error, after the command's output; a script's warnings go there as it
//! warns. The binary exits with a [`Status`]: 0 for success, 1 when a diagnostic is an error or a
//! script raised one, 2 for a usage error, a file that couldn't be read, or output that couldn't
//! be written, and the low 8 bits of the status a script gave `os.exit`.
//!
//! [command-line spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod args;
mod parse;
mod prompt;
mod run;
mod text;
mod tree;

use std::env;
use std::ffi::{OsStr, OsString};
use std::io::{self, BufWriter, IsTerminal, Write};
use std::process::ExitCode;

use crate::args::{Command, USAGE};

fn main() -> ExitCode {
    let mut args = env::args_os();
    let program = args.next().unwrap_or_default();
    let args: Vec<OsString> = args.collect();
    let mut out = BufWriter::new(io::stdout().lock());
    let status = run(&program, &args, &mut out, &mut io::stderr().lock());
    // `run` has flushed `out`, and the return from `main` flushes standard output's own buffer.
    // Returning, rather than calling `process::exit`, ends the binary through the C runtime's
    // `exit`, which runs the functions registered with `atexit`, such as the one that writes the
    // profile of a coverage build. On Windows, `process::exit` calls `ExitProcess`, which runs
    // none of them.
    ExitCode::from(status.code())
}

/// The status the binary exits with, as the [command-line spec's table] gives them.
///
/// [command-line spec's table]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md#exit-status
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// 0: the command did what it was asked, and found no error in the source.
    Success,
    /// 1: a diagnostic is an error, or a script raised one.
    Failure,
    /// 2: a usage error, a file that couldn't be read, or output that couldn't be written.
    Trouble,
    /// The status a script gave `os.exit`, of which the binary passes on the low 8 bits on every
    /// system, as Unix keeps of C's `exit`'s (ADR-0078).
    Exit(i32),
}

impl Status {
    /// Returns the number the binary exits with: for [`Status::Exit`], the low 8 bits of the
    /// script's status, as Unix keeps them, so that -1 gives 255 and 263 gives 7. Rust's
    /// `ExitCode` holds only these 8 bits on Windows too (ADR-0078).
    const fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Failure => 1,
            Self::Trouble => 2,
            Self::Exit(status) => {
                let [low, ..] = status.to_le_bytes();
                low
            }
        }
    }
}

/// What a command reports once it has written its output: the status, and the text for
/// standard error.
#[derive(Debug, PartialEq, Eq)]
struct Report {
    /// The status the binary exits with.
    status: Status,
    /// The text for standard error, such as the diagnostics: each line ends with a line break.
    errors: String,
}

impl Report {
    /// Returns a report of [`Status::Trouble`] with `errors`.
    fn trouble(errors: String) -> Self {
        Self {
            status: Status::Trouble,
            errors,
        }
    }
}

/// Runs the command that `args` ask for, the arguments after `program`, the program's name as the
/// command line gives it, with `out` as standard output and `err` as standard error, and returns
/// the status to exit with.
///
/// It flushes `out` before it writes the report to `err`. When a write to `out` or `err` fails,
/// it tries to say so on `err`, and returns [`Status::Trouble`]. A script that `run` or the prompt
/// runs writes to the process's standard output and standard error themselves, as [`run::run`]
/// says, and a write to standard output that fails ends the command as one to `out` does.
fn run(program: &OsStr, args: &[OsString], out: &mut impl Write, err: &mut impl Write) -> Status {
    let reported = command(program, args, out)
        .and_then(|report| out.flush().map(|()| report))
        .and_then(|report| {
            err.write_all(report.errors.as_bytes())
                .map(|()| report.status)
        });
    match reported {
        Ok(status) => status,
        Err(error) => {
            // Standard error is the last place to report a failure, so a failure to write this
            // there too goes unreported, and the status alone tells of it.
            let _ = writeln!(err, "lunaferra: cannot write the output: {error}");
            Status::Trouble
        }
    }
}

/// Runs the command that `args` ask for, writing its output to `out`.
///
/// # Errors
///
/// Returns the error of the first write to `out` that fails, or to standard output by a script
/// that `run` or the prompt runs.
fn command(program: &OsStr, args: &[OsString], out: &mut impl Write) -> io::Result<Report> {
    match args::parse(args) {
        Ok(Command::Help) => {
            out.write_all(USAGE.as_bytes())?;
            Ok(Report {
                status: Status::Success,
                errors: String::new(),
            })
        }
        Ok(Command::Run(script)) => run::run(program, &script),
        Ok(Command::Prompt(prompt)) => prompt::run(program, &prompt, io::stdin().is_terminal()),
        Ok(Command::Parse { path, tree }) => parse::run(&path, tree, out),
        Err(usage) => Ok(Report::trouble(format!("lunaferra: {usage}\n\n{USAGE}"))),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};

    use super::{Status, run};
    use crate::args::USAGE;

    /// Runs `args` with standard output and standard error in memory, and returns the status,
    /// what went to standard output, and what went to standard error.
    fn run_args(args: &[&str]) -> (Status, String, String) {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run(OsStr::new("lunaferra"), &args, &mut out, &mut err);
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn gives_each_status_its_number() {
        assert_eq!(Status::Success.code(), 0);
        assert_eq!(Status::Failure.code(), 1);
        assert_eq!(Status::Trouble.code(), 2);
    }

    #[test]
    fn keeps_the_low_8_bits_of_the_status_of_os_exit() {
        let codes = [0, 3, 255, 256, 256 + 7, -1, -256, i32::MAX, i32::MIN]
            .map(|status| Status::Exit(status).code());
        assert_eq!(codes, [0, 3, 255, 0, 7, 255, 0, 255, 0]);
    }

    #[test]
    fn prints_the_help_to_standard_output() {
        assert_eq!(
            run_args(&["--help"]),
            (Status::Success, USAGE.to_owned(), String::new())
        );
    }

    #[test]
    fn prints_a_usage_error_and_the_help_to_standard_error() {
        assert_eq!(
            run_args(&["run"]),
            (
                Status::Trouble,
                String::new(),
                format!("lunaferra: no script to run\n\n{USAGE}")
            )
        );
    }

    #[test]
    fn reports_on_standard_error_that_standard_output_failed() {
        // A full buffer takes no byte, so every write to it fails.
        let mut full: &mut [u8] = &mut [];
        let mut err = Vec::new();
        let status = run(
            OsStr::new("lunaferra"),
            &[OsString::from("--help")],
            &mut full,
            &mut err,
        );
        assert_eq!(status, Status::Trouble);
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "lunaferra: cannot write the output: failed to write whole buffer\n"
        );
    }

    #[test]
    fn returns_trouble_when_standard_error_fails_too() {
        let mut out = Vec::new();
        let mut buffer = [0; 8];
        let mut err: &mut [u8] = &mut buffer;
        let status = run(
            OsStr::new("lunaferra"),
            &[OsString::from("start")],
            &mut out,
            &mut err,
        );
        assert_eq!(status, Status::Trouble);
        assert_eq!(out, b"");
        // The usage error fills the buffer, and the report that the write failed finds no room.
        assert_eq!(&buffer, b"lunaferr");
    }
}
