//! Runs a case's script or saved input through `lunaferra`'s API, and checks what it printed, as
//! the conformance runner in `crates/lunaferra/tests/conformance.rs` does.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Duration;

use lunaferra::{ChunkMode, Clock, Libraries, Limits, Lua, Options};

use crate::files::{Embedded, FolderLoader};

/// The limits a saved fuzz input runs under: those of the fuzzer's `interpreter` target, 1 MB of
/// memory and 10,000 instructions and work units, so an input that loops forever ends at once.
const INPUT_LIMITS: Limits = Limits::none().memory(1 << 20).instructions(10_000);

/// Why opening a state can't fail here: `Lua::new` fails only when the system refuses memory, and
/// then the module can't go on.
const OPENS: &str = "a state opens unless the system refuses memory";

/// The clock of every state the module makes: always at the Unix epoch, since no script it runs
/// reads the time. A state in a browser has no clock of its own, and without one its `os` library
/// would lack the time functions, so it would hold fewer values, and count fewer bytes, than the
/// conformance runner's states, whose clock is the standard library's.
#[derive(Debug)]
struct Epoch;

impl Clock for Epoch {
    fn time(&self) -> i64 {
        0
    }

    fn processor_time(&self) -> Duration {
        Duration::ZERO
    }
}

/// What one run of a script printed, and its collection log, one line for each collection.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) output: Vec<u8>,
    pub(crate) log: String,
}

/// The output and the warnings' switch that a run's sinks share.
#[derive(Debug)]
struct Printed {
    output: Vec<u8>,
    warnings_on: bool,
}

impl Printed {
    /// Takes `warning` as `lua -W` does: `@on` and `@off` turn warnings on and off, any other
    /// warning that starts with `@` is ignored, and the rest go into the output while warnings are
    /// on, after `Lua warning: ` and before a line feed.
    fn warn(&mut self, warning: &[u8]) {
        match warning {
            b"@on" => self.warnings_on = true,
            b"@off" => self.warnings_on = false,
            [b'@', ..] => {}
            _ if self.warnings_on => {
                self.output.extend_from_slice(b"Lua warning: ");
                self.output.extend_from_slice(warning);
                self.output.push(b'\n');
            }
            _ => {}
        }
    }
}

/// Checks the script at `path`, whose text is `source`: two runs, which must print `expected`,
/// hold no memory address, and give the same collection log, which must be `stored`, a
/// conformance script's stored log, when there is one. Returns what failed.
pub(crate) fn script(
    files: &'static [Embedded],
    path: &'static str,
    source: &[u8],
    expected: &[u8],
    stored: Option<&[u8]>,
) -> Result<(), String> {
    let mut runs = Vec::with_capacity(2);
    for _ in 0..2 {
        runs.push(run(files, path, source)?);
    }
    compare(&runs, expected, stored)
}

/// Runs the script at `path`, whose text is `source`, in a fresh state with hash seed 0, every
/// library, and no limits, whose `package` loader gives the embedded files of the script's folder,
/// under the chunk name `@` and its file name alone. Returns what it printed, its warnings
/// included, and its collection log, or the error that stopped it, with what it had printed.
pub(crate) fn run(
    files: &'static [Embedded],
    path: &'static str,
    source: &[u8],
) -> Result<Run, String> {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let printed = Rc::new(RefCell::new(Printed {
        output: Vec::new(),
        warnings_on: true,
    }));
    let options = Options::default()
        .hash_seed(0)
        .limits(Limits::none())
        .clock(Epoch)
        .libraries(Libraries::ALL)
        .loader(FolderLoader { files, folder });
    let mut lua = Lua::new(options).expect(OPENS);
    lua.record_collections();
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().output.extend_from_slice(text));
    let sink = Rc::clone(&printed);
    lua.set_warning_sink(move |warning| sink.borrow_mut().warn(warning));
    let ran = lua.load(source).name(format!("@{file}")).exec();
    let log = lua
        .collections()
        .iter()
        .fold(String::new(), |mut log, collection| {
            writeln!(log, "{collection}").expect("a string takes any text");
            log
        });
    // Dropping the state runs the finalizers of the objects still marked, which may print.
    drop(lua);
    let output = std::mem::take(&mut printed.borrow_mut().output);
    match ran {
        Ok(()) => Ok(Run { output, log }),
        Err(error) => Err(format!(
            "stopped with: {error}\nafter printing:\n{}",
            String::from_utf8_lossy(&output)
        )),
    }
}

/// Runs a saved fuzz input once in a fresh state with hash seed 0, every library, and
/// [`INPUT_LIMITS`], as a precompiled chunk when `binary` is set and as source text otherwise. Any
/// error the input raises is a pass, since a saved input must only run without a crash, which
/// stops the whole module instead, so the case's line never comes.
pub(crate) fn input(bytes: &[u8], binary: bool) {
    let options = Options::default()
        .hash_seed(0)
        .limits(INPUT_LIMITS)
        .clock(Epoch)
        .libraries(Libraries::ALL);
    let mut lua = Lua::new(options).expect(OPENS);
    let mode = if binary {
        ChunkMode::Binary
    } else {
        ChunkMode::Text
    };
    // An input may raise any error: it passes when it runs without a crash.
    let _ = lua.load(bytes).name("=fuzz").mode(mode).exec();
}

/// Compares `runs`, the runs of one script, with `expected`, what each must print, and with
/// `stored`, the stored log that the first must give, when there is one. Returns what failed.
pub(crate) fn compare(runs: &[Run], expected: &[u8], stored: Option<&[u8]>) -> Result<(), String> {
    for run in runs {
        if run.output != expected {
            return Err(first_difference(&run.output, expected));
        }
        if holds_an_address(&run.output) {
            return Err("the output holds a memory address".to_owned());
        }
    }
    if let Some(pair) = runs.windows(2).find(|pair| pair[0].log != pair[1].log) {
        return Err(format!(
            "two runs gave different collection logs:\n{}\n{}",
            pair[0].log, pair[1].log
        ));
    }
    if let (Some(stored), Some(first)) = (stored, runs.first())
        && stored != first.log.as_bytes()
    {
        return Err(format!(
            "the collection log differs from the stored one\nstored:\n{}\nlogged:\n{}",
            String::from_utf8_lossy(stored),
            first.log
        ));
    }
    Ok(())
}

/// Returns whether `output` holds a memory address: `0x` and 12 or more hexadecimal digits.
fn holds_an_address(output: &[u8]) -> bool {
    output.windows(2).enumerate().any(|(start, pair)| {
        pair == b"0x"
            && output[start + 2..]
                .iter()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count()
                >= 12
    })
}

/// Returns the first line where `printed` and `expected` differ, numbered from 1, with the line
/// of each, or `None` past its end.
fn first_difference(printed: &[u8], expected: &[u8]) -> String {
    let lines = |text: &[u8]| -> Vec<String> {
        text.split_inclusive(|&byte| byte == b'\n')
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect()
    };
    let (printed, expected) = (lines(printed), lines(expected));
    let index = (0..printed.len().max(expected.len()))
        .find(|&index| printed.get(index) != expected.get(index))
        .unwrap_or(0);
    format!(
        "line {}: printed {:?}, expected {:?}",
        index + 1,
        printed.get(index),
        expected.get(index)
    )
}

#[cfg(test)]
mod tests {
    use super::{Printed, Run, compare, holds_an_address, input, run, script};
    use crate::files::Embedded;

    const NONE: &[Embedded] = &[];

    fn printed(output: &str, log: &str) -> Run {
        Run {
            output: output.as_bytes().to_vec(),
            log: log.to_owned(),
        }
    }

    #[test]
    fn a_run_gives_what_the_script_printed_and_its_collection_log() {
        let source = b"print('one')\nwarn('two')\ncollectgarbage()\n";
        let ran = run(NONE, "tests/a.lua", source).unwrap();
        assert_eq!(
            String::from_utf8(ran.output).unwrap(),
            "one\nLua warning: two\n"
        );
        let quiet = run(NONE, "tests/a.lua", b"").unwrap();
        assert_eq!(ran.log.lines().count(), quiet.log.lines().count() + 1);
    }

    #[test]
    fn a_runs_clock_stays_at_the_unix_epoch() {
        let ran = run(
            NONE,
            "a.lua",
            b"print(os.time(), os.clock(), os.date('!%F %T'))",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(ran.output).unwrap(),
            "0\t0.0\t1970-01-01 00:00:00\n"
        );
    }

    #[test]
    fn a_run_names_the_chunk_after_the_file_alone() {
        let ran = run(NONE, "tests/a/b.lua", b"error('stop')");
        assert_eq!(
            ran,
            Err("stopped with: b.lua:1: stop\nafter printing:\n".to_owned())
        );
        let ran = run(NONE, "c.lua", b"print('before') error('stop')");
        assert_eq!(
            ran,
            Err("stopped with: c.lua:1: stop\nafter printing:\nbefore\n".to_owned())
        );
    }

    #[test]
    fn a_run_requires_the_modules_of_the_scripts_folder() {
        static FILES: &[Embedded] = &[Embedded {
            path: "tests/a/m/init.lua",
            bytes: b"return 'found ' + ...",
        }];
        let ran = run(FILES, "tests/a/s.lua", b"print(require('m'))");
        assert_eq!(
            String::from_utf8(ran.unwrap().output).unwrap(),
            "found m\t./m/init.lua\n"
        );
    }

    #[test]
    fn a_script_passes_when_two_runs_print_what_it_expects_and_give_its_stored_log() {
        let log = run(NONE, "a.lua", b"print('one')").unwrap().log;
        assert_eq!(
            script(
                NONE,
                "a.lua",
                b"print('one')",
                b"one\n",
                Some(log.as_bytes())
            ),
            Ok(())
        );
    }

    #[test]
    fn a_script_fails_when_a_run_stops_with_an_error() {
        assert_eq!(
            script(NONE, "a.lua", b"error('stop')", b"", None),
            Err("stopped with: a.lua:1: stop\nafter printing:\n".to_owned())
        );
    }

    #[test]
    fn a_script_fails_with_the_first_line_it_printed_differently() {
        let source = b"print('one')\nprint('two')\n";
        assert_eq!(
            script(NONE, "a.lua", source, b"one\nthree\n", None),
            Err("line 2: printed Some(\"two\\n\"), expected Some(\"three\\n\")".to_owned())
        );
        assert_eq!(
            script(NONE, "a.lua", source, b"one\ntwo\nthree\n", None),
            Err("line 3: printed None, expected Some(\"three\\n\")".to_owned())
        );
    }

    #[test]
    fn a_script_fails_when_its_output_holds_an_address() {
        let runs = [printed("table: 0x5581f1a3c2a0\n", "")];
        assert_eq!(
            compare(&runs, b"table: 0x5581f1a3c2a0\n", None),
            Err("the output holds a memory address".to_owned())
        );
    }

    #[test]
    fn a_script_fails_when_its_two_runs_give_different_logs() {
        let runs = [printed("", "first\n"), printed("", "second\n")];
        assert_eq!(
            compare(&runs, b"", None),
            Err("two runs gave different collection logs:\nfirst\n\nsecond\n".to_owned())
        );
    }

    #[test]
    fn a_conformance_script_fails_when_its_log_differs_from_the_stored_one() {
        let runs = [printed("", "logged\n"), printed("", "logged\n")];
        assert_eq!(
            compare(&runs, b"", Some(b"stored\n")),
            Err(
                "the collection log differs from the stored one\nstored:\nstored\n\nlogged:\n\
                 logged\n"
                    .to_owned()
            )
        );
        assert_eq!(compare(&runs, b"", Some(b"logged\n")), Ok(()));
    }

    #[test]
    fn warnings_go_into_the_output_as_lua_w_writes_them() {
        let mut printed = Printed {
            output: Vec::new(),
            warnings_on: true,
        };
        for warning in [
            &b"first"[..],
            b"@off",
            b"hidden",
            b"@other",
            b"@on",
            b"@",
            b"second",
        ] {
            printed.warn(warning);
        }
        assert_eq!(
            String::from_utf8_lossy(&printed.output),
            "Lua warning: first\nLua warning: second\n"
        );
    }

    #[test]
    fn an_address_is_found_in_output_and_an_id_is_not() {
        assert!(holds_an_address(b"table: 0x5581f1a3c2a0\n"));
        assert!(!holds_an_address(b"table: 0x5581f1a3c2a\n"));
        assert!(!holds_an_address(b"table: #42\n"));
        assert!(!holds_an_address(b"0x"));
    }

    #[test]
    fn an_input_returns_whatever_error_it_raises() {
        input(b"while true do end", false);
        input(b"return 1 +", false);
        input(b"\x1bLua", true);
        input(b"return 1", true);
    }
}
