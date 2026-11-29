//! Runs `lunaferra parse` the way a user would, on real files, and checks what it prints and the
//! status it exits with: 0 for a valid file, 1 for one with a syntax error, and 2 for a file it
//! can't read. `tests/hostile_parse.rs` gives it hostile files.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// An empty folder of the test's own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("parse")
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

/// The error that reading the file at `path` to its end gives on this system.
fn read_error(path: &Path) -> std::io::Error {
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut Vec::new()))
        .expect_err("the file can't be read")
}

#[test]
fn exits_with_status_0_and_prints_nothing_for_a_valid_file() {
    let path = file("valid", "local x = 1\nprint(f\"x is {x}\")\n");
    let output = parse(&[], &path);
    assert_eq!(stdout(&output), "");
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn reads_every_conformance_script_with_status_0() {
    // The exit criteria of milestone M1: `lunaferra parse` reads every Lunaferra script in
    // `tests/conformance/`.
    let conformance = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance");
    let mut scripts: Vec<PathBuf> = fs::read_dir(&conformance)
        .expect("the folder can be read")
        .map(|entry| entry.expect("the entry can be read").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "lua"))
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 3, "{scripts:?}");
    for script in scripts {
        let output = parse(&[], &script);
        assert_eq!(stderr(&output), "", "{}", script.display());
        assert_eq!(output.status.code(), Some(0), "{}", script.display());
    }
}

#[test]
fn prints_each_diagnostic_and_exits_with_status_1_for_a_broken_file() {
    let path = file("broken", "x = = 1\ny = 0x\nif x ~= 1 then\n  y = 2\n");
    let output = parse(&[], &path);
    let name = path.display();
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "\
{name}:1:5: error[P0015]: unexpected symbol near '='
1 | x = = 1
  |     ^
{name}:2:5: error[P0001]: malformed number near '0x'
2 | y = 0x
  |     ^^
{name}:3:6: error[P0026]: '~=' is not an operator: use '!=' to test inequality
3 | if x ~= 1 then
  |      ^^
{name}:5:1: error[P0014]: 'end' expected (to close 'if' at line 3) near <eof>
5 | \n  | ^
"
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn prints_the_lossless_tree_with_tree() {
    let path = file("tree", "f(\"a\") -- call\n");
    let output = parse(&["--tree"], &path);
    assert_eq!(
        stdout(&output),
        "\
Chunk
  Block
    CallStat
      CallExpr
        NameExpr
          Name 0..1 \"f\"
        Args
          LeftParen 1..2 \"(\"
          ExprList
            LiteralExpr
              String 2..5 \"\\\"a\\\"\"
          RightParen 5..6 \")\"
            trailing Whitespace 6..7 \" \"
            trailing Comment 7..14 \"-- call\"
  Eof 15..15 \"\"
    leading LineBreak 14..15 \"\\n\"
"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn prints_the_tree_then_the_diagnostics_for_a_broken_file_with_tree() {
    let path = file("broken-tree", "x = = 1");
    let output = parse(&["--tree"], &path);
    assert_eq!(
        stdout(&output),
        "\
Chunk
  Block
    AssignStat
      ExprList
        NameExpr
          Name 0..1 \"x\"
            trailing Whitespace 1..2 \" \"
      Equal 2..3 \"=\"
        trailing Whitespace 3..4 \" \"
      ExprList
        Error
          Equal 4..5 \"=\"
            trailing Whitespace 5..6 \" \"
          Integer 6..7 \"1\"
  Eof 7..7 \"\"
"
    );
    assert_eq!(
        stderr(&output),
        format!(
            "{}:1:5: error[P0015]: unexpected symbol near '='\n1 | x = = 1\n  |     ^\n",
            path.display()
        )
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn exits_with_status_2_for_a_file_that_does_not_exist() {
    let path = folder("missing").join("missing.lua");
    let output = parse(&[], &path);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read '{}': {}\n",
            path.display(),
            read_error(&path)
        )
    );
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn exits_with_status_2_for_a_folder() {
    let path = folder("a-folder");
    let output = parse(&[], &path);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "lunaferra: cannot read '{}': {}\n",
            path.display(),
            read_error(&path)
        )
    );
    assert_eq!(output.status.code(), Some(2));
}
