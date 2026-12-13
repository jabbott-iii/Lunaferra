//! What the tasks ask Cargo: where the workspace and its crates are, which test programs a build
//! with coverage instrumentation makes, which test programs a build for a target makes, and where
//! the web harness's module is.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::Error;
use crate::json::{self, Value};
use crate::process;

/// The Cargo workspace that holds the current folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Workspace {
    /// The folder of the workspace's root `Cargo.toml`.
    pub(crate) root: PathBuf,
    /// The folder Cargo builds into, `target/` unless `CARGO_TARGET_DIR` or a Cargo setting moves
    /// it.
    pub(crate) target: PathBuf,
    /// The workspace's member crates, sorted by name.
    pub(crate) crates: Vec<Crate>,
}

/// A member crate of a [`Workspace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Crate {
    /// The package name, such as `lunaferra-testkit`.
    pub(crate) name: String,
    /// The folder of its `Cargo.toml`.
    pub(crate) dir: PathBuf,
}

impl Workspace {
    /// Asks `cargo metadata`, run as `cargo`, for the workspace that holds the current folder.
    ///
    /// # Errors
    ///
    /// Returns an error when `cargo metadata` can't start or fails, or when its output isn't the
    /// JSON this function reads.
    pub(crate) fn locate(cargo: &OsStr) -> Result<Workspace, Error> {
        let metadata = process::capture(
            "cargo metadata",
            Command::new(cargo)
                .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
                .stderr(Stdio::inherit()),
        )?;
        Workspace::from_metadata(&metadata)
    }

    fn from_metadata(metadata: &[u8]) -> Result<Workspace, Error> {
        let malformed = |problem: String| Error::Output {
            program: "cargo metadata",
            problem,
        };
        let metadata = json::parse(metadata).map_err(|error| malformed(error.to_string()))?;
        let (Some(root), Some(target), Some(packages)) = (
            metadata.get("workspace_root").and_then(Value::as_str),
            metadata.get("target_directory").and_then(Value::as_str),
            metadata.get("packages").and_then(Value::as_array),
        ) else {
            return Err(malformed(
                "no `workspace_root`, `target_directory`, or `packages`".to_owned(),
            ));
        };
        let mut crates = packages
            .iter()
            .map(Crate::from_package)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                malformed("a package without a `name`, or a `manifest_path` in a folder".to_owned())
            })?;
        crates.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Workspace {
            root: PathBuf::from(root),
            target: PathBuf::from(target),
            crates,
        })
    }
}

impl Crate {
    fn from_package(package: &Value) -> Option<Crate> {
        let (Some(name), Some(manifest)) = (
            package.get("name").and_then(Value::as_str),
            package.get("manifest_path").and_then(Value::as_str),
        ) else {
            return None;
        };
        Path::new(manifest).parent().map(|dir| Crate {
            name: name.to_owned(),
            dir: dir.to_owned(),
        })
    }
}

/// The test programs that a build with coverage instrumentation made, and where their runs wrote
/// their coverage profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestRun {
    /// Every program the build made: the test programs, and the binaries the tests run.
    pub(crate) objects: Vec<PathBuf>,
    /// The folder of the profiles, one for each process that ran an instrumented program.
    pub(crate) profiles: PathBuf,
    /// Where the merged profile goes.
    pub(crate) profile: PathBuf,
}

impl TestRun {
    /// Builds and runs the workspace's tests with `-C instrument-coverage`, in a target folder of
    /// their own, `coverage/` in the workspace's target folder, so the instrumented build doesn't
    /// replace the usual one. The tests' output goes to standard error, so standard output carries
    /// only the report.
    ///
    /// The run leaves out doc tests, which stable Rust can't instrument, and removes the profiles
    /// of any earlier run first.
    ///
    /// # Errors
    ///
    /// Returns an error when the earlier profiles can't be removed, when the tests don't build or
    /// fail, or when the build makes no test program.
    pub(crate) fn run(cargo: &OsStr, workspace: &Workspace) -> Result<TestRun, Error> {
        let target = workspace.target.join("coverage");
        let profiles = target.join("profiles");
        remove_folder(&profiles)?;
        let messages = process::capture(
            "cargo test --no-run",
            cargo_test(cargo, &target, &profiles)
                .args(["--no-run", "--message-format=json-render-diagnostics"]),
        )?;
        process::capture(
            "cargo test",
            cargo_test(cargo, &target, &profiles).stdout(io::stderr()),
        )?;
        TestRun::from_messages(&messages, profiles, target.join("coverage.profdata"))
    }

    /// Reads the programs that Cargo built from its JSON messages, one on each line.
    fn from_messages(
        messages: &[u8],
        profiles: PathBuf,
        profile: PathBuf,
    ) -> Result<TestRun, Error> {
        let objects: Vec<PathBuf> = artifacts("cargo test --no-run", messages)?
            .iter()
            .filter_map(|message| message.get("executable").and_then(Value::as_str))
            .map(PathBuf::from)
            .collect();
        if objects.is_empty() {
            Err(Error::NoTests)
        } else {
            Ok(TestRun {
                objects,
                profiles,
                profile,
            })
        }
    }
}

/// A test program that Cargo built for a target, and the crate it tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Program {
    /// The name of the target it tests, such as `lunaferra_vm` for the crate's library or `tables`
    /// for `tests/tables.rs`.
    pub(crate) name: String,
    /// The folder of the crate's `Cargo.toml`, which `CARGO_MANIFEST_DIR` names when it runs.
    pub(crate) dir: PathBuf,
    /// The program.
    pub(crate) executable: PathBuf,
}

/// A program of one of the workspace's binary targets, such as the fuzzer, which Cargo builds so
/// that the integration tests of its crate can run it, and which they find through
/// `CARGO_BIN_EXE_<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Binary {
    /// The name of its target, such as `lunaferra-fuzz`.
    pub(crate) name: String,
    /// The program.
    pub(crate) executable: PathBuf,
}

/// The programs that a build of the tests for a target made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestBuild {
    /// The test programs, at least one.
    pub(crate) programs: Vec<Program>,
    /// The programs of the binary targets that the tests run.
    pub(crate) binaries: Vec<Binary>,
}

/// The linker that a build for a target uses: the variable that names it to Cargo, such as
/// `CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER`, and its path.
pub(crate) type Linker = (String, PathBuf);

/// Builds the test programs of the workspace that holds the current folder for `triple`, and the
/// programs of the binary targets they run, without running them, leaving out the packages in
/// `exclude`, and linking with `linker` when one is given. Cargo's own messages go to standard
/// error.
///
/// # Errors
///
/// Returns an error when Cargo can't start or fails, when its output isn't the JSON messages this
/// function reads, or when it builds no test program.
pub(crate) fn test_programs(
    cargo: &OsStr,
    triple: &str,
    exclude: &[&str],
    linker: Option<&Linker>,
) -> Result<TestBuild, Error> {
    let mut command = Command::new(cargo);
    command.args(["test", "--workspace"]);
    for package in exclude {
        command.args(["--exclude", package]);
    }
    command
        .args(["--no-run", "--locked", "--target", triple])
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit());
    if let Some((variable, path)) = linker {
        command.env(variable, path);
    }
    let messages = process::capture("cargo test --no-run", &mut command)?;
    test_build(&messages)
}

/// Reads the programs that Cargo built from its JSON messages: as test programs, each artifact
/// built as a test that has an executable, and as binaries, each other artifact of a binary target
/// that has one.
fn test_build(messages: &[u8]) -> Result<TestBuild, Error> {
    let artifacts = artifacts("cargo test --no-run", messages)?;
    let is_test = |message: &&Value| {
        message
            .get("profile")
            .and_then(|profile| profile.get("test"))
            == Some(&Value::True)
    };
    let programs: Vec<Program> = artifacts
        .iter()
        .filter(is_test)
        .filter_map(|message| {
            let executable = message.get("executable").and_then(Value::as_str)?;
            let name = message.get("target")?.get("name")?.as_str()?;
            let manifest = message.get("manifest_path").and_then(Value::as_str)?;
            Some(Program {
                name: name.to_owned(),
                dir: Path::new(manifest).parent()?.to_owned(),
                executable: PathBuf::from(executable),
            })
        })
        .collect();
    if programs.is_empty() {
        return Err(Error::NoTests);
    }
    let bin = [Value::String("bin".to_owned())];
    let binaries = artifacts
        .iter()
        .filter_map(|message| {
            let target = message.get("target")?;
            let executable = message.get("executable").and_then(Value::as_str)?;
            let name = target.get("name").and_then(Value::as_str)?;
            let is_bin = target.get("kind").and_then(Value::as_array) == Some(&bin[..]);
            (is_bin && !is_test(&message)).then(|| Binary {
                name: name.to_owned(),
                executable: PathBuf::from(executable),
            })
        })
        .collect();
    Ok(TestBuild { programs, binaries })
}

/// Builds the web harness's module, the binary of `lunaferra-webtest`, for
/// `wasm32-unknown-unknown` in the release profile, and returns its path. Cargo's own messages go
/// to standard error.
///
/// # Errors
///
/// Returns an error when Cargo can't start or fails, or when its output isn't the JSON messages
/// this function reads or names no module.
pub(crate) fn web_module(cargo: &OsStr) -> Result<PathBuf, Error> {
    let messages = process::capture(
        "cargo build",
        Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--release",
                "--package",
                "lunaferra-webtest",
            ])
            .args([
                "--bin",
                "lunaferra-webtest",
                "--target",
                "wasm32-unknown-unknown",
            ])
            .arg("--message-format=json-render-diagnostics")
            .stderr(Stdio::inherit()),
    )?;
    module(&messages)
}

/// Reads the path of the module that Cargo built from its JSON messages: the executable whose name
/// ends in `.wasm`.
fn module(messages: &[u8]) -> Result<PathBuf, Error> {
    artifacts("cargo build", messages)?
        .iter()
        .filter_map(|message| message.get("executable").and_then(Value::as_str))
        .find(|executable| executable.ends_with(".wasm"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Output {
            program: "cargo build",
            problem: "no `.wasm` module among the artifacts".to_owned(),
        })
}

/// Reads Cargo's JSON messages, one on each line, from `program`, and returns those that describe
/// an artifact it built.
fn artifacts(program: &'static str, messages: &[u8]) -> Result<Vec<Value>, Error> {
    let mut artifacts = Vec::new();
    for line in messages
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let message = json::parse(line).map_err(|error| Error::Output {
            program,
            problem: error.to_string(),
        })?;
        if message.get("reason").and_then(Value::as_str) == Some("compiler-artifact") {
            artifacts.push(message);
        }
    }
    Ok(artifacts)
}

/// A `cargo test` command for every test program in the workspace, built with coverage
/// instrumentation into `target`, whose processes each write a profile into `profiles`. It runs
/// every program even after one fails, so that the output names each one that failed.
fn cargo_test(cargo: &OsStr, target: &Path, profiles: &Path) -> Command {
    let mut command = Command::new(cargo);
    command
        .args(["test", "--workspace", "--locked", "--tests"])
        .arg("--no-fail-fast")
        // Cargo reads `CARGO_ENCODED_RUSTFLAGS` before `RUSTFLAGS`, so a value set outside would win.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "-C instrument-coverage")
        .env("CARGO_TARGET_DIR", target)
        // `%p` is the process ID and `%m` an ID of the program. A later process that gets an earlier
        // one's ID merges its counts into that file, because of `%m`, instead of replacing it.
        .env("LLVM_PROFILE_FILE", profiles.join("%p-%m.profraw"))
        .stderr(Stdio::inherit());
    command
}

/// Removes `folder` and everything in it, if it exists.
fn remove_folder(folder: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(folder) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(Error::Remove {
            path: folder.to_owned(),
            source,
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Binary, Crate, Program, TestBuild, TestRun, Workspace, module, test_build};
    use crate::error::Error;

    #[test]
    fn reads_the_workspace_and_sorts_its_crates_by_name() {
        let metadata = br#"{
            "packages": [
                {"name": "xtask", "manifest_path": "/w/xtask/Cargo.toml", "version": "0.0.0"},
                {"name": "alpha", "manifest_path": "/w/crates/alpha/Cargo.toml"}
            ],
            "workspace_root": "/w",
            "target_directory": "/w/target"
        }"#;
        assert_eq!(
            Workspace::from_metadata(metadata).unwrap(),
            Workspace {
                root: PathBuf::from("/w"),
                target: PathBuf::from("/w/target"),
                crates: vec![
                    Crate {
                        name: "alpha".to_owned(),
                        dir: PathBuf::from("/w/crates/alpha"),
                    },
                    Crate {
                        name: "xtask".to_owned(),
                        dir: PathBuf::from("/w/xtask"),
                    },
                ],
            }
        );
    }

    #[test]
    fn rejects_metadata_that_is_not_json() {
        assert_eq!(
            Workspace::from_metadata(b"error").unwrap_err().to_string(),
            "unexpected output from `cargo metadata`: expected a value at byte 0"
        );
    }

    #[test]
    fn rejects_metadata_without_the_workspace_fields() {
        let metadata = br#"{"packages": [], "workspace_root": "/w"}"#;
        assert_eq!(
            Workspace::from_metadata(metadata).unwrap_err().to_string(),
            "unexpected output from `cargo metadata`: \
             no `workspace_root`, `target_directory`, or `packages`"
        );
    }

    #[test]
    fn rejects_a_package_without_a_name() {
        let metadata = br#"{
            "packages": [{"manifest_path": "/w/Cargo.toml"}],
            "workspace_root": "/w",
            "target_directory": "/w/target"
        }"#;
        assert_eq!(
            Workspace::from_metadata(metadata).unwrap_err().to_string(),
            "unexpected output from `cargo metadata`: \
             a package without a `name`, or a `manifest_path` in a folder"
        );
    }

    #[test]
    fn rejects_a_manifest_path_with_no_folder() {
        let metadata = br#"{
            "packages": [{"name": "alpha", "manifest_path": "/"}],
            "workspace_root": "/w",
            "target_directory": "/w/target"
        }"#;
        assert_eq!(
            Workspace::from_metadata(metadata).unwrap_err().to_string(),
            "unexpected output from `cargo metadata`: \
             a package without a `name`, or a `manifest_path` in a folder"
        );
    }

    #[test]
    fn collects_each_program_that_cargo_built() {
        let messages =
            br#"{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":null}
{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":"/w/target/alpha-1"}
{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/w/target/xtask"}
{"reason":"build-script-executed","executable":"/w/target/not-an-artifact"}

{"reason":"build-finished","success":true}
"#;
        let run = TestRun::from_messages(
            messages,
            PathBuf::from("/w/profiles"),
            PathBuf::from("/w/coverage.profdata"),
        )
        .unwrap();
        assert_eq!(
            run,
            TestRun {
                objects: vec![
                    PathBuf::from("/w/target/alpha-1"),
                    PathBuf::from("/w/target/xtask"),
                ],
                profiles: PathBuf::from("/w/profiles"),
                profile: PathBuf::from("/w/coverage.profdata"),
            }
        );
    }

    #[test]
    fn rejects_a_message_that_is_not_json() {
        let messages = b"{\"reason\":\"build-finished\"}\nwarning: not JSON\n";
        let result = TestRun::from_messages(messages, PathBuf::new(), PathBuf::new());
        assert_eq!(
            result.unwrap_err().to_string(),
            "unexpected output from `cargo test --no-run`: expected a value at byte 0"
        );
    }

    #[test]
    fn collects_each_test_program_with_its_crate_and_each_binary() {
        let messages = br#"{"reason":"compiler-artifact","target":{"name":"alpha","kind":["lib"]},"profile":{"test":true},"manifest_path":"/w/alpha/Cargo.toml","executable":"/w/target/alpha-1"}
{"reason":"compiler-artifact","target":{"name":"alpha","kind":["lib"]},"profile":{"test":false},"manifest_path":"/w/alpha/Cargo.toml","executable":null}
{"reason":"compiler-artifact","target":{"name":"tool","kind":["bin"]},"profile":{"test":false},"manifest_path":"/w/tool/Cargo.toml","executable":"/w/target/tool"}
{"reason":"compiler-artifact","target":{"name":"tool","kind":["bin"]},"profile":{"test":true},"manifest_path":"/w/tool/Cargo.toml","executable":"/w/target/tool-3"}
{"reason":"compiler-artifact","target":{"name":"demo","kind":["example"]},"profile":{"test":false},"manifest_path":"/w/alpha/Cargo.toml","executable":"/w/target/demo"}
{"reason":"compiler-artifact","target":{"kind":["bin"]},"profile":{"test":false},"manifest_path":"/w/tool/Cargo.toml","executable":"/w/target/nameless"}
{"reason":"compiler-artifact","profile":{"test":false},"manifest_path":"/w/tool/Cargo.toml","executable":"/w/target/targetless"}
{"reason":"compiler-artifact","target":{"name":"pick","kind":["test"]},"profile":{"test":true},"manifest_path":"/w/alpha/Cargo.toml","executable":"/w/target/pick-2"}
{"reason":"build-finished","success":true}
"#;
        assert_eq!(
            test_build(messages).unwrap(),
            TestBuild {
                programs: vec![
                    Program {
                        name: "alpha".to_owned(),
                        dir: PathBuf::from("/w/alpha"),
                        executable: PathBuf::from("/w/target/alpha-1"),
                    },
                    Program {
                        name: "tool".to_owned(),
                        dir: PathBuf::from("/w/tool"),
                        executable: PathBuf::from("/w/target/tool-3"),
                    },
                    Program {
                        name: "pick".to_owned(),
                        dir: PathBuf::from("/w/alpha"),
                        executable: PathBuf::from("/w/target/pick-2"),
                    },
                ],
                binaries: vec![Binary {
                    name: "tool".to_owned(),
                    executable: PathBuf::from("/w/target/tool"),
                }],
            }
        );
    }

    #[test]
    fn leaves_out_a_test_program_without_an_executable_a_target_name_or_a_manifest_folder() {
        let messages = br#"{"reason":"compiler-artifact","target":{},"profile":{"test":true},"manifest_path":"/w/a/Cargo.toml","executable":"/w/target/a"}
{"reason":"compiler-artifact","profile":{"test":true},"manifest_path":"/w/b/Cargo.toml","executable":"/w/target/b"}
{"reason":"compiler-artifact","target":{"name":"c"},"profile":{"test":true},"executable":"/w/target/c"}
{"reason":"compiler-artifact","target":{"name":"d"},"profile":{"test":true},"manifest_path":"/","executable":"/w/target/d"}
{"reason":"compiler-artifact","target":{"name":5},"profile":{"test":true},"manifest_path":"/w/e/Cargo.toml","executable":"/w/target/e"}
{"reason":"compiler-artifact","target":{"name":"f"},"profile":{"test":true},"manifest_path":"/w/f/Cargo.toml","executable":null}
"#;
        assert!(matches!(test_build(messages), Err(Error::NoTests)));
    }

    #[test]
    fn rejects_test_programs_messages_that_are_not_json() {
        assert_eq!(
            test_build(b"not JSON\n").unwrap_err().to_string(),
            "unexpected output from `cargo test --no-run`: expected a value at byte 0"
        );
    }

    #[test]
    fn finds_the_module_among_the_artifacts() {
        let messages = br#"{"reason":"compiler-artifact","target":{"name":"lunaferra"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"lunaferra-webtest"},"executable":"/w/target/lunaferra-webtest.wasm"}
"#;
        assert_eq!(
            module(messages).unwrap(),
            PathBuf::from("/w/target/lunaferra-webtest.wasm")
        );
    }

    #[test]
    fn fails_when_no_artifact_is_a_module() {
        let messages =
            br#"{"reason":"compiler-artifact","executable":"/w/target/lunaferra-webtest"}
"#;
        assert_eq!(
            module(messages).unwrap_err().to_string(),
            "unexpected output from `cargo build`: no `.wasm` module among the artifacts"
        );
        assert_eq!(
            module(b"{\n").unwrap_err().to_string(),
            "unexpected output from `cargo build`: expected a member name at byte 1"
        );
    }

    #[test]
    fn fails_when_cargo_built_no_program() {
        let messages = b"{\"reason\":\"build-finished\",\"success\":true}\n";
        let result = TestRun::from_messages(messages, PathBuf::new(), PathBuf::new());
        assert!(matches!(result, Err(Error::NoTests)));
    }
}
