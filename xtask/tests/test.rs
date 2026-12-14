//! Runs `cargo xtask test --target <triple>` for each kind of target, and checks what it reports.
//!
//! The native runs use the real Cargo on a small workspace that each test writes. The others use
//! stand-ins for Cargo, `adb`, `xcrun`, and the browser, so they run on any machine: one Rust
//! program, compiled once with `rustc`, that acts as the tool its file is named for. Each stand-in
//! appends the arguments it was given to the file that `FAKE_LOG` names.
//!
//! - **`cargo`** prints, for `metadata`, a workspace whose root is the current folder, or the
//!   folder `FAKE_WORKSPACE_ROOT` names; for `build` and `test --no-run`, the messages in the file
//!   that `FAKE_CARGO_MESSAGES` names. It fails with status 101 when `FAKE_CARGO_FAILS` names the
//!   command, and logs the linker that a `CARGO_TARGET_<TRIPLE>_LINKER` variable gives it.
//! - **`adb`** acts as a device whose folder `/data/local/tmp/lunaferra` is the folder that
//!   `FAKE_ADB_DEVICE` names. It copies what `push` sends there, runs the two shell lines that the
//!   task writes, with the variables that `env` sets there, and fails a `push` with status 1 when
//!   `FAKE_ADB_FAILS` is `push`.
//! - **`xcrun`** runs the program that `simctl spawn` names, with the variables that start with
//!   `SIMCTL_CHILD_` passed on without that prefix, as the simulator does.
//! - **A browser**, by any other name, logs whether its profile folder is empty, then follows the
//!   steps in the file that `FAKE_BROWSER_SCRIPT` names, one on each line: `get <path>`, which
//!   logs the answer's status, type, and length; `post <path> <body>`; and `exit <status>`. After
//!   the last step it waits, as a browser does, until the task stops it.
//!
//! The test programs that the stand-in for Cargo names are copies of a second program, which
//! passes when the file `script.txt` in its crate's folder reads `pass`, as it finds the folder
//! both through `CARGO_MANIFEST_DIR` and as the folder it runs in. When `CARGO_TARGET_TMPDIR` is
//! set, it writes a file in that folder, and when `CARGO_BIN_EXE_fake-tool` is set, it reads the
//! file that names, the binary that the stand-in for Cargo names.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// The source of the stand-ins.
const FAKE: &str = r##"
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::thread;
use std::time::Duration;

const ROOT: &str = "/data/local/tmp/lunaferra";

fn log(line: &str) {
    let path = env::var_os("FAKE_LOG").expect("FAKE_LOG is set");
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    writeln!(file, "{line}").unwrap();
}

fn main() {
    let exe = env::current_exe().unwrap();
    let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
    let args: Vec<String> = env::args().skip(1).collect();
    match name.as_str() {
        "cargo" => cargo(&args),
        "adb" => adb(&args),
        "xcrun" => xcrun(&args),
        _ => browser(&name, &args),
    }
}

fn cargo(args: &[String]) {
    let mut line = format!("cargo {}", args.join(" "));
    for (key, value) in env::vars() {
        if key.starts_with("CARGO_TARGET_") && key.ends_with("_LINKER") {
            line.push_str(&format!(" with {key}={value}"));
        }
    }
    log(&line);
    let command = args[0].as_str();
    if env::var("FAKE_CARGO_FAILS").is_ok_and(|fails| fails == command) {
        process::exit(101);
    }
    match command {
        "metadata" => {
            let root = env::var_os("FAKE_WORKSPACE_ROOT")
                .map_or_else(|| env::current_dir().unwrap(), PathBuf::from);
            let target = root.join("target");
            println!(
                r#"{{"packages": [], "workspace_root": {:?}, "target_directory": {:?}}}"#,
                root.display().to_string(),
                target.display().to_string()
            );
        }
        "build" | "test" => {
            let messages = env::var_os("FAKE_CARGO_MESSAGES").unwrap();
            print!("{}", fs::read_to_string(messages).unwrap());
        }
        _ => process::exit(2),
    }
}

fn device(remote: &str) -> PathBuf {
    let rest = remote.strip_prefix(ROOT).expect("a path under the device's root");
    PathBuf::from(env::var_os("FAKE_ADB_DEVICE").unwrap()).join(rest.trim_start_matches('/'))
}

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        fs::copy(from, to).unwrap();
    }
}

fn adb(args: &[String]) {
    log(&format!("adb {}", args.join(" ")));
    match args {
        [push, local, remote] if push == "push" => {
            if env::var("FAKE_ADB_FAILS").is_ok_and(|fails| fails == "push") {
                process::exit(1);
            }
            let local = Path::new(local);
            copy(local, &device(remote).join(local.file_name().unwrap()));
        }
        [shell, line] if shell == "shell" => {
            if let Some(rest) = line.strip_prefix("rm -rf ") {
                let (gone, made) = rest.split_once(" && mkdir -p ").unwrap();
                if device(gone).exists() {
                    fs::remove_dir_all(device(gone)).unwrap();
                }
                for folder in made.split(' ') {
                    fs::create_dir_all(device(folder)).unwrap();
                }
                return;
            }
            // `cd '<dir>' && env '<name>=<value>' ... '<program>'`
            let parts: Vec<&str> = line.split('\'').collect();
            let ["cd ", dir, " && env ", ref words @ .., program, ""] = parts[..] else {
                process::exit(2);
            };
            let mut command = Command::new(device(program));
            command.current_dir(device(dir));
            for pair in words.chunks(2) {
                let [variable, " "] = pair else { process::exit(2) };
                let (name, value) = variable.split_once('=').unwrap();
                let value = if value.starts_with(ROOT) { device(value) } else { PathBuf::from(value) };
                command.env(name, value);
            }
            let status = command.status().unwrap();
            process::exit(status.code().unwrap_or(1));
        }
        _ => process::exit(2),
    }
}

fn xcrun(args: &[String]) {
    let [simctl, spawn, device, program] = args else {
        process::exit(2);
    };
    assert_eq!((simctl.as_str(), spawn.as_str()), ("simctl", "spawn"));
    let name = Path::new(program).file_name().unwrap().to_string_lossy();
    log(&format!("xcrun simctl spawn {device} {name}"));
    let mut command = Command::new(program);
    for (key, value) in env::vars_os() {
        if let Some(key) = key.to_str().and_then(|key| key.strip_prefix("SIMCTL_CHILD_")) {
            command.env(key, value);
        }
    }
    let status = command.status().unwrap();
    process::exit(status.code().unwrap_or(1));
}

fn browser(name: &str, args: &[String]) {
    let url = args.last().unwrap();
    log(&format!("{name} {}", args[..args.len() - 1].join(" ")));
    let profile = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--user-data-dir="))
        .map(PathBuf::from)
        .or_else(|| {
            let at = args.iter().position(|arg| arg == "--profile")?;
            Some(PathBuf::from(&args[at + 1]))
        })
        .unwrap();
    log(&format!("profile holds {} files", fs::read_dir(&profile).unwrap().count()));
    let address = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let script = fs::read_to_string(env::var_os("FAKE_BROWSER_SCRIPT").unwrap()).unwrap();
    for step in script.lines() {
        let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
        match verb {
            "get" => {
                let answer = request(address, "GET", rest, "");
                log(&format!("GET {rest}: {answer}"));
            }
            "post" => {
                let (path, body) = rest.split_once(' ').unwrap_or((rest, ""));
                request(address, "POST", path, body);
            }
            "exit" => process::exit(rest.parse().unwrap()),
            _ => panic!("unknown step `{step}`"),
        }
    }
    thread::sleep(Duration::from_secs(600));
}

fn request(address: &str, method: &str, path: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|window| window == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&response[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().to_owned();
    let content_type = lines
        .find_map(|line| line.strip_prefix("Content-Type: "))
        .unwrap_or_default()
        .to_owned();
    format!("{status}; {content_type}; {} bytes", response.len() - end - 4)
}
"##;

/// The source of the test programs.
const CHECK: &str = r#"
use std::env;
use std::fs;
use std::path::Path;
use std::process;

fn main() {
    let dir = env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set");
    let through_variable = fs::read_to_string(Path::new(&dir).join("script.txt")).unwrap();
    let in_folder = fs::read_to_string("script.txt").unwrap();
    println!("read {}", through_variable.trim_end());
    if let Some(tmp) = env::var_os("CARGO_TARGET_TMPDIR") {
        fs::write(Path::new(&tmp).join("check.txt"), "written\n").unwrap();
        println!("wrote check.txt in the folder for tests' files");
    }
    if let Some(tool) = env::var_os("CARGO_BIN_EXE_fake-tool") {
        println!("found {}", fs::read_to_string(tool).unwrap().trim_end());
    }
    if through_variable != "pass\n" || in_folder != through_variable {
        process::exit(1);
    }
}
"#;

/// The folder of the NDK's tools for the host, as the task looks for it.
#[cfg(target_os = "macos")]
const NDK_HOST: &str = "darwin-x86_64";
#[cfg(windows)]
const NDK_HOST: &str = "windows-x86_64";
#[cfg(not(any(target_os = "macos", windows)))]
const NDK_HOST: &str = "linux-x86_64";

/// The name of the NDK's `clang` for x86-64 Android at API level 21.
#[cfg(windows)]
const CLANG: &str = "x86_64-linux-android21-clang.cmd";
#[cfg(not(windows))]
const CLANG: &str = "x86_64-linux-android21-clang";

/// The page that the task serves.
const PAGE: &str = include_str!("../webtest/page.html");

/// Compiles `source` with `rustc` into a program named `name`, once for all the tests.
fn compile(cell: &'static OnceLock<PathBuf>, name: &str, source: &str) -> &'static Path {
    cell.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("test")
            .join("programs");
        fs::create_dir_all(&dir).expect("the programs' folder can be made");
        let file = dir.join(format!("{name}.rs"));
        fs::write(&file, source).expect("the source can be written");
        let program = dir.join(exe(name));
        let status = Command::new("rustc")
            .args(["--edition", "2024", "-o"])
            .arg(&program)
            .arg(&file)
            .status()
            .expect("`rustc` runs");
        assert!(status.success(), "`{name}` compiles");
        program
    })
}

fn fake() -> &'static Path {
    static FAKE_PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    compile(&FAKE_PROGRAM, "fake", FAKE)
}

fn check() -> &'static Path {
    static CHECK_PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    compile(&CHECK_PROGRAM, "check", CHECK)
}

/// `name` as a program's file name on this system.
fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

/// Makes `link` a hard link to the program `program`, unless it exists. A link, unlike a copy,
/// never opens the program for writing, which a process that another test starts at the same
/// moment could inherit, so that running the program would fail as busy.
fn link(program: &Path, link: &Path) {
    if !link.exists() {
        fs::hard_link(program, link).expect("the program can be linked");
    }
}

/// `path` as a JSON string.
fn json(path: &Path) -> String {
    format!("{:?}", path.display().to_string())
}

/// A test's folder: a workspace, the stand-ins, and the files they read and write.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    /// Makes the folder of the test `name`, with a workspace in `workspace/` that holds two crates,
    /// `crates/good` and `crates/bad`, each with the `script.txt` its name says, a hidden folder,
    /// and a target folder.
    fn new(name: &str) -> Scratch {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("test")
            .join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).expect("the folder of an earlier run can be removed");
        }
        let scratch = Scratch { dir };
        for (path, text) in [
            ("workspace/Cargo.toml", "[workspace]\n"),
            ("workspace/crates/good/script.txt", "pass\n"),
            ("workspace/crates/bad/script.txt", "fail\n"),
            ("workspace/.git/HEAD", "ref: refs/heads/main\n"),
            ("workspace/target/stale", "built before\n"),
        ] {
            scratch.write(path, text);
        }
        fs::create_dir_all(scratch.path("bin")).expect("the stand-ins' folder can be made");
        scratch
    }

    /// The path `path`, whose parts are separated by `/`, in this test's folder, joined part by
    /// part, so that each separator is the target's own, as in the paths the task builds.
    fn path(&self, path: &str) -> PathBuf {
        path.split('/')
            .fold(self.dir.clone(), |dir, part| dir.join(part))
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().expect("a file is in a folder"))
            .expect("the file's folder can be made");
        fs::write(path, text).expect("the file can be written");
    }

    /// Links the stand-in into `bin/` as `name`, and returns its path.
    fn tool(&self, name: &str) -> PathBuf {
        let path = self.path("bin").join(exe(name));
        link(fake(), &path);
        path
    }

    /// Writes the messages of a build that made a test program for each crate in `crates`, a copy
    /// of the test program named after the crate, and the binary `fake-tool`, a text file.
    fn programs(&self, crates: &[&str]) {
        fs::create_dir_all(self.path("build")).expect("the programs' folder can be made");
        self.write("build/fake-tool", "the fake tool\n");
        let mut messages = format!(
            "{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"fake-tool\",\
             \"kind\":[\"bin\"]}},\"profile\":{{\"test\":false}},\"manifest_path\":{},\
             \"executable\":{}}}\n",
            json(&self.path("workspace/crates/tool/Cargo.toml")),
            json(&self.path("build/fake-tool"))
        );
        for name in crates {
            let program = self.path("build").join(exe(&format!("{name}-0123abcd")));
            link(check(), &program);
            let manifest = self.path(&format!("workspace/crates/{name}/Cargo.toml"));
            messages.push_str(&format!(
                "{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"{name}\"}},\
                 \"profile\":{{\"test\":true}},\"manifest_path\":{},\"executable\":{}}}\n",
                json(&manifest),
                json(&program)
            ));
        }
        self.write("messages.json", &messages);
    }

    /// A `cargo xtask test --target <triple>` command, run in the workspace with the stand-in for
    /// Cargo, the `PATH` set to `bin/`, and none of the variables that the task reads set.
    fn xtask(&self, triple: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
        command
            .args(["test", "--target", triple])
            .current_dir(self.path("workspace"))
            .env("CARGO", self.tool("cargo"))
            .env("PATH", self.path("bin"))
            .env("FAKE_LOG", self.path("log.txt"))
            .env("FAKE_CARGO_MESSAGES", self.path("messages.json"))
            .env("FAKE_ADB_DEVICE", self.path("device"))
            .env("FAKE_BROWSER_SCRIPT", self.path("browser.txt"));
        for name in [
            "ANDROID_HOME",
            "ANDROID_NDK_HOME",
            "LUNAFERRA_BROWSER",
            "LUNAFERRA_IOS_SIMULATOR",
            "FAKE_CARGO_FAILS",
            "FAKE_ADB_FAILS",
            "FAKE_WORKSPACE_ROOT",
            "CARGO_TARGET_TMPDIR",
            "CARGO_BIN_EXE_fake-tool",
        ] {
            command.env_remove(name);
        }
        command
    }

    /// Makes an Android SDK in `sdk/`, with the stand-in for `adb` and an NDK with a `clang`, and
    /// returns the path of that `clang`.
    fn sdk(&self) -> PathBuf {
        let tools = self.path("sdk/platform-tools");
        fs::create_dir_all(&tools).expect("the SDK's tools folder can be made");
        link(fake(), &tools.join(exe("adb")));
        let clang = self
            .path("sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt")
            .join(NDK_HOST)
            .join("bin")
            .join(CLANG);
        fs::create_dir_all(clang.parent().expect("`clang` is in a folder"))
            .expect("the NDK's folder can be made");
        fs::write(&clang, "").expect("the NDK's `clang` can be written");
        clang
    }

    /// The lines that the stand-ins logged, with this test's folder written as `<scratch>`.
    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.path("log.txt")).unwrap_or_default();
        let dir = self.dir.display().to_string();
        log.lines()
            .map(|line| line.replace(&dir, "<scratch>"))
            .collect()
    }
}

fn run(command: &mut Command) -> Output {
    command.output().expect("`cargo xtask` runs")
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("the report is UTF-8")
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).expect("the errors are UTF-8")
}

/// The error that starting the program at `path` gives, which names no program that exists.
fn not_found(path: &Path) -> std::io::Error {
    Command::new(path)
        .output()
        .expect_err("the program doesn't exist")
}

/// The error that starting the program `name` gives when no folder of `path`, the search path,
/// holds it, as when the task starts it by its name. Windows gives an error of its own for that,
/// rather than the one for a path that names no program.
fn not_on_path(name: &str, path: &Path) -> std::io::Error {
    Command::new(name)
        .env("PATH", path)
        .output()
        .expect_err("no folder of the path holds the program")
}

/// The path `path`, whose parts are separated by `/`, in this test's folder written as
/// `<scratch>`, as [`Scratch::log`] writes it.
fn in_scratch(path: &str) -> PathBuf {
    path.split('/')
        .fold(PathBuf::from("<scratch>"), |dir, part| dir.join(part))
}

/// The status that Cargo exits with when it fails, and the stand-in for a browser that exits with
/// status 3, as Rust prints them.
#[cfg(not(windows))]
const STATUS_101: &str = "exit status: 101";
#[cfg(windows)]
const STATUS_101: &str = "exit code: 101";
#[cfg(not(windows))]
const STATUS_3: &str = "exit status: 3";
#[cfg(windows)]
const STATUS_3: &str = "exit code: 3";

#[test]
fn rejects_a_target_it_does_not_know() {
    let scratch = Scratch::new("unknown-target");
    let output = run(&mut scratch.xtask("wasm32-wasip1"));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).starts_with(
        "error: `wasm32-wasip1` isn't a target of `cargo xtask test`: name one of \
         x86_64-unknown-linux-gnu, "
    ));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(scratch.log(), Vec::<String>::new());
}

/// The target of this machine, as `rustc -vV` reports it.
fn host() -> String {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .expect("`rustc` runs");
    let text = String::from_utf8(output.stdout).expect("`rustc` prints UTF-8");
    text.lines()
        .find_map(|line| line.strip_prefix("host: "))
        .expect("`rustc -vV` names the host")
        .to_owned()
}

/// Writes a workspace of one crate whose test passes when its `script.txt` holds `script`, with a
/// second test program that Cargo runs after it and that always passes, and returns a command that
/// tests it natively with the real Cargo.
fn native(name: &str, script: &str) -> (Scratch, Command) {
    let scratch = Scratch::new(name);
    for (path, text) in [
        (
            "native/Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"alpha\"]\n",
        ),
        (
            "native/Cargo.lock",
            "# This file is automatically @generated by Cargo.\n\
             # It is not intended for manual editing.\n\
             version = 4\n\n[[package]]\nname = \"alpha\"\nversion = \"0.0.0\"\n",
        ),
        (
            "native/alpha/Cargo.toml",
            "[package]\nname = \"alpha\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        ),
        (
            "native/alpha/src/lib.rs",
            "//! A crate whose test checks the script beside it.

#[test]
fn passes_when_the_script_passes() {
    let script = std::fs::read_to_string(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/script.txt\"));
    assert_eq!(script.unwrap(), \"pass\\n\");
}
",
        ),
        ("native/alpha/script.txt", script),
        (
            "native/alpha/tests/after.rs",
            "//! A test program that Cargo runs after the crate's own tests.

#[test]
fn runs_after_the_crate_s_own_tests() {}
",
        ),
    ] {
        scratch.write(path, text);
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .args(["test", "--target", &host()])
        .current_dir(scratch.path("native"))
        .env("CARGO_TARGET_DIR", scratch.path("native/target"))
        // A coverage run sets these for its own build, which the small workspace isn't part of.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    (scratch, command)
}

#[test]
fn passes_natively_when_the_tests_pass() {
    let (_scratch, mut command) = native("native-pass", "pass\n");
    let output = run(&mut command);
    assert_eq!(
        stdout(&output),
        format!("{}: `cargo test` passed\n", host())
    );
    assert!(stderr(&output).contains("test passes_when_the_script_passes ... ok"));
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn fails_natively_when_a_script_fails() {
    let (_scratch, mut command) = native("native-fail", "fail\n");
    let output = run(&mut command);
    assert_eq!(
        stdout(&output),
        format!("{}: `cargo test` failed\n", host())
    );
    assert!(stderr(&output).contains("test passes_when_the_script_passes ... FAILED"));
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn runs_each_test_program_natively_after_one_fails() {
    let (_scratch, mut command) = native("native-every", "fail\n");
    let output = run(&mut command);
    assert!(stderr(&output).contains("test passes_when_the_script_passes ... FAILED"));
    assert!(stderr(&output).contains("test runs_after_the_crate_s_own_tests ... ok"));
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_natively_when_cargo_cannot_start() {
    let scratch = Scratch::new("native-no-cargo");
    let cargo = scratch.path(&exe("no-cargo"));
    let output = run(scratch
        .xtask("x86_64-unknown-linux-gnu")
        .env("CARGO", &cargo));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "error: couldn't start `cargo test`: {}\n",
            not_found(&cargo)
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

/// What the task asks of the stand-in for Cargo to build the test programs for `triple`.
fn device_build(triple: &str) -> String {
    format!(
        "cargo test --workspace --exclude lunaferra-cli --exclude lunaferra-dap --exclude \
         lunaferra-lsp --exclude lunaferra-webtest --exclude xtask --no-run --locked --target \
         {triple} --message-format=json-render-diagnostics"
    )
}

/// What the stand-in for `adb` logs as the task readies the device for the programs in
/// `programs` and the binary `fake-tool`, which were built in `<scratch>/build`.
fn adb_prepare(programs: &[&str]) -> Vec<String> {
    let mut lines = vec![
        "adb shell rm -rf /data/local/tmp/lunaferra && mkdir -p /data/local/tmp/lunaferra/bin \
         /data/local/tmp/lunaferra/tmp"
            .to_owned(),
    ];
    for entry in ["Cargo.toml", "crates"] {
        lines.push(format!(
            "adb push {} /data/local/tmp/lunaferra/",
            in_scratch("workspace").join(entry).display()
        ));
    }
    for program in programs {
        lines.push(format!(
            "adb push {} /data/local/tmp/lunaferra/bin/",
            in_scratch("build").join(exe(program)).display()
        ));
    }
    lines.push(format!(
        "adb push {} /data/local/tmp/lunaferra/bin/",
        in_scratch("build/fake-tool").display()
    ));
    lines
}

/// What the stand-in for `adb` logs as the task runs `program`, the test program of `name`.
fn adb_run(name: &str, program: &str) -> String {
    let dir = format!("/data/local/tmp/lunaferra/crates/{name}");
    format!(
        "adb shell cd '{dir}' && env 'CARGO_MANIFEST_DIR={dir}' \
         'CARGO_TARGET_TMPDIR=/data/local/tmp/lunaferra/tmp' \
         'CARGO_BIN_EXE_fake-tool=/data/local/tmp/lunaferra/bin/fake-tool' \
         '/data/local/tmp/lunaferra/bin/{}'",
        exe(program)
    )
}

#[test]
fn runs_each_test_program_on_the_android_device() {
    let scratch = Scratch::new("android");
    let clang = scratch.sdk();
    scratch.programs(&["good", "bad"]);
    let output = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk")));
    assert_eq!(
        stdout(&output),
        "pass good in crates/good\nfail bad in crates/bad\n\
         x86_64-linux-android: 1 passed, 1 failed\n"
    );
    assert!(stderr(&output).contains(
        "read pass\nwrote check.txt in the folder for tests' files\nfound the fake tool\n\
         read fail\nwrote check.txt in the folder for tests' files\nfound the fake tool\n"
    ));
    assert_eq!(output.status.code(), Some(1));
    let mut expected = vec![
        "cargo metadata --format-version 1 --no-deps --locked".to_owned(),
        format!(
            "{} with CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER={}",
            device_build("x86_64-linux-android"),
            clang
                .display()
                .to_string()
                .replace(&scratch.dir.display().to_string(), "<scratch>")
        ),
    ];
    expected.extend(adb_prepare(&["good-0123abcd", "bad-0123abcd"]));
    expected.push(adb_run("good", "good-0123abcd"));
    expected.push(adb_run("bad", "bad-0123abcd"));
    assert_eq!(scratch.log(), expected);
    let device = scratch.path("device");
    assert!(device.join("Cargo.toml").is_file());
    assert!(device.join("crates/good/script.txt").is_file());
    assert!(device.join("bin").join(exe("good-0123abcd")).is_file());
    assert!(device.join("bin/fake-tool").is_file());
    assert_eq!(
        fs::read_to_string(device.join("tmp/check.txt")).expect("the check wrote its file"),
        "written\n"
    );
    assert!(!device.join(".git").exists());
    assert!(!device.join("target").exists());
}

#[test]
fn passes_on_the_android_device_when_every_program_passes() {
    let scratch = Scratch::new("android-pass");
    scratch.sdk();
    scratch.programs(&["good"]);
    scratch.write("device/stale.txt", "from an earlier run\n");
    let output = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk"))
        .env("ANDROID_NDK_HOME", scratch.path("sdk/ndk/27.1.12297006")));
    assert_eq!(
        stdout(&output),
        "pass good in crates/good\nx86_64-linux-android: 1 passed, 0 failed\n"
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(!scratch.path("device/stale.txt").exists());
}

#[test]
fn fails_on_android_when_the_ndk_has_no_linker_for_the_target() {
    let scratch = Scratch::new("android-no-linker");
    let clang = scratch.sdk();
    let output = run(scratch
        .xtask("aarch64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk")));
    let expected = clang.with_file_name(CLANG.replace("x86_64", "aarch64"));
    assert_eq!(
        stderr(&output),
        format!(
            "error: `{}` doesn't exist: install the NDK with the Android SDK's `sdkmanager`, or \
             set `ANDROID_NDK_HOME` to its folder\n",
            expected.display()
        )
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(scratch.log(), Vec::<String>::new());
}

#[test]
fn fails_on_android_without_the_sdk() {
    let scratch = Scratch::new("android-no-sdk");
    let unset = run(&mut scratch.xtask("x86_64-linux-android"));
    let empty = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", ""));
    for output in [unset, empty] {
        assert_eq!(
            stderr(&output),
            "error: `ANDROID_HOME` isn't set: set it to the folder of the Android SDK\n"
        );
        assert_eq!(output.status.code(), Some(1));
    }
}

#[test]
fn fails_on_android_when_adb_cannot_start() {
    let scratch = Scratch::new("android-no-adb");
    scratch.sdk();
    scratch.programs(&["good"]);
    let adb = scratch.path("sdk/platform-tools").join(exe("adb"));
    fs::remove_file(&adb).expect("the stand-in can be removed");
    let output = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk")));
    assert_eq!(
        stderr(&output),
        format!("error: couldn't start `adb shell`: {}\n", not_found(&adb))
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_on_android_when_a_push_fails() {
    let scratch = Scratch::new("android-push-fails");
    scratch.sdk();
    scratch.programs(&["good"]);
    let output = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk"))
        .env("FAKE_ADB_FAILS", "push"));
    assert!(stderr(&output).starts_with("error: `adb push` failed: "));
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_on_android_when_the_workspace_cannot_be_read() {
    let scratch = Scratch::new("android-no-workspace");
    scratch.sdk();
    scratch.programs(&["good"]);
    let missing = scratch.path("missing");
    let output = run(scratch
        .xtask("x86_64-linux-android")
        .env("ANDROID_HOME", scratch.path("sdk"))
        .env("FAKE_WORKSPACE_ROOT", &missing));
    let source = fs::read_dir(&missing).expect_err("the folder doesn't exist");
    assert_eq!(
        stderr(&output),
        format!("error: couldn't read `{}`: {source}\n", missing.display())
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_on_a_device_when_cargo_fails() {
    let scratch = Scratch::new("device-cargo-fails");
    scratch.sdk();
    scratch.programs(&["good"]);
    for (fails, program) in [
        ("metadata", "cargo metadata"),
        ("test", "cargo test --no-run"),
    ] {
        let output = run(scratch
            .xtask("x86_64-linux-android")
            .env("ANDROID_HOME", scratch.path("sdk"))
            .env("FAKE_CARGO_FAILS", fails));
        assert_eq!(
            stderr(&output),
            format!("error: `{program}` failed: {STATUS_101}\n")
        );
        assert_eq!(output.status.code(), Some(1));
    }
}

#[test]
fn runs_each_test_program_in_the_ios_simulator() {
    let scratch = Scratch::new("ios");
    scratch.tool("xcrun");
    scratch.programs(&["good", "bad"]);
    let output = run(&mut scratch.xtask("aarch64-apple-ios"));
    assert_eq!(
        stdout(&output),
        "pass good in crates/good\nfail bad in crates/bad\n\
         aarch64-apple-ios: 1 passed, 1 failed\n"
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        scratch.log(),
        [
            "cargo metadata --format-version 1 --no-deps --locked".to_owned(),
            device_build("aarch64-apple-ios-sim"),
            format!("xcrun simctl spawn booted {}", exe("good-0123abcd")),
            format!("xcrun simctl spawn booted {}", exe("bad-0123abcd")),
        ]
    );
}

#[test]
fn runs_in_the_simulator_that_is_named() {
    let scratch = Scratch::new("ios-named");
    scratch.tool("xcrun");
    scratch.programs(&["good"]);
    let output = run(scratch
        .xtask("aarch64-apple-ios-sim")
        .env("LUNAFERRA_IOS_SIMULATOR", "iPhone 16"));
    assert_eq!(
        stdout(&output),
        "pass good in crates/good\naarch64-apple-ios-sim: 1 passed, 0 failed\n"
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        scratch.log().last().map(String::as_str),
        Some(format!("xcrun simctl spawn iPhone 16 {}", exe("good-0123abcd")).as_str())
    );
}

#[test]
fn fails_on_ios_when_xcrun_cannot_start() {
    let scratch = Scratch::new("ios-no-xcrun");
    scratch.programs(&["good"]);
    let output = run(&mut scratch.xtask("aarch64-apple-ios"));
    assert_eq!(
        stderr(&output),
        format!(
            "error: couldn't start `xcrun simctl spawn`: {}\n",
            not_on_path("xcrun", &scratch.path("bin"))
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

/// Readies the web run of the test `name`: the module the stand-in for Cargo builds, its
/// messages, and the browser's steps.
fn web(name: &str, steps: &[&str]) -> Scratch {
    let scratch = Scratch::new(name);
    let module = scratch.path("build/lunaferra-webtest.wasm");
    scratch.write("build/lunaferra-webtest.wasm", "\0asm module");
    scratch.write(
        "messages.json",
        &format!(
            "{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"lunaferra-webtest\"}},\
             \"executable\":{}}}\n",
            json(&module)
        ),
    );
    let mut script = steps.join("\n");
    script.push('\n');
    scratch.write("browser.txt", &script);
    scratch
}

/// The steps of a browser that loads the page and the module, as a browser does.
const LOAD: [&str; 3] = ["get /", "get /webtest.wasm", "get /favicon.ico"];

#[test]
fn reports_each_case_the_page_posts_and_passes() {
    let mut steps = LOAD.to_vec();
    steps.extend([
        "post /report run tests/conformance/hello.lua",
        "post /report pass tests/conformance/hello.lua",
        "post /report run tests/conformance/io.lua",
        "post /report skip tests/conformance/io.lua: it opens files",
        "post /done",
    ]);
    let scratch = web("web-pass", &steps);
    scratch.tool("chromium");
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(
        stdout(&output),
        "pass tests/conformance/hello.lua\nskip tests/conformance/io.lua: it opens files\n\
         wasm32-unknown-unknown: 1 passed, 0 failed, 1 skipped\n"
    );
    assert_eq!(output.status.code(), Some(0));
    let profile = in_scratch("workspace/target/webtest/profile");
    assert_eq!(
        scratch.log(),
        [
            "cargo metadata --format-version 1 --no-deps --locked".to_owned(),
            "cargo build --locked --release --package lunaferra-webtest --bin lunaferra-webtest \
             --target wasm32-unknown-unknown --message-format=json-render-diagnostics"
                .to_owned(),
            format!(
                "chromium --headless --disable-gpu --no-first-run --no-default-browser-check \
                 --user-data-dir={}",
                profile.display()
            ),
            "profile holds 0 files".to_owned(),
            format!(
                "GET /: HTTP/1.1 200 OK; text/html; charset=utf-8; {} bytes",
                PAGE.len()
            ),
            "GET /webtest.wasm: HTTP/1.1 200 OK; application/wasm; 11 bytes".to_owned(),
            "GET /favicon.ico: HTTP/1.1 404 Not Found; text/plain; charset=utf-8; 0 bytes"
                .to_owned(),
        ]
    );
    assert!(!scratch.path("workspace/target/webtest/profile").exists());
}

#[test]
fn finds_cargo_on_the_path_when_cargo_is_not_set() {
    let scratch = web(
        "web-cargo-on-path",
        &[
            "post /report run tests/conformance/hello.lua",
            "post /report pass tests/conformance/hello.lua",
            "post /done",
        ],
    );
    scratch.tool("chromium");
    let output = run(scratch.xtask("wasm32-unknown-unknown").env_remove("CARGO"));
    assert_eq!(
        stdout(&output),
        "pass tests/conformance/hello.lua\nwasm32-unknown-unknown: 1 passed, 0 failed, 0 skipped\n"
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        scratch.log().first().map(String::as_str),
        Some("cargo metadata --format-version 1 --no-deps --locked")
    );
}

#[test]
fn fails_when_a_script_fails_on_the_page() {
    let scratch = web(
        "web-fail",
        &[
            "get /",
            "post /report run tests/extensions/truth.lua",
            "post /report fail tests/extensions/truth.lua: line 3 differs\\nexpected: true\\n\
             printed: false",
            "post /report run tests/conformance/hello.lua",
            "post /report pass tests/conformance/hello.lua",
            "post /done",
        ],
    );
    let firefox = scratch.tool("firefox");
    scratch.write("workspace/target/webtest/profile/prefs.js", "stale\n");
    let output = run(scratch
        .xtask("wasm32-unknown-unknown")
        .env("LUNAFERRA_BROWSER", &firefox));
    assert_eq!(
        stdout(&output),
        "fail tests/extensions/truth.lua: line 3 differs\n    expected: true\n    printed: false\n\
         pass tests/conformance/hello.lua\n\
         wasm32-unknown-unknown: 1 passed, 1 failed, 0 skipped\n"
    );
    assert_eq!(output.status.code(), Some(1));
    let log = scratch.log();
    assert_eq!(
        log[2],
        format!(
            "firefox --headless --no-remote --profile {}",
            in_scratch("workspace/target/webtest/profile").display()
        )
    );
    assert_eq!(log[3], "profile holds 0 files");
}

#[test]
fn fails_when_the_module_traps() {
    let scratch = web(
        "web-trap",
        &[
            "post /report run tests/conformance/gc.lua",
            "post /trap RuntimeError: unreachable executed",
        ],
    );
    scratch.tool("google-chrome");
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(
        stdout(&output),
        "trap while checking tests/conformance/gc.lua: RuntimeError: unreachable executed\n\
         wasm32-unknown-unknown: 0 passed, 0 failed, 0 skipped\n"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_when_the_browser_exits_before_the_end() {
    let scratch = web("web-exit", &["get /", "exit 3"]);
    scratch.tool("chromium");
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!("error: the browser exited before the web tests finished: {STATUS_3}\n")
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!scratch.path("workspace/target/webtest/profile").exists());
}

#[test]
fn fails_without_a_browser() {
    let scratch = web("web-no-browser", &[]);
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(
        stderr(&output),
        "error: found no browser on the `PATH`: install Chromium, Google Chrome, Microsoft Edge, \
         or Firefox, or set `LUNAFERRA_BROWSER` to the browser's program\n"
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(scratch.log(), Vec::<String>::new());
}

#[test]
fn fails_when_the_browser_cannot_start() {
    let scratch = web("web-no-start", &[]);
    let missing = scratch.path("bin").join(exe("chromium"));
    let output = run(scratch
        .xtask("wasm32-unknown-unknown")
        .env("LUNAFERRA_BROWSER", &missing));
    assert_eq!(
        stderr(&output),
        format!(
            "error: couldn't start the browser `{}`: {}\n",
            missing.display(),
            not_found(&missing)
        )
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!scratch.path("workspace/target/webtest/profile").exists());
}

#[test]
fn fails_when_the_workspace_or_the_module_cannot_be_had() {
    let scratch = web("web-no-module", &[]);
    scratch.tool("chromium");
    for (fails, program) in [("metadata", "cargo metadata"), ("build", "cargo build")] {
        let output = run(scratch
            .xtask("wasm32-unknown-unknown")
            .env("FAKE_CARGO_FAILS", fails));
        assert_eq!(
            stderr(&output),
            format!("error: `{program}` failed: {STATUS_101}\n")
        );
        assert_eq!(output.status.code(), Some(1));
    }
    let module = scratch.path("build/lunaferra-webtest.wasm");
    fs::remove_file(&module).expect("the module can be removed");
    let source = fs::read(&module).expect_err("the module doesn't exist");
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(
        stderr(&output),
        format!("error: couldn't read `{}`: {source}\n", module.display())
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fails_when_the_profile_cannot_be_emptied() {
    let scratch = web("web-profile", &[]);
    scratch.tool("chromium");
    let profile = scratch.path("workspace/target/webtest/profile");
    scratch.write(
        "workspace/target/webtest/profile",
        "a file where the folder goes\n",
    );
    let source = fs::remove_dir_all(&profile).expect_err("a file isn't a folder");
    let output = run(&mut scratch.xtask("wasm32-unknown-unknown"));
    assert_eq!(
        stderr(&output),
        format!(
            "error: couldn't make an empty browser profile in `{}`: {source}\n",
            profile.display()
        )
    );
    assert_eq!(output.status.code(), Some(1));
}
