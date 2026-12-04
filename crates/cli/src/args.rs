//! The command line: [`parse`] reads the arguments into the [`Command`] they ask for, or into the
//! [`Usage`] error that says what is wrong with them, and [`USAGE`] is the help text. A command
//! that runs a script reads it into a [`Script`].
//!
//! Lunaferra uses no third-party argument parser (ADR-0002), so this module is the binary's
//! own. It reads `OsString`s, because an argument, such as a file's name, need not be valid
//! UTF-8.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;

/// The help text, which `--help` prints, and a usage error prints after its message.
pub(crate) const USAGE: &str = "\
usage: lunaferra run [-W] <script> [args...]
       lunaferra parse [--tree] <file>
       lunaferra --help

commands:
  run <script>  run a Lunaferra script, which gets the arguments after it
  parse <file>  report the syntax errors in a Lunaferra file

options:
  -W            with run, turn warnings on
  --tree        with parse, also print the file's lossless syntax tree
  -h, --help    print this help
";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Print the help text.
    Help,
    /// Run a script, as PUC-Rio's `lua` runs one.
    Run(Script),
    /// Report the syntax errors of a file, and print its lossless tree when asked.
    Parse {
        /// The file to read.
        path: PathBuf,
        /// Whether to print the file's lossless tree before its errors.
        tree: bool,
    },
}

/// A script to run, and the command line around it, which `arg` holds.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Script {
    /// Whether `-W` turned warnings on.
    pub(crate) warnings: bool,
    /// The arguments before the script, from the command's name on, such as `run` and `-W`.
    pub(crate) before: Vec<OsString>,
    /// The script, as the command line names it.
    pub(crate) path: PathBuf,
    /// The arguments after the script, which the script gets.
    pub(crate) args: Vec<OsString>,
}

/// What is wrong with a command line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Usage {
    /// No argument names a command.
    NoCommand,
    /// The first argument names no command.
    UnknownCommand(OsString),
    /// An argument that starts with `-` names no option of its command.
    UnknownOption(OsString),
    /// `parse` has no file to read.
    NoFile,
    /// `run` has no script to run.
    NoScript,
    /// An argument comes after the file that `parse` reads.
    ExtraArgument(OsString),
}

impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => f.write_str("no command given"),
            Self::UnknownCommand(name) => write!(f, "unknown command '{}'", name.display()),
            Self::UnknownOption(name) => write!(f, "unknown option '{}'", name.display()),
            Self::NoFile => f.write_str("no file to parse"),
            Self::NoScript => f.write_str("no script to run"),
            Self::ExtraArgument(argument) => write!(
                f,
                "unexpected argument '{}': parse reads one file",
                argument.display()
            ),
        }
    }
}

/// Reads the command from `args`, the arguments after the program's name.
///
/// # Errors
///
/// Returns the [`Usage`] error that says what is wrong when `args` ask for no command this
/// binary has.
pub(crate) fn parse(args: &[OsString]) -> Result<Command, Usage> {
    let Some((first, rest)) = args.split_first() else {
        return Err(Usage::NoCommand);
    };
    match first.to_str() {
        Some("run") => run_command(args),
        Some("parse") => parse_command(rest),
        Some("-h" | "--help") => Ok(Command::Help),
        _ if is_option(first) => Err(Usage::UnknownOption(first.clone())),
        _ => Err(Usage::UnknownCommand(first.clone())),
    }
}

/// Reads the arguments of `parse`: `--tree` and the file, in either order. After `--`, every
/// argument is a file, so `parse -- --tree` reads a file named `--tree`.
fn parse_command(args: &[OsString]) -> Result<Command, Usage> {
    let mut tree = false;
    let mut path = None;
    let mut options = true;
    for arg in args {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("--tree") if options => tree = true,
            Some("-h" | "--help") if options => return Ok(Command::Help),
            _ if options && is_option(arg) => return Err(Usage::UnknownOption(arg.clone())),
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(Usage::ExtraArgument(arg.clone())),
        }
    }
    path.map(|path| Command::Parse { path, tree })
        .ok_or(Usage::NoFile)
}

/// Reads the arguments of `run`, which `args` starts with: its options, then the script, then the
/// arguments the script gets, whatever they look like. After `--`, the next argument is the
/// script, so `run -- -W` runs a script named `-W`.
fn run_command(args: &[OsString]) -> Result<Command, Usage> {
    let mut warnings = false;
    let mut options = true;
    for (position, arg) in args.iter().enumerate().skip(1) {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("-W") if options => warnings = true,
            Some("-h" | "--help") if options => return Ok(Command::Help),
            _ if options && is_option(arg) => return Err(Usage::UnknownOption(arg.clone())),
            _ => {
                return Ok(Command::Run(Script {
                    warnings,
                    before: args[..position].to_vec(),
                    path: PathBuf::from(arg),
                    args: args[position + 1..].to_vec(),
                }));
            }
        }
    }
    Err(Usage::NoScript)
}

/// Returns whether `arg` reads as an option: `-` and at least one more byte. A lone `-` is a
/// file's name.
fn is_option(arg: &OsStr) -> bool {
    matches!(arg.as_encoded_bytes(), [b'-', _, ..])
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{Command, Script, Usage, parse};

    fn parse_args(args: &[&str]) -> Result<Command, Usage> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        parse(&args)
    }

    fn os_strings(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn run_script(warnings: bool, before: &[&str], path: &str, args: &[&str]) -> Command {
        Command::Run(Script {
            warnings,
            before: os_strings(before),
            path: PathBuf::from(path),
            args: os_strings(args),
        })
    }

    #[test]
    fn reads_run_and_a_script() {
        assert_eq!(
            parse_args(&["run", "a.lua"]),
            Ok(run_script(false, &["run"], "a.lua", &[]))
        );
    }

    #[test]
    fn gives_the_script_every_argument_after_it() {
        assert_eq!(
            parse_args(&["run", "a.lua", "-W", "--help", "--", "x", ""]),
            Ok(run_script(
                false,
                &["run"],
                "a.lua",
                &["-W", "--help", "--", "x", ""]
            ))
        );
    }

    #[test]
    fn reads_w_before_the_script_once_or_more() {
        assert_eq!(
            parse_args(&["run", "-W", "a.lua", "b"]),
            Ok(run_script(true, &["run", "-W"], "a.lua", &["b"]))
        );
        assert_eq!(
            parse_args(&["run", "-W", "-W", "a.lua"]),
            Ok(run_script(true, &["run", "-W", "-W"], "a.lua", &[]))
        );
    }

    #[test]
    fn reads_the_argument_after_a_double_dash_as_the_script() {
        assert_eq!(
            parse_args(&["run", "--", "-W"]),
            Ok(run_script(false, &["run", "--"], "-W", &[]))
        );
        assert_eq!(
            parse_args(&["run", "-W", "--", "--", "x"]),
            Ok(run_script(true, &["run", "-W", "--"], "--", &["x"]))
        );
    }

    #[test]
    fn reads_a_lone_dash_as_a_script() {
        assert_eq!(
            parse_args(&["run", "-"]),
            Ok(run_script(false, &["run"], "-", &[]))
        );
    }

    #[test]
    fn reads_help_among_the_options_of_run() {
        for args in [&["run", "--help"][..], &["run", "-W", "-h", "a.lua"]] {
            assert_eq!(parse_args(args), Ok(Command::Help), "{args:?}");
        }
    }

    #[test]
    fn rejects_run_without_a_script() {
        assert_eq!(parse_args(&["run"]), Err(Usage::NoScript));
        assert_eq!(parse_args(&["run", "-W"]), Err(Usage::NoScript));
        assert_eq!(parse_args(&["run", "--"]), Err(Usage::NoScript));
    }

    #[test]
    fn rejects_an_unknown_option_of_run() {
        assert_eq!(
            parse_args(&["run", "-x", "a.lua"]),
            Err(Usage::UnknownOption(OsString::from("-x")))
        );
        assert_eq!(
            parse_args(&["run", "--tree", "a.lua"]),
            Err(Usage::UnknownOption(OsString::from("--tree")))
        );
    }

    fn parse_file(path: &str, tree: bool) -> Result<Command, Usage> {
        Ok(Command::Parse {
            path: PathBuf::from(path),
            tree,
        })
    }

    #[test]
    fn reads_parse_and_a_file() {
        assert_eq!(parse_args(&["parse", "a.lua"]), parse_file("a.lua", false));
    }

    #[test]
    fn reads_tree_before_or_after_the_file() {
        assert_eq!(
            parse_args(&["parse", "--tree", "a.lua"]),
            parse_file("a.lua", true)
        );
        assert_eq!(
            parse_args(&["parse", "a.lua", "--tree"]),
            parse_file("a.lua", true)
        );
    }

    #[test]
    fn accepts_tree_given_twice() {
        assert_eq!(
            parse_args(&["parse", "--tree", "a.lua", "--tree"]),
            parse_file("a.lua", true)
        );
    }

    #[test]
    fn reads_every_argument_after_a_double_dash_as_a_file() {
        assert_eq!(
            parse_args(&["parse", "--", "--tree"]),
            parse_file("--tree", false)
        );
        assert_eq!(
            parse_args(&["parse", "--tree", "--", "-x"]),
            parse_file("-x", true)
        );
        assert_eq!(parse_args(&["parse", "--", "--"]), parse_file("--", false));
    }

    #[test]
    fn reads_a_lone_dash_as_a_file() {
        assert_eq!(parse_args(&["parse", "-"]), parse_file("-", false));
    }

    #[test]
    fn reads_help_as_the_command_or_among_the_options_of_parse() {
        for args in [
            &["--help"][..],
            &["-h"],
            &["--help", "parse"],
            &["parse", "--help"],
            &["parse", "a.lua", "-h"],
        ] {
            assert_eq!(parse_args(args), Ok(Command::Help), "{args:?}");
        }
    }

    #[test]
    fn reads_help_after_a_double_dash_as_a_file() {
        assert_eq!(
            parse_args(&["parse", "--", "--help"]),
            parse_file("--help", false)
        );
    }

    #[test]
    fn rejects_no_arguments() {
        assert_eq!(parse_args(&[]), Err(Usage::NoCommand));
    }

    #[test]
    fn rejects_an_unknown_command() {
        assert_eq!(
            parse_args(&["start", "a.lua"]),
            Err(Usage::UnknownCommand(OsString::from("start")))
        );
        assert_eq!(
            parse_args(&["-"]),
            Err(Usage::UnknownCommand(OsString::from("-")))
        );
    }

    #[test]
    fn rejects_an_unknown_option_before_the_command() {
        assert_eq!(
            parse_args(&["--tree", "parse", "a.lua"]),
            Err(Usage::UnknownOption(OsString::from("--tree")))
        );
    }

    #[test]
    fn rejects_an_unknown_option_of_parse() {
        assert_eq!(
            parse_args(&["parse", "-t", "a.lua"]),
            Err(Usage::UnknownOption(OsString::from("-t")))
        );
        assert_eq!(
            parse_args(&["parse", "a.lua", "--tree=yes"]),
            Err(Usage::UnknownOption(OsString::from("--tree=yes")))
        );
    }

    #[test]
    fn rejects_parse_without_a_file() {
        assert_eq!(parse_args(&["parse"]), Err(Usage::NoFile));
        assert_eq!(parse_args(&["parse", "--tree"]), Err(Usage::NoFile));
        assert_eq!(parse_args(&["parse", "--"]), Err(Usage::NoFile));
    }

    #[test]
    fn rejects_a_second_file() {
        assert_eq!(
            parse_args(&["parse", "a.lua", "b.lua"]),
            Err(Usage::ExtraArgument(OsString::from("b.lua")))
        );
        assert_eq!(
            parse_args(&["parse", "--", "a.lua", "--tree"]),
            Err(Usage::ExtraArgument(OsString::from("--tree")))
        );
    }

    #[test]
    fn says_what_is_wrong_with_each_command_line() {
        let cases = [
            (Usage::NoCommand, "no command given"),
            (
                Usage::UnknownCommand(OsString::from("start")),
                "unknown command 'start'",
            ),
            (
                Usage::UnknownOption(OsString::from("-t")),
                "unknown option '-t'",
            ),
            (Usage::NoFile, "no file to parse"),
            (Usage::NoScript, "no script to run"),
            (
                Usage::ExtraArgument(OsString::from("b.lua")),
                "unexpected argument 'b.lua': parse reads one file",
            ),
        ];
        for (usage, message) in cases {
            assert_eq!(usage.to_string(), message);
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_arguments_that_are_not_utf8() {
        use std::os::unix::ffi::OsStringExt;

        let name = OsString::from_vec(b"caf\xe9.lua".to_vec());
        let args = [OsString::from("parse"), name.clone()];
        assert_eq!(
            parse(&args),
            Ok(Command::Parse {
                path: PathBuf::from(name.clone()),
                tree: false,
            })
        );
        let args = [OsString::from("run"), name.clone(), name.clone()];
        assert_eq!(
            parse(&args),
            Ok(Command::Run(Script {
                warnings: false,
                before: vec![OsString::from("run")],
                path: PathBuf::from(name.clone()),
                args: vec![name],
            }))
        );
        let option = OsString::from_vec(b"--\xff".to_vec());
        let args = [OsString::from("parse"), option.clone()];
        assert_eq!(parse(&args), Err(Usage::UnknownOption(option.clone())));
        assert_eq!(
            Usage::UnknownOption(option).to_string(),
            "unknown option '--\u{fffd}'"
        );
    }
}
