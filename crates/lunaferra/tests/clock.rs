//! Tests of the clock a state's time functions read: the one a host gives with `Options::clock`,
//! and the standard library's, which a state given none makes as it is made (ADR-0028: the
//! services a browser lacks come from the host; ADR-0067: the clock is a trait, and the standard
//! library's processor clock counts from the state's start).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lunaferra::{Clock, Lua, Options, SystemClock};

/// A clock that moves only when a test steps it: a second of wall time and a tenth of a second of
/// processor time a step.
#[derive(Debug, Default)]
struct Stepped {
    steps: Cell<i64>,
}

impl Clock for Stepped {
    fn time(&self) -> i64 {
        1_700_000_000 + self.steps.get()
    }

    fn processor_time(&self) -> Duration {
        Duration::from_millis(100 * self.steps.get().unsigned_abs())
    }
}

/// Returns the clock a state reads, which every test here expects it to have.
fn clock_of(lua: &Lua) -> &dyn Clock {
    lua.clock().expect("the state has a clock")
}

/// Returns the system's time in whole seconds since the Unix epoch, for a time after it.
fn system_seconds() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the test runs after 1970");
    i64::try_from(since.as_secs()).expect("the seconds fit")
}

#[test]
fn options_start_with_no_clock_of_their_own() {
    assert!(Options::default().clock.is_none());
}

#[test]
fn a_state_reads_the_clock_its_host_gave() {
    let lua = Lua::new(Options::default().clock(Stepped::default())).expect("a state");
    assert_eq!(clock_of(&lua).time(), 1_700_000_000);
    assert_eq!(clock_of(&lua).processor_time(), Duration::ZERO);
}

#[test]
fn states_made_from_clones_of_one_options_share_its_clock() {
    let clock = Rc::new(Stepped::default());
    let mut options = Options::default();
    options.clock = Some(Rc::clone(&clock) as Rc<dyn Clock>);
    let first = Lua::new(options.clone()).expect("a state");
    let second = Lua::new(options).expect("a state");
    clock.steps.set(3);
    assert_eq!(clock_of(&first).time(), 1_700_000_003);
    assert_eq!(
        clock_of(&second).processor_time(),
        Duration::from_millis(300)
    );
}

#[test]
fn a_state_given_no_clock_reads_the_systems_time() {
    let before = system_seconds();
    let lua = Lua::new(Options::default()).expect("a state");
    let time = clock_of(&lua).time();
    let after = system_seconds();
    assert!(
        (before..=after).contains(&time),
        "{time} not in {before}..={after}"
    );
}

#[test]
fn a_state_given_no_clock_counts_processor_time_from_its_own_start() {
    // A clock made before the state started counts from earlier than the state's.
    let earlier = SystemClock::new();
    let begun = Instant::now();
    let lua = Lua::new(Options::default()).expect("a state");
    let reading = clock_of(&lua).processor_time();
    let since_begun = begun.elapsed();
    let since_earlier = earlier.processor_time();
    assert!(
        reading <= since_begun,
        "{reading:?} counted from before the state, past {since_begun:?}"
    );
    assert!(since_earlier >= since_begun);
    assert!(clock_of(&lua).processor_time() >= reading);
}
