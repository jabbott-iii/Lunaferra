//! The parent side of a run: it starts a child process on a batch of inputs, stops the child when
//! one input runs past the time limit, and says which input failed and how.
//!
//! The parent hands the child its batch, and takes back its progress, through two files in a work
//! folder of its own, so that no pipe can fill up and stall either process. The [`child`] module
//! describes what the child writes.
//!
//! On Linux, the time limit counts the processor (CPU) time that the child uses on an input, which
//! the kernel reports in `/proc/<pid>/stat`. A child that the system pauses, while it waits for the
//! disk or while other programs use every processor, uses none of its limit, so a busy machine
//! doesn't turn a fast input into a hang. A child that sleeps for [`STALL_FACTOR`] times the time
//! limit without progress is stopped too, so one that waits forever, for a lock or a read that
//! never ends, can't stop the fuzzer. Only the time that the same file shows it sleeping counts, so
//! a child that waits for the disk or for a processor, or that another process has stopped, doesn't
//! stall either. On other systems, both limits count wall-clock time.
//!
//! [`child`]: crate::child

use std::fmt;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::batch;
use crate::child;
use crate::error::Error;
use crate::target::{Kind, Target};

/// How long the parent waits between two looks at a child's progress.
const POLL: Duration = Duration::from_millis(1);

/// How many times the time limit a child may sleep without progress before the runner stops it as
/// stalled. Only a child that has used less CPU time than the time limit gets this far.
const STALL_FACTOR: u32 = 30;

/// The most time that one look at a sleeping child adds to how long it has slept. A longer gap
/// since the last look means the runner itself was held up, by a busy machine or by being
/// stopped, so it can't tell what the child did in that time.
const LONGEST_GAP: Duration = Duration::from_millis(10);

/// The clock ticks per second in which `/proc/<pid>/stat` gives CPU times: Linux's `USER_HZ`,
/// which is 100 on x86-64 and AArch64 whatever the kernel's own tick rate.
#[cfg(target_os = "linux")]
const TICKS_PER_SECOND: u64 = 100;

/// The message of each `expect` on waiting for or stopping a child. Each fails only for a process
/// that isn't this process's child or was already waited for, and the runner waits for each child
/// it starts exactly once.
const OWN_CHILD: &str = "waiting for or stopping a child that was never waited for can't fail";

/// Runs batches of inputs in child processes, each under a time limit per input.
#[derive(Debug)]
pub(crate) struct Runner {
    /// The fuzzer's own program, which each child runs.
    exe: PathBuf,
    /// How long one input may run before the runner stops the child and reports a hang.
    time_limit: Duration,
    /// The folder of the batch and progress files.
    work: PathBuf,
}

/// How a batch ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Every input passed.
    Passed,
    /// An input failed, and the child ran none after it.
    Failed {
        /// The input's position in the batch, counting from 0.
        index: usize,
        /// How it failed.
        failure: Failure,
    },
}

impl Verdict {
    /// How the batch ended, without the details.
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Verdict::Passed => Kind::Passed,
            Verdict::Failed { failure, .. } => failure.kind(),
        }
    }

    /// The failure, if an input failed.
    pub(crate) fn into_failure(self) -> Option<Failure> {
        match self {
            Verdict::Passed => None,
            Verdict::Failed { failure, .. } => Some(failure),
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Verdict::Passed => f.write_str("passed"),
            Verdict::Failed { failure, .. } => failure.fmt(f),
        }
    }
}

/// How an input failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The target panicked with this message.
    Panic(String),
    /// The input ran past this time limit.
    Hang(Duration),
    /// The input's child slept for this long without progress, while it used less CPU time than
    /// the time limit.
    Stall(Duration),
    /// The child process stopped with this status, which isn't the status of a caught panic.
    Crash(ExitStatus),
}

impl Failure {
    /// How the input failed, without the details. A stall is a hang that used little CPU time.
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Failure::Panic(_) => Kind::Panicked,
            Failure::Hang(_) | Failure::Stall(_) => Kind::Hung,
            Failure::Crash(_) => Kind::Crashed,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Panic(message) => write!(f, "panicked: {message}"),
            Failure::Hang(limit) => write!(
                f,
                "ran longer than the time limit of {} ms",
                limit.as_millis()
            ),
            Failure::Stall(waited) => {
                write!(f, "stalled: made no progress for {} ms", waited.as_millis())
            }
            Failure::Crash(status) => write!(f, "crashed: {status}"),
        }
    }
}

/// How a child process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// It exited with this status.
    Exited(ExitStatus),
    /// The runner stopped it, because an input ran past the time limit.
    TimedOut,
    /// The runner stopped it, because it slept for [`STALL_FACTOR`] times the time limit without
    /// progress.
    Stalled,
}

/// What a child is doing when the runner looks at it, as far as a stall counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// It sleeps until something wakes it, as `sleep`, a lock, or a read on a pipe does: the state
    /// `S` in `/proc/<pid>/stat`. Only this time counts toward a stall.
    Sleeping,
    /// Anything else: it runs or waits for a processor (`R`), waits for the disk (`D`), is stopped
    /// (`T` or `t`), or has exited (`Z`). The time limit counts what it runs, and the rest is the
    /// system or another process holding it up.
    #[cfg_attr(
        all(not(target_os = "linux"), not(test)),
        expect(dead_code, reason = "only Linux reads a child's state")
    )]
    Other,
}

impl Runner {
    /// Makes a runner whose children run `exe`, and makes its work folder, `work`, if it doesn't
    /// exist. Dropping the runner removes the folder.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Work`] when the folder can't be made.
    pub(crate) fn new(exe: &Path, time_limit: Duration, work: PathBuf) -> Result<Runner, Error> {
        fs::create_dir_all(&work)
            .map(|()| Runner {
                exe: exe.to_owned(),
                time_limit,
                work,
            })
            .map_err(Error::Work)
    }

    /// Runs `target` on each input of `batch`, in order, in one child process, and stops at the
    /// first input that fails. `batch` must hold at least one input.
    ///
    /// The time limit counts from when the child starts an input, and for the first input from
    /// when the child process starts. On Linux it counts CPU time, as the module docs describe.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Work`] when the batch or the progress file can't be written or read, and
    /// [`Error::Spawn`] when the child can't start.
    pub(crate) fn run(&self, target: &Target, batch: &[Vec<u8>]) -> Result<Verdict, Error> {
        let batch_file = self.work.join("batch");
        let progress_file = self.work.join("progress");
        let (stdin, stdout) = fs::write(&batch_file, batch::encode(batch))
            .and_then(|()| File::open(&batch_file))
            .and_then(|stdin| File::create(&progress_file).map(|stdout| (stdin, stdout)))
            .map_err(Error::Work)?;
        let mut child = Command::new(&self.exe)
            .args(["--child", target.name])
            .stdin(stdin)
            .stdout(stdout)
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(Error::Spawn)?;
        let ended = self.wait(&mut child, &progress_file);
        fs::read(&progress_file)
            .map(|progress| verdict(ended, &progress, batch.len(), self.time_limit))
            .map_err(Error::Work)
    }

    /// Waits for `child` to exit, and stops it once the input it is running has run past the time
    /// limit, or has stalled. The child has started a new input whenever its progress file grows.
    fn wait(&self, child: &mut Child, progress_file: &Path) -> Ended {
        let began = Instant::now();
        let pid = child.id();
        let mut progress = 0;
        // The time the child had used when it started its input, how long it has slept since, and
        // when the runner last looked at it.
        let mut used_before = Duration::ZERO;
        let mut asleep = Duration::ZERO;
        let mut looked = began;
        loop {
            if let Some(status) = child.try_wait().expect(OWN_CHILD) {
                return Ended::Exited(status);
            }
            // A progress file that can't be read counts as no progress. The read after the child
            // ends reports the error.
            let written = fs::metadata(progress_file).map_or(0, |metadata| metadata.len());
            let used = used(pid, began);
            // A child whose state can't be read counts as sleeping, as every child does outside
            // Linux.
            let state = state(pid).unwrap_or(State::Sleeping);
            let looking = Instant::now();
            if written != progress {
                progress = written;
                used_before = used;
                asleep = Duration::ZERO;
            } else {
                asleep = asleep.saturating_add(slept(state, looking.duration_since(looked)));
                if let Some(ended) =
                    overdue(self.time_limit, used.saturating_sub(used_before), asleep)
                {
                    child.kill().expect(OWN_CHILD);
                    child.wait().expect(OWN_CHILD);
                    return ended;
                }
            }
            looked = looking;
            thread::sleep(POLL);
        }
    }
}

/// How a child ends when its input has used `used` of `time_limit` and the child has slept for
/// `asleep` since the input started, or `None` while the input may go on. Using up the time limit
/// comes first, so an input that both used it and stalled is a hang.
fn overdue(time_limit: Duration, used: Duration, asleep: Duration) -> Option<Ended> {
    if used >= time_limit {
        Some(Ended::TimedOut)
    } else if asleep >= time_limit.saturating_mul(STALL_FACTOR) {
        Some(Ended::Stalled)
    } else {
        None
    }
}

/// How much of `gap`, the time since the runner last looked at a child, counts as sleep when the
/// child is in `state` now: all of it up to [`LONGEST_GAP`] for a sleeping child, and none for
/// another.
fn slept(state: State, gap: Duration) -> Duration {
    match state {
        State::Sleeping => gap.min(LONGEST_GAP),
        State::Other => Duration::ZERO,
    }
}

/// The time that the child `pid`, started at `began`, has used: the CPU time it has used where
/// [`cpu_time`] can read it, and otherwise the time since `began` by the wall clock.
///
/// On Linux, `/proc/<pid>/stat` stays readable until the runner waits for the child, which it
/// does after its last call here, so each run counts its time by one clock.
fn used(pid: u32, began: Instant) -> Duration {
    cpu_time(pid).unwrap_or(began.elapsed())
}

/// The CPU time that process `pid` has used, from `/proc/<pid>/stat`, or `None` when the file
/// can't be read or holds no CPU time.
#[cfg(target_os = "linux")]
fn cpu_time(pid: u32) -> Option<Duration> {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat_cpu_time(&stat))
}

/// Outside Linux, `std` can't read another process's CPU time, so the runner counts wall-clock
/// time.
#[cfg(not(target_os = "linux"))]
fn cpu_time(_pid: u32) -> Option<Duration> {
    None
}

/// The state of process `pid`, from `/proc/<pid>/stat`, or `None` when the file can't be read or
/// holds no state.
#[cfg(target_os = "linux")]
fn state(pid: u32) -> Option<State> {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat_state(&stat))
}

/// Outside Linux, `std` can't read another process's state, so all the time a child goes without
/// progress counts toward a stall.
#[cfg(not(target_os = "linux"))]
fn state(_pid: u32) -> Option<State> {
    None
}

/// Reads the state in `stat`, the text of a `/proc/<pid>/stat` file: its third field, the first
/// after the program's name, so it is found after the last `)` as [`stat_cpu_time`] finds its
/// fields.
#[cfg(target_os = "linux")]
fn stat_state(stat: &str) -> Option<State> {
    let (_, after_name) = stat.rsplit_once(')')?;
    match after_name.split_whitespace().next()? {
        "S" => Some(State::Sleeping),
        _ => Some(State::Other),
    }
}

/// Reads the CPU time in `stat`, the text of a `/proc/<pid>/stat` file: the sum of its 14th and
/// 15th fields, the clock ticks the process has used in user mode and in the kernel. The second
/// field, the program's name in parentheses, may hold spaces and parentheses itself, so the fields
/// after it are counted from the last `)`.
#[cfg(target_os = "linux")]
fn stat_cpu_time(stat: &str) -> Option<Duration> {
    let (_, after_name) = stat.rsplit_once(')')?;
    // The fields after the name start at the third, so the 14th is the 12th of them.
    let mut fields = after_name.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let kernel: u64 = fields.next()?.parse().ok()?;
    let millis_per_tick = 1000 / TICKS_PER_SECOND;
    Some(Duration::from_millis(
        user.saturating_add(kernel).saturating_mul(millis_per_tick),
    ))
}

impl Drop for Runner {
    fn drop(&mut self) {
        // Removing the work folder is a cleanup: a folder left behind holds nothing but the last
        // batch and its progress, in the system's temporary folder.
        let _ = fs::remove_dir_all(&self.work);
    }
}

/// Reads how a batch of `length` inputs ended from how its child ended and the progress it wrote.
fn verdict(ended: Ended, progress: &[u8], length: usize, time_limit: Duration) -> Verdict {
    let started = progress.iter().take_while(|&&byte| byte == b'\n').count();
    // The last input the child started is the one that failed. A child that ended before it
    // started one failed on the first.
    let index = started.min(length).saturating_sub(1);
    let failure = match ended {
        Ended::Exited(status) if status.success() => return Verdict::Passed,
        Ended::Exited(status) if status.code() == Some(i32::from(child::PANICKED)) => {
            let rest = &progress[started..];
            Failure::Panic(
                String::from_utf8_lossy(rest.strip_prefix(b"!").unwrap_or(rest)).into_owned(),
            )
        }
        Ended::Exited(status) => Failure::Crash(status),
        Ended::TimedOut => Failure::Hang(time_limit),
        Ended::Stalled => Failure::Stall(time_limit.saturating_mul(STALL_FACTOR)),
    };
    Verdict::Failed { index, failure }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::ExitStatus;
    use std::time::Duration;

    use super::{
        Ended, Failure, LONGEST_GAP, Runner, STALL_FACTOR, State, Verdict, overdue, slept, verdict,
    };
    use crate::error::Error;
    use crate::target::{self, Kind};

    const LIMIT: Duration = Duration::from_millis(250);

    /// How long an input may go without progress under [`LIMIT`].
    const STALL: Duration = Duration::from_millis(7500);

    /// A folder of this test's own under the system's temporary folder, removed if it exists.
    fn work(name: &str) -> PathBuf {
        let work = env::temp_dir().join(format!(
            "lunaferra-fuzz-runner-{}-{name}",
            std::process::id()
        ));
        // The folder is left from an earlier run only if that run stopped early.
        let _ = fs::remove_dir_all(&work);
        work
    }

    /// The status of a program that exits with `code`, as the system reports it. It runs no
    /// program, so the tests need none on a device, where `cargo xtask test` runs them.
    #[cfg(unix)]
    fn exited(code: i32) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        // A Unix wait status holds the exit code in its second byte.
        ExitStatus::from_raw(code << 8)
    }

    /// The status of a program that exits with `code`, as the system reports it.
    #[cfg(windows)]
    fn exited(code: u32) -> ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(code)
    }

    /// The status of a program that exits with status 1.
    fn status_1() -> ExitStatus {
        exited(1)
    }

    /// The status of a program that succeeds.
    fn success() -> ExitStatus {
        exited(0)
    }

    #[test]
    fn makes_its_work_folder_and_removes_it_when_dropped() {
        let folder = work("made");
        let runner = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, folder.clone()).unwrap();
        assert!(folder.is_dir());
        drop(runner);
        assert!(!folder.exists());
    }

    #[test]
    fn fails_when_its_work_folder_cannot_be_made() {
        let file = work("file-in-the-way");
        fs::write(&file, "a file where a folder goes\n").unwrap();
        let error = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, file.join("work")).unwrap_err();
        assert!(matches!(error, Error::Work(_)));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn fails_when_its_work_folder_is_gone() {
        let folder = work("gone");
        let runner = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, folder.clone()).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let error = runner
            .run(target::find("fixture-panic").unwrap(), &[Vec::new()])
            .unwrap_err();
        assert!(matches!(error, Error::Work(source) if source.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn fails_when_the_child_cannot_start() {
        let folder = work("no-program");
        let runner = Runner::new(&folder.join("no-such-program"), LIMIT, folder.clone()).unwrap();
        let error = runner
            .run(target::find("fixture-panic").unwrap(), &[Vec::new()])
            .unwrap_err();
        assert!(matches!(error, Error::Spawn(source) if source.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn passes_a_batch_whose_child_succeeds() {
        assert_eq!(
            verdict(Ended::Exited(success()), b"\n\n", 2, LIMIT),
            Verdict::Passed
        );
    }

    #[test]
    fn blames_a_crash_on_the_last_input_started() {
        let status = status_1();
        assert_eq!(
            verdict(Ended::Exited(status), b"\n\n", 3, LIMIT),
            Verdict::Failed {
                index: 1,
                failure: Failure::Crash(status)
            }
        );
    }

    #[test]
    fn blames_the_first_input_when_none_started() {
        let status = status_1();
        assert_eq!(
            verdict(Ended::Exited(status), b"", 3, LIMIT),
            Verdict::Failed {
                index: 0,
                failure: Failure::Crash(status)
            }
        );
    }

    #[test]
    fn blames_a_hang_on_the_last_input_started() {
        assert_eq!(
            verdict(Ended::TimedOut, b"\n\n\n", 3, LIMIT),
            Verdict::Failed {
                index: 2,
                failure: Failure::Hang(LIMIT)
            }
        );
    }

    #[test]
    fn blames_a_stall_on_the_last_input_started() {
        assert_eq!(
            verdict(Ended::Stalled, b"\n\n", 3, LIMIT),
            Verdict::Failed {
                index: 1,
                failure: Failure::Stall(STALL)
            }
        );
    }

    #[test]
    fn stalls_after_30_times_the_time_limit() {
        assert_eq!(STALL_FACTOR, 30);
        assert_eq!(LIMIT * STALL_FACTOR, STALL);
    }

    #[test]
    fn lets_an_input_go_on_under_both_limits() {
        let tick = Duration::from_millis(1);
        assert_eq!(overdue(LIMIT, LIMIT - tick, STALL - tick), None);
    }

    #[test]
    fn stops_an_input_that_uses_up_its_time_limit() {
        assert_eq!(overdue(LIMIT, LIMIT, LIMIT), Some(Ended::TimedOut));
    }

    #[test]
    fn stops_an_input_that_makes_no_progress_for_the_stall_limit() {
        assert_eq!(overdue(LIMIT, Duration::ZERO, STALL), Some(Ended::Stalled));
    }

    #[test]
    fn calls_an_input_that_used_up_its_time_limit_and_stalled_a_hang() {
        assert_eq!(overdue(LIMIT, LIMIT, STALL), Some(Ended::TimedOut));
    }

    #[test]
    fn counts_the_time_since_the_last_look_at_a_sleeping_child() {
        let gap = Duration::from_millis(3);
        assert_eq!(slept(State::Sleeping, gap), gap);
        assert_eq!(slept(State::Sleeping, LONGEST_GAP), LONGEST_GAP);
    }

    #[test]
    fn counts_at_most_10_ms_for_one_look_at_a_sleeping_child() {
        assert_eq!(LONGEST_GAP, Duration::from_millis(10));
        let tick = Duration::from_nanos(1);
        assert_eq!(slept(State::Sleeping, LONGEST_GAP + tick), LONGEST_GAP);
        assert_eq!(slept(State::Sleeping, STALL), LONGEST_GAP);
    }

    #[test]
    fn counts_no_sleep_for_a_child_that_is_not_sleeping() {
        assert_eq!(
            slept(State::Other, Duration::from_millis(3)),
            Duration::ZERO
        );
        assert_eq!(slept(State::Other, STALL), Duration::ZERO);
    }

    #[test]
    fn describes_each_failure() {
        let status = status_1();
        assert_eq!(
            Failure::Panic("oops".to_owned()).to_string(),
            "panicked: oops"
        );
        assert_eq!(
            Failure::Hang(LIMIT).to_string(),
            "ran longer than the time limit of 250 ms"
        );
        assert_eq!(
            Failure::Stall(STALL).to_string(),
            "stalled: made no progress for 7500 ms"
        );
        assert_eq!(
            Failure::Crash(status).to_string(),
            format!("crashed: {status}")
        );
    }

    #[test]
    fn describes_a_batch_by_how_it_ended() {
        assert_eq!(Verdict::Passed.to_string(), "passed");
        assert_eq!(
            Verdict::Failed {
                index: 3,
                failure: Failure::Hang(LIMIT)
            }
            .to_string(),
            "ran longer than the time limit of 250 ms"
        );
    }

    #[test]
    fn gives_the_kind_of_each_ending() {
        let kinds = [
            Verdict::Passed,
            Verdict::Failed {
                index: 0,
                failure: Failure::Panic(String::new()),
            },
            Verdict::Failed {
                index: 0,
                failure: Failure::Hang(LIMIT),
            },
            Verdict::Failed {
                index: 0,
                failure: Failure::Stall(STALL),
            },
            Verdict::Failed {
                index: 0,
                failure: Failure::Crash(status_1()),
            },
        ]
        .map(|verdict| verdict.kind());
        assert_eq!(
            kinds,
            [
                Kind::Passed,
                Kind::Panicked,
                Kind::Hung,
                Kind::Hung,
                Kind::Crashed
            ]
        );
    }

    #[test]
    fn gives_the_failure_of_a_failed_batch_only() {
        assert_eq!(Verdict::Passed.into_failure(), None);
        assert_eq!(
            Verdict::Failed {
                index: 4,
                failure: Failure::Hang(LIMIT)
            }
            .into_failure(),
            Some(Failure::Hang(LIMIT))
        );
    }

    /// The tests of what the runner reads from Linux's `/proc`, and of the time limit that it
    /// counts in CPU time there.
    #[cfg(target_os = "linux")]
    mod linux {
        use std::fs;
        use std::path::Path;
        use std::process::{Command, Stdio};
        use std::thread;
        use std::time::{Duration, Instant};

        use super::{success, work};
        use crate::runner::{Ended, Runner, State, cpu_time, stat_cpu_time, stat_state, state};

        /// A time limit far above the CPU time that `sleep` uses, so only a stall stops it.
        const LIMIT: Duration = Duration::from_millis(50);

        #[test]
        fn reads_the_cpu_time_after_a_name_that_holds_parentheses() {
            let stat = "42 (a) (b) c) S 1 42 42 0 -1 4194560 120 0 0 0 250 7 0 0 20 0 1 0 100";
            assert_eq!(stat_cpu_time(stat), Some(Duration::from_millis(2570)));
        }

        #[test]
        fn reads_no_cpu_time_from_a_stat_line_it_cannot_parse() {
            for stat in [
                "42 a S 1 42 42 0 -1 0 0 0 0 0 250 7",
                "42 (a) S 1 42 42 0 -1 0 0 0 0 0",
                "42 (a) S 1 42 42 0 -1 0 0 0 0 0 250",
                "42 (a) S 1 42 42 0 -1 0 0 0 0 0 x 7",
                "42 (a) S 1 42 42 0 -1 0 0 0 0 0 250 -7",
            ] {
                assert_eq!(stat_cpu_time(stat), None, "{stat}");
            }
        }

        #[test]
        fn reads_the_cpu_time_of_a_process_from_its_stat_file() {
            // A child that has exited keeps its stat file until someone waits for it, and once
            // its last thread has exited too, its CPU time no longer changes, so the runner's
            // read and this one must agree. `rustc` runs threads of its own, and its file shows
            // the state `Z` as soon as its main thread exits, while another thread may still be
            // exiting and adding to the time, so the test also waits for the 20th field, the
            // count of threads, to fall to 1.
            let mut child = Command::new("rustc")
                .arg("--version")
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let path = format!("/proc/{}/stat", child.id());
            let stat = loop {
                let stat = fs::read_to_string(&path).unwrap();
                let mut fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
                let state = fields.next();
                // The fields after the name start at the third, so the 20th is the 18th of them,
                // the 17th after the state.
                let threads = fields.nth(16);
                if state == Some("Z") && threads == Some("1") {
                    break stat;
                }
                thread::sleep(Duration::from_millis(1));
            };
            assert!(stat_cpu_time(&stat).is_some(), "{stat}");
            assert_eq!(cpu_time(child.id()), stat_cpu_time(&stat));
            child.wait().unwrap();
        }

        #[test]
        fn reads_no_cpu_time_for_a_process_that_does_not_exist() {
            // Linux's process IDs stop at 2^22, far below this one.
            assert_eq!(cpu_time(u32::MAX), None);
        }

        #[test]
        fn reads_the_sleeping_state_after_a_name_that_holds_parentheses() {
            let stat = "42 (a) (b) c) S 1 42 42 0 -1 4194560 120 0 0 0 250 7 0 0 20 0 1 0 100";
            assert_eq!(stat_state(stat), Some(State::Sleeping));
        }

        #[test]
        fn reads_the_state_after_the_last_parenthesis_of_the_name() {
            assert_eq!(stat_state("42 (a) S) R 1 42"), Some(State::Other));
        }

        #[test]
        fn reads_every_state_but_sleeping_as_other() {
            for state in ["R", "D", "T", "t", "Z", "X", "I"] {
                let stat = format!("42 (a) {state} 1 42 42 0 -1 0 0 0 0 0 250 7");
                assert_eq!(stat_state(&stat), Some(State::Other), "{stat}");
            }
        }

        #[test]
        fn reads_no_state_from_a_stat_line_it_cannot_parse() {
            for stat in ["42 a S 1 42", "42 (a)", "42 (a)  \n"] {
                assert_eq!(stat_state(stat), None, "{stat:?}");
            }
        }

        #[test]
        fn reads_no_state_for_a_process_that_does_not_exist() {
            assert_eq!(state(u32::MAX), None);
        }

        #[test]
        fn lets_a_child_wait_past_its_time_limit_while_it_uses_no_cpu_time() {
            let folder = work("waits");
            let runner = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, folder.clone()).unwrap();
            // The clock starts before the spawn, because `sleep` starts counting as soon as it
            // runs, and this thread may wait to run again after the spawn returns.
            let began = Instant::now();
            let mut child = Command::new("sleep").arg("0.3").spawn().unwrap();
            let ended = runner.wait(&mut child, &folder.join("progress"));
            let waited = began.elapsed();
            assert_eq!(ended, Ended::Exited(success()));
            assert!(waited >= Duration::from_millis(300), "{waited:?}");
        }

        #[test]
        fn lets_a_child_that_another_process_stops_wait_past_the_stall_limit() {
            let folder = work("stopped");
            let runner = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, folder.clone()).unwrap();
            let mut child = Command::new("sleep").arg("0.3").spawn().unwrap();
            let pid = child.id().to_string();
            let signal = |script: &str| {
                let mut shell = Command::new("sh");
                shell.args(["-c", script, "sh", &pid]);
                shell
            };
            assert!(signal("kill -STOP \"$1\"").status().unwrap().success());
            // Stopped for longer than the stall limit, 30 times `LIMIT`, by another process.
            let mut resumer = signal("sleep 2 && kill -CONT \"$1\"").spawn().unwrap();
            let ended = runner.wait(&mut child, &folder.join("progress"));
            assert_eq!(ended, Ended::Exited(success()));
            assert!(resumer.wait().unwrap().success());
        }

        #[test]
        fn stops_a_child_that_makes_no_progress_for_30_times_its_time_limit() {
            let folder = work("stalls");
            let runner = Runner::new(Path::new("lunaferra-fuzz"), LIMIT, folder.clone()).unwrap();
            let mut child = Command::new("sleep").arg("60").spawn().unwrap();
            let began = Instant::now();
            let ended = runner.wait(&mut child, &folder.join("progress"));
            let waited = began.elapsed();
            assert_eq!(ended, Ended::Stalled);
            assert!(waited >= Duration::from_millis(1500), "{waited:?}");
        }
    }
}
