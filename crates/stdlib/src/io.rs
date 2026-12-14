//! The `io` library, §6.8 of the Lua 5.5 manual, and the base functions `dofile` and `loadfile`,
//! which read files too, as the [standard library spec] describes them. Each is a port of PUC-Rio
//! Lua 5.5.1's `liolib.c` and `lauxlib.c`, and returns what PUC-Rio's returns and raises the errors
//! it raises, apart from these differences (ADR-0068):
//!
//! - Every path goes through the state's [`FileAccess`] policy, and `io.popen` and `io.tmpfile`
//!   work only under an unrestricted one.
//! - `io.stdin` reads the host's input source, and `io.stdout` and `io.stderr` write to its output
//!   and error sinks as each write comes.
//! - A file handle's text names it by its object ID, as `file (#3)` (ADR-0019).
//! - A format of `read` and `lines`, and a value `write` writes, converts nothing: a count must be
//!   an integer, and a format a string (ADR-0023, ADR-0024).
//! - `dofile` runs its chunk with a plain call, so a yield inside it raises an error.
//! - On Windows, which opens no folder as a file, a folder opens for reading as glibc's `fopen`
//!   opens one on Linux, so that a script reads the same there.
//!
//! A file handle is a userdata whose value is a [`FileHandle`], with the registry's metatable
//! `FILE*`. Each byte read, skipped, or written counts a work unit, and a result needs room under
//! the memory limit before it grows (ADR-0060).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use std::cell::RefCell;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::rc::{Rc, Weak};

use lunaferra_vm::{Arenas, Error, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{
    argument, argument_error, check_any, check_option, check_string, get, has_integer_value,
    opt_integer, opt_string, raise, table_handle, type_error, type_name, userdata_at, value,
};
use crate::base::{self, bytes_of, open_library, push_copy, push_loaded, set};
use crate::files::{Access, FileAccess, c_string, system_error};
use crate::os::{add, exec_result, file_result, refused, shell, temporary};
use crate::stream::{Buffering, Closed, Device, Failure, FileHandle, Stream};
use crate::string::{push_bytes, text};

/// The registry's key for the metatable of file handles, PUC-Rio's `LUA_FILEHANDLE`, which is
/// also its `__name`.
const METATABLE: &[u8] = b"FILE*";

/// The registry's key for the default input file.
const INPUT: &[u8] = b"_IO_input";

/// The registry's key for the default output file.
const OUTPUT: &[u8] = b"_IO_output";

/// The registry's key for the [`OpenFiles`] of the state, which `os.exit` flushes.
pub(crate) const OPEN_FILES: &[u8] = b"_IO_files";

/// The most formats `lines` takes, PUC-Rio's `MAXARGLINE`.
const MOST_FORMATS: usize = 250;

/// The error of a closed file's use, PUC-Rio's.
const CLOSED: &[u8] = b"attempt to use a closed file";

/// The `io` functions that name no file, by name, in the order of PUC-Rio Lua 5.5.1's `iolib`.
const FUNCTIONS: [(&[u8], NativeFunction); 5] = [
    (b"close", close),
    (b"flush", flush),
    (b"read", read),
    (b"type", io_type),
    (b"write", write),
];

/// The methods of file handles, in the order of PUC-Rio's `meth`.
const METHODS: [(&[u8], NativeFunction); 7] = [
    (b"read", file_read),
    (b"write", file_write),
    (b"lines", file_lines),
    (b"flush", file_flush),
    (b"seek", seek),
    (b"close", file_close),
    (b"setvbuf", setvbuf),
];

/// The metamethods of file handles, in the order of PUC-Rio's `metameth`.
const METAMETHODS: [(&[u8], NativeFunction); 3] = [
    (b"__gc", collect),
    (b"__close", collect),
    (b"__tostring", tostring),
];

/// Puts the `io` library in `vm`, with `dofile` and `loadfile` in the table of globals, all under
/// the file access policy `files`: the table `io`, with `close`, `flush`, `input`, `lines`,
/// `open`, `output`, `popen`, `read`, `tmpfile`, `type`, `write`, and the file handles `stdin`,
/// `stdout`, and `stderr`, in the table of globals and in the registry's `_LOADED`, and the
/// metatable of file handles, as PUC-Rio's `luaopen_io` leaves them (ADR-0068).
///
/// `io.stdin` reads what the host gives with [`Vm::set_input_source`], and `io.stdout` and
/// `io.stderr` write to the sinks it sets with [`Vm::set_output_sink`] and
/// [`Vm::set_error_sink`]. Under [`FileAccess::NoFiles`], they are all a script reaches.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use std::cell::RefCell;
/// use std::rc::Rc;
///
/// use lunaferra_stdlib::{FileAccess, open_io};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_io(&mut vm, FileAccess::NoFiles)?;
/// let written = Rc::new(RefCell::new(Vec::new()));
/// let sink = Rc::clone(&written);
/// vm.set_output_sink(move |bytes| sink.borrow_mut().extend_from_slice(bytes));
/// vm.set_input_source(&b"12 apples\n"[..]);
/// let source = b"local n = io.read('n') io.write(n * 2, '!') return io.open('x')";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// let error = vm.call(chunk, &[]).unwrap_err();
/// assert_eq!(*written.borrow(), b"24!");
/// assert_eq!(
///     vm.heap().error_text(&error),
///     b"demo:1: bad argument #1 to 'open' (no file access)"
/// );
/// # Ok(())
/// # }
/// ```
pub fn open_io(vm: &mut Vm, files: FileAccess) -> Result<(), Error> {
    let globals = vm.globals();
    let files = Rc::new(files);
    let stdin = Rc::new(FileHandle::new(Stream::new(Device::Input)));
    let library_files = Rc::clone(&files);
    let library_stdin = Rc::clone(&stdin);
    vm.registry()
        .and_then(|registry| {
            let heap = vm.heap_mut();
            heap.create_userdata(Rc::new(OpenFiles::default()), 0)
                .and_then(|open| {
                    let set = set(heap, registry, OPEN_FILES, open);
                    heap.release(open).and(set)
                })
                .and_then(|()| create_metatable(heap, registry))
                .map(|()| registry)
        })
        .and_then(|registry| {
            open_library(vm, b"io", &FUNCTIONS, 14, |heap, library| {
                fill_library(heap, registry, library, &library_files, library_stdin)
            })
        })
        .and_then(|()| {
            let heap = vm.heap_mut();
            let (dofile_files, dofile_stdin) = (Rc::clone(&files), Rc::clone(&stdin));
            add(heap, globals, b"dofile", move |call| {
                dofile(call, &dofile_files, &dofile_stdin)
            })
            .and_then(|()| {
                add(heap, globals, b"loadfile", move |call| {
                    loadfile(call, &files, &stdin)
                })
            })
        })
}

/// Puts in the `io` table `library` the functions that open files under `files`, and the standard
/// files, `stdin` among them.
fn fill_library(
    heap: &mut Heap,
    registry: Value,
    library: Value,
    files: &Rc<FileAccess>,
    stdin: Rc<FileHandle>,
) -> Result<(), Error> {
    let (input, lines_files, open_files, output, popen_files, tmpfile_files) = (
        Rc::clone(files),
        Rc::clone(files),
        Rc::clone(files),
        Rc::clone(files),
        Rc::clone(files),
        Rc::clone(files),
    );
    add(heap, library, b"input", move |call| {
        choose(call, &input, INPUT, Mode::READ)
    })
    .and_then(|()| {
        add(heap, library, b"lines", move |call| {
            lines(call, &lines_files)
        })
    })
    .and_then(|()| add(heap, library, b"open", move |call| open(call, &open_files)))
    .and_then(|()| {
        add(heap, library, b"output", move |call| {
            choose(call, &output, OUTPUT, Mode::WRITE)
        })
    })
    .and_then(|()| {
        add(heap, library, b"popen", move |call| {
            popen(call, &popen_files)
        })
    })
    .and_then(|()| {
        add(heap, library, b"tmpfile", move |call| {
            tmpfile(call, &tmpfile_files)
        })
    })
    .and_then(|()| standard(heap, registry, library, stdin, Some(INPUT), b"stdin"))
    .and_then(|()| {
        let stdout = Rc::new(FileHandle::new(Stream::new(Device::Output)));
        standard(heap, registry, library, stdout, Some(OUTPUT), b"stdout")
    })
    .and_then(|()| {
        let stderr = Rc::new(FileHandle::new(Stream::new(Device::Errors)));
        standard(heap, registry, library, stderr, None, b"stderr")
    })
}

/// Sets each of `functions` as a field of `table`, by name.
fn set_functions(
    heap: &mut Heap,
    table: Value,
    functions: &[(&[u8], NativeFunction)],
) -> Result<(), Error> {
    functions.iter().try_for_each(|&(name, function)| {
        heap.create_native(function).and_then(|native| {
            let set = set(heap, table, name, native);
            heap.release(native).and(set)
        })
    })
}

/// Puts the metatable of file handles in the registry, as PUC-Rio's `createmeta` does: `__name`,
/// `__index`, a table of the methods, and the metamethods.
fn create_metatable(heap: &mut Heap, registry: Value) -> Result<(), Error> {
    heap.create_table(0, 5).and_then(|metatable| {
        let made = heap
            .create_table(0, METHODS.len())
            .and_then(|methods| {
                let filled = set_functions(heap, methods, &METHODS)
                    .and_then(|()| set(heap, metatable, b"__index", methods));
                heap.release(methods).and(filled)
            })
            .and_then(|()| set_functions(heap, metatable, &METAMETHODS))
            .and_then(|()| {
                heap.create_string(METATABLE).and_then(|name| {
                    let set = set(heap, metatable, b"__name", name);
                    heap.release(name).and(set)
                })
            })
            .and_then(|()| set(heap, registry, METATABLE, metatable));
        heap.release(metatable).and(made)
    })
}

/// The files a state's scripts opened, held weakly, so that `os.exit` can write what their
/// buffers hold, as C's `exit` flushes every stream (ADR-0068). The registry holds it, under
/// [`OPEN_FILES`], as a userdata's value.
#[derive(Debug, Default)]
pub(crate) struct OpenFiles(RefCell<Vec<Weak<FileHandle>>>);

impl OpenFiles {
    /// Adds `file` to the list, after dropping the files freed since, whenever the list is full,
    /// so that it holds at most twice the files that are alive.
    fn add(&self, file: &Rc<FileHandle>) {
        let mut files = self.0.borrow_mut();
        if files.len() == files.capacity() {
            files.retain(|file| file.strong_count() > 0);
            let alive = files.len();
            files.reserve(alive);
        }
        files.push(Rc::downgrade(file));
    }

    /// Writes what the buffer of each file still open holds, as C's `exit` does before the process
    /// ends.
    pub(crate) fn flush(&self) {
        for file in self.0.borrow().iter().filter_map(Weak::upgrade) {
            // No Lua code runs while a stream is in use, so `os.exit` finds none in use; the
            // `try_borrow_mut` only keeps that from ever being a panic.
            if let Ok(mut slot) = file.stream.try_borrow_mut()
                && let Some(stream) = slot.as_mut()
            {
                // An error has no one to go to, as `exit` reports none.
                let _ = stream.flush();
            }
        }
    }
}

/// Returns the [`OpenFiles`] of the state whose registry is `registry`, or `None` when it has no
/// `io` library.
pub(crate) fn open_files(heap: &mut Heap, registry: Value) -> Result<Option<Rc<OpenFiles>>, Error> {
    get(heap, registry, OPEN_FILES).and_then(|found| {
        let files = match found {
            Value::Userdata(handle) => heap
                .userdata(handle)
                .ok()
                .and_then(|data| Rc::clone(data).downcast::<OpenFiles>().ok()),
            _ => None,
        };
        heap.release(found).map(|()| files)
    })
}

/// Returns a new file handle of `handle`, with the metatable of file handles, as a counted
/// reference that the caller owns, and adds it to the state's [`OpenFiles`].
fn new_file(heap: &mut Heap, registry: Value, handle: Rc<FileHandle>) -> Result<Value, Error> {
    open_files(heap, registry)
        .and_then(|files| {
            // Only the `io` library makes file handles, and it stores the list before its first.
            files.iter().for_each(|files| files.add(&handle));
            get(heap, registry, METATABLE)
        })
        .and_then(|metatable| {
            let file = heap.create_userdata(handle, 0).and_then(|file| {
                heap.set_metatable(file, table_handle(metatable))
                    .map(|()| file)
            });
            heap.release(metatable).and(file)
        })
}

/// Pushes a new file handle of `stream` as a result.
fn push_file(call: &mut NativeCall<'_>, stream: Stream) -> Result<(), Error> {
    call.registry()
        .and_then(|registry| new_file(call.heap(), registry, Rc::new(FileHandle::new(stream))))
        .and_then(|file| call.push(file))
}

/// Puts a standard file, `handle`, in `library` as `name`, and in the registry as `key`, when there
/// is one, as PUC-Rio's `createstdfile` does.
fn standard(
    heap: &mut Heap,
    registry: Value,
    library: Value,
    handle: Rc<FileHandle>,
    key: Option<&[u8]>,
    name: &[u8],
) -> Result<(), Error> {
    new_file(heap, registry, handle).and_then(|file| {
        let set = key
            .map_or(Ok(()), |key| set(heap, registry, key, file))
            .and_then(|()| set(heap, library, name, file));
        heap.release(file).and(set)
    })
}

/// Returns the file handle `value` holds, if it is one.
fn file_at(heap: &Heap, value: Value) -> Option<Rc<FileHandle>> {
    userdata_at(heap, value)
}

/// Returns the file handle that is argument `n`, open or closed, or raises `FILE* expected`, as
/// PUC-Rio's `tolstream` does.
fn check_file(call: &mut NativeCall<'_>, n: usize) -> Result<Rc<FileHandle>, Error> {
    let file = value(call, n);
    file_at(call.heap(), file).ok_or_else(|| type_error(call, n, "FILE*"))
}

/// Returns the default file the registry's `key` holds, as a counted reference that the caller
/// owns, and its handle.
fn default_file(
    call: &mut NativeCall<'_>,
    key: &[u8],
) -> Result<(Value, Option<Rc<FileHandle>>), Error> {
    call.registry()
        .and_then(|registry| get(call.heap(), registry, key))
        .map(|file| (file, file_at(call.heap(), file)))
}

/// Returns the bytes of the string argument `n`, up to their first zero byte, as C reads them, or
/// raises `string expected`.
fn check_bytes(call: &mut NativeCall<'_>, n: usize) -> Result<Vec<u8>, Error> {
    check_string(call, n).map(|handle| c_string(text(call.heap(), handle)).to_vec())
}

/// Returns the bytes of the string argument `n`, up to their first zero byte, or `None` when it is
/// `nil` or absent.
fn opt_bytes(call: &mut NativeCall<'_>, n: usize) -> Result<Option<Vec<u8>>, Error> {
    opt_string(call, n)
        .map(|handle| handle.map(|handle| c_string(text(call.heap(), handle)).to_vec()))
}

/// Runs `run` with the stream of `file`, or raises `closed` when it is closed or missing.
fn with_stream<R>(
    call: &mut NativeCall<'_>,
    file: Option<&FileHandle>,
    closed: &[u8],
    run: impl FnOnce(&mut NativeCall<'_>, &mut Stream) -> Result<R, Error>,
) -> Result<R, Error> {
    let mut slot = file.map(|file| file.stream.borrow_mut());
    match slot.as_deref_mut().and_then(Option::as_mut) {
        Some(stream) => run(call, stream),
        None => Err(raise(call, closed)),
    }
}

/// Runs `run` with the stream of the open file handle that is argument `n`, as PUC-Rio's `tofile`
/// finds it.
fn with_open<R>(
    call: &mut NativeCall<'_>,
    n: usize,
    run: impl FnOnce(&mut NativeCall<'_>, &mut Stream) -> Result<R, Error>,
) -> Result<R, Error> {
    let file = check_file(call, n)?;
    with_stream(call, Some(&file), CLOSED, run)
}

/// Runs `run` with the stream of the default file the registry's `key` holds, or raises
/// `default input file is closed` or `default output file is closed`, as PUC-Rio's `getiofile`
/// does. Returns the default file too, as a counted reference that the caller owns.
fn with_default<R>(
    call: &mut NativeCall<'_>,
    key: &[u8],
    run: impl FnOnce(&mut NativeCall<'_>, &mut Stream) -> Result<R, Error>,
) -> Result<(Value, R), Error> {
    let closed: &[u8] = if key == INPUT {
        b"default input file is closed"
    } else {
        b"default output file is closed"
    };
    default_file(call, key).and_then(|(file, handle)| {
        let ran = with_stream(call, handle.as_deref(), closed, run);
        match ran {
            Ok(ran) => Ok((file, ran)),
            Err(error) => call.heap().release(file).and(Err(error)),
        }
    })
}

/// How `io.open` opens a file, which its mode, `[rwa]%+?b*`, says, as PUC-Rio's `l_checkmode`
/// checks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mode {
    /// Whether the file is read.
    read: bool,
    /// Whether the file is written, from where it is read.
    write: bool,
    /// Whether every write goes to the end.
    append: bool,
    /// Whether a missing file is made, and an existing one emptied, when `append` is off.
    create: bool,
}

impl Mode {
    /// The mode `r`.
    const READ: Self = Self {
        read: true,
        write: false,
        append: false,
        create: false,
    };

    /// The mode `w`.
    const WRITE: Self = Self {
        read: false,
        write: true,
        append: false,
        create: true,
    };

    /// Returns the mode `mode` names, or `None` when it names none.
    fn parse(mode: &[u8]) -> Option<Self> {
        let (&first, rest) = mode.split_first()?;
        let (plus, rest) = match rest.split_first() {
            Some((b'+', rest)) => (true, rest),
            _ => (false, rest),
        };
        if !rest.iter().all(|&byte| byte == b'b') {
            return None;
        }
        let mode = match first {
            b'r' => Self::READ,
            b'w' => Self::WRITE,
            b'a' => Self {
                read: false,
                write: false,
                append: true,
                create: true,
            },
            _ => return None,
        };
        Some(Self {
            read: mode.read || plus,
            write: mode.write || (plus && !mode.append),
            ..mode
        })
    }

    /// Returns what the mode asks of a path.
    const fn access(self) -> Access {
        if self.write || self.append || self.create {
            Access::Write
        } else {
            Access::Read
        }
    }

    /// Opens the file at `path` in this mode, and returns its stream.
    fn open(self, path: &Path) -> io::Result<Stream> {
        let opened = OpenOptions::new()
            .read(self.read)
            .write(self.write)
            .append(self.append)
            .create(self.create)
            .truncate(self.create && !self.append)
            .open(path)
            .map(|file| {
                Stream::new(Device::File {
                    file,
                    readable: self.read,
                    writable: self.write || self.append,
                })
            });
        #[cfg(windows)]
        let opened = opened.or_else(|error| self.open_folder(path, error));
        opened
    }

    /// Opens the folder at `path` in this mode as glibc's `fopen` opens one on Linux, where
    /// Windows opens no folder as a file, so that a script reads the same on every target
    /// (ADR-0068): for reading alone, as a stream whose reads fail with `Is a directory`, and in a
    /// mode that writes, as that error. Returns `error`, the system's, when `path` names no
    /// folder.
    #[cfg(windows)]
    fn open_folder(self, path: &Path, error: io::Error) -> io::Result<Stream> {
        if !fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(error);
        }
        match self.access() {
            Access::Read => Ok(Stream::new(Device::Folder)),
            Access::Write => Err(io::Error::from(io::ErrorKind::IsADirectory)),
        }
    }
}

/// Opens the file `name` in `mode` under `files`, and returns a new file handle of it, as a counted
/// reference the caller owns, or raises `cannot open file 'name' (message)`, as PUC-Rio's
/// `opencheck` does. A refusal of the policy's raises argument 1's error.
fn open_checked(
    call: &mut NativeCall<'_>,
    files: &FileAccess,
    name: &[u8],
    mode: Mode,
) -> Result<Value, Error> {
    let name = c_string(name).to_vec();
    let opened = match files.resolve(&name, mode.access()) {
        Ok(path) => mode.open(&path),
        Err(refusal) => {
            let problem = refusal.problem();
            match problem {
                Ok(problem) => return Err(argument_error(call, 1, problem)),
                Err(error) => Err(error),
            }
        }
    };
    match opened {
        Ok(stream) => call
            .registry()
            .and_then(|registry| new_file(call.heap(), registry, Rc::new(FileHandle::new(stream)))),
        Err(error) => {
            let (message, _) = system_error(&error);
            let text = [&b"cannot open file '"[..], &name, b"' (", &message, b")"].concat();
            Err(raise(call, &text))
        }
    }
}

/// Pushes what PUC-Rio's `aux_close` returns for a close that gave `closed`.
fn push_closed(call: &mut NativeCall<'_>, closed: Option<Closed>) -> Result<(), Error> {
    match closed {
        Some(Closed::File(result)) => file_result(call, result, None),
        Some(Closed::Command(status)) => exec_result(call, status),
        None => call
            .push(Value::Nil)
            .and_then(|()| push_bytes(call, b"cannot close standard file")),
    }
}

/// Closes `file`, which must be open, and pushes what its close gives.
fn close_open(call: &mut NativeCall<'_>, file: Option<&FileHandle>) -> Result<(), Error> {
    match file {
        Some(file) if !file.is_closed() => {
            let closed = file.close();
            push_closed(call, closed)
        }
        _ => Err(raise(call, CLOSED)),
    }
}

/// `io.close([file])`: closes `file`, or the default output file.
fn close(call: &mut NativeCall<'_>) -> Result<(), Error> {
    if argument(call, 1).is_some() {
        return file_close(call);
    }
    default_file(call, OUTPUT).and_then(|(file, handle)| {
        let closed = close_open(call, handle.as_deref());
        call.heap().release(file).and(closed)
    })
}

/// `file:close()`: closes the file.
fn file_close(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let file = check_file(call, 1)?;
    close_open(call, Some(&file))
}

/// `__gc` and `__close` of file handles: closes the file, unless it is closed or standard, and
/// returns nothing, as PUC-Rio's `f_gc` does.
fn collect(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_file(call, 1).map(|file| {
        file.close();
    })
}

/// `__tostring` of file handles: `file (closed)`, or `file (#` and its object ID and `)`.
fn tostring(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let file = check_file(call, 1)?;
    if file.is_closed() {
        return push_bytes(call, b"file (closed)");
    }
    let file = value(call, 1);
    call.heap().object_id(file).and_then(|id| {
        let text = format!("file (#{})", id.unwrap_or_default());
        push_bytes(call, text.as_bytes())
    })
}

/// `io.type(obj)`: returns `file` for an open file handle, `closed file` for a closed one, and
/// `nil` for any other value.
fn io_type(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let found = check_any(call, 1)?;
    match file_at(call.heap(), found) {
        None => call.push(Value::Nil),
        Some(file) if file.is_closed() => push_bytes(call, b"closed file"),
        Some(_) => push_bytes(call, b"file"),
    }
}

/// `io.flush()`: sends what the default output file's buffer holds, and returns what
/// `luaL_fileresult` returns for it.
fn flush(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (file, flushed) = with_default(call, OUTPUT, |_, stream| Ok(stream.flush()))?;
    call.heap()
        .release(file)
        .and_then(|()| file_result(call, flushed, None))
}

/// `file:flush()`: sends what the file's buffer holds.
fn file_flush(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let flushed = with_open(call, 1, |_, stream| Ok(stream.flush()))?;
    file_result(call, flushed, None)
}

/// What a read gives: its values, the last `nil` when it failed, or the system's error.
#[derive(Debug)]
enum Outcome {
    /// The values, counted references that the caller owns.
    Values(Vec<Value>),
    /// The system's error.
    Failed(io::Error),
}

/// Pushes what `read` returns for `outcome`.
fn push_outcome(call: &mut NativeCall<'_>, outcome: Outcome) -> Result<(), Error> {
    match outcome {
        Outcome::Values(values) => values.into_iter().try_for_each(|value| call.push(value)),
        Outcome::Failed(error) => file_result(call, Err(error), None),
    }
}

/// Reads from `stream` by `formats`, of which the first is argument `first`, as PUC-Rio's `g_read`
/// does: a line without `formats`, and otherwise one value for each format until one fails, whose
/// value is `nil` then.
fn read_formats(
    call: &mut NativeCall<'_>,
    stream: &mut Stream,
    formats: &[Value],
    first: usize,
) -> Result<Outcome, Error> {
    if !call.can_push(formats.len().saturating_add(20)) {
        return Err(raise(call, b"stack overflow (too many arguments)"));
    }
    let mut values = Vec::new();
    // No format at all reads a line; a `nil` format is a format that isn't a string.
    let given: Vec<Option<Value>> = formats.iter().copied().map(Some).collect();
    let formats = if given.is_empty() {
        &[None][..]
    } else {
        &given
    };
    for (n, &format) in (first..).zip(formats) {
        let got = read_one(call, stream, format, n);
        let ok = match got {
            Ok(Some(value)) => {
                values.push(value);
                true
            }
            Ok(None) => {
                values.push(Value::Nil);
                false
            }
            Err(failure) => {
                let released = values
                    .into_iter()
                    .try_for_each(|value| call.heap().release(value));
                return match failure {
                    Failure::Io(error) => released.map(|()| Outcome::Failed(error)),
                    Failure::Vm(error) => released.and(Err(error)),
                };
            }
        };
        if !ok {
            break;
        }
    }
    Ok(Outcome::Values(values))
}

/// Reads one value from `stream` by `format`, argument `n`, or a line for `None`, no format.
/// Returns it, as a counted reference that the caller owns, or `None` when the read failed.
fn read_one(
    call: &mut NativeCall<'_>,
    stream: &mut Stream,
    format: Option<Value>,
    n: usize,
) -> Result<Option<Value>, Failure> {
    let bytes = match format {
        None => stream.read_line(call, true),
        Some(Value::Integer(0)) => stream.has_more(call).map(|more| (Vec::new(), more)),
        // PUC-Rio makes room for the count first, as a `size_t`, which a negative one passes.
        Some(Value::Integer(count)) => match u64::try_from(count) {
            Ok(count) => stream.read_bytes(call, count),
            Err(_) => return Err(Failure::Vm(raise(call, b"resulting string too large"))),
        },
        Some(Value::String(spec)) => {
            let letter = call.heap().string_bytes(spec).map_or(0, |spec| {
                let spec = spec.strip_prefix(b"*").unwrap_or(spec);
                spec.first().copied().unwrap_or(0)
            });
            match letter {
                b'n' => return stream.read_number(call),
                b'l' => stream.read_line(call, true),
                b'L' => stream.read_line(call, false),
                b'a' => stream
                    .read_bytes(call, u64::MAX)
                    .map(|(bytes, _)| (bytes, true)),
                _ => return Err(Failure::Vm(argument_error(call, n, b"invalid format"))),
            }
        }
        Some(Value::Float(float)) => {
            let message: &[u8] = if has_integer_value(float) {
                b"integer expected, got float"
            } else {
                b"number has no integer representation"
            };
            return Err(Failure::Vm(argument_error(call, n, message)));
        }
        Some(other) => {
            let got = type_name(call.heap(), other);
            let message = [&b"string expected, got "[..], &got].concat();
            return Err(Failure::Vm(argument_error(call, n, &message)));
        }
    };
    bytes.and_then(|(bytes, ok)| {
        if !ok {
            return Ok(None);
        }
        call.heap()
            .create_string(&bytes)
            .map(Some)
            .map_err(Failure::Vm)
    })
}

/// `io.read(...)`: reads from the default input file by the formats.
fn read(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let formats = call.arguments().to_vec();
    let (file, outcome) = with_default(call, INPUT, |call, stream| {
        read_formats(call, stream, &formats, 1)
    })?;
    call.heap()
        .release(file)
        .and_then(|()| push_outcome(call, outcome))
}

/// `file:read(...)`: reads from the file by the formats.
fn file_read(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let formats = call.arguments().get(1..).unwrap_or_default().to_vec();
    let outcome = with_open(call, 1, |call, stream| {
        read_formats(call, stream, &formats, 2)
    })?;
    push_outcome(call, outcome)
}

/// Writes `values`, of which the first is argument `first`, to `stream`, as PUC-Rio's `g_write`
/// does: each string as it is, and each number as `tostring` writes it. Returns `Ok` when every
/// write worked, or the system's error and the bytes written before it.
fn write_values(
    call: &mut NativeCall<'_>,
    stream: &mut Stream,
    values: &[Value],
    first: usize,
) -> Result<Result<(), (io::Error, usize)>, Error> {
    let mut total = 0_usize;
    for (n, &written) in (first..).zip(values) {
        let bytes = written_bytes(call, written, n)?;
        if let Err(error) = stream.write(call, &bytes)? {
            return Ok(Err((error, total)));
        }
        total += bytes.len();
    }
    Ok(Ok(()))
}

/// Returns the bytes `write` writes for `written`, argument `n`: a string's, or a number's text,
/// as `tostring` writes it, after counting a work unit for each, with room for them under the
/// memory limit; or raises `string expected` for any other value.
fn written_bytes(call: &mut NativeCall<'_>, written: Value, n: usize) -> Result<Vec<u8>, Error> {
    let shown = match written {
        Value::String(_) => call.heap().increment(written).map(|()| written),
        Value::Integer(_) | Value::Float(_) => call.tostring(written),
        _ => Err(type_error(call, n, "string")),
    };
    shown.and_then(|shown| {
        let bytes = bytes_of(call.heap(), shown);
        let len = bytes.len();
        call.heap()
            .release(shown)
            .and_then(|()| call.heap().spend(len))
            .and_then(|()| {
                call.heap()
                    .make_room(u64::try_from(len).unwrap_or(u64::MAX))
            })
            .map(|()| bytes)
    })
}

/// Pushes what `write` returns: `file`, a counted reference the call takes over, when every write
/// worked, or else `nil`, the system's message and error number, and the bytes written.
fn push_written(
    call: &mut NativeCall<'_>,
    file: Value,
    written: Result<(), (io::Error, usize)>,
) -> Result<(), Error> {
    match written {
        Ok(()) => call.push(file),
        Err((error, total)) => call.heap().release(file).and_then(|()| {
            file_result(call, Err(error), None)
                .and_then(|()| call.push(Value::Integer(i64::try_from(total).unwrap_or(i64::MAX))))
        }),
    }
}

/// `io.write(...)`: writes the values to the default output file, and returns it.
fn write(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let values = call.arguments().to_vec();
    let (file, written) = with_default(call, OUTPUT, |call, stream| {
        write_values(call, stream, &values, 1)
    })?;
    push_written(call, file, written)
}

/// `file:write(...)`: writes the values to the file, and returns it.
fn file_write(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let values = call.arguments().get(1..).unwrap_or_default().to_vec();
    let written = with_open(call, 1, |call, stream| {
        write_values(call, stream, &values, 2)
    })?;
    let file = value(call, 1);
    call.heap()
        .increment(file)
        .and_then(|()| push_written(call, file, written))
}

/// `file:seek([whence [, offset]])`: moves to `offset` bytes from the start, the current position,
/// or the end, and returns the position there.
fn seek(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let moved = with_open(call, 1, |call, stream| {
        let whence = check_option(call, 2, Some(b"cur"), &[b"set", b"cur", b"end"])?;
        let offset = opt_integer(call, 3, 0)?;
        let to = match (whence, u64::try_from(offset)) {
            (0, Ok(start)) => Ok(SeekFrom::Start(start)),
            // A negative offset from the start fails as `fseek` fails for it.
            (0, Err(_)) => Err(io::Error::from(io::ErrorKind::InvalidInput)),
            (1, _) => Ok(SeekFrom::Current(offset)),
            _ => Ok(SeekFrom::End(offset)),
        };
        Ok(to.and_then(|to| stream.seek(to)))
    })?;
    match moved {
        Ok(position) => call.push(Value::Integer(i64::try_from(position).unwrap_or(i64::MAX))),
        Err(error) => file_result(call, Err(error), None),
    }
}

/// `file:setvbuf(mode [, size])`: sets how the file buffers writes: `no`, `full`, or `line`.
/// `size` must be an integer, but changes nothing, as glibc's `setvbuf` ignores it.
fn setvbuf(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let set = with_open(call, 1, |call, stream| {
        let mode = check_option(call, 2, None, &[b"no", b"full", b"line"])?;
        opt_integer(call, 3, 1024)?;
        let buffering = [Buffering::No, Buffering::Full, Buffering::Line]
            .get(mode)
            .copied()
            .unwrap_or(Buffering::Full);
        Ok(stream.set_buffering(buffering))
    })?;
    file_result(call, set, None)
}

/// Pushes the iteration function of `lines` over `file`, with the formats from argument 2 on, which
/// closes `file` at the end when `close`, as PUC-Rio's `aux_lines` does.
fn push_lines(call: &mut NativeCall<'_>, file: Value, close: bool) -> Result<(), Error> {
    let formats = call.arguments().get(1..).unwrap_or_default().to_vec();
    if formats.len() > MOST_FORMATS {
        return Err(argument_error(
            call,
            MOST_FORMATS + 2,
            b"too many arguments",
        ));
    }
    let count = i64::try_from(formats.len()).unwrap_or(i64::MAX);
    let upvalues = [
        &[file, Value::Integer(count), Value::Boolean(close)][..],
        &formats,
    ]
    .concat();
    call.heap()
        .create_native_with_upvalues(next_line, &upvalues)
        .and_then(|iterator| call.push(iterator))
}

/// `file:lines(...)`: returns a function that reads the file by the formats at each call.
fn file_lines(call: &mut NativeCall<'_>) -> Result<(), Error> {
    with_open(call, 1, |_, _| Ok(()))?;
    let file = value(call, 1);
    push_lines(call, file, false)
}

/// `io.lines([name, ...])`: returns a function that reads the file `name`, opened under `files`,
/// by the formats at each call, and closes it at the end, with `nil`, `nil`, and the file, which a
/// `for` loop closes when it leaves; or a function that reads the default input file.
fn lines(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    if matches!(argument(call, 1), None | Some(Value::Nil)) {
        return default_file(call, INPUT).and_then(|(file, handle)| {
            let pushed = if handle.as_deref().is_none_or(FileHandle::is_closed) {
                Err(raise(call, CLOSED))
            } else {
                push_lines(call, file, false)
            };
            call.heap().release(file).and(pushed)
        });
    }
    let name = check_bytes(call, 1)?;
    let file = open_checked(call, files, &name, Mode::READ)?;
    let pushed = push_lines(call, file, true)
        .and_then(|()| call.push(Value::Nil))
        .and_then(|()| call.push(Value::Nil))
        .and_then(|()| push_copy(call, file));
    call.heap().release(file).and(pushed)
}

/// The iteration function of `lines`, whose upvalues are the file, the count of formats, whether
/// to close the file at the end, and the formats: returns what a read by the formats gives, or
/// nothing at the end, after closing the file when it is to; raises the system's error, as
/// PUC-Rio's `io_readline` does.
fn next_line(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let file = call.upvalue(0).unwrap_or(Value::Nil);
    let file = file_at(call.heap(), file);
    let close = call.upvalue(2) == Some(Value::Boolean(true));
    let formats: Vec<Value> = (3..).map_while(|n| call.upvalue(n)).collect();
    let outcome = with_stream(
        call,
        file.as_deref(),
        b"file is already closed",
        |call, stream| read_formats(call, stream, &formats, 2),
    )?;
    match outcome {
        Outcome::Values(values) if values.first().is_some_and(|&first| first != Value::Nil) => {
            values.into_iter().try_for_each(|value| call.push(value))
        }
        Outcome::Values(values) => values
            .into_iter()
            .try_for_each(|value| call.heap().release(value))
            .map(|()| {
                if close && let Some(file) = file {
                    file.close();
                }
            }),
        Outcome::Failed(error) => {
            let (message, _) = system_error(&error);
            Err(raise(call, &message))
        }
    }
}

/// `io.open(name [, mode])`: opens the file `name` under `files`, in `mode`, by default `r`, and
/// returns a file handle of it, or what `luaL_fileresult` returns for the error.
fn open(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    let name = check_bytes(call, 1)?;
    let mode = opt_bytes(call, 2)?.unwrap_or_else(|| b"r".to_vec());
    let Some(mode) = Mode::parse(&mode) else {
        return Err(argument_error(call, 2, b"invalid mode"));
    };
    let path = match files.resolve(&name, mode.access()) {
        Ok(path) => path,
        Err(refusal) => return refused(call, 1, refusal, Some(&name)),
    };
    match mode.open(&path) {
        Ok(stream) => push_file(call, stream),
        Err(error) => file_result(call, Err(error), Some(&name)),
    }
}

/// `io.input([file])` and `io.output([file])`: makes `file`, a file handle or the name of a file
/// to open under `files` in `mode`, the default file the registry's `key` holds, and returns the
/// default file, as PUC-Rio's `g_iofile` does.
fn choose(
    call: &mut NativeCall<'_>,
    files: &FileAccess,
    key: &[u8],
    mode: Mode,
) -> Result<(), Error> {
    let chosen = match argument(call, 1) {
        None | Some(Value::Nil) => Ok(None),
        Some(Value::String(name)) => {
            let name = text(call.heap(), name).to_vec();
            open_checked(call, files, &name, mode).map(Some)
        }
        Some(file) => with_open(call, 1, |_, _| Ok(()))
            .and_then(|()| call.heap().increment(file))
            .map(|()| Some(file)),
    };
    chosen.and_then(|chosen| {
        call.registry().and_then(|registry| {
            let set = chosen.map_or(Ok(()), |file| {
                let set = set(call.heap(), registry, key, file);
                call.heap().release(file).and(set)
            });
            set.and_then(|()| get(call.heap(), registry, key))
                .and_then(|file| call.push(file))
        })
    })
}

/// `io.popen(command [, mode])`: runs `command` in the system's shell, and returns a file handle
/// of the pipe from its standard output, for mode `r`, or to its standard input, for mode `w`, as
/// C's `popen` does. Only an unrestricted policy runs one (ADR-0068).
fn popen(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    let command = check_bytes(call, 1)?;
    let mode = opt_bytes(call, 2)?.unwrap_or_else(|| b"r".to_vec());
    let reading = match mode.as_slice() {
        b"r" => true,
        b"w" => false,
        _ => return Err(argument_error(call, 2, b"invalid mode")),
    };
    if let Err(refusal) = files.unrestricted() {
        return refused(call, 1, refusal, None);
    }
    let spawned = shell(&command).and_then(|mut shell| {
        if reading {
            shell.stdout(Stdio::piped());
        } else {
            shell.stdin(Stdio::piped());
        }
        shell.spawn()
    });
    match spawned {
        Ok(child) => push_file(call, Stream::new(Device::Command(child))),
        Err(error) => file_result(call, Err(error), Some(&command)),
    }
}

/// `io.tmpfile()`: returns a file handle of a new temporary file, open for reading and writing,
/// which no name reaches, as C's `tmpfile` makes it. Only an unrestricted policy makes one
/// (ADR-0068).
fn tmpfile(call: &mut NativeCall<'_>, files: &FileAccess) -> Result<(), Error> {
    if let Err(refusal) = files.unrestricted() {
        let problem = refusal.problem().unwrap_or_default();
        return Err(raise(call, problem));
    }
    let made = temporary(&env::temp_dir(), || call.heap().make_seed());
    match made {
        Ok((path, file)) => {
            // The file stays open with no name, as `tmpfile`'s does; where the system can't
            // remove an open file, its name stays.
            let _ = fs::remove_file(path);
            let device = Device::File {
                file,
                readable: true,
                writable: true,
            };
            push_file(call, Stream::new(device))
        }
        Err(error) => file_result(call, Err(error), None),
    }
}

/// A chunk that `loadfile` read, ready for the compiler.
struct Chunk {
    /// The chunk's source, its first line skipped when it starts with `#`.
    source: Vec<u8>,
    /// The chunk's name: `@` and the file's name, or `=stdin`.
    name: Vec<u8>,
}

/// Reads the chunk `name` names, under `files`, or the rest of the host's input, through
/// `stdin`, for no name, as PUC-Rio's `luaL_loadfilex` reads it: a byte-order mark and a first
/// line that starts with `#` are skipped, the line's newline kept for a text chunk, so that line
/// numbers stay right. Returns the chunk, or the message of the error that kept it from being
/// read.
fn read_chunk(
    call: &mut NativeCall<'_>,
    files: &FileAccess,
    stdin: &FileHandle,
    name: Option<&[u8]>,
) -> Result<Result<Chunk, Vec<u8>>, Error> {
    let longest = call.heap().limits().source_len.saturating_add(1);
    let (shown, read) = match name {
        None => (
            b"stdin".to_vec(),
            stdin
                .stream
                .borrow_mut()
                .as_mut()
                .map_or(Ok((Vec::new(), false)), |stream| {
                    stream.read_bytes(call, u64::from(longest))
                }),
        ),
        Some(name) => {
            let name = c_string(name).to_vec();
            let opened = files
                .resolve(&name, Access::Read)
                .map(|path| Mode::READ.open(&path));
            let read = match opened {
                Ok(Ok(mut stream)) => stream.read_bytes(call, u64::from(longest)),
                Ok(Err(error)) => return Ok(Err(cannot(&name, "open", Some(&error)))),
                Err(refusal) => match refusal.problem() {
                    Ok(problem) => return Err(argument_error(call, 1, problem)),
                    Err(error) => return Ok(Err(cannot(&name, "open", Some(&error)))),
                },
            };
            (name, read)
        }
    };
    let bytes = match read {
        Ok((bytes, _)) => bytes,
        Err(Failure::Io(_)) => return Ok(Err(cannot(&shown, "read", None))),
        Err(Failure::Vm(error)) => return Err(error),
    };
    let name = match name {
        Some(_) => [&b"@"[..], &shown].concat(),
        None => b"=stdin".to_vec(),
    };
    Ok(Ok(Chunk {
        source: skip_comment(&bytes),
        name,
    }))
}

/// Returns the message of `luaL_loadfilex`'s error in `what` the file `name`: `cannot open name`,
/// and the system's message after `: ` when there is an error, as PUC-Rio's `errfile` writes it.
pub(crate) fn cannot(name: &[u8], what: &str, error: Option<&io::Error>) -> Vec<u8> {
    let mut message = [b"cannot ", what.as_bytes(), b" ", name].concat();
    if let Some(error) = error {
        message.extend_from_slice(b": ");
        message.extend_from_slice(&system_error(error).0);
    }
    message
}

/// Returns `bytes`, a file's, as `luaL_loadfilex` gives them to the loader: a byte-order mark
/// skipped, as PUC-Rio's `skipBOM` skips it, losing the bytes it read when they aren't one, and a
/// first line that starts with `#` skipped, with a newline in its place before a text chunk.
pub(crate) fn skip_comment(bytes: &[u8]) -> Vec<u8> {
    let (first, mut rest): (Option<u8>, &[u8]) = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => (rest.first().copied(), rest.get(1..).unwrap_or_default()),
        [0xEF, 0xBB, _, rest @ ..] | [0xEF, _, rest @ ..] => (Some(0xEF), rest),
        [first, rest @ ..] => (Some(*first), rest),
        [] => (None, &[]),
    };
    let mut first = first;
    let mut chunk = Vec::new();
    if first == Some(b'#') {
        let end = rest
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(rest.len(), |at| at + 1);
        rest = &rest[end..];
        first = rest.first().copied();
        rest = rest.get(1..).unwrap_or_default();
        if first != Some(27) {
            chunk.push(b'\n');
        }
    }
    chunk.extend(first);
    chunk.extend_from_slice(rest);
    chunk
}

/// Loads the chunk `name` names, or the host's input for no name, with `mode` and `env`, as
/// `luaL_loadfilex` and `load_aux` do.
fn load_chunk(
    call: &mut NativeCall<'_>,
    files: &FileAccess,
    stdin: &FileHandle,
    name: Option<&[u8]>,
    mode: Option<&[u8]>,
    env: Option<Value>,
) -> Result<Result<Value, Error>, Error> {
    read_chunk(call, files, stdin, name).map(|read| match read {
        Ok(chunk) => base::load_chunk(call, &chunk.source, &chunk.name, mode, env),
        Err(message) => Err(Error::Syntax(message.into_boxed_slice())),
    })
}

/// `loadfile([name [, mode [, env]]])`: loads the chunk the file `name` holds, opened under
/// `files`, or the host's input for no name, and returns a function of it, or `nil` and the
/// message of the error that kept it from loading.
fn loadfile(
    call: &mut NativeCall<'_>,
    files: &FileAccess,
    stdin: &FileHandle,
) -> Result<(), Error> {
    let name = opt_bytes(call, 1)?;
    let mode = opt_bytes(call, 2)?;
    if mode.as_ref().is_some_and(|mode| mode.contains(&b'B')) {
        return Err(argument_error(call, 2, b"invalid mode"));
    }
    let env = argument(call, 3);
    let loaded = load_chunk(call, files, stdin, name.as_deref(), mode.as_deref(), env)?;
    push_loaded(call, loaded)
}

/// `dofile([name])`: runs the chunk the file `name` holds, opened under `files`, or the host's
/// input for no name, and returns what it returns, or raises the error that kept it from loading.
/// The chunk runs with a plain call, so a yield inside it raises an error (ADR-0068).
fn dofile(call: &mut NativeCall<'_>, files: &FileAccess, stdin: &FileHandle) -> Result<(), Error> {
    let name = opt_bytes(call, 1)?;
    let loaded = load_chunk(call, files, stdin, name.as_deref(), Some(b"bt"), None)?;
    let function = match loaded {
        Ok(function) => function,
        Err(Error::Syntax(message)) => {
            return call
                .heap()
                .create_string(&message)
                .and_then(|message| Err(Error::Value(message)));
        }
        Err(other) => return Err(other),
    };
    let results = call.call(function, &[]);
    call.heap()
        .release(function)
        .and(results)
        .and_then(|results| results.into_iter().try_for_each(|result| call.push(result)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_l_checkmode() {
        let parsed = |mode: &[u8]| {
            Mode::parse(mode).map(|mode| (mode.read, mode.write, mode.append, mode.create))
        };
        assert_eq!(parsed(b"r"), Some((true, false, false, false)));
        assert_eq!(parsed(b"r+b"), Some((true, true, false, false)));
        assert_eq!(parsed(b"w"), Some((false, true, false, true)));
        assert_eq!(parsed(b"wbb"), Some((false, true, false, true)));
        assert_eq!(parsed(b"w+"), Some((true, true, false, true)));
        assert_eq!(parsed(b"a"), Some((false, false, true, true)));
        assert_eq!(parsed(b"a+"), Some((true, false, true, true)));
        for bad in [&b""[..], b"x", b"r++", b"rw", b"+", b"rb+"] {
            assert_eq!(parsed(bad), None, "{bad:?}");
        }
        assert_eq!(Mode::READ.access(), Access::Read);
        assert_eq!(Mode::parse(b"r+").map(Mode::access), Some(Access::Write));
        assert_eq!(Mode::parse(b"a").map(Mode::access), Some(Access::Write));
    }

    #[test]
    fn skip_comment_follows_skipbom_and_skipcomment() {
        let cases: [(&[u8], &[u8]); 11] = [
            (b"", b""),
            (b"x", b"x"),
            (b"\xEF\xBB\xBFreturn", b"return"),
            (b"\xEF\xBB\xBF", b""),
            (b"\xEFXreturn", b"\xEFreturn"),
            (b"\xEF\xBBXreturn", b"\xEFreturn"),
            (b"\xEF\xBB", b"\xEF"),
            (b"#!lua\nreturn", b"\nreturn"),
            (b"#!lua", b"\n"),
            (b"#!lua\n\x1bLua", b"\x1bLua"),
            (b"\xEF\xBB\xBF#x\ny", b"\ny"),
        ];
        for (bytes, chunk) in cases {
            assert_eq!(skip_comment(bytes), chunk, "{bytes:?}");
        }
        assert_eq!(skip_comment(b"\xEF"), b"\xEF");
    }

    #[test]
    fn cannot_names_the_file_and_the_reason() {
        let error = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(
            cannot(b"x.lua", "open", Some(&error)),
            b"cannot open x.lua: No such file or directory"
        );
        assert_eq!(cannot(b"stdin", "read", None), b"cannot read stdin");
    }
}
