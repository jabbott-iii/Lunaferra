//! `lunaferra run [options] <script> [args...]`: runs a script as PUC-Rio's `lua` runs one, as the
//! [command-line spec] describes. It sets the global `arg` to the command line, runs the code of
//! `LUNAFERRA_INIT`, then the options `-e`, `-l`, and `-W` in the order given, and then reads the
//! file as `lua` reads a script and runs it with the arguments that `arg` holds after it as `...`.
//! The state has every library, every file, no limits, and the process's standard streams, as
//! `lua` has them (ADR-0030, ADR-0068, ADR-0075), or with `--sandbox`, the default state's safe
//! libraries and finite limits. What the script prints or writes to `io.stdout` goes to standard
//! output as it writes it, what it writes to `io.stderr` and its warnings, which `-W` turns on, to
//! standard error, and `io.stdin` reads standard input. A runtime error that stops it shows its
//! source line, with carets under the expression at fault, and its hint, in the text format of
//! [`text`]. `os.exit` ends the binary with its status. The script may be a precompiled chunk, as
//! `string.dump` writes one, and it may load and dump them itself (ADR-0073).
//!
//! [command-line spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md#lunaferra-run

use std::cell::RefCell;
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Write};
use std::iter;
use std::mem;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use lunaferra::{ChunkMode, Error, Lua, Options, Value, Variadic};
use lunaferra_syntax::Limits;

use crate::args::{Script, Step, Trust};
use crate::{Report, Status, parse, text};

/// The byte a precompiled chunk starts with: 27, the escape character.
const CHUNK_START: u8 = 27;

/// The environment variable that holds code to run before the options and the script, or `@` and
/// the name of a file that holds it, as `LUA_INIT` holds it for PUC-Rio's `lua` (ADR-0024: `run`
/// reads `LUNAFERRA_INIT` instead of `LUA_INIT_5_5` and `LUA_INIT`).
pub(crate) const INIT: &str = "LUNAFERRA_INIT";

/// The most arguments a script gets: PUC-Rio Lua 5.5.1's `LUAI_MAXSTACK`, the most slots its stack
/// holds, which `lua`'s `pushargs` checks before it pushes them.
const MAX_ARGS: i64 = 1_000_000;

/// The chunk that sets the global `arg` as PUC-Rio's `lua` sets it. It gets the script's position
/// among the command-line arguments, then each argument, the program's name first, and puts each
/// argument at its position less the script's: the script at 0, the arguments after it at 1 and
/// up, and the program's name and the arguments before the script at -1 and down. Without a script,
/// the program's name is at 0, as in `lua`.
const ARG: &str = "\
local script, args, t = ..., {...}, {}
for i = 1, #args do t[i - 1 - script] = args[i] end
global arg = t
";

/// The chunk that stores the module `-l` required: it stores the value it gets in the global table
/// it gets, under the name it gets, with metamethods, as `lua`'s `dolibrary` stores it with
/// `lua_setglobal`.
const SET_GLOBAL: &str = "local globals, name, value = ...; globals[name] = value";

/// What stopped a run before its end.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Stop {
    /// A file that couldn't be read, with the text that says why, for standard error.
    Unreadable(String),
    /// An error that the state gave.
    Error(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

/// Runs `script`, which the binary, named `program` on the command line, was asked to run.
///
/// The report's status is [`Status::Success`] when the script ran to its end,
/// [`Status::Failure`] when a chunk didn't compile or raised an error, with the text that
/// [`failure`] writes, [`Status::Exit`] with the status a chunk gave `os.exit`, and
/// [`Status::Trouble`] when the script's file, or the one `LUNAFERRA_INIT` names, couldn't be
/// read, with the reason. A file over the default [`Limits`], 16 MB, is one that couldn't be read,
/// as `parse` reads it.
///
/// What the script prints goes to standard output as each `print` ends.
///
/// # Errors
///
/// Returns the error of a write to standard output that failed, such as to a pipe whose reader
/// has closed, which stopped the script, as [`Output::write`] says.
pub(crate) fn run(program: &OsStr, script: &Script) -> io::Result<Report> {
    let init = env::var_os(INIT);
    let mut source = None;
    let ran = execute(script.trust, |lua, _| {
        prepare(lua, program, script, init.as_deref()).and_then(|()| match &script.path {
            Some(path) => run_script(lua, path, mode(script.trust), &mut source),
            None => Ok(()),
        })
    })?;
    Ok(report(ran, |error| {
        let chunk = script.path.as_deref().map(chunk_name);
        let shown = script
            .path
            .as_deref()
            .zip(chunk.as_deref())
            .zip(source.as_deref().map(code))
            .map(|((name, chunk), code)| Source {
                chunk,
                name,
                code,
                skip: 0,
            });
        failure(shown, error)
    }))
}

/// Returns the report of a run that `ran` says how it ended, as [`run`] describes it, with the
/// text that `failure` writes for an error that stopped it.
pub(crate) fn report(ran: Result<(), Stop>, failure: impl FnOnce(&Error) -> String) -> Report {
    match ran {
        Ok(()) => Report {
            status: Status::Success,
            errors: String::new(),
        },
        Err(Stop::Unreadable(errors)) => Report::trouble(errors),
        Err(Stop::Error(Error::Exit { status, .. })) => Report {
            status: Status::Exit(status),
            errors: String::new(),
        },
        Err(Stop::Error(error)) => Report {
            status: Status::Failure,
            errors: failure(&error),
        },
    }
}

/// The source of a chunk that a runtime error's location may point into, which [`describe`] shows
/// the line of.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source<'a> {
    /// The chunk's name, as [`lunaferra::Chunk::name`] gave it, such as `@main.lua`.
    pub(crate) chunk: &'a [u8],
    /// The name that the line after the message shows, such as `main.lua`.
    pub(crate) name: &'a Path,
    /// The code to show.
    pub(crate) code: &'a [u8],
    /// How many bytes the chunk held before `code`, such as the `return ` the prompt adds before
    /// an expression, which a location's offsets count.
    pub(crate) skip: usize,
}

/// Returns the text that reports `error`, which stopped the run: `lunaferra:` and what
/// [`describe`] writes, with `script` as the source it may point into once `run` has read it.
///
/// A location points into the code only when its chunk is the script's own, so an error in a chunk
/// that the script loaded with `load`, or in the code of `-e`, `-l`, or `LUNAFERRA_INIT`, shows its
/// hint without a source line. A chunk loaded under the script's own name can't be told apart, so
/// its error shows the script's line at its offsets. A precompiled script holds no source, so its
/// errors show no source line either.
pub(crate) fn failure(script: Option<Source<'_>>, error: &Error) -> String {
    format!("lunaferra: {}", describe(error, script))
}

/// Returns the text that reports `error`: its message, as `lua` writes it, and for a runtime error,
/// where it points in its chunk and its hint, as [`text::render_runtime`] writes them, each line
/// ending with a line break.
///
/// The error shows a source line only when its location's chunk is one of `sources`, and that
/// source is text, not a precompiled chunk, which holds none.
pub(crate) fn describe<'a>(error: &Error, sources: impl IntoIterator<Item = Source<'a>>) -> String {
    let mut report = format!("{error}\n");
    if let Error::Runtime(error) = error {
        let found = error.location.as_ref().and_then(|location| {
            sources
                .into_iter()
                .find(|source| source.chunk == location.chunk)
                .filter(|source| source.code.first() != Some(&CHUNK_START))
                .map(|source| (source, location))
        });
        let span = found.map(|(source, location)| {
            offset(location.start.saturating_sub(source.skip))
                ..offset(location.end.saturating_sub(source.skip))
        });
        // Without a span, `render_runtime` reads neither the name nor the code.
        let (name, code) = found.map_or((Path::new(""), &b""[..]), |(source, _)| {
            (source.name, source.code)
        });
        report.push_str(&text::render_runtime(
            name,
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

/// Makes the state, with [`Options::trusted`], every library, every file, and no limits, as `lua`
/// has them, because a person runs their own code here (ADR-0030), or with [`Options::default`]
/// for `--sandbox`, as `trust` says, and runs `body` in it, which [`run`] and the prompt give.
/// What the state prints goes to standard output through the [`Output`] that `body` gets too, what
/// it writes to `io.stderr` and its warnings to standard error, and `io.stdin` reads standard
/// input. Dropping the state at the end runs the finalizers still waiting, which may print too,
/// unless a chunk called `os.exit` without asking to close the state, or the output stopped the
/// script: the binary then ends with no finalizer run, as `exit` ends `lua`, and as `SIGPIPE`
/// ends it.
///
/// # Errors
///
/// Returns the error of the write to standard output that failed and stopped the script, even
/// one in a finalizer at the end, in place of how the run ended.
pub(crate) fn execute(
    trust: Trust,
    body: impl FnOnce(&mut Lua, &Output) -> Result<(), Stop>,
) -> io::Result<Result<(), Stop>> {
    let options = match trust {
        Trust::Trusted => Options::trusted(),
        Trust::Sandboxed => Options::default(),
    };
    let output = Output::default();
    let ran = Lua::new(options).map_err(Stop::Error).and_then(|mut lua| {
        let sink = output.clone();
        lua.set_output_sink(move |text| sink.write(text));
        // Standard error is the last place to report anything, so what can't be written there is
        // lost, as C's `stderr` loses it.
        lua.set_error_sink(|text| {
            let _ = io::stderr().write_all(text);
        });
        lua.set_input_source(io::stdin());
        lua.set_warning_sink(warning_sink(false));
        let ran = body(&mut lua, &output);
        if let Err(Stop::Error(Error::Exit { close: false, .. } | Error::Stopped)) = ran {
            // The binary ends next, and the process's end frees the state, so its finalizers
            // don't run. `os.exit` wrote what the open files' buffers held already.
            mem::forget(lua);
        } else {
            // The finalizers still waiting run now, and may write to the output too.
            drop(lua);
        }
        ran
    });
    output.take_error().map_or(Ok(ran), Err)
}

/// Does in `lua` what comes before the script, in the order of `lua`'s `pmain`: sets `arg`, runs
/// `init`, the value of `LUNAFERRA_INIT`, and takes the options as [`run_options`] says. The first
/// that fails stops the rest. [`run`] then runs the script, and the prompt reads standard input.
pub(crate) fn prepare(
    lua: &mut Lua,
    program: &OsStr,
    script: &Script,
    init: Option<&OsStr>,
) -> Result<(), Stop> {
    lua.load(ARG)
        .name("=arg")
        .args(arg_values(program, script))
        .exec()
        .map_err(Stop::Error)
        .and_then(|()| init.map_or(Ok(()), |init| run_init(lua, init, mode(script.trust))))
        .and_then(|()| run_options(lua, &script.steps).map_err(Stop::Error))
}

/// Returns the kinds of chunk that a state of `trust` reads from a file or standard input: as text
/// or as a precompiled chunk in a trusted state, as `lua` reads them, and as text only in a
/// sandboxed one, as a state made with [`Options::default`] reads every chunk. The code of `-e`
/// and `LUNAFERRA_INIT` is always text, as `lua` reads it.
pub(crate) const fn mode(trust: Trust) -> ChunkMode {
    match trust {
        Trust::Trusted => ChunkMode::TextOrBinary,
        Trust::Sandboxed => ChunkMode::Text,
    }
}

/// Takes the options `-e`, `-l`, and `-W` in turn, as `lua`'s `runargs` does, after it turns
/// warnings off, whatever `LUNAFERRA_INIT` did with them: `-e` runs its code in a chunk named
/// `=(command line)`, `-l` requires its module as [`require`] says, and `-W` turns warnings on.
fn run_options(lua: &mut Lua, steps: &[Step]) -> Result<(), Error> {
    lua.set_warning_sink(warning_sink(false));
    for step in steps {
        match step {
            Step::Execute(code) => lua.load(code).name("=(command line)").exec()?,
            Step::Require(name) => require(lua, name)?,
            Step::Warnings => lua.set_warning_sink(warning_sink(true)),
        }
    }
    Ok(())
}

/// Reads the script at `path` into `source`, compiles it in `mode`, and only then reads its
/// arguments from `arg`, as [`script_args`] says, and runs it with them, as `lua`'s
/// `handle_script` does.
fn run_script(
    lua: &mut Lua,
    path: &Path,
    mode: ChunkMode,
    source: &mut Option<Vec<u8>>,
) -> Result<(), Stop> {
    let file = source.insert(read(path)?);
    let function = lua
        .load(code(file))
        .name(chunk_name(path))
        .mode(mode)
        .into_function()?;
    let args = script_args(lua)?;
    function
        .call::<_, _, ()>(lua, Variadic(args))
        .map_err(Stop::Error)
}

/// Runs `init`, the value of `LUNAFERRA_INIT`, in `lua`, as `lua`'s `handle_luainit` runs
/// `LUA_INIT`: `@` and a file's name runs the file, read as `run` reads a script, in `mode`, and
/// any other value is code, whose chunk is named `=LUNAFERRA_INIT`.
fn run_init(lua: &mut Lua, init: &OsStr, mode: ChunkMode) -> Result<(), Stop> {
    let init = init.as_encoded_bytes();
    match init.strip_prefix(b"@") {
        Some(name) => {
            let path = path_of(name);
            let file = read(&path)?;
            lua.load(code(&file))
                .name(chunk_name(&path))
                .mode(mode)
                .exec()?;
        }
        None => lua.load(init).name("=LUNAFERRA_INIT").exec()?,
    }
    Ok(())
}

/// Runs `-l name` in `lua`, as `lua`'s `dolibrary` does: reads the global `require`, calls it from
/// the host with the module's name, so that an error it raises names no place in the code, and
/// stores its first result in the global that [`library_names`] names.
///
/// # Errors
///
/// Returns `attempt to call a nil value`, or the type of whatever else `require` holds, when it
/// holds no function, and the errors of `require` and of the metamethods of the global table.
fn require(lua: &mut Lua, name: &[u8]) -> Result<(), Error> {
    let (global, module) = library_names(name);
    let require = lua.load("return require").name("=(command line)").eval()?;
    let Value::Function(require) = require else {
        return Err(Error::runtime(format!(
            "attempt to call a {} value",
            require.type_name()
        )));
    };
    let value: Value = require.call(lua, bytes(module))?;
    lua.globals().and_then(|globals| {
        lua.load(SET_GLOBAL)
            .name("=(command line)")
            .args([Value::Table(globals), bytes(global), value])
            .exec()
    })
}

/// Returns the path that `name`, bytes of an environment variable's value, names: on Unix, the
/// bytes as they are.
#[cfg(unix)]
fn path_of(name: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(name))
}

/// Returns the path that `name`, bytes of an environment variable's value, names: on the targets
/// other than Unix, which give a value that isn't valid Unicode as WTF-8, the bytes read as UTF-8,
/// each that isn't valid as U+FFFD, so that a name that isn't valid Unicode names no file.
#[cfg(not(unix))]
fn path_of(name: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(name).into_owned())
}

/// Reads the file at `path`, a script or the file `LUNAFERRA_INIT` names, as `parse` reads one: at
/// most the default source length of `lunaferra_syntax`'s [`Limits`], 16 MB.
///
/// # Errors
///
/// Returns [`Stop::Unreadable`] with the text that says why the file couldn't be read, or that it
/// is longer than the limit.
fn read(path: &Path) -> Result<Vec<u8>, Stop> {
    let limit = Limits::default().source_len;
    let name = format!("'{}'", path.display());
    within(parse::read(path, limit), &name, "file", limit)
}

/// Reads standard input to its end, as [`read`] reads a file: at most 16 MB.
///
/// # Errors
///
/// Returns [`Stop::Unreadable`] with the text that says why standard input couldn't be read, or
/// that it is longer than the limit.
pub(crate) fn read_stdin() -> Result<Vec<u8>, Stop> {
    let limit = Limits::default().source_len;
    within(
        parse::read_limited(io::stdin().lock(), limit),
        "standard input",
        "input",
        limit,
    )
}

/// Returns the bytes that `read` read from `name`, a file or standard input, which is a `kind`,
/// when there are at most `limit` of them.
///
/// # Errors
///
/// Returns [`Stop::Unreadable`] with the text that says why `name` couldn't be read, or that it is
/// longer than the limit.
fn within(read: io::Result<Vec<u8>>, name: &str, kind: &str, limit: u32) -> Result<Vec<u8>, Stop> {
    let source = read
        .map_err(|error| Stop::Unreadable(format!("lunaferra: cannot read {name}: {error}\n")))?;
    if source.len() > usize::try_from(limit).unwrap_or(usize::MAX) {
        return Err(Stop::Unreadable(longer(name, kind, limit)));
    }
    Ok(source)
}

/// Returns the text that says that `name`, a file or standard input, which is a `kind`, is longer
/// than `limit` bytes.
pub(crate) fn longer(name: &str, kind: &str, limit: impl fmt::Display) -> String {
    format!("lunaferra: cannot read {name}: the {kind} is longer than the limit of {limit} bytes\n")
}

/// Returns the arguments the script gets, read back from the global `arg` as `lua`'s `pushargs`
/// reads them, since `LUNAFERRA_INIT`, `-e`, and `-l` may have changed it: the values at 1 up to
/// `#arg`, without it, as `#` counts from 0 (ADR-0023), read raw.
///
/// # Errors
///
/// Returns `pushargs`'s errors, `'arg' is not a table` when `arg` isn't a table,
/// `object length is not an integer` when its `__len` gives something else, and
/// `stack overflow (too many arguments to script)` for more than [`MAX_ARGS`] arguments, and the
/// error of a `__len` or a `__index` of the global table that fails.
fn script_args(lua: &mut Lua) -> Result<Vec<Value>, Error> {
    let Value::Table(arg) = lua.load("return arg").name("=arg").eval()? else {
        return Err(Error::runtime("'arg' is not a table"));
    };
    let length = lua
        .load("return #...")
        .name("=arg")
        .args([Value::Table(arg.clone())])
        .eval()?;
    let Value::Integer(length) = length else {
        return Err(Error::runtime("object length is not an integer"));
    };
    if length.saturating_sub(1) > MAX_ARGS {
        return Err(Error::runtime(
            "stack overflow (too many arguments to script)",
        ));
    }
    (1..length).map(|key| arg.raw_get(lua, key)).collect()
}

/// Returns the global and the module that `name`, the argument of `-l`, names, as `lua`'s
/// `dolibrary` reads it: `g=mod` names the global `g` and the module `mod`, and `mod` names both,
/// less a version after its first `-` in the global's name, so `-l mod-v1` stores
/// `require("mod-v1")` in `mod`.
fn library_names(name: &[u8]) -> (&[u8], &[u8]) {
    match name.iter().position(|&byte| byte == b'=') {
        Some(end) => (&name[..end], &name[end + 1..]),
        None => {
            let global = name
                .iter()
                .position(|&byte| byte == b'-')
                .map_or(name, |end| &name[..end]);
            (global, name)
        }
    }
}

/// Returns the part of `source`, a script's file, that is code, as PUC-Rio's `luaL_loadfilex`
/// reads a file: after a UTF-8 byte order mark, and after a first line that starts with `#`, such
/// as a `#!` line. Source text starts at the line feed that ends that line, which keeps each line's
/// number, as the lexer's `Origin::File` reads a file for `parse`, and a precompiled chunk after
/// it, which starts with the byte 27.
pub(crate) fn code(source: &[u8]) -> &[u8] {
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
/// counted from the program's name at 0, or 0 without a script, then each argument, the program's
/// name first.
fn arg_values(program: &OsStr, script: &Script) -> Vec<Value> {
    let position = match script.path {
        Some(_) => i64::try_from(script.before.len()).map_or(i64::MAX, |before| before + 1),
        None => 0,
    };
    iter::once(Value::Integer(position))
        .chain(iter::once(string(program)))
        .chain(script.before.iter().map(string))
        .chain(script.path.iter().map(string))
        .chain(script.args.iter().map(string))
        .collect()
}

/// Returns `arg` as a Lua string of its bytes as the operating system gives them: on Unix, the
/// bytes themselves, and on Windows, WTF-8, which is UTF-8 for any name that is valid Unicode.
fn string(arg: impl AsRef<OsStr>) -> Value {
    bytes(arg.as_ref().as_encoded_bytes())
}

/// Returns `bytes` as a Lua string.
fn bytes(bytes: &[u8]) -> Value {
    Value::String(bytes.to_vec())
}

/// Returns the chunk name of the script at `path`: `@` and the path, as `lua` names a script, so
/// messages name it as the command line does, such as `main.lua:3:`.
fn chunk_name(path: &Path) -> Vec<u8> {
    [b"@", path.as_os_str().as_encoded_bytes()].concat()
}

/// Standard output, as the state's output sink and the prompt's, which keeps the error of a write
/// that failed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Output {
    /// The error of the write that failed, if one did.
    error: Rc<RefCell<Option<io::Error>>>,
}

impl Output {
    /// Writes `text`, a piece of what `print` writes, to standard output, and returns whether the
    /// script goes on. Standard output writes each line once it ends, and `print` ends each call
    /// with a line feed, so each `print` shows at once, as `lua` flushes after each.
    ///
    /// A write that fails, such as to a pipe whose reader has closed, keeps its error, which
    /// [`execute`] returns, and stops the script with [`Error::Stopped`], as `SIGPIPE` ends `lua`
    /// when its reader closes: a script that went on would print to no one, or loop forever
    /// (ADR-0079).
    pub(crate) fn write(&self, text: &[u8]) -> ControlFlow<()> {
        match io::stdout().write_all(text) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                *self.error.borrow_mut() = Some(error);
                ControlFlow::Break(())
            }
        }
    }

    /// Returns the error of the write that failed, if one did.
    fn take_error(&self) -> Option<io::Error> {
        self.error.take()
    }
}

/// Returns a warning sink that writes to standard error as [`Warnings`] says, with warnings on
/// when `on` says so. `-W` sets a new sink with warnings on, as `lua`'s `-W` warns `@on`.
fn warning_sink(on: bool) -> impl FnMut(&[u8]) {
    let mut warnings = Warnings { on };
    move |warning| {
        // Standard error is the last place to report anything, so a warning that can't be
        // written there is lost, as `lua` loses one.
        let _ = warnings.warn(warning, &mut io::stderr());
    }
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

    use super::{Script, Step, Trust, Warnings, arg_values, chunk_name, code, library_names};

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

    fn string(text: &str) -> Value {
        Value::String(text.as_bytes().to_vec())
    }

    #[test]
    fn gives_the_arg_chunk_the_script_s_position_and_every_argument() {
        let script = Script {
            steps: vec![Step::Warnings],
            trust: Trust::Trusted,
            before: vec![OsString::from("run"), OsString::from("-W")],
            path: Some(PathBuf::from("main.lua")),
            args: vec![OsString::from("a"), OsString::from("")],
        };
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
    fn puts_the_program_s_name_at_0_without_a_script() {
        let script = Script {
            steps: vec![Step::Execute(b"print(1)".to_vec())],
            trust: Trust::Sandboxed,
            before: vec![
                OsString::from("run"),
                OsString::from("-e"),
                OsString::from("print(1)"),
            ],
            path: None,
            args: vec![],
        };
        assert_eq!(
            arg_values(OsStr::new("lunaferra"), &script),
            [
                Value::Integer(0),
                string("lunaferra"),
                string("run"),
                string("-e"),
                string("print(1)"),
            ]
        );
    }

    #[test]
    fn reads_the_global_and_the_module_of_l_as_lua_does() {
        for (name, global, module) in [
            ("m", "m", "m"),
            ("g=m", "g", "m"),
            ("m-v1.2", "m", "m-v1.2"),
            ("m-a-b", "m", "m-a-b"),
            ("g-1=m-2", "g-1", "m-2"),
            ("g=m=n", "g", "m=n"),
            ("=m", "", "m"),
            ("-m", "", "-m"),
            ("", "", ""),
        ] {
            assert_eq!(
                library_names(name.as_bytes()),
                (global.as_bytes(), module.as_bytes()),
                "{name:?}"
            );
        }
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
