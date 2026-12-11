//! `lunaferra run [-W] <script> [args...]`: runs a script as PUC-Rio's `lua` runs one, as the
//! [command-line spec] describes. It reads the file as `lua` reads a script, sets the global `arg`
//! to the command line, and runs the script with the arguments after it as `...`, with every file,
//! the whole `os` library, and the process's standard streams, as `lua` has them (ADR-0068). What
//! the script prints or writes to `io.stdout` goes to standard output as it writes it, what it
//! writes to `io.stderr` and its warnings, which `-W` turns on, to standard error, and `io.stdin`
//! reads standard input. A runtime error that stops it shows its source line, with carets under
//! the expression at fault, and its hint, in the text format of [`text`]. `os.exit` ends the
//! binary with its status. The script may be a precompiled chunk, as `string.dump` writes one, and
//! it may load and dump them itself (ADR-0073).
//!
//! [command-line spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md#lunaferra-run

use std::ffi::OsStr;
use std::io::{self, Write};
use std::iter;
use std::mem;
use std::path::Path;
use std::process;

use lunaferra::{ChunkMode, Error, FileAccess, Lua, Options, Os, Value};
use lunaferra_syntax::Limits;

use crate::args::Script;
use crate::{Report, Status, parse, text};

/// The byte a precompiled chunk starts with: 27, the escape character.
const CHUNK_START: u8 = 27;

/// The chunk that sets the global `arg` as PUC-Rio's `lua` sets it. It gets the script's position
/// among the command-line arguments, then each argument, the program's name first, and puts each
/// argument at its position less the script's: the script at 0, the arguments after it at 1 and
/// up, and the program's name and the arguments before the script at -1 and down.
const ARG: &str = "\
local script, args, t = ..., {...}, {}
for i = 1, #args do t[i - 1 - script] = args[i] end
global arg = t
";

/// Runs `script`, which the binary, named `program` on the command line, was asked to run.
///
/// The report's status is [`Status::Success`] when the script ran to its end,
/// [`Status::Failure`] when it didn't compile or raised an error, with the text that [`failure`]
/// writes, [`Status::Exit`] with the status the script gave `os.exit`, and [`Status::Trouble`]
/// when the file couldn't be read, with the reason. A file over the default [`Limits`], 16 MB, is
/// one that couldn't be read, as `parse` reads it.
///
/// What the script prints goes to standard output as each `print` ends. A write there that fails,
/// such as to a pipe whose reader has closed, ends the binary at once, as [`stop`] says.
pub(crate) fn run(program: &OsStr, script: &Script) -> Report {
    let limit = Limits::default().source_len;
    let path = script.path.display();
    let source = match parse::read(&script.path, limit) {
        Ok(source) => source,
        Err(error) => {
            return Report::trouble(format!("lunaferra: cannot read '{path}': {error}\n"));
        }
    };
    if source.len() > usize::try_from(limit).unwrap_or(usize::MAX) {
        return Report::trouble(format!(
            "lunaferra: cannot read '{path}': the file is longer than the limit of {limit} bytes\n"
        ));
    }
    let code = code(&source);
    match execute(program, script, code) {
        Ok(()) => Report {
            status: Status::Success,
            errors: String::new(),
        },
        Err(Error::Exit { status, .. }) => Report {
            status: Status::Exit(status),
            errors: String::new(),
        },
        Err(error) => Report {
            status: Status::Failure,
            errors: failure(&script.path, code, &error),
        },
    }
}

/// Returns the text that reports `error`, which stopped the script at `path`, whose code is
/// `code`: `lunaferra:` and the message, as `lua` writes it, and for a runtime error, where it
/// points in the script and its hint, as [`text::render_runtime`] writes them.
///
/// A location points into `code` only when its chunk is the script's own, so an error in a chunk
/// that the script loaded with `load` shows its hint without a source line. A chunk loaded under
/// the script's own name can't be told apart, so its error shows the script's line at its offsets.
/// A precompiled script holds no source, so its errors show no source line either.
fn failure(path: &Path, code: &[u8], error: &Error) -> String {
    let mut report = format!("lunaferra: {error}\n");
    if let Error::Runtime(error) = error {
        let chunk = chunk_name(path);
        let binary = code.first() == Some(&CHUNK_START);
        let span = error
            .location
            .as_ref()
            .filter(|location| !binary && location.chunk == chunk)
            .map(|location| offset(location.start)..offset(location.end));
        report.push_str(&text::render_runtime(
            path,
            code,
            span,
            error.hint.as_deref(),
        ));
    }
    report
}

/// Converts an offset in a script's code to a `u32`, which holds every offset of a script that
/// `run` reads, as those are at most 16 MB long.
fn offset(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

/// Makes a state, sets `arg` in it, and runs `code`, the script's code, with the arguments after
/// the script. Dropping the state at the end runs the finalizers still waiting, which may print
/// too, unless the script called `os.exit` without asking to close the state: the binary then
/// ends with no finalizer run, as `exit` ends `lua`.
fn execute(program: &OsStr, script: &Script, code: &[u8]) -> Result<(), Error> {
    let options = Options::default()
        .file_access(FileAccess::Unrestricted)
        .os(Os::All)
        .package(FileAccess::Unrestricted)
        .debug()
        .binary_chunks();
    Lua::new(options).and_then(|mut lua| {
        lua.set_output_sink(write_output);
        // Standard error is the last place to report anything, so what can't be written there is
        // lost, as C's `stderr` loses it.
        lua.set_error_sink(|text| {
            let _ = io::stderr().write_all(text);
        });
        lua.set_input_source(io::stdin());
        let mut warnings = Warnings {
            on: script.warnings,
        };
        lua.set_warning_sink(move |warning| {
            // Standard error is the last place to report anything, so a warning that can't be
            // written there is lost, as `lua` loses one.
            let _ = warnings.warn(warning, &mut io::stderr());
        });
        let ran = lua
            .load(ARG)
            .name("=arg")
            .args(arg_values(program, script))
            .exec()
            .and_then(|()| {
                lua.load(code)
                    .name(chunk_name(&script.path))
                    .mode(ChunkMode::TextOrBinary)
                    .args(script.args.iter().map(string))
                    .exec()
            });
        if let Err(Error::Exit { close: false, .. }) = ran {
            // The binary ends next, and the process's end frees the state, so its finalizers
            // don't run. `os.exit` wrote what the open files' buffers held already.
            mem::forget(lua);
        }
        ran
    })
}

/// Returns the part of `source`, a script's file, that is code, as PUC-Rio's `luaL_loadfilex`
/// reads a file: after a UTF-8 byte order mark, and after a first line that starts with `#`, such
/// as a `#!` line. Source text starts at the line feed that ends that line, which keeps each line's
/// number, as the lexer's `Origin::File` reads a file for `parse`, and a precompiled chunk after
/// it, which starts with the byte 27.
fn code(source: &[u8]) -> &[u8] {
    let code = source.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(source);
    if code.first() == Some(&b'#') {
        let end = code
            .iter()
            .position(|&byte| byte == b'\n')
            .unwrap_or(code.len());
        let rest = &code[end..];
        match rest.get(1) {
            Some(&CHUNK_START) => &rest[1..],
            _ => rest,
        }
    } else {
        code
    }
}

/// Returns what the chunk [`ARG`] gets: the script's position among the command-line arguments,
/// counted from the program's name at 0, then each argument, the program's name first.
fn arg_values(program: &OsStr, script: &Script) -> Vec<Value> {
    let position = i64::try_from(script.before.len()).map_or(i64::MAX, |before| before + 1);
    iter::once(Value::Integer(position))
        .chain(iter::once(string(program)))
        .chain(script.before.iter().map(string))
        .chain(iter::once(string(&script.path)))
        .chain(script.args.iter().map(string))
        .collect()
}

/// Returns `arg` as a Lua string of its bytes as the operating system gives them: on Unix, the
/// bytes themselves, and on Windows, WTF-8, which is UTF-8 for any name that is valid Unicode.
fn string(arg: impl AsRef<OsStr>) -> Value {
    Value::String(arg.as_ref().as_encoded_bytes().to_vec())
}

/// Returns the chunk name of the script at `path`: `@` and the path, as `lua` names a script, so
/// messages name it as the command line does, such as `main.lua:3:`.
fn chunk_name(path: &Path) -> Vec<u8> {
    [b"@", path.as_os_str().as_encoded_bytes()].concat()
}

/// Writes `text`, a piece of what `print` writes, to standard output. Standard output writes each
/// line once it ends, and `print` ends each call with a line feed, so each `print` shows at once,
/// as `lua` flushes after each.
fn write_output(text: &[u8]) {
    if let Err(error) = io::stdout().write_all(text) {
        stop(&error);
    }
}

/// Ends the binary at once with [`Status::Trouble`], after `lunaferra: cannot write the output:`
/// and `error` on standard error, as `SIGPIPE` ends `lua` when its reader closes. The script can't
/// be stopped any other way, and a script that went on would print to no one, or loop forever.
/// The finalizers still waiting don't run.
fn stop(error: &io::Error) -> ! {
    // Standard error is the last place to report a failure, so a failure to write this there too
    // goes unreported, and the status alone tells of it.
    let _ = writeln!(io::stderr(), "lunaferra: cannot write the output: {error}");
    process::exit(Status::Trouble.code());
}

/// Whether warnings are on, which `-W` and the warnings `@on` and `@off` decide, as `lua` decides.
#[derive(Debug)]
struct Warnings {
    on: bool,
}

impl Warnings {
    /// Takes `warning` as `lua` does: `@on` and `@off` turn warnings on and off, any other warning
    /// that starts with `@` is ignored, and the rest go to `err` while warnings are on, after
    /// `Lua warning: ` and before a line feed, in one write.
    ///
    /// # Errors
    ///
    /// Returns the error of a write to `err` that fails.
    fn warn(&mut self, warning: &[u8], err: &mut impl Write) -> io::Result<()> {
        match warning {
            b"@on" => self.on = true,
            b"@off" => self.on = false,
            [b'@', ..] => {}
            _ if self.on => err.write_all(&[b"Lua warning: ", warning, b"\n"].concat())?,
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;

    use lunaferra::Value;

    use super::{Script, Warnings, arg_values, chunk_name, code};

    #[test]
    fn reads_a_file_without_a_first_line_or_mark_whole() {
        assert_eq!(code(b"print(1)\n"), b"print(1)\n");
        assert_eq!(code(b""), b"");
        assert_eq!(code(b" #x\n"), b" #x\n");
    }

    #[test]
    fn skips_a_first_line_that_starts_with_a_hash_but_keeps_its_line_feed() {
        assert_eq!(
            code(b"#!/usr/bin/env lunaferra\nprint(1)\n"),
            b"\nprint(1)\n"
        );
        assert_eq!(code(b"#\r\nprint(1)"), b"\nprint(1)");
        assert_eq!(code(b"# no line feed"), b"");
    }

    #[test]
    fn skips_the_line_feed_of_a_first_line_that_a_precompiled_chunk_follows() {
        assert_eq!(code(b"#!x\n\x1bLunaferra\x01"), b"\x1bLunaferra\x01");
        assert_eq!(code(b"#!x\n\x1b"), b"\x1b");
        assert_eq!(code(b"#!x\n"), b"\n");
        assert_eq!(code(b"\x1bLunaferra"), b"\x1bLunaferra");
    }

    #[test]
    fn skips_a_byte_order_mark_and_then_a_first_line() {
        assert_eq!(code(b"\xEF\xBB\xBFprint(1)"), b"print(1)");
        assert_eq!(code(b"\xEF\xBB\xBF#!x\nprint(1)"), b"\nprint(1)");
        assert_eq!(code(b"\xEF\xBB#x\n"), b"\xEF\xBB#x\n");
    }

    #[test]
    fn gives_the_arg_chunk_the_script_s_position_and_every_argument() {
        let script = Script {
            warnings: true,
            before: vec![OsString::from("run"), OsString::from("-W")],
            path: PathBuf::from("main.lua"),
            args: vec![OsString::from("a"), OsString::from("")],
        };
        let string = |text: &str| Value::String(text.as_bytes().to_vec());
        assert_eq!(
            arg_values(OsStr::new("lunaferra"), &script),
            [
                Value::Integer(3),
                string("lunaferra"),
                string("run"),
                string("-W"),
                string("main.lua"),
                string("a"),
                string(""),
            ]
        );
    }

    #[test]
    fn names_a_script_s_chunk_by_its_path() {
        assert_eq!(chunk_name(&PathBuf::from("dir/main.lua")), b"@dir/main.lua");
    }

    #[test]
    fn writes_warnings_as_lua_does() {
        let mut err = Vec::new();
        let mut warnings = Warnings { on: false };
        for warning in [
            &b"hidden"[..],
            b"@on",
            b"first",
            b"@off",
            b"hidden",
            b"@on",
            b"@other",
            b"@",
            b"second",
        ] {
            warnings
                .warn(warning, &mut err)
                .expect("a list takes any bytes");
        }
        assert_eq!(
            String::from_utf8_lossy(&err),
            "Lua warning: first\nLua warning: second\n"
        );
    }

    #[test]
    fn returns_the_error_of_a_warning_that_cannot_be_written() {
        let mut full: &mut [u8] = &mut [];
        let mut warnings = Warnings { on: true };
        assert_eq!(
            warnings
                .warn(b"lost", &mut full)
                .map_err(|error| error.kind()),
            Err(std::io::ErrorKind::WriteZero)
        );
    }
}
