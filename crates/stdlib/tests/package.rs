//! Tests of `package` and `require` that their conformance script can't make: a loader of the
//! host's own, whose reader may fail, and `FileAccess` as a loader under `FileAccess::NoFiles`; the
//! limits a host sets, which stop a search, a module's read, and its compile before they take more
//! memory or work than the limits allow (ADR-0060); a module that is a directory; the errors of
//! the searchers' arguments and of `package`'s metamethods; and a loop of modules that require
//! each other with no end (ADR-0070). Each runs Lunaferra source through `Vm::load_text` in a state
//! with the base, string, table, and package libraries.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Cursor, ErrorKind, Read};
use std::rc::Rc;

use lunaferra_stdlib::{FileAccess, Loader, open_base, open_package, open_string, open_table};
use lunaferra_vm::{Arenas, Error, Limits, Vm};

/// A reader that fails, as a file does when the system can't read it.
struct Unreadable;

impl Read for Unreadable {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(ErrorKind::Other.into())
    }
}

/// The modules a host holds in memory, by path, as one that compiles its scripts into its binary
/// holds them; the file `./unreadable.lua` opens, but gives `return` and then fails.
#[derive(Debug, Default)]
struct Bundled {
    files: BTreeMap<&'static str, Vec<u8>>,
}

impl Bundled {
    /// Returns the loader of `files`, each a path and the source it holds.
    fn of(files: &[(&'static str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|&(path, source)| (path, source.as_bytes().to_vec()))
                .collect(),
        }
    }
}

impl Loader for Bundled {
    fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>> {
        if path == b"./unreadable.lua" {
            return Ok(Box::new(Cursor::new(b"return".to_vec()).chain(Unreadable)));
        }
        self.files
            .iter()
            .find(|(name, _)| name.as_bytes() == path)
            .map(|(_, source)| Box::new(Cursor::new(source.clone())) as Box<dyn Read>)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }
}

/// A state with the base, string, table, and package libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

impl State {
    /// Returns a state whose `require` loads modules through `loader`.
    fn new(loader: impl Loader + 'static) -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_table(&mut vm).expect("the table library opens");
        open_package(&mut vm, Rc::new(loader)).expect("the package library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Runs `source` under the limits `limits` makes of the bytes the heap holds once the chunk is
    /// loaded, and returns what it printed, or the error that stopped it. The state has no limits
    /// again afterward.
    fn run_under(
        &mut self,
        source: &str,
        limits: impl FnOnce(u64) -> Limits,
    ) -> Result<String, Error> {
        self.output.borrow_mut().clear();
        let chunk = self
            .vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles");
        let heap = self.vm.heap_mut();
        heap.set_limits(limits(heap.bytes()));
        let results = self.vm.call(chunk, &[]);
        let heap = self.vm.heap_mut();
        heap.set_limits(Limits::none());
        heap.release(chunk).expect("a release");
        results.map(|values| {
            for value in values {
                self.vm.heap_mut().release(value).expect("a release");
            }
            String::from_utf8_lossy(&self.output.borrow()).into_owned()
        })
    }

    /// Runs `source` with no limits, and returns what it printed.
    fn run(&mut self, source: &str) -> String {
        self.run_under(source, |_| Limits::none())
            .expect("the source runs")
    }
}

#[test]
fn a_host_loader_gives_require_and_searchpath_its_modules() {
    let mut state = State::new(Bundled::of(&[
        (
            "./greet.lua",
            "local name, file = ... return 'hello from ' + name + ' in ' + file",
        ),
        ("./tools/init.lua", "return {name = ...}"),
    ]));
    assert_eq!(
        state.run(
            "print(require('greet'))\n\
             print(require('tools').name, require('tools') == package.loaded.tools)\n\
             print(package.searchpath('tools', package.path))\n\
             print(package.searchpath('missing', './?.lua;?'))"
        ),
        "hello from greet in ./greet.lua\t./greet.lua\n\
         tools\ttrue\n\
         ./tools/init.lua\n\
         nil\tno file './missing.lua'\n\tno file 'missing'\n"
    );
}

#[test]
fn a_module_whose_reader_fails_cannot_be_read() {
    let mut state = State::new(Bundled::default());
    // PUC-Rio's `errfile` writes no system message for a failed read.
    assert_eq!(
        state.run("print(pcall(require, 'unreadable'))"),
        "false\terror loading module 'unreadable' from file './unreadable.lua':\n\t\
         cannot read ./unreadable.lua\n"
    );
}

/// The folder for tests' files: the one `CARGO_TARGET_TMPDIR` names when the test runs, as
/// `cargo xtask test` sets it on a device, or else the one Cargo fixed when it compiled the test.
#[cfg(unix)]
fn tmp_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        std::path::PathBuf::from,
    )
}

#[cfg(unix)]
#[test]
fn a_module_that_is_a_directory_cannot_be_read() {
    // A directory opens for reading on Unix, as C's `fopen` opens it, and fails at the first read,
    // so PUC-Rio Lua 5.5.1 gives this message too. Windows opens no directory as a file.
    let folder = tmp_folder().join("stdlib-package-dir");
    if folder.exists() {
        std::fs::remove_dir_all(&folder).expect("the old folder is removed");
    }
    std::fs::create_dir_all(folder.join("d.lua")).expect("the folders are made");
    let mut state = State::new(FileAccess::ReadOnly(folder));
    assert_eq!(
        state.run("print(package.searchpath('d', package.path))\nprint(pcall(require, 'd'))"),
        "./d.lua\n\
         false\terror loading module 'd' from file './d.lua':\n\tcannot read ./d.lua\n"
    );
}

#[test]
fn file_access_with_no_files_opens_no_module() {
    let mut state = State::new(FileAccess::NoFiles);
    assert_eq!(
        state.run(
            "package.preload.kept = function(name, data) return name + ' ' + data end\n\
             print(require('kept'))\n\
             print(pcall(require, 'test'))\n\
             print(package.searchpath('test', './?.lua;/etc/passwd'))"
        ),
        "kept :preload:\t:preload:\n\
         false\tmodule 'test' not found:\n\t\
         no field package.preload['test']\n\t\
         no file './test.lua'\n\t\
         no file './test/init.lua'\n\
         nil\tno file './test.lua'\n\tno file '/etc/passwd'\n"
    );
}

#[test]
fn the_searchers_check_their_arguments() {
    let mut state = State::new(Bundled::default());
    assert_eq!(
        state.run(
            "print(pcall(package.searchers[0]))\n\
             print(pcall(package.searchers[1], 1))\n\
             print(pcall(package.searchers[1], 'missing'))"
        ),
        "false\tbad argument #1 to '?' (string expected, got no value)\n\
         false\tbad argument #1 to '?' (string expected, got number)\n\
         true\tno file './missing.lua'\n\tno file './missing/init.lua'\n"
    );
}

#[test]
fn errors_of_the_metamethods_of_package_and_its_tables_reach_require() {
    let mut state = State::new(Bundled::default());
    let failing = "local function fail(_, key) error('no ' + key, 0) end\n";
    assert_eq!(
        state.run(&format!(
            "{failing}setmetatable(package.loaded, {{__index = fail}})\n\
             print(pcall(require, 'missing'))\n\
             setmetatable(package.loaded, nil)\n\
             setmetatable(package.preload, {{__index = fail}})\n\
             print(pcall(require, 'missing'))\n\
             setmetatable(package.preload, nil)\n\
             local searchers, path = package.searchers, package.path\n\
             setmetatable(package, {{__index = fail}})\n\
             package.path = nil\n\
             print(pcall(require, 'missing'))\n\
             package.searchers, package.path = nil, path\n\
             print(pcall(require, 'missing'))\n\
             package.searchers = searchers"
        )),
        "false\tno missing\n\
         false\tno missing\n\
         false\tno path\n\
         false\tno searchers\n"
    );
}

#[test]
fn a_search_counts_a_work_unit_for_each_byte_it_compares_or_makes() {
    let mut state = State::new(Bundled::default());
    state.run(
        "_G.long = string.rep('a', 10000)\n\
         _G.marks = string.rep('?;', 5000)",
    );
    // Each source searches 10,000 bytes or more: the name for each `.`, the path for each `?`, or
    // the files it tried for each `;`.
    for source in [
        "return package.searchpath(long, '?')",
        "return package.searchpath('a', marks)",
        "return package.searchpath(long, '?', '')",
        "package.path = marks return pcall(require, 'a')",
        "package.path = long return pcall(require, 'a')",
    ] {
        assert_eq!(
            state.run_under(source, |_| Limits::default().instructions(1000)),
            Err(Error::InstructionLimit { limit: 1000 }),
            "{source}"
        );
        assert_eq!(
            state.run_under(source, |_| Limits::default().instructions(1_000_000)),
            Ok(String::new()),
            "{source}"
        );
    }
}

#[test]
fn a_search_makes_room_for_the_names_it_makes_under_the_memory_limit() {
    let mut state = State::new(Bundled::default());
    state.run(
        "_G.name = string.rep('a', 1000)\n\
         _G.marks = string.rep('?', 1000)\n\
         _G.dots = string.rep('.', 1000)",
    );
    // Each makes a name of a megabyte: the path with the name in place of each `?`, or the name
    // with `rep` in place of each `.`.
    for source in [
        "return package.searchpath(name, marks)",
        "return package.searchpath(dots, '?', '.', name)",
        "package.path = marks return pcall(require, name)",
    ] {
        let mut limit = 0;
        let ran = state.run_under(source, |bytes| {
            limit = bytes + (64 << 10);
            Limits::default().memory(limit)
        });
        assert_eq!(ran, Err(Error::MemoryLimit { limit }), "{source}");
        let ran = state.run_under(source, |bytes| Limits::default().memory(bytes + (16 << 20)));
        assert_eq!(ran, Ok(String::new()), "{source}");
    }
}

#[test]
fn reading_a_module_counts_its_bytes_and_makes_room_for_them() {
    let comment = format!("--{}\nreturn 'read'", "x".repeat(1 << 20));
    let mut state = State::new(Bundled::of(&[("./big.lua", &comment)]));
    let source = "package.loaded.big = nil return require('big')";
    assert_eq!(
        state.run_under(source, |_| Limits::default().instructions(10_000)),
        Err(Error::InstructionLimit { limit: 10_000 })
    );
    let mut limit = 0;
    let ran = state.run_under(source, |bytes| {
        limit = bytes + (64 << 10);
        Limits::default().memory(limit)
    });
    assert_eq!(ran, Err(Error::MemoryLimit { limit }));
    assert_eq!(
        state.run_under(source, |bytes| {
            Limits::default()
                .instructions(2 << 20)
                .memory(bytes + (16 << 20))
        }),
        Ok(String::new())
    );
}

#[test]
fn compiling_a_module_raises_the_memory_limit_and_reads_the_source_length() {
    // About 40 KB of source, whose tree takes far more than its bytes.
    let sum = format!("return {}1", "1 + ".repeat(10_000));
    let mut state = State::new(Bundled::of(&[("./sum.lua", &sum)]));
    let mut limit = 0;
    let ran = state.run_under("return require('sum')", |bytes| {
        limit = bytes + (128 << 10);
        Limits::default().memory(limit)
    });
    assert_eq!(ran, Err(Error::MemoryLimit { limit }));
    // A source past the state's source length is a syntax error, which `require` reports as
    // PUC-Rio's `checkload` reports one.
    assert_eq!(
        state.run_under("print(pcall(require, 'sum'))", |_| Limits::default()
            .source_len(1000)),
        Ok(
            "false\terror loading module 'sum' from file './sum.lua':\n\t\
            source of 1001 bytes is longer than the limit of 1000 bytes (Limits::source_len)\n"
                .to_owned()
        )
    );
    assert_eq!(
        state.run("print(require('sum'), package.loaded.sum)"),
        "10001\t10001\n"
    );
}

#[test]
fn a_long_list_of_searchers_stops_at_the_instruction_limit() {
    let mut state = State::new(Bundled::default());
    // `rawlen` gives a number, which no searcher's message counts, and does no work of its own, so
    // only the searchers that `require` tries count.
    state.run("local many = {} for i = 0, 99999 do many[i] = rawlen end _G.many = many");
    let source = "package.searchers = many print(pcall(require, 'missing'))";
    assert_eq!(
        state.run_under(source, |_| Limits::default().instructions(1000)),
        Err(Error::InstructionLimit { limit: 1000 })
    );
    assert_eq!(
        state.run_under(source, |_| Limits::default().instructions(1_000_000)),
        Ok("false\tmodule 'missing' not found:\n".to_owned())
    );
}

#[test]
fn modules_that_require_each_other_with_no_end_raise_c_stack_overflow() {
    // Each `require` runs its module with a plain call, and a plain call takes 13,600 bytes of
    // stack in a debug build on the x86-64 Linux development machine, so the 200 levels run on a
    // thread with room for them. PUC-Rio's parser reaches the limit of nested C calls first, so its
    // message is `error loading module 'b' from file './b.lua':` and then `C stack overflow`.
    let printed = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let mut state = State::new(Bundled::of(&[
                ("./a.lua", "return require('b')"),
                ("./b.lua", "return require('a')"),
            ]));
            state.run("print(pcall(require, 'a'))\nprint(package.loaded.a, package.loaded.b)")
        })
        .expect("the thread starts")
        .join()
        .expect("the thread doesn't panic");
    assert_eq!(printed, "false\tC stack overflow\nnil\tnil\n");
}
