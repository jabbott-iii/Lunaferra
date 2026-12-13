//! `cargo xtask test --target <triple>`: runs the workspace's tests on a target of the platforms
//! document, as its section "How tests run on each target" describes:
//!
//! - **Linux, Windows, and macOS:** `cargo test` for the target, on the machine that runs `xtask`.
//! - **Android:** [`Android::locate`] finds the SDK and the NDK, Cargo builds the test programs
//!   with the NDK's linker, and [`Adb`](crate::device::Adb) copies the workspace and the programs
//!   to the device or emulator that `adb` reaches, and runs each there.
//! - **iOS:** Cargo builds the test programs for `aarch64-apple-ios-sim`, and
//!   [`Simulator`] runs each in the iOS simulator.
//! - **Web:** [`web::run`] builds the web harness's module, `lunaferra-webtest`, and runs it in a
//!   headless browser. Rust's own tests can't run there, so they run natively.
//!
//! On a device, the crates that target only Linux, Windows, and macOS, and the test tools that
//! run on the host, are left out: [`HOST_ONLY`] lists them.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::process::Command;

use crate::cargo::{self, Linker, Workspace};
use crate::device::{self, Android, Device, Simulator};
use crate::error::Error;
use crate::process;
use crate::web;

/// How the tests of a target run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// With `cargo test`, on the machine that runs `xtask`.
    Native,
    /// On an Android device or emulator, through `adb`.
    Android,
    /// In the iOS simulator, through `xcrun simctl spawn`.
    Ios,
    /// In a headless browser, through the web harness.
    Web,
}

/// The targets of the platforms document, and how the tests of each run.
pub(crate) const TARGETS: [(&str, Kind); 11] = [
    ("x86_64-unknown-linux-gnu", Kind::Native),
    ("aarch64-unknown-linux-gnu", Kind::Native),
    ("x86_64-pc-windows-msvc", Kind::Native),
    ("aarch64-pc-windows-msvc", Kind::Native),
    ("aarch64-apple-darwin", Kind::Native),
    ("x86_64-apple-darwin", Kind::Native),
    ("aarch64-linux-android", Kind::Android),
    ("x86_64-linux-android", Kind::Android),
    ("aarch64-apple-ios", Kind::Ios),
    ("aarch64-apple-ios-sim", Kind::Ios),
    ("wasm32-unknown-unknown", Kind::Web),
];

/// The target that the iOS tests are built for: the simulator's, on an AArch64 Mac.
const IOS_SIMULATOR: &str = "aarch64-apple-ios-sim";

/// The packages left out on a device: the command-line tool, the language server, and the debug
/// adapter, which target only Linux, Windows, and macOS, and the test tools that run on the host.
/// CI's job "Build (aarch64-linux-android)" in `.github/workflows/ci.yml` leaves out the same
/// packages, so a change here changes that job too.
pub(crate) const HOST_ONLY: [&str; 5] = [
    "lunaferra-cli",
    "lunaferra-dap",
    "lunaferra-lsp",
    "lunaferra-webtest",
    "xtask",
];

/// What a run of the tests on a target reported, and whether they passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tested {
    /// The report, one line for each test program or case, then a summary.
    pub(crate) report: String,
    /// Whether every test passed.
    pub(crate) passed: bool,
}

/// What `cargo xtask test` reads from its environment. An empty value counts as unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Env {
    /// Cargo: `CARGO`, which Cargo sets when it runs `xtask`, or else `cargo` from the `PATH`.
    pub(crate) cargo: OsString,
    /// The Android SDK's folder, from `ANDROID_HOME`.
    pub(crate) android_home: Option<OsString>,
    /// The Android NDK's folder, from `ANDROID_NDK_HOME`.
    pub(crate) android_ndk_home: Option<OsString>,
    /// The iOS simulator's device: `LUNAFERRA_IOS_SIMULATOR`, or else `booted`, the one running.
    pub(crate) simulator: OsString,
    /// The browser's program, from `LUNAFERRA_BROWSER`.
    pub(crate) browser: Option<OsString>,
    /// The `PATH`, on which the browser is looked for when `LUNAFERRA_BROWSER` isn't set.
    pub(crate) path: Option<OsString>,
}

impl Env {
    /// Reads the variables of the process's environment.
    fn read() -> Env {
        let var = |name| env::var_os(name).filter(|value| !value.is_empty());
        Env {
            cargo: var("CARGO").unwrap_or_else(|| OsString::from("cargo")),
            android_home: var("ANDROID_HOME"),
            android_ndk_home: var("ANDROID_NDK_HOME"),
            simulator: var("LUNAFERRA_IOS_SIMULATOR").unwrap_or_else(|| OsString::from("booted")),
            browser: var("LUNAFERRA_BROWSER"),
            path: var("PATH"),
        }
    }
}

/// Runs the tests of the workspace that holds the current folder on `triple`, one of
/// [`TARGETS`]. The output of Cargo, the tests, and the tools goes to standard error.
///
/// # Errors
///
/// Returns [`Error::UnknownTarget`] when `triple` isn't one of [`TARGETS`], and otherwise the
/// error of the first step that fails.
pub(crate) fn run(triple: &OsStr) -> Result<Tested, Error> {
    let (triple, kind) = TARGETS
        .iter()
        .find(|(name, _)| triple == *name)
        .copied()
        .ok_or_else(|| Error::UnknownTarget {
            triple: triple.to_owned(),
        })?;
    let env = Env::read();
    match kind {
        Kind::Native => native(&env.cargo, triple),
        Kind::Android => {
            let android = Android::locate(
                env.android_home.as_deref(),
                env.android_ndk_home.as_deref(),
                triple,
            )?;
            on_device(
                &env.cargo,
                triple,
                Some(&android.linker),
                &android.adb,
                triple,
            )
        }
        Kind::Ios => {
            let simulator = Simulator {
                xcrun: OsString::from("xcrun"),
                device: env.simulator.clone(),
            };
            on_device(&env.cargo, IOS_SIMULATOR, None, &simulator, triple)
        }
        Kind::Web => web::run(&env, triple),
    }
}

/// Runs `cargo test` for `triple` on this machine, every test program even after one fails, so
/// that the output names each one that failed, and reports whether it passed.
///
/// # Errors
///
/// Returns [`Error::Start`] when Cargo can't start.
fn native(cargo: &OsStr, triple: &str) -> Result<Tested, Error> {
    let passed = process::succeeds(
        "cargo test",
        Command::new(cargo)
            .args(["test", "--workspace", "--locked", "--no-fail-fast"])
            .args(["--target", triple])
            .stdout(io::stderr()),
    )?;
    Ok(Tested {
        report: format!(
            "{triple}: `cargo test` {}\n",
            if passed { "passed" } else { "failed" }
        ),
        passed,
    })
}

/// Builds the test programs for `build`, linked with `linker` when one is given, and runs each on
/// `device`, with `label` naming the target in the report.
///
/// # Errors
///
/// Returns the error of the first step that fails.
fn on_device(
    cargo: &OsStr,
    build: &str,
    linker: Option<&Linker>,
    device: &impl Device,
    label: &str,
) -> Result<Tested, Error> {
    let workspace = Workspace::locate(cargo)?;
    let built = cargo::test_programs(cargo, build, &HOST_ONLY, linker)?;
    device::run_all(device, &workspace, &built, label)
}

#[cfg(test)]
mod tests {
    use super::{Kind, TARGETS};

    #[test]
    fn lists_each_target_of_the_platforms_document_once() {
        let mut triples: Vec<&str> = TARGETS.iter().map(|(triple, _)| *triple).collect();
        triples.sort_unstable();
        triples.dedup();
        assert_eq!(triples.len(), TARGETS.len());
        let count = |kind| TARGETS.iter().filter(|(_, k)| *k == kind).count();
        assert_eq!(
            [
                count(Kind::Native),
                count(Kind::Android),
                count(Kind::Ios),
                count(Kind::Web)
            ],
            [6, 2, 2, 1]
        );
    }
}
