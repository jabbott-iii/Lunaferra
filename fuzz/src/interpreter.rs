//! The `interpreter` target, which runs each input that loads, in a state with the base, string,
//! table, list, tuple, set, math, utf8, coroutine, and `debug` libraries, the time functions of
//! `os`, and `io` and `package` with no file access, under a memory limit and an instruction limit.
//!
//! The limits end every run: a program that loops forever, as many that `generate_program` writes
//! do, stops at the instruction limit, and one that keeps what it makes stops at the memory limit,
//! with [`Error::InstructionLimit`] or [`Error::MemoryLimit`], which no protected call in the
//! program catches (ADR-0014: the VM is the sandbox). So the fuzzer's time limit finds work that
//! the instruction limit doesn't count, and a panic or a crash finds a bug in the VM or the
//! libraries. A pattern that makes the matcher backtrack stops at the instruction limit too, since
//! each step of the matcher counts a work unit (ADR-0060), and so does a table function given a
//! long range, such as `table.move` over 2^40 absent keys, since it counts a work unit for each
//! element it reads or writes (ADR-0062), and so does a collection function, which counts one for
//! each element it reads, writes, moves, or compares (ADR-0063), and a utf8 function, which counts
//! one for each byte it reads or makes (ADR-0064), and an `io` function, which counts one for each
//! byte it reads or writes (ADR-0068), and `require` and `package.searchpath`, which count one for
//! each byte they compare or make and one for each searcher tried (ADR-0070), and a read of a
//! stack's levels, which counts one for each level, and `debug.traceback`, which counts one for each
//! byte it writes (ADR-0072). A hook runs within the call's limits too. The limits count what
//! every coroutine of a call runs and holds, so a coroutine that loops forever ends the call that
//! resumed it (ADR-0053).
//!
//! For each input, the target makes a state with [`Vm::with_seed`], opens the base, string, table,
//! list, tuple, set, math, utf8, coroutine, and `debug` libraries in it, `os` with [`Os::Time`], and `io`
//! and `package` with [`FileAccess::NoFiles`], so that no input reaches a file, a command, or the
//! process's streams, and `require` finds only the loaders of `package.preload` and the searchers
//! an input adds, and the state has no clock, so `os.date` needs its time. It sets the limits, and
//! loads the input as `load` reads a string, as the chunk `=fuzz`. It checks that loading gives a
//! function, a syntax error, or the memory limit's error, since reading a source counts against the
//! memory left (ADR-0042). It calls the function twice, because the state must be ready for another
//! call however a call ends, and releases what each call returns, or the value of the error it
//! raises. Then it releases the function and runs a collection, with the finalizers it queues. It
//! checks that no step gives an internal error, which only a bug in Lunaferra raises (ADR-0051),
//! and that after each call and after the collection, the heap counts no more bytes than the memory
//! limit allows.
//!
//! Like the other targets, it fails an input through [`check`], so it holds no branch that only a
//! bug could take. No sink or input source is set, so what `print`, `warn`, `io.write`, and
//! `io.stderr` write goes nowhere, `io.read` and `debug.debug` find the end of their input at once,
//! and the child process's standard streams stay the fuzzer's.

use std::rc::Rc;

use lunaferra_stdlib::{
    FileAccess, Os, open_base, open_coroutine, open_debug, open_io, open_list, open_math, open_os,
    open_package, open_set, open_string, open_table, open_tuple, open_utf8,
};
use lunaferra_vm::{Arenas, Error, Heap, Limits, Value, Vm};

use crate::syntax::check;

/// The name of the chunk that the target loads each input as.
const CHUNK: &[u8] = b"=fuzz";

/// The most bytes a state may hold: 1 MiB, 1,048,576 bytes. A new state with the base, string,
/// table, list, tuple, set, math, utf8, coroutine, `debug`, `os`, `io`, and `package` libraries takes
/// 38,084 of them, and reading a source at most 176 for each byte (ADR-0042), so every source of up
/// to 5,741 bytes can be read: each input of the corpus, and all but four of the programs that
/// `generate_program` writes from seeds 0 to 199,999, whose median length is 47 bytes. The limit
/// also bounds the bytes that one instruction can copy, as [`INSTRUCTIONS`] describes.
const MEMORY: u64 = 1 << 20;

/// The most instructions and work units each call from the target may run.
///
/// In a debug build on an Intel Core i7-11800H, a loop runs 10,000 instructions in under 2 ms, so
/// a program that loops forever costs little of a campaign's time. Joining strings with `+`
/// copies their bytes, which counts no work units, so one instruction can copy up to the memory
/// limit's bytes: 10,000 instructions of joins of strings of 256 KiB took 0.14 s, a seventh of
/// the fuzzer's default time limit, where 100,000 took 1.47 s, past it.
const INSTRUCTIONS: u64 = 10_000;

/// How many times the target calls the function it loads.
const CALLS: usize = 2;

/// Runs `input` in a state of its own with the base, string, table, list, tuple, set, math, utf8,
/// coroutine, `debug`, `os`, `io`, and `package` libraries, under the target's limits, and checks how each
/// step ends, as the module's docs describe.
pub(crate) fn interpreter(input: &[u8]) {
    let ran = state().and_then(|mut vm| {
        vm.heap_mut().set_limits(limits());
        let loaded = vm.load_text(input, CHUNK, None);
        check(
            loads(&loaded),
            format_args!("`Vm::load_text` gives {loaded:?}"),
        );
        loaded.map_or(Ok(()), |function| {
            run(&mut vm, function, Error::is_internal)
        })
    });
    check(
        no_internal_error(&ran),
        format_args!("running the input gives the internal error {ran:?}"),
    );
}

/// Returns a new state, made from seed 0, with the base, string, table, list, tuple, set, math,
/// utf8, coroutine, and `debug` libraries, `os`'s time functions, and `io` and `package` with no
/// file access, under a new heap's default limits until the caller sets the target's own.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation.
pub(crate) fn state() -> Result<Vm, Error> {
    Vm::with_seed(0).and_then(|mut vm| {
        open_base(&mut vm)
            .and_then(|()| open_string(&mut vm))
            .and_then(|()| open_table(&mut vm))
            .and_then(|()| open_list(&mut vm))
            .and_then(|()| open_tuple(&mut vm))
            .and_then(|()| open_set(&mut vm))
            .and_then(|()| open_math(&mut vm))
            .and_then(|()| open_utf8(&mut vm))
            .and_then(|()| open_coroutine(&mut vm))
            .and_then(|()| open_debug(&mut vm))
            .and_then(|()| open_os(&mut vm, Os::Time, FileAccess::NoFiles))
            .and_then(|()| open_io(&mut vm, FileAccess::NoFiles))
            .and_then(|()| open_package(&mut vm, Rc::new(FileAccess::NoFiles)))
            .map(|()| vm)
    })
}

/// The limits the target runs each input under.
pub(crate) fn limits() -> Limits {
    Limits::default().memory(MEMORY).instructions(INSTRUCTIONS)
}

/// Whether `loaded`, what `Vm::load_text` gives for an input, is a function, a syntax error, or
/// the memory limit's error.
fn loads(loaded: &Result<Value, Error>) -> bool {
    match loaded {
        Ok(value) => matches!(value, Value::Function(_)),
        Err(error) => matches!(error, Error::Syntax(_) | Error::MemoryLimit { .. }),
    }
}

/// Whether `outcome` is no internal error: `Ok`, or an error that isn't internal.
pub(crate) fn no_internal_error<T>(outcome: &Result<T, Error>) -> bool {
    !outcome.as_ref().is_err_and(Error::is_internal)
}

/// Calls `function`, a counted reference that `vm` loaded, [`CALLS`] times, releases it, and runs
/// a collection. Checks that no call gives an error that `bug` holds to be one, such as an
/// internal error, and that the heap stays within the memory limit after each call and after the
/// collection.
///
/// # Errors
///
/// Returns the error of a release or of the collection, such as a limit's error when a finalizer
/// runs past the instruction limit.
pub(crate) fn run(vm: &mut Vm, function: Value, bug: fn(&Error) -> bool) -> Result<(), Error> {
    (0..CALLS)
        .try_for_each(|_| {
            let outcome = vm.call(function, &[]);
            check(
                !outcome.as_ref().is_err_and(bug),
                format_args!("the call gives the internal error {outcome:?}"),
            );
            release(vm.heap_mut(), outcome).map(|()| within_limit(vm.heap()))
        })
        .and_then(|()| vm.heap_mut().release(function))
        .and_then(|()| vm.collect())
        .map(|()| within_limit(vm.heap()))
}

/// Releases what `outcome`, a call's, holds: its results, or the value of the error it raised.
///
/// # Errors
///
/// Returns the error of a release.
fn release(heap: &mut Heap, outcome: Result<Vec<Value>, Error>) -> Result<(), Error> {
    match outcome {
        Ok(results) => results
            .into_iter()
            .try_for_each(|result| heap.release(result)),
        Err(Error::Value(value)) => heap.release(value),
        Err(_) => Ok(()),
    }
}

/// Checks that `heap` counts no more bytes than the memory limit allows.
fn within_limit(heap: &Heap) {
    check(
        heap.bytes() <= MEMORY,
        format_args!(
            "the heap counts {} bytes, past the memory limit of {MEMORY}",
            heap.bytes()
        ),
    );
}

#[cfg(test)]
mod tests {
    use lunaferra_testkit::{Source, generate_program};
    use lunaferra_vm::{Error, Heap, Value, Vm};

    use super::{interpreter, limits, loads, no_internal_error, release, state, within_limit};

    #[test]
    fn opens_the_thirteen_libraries_in_38084_bytes() {
        let mut vm = state().unwrap();
        assert_eq!(vm.heap().bytes(), 38_084);
        let source = b"local t = {3, 1, 2} table.sort(t) \
                       return t[0], t[2], select('#', table.unpack(t)), \
                         string.rep('a', 2) == 'aa', \
                         list((5, 6)):pop(), tuple([7, 7]):count(7), #set([1, 1]), \
                         math.floor(2.5), utf8.len('\\u{F1}'), \
                         coroutine.wrap(function() coroutine.yield(4) end)(), \
                         os.time == nil and os.date('!%Y', 0) == '1970', \
                         io.type(io.write('x')) == 'file' and io.read() == nil, \
                         pcall(io.open, 'x') == false, \
                         package.loadlib('x', 'y') == nil and not pcall(require, 'x'), \
                         debug.getinfo(1, 'S').what == 'main' and debug.debug() == nil";
        let chunk = vm.load_text(source, b"=t", None).unwrap();
        assert_eq!(
            vm.call(chunk, &[]).unwrap(),
            [
                Value::Integer(1),
                Value::Integer(3),
                Value::Integer(3),
                Value::Boolean(true),
                Value::Integer(6),
                Value::Integer(2),
                Value::Integer(1),
                Value::Integer(2),
                Value::Integer(1),
                Value::Integer(4),
                Value::Boolean(true),
                Value::Boolean(true),
                Value::Boolean(true),
                Value::Boolean(true),
                Value::Boolean(true)
            ]
        );
    }

    #[test]
    fn passes_programs_whose_table_and_list_functions_stop_at_the_instruction_limit() {
        for source in [
            &b"table.move({}, 0, 1 << 40, 0)"[..],
            b"table.create(1 << 30)",
            b"table.concat({}, '', 0, 1 << 40)",
            b"table.sort({3, 2, 1}, function() while true do end end)",
            b"list.sort([3, 2, 1], function() while true do end end)",
        ] {
            let mut vm = state().unwrap();
            vm.heap_mut().set_limits(limits());
            let chunk = vm.load_text(source, b"=t", None).unwrap();
            assert_eq!(
                vm.call(chunk, &[]),
                Err(Error::InstructionLimit { limit: 10_000 })
            );
            interpreter(source);
        }
    }

    #[test]
    fn passes_programs_whose_coroutines_stop_at_a_limit_or_stay_suspended() {
        for (source, error) in [
            (
                &b"coroutine.wrap(function() while true do end end)()"[..],
                Error::InstructionLimit { limit: 10_000 },
            ),
            (
                b"coroutine.resume(coroutine.create(function() \
                    local s = 's' while true do s = s + s end end))",
                Error::MemoryLimit { limit: 1 << 20 },
            ),
        ] {
            let mut vm = state().unwrap();
            vm.heap_mut().set_limits(limits());
            let chunk = vm.load_text(source, b"=t", None).unwrap();
            assert_eq!(vm.call(chunk, &[]), Err(error));
            interpreter(source);
        }
        interpreter(
            b"local co = coroutine.create(function() local a <close> = setmetatable({}, \
                {__close = function() end}) coroutine.yield(co) end) \
              coroutine.resume(co)",
        );
    }

    #[test]
    fn passes_a_program_that_returns_values_and_one_with_a_syntax_error() {
        interpreter(b"local t = {1, 2} return t, 's', 1.5, [t], (t,)");
        interpreter(b"x = = 1");
        interpreter(b"");
    }

    #[test]
    fn passes_a_program_that_raises_an_error_value_and_one_that_calls_nil() {
        interpreter(b"error({})");
        interpreter(b"a()");
    }

    #[test]
    fn passes_a_program_that_loops_forever_twice_stopped_by_the_instruction_limit() {
        interpreter(b"while true do end");
    }

    #[test]
    fn passes_a_program_that_keeps_what_it_makes_stopped_by_the_memory_limit() {
        interpreter(b"local s = 's' while true do s = s + s end");
        interpreter(b"t = {} while true do t[#t] = {} end");
    }

    #[test]
    fn passes_an_input_whose_reading_passes_the_memory_limit() {
        let mut source = b"return 0".to_vec();
        source.extend(b", 0".repeat(1 << 17));
        interpreter(&source);
    }

    #[test]
    fn passes_a_program_whose_finalizer_loops_forever_in_the_collection() {
        interpreter(b"t = setmetatable({}, {__gc = function() while true do end end}) t = nil");
    }

    #[test]
    fn passes_programs_that_catch_errors_and_collect_loops_of_garbage() {
        interpreter(
            b"local ok, e = pcall(error, {}) \
              for i = 0, 100 do local t = {} t.t = t end \
              collectgarbage() \
              return ok, e, pcall(function() while true do end end)",
        );
    }

    #[test]
    fn passes_every_generated_program() {
        for seed in 0..200 {
            interpreter(generate_program(&mut Source::from_seed(seed)).as_bytes());
        }
    }

    #[test]
    fn loads_a_function_a_syntax_error_and_the_memory_limits_error() {
        let mut vm = Vm::with_seed(0).unwrap();
        let function = vm.load_text(b"return 1", b"=t", None);
        assert!(matches!(function, Ok(Value::Function(_))));
        assert!(loads(&function));
        assert!(loads(&Err(Error::Syntax(Box::from(&b"t:1: no"[..])))));
        assert!(loads(&Err(Error::MemoryLimit { limit: 1 })));
        assert!(!loads(&Ok(Value::Integer(1))));
        assert!(!loads(&Err(Error::InvalidCode)));
    }

    #[test]
    fn tells_internal_errors_from_the_others() {
        assert!(no_internal_error(&Ok(())));
        assert!(no_internal_error::<()>(&Err(Error::OutOfMemory)));
        assert!(no_internal_error::<()>(&Err(Error::InstructionLimit {
            limit: 1
        })));
        assert!(!no_internal_error::<()>(&Err(Error::InvalidCode)));
    }

    #[test]
    fn releases_the_results_and_the_error_value_of_a_call() {
        let mut heap = Heap::with_seed(0);
        let table = heap.create_table(0, 0).unwrap();
        let string = heap.create_string(b"s").unwrap();
        assert_eq!(
            release(&mut heap, Ok(vec![table, string, Value::Nil])),
            Ok(())
        );
        let table = heap.create_table(0, 0).unwrap();
        assert_eq!(release(&mut heap, Err(Error::Value(table))), Ok(()));
        assert_eq!(release(&mut heap, Err(Error::IndexIsNil)), Ok(()));
        assert_eq!(heap.bytes(), 0);
        assert!(matches!(
            release(&mut heap, Err(Error::Value(table))),
            Err(Error::StaleHandle(_))
        ));
    }

    #[test]
    #[should_panic(expected = "past the memory limit of 1048576")]
    fn fails_a_heap_past_the_memory_limit() {
        let mut heap = Heap::with_seed(0);
        within_limit(&heap);
        heap.create_string(&[b's'; 1 << 20]).unwrap();
        within_limit(&heap);
    }
}
