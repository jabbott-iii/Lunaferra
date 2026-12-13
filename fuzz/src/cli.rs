//! The command line of `lunaferra-fuzz`, which `cargo xtask fuzz` passes its arguments to.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::campaign::{BATCH, Options};
use crate::target::{self, TARGETS, Target};

/// How many runs a campaign makes unless `--runs` or `--seconds` says otherwise. With `--seconds`
/// and no `--runs`, the number of runs has no limit.
pub(crate) const DEFAULT_RUNS: u64 = 100_000;

/// How many milliseconds one input may run unless `--time-limit` says otherwise.
pub(crate) const DEFAULT_TIME_LIMIT_MS: u64 = 1000;

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// Run a campaign.
    Fuzz(Options),
    /// Run one input in this process.
    Replay {
        /// The target to run.
        target: &'static Target,
        /// The input's file.
        path: PathBuf,
    },
    /// Run every saved input, each in a child process.
    ReplaySaved {
        /// The folder of saved inputs.
        regressions: PathBuf,
        /// How long one input may run.
        time_limit: Duration,
    },
    /// Print the name of each target that checks Lunaferra's code.
    List,
    /// Run the batch on standard input as a child process of a campaign or a replay.
    Child(&'static Target),
}

/// Reads the command from `args`, the arguments after the program's name, or returns `None` when
/// they aren't a command it knows.
pub(crate) fn parse(args: &[OsString]) -> Option<Command> {
    match args {
        [flag, name] if flag == "--child" => find(name).map(Command::Child),
        [flag, rest @ ..] if flag == "--replay-saved" => {
            let flags = flags(rest, &["--regressions", "--time-limit"])?;
            Some(Command::ReplaySaved {
                regressions: folder(&flags, "--regressions", "regressions"),
                time_limit: time_limit(&flags)?,
            })
        }
        [name, flag, path] if flag == "--replay" => Some(Command::Replay {
            target: find(name)?,
            path: PathBuf::from(path),
        }),
        [flag] if flag == "--list" => Some(Command::List),
        [name, rest @ ..] => {
            let target = find(name)?;
            let flags = flags(
                rest,
                &[
                    "--seed",
                    "--runs",
                    "--seconds",
                    "--time-limit",
                    "--corpus",
                    "--regressions",
                ],
            )?;
            let duration = match flags.get("--seconds") {
                Some(value) => Some(Duration::from_secs(whole(value)?)),
                None => None,
            };
            let runs = if duration.is_some() {
                u64::MAX
            } else {
                DEFAULT_RUNS
            };
            Some(Command::Fuzz(Options {
                target,
                seed: number(&flags, "--seed", 0)?,
                runs: number(&flags, "--runs", runs)?,
                duration,
                time_limit: time_limit(&flags)?,
                corpus: folder(&flags, "--corpus", "corpus"),
                regressions: folder(&flags, "--regressions", "regressions"),
            }))
        }
        [] => None,
    }
}

/// The text `cargo xtask fuzz` prints when it isn't given a command it knows.
pub(crate) fn usage() -> String {
    let width = TARGETS
        .iter()
        .map(|target| target.name.len())
        .max()
        .unwrap_or(0);
    let targets: String = TARGETS
        .iter()
        .map(|target| format!("  {:width$}  {}\n", target.name, target.about))
        .collect();
    format!(
        "\
usage: cargo xtask fuzz <target> [--seed <n>] [--runs <n>] [--seconds <n>]
                        [--time-limit <ms>] [--corpus <folder>] [--regressions <folder>]
       cargo xtask fuzz <target> --replay <file>
       cargo xtask fuzz --replay-saved [--regressions <folder>] [--time-limit <ms>]
       cargo xtask fuzz --list

The fuzzer runs <target> on inputs mutated from its corpus until one panics, crashes, or runs
past the time limit. Then it shrinks that input, saves it, and stops.

  --seed <n>              the seed of the first run; run i uses seed <n> + i (default 0)
  --runs <n>              how many inputs to run (default {DEFAULT_RUNS}, or no limit with --seconds)
  --seconds <n>           start no batch of {BATCH} runs after <n> seconds (default no limit)
  --time-limit <ms>       how long one input may run (default {DEFAULT_TIME_LIMIT_MS})
  --corpus <folder>       the folder of each target's corpus folder (default fuzz/corpus)
  --regressions <folder>  the folder of each target's saved inputs (default fuzz/regressions)
  --replay <file>         run <target> on one input, in this process
  --replay-saved          run every saved input, and check that each runs as it should
  --list                  print each target that checks Lunaferra's code, one name per line,
                          leaving out the fixtures

targets:
{targets}"
    )
}

/// The target named `name`.
fn find(name: &OsStr) -> Option<&'static Target> {
    name.to_str().and_then(target::find)
}

/// Reads `args` as pairs of a flag from `allowed` and its value. Returns `None` for a flag that
/// isn't allowed, a flag given twice, or a flag without a value.
fn flags<'a>(
    args: &'a [OsString],
    allowed: &[&'static str],
) -> Option<BTreeMap<&'static str, &'a OsStr>> {
    let mut flags = BTreeMap::new();
    let mut rest = args;
    while let [flag, value, tail @ ..] = rest {
        let name = allowed.iter().find(|name| flag == **name)?;
        if flags.insert(*name, value.as_os_str()).is_some() {
            return None;
        }
        rest = tail;
    }
    rest.is_empty().then_some(flags)
}

/// The number that flag `name` gives, or `default` when it isn't given. Returns `None` when the
/// value isn't a number from 0 to `u64::MAX`.
fn number(flags: &BTreeMap<&str, &OsStr>, name: &str, default: u64) -> Option<u64> {
    flags.get(name).copied().map_or(Some(default), whole)
}

/// Reads `value` as a number from 0 to `u64::MAX`, or returns `None` when it isn't one.
fn whole(value: &OsStr) -> Option<u64> {
    value.to_str().and_then(|value| value.parse().ok())
}

/// The time limit that `--time-limit` gives in milliseconds.
fn time_limit(flags: &BTreeMap<&str, &OsStr>) -> Option<Duration> {
    number(flags, "--time-limit", DEFAULT_TIME_LIMIT_MS).map(Duration::from_millis)
}

/// The folder that flag `name` gives, or the folder `default` in `fuzz/` when it isn't given.
///
/// `fuzz/` is the folder that `CARGO_MANIFEST_DIR` names when the fuzzer runs, which `cargo run`
/// and `cargo test` set, and `cargo xtask test` sets on a device, where the folder that Cargo
/// fixed when it compiled the fuzzer doesn't exist. Without the variable, it is that folder.
fn folder(flags: &BTreeMap<&str, &OsStr>, name: &str, default: &str) -> PathBuf {
    flags.get(name).map_or_else(
        || {
            let fuzz = env::var_os("CARGO_MANIFEST_DIR")
                .unwrap_or(OsString::from(env!("CARGO_MANIFEST_DIR")));
            Path::new(&fuzz).join(default)
        },
        PathBuf::from,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{Command, DEFAULT_RUNS, parse};
    use crate::campaign::Options;
    use crate::target;

    fn parse_args(args: &[&str]) -> Option<Command> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        parse(&args)
    }

    /// The folder `name` in `fuzz/`, which `CARGO_MANIFEST_DIR` names when the tests run.
    fn fuzz_folder(name: &str) -> PathBuf {
        let fuzz = std::env::var_os("CARGO_MANIFEST_DIR")
            .expect("`cargo test` and `cargo xtask test` set `CARGO_MANIFEST_DIR`");
        Path::new(&fuzz).join(name)
    }

    #[test]
    fn reads_a_campaign_with_its_defaults() {
        assert_eq!(
            parse_args(&["fixture-panic"]),
            Some(Command::Fuzz(Options {
                target: target::find("fixture-panic").unwrap(),
                seed: 0,
                runs: DEFAULT_RUNS,
                duration: None,
                time_limit: Duration::from_millis(1000),
                corpus: fuzz_folder("corpus"),
                regressions: fuzz_folder("regressions"),
            }))
        );
    }

    #[test]
    fn reads_a_campaign_with_every_flag_in_any_order() {
        assert_eq!(
            parse_args(&[
                "fixture-hang",
                "--regressions",
                "saved",
                "--runs",
                "5",
                "--corpus",
                "inputs",
                "--time-limit",
                "250",
                "--seconds",
                "60",
                "--seed",
                "18446744073709551615",
            ]),
            Some(Command::Fuzz(Options {
                target: target::find("fixture-hang").unwrap(),
                seed: u64::MAX,
                runs: 5,
                duration: Some(Duration::from_secs(60)),
                time_limit: Duration::from_millis(250),
                corpus: PathBuf::from("inputs"),
                regressions: PathBuf::from("saved"),
            }))
        );
    }

    #[test]
    fn reads_a_campaign_with_seconds_and_no_limit_on_runs() {
        assert_eq!(
            parse_args(&["fixture-panic", "--seconds", "0"]),
            Some(Command::Fuzz(Options {
                target: target::find("fixture-panic").unwrap(),
                seed: 0,
                runs: u64::MAX,
                duration: Some(Duration::ZERO),
                time_limit: Duration::from_millis(1000),
                corpus: fuzz_folder("corpus"),
                regressions: fuzz_folder("regressions"),
            }))
        );
    }

    #[test]
    fn reads_a_list_of_the_targets() {
        assert_eq!(parse_args(&["--list"]), Some(Command::List));
    }

    #[test]
    fn reads_a_replay_of_one_input() {
        assert_eq!(
            parse_args(&["fixture-panic", "--replay", "input.bin"]),
            Some(Command::Replay {
                target: target::find("fixture-panic").unwrap(),
                path: PathBuf::from("input.bin"),
            })
        );
    }

    #[test]
    fn reads_a_replay_of_every_saved_input() {
        assert_eq!(
            parse_args(&["--replay-saved"]),
            Some(Command::ReplaySaved {
                regressions: fuzz_folder("regressions"),
                time_limit: Duration::from_millis(1000),
            })
        );
        assert_eq!(
            parse_args(&[
                "--replay-saved",
                "--time-limit",
                "10",
                "--regressions",
                "saved"
            ]),
            Some(Command::ReplaySaved {
                regressions: PathBuf::from("saved"),
                time_limit: Duration::from_millis(10),
            })
        );
    }

    #[test]
    fn reads_a_child_of_a_campaign() {
        assert_eq!(
            parse_args(&["--child", "fixture-hang"]),
            Some(Command::Child(target::find("fixture-hang").unwrap()))
        );
    }

    #[test]
    fn rejects_what_it_does_not_know() {
        let rejected: &[&[&str]] = &[
            &[],
            &["no-such-target"],
            &["no-such-target", "--replay", "input.bin"],
            &["--child", "no-such-target"],
            &["--child"],
            &["fixture-panic", "--jobs", "4"],
            &["fixture-panic", "--seed"],
            &["fixture-panic", "--seed", "1", "--seed", "2"],
            &["fixture-panic", "--seed", "-1"],
            &["fixture-panic", "--runs", "many"],
            &["fixture-panic", "--time-limit", "1.5"],
            &["fixture-panic", "--seconds", "soon"],
            &["fixture-panic", "--seconds", "-1"],
            &["fixture-panic", "--seconds"],
            &["--list", "fixture-panic"],
            &["fixture-panic", "--list"],
            &["fixture-panic", "--replay"],
            &["--replay-saved", "--seed", "1"],
            &["--replay-saved", "--time-limit", "soon"],
        ];
        for args in rejected {
            assert_eq!(parse_args(args), None, "{args:?}");
        }
    }
}
