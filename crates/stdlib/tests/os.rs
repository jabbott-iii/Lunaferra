//! Tests of the os library that its conformance script can't make: the clock a host gives, with a
//! time zone of its own, takes away, or that gives the time -1 (ADR-0067, ADR-0068); the work
//! units and the memory `os.date` counts under the limits a host sets (ADR-0059, ADR-0060); and
//! `os.remove` on folders, which the conformance runner's scripts can't make; and the functions
//! each part of the library holds (ADR-0074). Each runs Lunaferra source through `Vm::load_text` in
//! a state with the base, string, and os libraries, under `FileAccess::ReadWrite` of a folder of
//! the test's own.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use lunaferra_stdlib::{FileAccess, Os, open_base, open_os, open_string, open_table};
use lunaferra_vm::{Arenas, Clock, Error, Limits, Value, Vm, Zone};

/// 2026-03-08 09:00:00 UTC, when daylight saving time starts in [`Mountain`].
const SUMMER_STARTS: i64 = 1_772_960_400;

/// 2026-11-01 08:00:00 UTC, when daylight saving time ends in [`Mountain`].
const SUMMER_ENDS: i64 = 1_793_520_000;

/// A clock whose time a test sets, which has counted a second and a half of processor time, in a
/// zone seven hours behind UTC, MST, but six, MDT, in the summer of 2026.
#[derive(Debug)]
struct Mountain {
    time: Cell<i64>,
}

impl Clock for Mountain {
    fn time(&self) -> i64 {
        self.time.get()
    }

    fn processor_time(&self) -> Duration {
        Duration::from_millis(1500)
    }

    fn zone(&self, time: i64) -> Zone {
        if (SUMMER_STARTS..SUMMER_ENDS).contains(&time) {
            Zone::new(-6 * 3600, true, "MDT")
        } else {
            Zone::new(-7 * 3600, false, "MST")
        }
    }
}

/// A state with the base, string, and os libraries, its clock, its folder, and what it printed.
struct State {
    vm: Vm,
    clock: Rc<Mountain>,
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
    /// Returns a state whose clock reads `time` and whose scripts reach only a new, empty folder
    /// for the test `name`.
    fn new(name: &str, time: i64) -> Self {
        let folder = tmp_folder().join(format!("stdlib-os-{name}"));
        if folder.exists() {
            fs::remove_dir_all(&folder).expect("the old folder is removed");
        }
        fs::create_dir_all(&folder).expect("the folder is made");
        let mut vm = Vm::with_seed(0).expect("a state");
        // The tests set the limits they check, and run everything else with none (ADR-0075).
        vm.heap_mut().set_limits(Limits::none());
        let clock = Rc::new(Mountain {
            time: Cell::new(time),
        });
        vm.set_clock(Some(Rc::clone(&clock) as Rc<dyn Clock>));
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        open_os(&mut vm, Os::All, FileAccess::ReadWrite(folder.clone()))
            .expect("the os library opens");
        let output: Rc<RefCell<Vec<u8>>> = Rc::default();
        let sink = Rc::clone(&output);
        vm.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
        Self {
            vm,
            clock,
            folder,
            output,
        }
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
            String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned()
        })
    }
}

/// Returns the names in the table `os` of a state with a clock, the base and table libraries, and
/// the part `os` of the os library, sorted and joined with spaces.
fn names_of(os: Os) -> String {
    let mut vm = Vm::with_seed(0).expect("a state");
    vm.set_clock(Some(Rc::new(Mountain { time: Cell::new(0) })));
    open_base(&mut vm).expect("the base library opens");
    open_table(&mut vm).expect("the table library opens");
    open_os(&mut vm, os, FileAccess::NoFiles).expect("the os library opens");
    let chunk = vm
        .load_text(
            b"local names = {} for name in pairs(os) do names[#names] = name end \
              table.sort(names) return table.concat(names, ' ')",
            b"=names",
            None,
        )
        .expect("the source compiles");
    let results = vm.call(chunk, &[]).expect("the chunk runs");
    let Value::String(names) = results[0] else {
        panic!("the chunk returns a string, not {:?}", results[0]);
    };
    String::from_utf8_lossy(vm.heap().string_bytes(names).expect("a string")).into_owned()
}

#[test]
fn each_part_of_the_library_holds_exactly_its_own_functions() {
    assert_eq!(names_of(Os::Time), "clock date difftime time");
    assert_eq!(
        names_of(Os::System),
        "execute exit getenv remove rename setlocale tmpname"
    );
    assert_eq!(
        names_of(Os::All),
        "clock date difftime execute exit getenv remove rename setlocale time tmpname"
    );
}

#[test]
fn time_date_and_clock_read_the_clock_the_host_gave() {
    let mut state = State::new("clock", 1_783_168_496);
    assert_eq!(
        state.run("print(os.time(), os.clock(), os.date('!%F %T'), os.date('%F %T %z %Z'))"),
        Ok("1783168496\t1.5\t2026-07-04 12:34:56\t2026-07-04 06:34:56 -0600 MDT\n".to_owned())
    );
    state.clock.time.set(1_798_200_000);
    assert_eq!(
        state.run("print(os.time(), os.date('%F %T %z %Z'), os.date('*t').isdst)"),
        Ok("1798200000\t2026-12-25 05:00:00 -0700 MST\tfalse\n".to_owned())
    );
}

#[test]
fn local_time_comes_from_the_zone_the_clock_gives() {
    let mut state = State::new("zone", 0);
    assert_eq!(
        state.run(
            "local summer = {year = 2026, month = 7, day = 1} \
             local winter = {year = 2026, month = 1, day = 1} \
             print(os.time(summer), summer.hour, summer.isdst) \
             print(os.time(winter), winter.hour, winter.isdst) \
             local t = os.date('*t', 1783168496) \
             print(t.year, t.month, t.day, t.hour, t.min, t.sec, t.isdst)"
        ),
        Ok("1782928800\t12\ttrue\n\
            1767294000\t12\tfalse\n\
            2026\t7\t4\t6\t34\t56\ttrue\n"
            .to_owned())
    );
    // Standard time asked for in the summer takes standard time's offset, and the fields then
    // give the summer's local time of that moment, as glibc's `mktime` gives them.
    assert_eq!(
        state.run(
            "local t = {year = 2026, month = 7, day = 1, hour = 12, isdst = false} \
             print(os.time(t), t.hour, t.isdst) \
             t = {year = 2026, month = 1, day = 1, hour = 12, isdst = true} \
             print(os.time(t), t.hour, t.isdst)"
        ),
        Ok("1782932400\t13\ttrue\n1767290400\t11\tfalse\n".to_owned())
    );
}

#[test]
fn time_and_clock_raise_an_error_once_the_host_takes_the_clock_away() {
    let mut state = State::new("no-clock", 0);
    state.vm.set_clock(None);
    assert_eq!(
        state.run(
            "print(pcall(os.time)) print(pcall(os.clock)) print(pcall(os.date)) \
             print(os.time({year = 2026, month = 7, day = 1}), os.date('%F %T %Z', 0))"
        ),
        Ok("false\tno clock\n\
            false\tno clock\n\
            false\tbad argument #2 to 'os.date' (number expected, got no value)\n\
            1782907200\t1970-01-01 00:00:00 UTC\n"
            .to_owned())
    );
}

#[test]
fn time_refuses_the_time_minus_one_that_a_clock_gives() {
    let mut state = State::new("minus-one", -1);
    assert_eq!(
        state.run("print(pcall(os.time)) print(os.date('!%F %T'))"),
        Ok(
            "false\ttime result cannot be represented in this installation\n\
            1969-12-31 23:59:59\n"
                .to_owned()
        )
    );
}

#[test]
fn date_counts_a_work_unit_for_each_byte_it_writes() {
    let mut state = State::new("units", 0);
    // Each format is a literal, which costs no units, and the call itself counts a few: 10,000
    // plain bytes, 1,000 dates of 24 bytes, and 5,000 percent signs.
    for (format, written) in [
        ("x".repeat(10_000), 10_000),
        ("%c".repeat(1000), 24_000),
        ("%%".repeat(5000), 5000),
    ] {
        let source = format!("return os.date('{format}', 0)");
        let limit = written - 10;
        assert_eq!(
            state.run_under(&source, |_| Limits::default().instructions(limit)),
            Err(Error::InstructionLimit { limit }),
            "{written}"
        );
        assert_eq!(
            state.run_under(&source, |_| Limits::default().instructions(written + 100)),
            Ok(String::new()),
            "{written}"
        );
    }
}

#[test]
fn date_makes_room_for_what_it_writes_under_the_memory_limit() {
    let mut state = State::new("memory", 0);
    // 2,400,000 bytes of dates from a format of 200,000.
    let source = "return os.date(string.rep('%c', 100000), 0)";
    let mut limit = 0;
    let ran = state.run_under(source, |bytes| {
        limit = bytes + (1 << 20);
        Limits::default().memory(limit)
    });
    assert_eq!(ran, Err(Error::MemoryLimit { limit }));
    assert_eq!(
        state.run_under(source, |bytes| Limits::default().memory(bytes + (8 << 20))),
        Ok(String::new())
    );
}

/// The system's number for a folder that isn't empty, C's `ENOTEMPTY`, which the stdlib gives on
/// Unix: 66 on macOS and iOS, as on the BSDs. On Linux and Android it is 39, and the stdlib gives
/// glibc's 39 on every target that isn't Unix.
#[cfg(target_vendor = "apple")]
const NOT_EMPTY: i64 = 66;
#[cfg(not(target_vendor = "apple"))]
const NOT_EMPTY: i64 = 39;

#[test]
fn remove_removes_an_empty_folder_but_not_a_full_one() {
    let mut state = State::new("folders", 0);
    fs::create_dir(state.folder.join("empty")).expect("the folder is made");
    fs::create_dir(state.folder.join("full")).expect("the folder is made");
    fs::write(state.folder.join("full").join("file"), b"").expect("the file is written");
    assert_eq!(
        state.run("print(os.remove('empty')) print(os.remove('full'))"),
        Ok(format!(
            "true\nnil\tfull: Directory not empty\t{NOT_EMPTY}\n"
        ))
    );
    assert!(!state.folder.join("empty").exists());
    assert!(state.folder.join("full").join("file").exists());
}
