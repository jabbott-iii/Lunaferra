//! The `os` library, §6.9 of the Lua 5.5 manual: `os.clock`, `date`, `difftime`, and `time`, which
//! read the state's clock, and `os.execute`, `exit`, `getenv`, `remove`, `rename`, `setlocale`, and
//! `tmpname`, which a host grants apart from them, as the [standard library spec] describes. Each
//! is a port of PUC-Rio Lua 5.5.1's `loslib.c`, and returns what PUC-Rio's returns and raises the
//! errors it raises, apart from these differences (ADR-0068):
//!
//! - Local time is the zone the state's clock gives, UTC unless the host's clock gives another.
//! - Without a clock, `os.time` and `os.clock` are absent, and `os.date` needs its time.
//! - The fields of a date table take integers only.
//! - `os.remove`, `os.rename`, and `os.tmpname` follow the file access policy, and `os.execute`
//!   runs a command only under an unrestricted one.
//! - `os.exit` ends no process: it raises [`Error::Exit`], which stops the script for the host.
//! - `os.setlocale` knows only the locale `C`.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use std::env;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::rc::Rc;

use lunaferra_vm::{Arenas, Error, Heap, NativeCall, NativeFunction, Value, Vm, Zone};

use crate::arguments::{
    argument, argument_error, check_integer, check_option, check_string, check_table, opt_integer,
    opt_string, raise, value,
};
use crate::base::{open_library, set};
use crate::date::{self, Fields, Tm};
use crate::files::{Access, FileAccess, Refusal, bytes_of, c_string, path_of, system_error};
use crate::io::open_files;
use crate::string::{push_bytes, text};

/// Which part of the `os` library a state gets, as the sandbox spec's table of libraries splits
/// it: the time functions, on by default, the rest, which a host grants (ADR-0068), or both
/// (ADR-0074: a host grants each part with a flag of its own).
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::Os;
///
/// assert_eq!(Os::default(), Os::Time);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Os {
    /// `os.clock`, `os.date`, `os.difftime`, and `os.time`, which only read the state's clock.
    #[default]
    Time,
    /// The functions that reach outside the state: `os.execute`, `exit`, `getenv`, `remove`,
    /// `rename`, `setlocale`, and `tmpname`, without the time functions.
    System,
    /// Every function of §6.9: the time functions and the rest.
    All,
}

/// The time functions that read the clock, by name, in the order of PUC-Rio Lua 5.5.1's `syslib`.
const CLOCKED: [(&[u8], NativeFunction); 2] = [(b"clock", clock), (b"time", time)];

/// The time functions that need no clock, by name.
const UNCLOCKED: [(&[u8], NativeFunction); 2] = [(b"date", date), (b"difftime", difftime)];

/// The rest of the functions that touch no file, by name.
const REST: [(&[u8], NativeFunction); 3] = [
    (b"exit", exit),
    (b"getenv", getenv),
    (b"setlocale", setlocale),
];

/// The error of a time that `os.time` can't give, PUC-Rio's.
const TIME_UNREPRESENTABLE: &[u8] = b"time result cannot be represented in this installation";

/// The error of a date that `os.date` can't give, PUC-Rio's.
const DATE_UNREPRESENTABLE: &[u8] = b"date result cannot be represented in this installation";

/// The error of `os.clock` and `os.time` when the host took the state's clock away after the
/// library was opened.
const NO_CLOCK: &[u8] = b"no clock";

/// The names of the categories `os.setlocale` takes, in PUC-Rio's order.
const CATEGORIES: [&[u8]; 6] = [
    b"all",
    b"collate",
    b"ctype",
    b"monetary",
    b"numeric",
    b"time",
];

/// The tries `os.tmpname` makes at a name no file has, as glibc's `mkstemp` tries.
const TEMPORARY_TRIES: usize = 100;

/// Puts the `os` library in `vm`: the table `os`, in the table of globals and in the registry's
/// `_LOADED`, as PUC-Rio's `luaopen_os` leaves it, with the functions `os` names. `os.clock` and
/// `os.time` are there only when the state has a clock as the library is opened, since they read
/// it, and `os.remove`, `os.rename`, `os.tmpname`, and `os.execute` reach only the files that
/// `files` allows (ADR-0068).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use std::rc::Rc;
/// use std::time::Duration;
///
/// use lunaferra_stdlib::{FileAccess, Os, open_os};
/// use lunaferra_vm::{Clock, Error, Value, Vm};
///
/// /// A clock stopped at 2000-01-01 00:00:00 UTC.
/// #[derive(Debug)]
/// struct Stopped;
///
/// impl Clock for Stopped {
///     fn time(&self) -> i64 {
///         946_684_800
///     }
///
///     fn processor_time(&self) -> Duration {
///         Duration::ZERO
///     }
/// }
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// vm.set_clock(Some(Rc::new(Stopped)));
/// open_os(&mut vm, Os::Time, FileAccess::NoFiles)?;
/// let chunk = vm.load_text(b"return os.date('%F %T'), os.getenv", b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// if let Value::String(date) = results[0] {
///     assert_eq!(vm.heap().string_bytes(date)?, b"2000-01-01 00:00:00");
/// }
/// assert_eq!(results[1], Value::Nil);
/// # Ok(())
/// # }
/// ```
pub fn open_os(vm: &mut Vm, os: Os, files: FileAccess) -> Result<(), Error> {
    let clocked: &[(&[u8], NativeFunction)] = if vm.clock().is_some() { &CLOCKED } else { &[] };
    let functions: Vec<(&[u8], NativeFunction)> = match os {
        Os::Time => [clocked, &UNCLOCKED].concat(),
        Os::System => REST.to_vec(),
        Os::All => [clocked, &UNCLOCKED, &REST].concat(),
    };
    let files = Rc::new(files);
    open_library(vm, b"os", &functions, 11, |heap, library| {
        if os == Os::Time {
            return Ok(());
        }
        let execute = Rc::clone(&files);
        let remove = Rc::clone(&files);
        let rename = Rc::clone(&files);
        add(heap, library, b"execute", move |call| run(call, &execute))
            .and_then(|()| add(heap, library, b"remove", move |call| delete(call, &remove)))
            .and_then(|()| {
                add(heap, library, b"rename", move |call| {
                    move_file(call, &rename)
                })
            })
            .and_then(|()| add(heap, library, b"tmpname", move |call| tmpname(call, &files)))
    })
}

/// Sets the field `name` of `library` to a new native function that runs `closure`.
pub(crate) fn add(
    heap: &mut Heap,
    library: Value,
    name: &[u8],
    closure: impl Fn(&mut NativeCall<'_>) -> Result<(), Error> + 'static,
) -> Result<(), Error> {
    heap.create_native_closure(closure).and_then(|native| {
        let set = set(heap, library, name, native);
        heap.release(native).and(set)
    })
}

/// Returns the zone of the state's clock at `time`, or UTC without a clock.
fn zone_at(call: &NativeCall<'_>, time: i64) -> Zone {
    call.clock().map_or(Zone::UTC, |clock| clock.zone(time))
}

/// `os.clock()`: returns the processor time the state's clock counts, in seconds, to the
/// microsecond, as C's `clock` counts it.
fn clock(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let micros = call.clock().map(|clock| clock.processor_time().as_micros());
    match micros {
        Some(micros) => call.push(Value::Float(micros as f64 / 1_000_000.0)),
        None => Err(raise(call, NO_CLOCK)),
    }
}

/// `os.date([format [, time]])`: returns `time`, or the clock's time, written by `format`, by
/// default `%c`, in local time, or in UTC when `format` starts with `!`; or as a date table when
/// `format` is `*t` or `!*t`.
fn date(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let format = opt_string(call, 1)?.map_or_else(
        || b"%c".to_vec(),
        |handle| text(call.heap(), handle).to_vec(),
    );
    let time = if matches!(argument(call, 2), None | Some(Value::Nil))
        && let Some(clock) = call.clock()
    {
        clock.time()
    } else {
        check_integer(call, 2)?
    };
    let (universal, spec) = match format.split_first() {
        Some((b'!', spec)) => (true, spec),
        _ => (false, format.as_slice()),
    };
    let tm = if universal {
        date::utc(time)
    } else {
        date::local(time, &zone_at(call, time))
    };
    let Some(tm) = tm else {
        return Err(raise(call, DATE_UNREPRESENTABLE));
    };
    if c_string(spec) == b"*t" {
        return call
            .heap()
            .create_table(0, 9)
            .and_then(|table| call.push(table).map(|()| table))
            .and_then(|table| fill(call, table, &tm, Store::Raw));
    }
    let mut made = 0_usize;
    let written = date::format(spec, &tm, |bytes| {
        made = made.saturating_add(bytes);
        call.heap().spend(bytes).and_then(|()| {
            call.heap()
                .make_room(u64::try_from(made).unwrap_or(u64::MAX))
        })
    })?;
    match written {
        Ok(text) => push_bytes(call, &text),
        Err(conversion) => {
            let message = [&b"invalid conversion specifier '"[..], &conversion, b"'"].concat();
            Err(argument_error(call, 1, &message))
        }
    }
}

/// How [`fill`] sets a date table's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Store {
    /// As `lua_setfield` sets them, through `__newindex`.
    Indexed,
    /// In a new table, which has no metatable.
    Raw,
}

/// Sets the fields of the date table `table` from `tm`, as PUC-Rio's `setallfields` sets them.
fn fill(call: &mut NativeCall<'_>, table: Value, tm: &Tm, store: Store) -> Result<(), Error> {
    let fields: [(&[u8], Value); 9] = [
        (b"year", Value::Integer(tm.year)),
        (b"month", Value::Integer(tm.month)),
        (b"day", Value::Integer(tm.day)),
        (b"hour", Value::Integer(tm.hour)),
        (b"min", Value::Integer(tm.minute)),
        (b"sec", Value::Integer(tm.second)),
        (b"yday", Value::Integer(tm.yday + 1)),
        (b"wday", Value::Integer(tm.wday + 1)),
        (b"isdst", Value::Boolean(tm.dst)),
    ];
    fields
        .into_iter()
        .try_for_each(|(name, field)| match store {
            Store::Raw => set(call.heap(), table, name, field),
            Store::Indexed => call.heap().create_string(name).and_then(|key| {
                let set = call.set_index(table, key, field);
                call.heap().release(key).and(set)
            }),
        })
}

/// `os.difftime(t2, t1)`: returns the seconds from `t1` to `t2`, as a float, the exact difference
/// rounded once, as glibc's `difftime` gives it.
#[expect(
    clippy::cast_precision_loss,
    reason = "the difference rounds to the nearest float, as difftime rounds it"
)]
fn difftime(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let later = check_integer(call, 1)?;
    let earlier = check_integer(call, 2)?;
    call.push(Value::Float(
        (i128::from(later) - i128::from(earlier)) as f64,
    ))
}

/// `os.time([table])`: returns the clock's time, or the time of the local date that `table` gives,
/// whose fields it sets to that date's, each in its range, as PUC-Rio's `os_time` does.
fn time(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if matches!(argument(call, 1), None | Some(Value::Nil)) {
        let now = call.clock().map(|clock| clock.time());
        return match now {
            Some(-1) => Err(raise(call, TIME_UNREPRESENTABLE)),
            Some(now) => call.push(Value::Integer(now)),
            None => Err(raise(call, NO_CLOCK)),
        };
    }
    let table = Value::Table(check_table(call, 1)?);
    let fields = Fields {
        year: field(call, table, b"year", None, 1900)?,
        month: field(call, table, b"month", None, 1)?,
        day: field(call, table, b"day", None, 0)?,
        hour: field(call, table, b"hour", Some(12), 0)?,
        minute: field(call, table, b"min", Some(0), 0)?,
        second: field(call, table, b"sec", Some(0), 0)?,
        dst: flag(call, table, b"isdst")?,
    };
    let made = {
        let clock = call.clock();
        date::make_time(fields, |time| {
            clock.map_or(Zone::UTC, |clock| clock.zone(time))
        })
    };
    let Some((time, tm)) = made else {
        return Err(raise(call, TIME_UNREPRESENTABLE));
    };
    fill(call, table, &tm, Store::Indexed)?;
    if time == -1 {
        return Err(raise(call, TIME_UNREPRESENTABLE));
    }
    call.push(Value::Integer(time))
}

/// Returns the field `name` of the date table `table`, read through `__index`, less `delta`, as
/// PUC-Rio's `getfield` reads it, but only from an integer (ADR-0068): `default` when it is `nil`,
/// or else `field 'name' missing in date table` without one, `field 'name' is not an integer` for
/// any other value, and `field 'name' is out-of-bound` when the result doesn't fit in a C `int`.
fn field(
    call: &mut NativeCall<'_>,
    table: Value,
    name: &[u8],
    default: Option<i32>,
    delta: i64,
) -> Result<i32, Error> {
    let found = call.heap().create_string(name).and_then(|key| {
        let found = call.index(table, key);
        call.heap().release(key).and(found)
    })?;
    let problem: &[u8] = match (found, default) {
        (Value::Integer(n), _) => match n.checked_sub(delta).map(i32::try_from) {
            Some(Ok(n)) => return Ok(n),
            _ => b"' is out-of-bound",
        },
        (Value::Nil, Some(default)) => return Ok(default),
        (Value::Nil, None) => b"' missing in date table",
        _ => b"' is not an integer",
    };
    let message = [&b"field '"[..], name, problem].concat();
    let error = raise(call, &message);
    call.heap().release(found).and(Err(error))
}

/// Returns the truth of the field `name` of the date table `table`, read through `__index`, as an
/// `if` tests it (ADR-0025), or `None` when it is `nil`, as PUC-Rio's `getboolfield` reads it.
fn flag(call: &mut NativeCall<'_>, table: Value, name: &[u8]) -> Result<Option<bool>, Error> {
    let found = call.heap().create_string(name).and_then(|key| {
        let found = call.index(table, key);
        call.heap().release(key).and(found)
    })?;
    if found == Value::Nil {
        return Ok(None);
    }
    let truth = call.truth(found);
    call.heap().release(found).and(truth).map(Some)
}

/// `os.exit([code [, close]])`: stops the script, which ends no process, with [`Error::Exit`]: the
/// status 0 for `true`, 1 for `false`, or `code`'s low 32 bits, as C's cast to an `int` keeps them,
/// by default 0, and whether to close the state first, by `close`'s truth (ADR-0068). What the
/// buffer of each file the state's scripts opened holds is written first, as C's `exit` flushes
/// every stream, so a host that ends its process without dropping the state loses none of it.
fn exit(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let status = match argument(call, 1) {
        Some(Value::Boolean(success)) => i32::from(!success),
        _ => c_int(opt_integer(call, 1, 0)?),
    };
    let close = call.truth(value(call, 2))?;
    call.registry()
        .and_then(|registry| open_files(call.heap(), registry))
        .and_then(|files| {
            if let Some(files) = files {
                files.flush();
            }
            Err(Error::Exit { status, close })
        })
}

/// Returns `n` cast to a C `int`, which keeps its low 32 bits.
#[expect(
    clippy::cast_possible_truncation,
    reason = "C's cast of the status to an int keeps its low 32 bits"
)]
const fn c_int(n: i64) -> i32 {
    n as i32
}

/// `os.getenv(name)`: returns the value of the process's environment variable `name`, up to its
/// first zero byte, or `nil` when it has none.
fn getenv(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let name = check_string(call, 1)?;
    let name = path_of(text(call.heap(), name));
    match name.ok().and_then(|name| env::var_os(name.as_os_str())) {
        Some(found) => push_bytes(call, &bytes_of(&found)),
        None => call.push(Value::Nil),
    }
}

/// `os.setlocale([locale [, category]])`: returns `C`, the one locale Lunaferra knows, when
/// `locale` is absent, or names it as `C`, `POSIX`, or the empty string, the native locale; and
/// `nil` for any other locale (ADR-0068).
fn setlocale(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let locale = opt_string(call, 1)?;
    check_option(call, 2, Some(b"all"), &CATEGORIES)?;
    let known = match locale {
        None => true,
        Some(locale) => matches!(c_string(text(call.heap(), locale)), b"" | b"C" | b"POSIX"),
    };
    if known {
        push_bytes(call, b"C")
    } else {
        call.push(Value::Nil)
    }
}

/// Raises the argument error of argument `n` for a refusal of the policy's, or, for the system's
/// error, pushes what PUC-Rio's `luaL_fileresult` returns, with `name` before its message.
pub(crate) fn refused(
    call: &mut NativeCall<'_>,
    n: usize,
    refusal: Refusal,
    name: Option<&[u8]>,
) -> Result<(), Error> {
    match refusal.problem() {
        Ok(problem) => Err(argument_error(call, n, problem)),
        Err(error) => file_result(call, Err(error), name),
    }
}

/// Pushes what PUC-Rio Lua 5.5.1's `luaL_fileresult` returns for `result`: `true`, or `nil`, the
/// system's message, after `name` and `: ` when there is a name, and its error number.
pub(crate) fn file_result(
    call: &mut NativeCall<'_>,
    result: io::Result<()>,
    name: Option<&[u8]>,
) -> Result<(), Error> {
    match result {
        Ok(()) => call.push(Value::Boolean(true)),
        Err(error) => {
            let (message, number) = system_error(&error);
            let message = match name {
                Some(name) => [name, b": ", &message].concat(),
                None => message,
            };
            call.push(Value::Nil)
                .and_then(|()| push_bytes(call, &message))
                .and_then(|()| call.push(Value::Integer(number)))
        }
    }
}

/// Pushes what PUC-Rio Lua 5.5.1's `luaL_execresult` returns for a command that ended with
/// `status`: `true` or `nil`, then `exit` and its exit status, or `signal` and the signal that
/// ended it; or what `luaL_fileresult` returns for the error that kept it from running.
pub(crate) fn exec_result(
    call: &mut NativeCall<'_>,
    status: io::Result<ExitStatus>,
) -> Result<(), Error> {
    match status {
        Ok(status) => {
            let (what, code) = ending(status);
            let success = what == b"exit" && code == 0;
            call.push(if success {
                Value::Boolean(true)
            } else {
                Value::Nil
            })
            .and_then(|()| push_bytes(call, what))
            .and_then(|()| call.push(Value::Integer(i64::from(code))))
        }
        Err(error) => file_result(call, Err(error), None),
    }
}

/// Returns how a command that `status` says ended: `exit` and its exit status, or `signal` and
/// the signal that ended it.
#[cfg(unix)]
fn ending(status: ExitStatus) -> (&'static [u8], i32) {
    use std::os::unix::process::ExitStatusExt;
    status.code().map_or_else(
        || (&b"signal"[..], status.signal().unwrap_or_default()),
        |code| (&b"exit"[..], code),
    )
}

/// Returns `exit` and the exit status of a command that `status` says ended. No signal ends a
/// process outside Unix, so each one ends with an exit status.
#[cfg(not(unix))]
fn ending(status: ExitStatus) -> (&'static [u8], i32) {
    (&b"exit"[..], status.code().unwrap_or_default())
}

/// Returns a command that runs `command`, up to its first zero byte, in the system's shell, as C's
/// `system` and `popen` run it: `/bin/sh -c` outside Windows, and `cmd /C` on Windows.
pub(crate) fn shell(command: &[u8]) -> io::Result<Command> {
    path_of(c_string(command)).map(|command| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut shell = Command::new("cmd");
            shell.arg("/C").raw_arg(command.as_os_str());
            shell
        }
        #[cfg(not(windows))]
        {
            let mut shell = Command::new("/bin/sh");
            shell.arg("-c").arg(command.as_os_str());
            shell
        }
    })
}

/// Returns whether the system has a shell for `os.execute` and `io.popen`, as C's `system(NULL)`
/// tells: whether `/bin/sh` exists.
#[cfg(not(windows))]
fn has_shell() -> bool {
    Path::new("/bin/sh").exists()
}

/// Returns `true`: Windows always has `cmd`.
#[cfg(windows)]
const fn has_shell() -> bool {
    true
}

/// `os.execute([command])`: runs `command` in the system's shell, with the process's own standard
/// streams, and returns what PUC-Rio's `luaL_execresult` returns for it; without a command, returns
/// whether there is a shell. Only an unrestricted policy reaches one (ADR-0068).
fn run(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    let command = opt_string(call, 1)?;
    let Some(command) = command else {
        return call.push(Value::Boolean(files.unrestricted().is_ok() && has_shell()));
    };
    if let Err(refusal) = files.unrestricted() {
        return refused(call, 1, refusal, None);
    }
    let status = shell(text(call.heap(), command)).and_then(|mut shell| shell.status());
    exec_result(call, status)
}

/// `os.remove(name)`: removes the file or the empty directory `name`, as glibc's `remove` does,
/// and returns what `luaL_fileresult` returns for it.
fn delete(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    let name = check_string(call, 1)?;
    let name = c_string(text(call.heap(), name)).to_vec();
    let path = match files.resolve(&name, Access::Write) {
        Ok(path) => path,
        Err(refusal) => return refused(call, 1, refusal, Some(&name)),
    };
    let removed = fs::remove_file(&path).or_else(|error| {
        if fs::symlink_metadata(&path).is_ok_and(|found| found.is_dir()) {
            fs::remove_dir(&path)
        } else {
            Err(error)
        }
    });
    file_result(call, removed, Some(&name))
}

/// `os.rename(from, to)`: renames the file `from` to `to`, and returns what `luaL_fileresult`
/// returns for it, with no name before its message.
fn move_file(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    let from = check_string(call, 1)?;
    let to = check_string(call, 2)?;
    let from = c_string(text(call.heap(), from)).to_vec();
    let to = c_string(text(call.heap(), to)).to_vec();
    let from = match files.resolve(&from, Access::Write) {
        Ok(path) => path,
        Err(refusal) => return refused(call, 1, refusal, None),
    };
    let to = match files.resolve(&to, Access::Write) {
        Ok(path) => path,
        Err(refusal) => return refused(call, 2, refusal, None),
    };
    file_result(call, fs::rename(from, to), None)
}

/// `os.tmpname()`: makes an empty file with a name no file had, in the system's temporary
/// directory, and returns its name, as PUC-Rio's `lua_tmpnam` does with `mkstemp`. Only an
/// unrestricted policy reaches the directory (ADR-0068).
fn tmpname(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    if let Err(refusal) = files.unrestricted() {
        let problem = refusal.problem().unwrap_or_default();
        return Err(raise(call, problem));
    }
    let made = temporary(&env::temp_dir(), || call.heap().make_seed());
    match made {
        Ok((path, _)) => push_bytes(call, &bytes_of(path.as_os_str())),
        Err(_) => Err(raise(call, b"unable to generate a unique filename")),
    }
}

/// Makes a file with a name no file has in `directory`, `lua_` and six letters and digits drawn
/// from `seeds`, as `mkstemp` makes one, and returns its path and the file, open for reading and
/// writing.
///
/// # Errors
///
/// Returns the first error other than a name that a file already has, or that error when each of
/// 100 tries draws such a name.
pub(crate) fn temporary(
    directory: &Path,
    mut seeds: impl FnMut() -> u64,
) -> io::Result<(PathBuf, fs::File)> {
    const LETTERS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..TEMPORARY_TRIES {
        let mut seed = seeds();
        let name: String = (0..6)
            .map(|_| {
                let letter = LETTERS[usize::try_from(seed % 62).unwrap_or_default()];
                seed /= 62;
                char::from(letter)
            })
            .collect();
        let path = directory.join(format!("lua_{name}"));
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path);
        match opened {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_int_keeps_the_low_32_bits() {
        assert_eq!(c_int(256), 256);
        assert_eq!(c_int(1 << 32), 0);
        assert_eq!(c_int(-1), -1);
        assert_eq!(c_int(0x1_8000_0000), i32::MIN);
    }

    #[test]
    fn temporary_files_get_names_no_file_has() {
        let directory = env::temp_dir();
        let mut seeds = [7, 7, 8].into_iter();
        let (first, _) = temporary(&directory, || seeds.next().unwrap()).unwrap();
        let (second, _) = temporary(&directory, || seeds.next().unwrap()).unwrap();
        assert_ne!(first, second);
        assert!(
            first
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("lua_")
        );
        fs::remove_file(first).unwrap();
        fs::remove_file(second).unwrap();
    }

    #[test]
    fn no_temporary_file_is_made_in_a_directory_that_doesn_t_exist() {
        let missing = env::temp_dir().join("lunaferra-no-such-directory/inner");
        let error = temporary(&missing, || 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn temporary_gives_up_after_100_names_that_files_have() {
        let directory = env::temp_dir();
        let (taken, _) = temporary(&directory, || 11).unwrap();
        let mut tries = 0;
        let error = temporary(&directory, || {
            tries += 1;
            11
        })
        .unwrap_err();
        fs::remove_file(taken).unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(tries, 100);
    }

    #[test]
    fn a_shell_exists_where_tests_run() {
        assert!(has_shell());
    }
}
