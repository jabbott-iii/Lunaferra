//! Tests of the io library that its conformance script can't make: the limits a host sets, which
//! stop a read, `dofile`, and `loadfile` before they take more memory or work than the limits
//! allow (ADR-0059, ADR-0060), the stack's room for a read's formats, a write after a read, which
//! C leaves undefined, and what `os.exit` writes before it stops the script (ADR-0068). Each runs
//! Lunaferra source through `Vm::load_text` in a state with the base, string, table, io, and os
//! libraries, under `FileAccess::ReadWrite` of a folder of the test's own.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use lunaferra_stdlib::{FileAccess, Os, open_base, open_io, open_os, open_string, open_table};
use lunaferra_vm::{Arenas, Error, Limits, Value, Vm};

/// A state with the base, string, table, io, and os libraries, its folder, and what it printed.
struct State {
    vm: Vm,
    folder: PathBuf,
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
    /// Returns a state whose scripts reach only a new, empty folder for the test `name`.
    fn new(name: &str) -> Self {
        let folder = tmp_folder().join(format!("stdlib-io-{name}"));
        if folder.exists() {
            fs::remove_dir_all(&folder).expect("the old folder is removed");
        }
        fs::create_dir_all(&folder).expect("the folder is made");
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_table(&mut vm).expect("the table library opens");
        open_io(&mut vm, FileAccess::ReadWrite(folder.clone())).expect("the io library opens");
        open_os(&mut vm, Os::All, FileAccess::ReadWrite(folder.clone()))
            .expect("the os library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self { vm, folder, output }
    }

    /// Writes `bytes` to the file `name` in the state's folder.
    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.folder.join(name), bytes).expect("the file is written");
    }

    /// Returns what the file `name` in the state's folder holds now.
    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.folder.join(name)).expect("the file is read")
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

    /// Runs `source` with no limits, and returns what it printed, or the text of its error.
    fn run(&mut self, source: &str) -> Result<String, String> {
        self.run_under(source, |_| Limits::none()).map_err(|error| {
            let text = String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned();
            if let Error::Value(value) = error {
                self.vm.heap_mut().release(value).expect("a release");
            }
            text
        })
    }
}

#[test]
fn a_read_with_more_formats_than_the_stack_has_room_for_raises_stack_overflow() {
    let mut state = State::new("formats");
    state.write("lines.txt", b"x\n");
    // The stack holds 1,000,000 values, as PUC-Rio's does, the frames below the call's included:
    // here 499,986 formats on it leave no room for 499,986 values more and the 20 a native
    // function may push, and `read` reads nothing, but 499,985 do. The numeric `for` stops before
    // its end, so it stores `count` formats.
    for (count, printed) in [
        (
            499_986,
            "false\ttest:1: stack overflow (too many arguments)\nx\tnil\n",
        ),
        (499_985, "true\tx\tnil\nnil\n"),
    ] {
        let source = format!(
            "local formats = {{}} for i = 0, {} do formats[i] = 'l' end \
             local f = io.open('lines.txt') \
             print(pcall(function() local all = {{f:read(table.unpack(formats))}} return all[0], all[1] end)) \
             print(f:read('l', 'l'))",
            count
        );
        assert_eq!(state.run(&source), Ok(printed.to_owned()), "{count}");
    }
}

#[test]
fn a_write_after_a_read_lands_where_the_read_stopped() {
    let mut state = State::new("write-after-read");
    state.write("letters.txt", b"abcdef");
    // The read takes the whole file into the buffer, but the write goes after the two bytes read.
    assert_eq!(
        state.run(
            "local f = io.open('letters.txt', 'r+') \
             print(f:read(2), f:write('XY') == f, f:read(1), f:seek('set'), f:read('a'), f:close())"
        ),
        Ok("ab\ttrue\te\t0\tabXYef\ttrue\n".to_owned())
    );
    assert_eq!(state.read("letters.txt"), b"abXYef");
}

#[test]
fn each_read_counts_a_work_unit_for_each_byte_it_reads() {
    let mut state = State::new("units");
    state.write("line.txt", &[b'x'; 10_000]);
    state.write("digits.txt", &[b'1'; 150]);
    for (source, limit) in [
        ("return io.open('line.txt'):read('l')", 1000),
        ("return io.open('line.txt'):read('L')", 1000),
        ("return io.open('line.txt'):read(5000)", 1000),
        ("return io.open('line.txt'):read('a')", 1000),
        ("for line in io.lines('line.txt') do end", 1000),
        ("return io.open('digits.txt'):read('n')", 100),
    ] {
        assert_eq!(
            state.run_under(source, |_| Limits::default().instructions(limit)),
            Err(Error::InstructionLimit { limit }),
            "{source}"
        );
        assert!(
            state
                .run_under(source, |_| Limits::default().instructions(20_000))
                .is_ok(),
            "{source}"
        );
    }
}

#[test]
fn a_read_makes_room_for_what_it_reads_under_the_memory_limit() {
    let mut state = State::new("memory");
    state.write("big.txt", &vec![b'x'; 1 << 20]);
    for source in [
        "return io.open('big.txt'):read('a')",
        "return io.open('big.txt'):read(1 << 20)",
        "return io.open('big.txt'):read('l')",
    ] {
        let mut limit = 0;
        let ran = state.run_under(source, |bytes| {
            limit = bytes + (64 << 10);
            Limits::default().memory(limit)
        });
        assert_eq!(ran, Err(Error::MemoryLimit { limit }), "{source}");
        let ran = state.run_under(source, |bytes| Limits::default().memory(bytes + (4 << 20)));
        assert_eq!(ran, Ok(String::new()), "{source}");
    }
}

#[test]
fn dofile_and_loadfile_raise_the_memory_limit_that_reading_or_compiling_meets() {
    let mut state = State::new("load");
    // About 40 KB of source, whose tree takes far more than its bytes.
    let source = format!("return {}1", "1 + ".repeat(10_000));
    state.write("big.lua", source.as_bytes());
    for (call, room) in [
        // Too little room to read the file.
        ("dofile('big.lua')", 16 << 10),
        ("loadfile('big.lua')", 16 << 10),
        // Room to read it, but not to compile it.
        ("dofile('big.lua')", 128 << 10),
        ("loadfile('big.lua')", 128 << 10),
    ] {
        let mut limit = 0;
        let ran = state.run_under(&format!("print(pcall({call}))"), |bytes| {
            limit = bytes + room;
            Limits::default().memory(limit)
        });
        assert_eq!(
            ran,
            Err(Error::MemoryLimit { limit }),
            "{call} with {room} bytes"
        );
    }
    assert_eq!(
        state.run("print(dofile('big.lua'), type(loadfile('big.lua')))"),
        Ok("10001\tfunction\n".to_owned())
    );
}

#[test]
fn os_exit_writes_what_the_buffer_of_each_open_file_holds_before_it_stops() {
    let mut state = State::new("exit");
    let ran = state.run_under(
        "local kept = io.open('kept.txt', 'w') kept:write('kept') \
         local closed = io.open('closed.txt', 'w') closed:write('closed') closed:close() \
         local other = io.open('other.txt', 'w') other:write('other') \
         print(#io.open('kept.txt'):read('a')) os.exit(3) print('after')",
        |_| Limits::default(),
    );
    assert_eq!(
        ran,
        Err(Error::Exit {
            status: 3,
            close: false
        })
    );
    // The state, and the files it holds open, are still alive.
    assert_eq!(*state.output.borrow(), b"0\n");
    assert_eq!(state.read("kept.txt"), b"kept");
    assert_eq!(state.read("closed.txt"), b"closed");
    assert_eq!(state.read("other.txt"), b"other");
}

#[test]
fn os_exit_without_the_io_library_only_stops_the_script() {
    let mut vm = Vm::with_seed(0).expect("a state");
    open_base(&mut vm).expect("the base library opens");
    open_os(&mut vm, Os::All, FileAccess::NoFiles).expect("the os library opens");
    let chunk = vm
        .load_text(b"os.exit(true, true)", b"=test", None)
        .expect("the source compiles");
    assert_eq!(
        vm.call(chunk, &[]),
        Err(Error::Exit {
            status: 0,
            close: true
        })
    );
    vm.heap_mut().release(chunk).expect("a release");
    let chunk = vm
        .load_text(b"return io", b"=test", None)
        .expect("the source compiles");
    assert_eq!(vm.call(chunk, &[]), Ok(vec![Value::Nil]));
    vm.heap_mut().release(chunk).expect("a release");
}
