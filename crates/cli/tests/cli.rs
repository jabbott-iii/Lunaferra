//! Runs the `lunaferra` binary the way a user would, and checks how it reads its command line:
//! the help, each usage error, a closed standard output, and that no argument list makes it
//! panic. `tests/parse.rs` and `tests/run.rs` check the `parse` and `run` commands themselves.
//!
//! Every test starts its processes, and closes the reading end of a pipe, under one lock,
//! [`SPAWNING`], so that a pipe a test closes is closed in every process.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lunaferra_testkit::{Config, Source};

/// The help text the binary prints.
const USAGE: &str = "\
usage: lunaferra [-i] [--sandbox]
       lunaferra run [options] <script> [args...]
       lunaferra parse [--tree] <file>
       lunaferra --help

Without a command, lunaferra starts a prompt when standard input is a terminal,
and otherwise runs standard input as a script.

commands:
  run <script>   run a Lunaferra script, which gets the arguments after it
  parse <file>   report the syntax errors in a Lunaferra file

options:
  -i             without a command, start the prompt whatever standard input is
  -e <code>      with run, run the code first; with -e, the script may be left out
  -l <mod>       with run, set the global mod to require('mod') first
  -l <g>=<mod>   with run, set the global g to require('mod') first
  -W             with run, turn warnings on
  --sandbox      with run or no command, give the code only the safe libraries,
                 under limits
  --tree         with parse, also print the file's lossless syntax tree
  -h, --help     print this help
";

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the folder of an earlier run can be removed");
    }
    fs::create_dir_all(&folder).expect("the test's folder can be made");
    folder
}

/// A command that runs the binary with `args`, without the `LUNAFERRA_INIT` of the environment
/// the tests run in.
fn lunaferra(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunaferra"));
    command
        .args(args)
        .env_remove("RUST_BACKTRACE")
        .env_remove("LUNAFERRA_INIT");
    command
}

/// Held while a test starts a process, and while a test makes a pipe and closes its reading end.
///
/// On Unix, a child process holds a copy of every file descriptor of this process from the moment
/// it is forked until it starts its program, which closes the copies. The tests run on several
/// threads, so without this lock a child that one test is starting could hold the reading end of
/// a pipe that another test has just closed, and a write to that pipe would then succeed instead
/// of failing. `Command::spawn` returns only once the child has started its program, so holding
/// the lock until then is enough.
static SPAWNING: Mutex<()> = Mutex::new(());

/// Takes [`SPAWNING`]. It guards no data, so a test that panicked while holding it left nothing
/// broken, and its poisoning is ignored.
fn lock_spawning() -> MutexGuard<'static, ()> {
    SPAWNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts `command` while no other test starts a process or closes a pipe.
fn spawn(command: &mut Command) -> io::Result<Child> {
    let _spawning = lock_spawning();
    command.spawn()
}

/// Runs `command` as `Command::output` does, with no input and its output and errors captured.
fn output(command: &mut Command) -> io::Result<Output> {
    spawn(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?
    .wait_with_output()
}

fn run(command: &mut Command) -> Output {
    output(command).expect("the binary runs")
}

/// Runs `command` with no input, its errors captured, and its standard output a pipe whose
/// reading end is closed.
fn run_with_closed_output(command: &mut Command) -> Output {
    let child = {
        let _spawning = lock_spawning();
        let (reader, writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        command
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
    };
    child
        .expect("the binary runs")
        .wait_with_output()
        .expect("the binary runs")
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("the output is UTF-8")
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).expect("the errors are UTF-8")
}

/// The error that a write to a pipe whose reading end is closed gives on this system.
fn closed_pipe_error() -> io::Error {
    let mut writer = {
        let _spawning = lock_spawning();
        let (reader, writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        writer
    };
    writer
        .write_all(b"x")
        .expect_err("a write to a closed pipe fails")
}

#[test]
fn runs_empty_standard_input_as_a_script_without_a_command() {
    // The binary's standard input is empty and isn't a terminal, so it runs as a script, which
    // does nothing; `tests/prompt.rs` tests the input that does something.
    let output = run(&mut lunaferra(&[]));
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", "", Some(0))
    );
}

#[test]
fn prints_a_usage_error_and_the_help_for_an_argument_or_unknown_option_without_a_command() {
    for (args, error) in [
        (
            &["-i", "script.lua"][..],
            "unexpected argument 'script.lua': the prompt takes no file",
        ),
        (&["--sandbox", "-W"][..], "unknown option '-W'"),
    ] {
        let output = run(&mut lunaferra(args));
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            (
                "",
                format!("lunaferra: {error}\n\n{USAGE}").as_str(),
                Some(2)
            ),
            "{args:?}"
        );
    }
}

#[test]
fn prints_the_help_with_help() {
    for flag in ["--help", "-h"] {
        let output = run(&mut lunaferra(&[flag]));
        assert_eq!(stdout(&output), USAGE);
        assert_eq!(stderr(&output), "");
        assert_eq!(output.status.code(), Some(0));
    }
}

#[test]
fn prints_the_help_with_help_after_parse() {
    let output = run(&mut lunaferra(&["parse", "missing.lua", "--help"]));
    assert_eq!(stdout(&output), USAGE);
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn prints_the_help_with_help_before_the_script_of_run() {
    let output = run(&mut lunaferra(&["run", "-W", "--help", "missing.lua"]));
    assert_eq!(stdout(&output), USAGE);
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn rejects_an_unknown_command_with_status_2() {
    let output = run(&mut lunaferra(&["start", "script.lua"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: unknown command 'start'\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn rejects_an_unknown_option_with_status_2() {
    let output = run(&mut lunaferra(&["parse", "--json", "script.lua"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: unknown option '--json'\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn rejects_an_unknown_option_of_run_with_status_2() {
    let output = run(&mut lunaferra(&["run", "-w", "script.lua"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: unknown option '-w'\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn rejects_run_without_a_script_with_status_2() {
    let output = run(&mut lunaferra(&["run", "-W", "--"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: no script to run\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn rejects_e_and_l_without_an_argument_with_status_2() {
    for (args, option) in [
        (&["run", "-e"][..], "-e"),
        (&["run", "-e", "-W", "script.lua"], "-e"),
        (&["run", "-l", "--sandbox", "script.lua"], "-l"),
    ] {
        let output = run(&mut lunaferra(args));
        assert_eq!(stdout(&output), "", "{args:?}");
        assert_eq!(
            stderr(&output),
            format!("lunaferra: option '{option}' needs an argument\n\n{USAGE}"),
            "{args:?}"
        );
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn rejects_parse_without_a_file_with_status_2() {
    let output = run(&mut lunaferra(&["parse", "--tree"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: no file to parse\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn rejects_a_second_file_with_status_2() {
    let output = run(&mut lunaferra(&["parse", "a.lua", "b.lua"]));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("lunaferra: unexpected argument 'b.lua': parse reads one file\n\n{USAGE}")
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn reports_with_status_2_that_the_help_could_not_be_written() {
    let output = run_with_closed_output(&mut lunaferra(&["--help"]));
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot write the output: {}\n",
            closed_pipe_error()
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn stops_with_status_2_when_the_tree_cannot_be_written() {
    // The tree of a long file fills the binary's output buffer, so the write fails while the
    // tree is being written, not only when the buffer is flushed at the end.
    let folder = folder("closed-output");
    let path = folder.join("long.lua");
    fs::write(&path, "x = 1\n".repeat(1000)).expect("the file can be written");
    let output = run_with_closed_output(&mut lunaferra(&[
        "parse",
        "--tree",
        path.to_str().expect("UTF-8"),
    ]));
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot write the output: {}\n",
            closed_pipe_error()
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

/// The pieces that the property test builds argument lists from: every command and option, and
/// files of each kind the `parse` and `run` commands meet.
fn pieces(folder: &Path) -> Vec<String> {
    let valid = folder.join("valid.lua");
    let broken = folder.join("broken.lua");
    let raising = folder.join("raising.lua");
    fs::write(&valid, "local x = 1\nprint(x)\nwarn('x')\n").expect("the file can be written");
    fs::write(&broken, "if x\nprint(x ~= 1\n").expect("the file can be written");
    fs::write(&raising, "print(arg[1], ...)\nerror('stop')\n").expect("the file can be written");
    let path = |path: &Path| {
        path.to_str()
            .expect("the test's paths are UTF-8")
            .to_owned()
    };
    vec![
        String::from("parse"),
        String::from("--tree"),
        String::from("--help"),
        String::from("-h"),
        String::from("--"),
        String::from("-"),
        String::from("-x"),
        String::from("--tree=1"),
        String::new(),
        String::from("run"),
        String::from("-W"),
        String::from("-e"),
        String::from("-l"),
        String::from("--sandbox"),
        String::from("-i"),
        path(&valid),
        path(&broken),
        path(&raising),
        path(folder),
        path(&folder.join("missing.lua")),
    ]
}

#[test]
fn exits_with_a_status_from_the_table_for_every_argument_list() {
    // Invariants 1 and 2 of the command-line spec: every command exits with 0, 1, or 2, and no
    // argument list makes the binary panic, which would exit with 101.
    let folder = folder("argument-lists");
    let pieces = pieces(&folder);
    let count = u64::try_from(pieces.len()).expect("the count fits");
    Config::default().assert(
        |source: &mut Source| {
            let len = source.below(6);
            (0..len)
                .map(|_| {
                    let piece = usize::try_from(source.below(count)).expect("the index fits");
                    pieces[piece].clone()
                })
                .collect::<Vec<String>>()
        },
        |args: &Vec<String>| {
            let output = output(
                Command::new(env!("CARGO_BIN_EXE_lunaferra"))
                    .args(args)
                    .env_remove("LUNAFERRA_INIT"),
            )
            .map_err(|error| format!("the binary didn't run: {error}"))?;
            match output.status.code() {
                Some(0..=2) if !stderr(&output).contains("panicked") => Ok(()),
                status => Err(format!(
                    "exited with {status:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                )),
            }
        },
    );
}
