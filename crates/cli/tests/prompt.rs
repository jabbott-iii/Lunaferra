//! Runs `lunaferra` without a command the way a user would, with its standard input piped: as the
//! interactive prompt with `-i`, and otherwise as a script read from standard input. Each test
//! checks what the binary printed, what it wrote to standard error, and the status it exited with.
//!
//! A test can't give the binary a terminal as its standard input, so the choice to start the
//! prompt on a terminal without `-i` is tested in `src/prompt.rs`.
//!
//! Every test starts its processes, and closes the reading end of a pipe, under one lock,
//! [`SPAWNING`], as `tests/cli.rs` explains.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("prompt")
        .join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the folder of an earlier run can be removed");
    }
    fs::create_dir_all(&folder).expect("the test's folder can be made");
    folder
}

/// Held while a test starts a process, and while a test makes a pipe and closes its reading end,
/// so that no child process holds a copy of a pipe that another test has closed.
static SPAWNING: Mutex<()> = Mutex::new(());

/// Takes [`SPAWNING`]. It guards no data, so a test that panicked while holding it left nothing
/// broken, and its poisoning is ignored.
fn lock_spawning() -> MutexGuard<'static, ()> {
    SPAWNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A command that runs the binary with `args` in `folder`, with its standard input piped, and
/// without the `LUNAFERRA_INIT` of the environment the tests run in.
fn lunaferra(folder: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunaferra"));
    command
        .args(args)
        .current_dir(folder)
        .env_remove("RUST_BACKTRACE")
        .env_remove("LUNAFERRA_INIT")
        .stdin(Stdio::piped());
    command
}

/// Runs `command` with `input` as its standard input, and returns what it printed and its status.
///
/// A thread of its own writes the input, so that a large one can't fill the pipe while the binary
/// waits for its output to be read.
fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut child = {
        let _spawning = lock_spawning();
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs")
    };
    let mut stdin = child.stdin.take().expect("the input is piped");
    let input = input.to_vec();
    let writer = thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().expect("the binary runs");
    writer
        .join()
        .expect("the writer doesn't panic")
        .expect("the input can be written");
    output
}

/// Runs `command` with `input` already in the pipe of its standard input, and returns what it
/// printed and its status. It is for a binary that may end before it reads its input, which
/// [`run`]'s writer would find closed, so `input` must be short enough for the pipe to hold all of
/// it.
fn run_unread(command: &mut Command, input: &[u8]) -> Output {
    let child = {
        let _spawning = lock_spawning();
        let (reader, mut writer) = io::pipe().expect("a pipe can be made");
        writer.write_all(input).expect("the pipe holds the input");
        drop(writer);
        command
            .stdin(reader)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs")
    };
    child.wait_with_output().expect("the binary runs")
}

/// Runs the binary with `args` in a folder of the test's own, `name`, with `input` as its standard
/// input, and returns what it printed and its status.
fn run_in(name: &str, args: &[&str], input: &[u8]) -> Output {
    run(&mut lunaferra(&folder(name), args), input)
}

/// What the prompt writes to standard error before its first prompt: the binary's version.
const BANNER: &str = concat!("Lunaferra ", env!("CARGO_PKG_VERSION"), "\n");

/// What the prompt writes to standard error: the banner, then `errors`.
fn at_prompt(errors: &str) -> String {
    format!("{BANNER}{errors}")
}

/// What the binary printed, what it wrote to standard error, and its status.
fn ended(output: &Output) -> (&str, &str, Option<i32>) {
    (
        std::str::from_utf8(&output.stdout).expect("the output is UTF-8"),
        std::str::from_utf8(&output.stderr).expect("the errors are UTF-8"),
        output.status.code(),
    )
}

#[test]
fn keeps_a_name_one_line_assigns_for_the_next_with_i() {
    let output = run_in("assign", &["-i"], b"x = 1\nx + 1\n");
    assert_eq!(
        ended(&output),
        ("2\n", at_prompt(">>> >>> >>> \n").as_str(), Some(0))
    );
}

#[test]
fn continues_a_line_that_ends_inside_a_function_body_after_the_second_prompt() {
    let output = run_in(
        "continue",
        &["-i"],
        b"function double(n)\n  return n * 2\nend\ndouble(21)\n",
    );
    assert_eq!(
        ended(&output),
        (
            "42\n",
            at_prompt(">>> ... ... >>> >>> \n").as_str(),
            Some(0)
        )
    );
}

#[test]
fn runs_piped_input_as_a_script_without_a_prompt() {
    let output = run_in("piped", &[], b"x = 1\nprint(x + 1)\n");
    assert_eq!(ended(&output), ("2\n", "", Some(0)));
}

#[test]
fn runs_no_input_as_an_empty_script() {
    let output = run_in("empty", &[], b"");
    assert_eq!(ended(&output), ("", "", Some(0)));
}

#[test]
fn ends_the_prompt_at_once_on_no_input() {
    let output = run_in("empty-prompt", &["-i"], b"");
    assert_eq!(ended(&output), ("", at_prompt(">>> \n").as_str(), Some(0)));
}

#[test]
fn shows_an_error_in_piped_input_at_its_line_of_stdin() {
    let output = run_in("piped-error", &[], b"print(1)\nlocal t = nil\nprint(t.x)\n");
    assert_eq!(
        ended(&output),
        (
            "1\n",
            "lunaferra: stdin:3: attempt to index a nil value (local 't')\n\
             \x20--> stdin:3:7\n\
             3 | print(t.x)\n\
             \x20 |       ^^^\n",
            Some(1)
        )
    );
}

#[test]
fn reports_a_syntax_error_in_piped_input() {
    let output = run_in("piped-syntax", &[], b"print(1)\nx = = 1\n");
    assert_eq!(
        ended(&output),
        (
            "",
            "lunaferra: stdin:2: unexpected symbol near '='\n",
            Some(1)
        )
    );
}

#[test]
fn skips_a_first_line_that_starts_with_a_hash_in_piped_input() {
    let output = run_in(
        "piped-hash",
        &[],
        b"#!/usr/bin/env lunaferra\nprint('ran')\n",
    );
    assert_eq!(ended(&output), ("ran\n", "", Some(0)));
}

#[test]
fn runs_a_piped_precompiled_chunk_and_refuses_one_with_sandbox() {
    let folder = folder("piped-binary");
    let dump = run(
        &mut lunaferra(&folder, &[]),
        b"io.write(string.dump(load('print(\\'compiled\\')')))\n",
    );
    assert_eq!(ended(&dump).2, Some(0));
    let output = run(&mut lunaferra(&folder, &[]), &dump.stdout);
    assert_eq!(ended(&output), ("compiled\n", "", Some(0)));
    let output = run(&mut lunaferra(&folder, &["--sandbox"]), &dump.stdout);
    assert_eq!(
        ended(&output),
        (
            "",
            "lunaferra: attempt to load a binary chunk (mode is 't')\n",
            Some(1)
        )
    );
}

#[test]
fn gives_the_prompt_only_the_safe_libraries_with_sandbox() {
    let output = run_in(
        "sandbox",
        &["-i", "--sandbox"],
        b"io\nstring.upper('safe')\n",
    );
    assert_eq!(
        ended(&output),
        (
            "nil\n\"SAFE\"\n",
            at_prompt(">>> >>> >>> \n").as_str(),
            Some(0)
        )
    );
}

#[test]
fn goes_on_after_an_error_at_the_prompt() {
    let output = run_in("error", &["-i"], b"error('boom')\n'after'\n");
    assert_eq!(
        ended(&output),
        (
            "\"after\"\n",
            at_prompt(">>> <stdin-1>:1: boom\n>>> >>> \n").as_str(),
            Some(0)
        )
    );
}

#[test]
fn exits_with_the_status_that_os_exit_gives_at_the_prompt() {
    let output = run_in(
        "exit",
        &["-i"],
        b"print('before')\nos.exit(3)\nprint('after')\n",
    );
    assert_eq!(
        ended(&output),
        ("before\n", at_prompt(">>> >>> ").as_str(), Some(3))
    );
}

#[test]
fn exits_with_the_status_that_os_exit_gives_in_piped_input() {
    let output = run_in(
        "piped-exit",
        &[],
        b"print('before')\nos.exit(4)\nprint('after')\n",
    );
    assert_eq!(ended(&output), ("before\n", "", Some(4)));
}

#[test]
fn runs_lunaferra_init_before_the_prompt_and_the_piped_input() {
    for (args, errors) in [
        (&["-i"][..], at_prompt(">>> >>> \n")),
        (&[][..], String::new()),
    ] {
        let output = run(
            lunaferra(&folder("init"), args).env("LUNAFERRA_INIT", "global x = 41"),
            b"print(x + 1)\n",
        );
        assert_eq!(
            ended(&output),
            ("42\n", errors.as_str(), Some(0)),
            "{args:?}"
        );
    }
}

#[test]
fn stops_before_the_prompt_when_lunaferra_init_fails() {
    let output = run_unread(
        lunaferra(&folder("init-error"), &["-i"]).env("LUNAFERRA_INIT", "error('bad')"),
        b"print('never')\n",
    );
    assert_eq!(
        ended(&output),
        ("", "lunaferra: LUNAFERRA_INIT:1: bad\n", Some(1))
    );
}

#[test]
fn gives_the_prompt_and_piped_input_the_program_s_name_in_arg() {
    let program = env!("CARGO_BIN_EXE_lunaferra");
    let code = b"print(arg[-1], arg[0], arg[1], arg[2], select('#', ...))\n";
    let output = run_in("arg-prompt", &["-i"], code);
    assert_eq!(
        ended(&output),
        (
            format!("nil\t{program}\t-i\tnil\t0\n").as_str(),
            at_prompt(">>> >>> \n").as_str(),
            Some(0)
        )
    );
    let output = run_in("arg-piped", &["--sandbox"], code);
    assert_eq!(
        ended(&output),
        (
            format!("nil\t{program}\t--sandbox\tnil\t0\n").as_str(),
            "",
            Some(0)
        )
    );
}

#[test]
fn lets_a_chunk_at_the_prompt_read_the_lines_after_it() {
    let output = run_in("read", &["-i"], b"line = io.read()\nnext line\nline\n");
    assert_eq!(
        ended(&output),
        (
            "\"next line\"\n",
            at_prompt(">>> >>> >>> \n").as_str(),
            Some(0)
        )
    );
}

#[test]
fn runs_piped_input_of_16_mb_and_refuses_input_a_byte_longer() {
    let limit = 16 * 1024 * 1024;
    let mut input = b"print('ran')\n".to_vec();
    input.resize(limit, b' ');
    let output = run_in("piped-limit", &[], &input);
    assert_eq!(ended(&output), ("ran\n", "", Some(0)));
    input.push(b' ');
    let output = run_in("piped-past-limit", &[], &input);
    assert_eq!(
        ended(&output),
        (
            "",
            "lunaferra: cannot read standard input: the input is longer than the limit of \
             16777216 bytes\n",
            Some(2)
        )
    );
}

#[test]
fn runs_a_chunk_of_16_mb_at_the_prompt_and_refuses_one_a_byte_longer() {
    let limit = 16 * 1024 * 1024;
    let mut line = b"print('ran')".to_vec();
    line.resize(limit, b' ');
    let mut input = line.clone();
    input.push(b'\n');
    let output = run_in("prompt-limit", &["-i", "--sandbox"], &input);
    assert_eq!(
        ended(&output),
        ("ran\n", at_prompt(">>> >>> \n").as_str(), Some(0))
    );
    line.push(b' ');
    line.push(b'\n');
    let output = run_in("prompt-past-limit", &["-i"], &line);
    assert_eq!(
        ended(&output),
        (
            "",
            at_prompt(
                ">>> lunaferra: cannot read standard input: the input is longer than the limit \
                 of 16777216 bytes\n"
            )
            .as_str(),
            Some(2)
        )
    );
}

#[cfg(unix)]
#[test]
fn reports_standard_input_that_cannot_be_read() {
    // A folder opens on Unix, but reading it fails.
    let folder = folder("unreadable");
    let read_error = fs::File::open(&folder)
        .and_then(|mut file| io::Read::read_to_end(&mut file, &mut Vec::new()))
        .expect_err("a folder can't be read");
    for (args, prompt) in [(&["-i"][..], at_prompt(">>> ")), (&[][..], String::new())] {
        let mut command = lunaferra(&folder, args);
        let stdin = fs::File::open(&folder).expect("the folder opens");
        let output = {
            let _spawning = lock_spawning();
            command
                .stdin(stdin)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("the binary runs")
        }
        .wait_with_output()
        .expect("the binary runs");
        assert_eq!(
            ended(&output),
            (
                "",
                format!("{prompt}lunaferra: cannot read standard input: {read_error}\n").as_str(),
                Some(2)
            ),
            "{args:?}"
        );
    }
}

#[test]
fn stops_with_status_2_when_a_script_on_standard_input_cannot_write() {
    let (child, closed) = {
        let _spawning = lock_spawning();
        let (input, mut script) = io::pipe().expect("a pipe can be made");
        script
            .write_all(b"while true do print('y') end\n")
            .expect("the pipe holds the script");
        drop(script);
        let (reader, writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        let child = lunaferra(&folder("closed-output-script"), &[])
            .stdin(input)
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs");
        // The error that a write to a pipe whose reading end is closed gives on this system.
        let (reader, mut writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        let closed = writer
            .write_all(b"x")
            .expect_err("a write to a closed pipe fails");
        (child, closed)
    };
    let output = child.wait_with_output().expect("the binary runs");
    assert_eq!(
        ended(&output),
        (
            "",
            format!("lunaferra: cannot write the output: {closed}\n").as_str(),
            Some(2)
        )
    );
}

#[test]
fn stops_with_status_2_when_the_prompt_cannot_write_a_value() {
    let (mut child, closed) = {
        let _spawning = lock_spawning();
        let (reader, writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        let child = lunaferra(&folder("closed-output"), &["-i"])
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs");
        // The error that a write to a pipe whose reading end is closed gives on this system.
        let (reader, mut writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        let closed = writer
            .write_all(b"x")
            .expect_err("a write to a closed pipe fails");
        (child, closed)
    };
    child
        .stdin
        .take()
        .expect("the input is piped")
        .write_all(b"1\n")
        .expect("the input can be written");
    let output = child.wait_with_output().expect("the binary runs");
    assert_eq!(
        ended(&output),
        (
            "",
            at_prompt(&format!(
                ">>> lunaferra: cannot write the output: {closed}\n"
            ))
            .as_str(),
            Some(2)
        )
    );
}
