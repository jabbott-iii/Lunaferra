//! The clock a state's time functions read: [`Clock`], which a host implements to give a state a
//! wall clock, a processor clock, and its local time zone, the [`Zone`] it gives, and
//! [`SystemClock`], the standard library's, which a state gets where the standard library has a
//! clock (ADR-0028: the services a browser lacks come from the host; ADR-0067: the clock is a
//! trait, and the standard library's processor clock counts from the state's start; ADR-0068: local
//! time comes from the clock, and is UTC by default). It is a module of its own because the clock
//! is a service of the host, as the output sink is: on `wasm32-unknown-unknown`, where the standard
//! library has no clock, only the host can give one.

use std::borrow::Cow;
use std::fmt;
use std::time::Duration;
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// A clock that a host gives a state, with [`Vm::set_clock`](crate::Vm::set_clock): a wall clock,
/// which `os.time` and `os.date` read, a processor clock, which `os.clock` reads, and the local
/// time zone, which `os.date` and `os.time` with a table read. Native functions read it with
/// [`NativeCall::clock`](crate::NativeCall::clock).
///
/// A state holds its clock as an `Rc<dyn Clock>`, and reads it only when a native function asks.
/// A clock that keeps state of its own, such as one that replays the times of a recorded run, keeps
/// it in a `Cell` or a `RefCell`.
///
/// # Example
///
/// ```
/// use std::cell::Cell;
/// use std::time::Duration;
///
/// use lunaferra_vm::{Clock, Zone};
///
/// /// A clock that moves only when its owner steps it, as a replay or a test needs, in Mountain
/// /// Standard Time, seven hours behind UTC.
/// #[derive(Debug)]
/// struct Stepped {
///     seconds: Cell<i64>,
/// }
///
/// impl Clock for Stepped {
///     fn time(&self) -> i64 {
///         1_700_000_000 + self.seconds.get()
///     }
///
///     fn processor_time(&self) -> Duration {
///         Duration::from_secs(self.seconds.get().unsigned_abs())
///     }
///
///     fn zone(&self, _time: i64) -> Zone {
///         Zone::new(-7 * 3600, false, "MST")
///     }
/// }
///
/// let clock = Stepped { seconds: Cell::new(0) };
/// clock.seconds.set(5);
/// assert_eq!(clock.time(), 1_700_000_005);
/// assert_eq!(clock.processor_time(), Duration::from_secs(5));
/// assert_eq!(clock.zone(clock.time()).offset, -25_200);
/// ```
pub trait Clock: fmt::Debug {
    /// Returns the wall clock's time: the whole seconds since the Unix epoch, 1970-01-01 00:00:00
    /// UTC, rounded down, as C's `time` gives them and `os.time()` returns them.
    fn time(&self) -> i64;

    /// Returns the processor clock's time, which `os.clock()` returns in seconds. Only the
    /// difference between two readings has a meaning, as with C's `clock`, so the clock picks its
    /// own start.
    fn processor_time(&self) -> Duration;

    /// Returns the local time zone at `time`, in seconds since the Unix epoch, as C's `localtime`
    /// finds it: `os.date` without `!` writes the local time that it gives, and `os.time` with a
    /// table reads its fields as that local time. A zone whose offset changes, as one with daylight
    /// saving time does, gives the offset that holds at `time`.
    ///
    /// The default gives [`Zone::UTC`], since Rust's standard library has no time zones, so a
    /// state's local time is UTC unless its host's clock gives another zone (ADR-0068).
    fn zone(&self, time: i64) -> Zone {
        let _ = time;
        Zone::UTC
    }
}

/// A time zone at one moment, which [`Clock::zone`] gives: how far its local time is from UTC,
/// whether daylight saving time is on, and its name.
///
/// # Example
///
/// ```
/// use lunaferra_vm::Zone;
///
/// let summer = Zone::new(-6 * 3600, true, "MDT");
/// assert_eq!((summer.offset, summer.dst, &*summer.name), (-21_600, true, "MDT"));
/// assert_eq!(Zone::default(), Zone::UTC);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Zone {
    /// The seconds that local time is ahead of UTC, as C's `tm_gmtoff` gives them: -25,200 in a
    /// zone seven hours behind it. `%z` writes it in hours and minutes, such as `-0700`.
    pub offset: i32,
    /// Whether daylight saving time is on, as C's `tm_isdst` says, which the field `isdst` of a
    /// date table holds.
    pub dst: bool,
    /// The zone's name, which `%Z` writes, such as `MST`.
    pub name: Cow<'static, str>,
}

impl Zone {
    /// Coordinated Universal Time: no offset, no daylight saving time, and the name `UTC`, as
    /// glibc names it under `TZ=UTC`.
    pub const UTC: Self = Self {
        offset: 0,
        dst: false,
        name: Cow::Borrowed("UTC"),
    };

    /// Returns a zone `offset` seconds ahead of UTC, in daylight saving time when `dst` is true,
    /// named `name`.
    #[must_use]
    pub fn new(offset: i32, dst: bool, name: impl Into<Cow<'static, str>>) -> Self {
        Self {
            offset,
            dst,
            name: name.into(),
        }
    }
}

impl Default for Zone {
    /// Returns [`Zone::UTC`].
    fn default() -> Self {
        Self::UTC
    }
}

/// The standard library's clock: the system's wall clock, from `SystemTime`, and, as its processor
/// clock, the time since the clock was made, from `Instant`, because the standard library has no
/// clock of the processor time a program uses (ADR-0067). A `lunaferra` state that its host gives
/// no clock makes one of these as the state is made, so its processor clock counts from the
/// state's start.
///
/// Its processor clock counts wall time, so it runs on while a script waits on the host or other
/// threads run, where PUC-Rio Lua 5.5.1's `os.clock`, which reads C's `clock`, counts only the
/// processor time the whole process uses.
///
/// Its local time zone is UTC, [`Clock::zone`]'s default, since the standard library has no time
/// zones (ADR-0068).
///
/// Not on `wasm32-unknown-unknown`, whose standard library has no clock.
///
/// # Example
///
/// ```
/// use lunaferra_vm::{Clock, SystemClock};
///
/// let clock = SystemClock::new();
/// // Past 2023-11-14, when the Unix time passed 1,700,000,000 seconds.
/// assert!(clock.time() > 1_700_000_000);
/// let first = clock.processor_time();
/// assert!(clock.processor_time() >= first);
/// ```
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
#[derive(Clone, Copy, Debug)]
pub struct SystemClock {
    /// When the clock was made, which its processor clock counts from.
    start: Instant,
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
impl SystemClock {
    /// Returns a clock whose processor clock counts from now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
impl Default for SystemClock {
    /// Returns a clock whose processor clock counts from now, as [`SystemClock::new`] does.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
impl Clock for SystemClock {
    /// Returns the system's time, in whole seconds since the Unix epoch, rounded down.
    fn time(&self) -> i64 {
        seconds_since_epoch(SystemTime::now())
    }

    /// Returns the time since the clock was made.
    fn processor_time(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Returns the whole seconds from the Unix epoch to `time`, rounded down, as C's `time` gives them:
/// a time half a second before the epoch gives -1. A time outside `i64`'s range of seconds gives
/// the nearest end of the range.
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn seconds_since_epoch(time: SystemTime) -> i64 {
    let after = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let before = UNIX_EPOCH.duration_since(time).unwrap_or_default();
    // A part of a second before the epoch rounds down to the whole second before it.
    let seconds = i128::from(after.as_secs())
        - i128::from(before.as_secs())
        - i128::from(before.subsec_nanos() > 0);
    i64::try_from(seconds.clamp(i64::MIN.into(), i64::MAX.into())).unwrap_or_default()
}

#[cfg(all(test, not(all(target_family = "wasm", target_os = "unknown"))))]
mod tests {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::{Clock, SystemClock, seconds_since_epoch};

    /// Returns the time `seconds` and `nanos` past the epoch, or before it for a negative
    /// `seconds`.
    fn at(seconds: i64, nanos: u32) -> SystemTime {
        let span = Duration::new(seconds.unsigned_abs(), nanos);
        if seconds < 0 {
            UNIX_EPOCH - span
        } else {
            UNIX_EPOCH + span
        }
    }

    #[test]
    fn a_time_after_the_epoch_counts_its_whole_seconds() {
        assert_eq!(seconds_since_epoch(UNIX_EPOCH), 0);
        assert_eq!(seconds_since_epoch(at(1, 500_000_000)), 1);
        assert_eq!(
            seconds_since_epoch(at(1_700_000_000, 999_999_999)),
            1_700_000_000
        );
    }

    #[test]
    fn a_time_before_the_epoch_rounds_down_to_the_whole_second_before_it() {
        assert_eq!(
            seconds_since_epoch(at(0, 0) - Duration::from_millis(500)),
            -1
        );
        assert_eq!(seconds_since_epoch(at(-1, 0)), -1);
        assert_eq!(seconds_since_epoch(at(-1, 500_000_000)), -2);
        assert_eq!(seconds_since_epoch(at(-86_400, 0)), -86_400);
    }

    #[test]
    fn the_system_clock_reads_the_systems_time() {
        let before = seconds_since_epoch(SystemTime::now());
        let time = SystemClock::new().time();
        let after = seconds_since_epoch(SystemTime::now());
        assert!(
            (before..=after).contains(&time),
            "{time} not in {before}..={after}"
        );
    }

    #[test]
    fn the_system_clocks_processor_time_counts_from_when_it_was_made() {
        let begun = Instant::now();
        let clock = SystemClock::default();
        let first = clock.processor_time();
        let waited = begun.elapsed();
        assert!(first <= waited, "{first:?} counted more than {waited:?}");
        let second = clock.processor_time();
        assert!(second >= first, "{second:?} came before {first:?}");
        // A copy counts from the same start.
        let copy = clock;
        assert!(copy.processor_time() >= second);
    }
}
