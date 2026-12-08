//! The clock a host gives a state with `Vm::set_clock`, which native functions read through
//! `NativeCall::clock`, as the `os` library's time functions do (ADR-0028: the services a browser
//! lacks come from the host; ADR-0067: the clock is a trait), and the time zone it gives, UTC
//! unless the clock says otherwise (ADR-0068).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use lunaferra_vm::{Clock, Error, NativeCall, Value, Vm, Zone};

/// A clock that moves only when a test steps it: a second of wall time and a quarter of a second
/// of processor time a step.
#[derive(Debug, Default)]
struct Stepped {
    steps: Cell<i64>,
}

impl Clock for Stepped {
    fn time(&self) -> i64 {
        1_700_000_000 + self.steps.get()
    }

    fn processor_time(&self) -> Duration {
        Duration::from_millis(250 * self.steps.get().unsigned_abs())
    }
}

/// Returns the clock's time and its processor time in milliseconds, or `nil` when the state has
/// no clock.
fn read_clock(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let reading = call
        .clock()
        .map(|clock| (clock.time(), clock.processor_time().as_millis()));
    match reading {
        Some((time, millis)) => {
            call.push(Value::Integer(time))?;
            call.push(Value::Integer(
                i64::try_from(millis).expect("a test's milliseconds fit"),
            ))
        }
        None => call.push(Value::Nil),
    }
}

/// Returns a state with a native function of `read_clock`.
fn state_with_reader() -> (Vm, Value) {
    let mut vm = Vm::with_seed(1).expect("a state");
    let reader = vm
        .heap_mut()
        .create_native(read_clock)
        .expect("a native function");
    (vm, reader)
}

#[test]
fn a_state_starts_with_no_clock() {
    let (mut vm, reader) = state_with_reader();
    assert!(vm.clock().is_none());
    assert_eq!(vm.call(reader, &[]), Ok(vec![Value::Nil]));
}

#[test]
fn a_native_function_reads_the_clock_the_host_gave_each_time_it_asks() {
    let (mut vm, reader) = state_with_reader();
    let clock = Rc::new(Stepped::default());
    vm.set_clock(Some(Rc::clone(&clock) as Rc<dyn Clock>));
    assert_eq!(
        vm.call(reader, &[]),
        Ok(vec![Value::Integer(1_700_000_000), Value::Integer(0)])
    );
    clock.steps.set(4);
    assert_eq!(
        vm.call(reader, &[]),
        Ok(vec![Value::Integer(1_700_000_004), Value::Integer(1000)])
    );
    assert_eq!(vm.clock().map(Clock::time), Some(1_700_000_004));
}

#[test]
fn set_clock_replaces_the_clock_and_none_takes_it_away() {
    let (mut vm, reader) = state_with_reader();
    vm.set_clock(Some(Rc::new(Stepped::default())));
    let later = Stepped::default();
    later.steps.set(60);
    vm.set_clock(Some(Rc::new(later)));
    assert_eq!(
        vm.call(reader, &[]),
        Ok(vec![Value::Integer(1_700_000_060), Value::Integer(15_000)])
    );
    vm.set_clock(None);
    assert!(vm.clock().is_none());
    assert_eq!(vm.call(reader, &[]), Ok(vec![Value::Nil]));
}

#[test]
fn a_clock_gives_utc_as_its_zone_unless_it_says_otherwise() {
    let clock = Stepped::default();
    assert_eq!(clock.zone(0), Zone::UTC);
    assert_eq!(clock.zone(-1), Zone::default());
    assert_eq!(Zone::default(), Zone::new(0, false, String::from("UTC")));
    let summer = Zone::new(-6 * 3600, true, "MDT");
    assert_eq!(
        (summer.offset, summer.dst, &*summer.name),
        (-21_600, true, "MDT")
    );
}
