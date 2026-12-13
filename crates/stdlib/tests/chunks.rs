//! Tests of precompiled chunks in the standard library (ADR-0073): `string.dump`, and `load`,
//! `loadfile`, `dofile`, and `require` of a binary chunk, in a state whose host granted binary
//! chunks with `Vm::set_binary_chunks` and in one whose host didn't. Each runs Lunaferra source
//! through `Vm::load_text` in a state with the base, string, io, and package libraries, under
//! `FileAccess::ReadWrite` of a folder of the test's own, which `require`'s loader reads too.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use lunaferra_stdlib::{FileAccess, open_base, open_io, open_package, open_string};
use lunaferra_vm::{Arenas, Detail, Error, Limits, Value, Vm};

/// A state with the base, string, io, and package libraries, and what it printed.
struct State {
    vm: Vm,
    output: Rc<RefCell<Vec<u8>>>,
}

/// The folder for tests' files: the one `CARGO_TARGET_TMPDIR` names when the test runs, as
/// `cargo xtask test` sets it on a device, or else the one Cargo fixed when it compiled the test.
fn tmp_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        std::path::PathBuf::from,
    )
}

impl State {
    /// Returns a state whose scripts reach only a new, empty folder for the test `name`, and may
    /// load and dump precompiled chunks when `binary` is true.
    fn new(name: &str, binary: bool) -> Self {
        let folder = tmp_folder().join(format!("stdlib-chunks-{name}"));
        if folder.exists() {
            fs::remove_dir_all(&folder).expect("the old folder is removed");
        }
        fs::create_dir_all(&folder).expect("the folder is made");
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        vm.set_binary_chunks(binary);
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        let files = FileAccess::ReadWrite(folder);
        open_io(&mut vm, files.clone()).expect("the io library opens");
        open_package(&mut vm, Rc::new(files)).expect("the package library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, output }
    }

    /// Runs `source` with `arguments` under `limits`, and returns what it printed, or the text of
    /// its error. The state has no limits again afterward.
    fn call(
        &mut self,
        source: &str,
        arguments: &[Value],
        limits: Limits,
    ) -> Result<String, String> {
        self.output.borrow_mut().clear();
        let chunk = self
            .vm
            .load_text(source.as_bytes(), b"=test", None)
            .expect("the source compiles");
        self.vm.heap_mut().set_limits(limits);
        let results = self.vm.call(chunk, arguments);
        let heap = self.vm.heap_mut();
        heap.set_limits(Limits::none());
        heap.release(chunk).expect("a release");
        match results {
            Ok(values) => {
                for value in values {
                    heap.release(value).expect("a release");
                }
                Ok(String::from_utf8_lossy(&self.output.borrow()).into_owned())
            }
            Err(error) => {
                let text = String::from_utf8_lossy(&heap.error_text(&error)).into_owned();
                if let Error::Value(value) = error {
                    heap.release(value).expect("a release");
                }
                Err(text)
            }
        }
    }

    /// Runs `source`, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.call(source, &[], Limits::none())
    }

    /// Returns a Lua function of `source`, which the host compiles, so it counts no work units.
    fn function(&mut self, source: &str) -> Value {
        self.vm
            .load_text(source.as_bytes(), b"=f", None)
            .expect("the source compiles")
    }
}

/// Checks that `source` prints `expected` in a new state for the test `name` that may load and
/// dump precompiled chunks.
#[track_caller]
fn prints(name: &str, source: &str, expected: &str) {
    assert_eq!(
        State::new(name, true).run(source),
        Ok(expected.to_owned()),
        "{source}"
    );
}

#[test]
fn without_the_grant_no_script_loads_or_dumps_a_chunk() {
    let mut state = State::new("refused", false);
    let function = state.function("return {answer = 42}");
    let chunk = state
        .vm
        .dump(function, Detail::Full)
        .expect("a dump")
        .expect("a chunk");
    let chunk = state.vm.heap_mut().create_string(&chunk).expect("a string");
    let source = "local chunk = ...
        print(string.dump)
        print(load(chunk))
        print(load(chunk, '=c', 'b'))
        local file = io.open('mod.lua', 'wb') file:write(chunk) file:close()
        print(loadfile('mod.lua'))
        print(pcall(dofile, 'mod.lua'))
        print(pcall(require, 'mod'))";
    assert_eq!(
        state.call(source, &[chunk], Limits::default()),
        Ok("nil\n\
            nil\tattempt to load a binary chunk (mode is 't')\n\
            nil\tattempt to load a binary chunk (mode is '')\n\
            nil\tattempt to load a binary chunk (mode is 't')\n\
            false\tattempt to load a binary chunk (mode is 't')\n\
            false\terror loading module 'mod' from file './mod.lua':\n\
            \tattempt to load a binary chunk (mode is 't')\n"
            .to_owned())
    );
}

#[test]
fn load_reads_a_dumped_function_when_its_mode_allows_binary() {
    prints(
        "load_reads_a_dumped_function_when_its_mode_allows_binary",
        "local c = string.dump(function(a, b) return a + b, x end)
         print(c:sub(0, 10) == '\\27Lunaferra', load(c)(2, 3))
         print(load(c, '=c', 'b')(4, 5))
         print(load(c, '=c', 't'))
         print(load('return 1', '=t', 'b'))
         print(load(c, '=c', 'bt', {x = 'env'})(0, 0))
         local at = {-1}
         print(load(function() at[0] = at[0] + 1 return c:sub(at[0], at[0] + 1) end)(6, 7))",
        "true\t5\tnil\n\
         9\tnil\n\
         nil\tattempt to load a binary chunk (mode is 't')\n\
         nil\tattempt to load a text chunk (mode is 'b')\n\
         0\tenv\n\
         13\tnil\n",
    );
}

#[test]
fn load_gives_puc_rio_s_message_for_a_bad_chunk() {
    prints(
        "load_gives_puc_rio_s_message_for_a_bad_chunk",
        "local c = string.dump(function() end)
         print(load(c:sub(0, 20), '=c'))
         print(load(c:sub(0, 20), '@c.luac'))
         print(load(c:sub(0, 20)))
         print(load(c + 'x', 'c'))",
        &format!(
            "nil\tc: bad binary format (truncated chunk)\n\
             nil\tc.luac: bad binary format (truncated chunk)\n\
             nil\tbinary string: bad binary format (truncated chunk)\n\
             nil\tc: bad binary format (malformed chunk at byte {}: bytes after the main \
             function)\n",
            dumped_length("function() end")
        ),
    );
}

/// Returns the length of the chunk of the function `function` from a chunk named `test`, as
/// `string.dump` writes it.
fn dumped_length(function: &str) -> usize {
    let mut state = State::new("length", true);
    let chunk = state
        .vm
        .load_text(format!("return {function}").as_bytes(), b"=test", None)
        .expect("the source compiles");
    let results = state.vm.call(chunk, &[]).expect("the chunk runs");
    let dumped = state
        .vm
        .dump(results[0], Detail::Full)
        .expect("a dump")
        .expect("a chunk");
    dumped.len()
}

#[test]
fn dump_writes_only_a_lua_function() {
    prints(
        "dump_writes_only_a_lua_function",
        "print(pcall(string.dump))
         print(pcall(string.dump, 1))
         print(pcall(function() return string.dump(print) end))",
        "false\tbad argument #1 to 'string.dump' (function expected, got no value)\n\
         false\tbad argument #1 to 'string.dump' (function expected, got number)\n\
         false\ttest:3: unable to dump given function\n",
    );
}

#[test]
fn dump_strips_a_function_when_strip_is_true_as_an_if_tests_it() {
    prints(
        "dump_strips_a_function_when_strip_is_true_as_an_if_tests_it",
        "local function f() local t = nil return t.x end
         print(#string.dump(f, true) < #string.dump(f))
         print(string.dump(f, 0) == string.dump(f), string.dump(f, 1) == string.dump(f, true))
         print(pcall(load(string.dump(f))))
         print(pcall(load(string.dump(f, true))))
         local function g() error('boom') end
         print(pcall(load(string.dump(g))))
         print(pcall(load(string.dump(g, true))))",
        "true\n\
         true\ttrue\n\
         false\ttest:1: attempt to index a nil value (local 't')\n\
         false\t?:-1: attempt to index a nil value\n\
         false\ttest:6: boom\n\
         false\tboom\n",
    );
}

#[test]
fn dump_raises_the_error_of_the_bool_metamethod_of_strip() {
    // The truth of `strip` comes before the function is dumped, so a native function raises it
    // too.
    prints(
        "dump_raises_the_error_of_the_bool_metamethod_of_strip",
        "local strip = setmetatable({}, {__bool = function() error('no truth') end})
         print(pcall(string.dump, function() end, strip))
         print(pcall(string.dump, print, strip))",
        "false\ttest:1: no truth\n\
         false\ttest:1: no truth\n",
    );
}

#[test]
fn dump_raises_the_memory_limit_s_error_when_the_limit_leaves_no_room_for_the_chunk() {
    let mut state = State::new("room", true);
    let big = state.function(&format!("return {{{}}}", "1.5, ".repeat(5000)));
    let limit = state.vm.heap().bytes() + 4000;
    // The call fits within the limit, and the room for the chunk doesn't, whose error no `pcall`
    // catches.
    assert_eq!(
        state.call("local f = ...", &[big], Limits::default().memory(limit)),
        Ok(String::new())
    );
    let reached = Err(format!(
        "memory limit of {limit} bytes reached (Limits::memory)"
    ));
    assert_eq!(
        state.call("string.dump(...)", &[big], Limits::default().memory(limit)),
        reached
    );
    assert_eq!(
        state.call(
            "print(pcall(string.dump, ...))",
            &[big],
            Limits::default().memory(limit)
        ),
        reached
    );
    assert_eq!(
        state.call("string.dump(...)", &[big], Limits::none()),
        Ok(String::new())
    );
}

#[test]
fn dump_counts_a_work_unit_for_each_byte_it_writes() {
    let mut state = State::new("work", true);
    let short = state.function("return 'x'");
    let long = state.function(&format!("return '{}'", "x".repeat(101)));
    let lengths = [short, long].map(|function| {
        state
            .vm
            .dump(function, Detail::Full)
            .expect("a dump")
            .expect("a chunk")
            .len()
    });
    // The string's 100 bytes more, and the longer differences of the spans after it.
    assert_eq!(lengths[1] - lengths[0], 103);
    // The least instruction limit that the same script runs within grows by a unit for each byte.
    let needs = |state: &mut State, function: Value| {
        (0..10_000)
            .find(|&limit| {
                state
                    .call(
                        "string.dump(...)",
                        &[function],
                        Limits::default().instructions(limit),
                    )
                    .is_ok()
            })
            .expect("a limit")
    };
    let short_needs = needs(&mut state, short);
    let long_needs = needs(&mut state, long);
    assert_eq!(long_needs - short_needs, 103);
}

#[test]
fn loadfile_dofile_and_require_read_a_precompiled_file() {
    prints(
        "loadfile_dofile_and_require_read_a_precompiled_file",
        "local function save(name, ...)
            local file = io.open(name, 'wb') file:write(...) file:close()
         end
         save('add.luac', string.dump(function(a, b) return a + b end))
         save('script.luac', '#!/usr/bin/env lunaferra\\n', string.dump(function() return 42 end))
         save('mod.lua', string.dump(function() return {answer = 'from a chunk'} end))
         save('bad.luac', string.dump(function() end):sub(0, 15))
         print(loadfile('add.luac')(1, 2), dofile('script.luac'), require('mod').answer)
         print(loadfile('add.luac', 't'))
         print(loadfile('bad.luac'))",
        "3\t42\tfrom a chunk\n\
         nil\tattempt to load a binary chunk (mode is 't')\n\
         nil\tbad.luac: bad binary format (truncated chunk)\n",
    );
}
