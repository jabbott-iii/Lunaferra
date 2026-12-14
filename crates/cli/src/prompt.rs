//! `lunaferra` without a command: the interactive prompt, or standard input run as a script, as the
//! [command-line spec] describes (ADR-0033: an interactive prompt in M3).
//!
//! When standard input is a terminal, or `-i` asks for it, the prompt writes its banner, the
//! binary's version, and reads a chunk at a time after `>>> `, and `... ` while the chunk isn't
//! finished. It runs each in a state made as `lunaferra run` makes one, after `arg` and
//! `LUNAFERRA_INIT`, and writes the values of a chunk that is an expression to standard output as
//! an f-string's `!r` writes them. Each chunk compiles with [`TopLevel::Globals`], so the names its
//! top level assigns are globals, and with a table of the session as its `_ENV`, which falls back
//! to the state's globals, so a name one chunk assigns is there on the next. The banner, the
//! prompts, and the errors go to standard error, as Python writes them, so standard output holds
//! only what the code prints and the values.
//!
//! Otherwise it reads standard input to its end and runs it as a script named `stdin`, as `lua`
//! does with no script and an input that isn't a terminal.
//!
//! [command-line spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/cli.md#the-interactive-prompt-adr-0033

use std::collections::VecDeque;
use std::env;
use std::ffi::OsStr;
use std::io::{self, BufRead, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use lunaferra::{Error, Function, Lua, Table, TopLevel, Value, Variadic};
use lunaferra_syntax::Limits;

use crate::Report;
use crate::args::{Prompt, Script, Start};
use crate::run::{self, Source, Stop};

/// The prompt before a new chunk, as Python's prompt writes it.
const FIRST: &[u8] = b">>> ";

/// The prompt before each line that continues a chunk that isn't finished, as Python's prompt
/// writes it.
const MORE: &[u8] = b"... ";

/// What the prompt puts before a chunk to try it as an expression, as `lua`'s `addreturn` does.
const RETURN: &[u8] = b"return ";

/// How a syntax error's message ends when the chunk ended before the error: `lua`'s `EOFMARK`. The
/// prompt then reads another line, as `lua`'s `incomplete` decides.
const END_OF_INPUT: &[u8] = b"<eof>";

/// The chunk that makes the session's table: an empty table whose `__index` is the table it gets,
/// the state's globals.
const SESSION: &str = "return setmetatable({}, {__index = ...})";

/// The chunk that writes the value it gets as an f-string's `!r` writes it: a string quoted, as
/// `string.format("%q")` writes one, and any other value as `tostring` does.
const SHOW: &str = "local value = ... return f\"{value!r}\"";

/// The name standard input's chunk has when it runs as a script, as `lua` names it.
const STDIN: &str = "=stdin";

/// Runs `lunaferra` without a command, which the binary, named `program` on the command line, was
/// asked to run with `prompt`'s options. `terminal` says whether standard input is a terminal.
///
/// The report's status is [`crate::Status::Success`] when the input ends, or the script ran to its
/// end; [`crate::Status::Failure`] when `LUNAFERRA_INIT`, or the script, didn't compile or raised
/// an error, with the text that says so; [`crate::Status::Exit`] with the status a chunk gave
/// `os.exit`; and [`crate::Status::Trouble`] when standard input, or the file `LUNAFERRA_INIT`
/// names, couldn't be read, or holds more than 16 MB, the default source length, in one chunk. An
/// error in a chunk at the prompt doesn't end it.
///
/// # Errors
///
/// Returns the error of a write to standard output that failed, which stopped the script, as
/// [`run::Output::write`] says.
pub(crate) fn run(program: &OsStr, prompt: &Prompt, terminal: bool) -> io::Result<Report> {
    let script = Script {
        steps: Vec::new(),
        trust: prompt.trust,
        before: prompt.args.clone(),
        path: None,
        args: Vec::new(),
    };
    let init = env::var_os(run::INIT);
    match reading(prompt.start, terminal) {
        Reading::Prompt => interactive(program, &script, init.as_deref()),
        Reading::Script => from_stdin(program, &script, init.as_deref()),
    }
}

/// How `lunaferra` without a command reads standard input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    /// At the prompt, a chunk at a time.
    Prompt,
    /// As a script, to its end.
    Script,
}

/// Returns how standard input is read when the prompt starts as `start` says, and `terminal` says
/// whether standard input is a terminal: at the prompt with `-i` or on a terminal, as `lua` starts
/// its prompt, and otherwise as a script.
const fn reading(start: Start, terminal: bool) -> Reading {
    match (start, terminal) {
        (Start::Always, _) | (Start::OnTerminal, true) => Reading::Prompt,
        (Start::OnTerminal, false) => Reading::Script,
    }
}

/// Makes the state as `lunaferra run` makes it, does what comes before a script, writes the banner,
/// the binary's version, to standard error, as `lua` and Python write theirs when their prompt
/// starts, and runs the prompt on standard input, as [`session`] says.
fn interactive(program: &OsStr, script: &Script, init: Option<&OsStr>) -> io::Result<Report> {
    let ran = run::execute(script.trust, |lua, output| {
        lua.set_input_source(LineAtATime);
        // The session's table is made before `LUNAFERRA_INIT` runs, so the code of the session
        // can't change how it is made.
        session_table(lua).and_then(|env| {
            run::prepare(lua, program, script, init).and_then(|()| {
                // Standard error is the last place to report anything, so a banner that can't be
                // written there is lost, as each prompt is.
                let _ = writeln!(io::stderr(), "Lunaferra {}", env!("CARGO_PKG_VERSION"));
                session(
                    lua,
                    &env,
                    &mut io::stdin(),
                    &mut |text: &[u8]| output.write(text),
                    &mut io::stderr(),
                    Limits::default().source_len,
                )
            })
        })
    })?;
    Ok(run::report(ran, |error| run::failure(None, error)))
}

/// Makes the state as `lunaferra run` makes it, does what comes before a script, then reads
/// standard input to its end, as `lua` does with no script, and runs it as a script named `stdin`,
/// with no arguments, as `lua`'s `dofile` runs it. A runtime error in it shows its source line.
fn from_stdin(program: &OsStr, script: &Script, init: Option<&OsStr>) -> io::Result<Report> {
    let mut source = None;
    let ran = run::execute(script.trust, |lua, _| {
        run::prepare(lua, program, script, init).and_then(|()| {
            let input = source.insert(run::read_stdin()?);
            lua.load(run::code(input))
                .name(STDIN)
                .mode(run::mode(script.trust))
                .exec()
                .map_err(Stop::Error)
        })
    })?;
    Ok(run::report(ran, |error| {
        let shown = source.as_deref().map(|input| Source {
            chunk: STDIN.as_bytes(),
            name: Path::new("stdin"),
            code: run::code(input),
            skip: 0,
        });
        run::failure(shown, error)
    }))
}

/// Returns the session's table: an empty table whose `__index` is the state's globals, which each
/// chunk of the session has as its `_ENV`, so that it assigns its globals there and reads every
/// other name from the state's globals (ADR-0033).
fn session_table(lua: &mut Lua) -> Result<Table, Stop> {
    lua.globals()
        .and_then(|globals| {
            lua.load(SESSION)
                .name("=(prompt)")
                .args([Value::Table(globals)])
                .eval()
        })
        .map_err(Stop::Error)
}

/// Where the prompt reads its lines.
trait Input {
    /// Appends the next line to `line`, its line feed included, reading at most `limit` bytes, and
    /// returns how many it read: 0 at the end of the input.
    ///
    /// # Errors
    ///
    /// Returns the error of a read that fails.
    fn read_line(&mut self, line: &mut Vec<u8>, limit: u64) -> io::Result<usize>;
}

impl Input for io::Stdin {
    /// Reads from standard input, holding its lock only for this line, so that `io.read` in a chunk
    /// reads the lines after it from the same buffer.
    fn read_line(&mut self, line: &mut Vec<u8>, limit: u64) -> io::Result<usize> {
        self.lock().take(limit).read_until(b'\n', line)
    }
}

/// Standard input as the prompt's state reads it, through `io.stdin`: each read gives at most the
/// rest of one line, as a terminal gives it. `io.stdin` keeps a buffer of its own, as C's `FILE`
/// does, so a read that gave all the input waiting would take the lines after a chunk that calls
/// `io.read` from the prompt.
struct LineAtATime;

impl Read for LineAtATime {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        read_to_line_end(&mut io::stdin().lock(), buffer)
    }
}

/// Reads from `input` into `buffer` what it holds up to the end of its line, its line feed
/// included, as much of it as `buffer` holds, and returns how many bytes it read: 0 at the end of
/// the input.
///
/// # Errors
///
/// Returns the error of a read that fails.
fn read_to_line_end(input: &mut impl BufRead, buffer: &mut [u8]) -> io::Result<usize> {
    input
        .fill_buf()
        .map(|waiting| {
            let line = waiting
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(waiting.len(), |end| end + 1);
            let count = line.min(buffer.len());
            buffer[..count].copy_from_slice(&waiting[..count]);
            count
        })
        .inspect(|&count| input.consume(count))
}

/// Runs the prompt in `lua`, reading chunks from `input`, until the input ends.
///
/// It writes the prompts and the text of each error to `err`, and ignores a write there that fails, since standard error is the last place to report
/// anything. It writes the values of each chunk to `out`, one line for each chunk that returns
/// some, the values separated by tabs, as `lua`'s prompt prints them. Each chunk runs with `env`,
/// the session's table, as its `_ENV`, and holds at most `limit` bytes.
///
/// A chunk is tried first as an expression list after `return`, and then as statements; when that
/// fails because the chunk ended too soon, the prompt reads another line and tries again, as
/// `lua`'s `multiline` does. Each chunk is named `<stdin-N>`, where N counts the chunks from 1, so
/// that an error in a function an earlier chunk defined shows that chunk's line, which [`History`]
/// keeps.
///
/// # Errors
///
/// Returns [`Stop::Error`] with [`Error::Exit`] when a chunk calls `os.exit`, with
/// [`Error::Stopped`] when the state's output sink or `out` stops the script, and
/// [`Stop::Unreadable`] when `input` can't be read, or holds a chunk longer than `limit`. Every
/// other error is reported, and the prompt goes on.
fn session(
    lua: &mut Lua,
    env: &Table,
    input: &mut impl Input,
    out: &mut impl FnMut(&[u8]) -> ControlFlow<()>,
    err: &mut impl Write,
    limit: u32,
) -> Result<(), Stop> {
    let show = lua.load(SHOW).name("=(prompt)").into_function();
    show.map_err(Stop::Error).and_then(|show| {
        let session = Session {
            env,
            show: &show,
            limit,
        };
        session.run(lua, input, out, err)
    })
}

/// What a session of the prompt runs each chunk with.
struct Session<'a> {
    /// The session's table, each chunk's `_ENV`.
    env: &'a Table,
    /// The function that writes a value as `!r` writes it, from [`SHOW`].
    show: &'a Function,
    /// The most bytes a chunk may hold.
    limit: u32,
}

impl Session<'_> {
    /// Runs the prompt in `lua`, as [`session`] says.
    fn run(
        &self,
        lua: &mut Lua,
        input: &mut impl Input,
        out: &mut impl FnMut(&[u8]) -> ControlFlow<()>,
        err: &mut impl Write,
    ) -> Result<(), Stop> {
        let (env, limit) = (self.env, self.limit);
        let mut history = History::new(limit);
        let mut number: u64 = 0;
        loop {
            let _ = err.write_all(FIRST);
            let mut text = Vec::new();
            if !read_line(input, &mut text, limit)? {
                let _ = err.write_all(b"\n");
                return Ok(());
            }
            number = number.saturating_add(1);
            let chunk = format!("=<stdin-{number}>");
            let compiled = loop {
                match compile(lua, env, &text, chunk.as_bytes()) {
                    Compiled::Ready(function, skip) => break Ok((function, skip)),
                    Compiled::Incomplete(error) => {
                        let _ = err.write_all(MORE);
                        if !read_line(input, &mut text, limit)? {
                            break Err(error);
                        }
                    }
                    Compiled::Failed(error) => break Err(error),
                }
            };
            let ran = compiled.and_then(|(function, skip)| {
                history.push(chunk.into_bytes(), text, skip);
                call(lua, &function, self.show, out)
            });
            match ran {
                Ok(()) => {}
                Err(error @ (Error::Exit { .. } | Error::Stopped)) => {
                    return Err(Stop::Error(error));
                }
                Err(error) => {
                    let _ = err.write_all(run::describe(&error, history.sources()).as_bytes());
                }
            }
        }
    }
}

/// What compiling a chunk at the prompt gave.
enum Compiled {
    /// A function that runs the chunk, and how many bytes the prompt put before it.
    Ready(Function, usize),
    /// A syntax error at the end of the chunk, which another line may fix.
    Incomplete(Error),
    /// Any other error, which another line can't fix.
    Failed(Error),
}

/// Compiles `text`, a chunk named `chunk`, as an expression list after `return` if it is one, and
/// otherwise as statements, with `env` as its `_ENV` and [`TopLevel::Globals`].
fn compile(lua: &mut Lua, env: &Table, text: &[u8], chunk: &[u8]) -> Compiled {
    let returned = [RETURN, text].concat();
    if let Ok(function) = load(lua, env, &returned, chunk) {
        return Compiled::Ready(function, RETURN.len());
    }
    match load(lua, env, text, chunk) {
        Ok(function) => Compiled::Ready(function, 0),
        Err(Error::Syntax(message)) if message.ends_with(END_OF_INPUT) => {
            Compiled::Incomplete(Error::Syntax(message))
        }
        Err(error) => Compiled::Failed(error),
    }
}

/// Compiles `code`, a chunk named `chunk`, as source text, with `env` as its `_ENV` and the names
/// its top level assigns as globals.
fn load(lua: &mut Lua, env: &Table, code: &[u8], chunk: &[u8]) -> Result<Function, Error> {
    lua.load(code)
        .name(chunk)
        .env(env.clone())
        .top_level(TopLevel::Globals)
        .into_function()
}

/// Calls `function`, a chunk of the prompt, and writes its results to `out` with `show`, one
/// line of them separated by tabs, or nothing when there are none.
///
/// # Errors
///
/// Returns the error the chunk raised, or the one writing a value raised, such as one of its
/// `__tostring`, or [`Error::Stopped`] when `out` stops the script.
fn call(
    lua: &mut Lua,
    function: &Function,
    show: &Function,
    out: &mut impl FnMut(&[u8]) -> ControlFlow<()>,
) -> Result<(), Error> {
    let Variadic(values): Variadic<Value> = function.call(lua, ())?;
    if values.is_empty() {
        return Ok(());
    }
    let mut line = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        if index > 0 {
            line.push(b'\t');
        }
        let shown: Vec<u8> = show.call(lua, value)?;
        line.extend_from_slice(&shown);
    }
    line.push(b'\n');
    match out(&line) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(Error::Stopped),
    }
}

/// Reads the next line of `input` onto `text`, after a line feed when `text` holds a line already,
/// without its own line feed, or carriage return and line feed. It returns `false` at the end of
/// the input.
///
/// # Errors
///
/// Returns [`Stop::Unreadable`] when `input` can't be read, or when `text` would hold more than
/// `limit` bytes.
fn read_line(input: &mut impl Input, text: &mut Vec<u8>, limit: u32) -> Result<bool, Stop> {
    let limit_len = usize::try_from(limit).unwrap_or(usize::MAX);
    let joined = text.len() + usize::from(!text.is_empty());
    // The line may hold the room left, its line feed, and one byte more, which tells that it is
    // longer than the room.
    let room = u64::try_from(limit_len.saturating_sub(joined)).unwrap_or(u64::MAX);
    let mut line = Vec::new();
    let read = input
        .read_line(&mut line, room.saturating_add(2))
        .map_err(|error| {
            Stop::Unreadable(format!("lunaferra: cannot read standard input: {error}\n"))
        })?;
    if read == 0 {
        return Ok(false);
    }
    let line = line.strip_suffix(b"\n").unwrap_or(&line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if !text.is_empty() {
        text.push(b'\n');
    }
    text.extend_from_slice(line);
    if text.len() > limit_len {
        return Err(Stop::Unreadable(run::longer(
            "standard input",
            "input",
            limit,
        )));
    }
    Ok(true)
}

/// The chunks the prompt has run, so that an error in a function one of them defined shows its
/// line. It keeps as many of the newest chunks as its limit of bytes holds, which, as no chunk
/// holds more than the limit, always takes the newest one.
#[derive(Debug)]
struct History {
    /// The chunks, oldest first.
    entries: VecDeque<Entry>,
    /// The bytes of code the entries hold.
    bytes: usize,
    /// The most bytes of code to keep.
    limit: usize,
}

/// A chunk that the prompt ran.
#[derive(Debug)]
struct Entry {
    /// Its name, such as `=<stdin-3>`.
    chunk: Vec<u8>,
    /// The name its errors show, such as `<stdin-3>`.
    name: PathBuf,
    /// Its code, as it was typed.
    code: Vec<u8>,
    /// How many bytes the prompt put before the code.
    skip: usize,
}

impl History {
    /// Returns an empty history that keeps at most `limit` bytes of code.
    fn new(limit: u32) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
        }
    }

    /// Adds the chunk named `chunk`, whose code is `code`, after `skip` bytes the prompt put
    /// before it, and drops the oldest chunks that pass the limit.
    fn push(&mut self, chunk: Vec<u8>, code: Vec<u8>, skip: usize) {
        let name = PathBuf::from(String::from_utf8_lossy(&chunk[1..]).into_owned());
        self.bytes = self.bytes.saturating_add(code.len());
        self.entries.push_back(Entry {
            chunk,
            name,
            code,
            skip,
        });
        while self.bytes > self.limit {
            let oldest = self.entries.pop_front().map_or(0, |entry| entry.code.len());
            self.bytes = self.bytes.saturating_sub(oldest);
        }
    }

    /// Returns the source of each chunk kept, which an error's location may point into.
    fn sources(&self) -> impl Iterator<Item = Source<'_>> {
        self.entries.iter().map(|entry| Source {
            chunk: &entry.chunk,
            name: &entry.name,
            code: &entry.code,
            skip: entry.skip,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, BufRead, Read};
    use std::ops::ControlFlow;
    use std::rc::Rc;

    use lunaferra::{Error, Lua, Options};

    use super::{Input, Reading, Stop, read_to_line_end, reading, session, session_table};
    use crate::args::Start;

    impl Input for &[u8] {
        fn read_line(&mut self, line: &mut Vec<u8>, limit: u64) -> io::Result<usize> {
            Read::by_ref(self).take(limit).read_until(b'\n', line)
        }
    }

    /// An input whose every read fails.
    struct Broken;

    impl Input for Broken {
        fn read_line(&mut self, _line: &mut Vec<u8>, _limit: u64) -> io::Result<usize> {
            Err(io::Error::other("broken"))
        }
    }

    /// What a session ended with, what went to standard output, the state's output and the
    /// values in order, and what went to standard error.
    type Ended = (Result<(), Stop>, String, String);

    /// Runs a session of the prompt in a trusted state on `input`, with chunks of at most `limit`
    /// bytes.
    fn session_of(input: &mut impl Input, limit: u32) -> Ended {
        let mut lua = Lua::new(Options::trusted()).expect("a state");
        let printed: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&printed);
        lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        let env = session_table(&mut lua).expect("the session's table");
        let mut err = Vec::new();
        let ended = session(
            &mut lua,
            &env,
            input,
            &mut |text: &[u8]| {
                printed.borrow_mut().extend_from_slice(text);
                ControlFlow::Continue(())
            },
            &mut err,
            limit,
        );
        let out = String::from_utf8(printed.take()).expect("UTF-8");
        (ended, out, String::from_utf8(err).expect("UTF-8"))
    }

    /// Runs a session of the prompt on `input`, with chunks of at most 16 MB.
    fn prompt(input: &str) -> Ended {
        session_of(&mut input.as_bytes(), 16 * 1024 * 1024)
    }

    fn ended(out: &str, err: &str) -> Ended {
        (Ok(()), out.to_owned(), err.to_owned())
    }

    #[test]
    fn reads_to_the_end_of_a_line_at_most_as_a_terminal_does() {
        let mut input = &b"one\ntwo\nlast"[..];
        let mut buffer = [0; 3];
        let mut reads = Vec::new();
        loop {
            let read = read_to_line_end(&mut input, &mut buffer).unwrap();
            reads.push(buffer[..read].to_vec());
            if read == 0 {
                break;
            }
        }
        assert_eq!(
            reads,
            [&b"one"[..], b"\n", b"two", b"\n", b"las", b"t", b""]
        );
    }

    #[test]
    fn starts_the_prompt_as_its_option_and_the_input_say() {
        assert_eq!(reading(Start::Always, false), Reading::Prompt);
        assert_eq!(reading(Start::Always, true), Reading::Prompt);
        assert_eq!(reading(Start::OnTerminal, true), Reading::Prompt);
        assert_eq!(reading(Start::OnTerminal, false), Reading::Script);
    }

    #[test]
    fn keeps_a_name_one_chunk_assigns_for_the_next() {
        assert_eq!(prompt("x = 1\nx + 1\n"), ended("2\n", ">>> >>> >>> \n"));
    }

    #[test]
    fn continues_a_chunk_that_ends_inside_a_function_body() {
        assert_eq!(
            prompt("function f()\n  return 40 + 2\nend\nf()\n"),
            ended("42\n", ">>> ... ... >>> >>> \n")
        );
    }

    #[test]
    fn tries_a_chunk_of_several_lines_as_an_expression_too() {
        assert_eq!(prompt("(1 +\n2)\n"), ended("3\n", ">>> ... >>> \n"));
    }

    #[test]
    fn writes_every_value_as_r_writes_it_separated_by_tabs() {
        assert_eq!(
            prompt("'hi', 2, nil, 1.5, true\nprint('x')\nreturn 3\nlocal y = 4\n"),
            ended(
                "\"hi\"\t2\tnil\t1.5\ttrue\nx\n3\n",
                ">>> >>> >>> >>> >>> \n"
            )
        );
    }

    #[test]
    fn leaves_functions_their_own_locals_and_the_state_s_globals_alone() {
        assert_eq!(
            prompt("x = 1\nfunction f() x = 2 return x end\nf(), x, rawget(_G, 'x')\n"),
            ended("2\t1\tnil\n", ">>> >>> >>> >>> \n")
        );
    }

    #[test]
    fn shows_a_runtime_error_with_its_line_and_goes_on() {
        assert_eq!(
            prompt("print(t.x)\nlocal t\nt.x = 1\n1\n"),
            ended(
                "1\n",
                ">>> <stdin-1>:1: attempt to index a nil value (global 't')\n\
                 \x20--> <stdin-1>:1:7\n\
                 1 | print(t.x)\n\
                 \x20 |       ^\n\
                 >>> >>> <stdin-3>:1: attempt to index a nil value (global 't')\n\
                 \x20--> <stdin-3>:1:1\n\
                 1 | t.x = 1\n\
                 \x20 | ^\n\
                 >>> >>> \n"
            )
        );
    }

    #[test]
    fn shows_an_error_in_a_function_an_earlier_chunk_defined_at_that_chunk_s_line() {
        assert_eq!(
            prompt("function g()\n  return nil + 1\nend\ng()\n"),
            ended(
                "",
                ">>> ... ... >>> <stdin-1>:2: attempt to perform arithmetic on a nil value\n\
                 \x20--> <stdin-1>:2:10\n\
                 2 |   return nil + 1\n\
                 \x20 |          ^^^^^^^\n\
                 >>> \n"
            )
        );
    }

    #[test]
    fn forgets_the_oldest_chunks_past_the_limit() {
        // The three chunks hold 31, 12, and 3 bytes. Under a limit of 45, the first is gone
        // when its function raises the error, which then shows no line.
        let input = "function g() return nil + 1 end\ny = 22222222\ng()\n";
        assert_eq!(
            session_of(&mut input.as_bytes(), 45),
            ended(
                "",
                ">>> >>> >>> <stdin-1>:1: attempt to perform arithmetic on a nil value\n>>> \n"
            )
        );
        // Under a limit of 46, which holds all three, it shows the line.
        assert_eq!(
            session_of(&mut input.as_bytes(), 46),
            ended(
                "",
                ">>> >>> >>> <stdin-1>:1: attempt to perform arithmetic on a nil value\n\
                 \x20--> <stdin-1>:1:21\n\
                 1 | function g() return nil + 1 end\n\
                 \x20 |                     ^^^^^^^\n\
                 >>> \n"
            )
        );
    }

    #[test]
    fn shows_a_hint_for_a_misspelled_name_from_the_state_s_globals() {
        assert_eq!(
            prompt("prnt(1)\n"),
            ended(
                "",
                ">>> <stdin-1>:1: attempt to call a nil value (global 'prnt')\n\
                 \x20--> <stdin-1>:1:1\n\
                 1 | prnt(1)\n\
                 \x20 | ^^^^\n\
                 \x20 = hint: did you mean `print`?\n\
                 >>> \n"
            )
        );
    }

    #[test]
    fn reports_a_syntax_error_and_goes_on() {
        assert_eq!(
            prompt("x = = 1\n2\n"),
            ended(
                "2\n",
                ">>> <stdin-1>:1: unexpected symbol near '='\n>>> >>> \n"
            )
        );
    }

    #[test]
    fn reports_a_chunk_that_the_input_ends_inside() {
        assert_eq!(
            prompt("function f()\n"),
            ended("", ">>> ... <stdin-1>:1: 'end' expected near <eof>\n>>> \n")
        );
    }

    #[test]
    fn shows_the_error_that_writing_a_value_raises() {
        assert_eq!(
            prompt("setmetatable({}, {__tostring = function() error('no', 0) end}), 1\n2\n"),
            ended("2\n", ">>> no\n>>> >>> \n")
        );
    }

    #[test]
    fn reads_lines_that_end_with_a_carriage_return_or_not_at_all() {
        assert_eq!(
            prompt("x = 1\r\nx\r\nx + 1"),
            ended("1\n2\n", ">>> >>> >>> >>> \n")
        );
    }

    /// Runs a session of the prompt in `lua` on `input`, writing values to `out`, and returns how
    /// it ended and what went to standard error.
    fn session_in(
        lua: &mut Lua,
        input: &[u8],
        out: &mut impl FnMut(&[u8]) -> ControlFlow<()>,
    ) -> (Result<(), Stop>, String) {
        let env = session_table(lua).expect("the session's table");
        let mut err = Vec::new();
        let ended = session(lua, &env, &mut &input[..], out, &mut err, 1024);
        (ended, String::from_utf8(err).expect("UTF-8"))
    }

    #[test]
    fn stops_when_writing_a_value_stops_the_script() {
        let mut lua = Lua::new(Options::trusted()).expect("a state");
        let mut values = Vec::new();
        let ended = session_in(&mut lua, b"1\n2\n", &mut |text: &[u8]| {
            values.push(text.to_vec());
            ControlFlow::Break(())
        });
        assert_eq!(ended, (Err(Stop::Error(Error::Stopped)), ">>> ".to_owned()));
        assert_eq!(values, [b"1\n".to_vec()]);
    }

    #[test]
    fn stops_when_the_state_s_output_stops_the_script() {
        let mut lua = Lua::new(Options::trusted()).expect("a state");
        let printed: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&printed);
        lua.set_output_sink(move |text: &[u8]| {
            sink.borrow_mut().extend_from_slice(text);
            ControlFlow::Break(())
        });
        let mut values = Vec::new();
        let ended = session_in(
            &mut lua,
            b"1\nprint(2, 3)\nprint(4)\n",
            &mut |text: &[u8]| {
                values.push(text.to_vec());
                ControlFlow::Continue(())
            },
        );
        assert_eq!(
            ended,
            (Err(Stop::Error(Error::Stopped)), ">>> >>> ".to_owned())
        );
        assert_eq!(values, [b"1\n".to_vec()]);
        assert_eq!(*printed.borrow(), b"2");
    }

    #[test]
    fn stops_at_os_exit_with_its_status() {
        assert_eq!(
            prompt("print(1)\nos.exit(3)\nprint(2)\n"),
            (
                Err(Stop::Error(Error::Exit {
                    status: 3,
                    close: false
                })),
                "1\n".to_owned(),
                ">>> >>> ".to_owned()
            )
        );
    }

    #[test]
    fn reads_a_chunk_of_the_limit_and_refuses_one_a_byte_longer() {
        let longer = Err(Stop::Unreadable(
            "lunaferra: cannot read standard input: the input is longer than the limit of 16 \
             bytes\n"
                .to_owned(),
        ));
        // 12 bytes, a line feed, and 3 bytes make 16.
        let input = "function f()\nend\nf()\n";
        assert_eq!(
            session_of(&mut input.as_bytes(), 16),
            ended("", ">>> ... >>> >>> \n")
        );
        let input = "function f()\nend \n";
        assert_eq!(
            session_of(&mut input.as_bytes(), 16),
            (longer.clone(), String::new(), ">>> ... ".to_owned())
        );
        let input = "1234567890123456\n12345678901234567\n";
        assert_eq!(
            session_of(&mut input.as_bytes(), 16),
            (
                longer,
                "1234567890123456\n".to_owned(),
                ">>> >>> ".to_owned()
            )
        );
    }

    #[test]
    fn reports_an_input_that_cannot_be_read() {
        assert_eq!(
            session_of(&mut Broken, 16),
            (
                Err(Stop::Unreadable(
                    "lunaferra: cannot read standard input: broken\n".to_owned()
                )),
                String::new(),
                ">>> ".to_owned()
            )
        );
    }
}
