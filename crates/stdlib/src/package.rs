//! The `package` library and `require`, §6.3 of the Lua 5.5 manual, as the [standard library
//! spec] describes: `package.loaded`, `package.preload`, `package.path`, `package.cpath`,
//! `package.config`, `package.searchers`, `package.searchpath`, and `package.loadlib`, and the
//! global `require`. Each is a port of PUC-Rio Lua 5.5.1's `loadlib.c`, and returns what PUC-Rio's
//! returns and raises the errors it raises, apart from these differences (ADR-0070):
//!
//! - The Lua searcher reads files through the [`Loader`] the host gives, never the file system on
//!   its own, and a file the loader can't open is a file that doesn't exist.
//! - `package.searchers` holds two searchers, the preload searcher at 0 and the Lua searcher at 1:
//!   no C module loads (ADR-0017), so `package.loadlib` returns `nil`, PUC-Rio's message for a
//!   build without dynamic libraries, and `absent`, and `package.cpath` is empty.
//! - `package.path` is `./?.lua;./?/init.lua` on every target, and no environment variable
//!   changes it.
//! - A name is a string, never a number, and a searcher's message counts only when it is a string
//!   (ADR-0023). `require` takes a module as loaded when `package.loaded` holds neither `nil` nor
//!   `false` for it, as library functions test for "no value" (ADR-0026).
//!
//! It also holds the modules a host adds with [`add_module`] and [`add_source_module`], which
//! `require` finds first, in every state, with `package` or without it, and which load into a cache
//! that no script reaches (ADR-0036: modules a host adds for `require`; ADR-0071: their cache, and
//! the error of a module not found). [`open_require`] gives a state without `package` its
//! `require`.
//!
//! It is a module of its own because it is the one library that loads code from outside the
//! program, through the host's loader and the host's own modules.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use std::convert;
use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, ErrorKind, Read};
use std::mem;
use std::rc::Rc;

use lunaferra_vm::{
    Arenas, Error, Handle, Heap, NativeCall, NativeFunction, RuntimeError, Value, Vm,
};

use crate::arguments::{LOADED, check_string, get, opt_string, raise, table_handle, userdata_at};
use crate::base::{first, load_chunk, open_library, set, subtable};
use crate::collection::release_all;
use crate::files::{Access, FileAccess, c_string};
use crate::io::{cannot, skip_comment};
use crate::stream::BUFFER;
use crate::string::{push_bytes, text};

/// The registry's table of the loaders that `package.preload` holds, PUC-Rio's
/// `LUA_PRELOAD_TABLE`.
const PRELOAD: &[u8] = b"_PRELOAD";

/// The registry's table of the host's modules, which the first module the host adds makes: each
/// name's module once it has loaded, or a [`Source`] for a source module that hasn't (ADR-0071).
/// No script reaches it, even with `package`.
const HOST_MODULES: &[u8] = b"_HOST_MODULES";

/// What a host's source module gets after its name, and what `require` returns after a module it
/// has just loaded from the host, as the preload searcher's data is `:preload:`.
const HOST_DATA: &[u8] = b":host:";

/// Where a host's source module comes from, as an error that loads one names it.
const FROM_HOST: &[u8] = b"the host";

/// The default `package.path`: the current folder's modules, as files and as folders with an
/// `init.lua` (ADR-0070).
const PATH: &[u8] = b"./?.lua;./?/init.lua";

/// `package.config`: the directory separator, the templates' separator, the mark a name replaces,
/// the mark of the executable's folder, and the mark a C module's name ignores, a line each, as
/// PUC-Rio has them on Linux.
const CONFIG: &[u8] = b"/\n;\n?\n!\n-\n";

/// What `package.loadlib` returns as its message: PUC-Rio's `DLMSG`, for a build without dynamic
/// libraries.
const NO_DYNAMIC_LIBRARIES: &[u8] = b"dynamic libraries not enabled; check your Lua installation";

/// The functions of `package` that need nothing but their arguments.
const FUNCTIONS: [(&[u8], NativeFunction); 1] = [(b"loadlib", loadlib)];

/// What opens the files a `package` library's Lua searcher and `package.searchpath` read: a folder
/// under a [`FileAccess`] policy, or anything else the host keeps modules in, such as sources
/// compiled into its binary on the web, where the standard library has no file system (ADR-0070).
///
/// A template of `package.path`, with the module's name in place of each `?`, gives the path, such
/// as `./game/rules.lua` for `require("game.rules")`. A file opens when [`Loader::open`] gives a
/// reader, and the searcher reads from it at most the state's source length, as a chunk. An error
/// of any kind means the file isn't there, and the searcher tries the next template.
///
/// # Example
///
/// ```
/// use std::io::{self, Cursor, ErrorKind, Read};
/// use std::rc::Rc;
///
/// use lunaferra_stdlib::{Loader, open_base, open_package};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// /// The modules a host compiles into its binary, by path.
/// #[derive(Debug)]
/// struct Bundled;
///
/// impl Loader for Bundled {
///     fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>> {
///         match path {
///             b"./greet.lua" => Ok(Box::new(Cursor::new("return 'hello, ' + ...".as_bytes()))),
///             _ => Err(ErrorKind::NotFound.into()),
///         }
///     }
/// }
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_package(&mut vm, Rc::new(Bundled))?;
/// let chunk = vm.load_text(b"return require('greet') == 'hello, greet'", b"=demo", None)?;
/// assert_eq!(vm.call(chunk, &[])?, [Value::Boolean(true)]);
/// # Ok(())
/// # }
/// ```
pub trait Loader: fmt::Debug {
    /// Opens the file `path` names, for reading, as C's `fopen` does for PUC-Rio's searcher.
    ///
    /// # Errors
    ///
    /// Returns the error that kept the file from opening: one that doesn't exist, or one the
    /// loader keeps from the state's scripts.
    fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>>;
}

impl Loader for FileAccess {
    /// Opens the file `path` names under the policy, which resolves it as `io.open` does: a path
    /// that a directory's policy refuses, or any path under [`FileAccess::NoFiles`], fails with
    /// [`ErrorKind::PermissionDenied`] and the policy's reason, so the searcher reads it as a
    /// missing file.
    fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>> {
        self.resolve(path, Access::Read)
            .map_err(|refusal| {
                refusal.problem().map_or_else(convert::identity, |problem| {
                    io::Error::new(
                        ErrorKind::PermissionDenied,
                        String::from_utf8_lossy(problem).into_owned(),
                    )
                })
            })
            .and_then(File::open)
            .map(|file| Box::new(file) as Box<dyn Read>)
    }
}

/// The loader of a state's `package` library: the value of the userdata that the Lua searcher and
/// `package.searchpath` hold as an upvalue.
#[derive(Debug)]
struct Modules(Rc<dyn Loader>);

/// The source of a host's source module that hasn't loaded yet: the value of the userdata that
/// stands for the module in the registry's `_HOST_MODULES`. Its bytes stay outside the heap's
/// count until `require` reads them, as a file's bytes do (ADR-0071).
#[derive(Debug)]
struct Source(Box<[u8]>);

/// Puts the global `require` in `vm`, a state without the `package` library, which finds the
/// modules the host adds with [`add_module`] and [`add_source_module`] and no others: a name the
/// host didn't add raises `module 'name' not found` (ADR-0036, ADR-0071). [`open_package`] puts
/// in a `require` that looks through `package` too.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and
/// [`Error::MemoryLimit`] when `require` would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{add_module, open_base, open_require};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_require(&mut vm)?;
/// add_module(&mut vm, b"answer", Value::Integer(42))?;
/// let source = b"return require('answer'), pcall(require, 'string')";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// assert_eq!(results[..2], [Value::Integer(42), Value::Boolean(false)]);
/// let message = vm.heap().error_text(&Error::Value(results[2]));
/// assert_eq!(message, b"module 'string' not found");
/// # Ok(())
/// # }
/// ```
pub fn open_require(vm: &mut Vm) -> Result<(), Error> {
    let globals = vm.globals();
    let heap = vm.heap_mut();
    let require = heap.create_native(require);
    put(heap, globals, b"require", require)
}

/// Adds `value` as the host's module `name`, which `require(name)` returns in every state, before
/// any module of `package` (ADR-0036). It replaces a module of that name the host added before,
/// loaded or not, from the next `require` on. A `nil` module is stored as `true`, as `require`
/// stores a loader's `nil`. The module stays in the registry's `_HOST_MODULES`, which no script
/// reaches, so no script can replace it (ADR-0071).
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, [`Error::MemoryLimit`]
/// when the module would take the heap past its memory limit, and [`Error::StaleHandle`] when
/// `value` refers to no live object.
pub fn add_module(vm: &mut Vm, name: &[u8], value: Value) -> Result<(), Error> {
    let value = if matches!(value, Value::Nil) {
        Value::Boolean(true)
    } else {
        value
    };
    add(vm, name, value)
}

/// Adds `source`, Lunaferra source text, as the host's module `name`, which `require(name)`
/// compiles and runs the first time a script asks for it, as it does a file's module, and returns
/// after that without running it again (ADR-0036). It replaces a module of that name the host added
/// before, loaded or not, from the next `require` on.
///
/// The chunk is named `=name`, so a message shows `name:3:`, and it gets the name and `:host:` as
/// `...`; `require` returns its first result, or `true` when it gives `nil`, and `:host:` the first
/// time. `require` reads it as `loadfile` reads a file: past a byte order mark and a first line
/// that starts with `#`, at most the state's source length, counting a work unit for each byte, and
/// a syntax error raises `error loading module 'name' from the host:`, a line feed, a tab, and the
/// message (ADR-0071). The source's bytes stay outside the heap's count until then.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and
/// [`Error::MemoryLimit`] when the module would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{add_source_module, open_base, open_require, open_string};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_string(&mut vm)?;
/// open_require(&mut vm)?;
/// let greet = b"local name, data = ... return name + ' from ' + data";
/// add_source_module(&mut vm, b"greet", greet)?;
/// let source = b"local a, b = require('greet') return a, b, require('greet')";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// let texts: Vec<Vec<u8>> = results
///     .iter()
///     .map(|&value| vm.heap().error_text(&Error::Value(value)))
///     .collect();
/// assert_eq!(texts, [&b"greet from :host:"[..], b":host:", b"greet from :host:"]);
/// # Ok(())
/// # }
/// ```
pub fn add_source_module(vm: &mut Vm, name: &[u8], source: &[u8]) -> Result<(), Error> {
    vm.heap_mut()
        .create_userdata(Rc::new(Source(Box::from(source))), 0)
        .and_then(|marker| {
            let added = add(vm, name, marker);
            vm.heap_mut().release(marker).and(added)
        })
}

/// Sets `entry` as the host's module `name` in the registry's `_HOST_MODULES`, which it makes when
/// the host adds its first module.
fn add(vm: &mut Vm, name: &[u8], entry: Value) -> Result<(), Error> {
    vm.registry().and_then(|registry| {
        let heap = vm.heap_mut();
        subtable(heap, registry, HOST_MODULES).and_then(|host| {
            let added = set(heap, host, name, entry);
            heap.release(host).and(added)
        })
    })
}

/// Puts the `package` library in `vm`, with `loader` to open the files its Lua searcher reads:
/// the table `package`, in the table of globals and the registry's `_LOADED`, and the global
/// `require`, as PUC-Rio's `luaopen_package` does (ADR-0070).
///
/// `package.loaded` is the registry's `_LOADED`, which holds each library a state opened, and
/// `package.preload` the registry's `_PRELOAD`, which the preload searcher reads, so a script that
/// replaces either field changes nothing `require` reads. `require` and the searchers hold the
/// `package` table, and read `package.searchers` and `package.path` from it at each call.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and
/// [`Error::MemoryLimit`] when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use std::rc::Rc;
///
/// use lunaferra_stdlib::{FileAccess, open_base, open_package};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_package(&mut vm, Rc::new(FileAccess::NoFiles))?;
/// let source = b"package.preload.answer = function(name, data) return name + ' ' + data end
///     return require('answer') == 'answer :preload:', package.loaded.answer == 'answer :preload:'";
/// let chunk = vm.load_text(source, b"=demo", None)?;
/// assert_eq!(vm.call(chunk, &[])?, [Value::Boolean(true), Value::Boolean(true)]);
///
/// let chunk = vm.load_text(b"return require('missing')", b"=demo", None)?;
/// let error = vm.call(chunk, &[]).unwrap_err();
/// assert_eq!(
///     vm.heap().error_text(&error),
///     b"demo:1: module 'missing' not found:\n\t\
///       no field package.preload['missing']\n\t\
///       no file './missing.lua'\n\t\
///       no file './missing/init.lua'"
/// );
/// # Ok(())
/// # }
/// ```
pub fn open_package(vm: &mut Vm, loader: Rc<dyn Loader>) -> Result<(), Error> {
    let globals = vm.globals();
    vm.registry().and_then(|registry| {
        open_library(vm, b"package", &FUNCTIONS, 8, |heap, library| {
            heap.create_userdata(Rc::new(Modules(loader)), 0)
                .and_then(|modules| {
                    let filled = fill(heap, registry, library, modules);
                    heap.release(modules).and(filled)
                })
                .and_then(|()| {
                    let require = heap.create_native_with_upvalues(require, &[library]);
                    put(heap, globals, b"require", require)
                })
        })
    })
}

/// Puts in the `package` table `library` its fields but `loadlib`: `searchpath` and the Lua
/// searcher with `modules`, the userdata of the loader, as an upvalue, the searchers, the paths,
/// `config`, and the registry's `_LOADED` and `_PRELOAD`.
fn fill(heap: &mut Heap, registry: Value, library: Value, modules: Value) -> Result<(), Error> {
    let searchpath = heap.create_native_with_upvalues(searchpath, &[modules]);
    put(heap, library, b"searchpath", searchpath)
        .and_then(|()| {
            let searchers = heap.create_table(2, 0).and_then(|searchers| {
                let filled =
                    add_searcher(heap, searchers, 0, search_preload, &[library]).and_then(|()| {
                        add_searcher(heap, searchers, 1, search_lua, &[library, modules])
                    });
                filled.map(|()| searchers)
            });
            put(heap, library, b"searchers", searchers)
        })
        .and_then(|()| put_string(heap, library, b"path", PATH))
        .and_then(|()| put_string(heap, library, b"cpath", b""))
        .and_then(|()| put_string(heap, library, b"config", CONFIG))
        .and_then(|()| {
            let loaded = subtable(heap, registry, LOADED);
            put(heap, library, b"loaded", loaded)
        })
        .and_then(|()| {
            let preload = subtable(heap, registry, PRELOAD);
            put(heap, library, b"preload", preload)
        })
}

/// Sets entry `n` of the table `searchers` to a new native function that runs `function`, with
/// `upvalues`.
fn add_searcher(
    heap: &mut Heap,
    searchers: Value,
    n: i64,
    function: NativeFunction,
    upvalues: &[Value],
) -> Result<(), Error> {
    heap.create_native_with_upvalues(function, upvalues)
        .and_then(|searcher| {
            let set = table_handle(searchers).map_or(Ok(()), |table| {
                heap.table_set(table, Value::Integer(n), searcher)
            });
            heap.release(searcher).and(set)
        })
}

/// Sets the field `name` of `table` to `made`, a new value that the caller owns, which it then
/// releases.
fn put(
    heap: &mut Heap,
    table: Value,
    name: &[u8],
    made: Result<Value, Error>,
) -> Result<(), Error> {
    made.and_then(|value| {
        let set = set(heap, table, name, value);
        heap.release(value).and(set)
    })
}

/// Sets the field `name` of `table` to a new string of `bytes`.
fn put_string(heap: &mut Heap, table: Value, name: &[u8], bytes: &[u8]) -> Result<(), Error> {
    let string = heap.create_string(bytes);
    put(heap, table, name, string)
}

/// `package.loadlib(path, init)`: returns `nil`, PUC-Rio's message for a build without dynamic
/// libraries, and `absent`, since no C library loads (ADR-0017).
fn loadlib(call: &mut NativeCall<'_>) -> Result<(), Error> {
    check_string(call, 1)?;
    check_string(call, 2)?;
    call.push(Value::Nil)
        .and_then(|()| push_bytes(call, NO_DYNAMIC_LIBRARIES))
        .and_then(|()| push_bytes(call, b"absent"))
}

/// Returns the bytes of the string argument `n`, up to its first zero byte, as C reads the string
/// `luaL_checkstring` gives.
fn name_argument(call: &mut NativeCall<'_>, n: usize) -> Result<Vec<u8>, Error> {
    check_string(call, n).map(|handle| c_string(text(call.heap(), handle)).to_vec())
}

/// Returns the bytes of the string argument `n`, up to its first zero byte, or `default` when it
/// is `nil` or absent, as C reads the string `luaL_optstring` gives.
fn optional_argument(
    call: &mut NativeCall<'_>,
    n: usize,
    default: &[u8],
) -> Result<Vec<u8>, Error> {
    opt_string(call, n).map(|handle| {
        handle.map_or(default.to_vec(), |handle| {
            c_string(text(call.heap(), handle)).to_vec()
        })
    })
}

/// Returns the loader that upvalue `n` of the running native function holds, in its userdata.
fn loader_at(call: &mut NativeCall<'_>, n: usize) -> Option<Rc<Modules>> {
    call.upvalue(n)
        .and_then(|modules| userdata_at::<Modules>(call.heap(), modules))
}

/// `package.searchpath(name, path [, sep [, rep]])`: returns the first file of `path` that opens,
/// with `name` in place of each `?`, after each `sep` in it, `.` by default, is replaced by `rep`,
/// `/` by default; or `nil` and the message that lists the files it tried, as PUC-Rio's
/// `ll_searchpath` does.
///
/// It checks its arguments from the last to the first, as PUC-Rio Lua 5.5.1 built by GCC on
/// x86-64 Linux checks them, since C leaves the order of a call's arguments to the compiler and
/// GCC evaluates them from the right, so a call with two bad arguments names the same one.
fn searchpath(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let rep = optional_argument(call, 4, b"/")?;
    let sep = optional_argument(call, 3, b".")?;
    let path = name_argument(call, 2)?;
    let name = name_argument(call, 1)?;
    let loader = loader_at(call, 0);
    match search(call, loader.as_deref(), &name, &path, &sep, &rep)? {
        Ok((file, _)) => push_bytes(call, &file),
        Err(message) => call
            .push(Value::Nil)
            .and_then(|()| push_bytes(call, &message)),
    }
}

/// A file that a search found: its name, and the reader it opened with.
type Opened = (Vec<u8>, Box<dyn Read>);

/// Searches `path`, templates parted by `;`, for the first file that `loader` opens, with `name`
/// in place of each `?`, after each `sep` in `name` is replaced by `rep` when `sep` isn't empty,
/// as PUC-Rio's `searchpath` does. Returns the file and its reader, or the message that lists the
/// files it tried: `no file '...'` for each, parted by a newline and a tab.
///
/// Each byte it makes counts a work unit, and the memory limit must have room for it (ADR-0060).
fn search(
    call: &mut NativeCall<'_>,
    loader: Option<&Modules>,
    name: &[u8],
    path: &[u8],
    sep: &[u8],
    rep: &[u8],
) -> Result<Result<Opened, Vec<u8>>, Error> {
    let name = if sep.is_empty() {
        name.to_vec()
    } else {
        substitute(call, name, sep, rep)?
    };
    let files = substitute(call, path, b"?", &name)?;
    // An empty path names no file, as PUC-Rio's `getnextfilename` finds none in it.
    let opened = files
        .split(|&byte| byte == b';')
        .filter(|_| !files.is_empty())
        .find_map(|file| {
            loader
                .and_then(|loader| loader.0.open(file).ok())
                .map(|reader| (file.to_vec(), reader))
        });
    match opened {
        Some(opened) => Ok(Ok(opened)),
        None => substitute(call, &files, b";", b"'\n\tno file '")
            .map(|tried| Err([&b"no file '"[..], &tried, b"'"].concat())),
    }
}

/// Returns `text` with each `pattern` in it, which mustn't be empty, replaced by `with`, left to
/// right and without overlap, as PUC-Rio's `luaL_gsub` and `luaL_addgsub` replace them with C's
/// `strstr`. Each byte it compares counts a work unit, as a plain `string.find` counts them, and
/// so does each byte it makes, for which the memory limit must have room first (ADR-0060).
fn substitute(
    call: &mut NativeCall<'_>,
    text: &[u8],
    pattern: &[u8],
    with: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut result = Vec::new();
    let (mut copied, mut start) = (0, 0);
    while let Some(window) = text.get(start..start + pattern.len()) {
        let compared = window
            .iter()
            .zip(pattern)
            .take_while(|(a, b)| a == b)
            .count();
        let found = compared == pattern.len();
        call.heap().spend(compared + usize::from(!found))?;
        if found {
            append(call, &mut result, &[&text[copied..start], with])?;
            start += pattern.len();
            copied = start;
        } else {
            start += 1;
        }
    }
    append(call, &mut result, &[&text[copied..]]).map(|()| result)
}

/// Appends `pieces` to `result`, after counting a work unit for each of their bytes and making
/// room for the result under the memory limit, as the string functions do (ADR-0060).
fn append(call: &mut NativeCall<'_>, result: &mut Vec<u8>, pieces: &[&[u8]]) -> Result<(), Error> {
    let more: usize = pieces.iter().map(|piece| piece.len()).sum();
    let total = u64::try_from(result.len().saturating_add(more)).unwrap_or(u64::MAX);
    call.heap()
        .spend(more)
        .and_then(|()| call.heap().make_room(total))
        .and_then(|()| result.try_reserve(more).map_err(Error::from))
        .map(|()| {
            for piece in pieces {
                result.extend_from_slice(piece);
            }
        })
}

/// The searcher at 0 of `package.searchers`, `searcher_preload`: returns the loader that the
/// registry's `_PRELOAD` holds for the name, and `:preload:`, or the message
/// `no field package.preload['name']`.
fn search_preload(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let name = name_argument(call, 1)?;
    call.registry()
        .and_then(|registry| get(call.heap(), registry, PRELOAD))
        .and_then(|preload| {
            let found = index_by(call, preload, &name);
            call.heap().release(preload).and(found)
        })
        .and_then(|loader| match loader {
            Value::Nil => push_bytes(
                call,
                &[&b"no field package.preload['"[..], &name, b"']"].concat(),
            ),
            loader => call
                .push(loader)
                .and_then(|()| push_bytes(call, b":preload:")),
        })
}

/// Returns `object[name]`, through its metamethods, as a counted reference that the caller owns.
fn index_by(call: &mut NativeCall<'_>, object: Value, name: &[u8]) -> Result<Value, Error> {
    call.heap().create_string(name).and_then(|key| {
        let value = call.index(object, key);
        call.heap().release(key).and(value)
    })
}

/// The searcher at 1 of `package.searchers`, `searcher_Lua`: searches `package.path` for the
/// name's file, with each `.` in the name a `/`, and returns the function of its chunk and the
/// file's name, or the message that lists the files it tried.
fn search_lua(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let name = name_argument(call, 1)?;
    let path = field_of_package(call, b"path")?;
    let loader = loader_at(call, 1);
    match search(call, loader.as_deref(), &name, &path, b".", b"/")? {
        Ok((file, reader)) => load_module(call, &name, &file, reader),
        Err(message) => push_bytes(call, &message),
    }
}

/// Returns the bytes of the string that the field `name` of the `package` table holds, read
/// through its metamethods, up to their first zero byte, as PUC-Rio's `findfile` reads
/// `package.path`, or raises `'package.path' must be a string` for any other value.
fn field_of_package(call: &mut NativeCall<'_>, name: &[u8]) -> Result<Vec<u8>, Error> {
    let package = call.upvalue(0).unwrap_or(Value::Nil);
    let field = index_by(call, package, name)?;
    let bytes = match field {
        Value::String(handle) => Some(c_string(text(call.heap(), handle)).to_vec()),
        _ => None,
    };
    call.heap().release(field).and_then(|()| {
        bytes.ok_or_else(|| {
            let message = [&b"'package."[..], name, b"' must be a string"].concat();
            raise(call, &message)
        })
    })
}

/// Reads the chunk of the module `name` from `reader`, the file `file` opened, as `loadfile`
/// reads one, and pushes its function and the file's name, or raises
/// `error loading module 'name' from file 'file':` and the reason, as PUC-Rio's `checkload` does.
fn load_module(
    call: &mut NativeCall<'_>,
    name: &[u8],
    file: &[u8],
    mut reader: Box<dyn Read>,
) -> Result<(), Error> {
    let longest = longest_source(call);
    let read = read_source(call, &mut reader, longest)?;
    drop(reader);
    let from = [&b"file '"[..], file, b"'"].concat();
    let function = match read {
        Some(bytes) => compile(call, name, &[&b"@"[..], file].concat(), &from, &bytes)?,
        None => {
            return Err(loading_error(
                call,
                name,
                &from,
                &cannot(file, "read", None),
            ));
        }
    };
    call.push(function).and_then(|()| push_bytes(call, file))
}

/// Returns the most bytes of a module that its searcher reads: one past the state's source length,
/// so that a longer source is read far enough for the compiler to refuse it.
fn longest_source(call: &mut NativeCall<'_>) -> u64 {
    u64::from(call.heap().limits().source_len).saturating_add(1)
}

/// Compiles `bytes`, the source of the module `name` that `from` names, as the chunk `chunk`, past
/// a byte order mark and a first line that starts with `#`, with mode `bt`, as `loadfile` reads a
/// file, and returns its function. A precompiled module loads only in a state whose host granted
/// binary chunks (ADR-0073). A syntax error raises
/// `error loading module 'name' from <from>:`, a line feed, a tab, and its message, as PUC-Rio's
/// `checkload` raises it.
fn compile(
    call: &mut NativeCall<'_>,
    name: &[u8],
    chunk: &[u8],
    from: &[u8],
    bytes: &[u8],
) -> Result<Value, Error> {
    let source = skip_comment(bytes);
    match load_chunk(call, &source, chunk, Some(b"bt"), None) {
        Err(Error::Syntax(message)) => Err(loading_error(call, name, from, &message)),
        loaded => loaded,
    }
}

/// Returns the error `error loading module 'name' from <from>:`, a line feed, a tab, and `message`,
/// with the caller's position before it, as PUC-Rio's `checkload` raises it.
fn loading_error(call: &mut NativeCall<'_>, name: &[u8], from: &[u8], message: &[u8]) -> Error {
    let text = [
        &b"error loading module '"[..],
        name,
        b"' from ",
        from,
        b":\n\t",
        message,
    ]
    .concat();
    raise(call, &text)
}

/// Reads what `reader` holds, at most `longest` bytes, a buffer at a time, counting a work unit for
/// each byte and making room for them under the memory limit before the source grows, as `io`
/// reads a file (ADR-0068). Returns the bytes, or `None` when the reader fails, which PUC-Rio
/// reports as `cannot read` without the system's message.
fn read_source(
    call: &mut NativeCall<'_>,
    reader: &mut dyn Read,
    longest: u64,
) -> Result<Option<Vec<u8>>, Error> {
    let mut bytes = Vec::new();
    let mut buffer = [0; BUFFER];
    loop {
        let left = longest.saturating_sub(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let room = usize::try_from(left).unwrap_or(BUFFER).min(BUFFER);
        match reader.read(&mut buffer[..room]) {
            Ok(0) => return Ok(Some(bytes)),
            Ok(got) => append(call, &mut bytes, &[&buffer[..got]])?,
            Err(_) => return Ok(None),
        }
    }
}

/// `require(name)`: returns the module `name`, loaded once. The host's module of the name comes
/// first: the one the registry's `_HOST_MODULES` holds, run first when it is a source module that
/// hasn't loaded, and stored there, and `:host:` after it the first time (ADR-0071). In a state
/// with `package`, which the upvalue 0 of this `require` holds, the rest goes as PUC-Rio's
/// `ll_require` does: the value `package.loaded[name]` holds when it is neither `nil` nor `false`
/// (ADR-0026); otherwise the value of the loader that the first of `package.searchers` to find one
/// gives, called with the name and the searcher's data, which it stores in `package.loaded[name]`,
/// or `true` when it gives `nil` and stores nothing, and the searcher's data after it. Without
/// `package`, a name the host didn't add raises `module 'name' not found`.
///
/// The loader runs with a plain call, so a yield inside it raises
/// `attempt to yield across a C-call boundary`, as in PUC-Rio, and a loop of modules that require
/// each other runs until the plain calls nested at once reach their limit.
fn require(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let handle = check_string(call, 1)?;
    let name = c_string(text(call.heap(), handle)).to_vec();
    call.heap().create_string(&name).and_then(|key| {
        let required = call
            .registry()
            .and_then(|registry| get(call.heap(), registry, HOST_MODULES))
            .and_then(|host| {
                let required = require_from(call, host, key, Value::String(handle), &name);
                call.heap().release(host).and(required)
            });
        call.heap().release(key).and(required)
    })
}

/// Pushes the module that `key`, the string of `name`, names: the host's, from `host`, the
/// registry's `_HOST_MODULES`, or `nil` before the host adds a module; then, in a state with
/// `package`, one that `package.loaded` holds or a searcher finds. `original` is the name as
/// `require` got it, which a loader gets.
fn require_from(
    call: &mut NativeCall<'_>,
    host: Value,
    key: Value,
    original: Value,
    name: &[u8],
) -> Result<(), Error> {
    table_handle(host)
        .map_or(Ok(Value::Nil), |table| call.heap().table_get(table, key))
        .and_then(|entry| match entry {
            Value::Nil if call.upvalue(0).is_some() => call
                .registry()
                .and_then(|registry| subtable(call.heap(), registry, LOADED))
                .and_then(|loaded| {
                    let required = require_in(call, host, loaded, key, original, name);
                    call.heap().release(loaded).and(required)
                }),
            Value::Nil => Err(not_found(call, host, name, None)),
            entry => require_host(call, host, key, original, name, entry),
        })
}

/// Pushes the host's module `entry`, a counted reference that the call takes over, which
/// `_HOST_MODULES`, `host`, holds for `key`, the string of `name`: the module itself once it has
/// loaded, or else the module that running its [`Source`] gives, which it stores in `host` in
/// place of the source, and `:host:` after it.
fn require_host(
    call: &mut NativeCall<'_>,
    host: Value,
    key: Value,
    original: Value,
    name: &[u8],
    entry: Value,
) -> Result<(), Error> {
    match userdata_at::<Source>(call.heap(), entry) {
        Some(source) => call
            .heap()
            .release(entry)
            .and_then(|()| run_source(call, host, key, original, name, &source.0)),
        None => call.push(entry),
    }
}

/// Reads and compiles `source`, the host's source module `name`, as a file's module is read, runs
/// it with `original` and `:host:`, stores its first result in `host` for `key`, or `true` for
/// `nil`, and pushes that and `:host:`.
fn run_source(
    call: &mut NativeCall<'_>,
    host: Value,
    key: Value,
    original: Value,
    name: &[u8],
    source: &[u8],
) -> Result<(), Error> {
    let chunk = [&b"="[..], name].concat();
    let longest = longest_source(call);
    // A reader over bytes in memory never fails, so the read gives the bytes.
    let function = read_source(call, &mut Cursor::new(source), longest)
        .and_then(|read| compile(call, name, &chunk, FROM_HOST, &read.unwrap_or_default()))?;
    let results = call.heap().create_string(HOST_DATA).and_then(|data| {
        let results = call.call(function, &[original, data]);
        call.heap().release(data).and(results)
    });
    let module = call
        .heap()
        .release(function)
        .and(results)
        .and_then(|results| first(call, results))?;
    // A module that gives nothing loads as `true`, as `require` stores a loader's `nil`.
    let module = if matches!(module, Value::Nil) {
        Value::Boolean(true)
    } else {
        module
    };
    let stored =
        table_handle(host).map_or(Ok(()), |table| call.heap().table_set(table, key, module));
    call.push(module)
        .and(stored)
        .and_then(|()| push_bytes(call, HOST_DATA))
}

/// Returns the error of the module `name` that the host didn't add and, in a state with `package`,
/// no searcher found: `module 'name' not found`, then a colon and `tried`, what the searchers
/// said, when there is `package`.
///
/// When the error leaves the script, so that only the host sees it, it is
/// [`Error::ModuleNotFound`] inside [`Error::Runtime`], with the caller's position and the hint of
/// the host's module whose name is closest to `name`, from `host`, the registry's `_HOST_MODULES`
/// (ADR-0071). Otherwise it is the string of its message, with the caller's position before it, as
/// PUC-Rio's `luaL_error` raises it, so a script sees the same bytes either way.
fn not_found(call: &mut NativeCall<'_>, host: Value, name: &[u8], tried: Option<Vec<u8>>) -> Error {
    if call.error_leaves_script() {
        let kind = Error::ModuleNotFound {
            name: Box::from(name),
            tried: tried.map(Vec::into_boxed_slice),
        };
        let mut error = RuntimeError::new(kind, call.position(1), None);
        error.hint = call.did_you_mean(name, &[host]);
        return Error::Runtime(Box::new(error));
    }
    let mut text = [&b"module '"[..], name, b"' not found"].concat();
    if let Some(tried) = tried {
        text.push(b':');
        text.extend_from_slice(&tried);
    }
    raise(call, &text)
}

/// Pushes the module that `key`, the string of `name`, names in `loaded`, the registry's
/// `_LOADED`, loading it first unless it is there; `original` is the name as `require` got it,
/// which the loader gets, and `host` is the registry's `_HOST_MODULES`, or `nil`, for the hint of
/// a module not found.
fn require_in(
    call: &mut NativeCall<'_>,
    host: Value,
    loaded: Value,
    key: Value,
    original: Value,
    name: &[u8],
) -> Result<(), Error> {
    let present = call.index(loaded, key)?;
    if !matches!(present, Value::Nil | Value::Boolean(false)) {
        return call.push(present);
    }
    let (loader, data) = find_loader(call, host, key, name)?;
    let module = call
        .call(loader, &[original, data])
        .and_then(|results| first(call, results))
        .and_then(|module| store(call, loaded, key, module));
    let released = call.heap().release(loader);
    match module.and_then(|module| released.map(|()| module)) {
        Ok(module) => call.push(module).and_then(|()| call.push(data)),
        Err(error) => call.heap().release(data).and(Err(error)),
    }
}

/// Stores `module`, a counted reference that the call takes over, in `loaded[key]` unless it is
/// `nil`, and returns what `loaded[key]` then holds, as a counted reference that the caller owns,
/// storing `true` there first when it holds `nil`.
fn store(
    call: &mut NativeCall<'_>,
    loaded: Value,
    key: Value,
    module: Value,
) -> Result<Value, Error> {
    let stored = if matches!(module, Value::Nil) {
        Ok(())
    } else {
        let set = call.set_index(loaded, key, module);
        call.heap().release(module).and(set)
    };
    stored
        .and_then(|()| call.index(loaded, key))
        .and_then(|held| match held {
            Value::Nil => call
                .set_index(loaded, key, Value::Boolean(true))
                .map(|()| Value::Boolean(true)),
            held => Ok(held),
        })
}

/// What one searcher gave.
enum Step {
    /// A loader and its data, each a counted reference that the caller owns.
    Found(Value, Value),
    /// No loader: the next searcher is tried.
    Next,
    /// No searcher is left.
    End,
}

/// Returns the loader and its data that the first of `package.searchers` to find one gives for
/// `key`, the string of `name`, as PUC-Rio's `findloader` does, or raises
/// `module 'name' not found:` and each searcher's message, a line each, with the hint of the
/// host's module closest to `name`, from `host`, when the error leaves the script.
///
/// Each searcher tried counts a work unit, so a long list of searchers stops at the instruction
/// limit.
fn find_loader(
    call: &mut NativeCall<'_>,
    host: Value,
    key: Value,
    name: &[u8],
) -> Result<(Value, Value), Error> {
    let package = call.upvalue(0).unwrap_or(Value::Nil);
    let searchers = index_by(call, package, b"searchers")?;
    let Some(table) = table_handle(searchers) else {
        let error = raise(call, b"'package.searchers' must be a table");
        return call.heap().release(searchers).and(Err(error));
    };
    let mut message = b"\n\t".to_vec();
    let mut n = 0;
    let found = loop {
        match try_searcher(call, table, n, key, &mut message) {
            Ok(Step::Found(loader, data)) => break Ok((loader, data)),
            Ok(Step::Next) => n += 1,
            Ok(Step::End) => {
                message.truncate(message.len().saturating_sub(2));
                break Err(not_found(call, host, name, Some(mem::take(&mut message))));
            }
            Err(error) => break Err(error),
        }
    };
    call.heap().release(searchers).and(found)
}

/// Calls entry `n` of the table `searchers` with `key`, and returns what it gave: a loader, a
/// message, which it adds to `message` with a newline and a tab after it, or neither.
fn try_searcher(
    call: &mut NativeCall<'_>,
    searchers: Handle,
    n: i64,
    key: Value,
    message: &mut Vec<u8>,
) -> Result<Step, Error> {
    call.heap()
        .spend(1)
        .and_then(|()| call.heap().table_get(searchers, Value::Integer(n)))
        .and_then(|searcher| {
            if matches!(searcher, Value::Nil) {
                return Ok(Step::End);
            }
            let results = call.call(searcher, &[key]);
            call.heap()
                .release(searcher)
                .and(results)
                .and_then(|results| judge(call, results, message))
        })
}

/// Returns what a searcher's `results` say, which the call takes over: the first two, when the
/// first is a function, or `Next`, after adding the first to `message` when it is a string.
fn judge(
    call: &mut NativeCall<'_>,
    results: Vec<Value>,
    message: &mut Vec<u8>,
) -> Result<Step, Error> {
    let mut results = results.into_iter();
    let first = results.next().unwrap_or(Value::Nil);
    let second = results.next().unwrap_or(Value::Nil);
    let mut rest: Vec<Value> = results.collect();
    let added = match first {
        Value::Function(_) | Value::Native(_) => {
            return release_all(call.heap(), rest).map(|()| Step::Found(first, second));
        }
        Value::String(handle) => {
            let piece = text(call.heap(), handle).to_vec();
            append(call, message, &[&piece, b"\n\t"])
        }
        _ => Ok(()),
    };
    rest.extend([first, second]);
    release_all(call.heap(), rest)
        .and(added)
        .map(|()| Step::Next)
}
