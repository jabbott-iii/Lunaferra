//! Runs `lunaferra run` the way a user would, on real scripts, and checks what it prints, what it
//! writes to standard error, and the status it exits with: 0 for a script that ran to its end, 1
//! for one that didn't compile or raised an error, and 2 for a script it can't read or output it
//! can't write.
//!
//! The binary pass of the conformance runner is here too: every script in `tests/conformance/`
//! runs through the binary and must print what PUC-Rio Lua 5.5.1 printed for its twin, as
//! `docs/04-quality.md` describes. The runner itself, `crates/lunaferra/tests/conformance.rs`,
//! runs the scripts through the embedding API.
//!
//! Every test starts its processes, and closes the reading end of a pipe, under one lock,
//! [`SPAWNING`], as `tests/cli.rs` explains.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("run")
        .join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the folder of an earlier run can be removed");
    }
    fs::create_dir_all(&folder).expect("the test's folder can be made");
    folder
}

/// Writes `contents` to `script.lua` in a folder of the test's own, `name`, and returns the
/// folder.
fn script(name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let folder = folder(name);
    fs::write(folder.join("script.lua"), contents).expect("the script can be written");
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

/// A command that runs the binary with `args` in `folder`, with no input.
fn lunaferra(folder: &Path, args: &[&OsStr]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunaferra"));
    command
        .args(args)
        .current_dir(folder)
        .env_remove("RUST_BACKTRACE")
        .stdin(Stdio::null());
    command
}

/// Starts `command` while no other test starts a process or closes a pipe.
fn spawn(command: &mut Command) -> Child {
    let _spawning = lock_spawning();
    command.spawn().expect("the binary runs")
}

/// Runs `lunaferra run` with `args` in `folder`, and returns what it printed and its status.
fn run_in(folder: &Path, args: &[&str]) -> Output {
    let mut args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    args.insert(0, OsStr::new("run"));
    spawn(
        lunaferra(folder, &args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .wait_with_output()
    .expect("the binary runs")
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("the output is UTF-8")
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).expect("the errors are UTF-8")
}

/// The error that reading the file at `path` to its end gives on this system.
fn read_error(path: &Path) -> io::Error {
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut Vec::new()))
        .expect_err("the file can't be read")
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

/// The repository's `tests/conformance` folder.
fn conformance_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance")
}

#[test]
fn every_conformance_script_prints_what_puc_rio_printed_for_its_twin() {
    // The binary pass of the conformance runner: each script runs from its folder under its file
    // name alone, as `cargo xtask record` runs each twin, so messages name the same chunk.
    let folder = conformance_folder();
    let mut names: Vec<String> = fs::read_dir(&folder)
        .expect("the folder can be read")
        .map(|entry| entry.expect("the entry can be read").path())
        .filter(|path| path.extension() == Some(OsStr::new("lua")))
        .map(|path| {
            path.file_name()
                .expect("a script has a name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names.len(), 12);
    let failures: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let expected = fs::read(folder.join("reference").join(name).with_extension("out"))
                .expect("the twin's output can be read");
            let output = run_in(&folder, &[name]);
            let ran = (output.stdout, output.stderr, output.status.code());
            (ran != (expected, Vec::new(), Some(0))).then(|| {
                format!(
                    "{name}: exited with {:?}, with these errors:\n{}",
                    ran.2,
                    String::from_utf8_lossy(&ran.1)
                )
            })
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} scripts failed:\n{}",
        failures.len(),
        names.len(),
        failures.join("\n")
    );
}

#[test]
fn sets_arg_as_lua_sets_it() {
    let folder = script(
        "arg",
        "for i = -4, #arg do print(i, arg[i]) end\nprint(#arg)\n",
    );
    let output = run_in(&folder, &["-W", "--", "script.lua", "a", "--help", ""]);
    assert_eq!(
        stdout(&output),
        format!(
            "-4\t{}\n-3\trun\n-2\t-W\n-1\t--\n0\tscript.lua\n1\ta\n2\t--help\n3\t\n4\n",
            env!("CARGO_BIN_EXE_lunaferra")
        )
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn gives_the_script_the_arguments_after_it_as_varargs() {
    let folder = script("varargs", "print(select('#', ...), ...)\n");
    let output = run_in(&folder, &["script.lua", "one", "2", "-W"]);
    assert_eq!(stdout(&output), "3\tone\t2\t-W\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "0\n");
    assert_eq!(output.status.code(), Some(0));
}

#[cfg(unix)]
#[test]
fn passes_arguments_that_are_not_utf8_as_their_bytes() {
    use std::os::unix::ffi::OsStrExt;

    let folder = script("bytes", "print(arg[1], ...)\n");
    let byte = OsStr::from_bytes(b"caf\xe9");
    let output = spawn(
        lunaferra(
            &folder,
            &[OsStr::new("run"), OsStr::new("script.lua"), byte],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped()),
    )
    .wait_with_output()
    .expect("the binary runs");
    assert_eq!(output.stdout, b"caf\xe9\tcaf\xe9\n");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn names_the_script_as_the_command_line_does() {
    let folder = script("name", "error('stop')\n");
    fs::create_dir(folder.join("inner")).expect("the folder can be made");
    fs::rename(folder.join("script.lua"), folder.join("inner/script.lua"))
        .expect("the script can be moved");
    let output = run_in(&folder, &["inner/script.lua"]);
    assert_eq!(stderr(&output), "lunaferra: inner/script.lua:1: stop\n");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn skips_a_first_line_that_starts_with_a_hash_and_keeps_line_numbers() {
    let folder = script(
        "hash-line",
        "#!/usr/bin/env lunaferra run\nprint('ran')\nerror('on line 3')\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "ran\n");
    assert_eq!(stderr(&output), "lunaferra: script.lua:3: on line 3\n");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn skips_a_byte_order_mark() {
    let folder = script("mark", b"\xEF\xBB\xBFprint('ran')\nerror('on line 2')\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "ran\n");
    assert_eq!(stderr(&output), "lunaferra: script.lua:2: on line 2\n");
    let folder = script(
        "mark-and-hash-line",
        b"\xEF\xBB\xBF# a comment\nerror('two')\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stderr(&output), "lunaferra: script.lua:2: two\n");
}

#[test]
fn reads_a_hash_after_the_first_byte_as_code() {
    let folder = script("hash-later", " # x\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:1: unexpected symbol near '#'\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn prints_a_runtime_error_after_the_output_and_exits_with_status_1() {
    let folder = script(
        "runtime-error",
        "print('before')\nlocal t = nil\nprint(t.x)\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "before\n");
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:3: attempt to index a nil value (local 't')\n \
         --> script.lua:3:7\n\
         3 | print(t.x)\n  \
           |       ^^^\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn points_at_a_misspelled_name_with_carets_and_a_hint() {
    let folder = script("misspelled", "print('before')\npirnt(\"hi\")\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "before\n");
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:2: attempt to call a nil value (global 'pirnt')\n \
         --> script.lua:2:1\n\
         2 | pirnt(\"hi\")\n  \
           | ^^^^^\n  \
           = hint: did you mean `print`?\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn points_at_an_operand_on_a_line_after_the_message_s() {
    // The message names the line of the instruction that raised the error, and the place names
    // the line of the operand the error is about.
    let folder = script("operand-line", "local a = 1\nlocal x = a +\n    bb\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:2: attempt to perform arithmetic on a nil value (global 'bb')\n \
         --> script.lua:3:5\n\
         3 |     bb\n  \
           |     ^^\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn shows_the_hint_of_an_error_in_a_loaded_chunk_without_a_source_line() {
    // The loaded chunk's source isn't the script's, so the script's line would be the wrong one.
    let folder = script("loaded-chunk", "print('before')\nload('pirnt(1)')()\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: [string \"pirnt(1)\"]:1: attempt to call a nil value (global 'pirnt')\n  \
         = hint: did you mean `print`?\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn counts_lines_and_columns_of_the_code_after_a_mark_and_a_first_line() {
    // The `\r` in the first line ends no line, as in `lua`, and a byte order mark takes no column.
    let folder = script(
        "mark-hash-line-place",
        b"\xEF\xBB\xBF#!/usr/bin/env lunaferra\r\n\tlocal l = [1, 2]\n\treturn l[5]\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:3: list index out of range\n \
         --> script.lua:3:9\n\
         3 | \treturn l[5]\n  \
           | \t       ^^^^\n  \
           = hint: the list has 2 elements, at indexes -2 to 1\n"
    );
    let folder = script("mark-place", b"\xEF\xBB\xBFpirnt(1)\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:1: attempt to call a nil value (global 'pirnt')\n \
         --> script.lua:1:1\n\
         1 | pirnt(1)\n  \
           | ^^^^^\n  \
           = hint: did you mean `print`?\n"
    );
}

#[test]
fn names_a_long_path_whole_in_the_place_where_the_message_cuts_it() {
    // A message keeps the last 56 bytes of a long name after `...`, as `lua` does, but the place
    // names the script as the command line does.
    let inner = "a-folder-whose-name-is-long-enough-to-be-cut-from-the-message";
    let folder = script("long-path", "pirnt(1)\n");
    fs::create_dir(folder.join(inner)).expect("the folder can be made");
    let path = format!("{inner}/script.lua");
    fs::rename(folder.join("script.lua"), folder.join(&path)).expect("the script can be moved");
    let output = run_in(&folder, &[&path]);
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: ...{}:1: attempt to call a nil value (global 'pirnt')\n \
             --> {path}:1:1\n\
             1 | pirnt(1)\n  \
               | ^^^^^\n  \
               = hint: did you mean `print`?\n",
            &path[path.len() - 56..]
        )
    );
}

#[test]
fn escapes_and_cuts_a_hostile_source_line_in_a_runtime_error() {
    // The script's line holds an escape sequence that would clear a terminal, and is 20,000 bytes
    // long, so its error's text stays short and shows the sequence as an escape.
    let mut source = b"x = nil + \"\x1b[2J\" + ".to_vec();
    source.extend_from_slice(&b"1 + ".repeat(5_000));
    source.extend_from_slice(b"1\n");
    let folder = script("hostile-line", &source);
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: script.lua:1: attempt to add a 'nil' with a 'string'\n \
             --> script.lua:1:5\n\
             1 | x = nil + \"\\u{{1b}}[2J\" + {}...\n  \
               |     ^^^^^^^^^^^^^^^^^\n",
            &"1 + ".repeat(21)[..81]
        )
    );
}

#[test]
fn prints_an_error_value_as_lua_writes_it() {
    let folder = script("error-value", "error({})\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        stderr(&output),
        "lunaferra: (error object is a table value)\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn prints_a_syntax_error_and_exits_with_status_1() {
    let folder = script("syntax-error", "print('never')\nx = = 1\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        "lunaferra: script.lua:2: unexpected symbol near '='\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn runs_the_finalizers_still_waiting_when_the_script_ends() {
    let folder = script(
        "finalizers",
        "global kept = setmetatable({}, {__gc = function() print('finalized') end})\n\
         print('ended')\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "ended\nfinalized\n");
    assert_eq!(output.status.code(), Some(0));
}

/// A script that warns, turns warnings off and on, and raises an error in a finalizer.
const WARNINGS: &str = "\
warn('first')
warn('@off')
warn('hidden')
warn('@on')
warn('@other')
warn('second', ' part')
local t = setmetatable({}, {__gc = function() error('in gc', 0) end})
t = nil
print('done')
";

#[test]
fn starts_with_warnings_off_as_lua_does() {
    let folder = script("warnings-off", "warn('hidden')\nprint('done')\n");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "done\n");
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn writes_warnings_to_standard_error_once_they_are_on() {
    let folder = script("warnings", WARNINGS);
    let expected = "Lua warning: second part\nLua warning: error in __gc (in gc)\n";
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "done\n");
    assert_eq!(stderr(&output), expected);
    let output = run_in(&folder, &["-W", "script.lua"]);
    assert_eq!(stdout(&output), "done\n");
    assert_eq!(stderr(&output), format!("Lua warning: first\n{expected}"));
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn exits_with_status_2_for_a_script_that_does_not_exist() {
    let folder = folder("missing");
    let output = run_in(&folder, &["missing.lua"]);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read 'missing.lua': {}\n",
            read_error(&folder.join("missing.lua"))
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn exits_with_status_2_for_a_folder() {
    let folder = folder("a-folder");
    fs::create_dir(folder.join("inner")).expect("the folder can be made");
    let output = run_in(&folder, &["inner"]);
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read 'inner': {}\n",
            read_error(&folder.join("inner"))
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn runs_a_script_of_16_mb_and_refuses_one_a_byte_longer() {
    let limit = 16 * 1024 * 1024;
    let code = b"print('ran')\n";
    let mut source = code.to_vec();
    source.resize(limit, b' ');
    let folder = script("limit", &source);
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "ran\n");
    assert_eq!(output.status.code(), Some(0));
    source.push(b' ');
    let folder = script("past-limit", &source);
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        "lunaferra: cannot read 'script.lua': the file is longer than the limit of 16777216 \
         bytes\n"
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn shows_each_line_as_the_script_prints_it() {
    // The script prints a line, then counts for about 10 s in a debug build before it prints the
    // next. The first line arrives alone, while the script still counts, only if the binary writes
    // each line as `print` ends it, as `lua` does; output held until the end arrives all at once.
    let folder = script(
        "line-at-a-time",
        "print('first')\nfor i = 0, 20000000 do end\nprint('last')\n",
    );
    let mut child = spawn(
        lunaferra(&folder, &[OsStr::new("run"), OsStr::new("script.lua")])
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    );
    let mut reader = BufReader::new(child.stdout.take().expect("the output is piped"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("the output can be read");
    let arrived_with_it = String::from_utf8_lossy(reader.buffer()).into_owned();
    let running = child
        .try_wait()
        .expect("the child can be checked")
        .is_none();
    child.kill().expect("the child can be stopped");
    child.wait().expect("the child stops");
    assert_eq!(
        (line.as_str(), arrived_with_it.as_str(), running),
        ("first\n", "", true)
    );
}

#[test]
fn stops_with_status_2_when_the_output_cannot_be_written() {
    // The script would print forever, so it must stop once its output has no reader, as `lua`
    // stops when `SIGPIPE` ends it.
    let folder = script("closed-output", "while true do print('y') end\n");
    let child = {
        let _spawning = lock_spawning();
        let (reader, writer) = io::pipe().expect("a pipe can be made");
        drop(reader);
        lunaferra(&folder, &[OsStr::new("run"), OsStr::new("script.lua")])
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs")
    };
    let output = child.wait_with_output().expect("the binary runs");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot write the output: {}\n",
            closed_pipe_error()
        )
    );
    assert_eq!(output.status.code(), Some(2));
}
