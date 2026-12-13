//! Gives `lunaferra parse` hostile files, as the binary would meet them from someone else: files at
//! and past the size limit, a file that never ends, a name that isn't valid UTF-8, bytes that
//! would steer the terminal, and one long line with thousands of errors. Each test checks what the
//! binary prints and the status it exits with.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The longest file `lunaferra parse` reads: 16 MB, the default limit of `lunaferra-syntax`.
const LIMIT: usize = 16 * 1024 * 1024;

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("hostile-parse")
        .join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the folder of an earlier run can be removed");
    }
    fs::create_dir_all(&folder).expect("the test's folder can be made");
    folder
}

/// The file `name` in a folder of the test's own, holding `contents`.
fn file(name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
    let path = folder(name).join("source.lua");
    fs::write(&path, contents).expect("the file can be written");
    path
}

/// Runs `lunaferra parse` with `args` before `path`.
fn parse(args: &[&str], path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lunaferra"))
        .arg("parse")
        .args(args)
        .arg(path)
        .env_remove("RUST_BACKTRACE")
        .output()
        .expect("the binary runs")
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("the output is UTF-8")
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).expect("the errors are UTF-8")
}

#[test]
fn reads_a_file_of_exactly_16_mb() {
    let path = file("at-the-limit", vec![b' '; LIMIT]);
    let output = parse(&[], &path);
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn exits_with_status_2_for_a_file_one_byte_over_16_mb() {
    let path = file("past-the-limit", vec![b' '; LIMIT + 1]);
    let output = parse(&[], &path);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read '{}': the file is longer than the limit of 16777216 bytes\n",
            path.display()
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn stops_reading_a_file_that_never_ends() {
    let output = parse(&[], Path::new("/dev/zero"));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        "lunaferra: cannot read '/dev/zero': the file is longer than the limit of 16777216 bytes\n"
    );
    assert_eq!(output.status.code(), Some(2));
}

// The file systems of macOS refuse a name that isn't UTF-8 with `Illegal byte sequence`, so no
// file there can have one; the next test checks such a name on every Unix system.
#[cfg(all(unix, not(target_vendor = "apple")))]
#[test]
fn names_a_file_whose_name_is_not_utf8_with_the_replacement_character() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = folder("name-not-utf8").join(OsStr::from_bytes(b"caf\xe9.lua"));
    fs::write(&path, "x = = 1\n").expect("the file can be written");
    let output = parse(&[], &path);
    assert_eq!(
        stderr(&output),
        format!(
            "{}:1:5: error[P0015]: unexpected symbol near '='\n1 | x = = 1\n  |     ^\n",
            path.with_file_name("caf\u{fffd}.lua").display()
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn names_a_missing_file_whose_name_is_not_utf8_with_the_replacement_character() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = folder("missing-not-utf8").join(OsStr::from_bytes(b"caf\xe9.lua"));
    let error = fs::read(&path).expect_err("no file has the name");
    let output = parse(&[], &path);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read '{}': {error}\n",
            path.with_file_name("caf\u{fffd}.lua").display()
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn writes_no_terminal_control_sequence_from_the_file() {
    // `\x1b[2J` clears a terminal's screen.
    let path = file("control-sequence", b"x = = \"\x1b[2J\"\n");
    let output = parse(&["--tree"], &path);
    assert!(!output.stdout.contains(&0x1b), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("\n          String 6..12 \"\\\"\\u{1b}[2J\\\"\"\n"),
        "{}",
        stdout(&output)
    );
    assert_eq!(
        stderr(&output),
        format!(
            "{}:1:5: error[P0015]: unexpected symbol near '='\n\
             1 | x = = \"\\u{{1b}}[2J\"\n  \
               |     ^\n",
            path.display()
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn cuts_the_source_line_of_each_error_on_one_long_line() {
    // Each `break` outside a loop is an error of its own, so a file of one 120 KB line gives
    // 20,000 errors. Each shows at most 100 bytes of the line, so the text takes a few MB instead
    // of the 2.4 GB that 20,000 copies of the line would take.
    let source = "break ".repeat(20_000);
    let path = file("one-long-line", &source);
    let output = parse(&[], &path);
    let errors = stderr(&output);
    assert_eq!(
        errors.matches("error[P0020]: break outside loop").count(),
        20_000
    );
    for line in errors.lines().filter(|line| line.starts_with("1 | ")) {
        assert!(line.len() <= "1 | ".len() + 106, "{line}");
    }
    // The 1,001st `break` starts at byte 6,000: the text shows the 40 bytes before it and the 60
    // from it on.
    let shown = &source[5_960..6_060];
    let spaces = " ".repeat(40);
    assert!(
        errors.contains(&format!(
            "{}:1:6001: error[P0020]: break outside loop near 'break'\n\
             1 | ...{shown}...\n  \
               |    {spaces}^^^^^\n",
            path.display()
        )),
        "{}",
        &errors[..2_000]
    );
    // An error's text is its name and at most 221 bytes: 57 for the rest of its first line, with
    // a column of six digits, 111 for the source line, and 53 for the carets.
    let name = path.display().to_string();
    assert!(
        errors.len() <= 20_000 * (name.len() + 221),
        "{}",
        errors.len()
    );
    assert_eq!(output.status.code(), Some(1));
}
