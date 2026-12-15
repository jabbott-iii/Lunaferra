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

/// A command that runs the binary with `args` in `folder`, with no input, and without the
/// `LUNAFERRA_INIT` of the environment the tests run in.
fn lunaferra(folder: &Path, args: &[&OsStr]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunaferra"));
    command
        .args(args)
        .current_dir(folder)
        .env_remove("RUST_BACKTRACE")
        .env_remove("LUNAFERRA_INIT")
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
    run_with_vars(folder, args, &[])
}

/// Runs `lunaferra run` with `args` in `folder`, with the environment variables `vars` set, and
/// returns what it printed and its status.
fn run_with_vars(folder: &Path, args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    args.insert(0, OsStr::new("run"));
    let mut command = lunaferra(folder, &args);
    for (name, value) in vars {
        command.env(name, value);
    }
    spawn(command.stdout(Stdio::piped()).stderr(Stdio::piped()))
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

/// Copies the folder `from`, with every file and folder in it, to `to`.
fn copy_folder(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("the folder can be made");
    for entry in fs::read_dir(from).expect("the folder can be read") {
        let path = entry.expect("the entry can be read").path();
        let target = to.join(path.file_name().expect("an entry has a name"));
        if path.is_dir() {
            copy_folder(&path, &target);
        } else {
            fs::copy(&path, &target).expect("the file can be copied");
        }
    }
}

#[test]
fn every_conformance_script_prints_what_puc_rio_printed_for_its_twin() {
    // The binary pass of the conformance runner: each script runs under its file name alone, as
    // `cargo xtask record` runs each twin, so messages name the same chunk, from a copy in a folder
    // of its own, where the files it makes go, beside a copy of the folder of the modules it
    // requires, which is named after it.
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
    assert_eq!(names.len(), 22);
    let failures: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let expected = fs::read(folder.join("reference").join(name).with_extension("out"))
                .expect("the twin's output can be read");
            let copy = crate::folder(&format!("conformance-{name}"));
            fs::copy(folder.join(name), copy.join(name)).expect("the script can be copied");
            let modules = Path::new(name).with_extension("");
            if folder.join(&modules).is_dir() {
                copy_folder(&folder.join(&modules), &copy.join(&modules));
            }
            let output = run_in(&copy, &[name]);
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
fn runs_a_precompiled_script_with_no_source_line_in_its_errors() {
    // The script writes two precompiled chunks: one named as the command line names it, which
    // fails on its third line, and one after a first line that starts with `#`.
    let folder = script(
        "precompiled",
        "local function save(name, ...) \
           local file = io.open(name, 'wb') file:write(...) file:close() \
         end \
         save('compiled.luac', string.dump(load(\"print('compiled', ...)\\nlocal t = nil\\n\
         print(t.x)\", '@compiled.luac'))) \
         save('hashed.luac', '#!/usr/bin/env lunaferra run\\n', \
           string.dump(load(\"print('hashed', ...)\", '=hashed')))",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stderr(&output), "");
    let output = run_in(&folder, &["compiled.luac", "a", "b"]);
    assert_eq!(stdout(&output), "compiled\ta\tb\n");
    assert_eq!(
        stderr(&output),
        "lunaferra: compiled.luac:3: attempt to index a nil value (local 't')\n"
    );
    assert_eq!(output.status.code(), Some(1));
    let output = run_in(&folder, &["hashed.luac", "c"]);
    assert_eq!(stdout(&output), "hashed\tc\n");
    assert_eq!(output.status.code(), Some(0));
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

#[test]
fn stops_with_status_2_when_a_finalizer_at_the_end_cannot_write() {
    // The script ends, and the finalizers that run as the state is dropped write the first output,
    // whose failure must still end the binary with status 2, and run no other finalizer.
    let folder = script(
        "closed-output-finalizer",
        "kept = setmetatable({}, {__gc = function() print('first') end})\n\
         also = setmetatable({}, {__gc = function() io.stderr:write('second\\n') end})\n",
    );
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

/// Runs `lunaferra run script.lua` in `folder`, with `input` as its standard input and the
/// environment variables `vars` set, and returns what it printed and its status.
fn run_with(folder: &Path, input: &[u8], vars: &[(&str, &Path)]) -> Output {
    let mut command = lunaferra(folder, &[OsStr::new("run"), OsStr::new("script.lua")]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in vars {
        command.env(name, value);
    }
    let mut child = spawn(&mut command);
    child
        .stdin
        .take()
        .expect("the input is piped")
        .write_all(input)
        .expect("the input can be written");
    child.wait_with_output().expect("the binary runs")
}

#[test]
fn exits_with_the_status_that_os_exit_gives() {
    for (call, status) in [
        ("os.exit()", 0),
        ("os.exit(3)", 3),
        ("os.exit(true)", 0),
        ("os.exit(false)", 1),
        ("os.exit(0, true)", 0),
    ] {
        let folder = script("exit", format!("print('before')\n{call}\nprint('after')\n"));
        let output = run_in(&folder, &["script.lua"]);
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            ("before\n", "", Some(status)),
            "{call}"
        );
    }
}

#[test]
fn passes_on_the_low_8_bits_of_the_status_on_every_system() {
    for (call, status) in [("os.exit(256 + 7)", 7), ("os.exit(-1)", 255)] {
        let folder = script("exit-low-bits", format!("{call}\n"));
        let output = run_in(&folder, &["script.lua"]);
        assert_eq!(output.status.code(), Some(status), "{call}");
    }
}

#[test]
fn runs_the_finalizers_at_os_exit_only_when_the_script_asks_to_close_the_state() {
    for (call, printed) in [("os.exit(4, true)", "finalized\n"), ("os.exit(4)", "")] {
        let folder = script(
            "exit-finalizers",
            format!(
                "global kept = setmetatable({{}}, {{__gc = function() print('finalized') end}})\n{call}\n"
            ),
        );
        let output = run_in(&folder, &["script.lua"]);
        assert_eq!(
            (stdout(&output), output.status.code()),
            (printed, Some(4)),
            "{call}"
        );
    }
}

#[test]
fn writes_what_open_files_hold_before_os_exit_ends_the_binary() {
    let folder = script(
        "exit-flush",
        "global f = io.open('kept.txt', 'w')\nf:write('kept')\nos.exit(5)\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(
        fs::read_to_string(folder.join("kept.txt")).expect("the file can be read"),
        "kept"
    );
}

#[test]
fn reads_standard_input_and_writes_standard_output_and_error_in_order() {
    let folder = script(
        "streams",
        "io.write('a')\nprint('b')\nio.stdout:write('c\\n')\n\
         io.stderr:write('to stderr ', 1, '\\n')\n\
         print(io.read('l'))\nprint(io.read('n', 'a'))\n\
         for line in io.lines() do print(line) end\nprint(io.read())\n",
    );
    let output = run_with(&folder, b"line one\n42 rest\n", &[]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "ab\nc\nline one\n42\t rest\n\nnil\n",
            "to stderr 1\n",
            Some(0)
        )
    );
}

#[test]
fn loads_a_chunk_from_standard_input_with_dofile_and_loadfile() {
    let folder = script("stdin-chunk", "print(dofile())\nprint(loadfile()())\n");
    let output = run_with(&folder, b"#!ignored\nreturn 'from stdin', ...\n", &[]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("from stdin\n\n", "", Some(0))
    );
}

#[test]
fn runs_a_script_past_every_default_limit_of_a_state() {
    // 61 strings of 16 MB, one at a time, are 1,023,410,176 work units in one call, past the
    // default limit of 1,000,000,000, and 270 strings of 1 MB at once are past the default memory
    // limit of 256 MB, but `run` makes its state with `Options::trusted()` (ADR-0030, ADR-0075).
    let folder = script(
        "past_default_limits",
        "local piece = string.rep('x', 1 << 16)\n\
         local n = 0\n\
         for _ = 0, 61 do n = n + #string.rep(piece, 1 << 8) end\n\
         local t = {}\n\
         for i = 0, 270 do t[i] = string.rep(piece, 16) end\n\
         print(n, #t, collectgarbage('count') > 256 * 1024)\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("1023410176\t270\ttrue\n", "", Some(0))
    );
}

#[test]
fn reaches_every_file_and_runs_commands() {
    // Each command here means the same to a POSIX shell and to Windows's `cmd.exe`, except that
    // `echo` ends its line with `\n` in the first and `\r\n` in the second, so the script trims it.
    // The script reads that output to its end before it closes the pipe, so `echo` never writes to
    // a closed pipe.
    let outer = folder("unrestricted");
    let folder = outer.join("inner");
    fs::create_dir(&folder).expect("the folder can be made");
    fs::write(
        folder.join("script.lua"),
        "local f = assert(io.open('../outside.txt', 'w'))\nf:write('out')\nf:close()\n\
         print(io.open('../outside.txt'):read('a'))\n\
         print(os.execute('exit 3'))\n\
         print(os.execute('exit 0'))\n\
         print(os.execute())\n\
         print(io.popen('exit 2'):close())\n\
         print(io.popen('exit 0', 'w'):read())\n\
         local p = io.popen('echo piped')\nprint((p:read('a'):gsub('%s+$', '')))\n\
         print(p:close())\n\
         local name = os.tmpname()\nprint(io.type(io.open(name)), os.remove(name))\n\
         local t = io.tmpfile()\nt:write('temporary')\nt:seek('set')\nprint(t:read('a'))\n",
    )
    .expect("the script can be written");
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "out\nnil\texit\t3\ntrue\texit\t0\ntrue\nnil\texit\t2\nnil\tBad file descriptor\t9\n\
             piped\ntrue\texit\t0\nfile\ttrue\ntemporary\n",
            "",
            Some(0)
        )
    );
    assert_eq!(
        fs::read_to_string(outer.join("outside.txt")).expect("the file can be read"),
        "out"
    );
}

/// Windows runs commands with `cmd.exe`, which has no `$$`, no signals, no `cat`, and ends the
/// lines that `echo` writes with `\r\n`, so these commands run on Unix only.
#[cfg(unix)]
#[test]
fn runs_shell_commands_that_signal_write_and_read_pipes() {
    let folder = script(
        "shell-commands",
        "print(os.execute('kill -9 $$'))\n\
         print(io.popen('echo piped'):read('a'))\n\
         local p = io.popen('cat > written.txt', 'w')\np:write('to the pipe')\nprint(p:close())\n\
         print(io.open('written.txt'):read('a'))\n\
         print(io.popen('true', 'w'):read())\n",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "nil\tsignal\t9\npiped\n\ntrue\texit\t0\nto the pipe\nnil\tBad file descriptor\t9\n",
            "",
            Some(0)
        )
    );
}

#[cfg(any(unix, windows))]
#[test]
fn reports_a_missing_folder_for_temporary_files_and_a_command_too_long_to_start() {
    // A command of 2,000,000 bytes is too long to start on Linux, which allows 128 KiB in one
    // argument, on macOS, which allows 1 MiB in all of them together, and on Windows, which allows
    // 32,767 characters in a command line. Windows's error 206 for it reads as glibc's
    // `ENAMETOOLONG`, as Rust gives it the kind of a name too long.
    let folder = script(
        "no-temporary-folder",
        "print(io.tmpfile())\nprint(pcall(os.tmpname))\n\
         print(os.execute(string.rep('x', 2000000)))\n\
         print(select(2, io.popen(string.rep('x', 2000000))))\n",
    );
    let missing = folder.join("missing");
    // Unix finds the folder for temporary files in `TMPDIR`, and Windows in `TMP`, then `TEMP`.
    #[cfg(unix)]
    let (vars, too_long) = (
        [("TMPDIR", missing.as_path())],
        "Argument list too long\t7\n7\n",
    );
    #[cfg(windows)]
    let (vars, too_long) = (
        [("TMP", missing.as_path()), ("TEMP", missing.as_path())],
        "File name too long\t36\n36\n",
    );
    let output = run_with(&folder, b"", &vars);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            format!(
                "nil\tNo such file or directory\t2\nfalse\tunable to generate a unique filename\n\
                 nil\t{too_long}"
            )
            .as_str(),
            "",
            Some(0)
        )
    );
}

/// A module that says it loaded, with the arguments `require` gave it, and returns a table.
const MODULE: &str = "print('loading', ...)\nreturn {name = 'module'}\n";

#[test]
fn runs_e_and_l_before_the_script_in_the_order_given() {
    let folder = script(
        "e-and-l",
        "print('script', select('#', ...), ...)\nprint(a, mod.name)\n",
    );
    fs::write(folder.join("mod.lua"), MODULE).expect("the module can be written");
    let output = run_in(
        &folder,
        &[
            "-e",
            "global a = 1 print('first', a, mod)",
            "-l",
            "mod",
            "-e",
            "print('third', mod.name)",
            "script.lua",
            "x",
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "first\t1\tnil\nloading\tmod\t./mod.lua\nthird\tmodule\nscript\t1\tx\n1\tmodule\n",
            "",
            Some(0)
        )
    );
}

#[test]
fn reads_the_argument_of_e_and_l_from_the_option_itself() {
    let folder = script("e-and-l-joined", "print(mod.name)\n");
    fs::write(folder.join("mod.lua"), MODULE).expect("the module can be written");
    let output = run_in(&folder, &["-eprint('joined')", "-lmod", "script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("joined\nloading\tmod\t./mod.lua\nmodule\n", "", Some(0))
    );
}

#[test]
fn runs_e_without_a_script_and_puts_the_program_s_name_at_arg_0() {
    let folder = folder("e-alone");
    let code = "for i = -1, #arg do print(i, arg[i]) end print(...)";
    let output = run_in(&folder, &["-W", "-e", code, "--"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            format!(
                "-1\tnil\n0\t{}\n1\trun\n2\t-W\n3\t-e\n4\t{code}\n5\t--\n\n",
                env!("CARGO_BIN_EXE_lunaferra")
            )
            .as_str(),
            "",
            Some(0)
        )
    );
}

#[test]
fn stores_the_module_of_l_in_the_global_it_names() {
    let folder = script(
        "l-globals",
        "print(g.name, mod.name, rawget(_G, 'mod-v1'), rawget(_G, 'g=mod'))\n",
    );
    fs::write(folder.join("mod.lua"), MODULE).expect("the module can be written");
    fs::write(folder.join("mod-v1.lua"), MODULE).expect("the module can be written");
    let output = run_in(&folder, &["-l", "g=mod", "-l", "mod-v1", "script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "loading\tmod\t./mod.lua\nloading\tmod-v1\t./mod-v1.lua\nmodule\tmodule\tnil\tnil\n",
            "",
            Some(0)
        )
    );
}

#[test]
fn reports_a_module_that_l_cannot_find_with_no_place_and_runs_no_script() {
    let folder = script("l-missing", "print('not run')\n");
    let output = run_in(&folder, &["-l", "missing", "script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "",
            "lunaferra: module 'missing' not found:\n\tno field package.preload['missing']\n\t\
             no file './missing.lua'\n\tno file './missing/init.lua'\n",
            Some(1)
        )
    );
}

#[test]
fn reports_a_require_that_holds_no_function_as_lua_does() {
    let folder = script("l-no-require", "print('not run')\n");
    let output = run_in(
        &folder,
        &[
            "-e",
            "global require; require = nil",
            "-l",
            "mod",
            "script.lua",
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", "lunaferra: attempt to call a nil value\n", Some(1))
    );
}

#[test]
fn stores_the_module_of_l_through_the_global_table_s_metamethods() {
    let folder = script("l-newindex", "print('not run')\n");
    fs::write(folder.join("mod.lua"), MODULE).expect("the module can be written");
    let output = run_in(
        &folder,
        &[
            "-e",
            "setmetatable(_G, {__newindex = function(_, k) error(f'no global {k}', 0) end})",
            "-l",
            "mod",
            "script.lua",
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "loading\tmod\t./mod.lua\n",
            "lunaferra: no global mod\n",
            Some(1)
        )
    );
}

#[test]
fn reports_an_error_in_e_without_a_source_line_and_runs_no_script() {
    let folder = script("e-error", "print('not run')\n");
    let output = run_in(
        &folder,
        &["-e", "print('before')", "-e", "print(t.x)", "script.lua"],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "before\n",
            "lunaferra: (command line):1: attempt to index a nil value (global 't')\n",
            Some(1)
        )
    );
    let output = run_in(&folder, &["-e", "x = = 1", "script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "",
            "lunaferra: (command line):1: unexpected symbol near '='\n",
            Some(1)
        )
    );
}

#[test]
fn gives_the_script_the_arguments_that_arg_holds_after_the_options() {
    let folder = script("arg-changed", "print(select('#', ...), ...)\n");
    let output = run_in(
        &folder,
        &[
            "-e",
            "arg[1] = 'changed' arg[3] = 'added'",
            "script.lua",
            "a",
            "b",
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("3\tchanged\tb\tadded\n", "", Some(0))
    );
    for length in ["0", "-5", "1"] {
        let code = format!("setmetatable(arg, {{__len = function() return {length} end}})");
        let output = run_in(&folder, &["-e", &code, "script.lua", "a", "b"]);
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            ("0\n", "", Some(0)),
            "{length}"
        );
    }
}

#[test]
fn refuses_an_arg_that_is_not_a_table_or_whose_length_is_not_an_integer_in_range() {
    let folder = script("arg-refused", "print('not run')\n");
    for (code, message) in [
        ("global arg; arg = nil", "'arg' is not a table"),
        ("global arg; arg = 'text'", "'arg' is not a table"),
        (
            "setmetatable(arg, {__len = function() return 2.0 end})",
            "object length is not an integer",
        ),
        (
            "setmetatable(arg, {__len = function() return '2' end})",
            "object length is not an integer",
        ),
        (
            "setmetatable(arg, {__len = function() return 1000002 end})",
            "stack overflow (too many arguments to script)",
        ),
        (
            "setmetatable(arg, {__len = function() return 1 << 62 end})",
            "stack overflow (too many arguments to script)",
        ),
    ] {
        let output = run_in(&folder, &["-e", code, "script.lua"]);
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            ("", format!("lunaferra: {message}\n").as_str(), Some(1)),
            "{code}"
        );
    }
}

#[test]
fn gives_the_script_as_many_arguments_as_fit_the_stack_with_its_registers() {
    // The script's chunk needs three registers, so the function, 999,996 arguments, and those
    // registers fill the VM's stack of 1,000,000 slots, and one argument more overflows it. A
    // length of 1,000,001 asks for 1,000,000 arguments, the most `run` reads from `arg`.
    let folder = script("arg-most", "print('ran', (...))\n");
    let length = |length: &str| {
        let code = format!("setmetatable(arg, {{__len = function() return {length} end}})");
        let output = run_in(&folder, &["-e", &code, "script.lua"]);
        (
            stdout(&output).to_owned(),
            stderr(&output).to_owned(),
            output.status.code(),
        )
    };
    let overflow = || {
        (
            String::new(),
            String::from("lunaferra: stack overflow\n"),
            Some(1),
        )
    };
    assert_eq!(
        length("999997"),
        (String::from("ran\tnil\n"), String::new(), Some(0))
    );
    assert_eq!(length("999998"), overflow());
    assert_eq!(length("1000001"), overflow());
}

#[test]
fn reads_the_script_once_e_and_l_have_run() {
    let folder = folder("script-made");
    let output = run_in(
        &folder,
        &[
            "-e",
            "local f = io.open('made.lua', 'w') f:write(\"print('made')\") f:close()",
            "made.lua",
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("made\n", "", Some(0))
    );
    let output = run_in(&folder, &["-e", "print('first')", "missing.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "first\n",
            format!(
                "lunaferra: cannot read 'missing.lua': {}\n",
                read_error(&folder.join("missing.lua"))
            )
            .as_str(),
            Some(2)
        )
    );
}

#[test]
fn turns_warnings_off_before_the_options_and_on_at_w_in_order() {
    let folder = script("warnings-in-order", "warn('script')\n");
    let output = run_with_vars(
        &folder,
        &[
            "-e",
            "warn('before')",
            "-W",
            "-e",
            "warn('after')",
            "script.lua",
        ],
        &[("LUNAFERRA_INIT", "warn('@on') warn('init')")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "",
            "Lua warning: init\nLua warning: after\nLua warning: script\n",
            Some(0)
        )
    );
}

#[test]
fn runs_the_code_of_lunaferra_init_after_setting_arg_and_before_the_options() {
    let folder = script("init", "print('script', a)\n");
    let output = run_with_vars(
        &folder,
        &["-e", "print('option', a)", "script.lua"],
        &[("LUNAFERRA_INIT", "global a = arg[0] print('init', a)")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "init\tscript.lua\noption\tscript.lua\nscript\tscript.lua\n",
            "",
            Some(0)
        )
    );
    let output = run_with_vars(
        &folder,
        &["-e", "print('option')", "script.lua"],
        &[("LUNAFERRA_INIT", "error('stop')")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", "lunaferra: LUNAFERRA_INIT:1: stop\n", Some(1))
    );
}

#[test]
fn runs_the_file_that_lunaferra_init_names_after_an_at_sign() {
    let folder = script("init-file", "print('script')\n");
    fs::write(
        folder.join("init.lua"),
        "#!/usr/bin/env lunaferra run\nprint('init file', ...)\n",
    )
    .expect("the file can be written");
    fs::write(folder.join("failing.lua"), "\nerror('stop')\n").expect("the file can be written");
    let output = run_with_vars(&folder, &["script.lua"], &[("LUNAFERRA_INIT", "@init.lua")]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("init file\nscript\n", "", Some(0))
    );
    let output = run_with_vars(
        &folder,
        &["script.lua"],
        &[("LUNAFERRA_INIT", "@failing.lua")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", "lunaferra: failing.lua:2: stop\n", Some(1))
    );
    let output = run_with_vars(
        &folder,
        &["-e", "print('option')", "script.lua"],
        &[("LUNAFERRA_INIT", "@missing.lua")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "",
            format!(
                "lunaferra: cannot read 'missing.lua': {}\n",
                read_error(&folder.join("missing.lua"))
            )
            .as_str(),
            Some(2)
        )
    );
}

#[test]
fn ignores_the_init_variables_of_lua() {
    let folder = script("lua-init", "print('script')\n");
    let output = run_with_vars(
        &folder,
        &["script.lua"],
        &[
            ("LUA_INIT", "error('LUA_INIT')"),
            ("LUA_INIT_5_5", "error('LUA_INIT_5_5')"),
        ],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("script\n", "", Some(0))
    );
}

#[test]
fn refuses_io_open_with_sandbox() {
    let folder = script(
        "sandbox",
        "print('script', io, os.exit, debug, package, string.dump, dofile, os.time != nil)\n\
         io.open('x.txt', 'w')\n",
    );
    let output = run_with_vars(
        &folder,
        &["--sandbox", "script.lua"],
        &[("LUNAFERRA_INIT", "print('init', io)")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        (
            "init\tnil\nscript\tnil\tnil\tnil\tnil\tnil\tnil\ttrue\n",
            "lunaferra: script.lua:2: attempt to index a nil value (global 'io')\n \
             --> script.lua:2:1\n2 | io.open('x.txt', 'w')\n  | ^^\n",
            Some(1)
        )
    );
    assert!(!folder.join("x.txt").exists());
}

#[test]
fn stops_a_script_at_each_default_limit_with_sandbox() {
    // 62 strings of 16 MB, one at a time, are 1,040,187,392 work units in one call, past the
    // default limit of 1,000,000,000, and 271 strings of 1 MB at once are past the default memory
    // limit of 256 MB, as `runs_a_script_past_every_default_limit_of_a_state` counts them.
    for (code, message) in [
        (
            "for _ = 0, 61 do local s = string.rep(piece, 1 << 8) end",
            "instruction limit of 1000000000 reached in one call (Limits::instructions)",
        ),
        (
            "local t = {} for i = 0, 270 do t[i] = string.rep(piece, 16) end",
            "memory limit of 268435456 bytes reached (Limits::memory)",
        ),
    ] {
        let folder = script(
            "sandbox-limits",
            format!("local piece = string.rep('x', 1 << 16)\n{code}\nprint('not reached')\n"),
        );
        let output = run_in(&folder, &["--sandbox", "script.lua"]);
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            ("", format!("lunaferra: {message}\n").as_str(), Some(1)),
            "{code}"
        );
    }
}

#[test]
fn finds_no_module_file_for_l_with_sandbox() {
    let folder = script("sandbox-l", "print('not run')\n");
    fs::write(folder.join("mod.lua"), MODULE).expect("the module can be written");
    let output = run_in(&folder, &["--sandbox", "-l", "mod", "script.lua"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", "lunaferra: module 'mod' not found\n", Some(1))
    );
}

#[test]
fn reads_a_script_and_the_file_of_lunaferra_init_as_text_only_with_sandbox() {
    let folder = script(
        "sandbox-binary",
        "local file = io.open('compiled.luac', 'wb') \
         file:write(string.dump(load(\"print('compiled', ...)\"))) file:close()",
    );
    let output = run_in(&folder, &["script.lua"]);
    assert_eq!(stderr(&output), "");
    let output = run_with_vars(
        &folder,
        &["compiled.luac", "a"],
        &[("LUNAFERRA_INIT", "@compiled.luac")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("compiled\ncompiled\ta\n", "", Some(0))
    );
    let refused = "lunaferra: attempt to load a binary chunk (mode is 't')\n";
    let output = run_in(&folder, &["--sandbox", "compiled.luac"]);
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", refused, Some(1))
    );
    let output = run_with_vars(
        &folder,
        &["--sandbox", "-e", "print('option')"],
        &[("LUNAFERRA_INIT", "@compiled.luac")],
    );
    assert_eq!(
        (stdout(&output), stderr(&output), output.status.code()),
        ("", refused, Some(1))
    );
}

#[test]
fn reads_require_arg_and_the_length_of_arg_with_their_metamethods() {
    // `lua` reads `require` and `arg` with `lua_getglobal` and the length of `arg` with
    // `luaL_len`, each of which calls a metamethod, so an error it raises stops the run.
    let folder = script("global-metamethods", "print('not run')\n");
    let index = "setmetatable(_G, {__index = function(_, k) error(f'no global {k}', 0) end})";
    for (args, message) in [
        (
            vec![
                format!("global require; require = nil; {index}"),
                String::from("-l"),
                String::from("mod"),
            ],
            "no global require",
        ),
        (
            vec![format!("global arg; arg = nil; {index}")],
            "no global arg",
        ),
        (
            vec![String::from(
                "setmetatable(arg, {__len = function() error('no length', 0) end})",
            )],
            "no length",
        ),
    ] {
        let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
        args.insert(0, "-e");
        args.push("script.lua");
        let output = run_in(&folder, &args);
        assert_eq!(
            (stdout(&output), stderr(&output), output.status.code()),
            ("", format!("lunaferra: {message}\n").as_str(), Some(1)),
            "{args:?}"
        );
    }
}
