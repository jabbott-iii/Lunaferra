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
usage: lunaferra run [options] <script> [args...]
       lunaferra parse [--tree] <file>
       lunaferra --help

commands:
  run <script>   run a Lunaferra script, which gets the arguments after it
  parse <file>   report the syntax errors in a Lunaferra file

options:
  -e <code>      with run, run the code first; with -e, the script may be left out
  -l <mod>       with run, set the global mod to require('mod') first
  -l <g>=<mod>   with run, set the global g to require('mod') first
  -W             with run, turn warnings on
  --sandbox      with run, give the script only the safe libraries, under limits
  --tree         with parse, also print the file's lossless syntax tree
  -h, --help     print this help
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
    /// The options `-e`, `-l`, and `-W`, which take effect before the script, in the order the
    /// command line gives them, as PUC-Rio's `lua` handles them.
    pub(crate) steps: Vec<Step>,
    /// The state the script runs in, which `--sandbox` chooses.
    pub(crate) trust: Trust,
    /// The arguments before the script, from the command's name on, such as `run` and `-W`, or
    /// every argument when there is no script.
    pub(crate) before: Vec<OsString>,
    /// The script, as the command line names it, or `None` when `-e` gives code to run without
    /// one.
    pub(crate) path: Option<PathBuf>,
    /// The arguments after the script, which the script gets.
    pub(crate) args: Vec<OsString>,
}

/// An option of `run` that takes effect before the script.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// `-e`: run this code, the bytes after `-e` or the next argument.
    Execute(Vec<u8>),
    /// `-l`: require a module into a global, as `mod` or `g=mod` names them.
    Require(Vec<u8>),
    /// `-W`: turn warnings on.
    Warnings,
}

/// The state a script runs in (ADR-0030: finite limits by default, with `Options::trusted()` for
/// `run`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trust {
    /// A state made with `Options::trusted()`: every library, every file, and no limits, as `lua`
    /// has them, because a person runs their own script.
    Trusted,
    /// A state made with `Options::default()`, which `--sandbox` asks for: the safe libraries, no
    /// file, and finite limits.
    Sandboxed,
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
    /// `-e` or `-l`, which the enum holds, has no argument after it, or one that starts with `-`.
    MissingArgument(&'static str),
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
            Self::MissingArgument(option) => write!(f, "option '{option}' needs an argument"),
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
///
/// `-e` and `-l` take the rest of their argument, as in `-eprint(1)`, or else the next argument,
/// which must not start with `-`, as PUC-Rio's `lua` reads them. With an `-e`, the script may be
/// left out.
fn run_command(args: &[OsString]) -> Result<Command, Usage> {
    let mut steps = Vec::new();
    let mut trust = Trust::Trusted;
    let mut position = 1;
    let script = loop {
        let Some(arg) = args.get(position) else {
            break None;
        };
        match arg.as_encoded_bytes() {
            b"--" => break args.get(position + 1).map(|_| position + 1),
            b"-W" => steps.push(Step::Warnings),
            b"--sandbox" => trust = Trust::Sandboxed,
            b"-h" | b"--help" => return Ok(Command::Help),
            [b'-', b'e', rest @ ..] => {
                let code = option_argument(args, &mut position, rest)
                    .ok_or(Usage::MissingArgument("-e"))?;
                steps.push(Step::Execute(code.to_vec()));
            }
            [b'-', b'l', rest @ ..] => {
                let name = option_argument(args, &mut position, rest)
                    .ok_or(Usage::MissingArgument("-l"))?;
                steps.push(Step::Require(name.to_vec()));
            }
            _ if is_option(arg) => return Err(Usage::UnknownOption(arg.clone())),
            _ => break Some(position),
        }
        position += 1;
    };
    if script.is_none() && !steps.iter().any(|step| matches!(step, Step::Execute(_))) {
        return Err(Usage::NoScript);
    }
    let (before, rest) = args.split_at(script.unwrap_or(args.len()));
    let (path, args) = match rest.split_first() {
        Some((path, args)) => (Some(PathBuf::from(path)), args.to_vec()),
        None => (None, Vec::new()),
    };
    Ok(Command::Run(Script {
        steps,
        trust,
        before: before.to_vec(),
        path,
        args,
    }))
}

/// Returns the argument of the option at `position` in `args`, `-e` or `-l`: `rest`, the bytes
/// after the option's name, or when there are none, the next argument, at which it leaves
/// `position`. It returns `None` when there is no next argument, or the next starts with `-`.
fn option_argument<'a>(
    args: &'a [OsString],
    position: &mut usize,
    rest: &'a [u8],
) -> Option<&'a [u8]> {
    if !rest.is_empty() {
        return Some(rest);
    }
    *position += 1;
    args.get(*position)
        .map(|arg| arg.as_encoded_bytes())
        .filter(|arg| arg.first() != Some(&b'-'))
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

    use super::{Command, Script, Step, Trust, Usage, parse};

    fn parse_args(args: &[&str]) -> Result<Command, Usage> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        parse(&args)
    }

    fn os_strings(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn run_script(steps: Vec<Step>, before: &[&str], path: &str, args: &[&str]) -> Command {
        Command::Run(Script {
            steps,
            trust: Trust::Trusted,
            before: os_strings(before),
            path: Some(PathBuf::from(path)),
            args: os_strings(args),
        })
    }

    fn execute(code: &str) -> Step {
        Step::Execute(code.as_bytes().to_vec())
    }

    fn require(name: &str) -> Step {
        Step::Require(name.as_bytes().to_vec())
    }

    #[test]
    fn reads_run_and_a_script() {
        assert_eq!(
            parse_args(&["run", "a.lua"]),
            Ok(run_script(vec![], &["run"], "a.lua", &[]))
        );
    }

    #[test]
    fn gives_the_script_every_argument_after_it() {
        assert_eq!(
            parse_args(&[
                "run",
                "a.lua",
                "-W",
                "--help",
                "--",
                "-e",
                "x",
                "--sandbox",
                ""
            ]),
            Ok(run_script(
                vec![],
                &["run"],
                "a.lua",
                &["-W", "--help", "--", "-e", "x", "--sandbox", ""]
            ))
        );
    }

    #[test]
    fn reads_w_before_the_script_once_or_more() {
        assert_eq!(
            parse_args(&["run", "-W", "a.lua", "b"]),
            Ok(run_script(
                vec![Step::Warnings],
                &["run", "-W"],
                "a.lua",
                &["b"]
            ))
        );
        assert_eq!(
            parse_args(&["run", "-W", "-W", "a.lua"]),
            Ok(run_script(
                vec![Step::Warnings, Step::Warnings],
                &["run", "-W", "-W"],
                "a.lua",
                &[]
            ))
        );
    }

    #[test]
    fn reads_the_argument_after_a_double_dash_as_the_script() {
        assert_eq!(
            parse_args(&["run", "--", "-W"]),
            Ok(run_script(vec![], &["run", "--"], "-W", &[]))
        );
        assert_eq!(
            parse_args(&["run", "-W", "--", "--", "x"]),
            Ok(run_script(
                vec![Step::Warnings],
                &["run", "-W", "--"],
                "--",
                &["x"]
            ))
        );
    }

    #[test]
    fn reads_a_lone_dash_as_a_script() {
        assert_eq!(
            parse_args(&["run", "-"]),
            Ok(run_script(vec![], &["run"], "-", &[]))
        );
    }

    #[test]
    fn reads_e_l_and_w_in_the_order_given() {
        assert_eq!(
            parse_args(&[
                "run", "-e", "x = 1", "-l", "m", "-W", "-l", "g=m-1", "a.lua", "b"
            ]),
            Ok(run_script(
                vec![
                    execute("x = 1"),
                    require("m"),
                    Step::Warnings,
                    require("g=m-1")
                ],
                &["run", "-e", "x = 1", "-l", "m", "-W", "-l", "g=m-1"],
                "a.lua",
                &["b"]
            ))
        );
    }

    #[test]
    fn reads_the_argument_of_e_and_l_from_the_option_itself() {
        assert_eq!(
            parse_args(&["run", "-eprint(1)", "-lm", "-e-1", "-l=", "a.lua"]),
            Ok(run_script(
                vec![
                    execute("print(1)"),
                    require("m"),
                    execute("-1"),
                    require("=")
                ],
                &["run", "-eprint(1)", "-lm", "-e-1", "-l="],
                "a.lua",
                &[]
            ))
        );
    }

    #[test]
    fn reads_an_empty_argument_of_e_or_l() {
        assert_eq!(
            parse_args(&["run", "-e", "", "-l", "", "a.lua"]),
            Ok(run_script(
                vec![execute(""), require("")],
                &["run", "-e", "", "-l", ""],
                "a.lua",
                &[]
            ))
        );
    }

    #[test]
    fn rejects_e_or_l_without_an_argument_or_before_an_option() {
        for (args, option) in [
            (&["run", "-e"][..], "-e"),
            (&["run", "-l"], "-l"),
            (&["run", "-e", "-W", "a.lua"], "-e"),
            (&["run", "-l", "-", "a.lua"], "-l"),
            (&["run", "-W", "-l", "--", "a.lua"], "-l"),
        ] {
            assert_eq!(
                parse_args(args),
                Err(Usage::MissingArgument(option)),
                "{args:?}"
            );
        }
    }

    fn without_a_script(steps: Vec<Step>, before: &[&str]) -> Result<Command, Usage> {
        Ok(Command::Run(Script {
            steps,
            trust: Trust::Trusted,
            before: os_strings(before),
            path: None,
            args: vec![],
        }))
    }

    #[test]
    fn runs_e_without_a_script_with_every_argument_before_it() {
        assert_eq!(
            parse_args(&["run", "-e", "print(1)"]),
            without_a_script(vec![execute("print(1)")], &["run", "-e", "print(1)"])
        );
        assert_eq!(
            parse_args(&["run", "-W", "-eprint(1)", "--"]),
            without_a_script(
                vec![Step::Warnings, execute("print(1)")],
                &["run", "-W", "-eprint(1)", "--"]
            )
        );
    }

    #[test]
    fn reads_sandbox_before_the_script() {
        assert_eq!(
            parse_args(&["run", "--sandbox", "-W", "--sandbox", "a.lua", "b"]),
            Ok(Command::Run(Script {
                steps: vec![Step::Warnings],
                trust: Trust::Sandboxed,
                before: os_strings(&["run", "--sandbox", "-W", "--sandbox"]),
                path: Some(PathBuf::from("a.lua")),
                args: os_strings(&["b"]),
            }))
        );
    }

    #[test]
    fn reads_help_among_the_options_of_run() {
        for args in [
            &["run", "--help"][..],
            &["run", "-W", "-h", "a.lua"],
            &["run", "-e", "x", "--sandbox", "--help"],
        ] {
            assert_eq!(parse_args(args), Ok(Command::Help), "{args:?}");
        }
    }

    #[test]
    fn rejects_run_without_a_script() {
        assert_eq!(parse_args(&["run"]), Err(Usage::NoScript));
        assert_eq!(parse_args(&["run", "-W"]), Err(Usage::NoScript));
        assert_eq!(parse_args(&["run", "--"]), Err(Usage::NoScript));
        assert_eq!(
            parse_args(&["run", "-l", "m", "--sandbox"]),
            Err(Usage::NoScript)
        );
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
            (
                Usage::MissingArgument("-e"),
                "option '-e' needs an argument",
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
                steps: vec![],
                trust: Trust::Trusted,
                before: vec![OsString::from("run")],
                path: Some(PathBuf::from(name.clone())),
                args: vec![name.clone()],
            }))
        );
        let code = OsString::from_vec(b"-ex = '\xff'".to_vec());
        let module = OsString::from_vec(b"caf\xe9".to_vec());
        let args = [
            OsString::from("run"),
            code.clone(),
            OsString::from("-l"),
            module.clone(),
        ];
        assert_eq!(
            parse(&args),
            Ok(Command::Run(Script {
                steps: vec![
                    Step::Execute(b"x = '\xff'".to_vec()),
                    Step::Require(b"caf\xe9".to_vec()),
                ],
                trust: Trust::Trusted,
                before: args.to_vec(),
                path: None,
                args: vec![],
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
