//! The runners that run the workspace's test programs on a device: the Android emulator, or a
//! device, through `adb`, and the iOS simulator through `xcrun simctl spawn`. Cargo builds the
//! programs on the host, and a [`Device`] readies the device and runs each one there.
//!
//! A test finds the repository's files, such as the conformance scripts, through
//! `CARGO_MANIFEST_DIR`, so each program runs with that variable naming its crate's folder as the
//! device sees it, from the crate's folder, as `cargo test` runs it. Cargo fixes the folder for
//! tests' files, `CARGO_TARGET_TMPDIR`, and the programs of the workspace's binary targets,
//! `CARGO_BIN_EXE_<name>`, when it compiles a test, so on an Android device each program also runs
//! with those variables naming a folder and the programs there, and the tests read them first. The
//! iOS simulator runs programs from the Mac's own folders, where the paths that Cargo fixed exist.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cargo::{Linker, Program, TestBuild, Workspace};
use crate::error::Error;
use crate::process;
use crate::test::Tested;

/// The folder on an Android device that holds the workspace's files and, in `bin/`, the test
/// programs: one that the shell user may write in.
pub(crate) const ANDROID_ROOT: &str = "/data/local/tmp/lunaferra";

/// The Android API level that the test programs are linked for: the oldest that NDK 28 links for,
/// so they run on every device that it builds programs for.
pub(crate) const ANDROID_API: u32 = 21;

/// The folder of the NDK's tools for the host's operating system. The NDK ships its tools for
/// x86-64, which Apple's Rosetta 2 runs on an AArch64 Mac.
#[cfg(target_os = "macos")]
const NDK_HOST: &str = "darwin-x86_64";
#[cfg(windows)]
const NDK_HOST: &str = "windows-x86_64";
#[cfg(not(any(target_os = "macos", windows)))]
const NDK_HOST: &str = "linux-x86_64";

/// What follows the name of the NDK's `clang` for a target: on Windows it is a batch file.
#[cfg(windows)]
const CLANG_SUFFIX: &str = ".cmd";
#[cfg(not(windows))]
const CLANG_SUFFIX: &str = "";

/// A device that runs test programs.
pub(crate) trait Device {
    /// Readies the device to run the programs of `build`, which test the crates of `workspace`.
    ///
    /// # Errors
    ///
    /// Returns an error when the device's tool can't start or fails.
    fn prepare(&self, workspace: &Workspace, build: &TestBuild) -> Result<(), Error>;

    /// Runs `program`, one of the test programs of `build`, on the device, with its output on
    /// standard error, and returns whether it passed.
    ///
    /// # Errors
    ///
    /// Returns an error when the device's tool can't start.
    fn run(
        &self,
        workspace: &Workspace,
        build: &TestBuild,
        program: &Program,
    ) -> Result<bool, Error>;
}

/// Readies `device` and runs each test program of `build` on it, and reports which passed, with
/// `label`, such as `android`, naming the device in the report's last line.
///
/// # Errors
///
/// Returns the device's error when it can't be readied or can't run a program.
pub(crate) fn run_all(
    device: &impl Device,
    workspace: &Workspace,
    build: &TestBuild,
    label: &str,
) -> Result<Tested, Error> {
    device.prepare(workspace, build)?;
    let mut report = String::new();
    let mut failed = 0_usize;
    for program in &build.programs {
        let passed = device.run(workspace, build, program)?;
        if !passed {
            failed += 1;
        }
        writeln!(
            report,
            "{} {} in {}",
            if passed { "pass" } else { "fail" },
            program.name,
            relative(workspace, &program.dir).join("/")
        )
        .expect("a string takes any text");
    }
    writeln!(
        report,
        "{label}: {} passed, {failed} failed",
        build.programs.len() - failed
    )
    .expect("a string takes any text");
    Ok(Tested {
        report,
        passed: failed == 0,
    })
}

/// Returns the parts of `dir`'s path inside the workspace's folder.
fn relative(workspace: &Workspace, dir: &Path) -> Vec<String> {
    dir.strip_prefix(&workspace.root)
        .unwrap_or(Path::new(""))
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect()
}

/// An Android device, or the emulator, that `adb` reaches: the one device attached, or the one
/// that `ANDROID_SERIAL` names, as `adb` itself chooses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Adb {
    /// The `adb` program.
    pub(crate) program: PathBuf,
}

impl Adb {
    /// An `adb` command with `args`, whose output goes to standard error.
    fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdout(io::stderr())
            .stderr(Stdio::inherit());
        command
    }
}

impl Device for Adb {
    /// Empties [`ANDROID_ROOT`] on the device, makes its `bin/` and `tmp/`, and copies into it each
    /// file and folder at the top of the workspace, except its target folder and those whose names
    /// start with `.`, and the test programs and the binaries into its `bin/`.
    fn prepare(&self, workspace: &Workspace, build: &TestBuild) -> Result<(), Error> {
        let empty =
            format!("rm -rf {ANDROID_ROOT} && mkdir -p {ANDROID_ROOT}/bin {ANDROID_ROOT}/tmp");
        process::capture("adb shell", &mut self.command(&["shell", &empty]))?;
        let mut entries: Vec<PathBuf> = fs::read_dir(&workspace.root)
            .map_err(|source| Error::Read {
                path: workspace.root.clone(),
                source,
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                *path != workspace.target
                    && !path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
            })
            .collect();
        entries.sort();
        let root = OsString::from(format!("{ANDROID_ROOT}/"));
        let bin = OsString::from(format!("{ANDROID_ROOT}/bin/"));
        let copies = entries
            .iter()
            .map(|entry| (entry, &root))
            .chain(
                build
                    .programs
                    .iter()
                    .map(|program| (&program.executable, &bin)),
            )
            .chain(
                build
                    .binaries
                    .iter()
                    .map(|binary| (&binary.executable, &bin)),
            );
        for (local, remote) in copies {
            process::capture(
                "adb push",
                &mut self.command(&[OsStr::new("push"), local.as_os_str(), remote]),
            )?;
        }
        Ok(())
    }

    /// Runs `program` from its crate's folder under [`ANDROID_ROOT`], with `CARGO_MANIFEST_DIR`
    /// naming that folder, `CARGO_TARGET_TMPDIR` naming its `tmp/`, and `CARGO_BIN_EXE_<name>`
    /// naming each binary in its `bin/`, and reads its exit status, which `adb` gives back. `env`
    /// sets the variables, because a name such as `CARGO_BIN_EXE_lunaferra-fuzz` can't be set in
    /// the shell.
    fn run(
        &self,
        workspace: &Workspace,
        build: &TestBuild,
        program: &Program,
    ) -> Result<bool, Error> {
        let mut dir = String::from(ANDROID_ROOT);
        for part in relative(workspace, &program.dir) {
            dir.push('/');
            dir.push_str(&part);
        }
        let mut line = format!(
            "cd '{dir}' && env 'CARGO_MANIFEST_DIR={dir}' 'CARGO_TARGET_TMPDIR={ANDROID_ROOT}/tmp'"
        );
        for binary in &build.binaries {
            write!(
                line,
                " 'CARGO_BIN_EXE_{}={ANDROID_ROOT}/bin/{}'",
                binary.name,
                file_name(&binary.executable)
            )
            .expect("a string takes any text");
        }
        write!(
            line,
            " '{ANDROID_ROOT}/bin/{}'",
            file_name(&program.executable)
        )
        .expect("a string takes any text");
        process::succeeds("adb shell", &mut self.command(&["shell", &line]))
    }
}

/// The name of the file at `path`, as the device names its copy in `bin/`.
fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

/// The SDK, the NDK, and the linker that the Android runner uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Android {
    /// The `adb` of the SDK.
    pub(crate) adb: Adb,
    /// The NDK's `clang` for the target, at [`ANDROID_API`], and the variable that names it to
    /// Cargo.
    pub(crate) linker: Linker,
}

impl Android {
    /// Finds the SDK in `sdk`, the value of `ANDROID_HOME`, and the NDK in `ndk`, the value of
    /// `ANDROID_NDK_HOME`, or else the newest NDK in the SDK's `ndk/` folder, and the NDK's
    /// `clang` for `triple`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoSdk`] when `sdk` is `None`, [`Error::NoNdk`] when `ndk` is `None` and the
    /// SDK holds no NDK, and [`Error::NoLinker`] when the NDK has no `clang` for `triple`.
    pub(crate) fn locate(
        sdk: Option<&OsStr>,
        ndk: Option<&OsStr>,
        triple: &str,
    ) -> Result<Android, Error> {
        let sdk = PathBuf::from(sdk.ok_or(Error::NoSdk)?);
        let ndk = match ndk {
            Some(ndk) => PathBuf::from(ndk),
            None => newest(&sdk.join("ndk"))?,
        };
        let linker = ndk
            .join("toolchains")
            .join("llvm")
            .join("prebuilt")
            .join(NDK_HOST)
            .join("bin")
            .join(format!("{triple}{ANDROID_API}-clang{CLANG_SUFFIX}"));
        if !linker.is_file() {
            return Err(Error::NoLinker { path: linker });
        }
        let variable = format!(
            "CARGO_TARGET_{}_LINKER",
            triple.to_ascii_uppercase().replace('-', "_")
        );
        Ok(Android {
            adb: Adb {
                program: sdk
                    .join("platform-tools")
                    .join(format!("adb{}", std::env::consts::EXE_SUFFIX)),
            },
            linker: (variable, linker),
        })
    }
}

/// Returns the folder in `folder` whose name is the highest version, such as `28.2.13676358`,
/// comparing each part as a number.
///
/// # Errors
///
/// Returns [`Error::NoNdk`] when `folder` can't be read or holds no folder named as a version.
fn newest(folder: &Path) -> Result<PathBuf, Error> {
    let none = || Error::NoNdk {
        folder: folder.to_owned(),
    };
    fs::read_dir(folder)
        .map_err(|_| none())?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .map(|part| part.parse::<u64>().ok())
                .collect::<Option<Vec<u64>>>()?;
            entry.path().is_dir().then(|| (version, entry.path()))
        })
        .max()
        .map(|(_, path)| path)
        .ok_or_else(none)
}

/// The iOS simulator that `xcrun simctl` reaches. It runs programs from the Mac's own folders, so
/// nothing is copied to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Simulator {
    /// The `xcrun` program.
    pub(crate) xcrun: OsString,
    /// The simulated device: its name or UDID, or `booted` for the one that is running.
    pub(crate) device: OsString,
}

impl Device for Simulator {
    fn prepare(&self, _workspace: &Workspace, _build: &TestBuild) -> Result<(), Error> {
        Ok(())
    }

    /// Runs `program` with `xcrun simctl spawn` from its crate's folder, with
    /// `CARGO_MANIFEST_DIR` naming that folder, which `simctl` passes to the program from its
    /// `SIMCTL_CHILD_` form.
    fn run(
        &self,
        _workspace: &Workspace,
        _build: &TestBuild,
        program: &Program,
    ) -> Result<bool, Error> {
        process::succeeds(
            "xcrun simctl spawn",
            Command::new(&self.xcrun)
                .args(["simctl", "spawn"])
                .arg(&self.device)
                .arg(&program.executable)
                .env("SIMCTL_CHILD_CARGO_MANIFEST_DIR", &program.dir)
                .current_dir(&program.dir)
                .stdout(io::stderr()),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{ANDROID_API, Adb, Android, CLANG_SUFFIX, NDK_HOST, newest};
    use crate::error::Error;

    /// Makes an empty folder for the test `name`, beside the folder of the test program.
    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let folder = exe
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("xtask-device")
            .join(name);
        // Made first, so that removing it succeeds whether or not an earlier run left it.
        fs::create_dir_all(&folder).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Writes an empty file at `path`, making its folders.
    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }

    fn clang(ndk: &Path, triple: &str) -> PathBuf {
        ndk.join("toolchains/llvm/prebuilt")
            .join(NDK_HOST)
            .join("bin")
            .join(format!("{triple}{ANDROID_API}-clang{CLANG_SUFFIX}"))
    }

    #[test]
    fn finds_the_newest_ndk_in_the_sdk_and_its_clang() {
        let sdk = scratch("newest");
        for version in ["9.0.1", "28.2.13676358", "28.10.1", "latest", "29.0"] {
            fs::create_dir_all(sdk.join("ndk").join(version)).unwrap();
        }
        touch(&sdk.join("ndk/30.0.0"));
        let ndk = sdk.join("ndk/28.10.1");
        touch(&clang(&ndk, "x86_64-linux-android"));
        assert_eq!(newest(&sdk.join("ndk")).unwrap(), sdk.join("ndk/29.0"));
        fs::remove_dir(sdk.join("ndk/29.0")).unwrap();
        assert_eq!(
            Android::locate(Some(sdk.as_os_str()), None, "x86_64-linux-android").unwrap(),
            Android {
                adb: Adb {
                    program: sdk
                        .join("platform-tools")
                        .join(format!("adb{}", std::env::consts::EXE_SUFFIX)),
                },
                linker: (
                    "CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER".to_owned(),
                    clang(&ndk, "x86_64-linux-android"),
                ),
            }
        );
    }

    #[test]
    fn takes_the_ndk_that_android_ndk_home_names() {
        let sdk = scratch("ndk-home");
        let ndk = sdk.join("elsewhere");
        touch(&clang(&ndk, "aarch64-linux-android"));
        let android = Android::locate(
            Some(sdk.as_os_str()),
            Some(ndk.as_os_str()),
            "aarch64-linux-android",
        )
        .unwrap();
        assert_eq!(
            android.linker,
            (
                "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER".to_owned(),
                clang(&ndk, "aarch64-linux-android"),
            )
        );
    }

    #[test]
    fn fails_without_the_sdk() {
        assert!(matches!(
            Android::locate(None, Some(OsStr::new("ndk")), "x86_64-linux-android"),
            Err(Error::NoSdk)
        ));
    }

    #[test]
    fn fails_when_the_sdk_holds_no_ndk() {
        let sdk = scratch("no-ndk");
        let result = Android::locate(Some(sdk.as_os_str()), None, "x86_64-linux-android");
        assert!(matches!(result, Err(Error::NoNdk { folder }) if folder == sdk.join("ndk")));
        fs::create_dir_all(sdk.join("ndk/latest")).unwrap();
        let result = Android::locate(Some(sdk.as_os_str()), None, "x86_64-linux-android");
        assert!(matches!(result, Err(Error::NoNdk { folder }) if folder == sdk.join("ndk")));
    }

    #[test]
    fn fails_when_the_ndk_has_no_clang_for_the_target() {
        let sdk = scratch("no-clang");
        let ndk = sdk.join("ndk/28.2.13676358");
        fs::create_dir_all(&ndk).unwrap();
        let result = Android::locate(Some(sdk.as_os_str()), None, "x86_64-linux-android");
        assert!(matches!(
            result,
            Err(Error::NoLinker { path }) if path == clang(&ndk, "x86_64-linux-android")
        ));
    }
}
