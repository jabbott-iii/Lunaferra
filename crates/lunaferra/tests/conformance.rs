//! The conformance runner: runs every script in `tests/conformance/` and `tests/extensions/`
//! through the embedding API and compares what it prints with its expected output, byte for byte,
//! as `docs/04-quality.md` describes (ADR-0055: every script runs through the embedding API with
//! the real base library).
//!
//! A conformance script, `tests/conformance/<name>.lua`, pairs with its twin in plain Lua 5.5,
//! `tests/conformance/reference/<name>.lua`, and expects `reference/<name>.out`, what PUC-Rio
//! Lua 5.5.1 printed for the twin. An extension script, `tests/extensions/**/<name>.lua`, expects
//! `<name>.out` beside it, written from the specs. A script without its expected output, a twin
//! without a script, and an output without a script each fail the runner.
//!
//! Each script runs twice, each time in a fresh state with hash seed 0, `Libraries::ALL`, every
//! file of an empty folder of its own under `FileAccess::ReadWrite`, and `package`'s loader
//! `FileAccess::ReadOnly` of the script's folder,
//! under the chunk name `@` and its file name alone, as `lua` names a script it runs from the
//! script's folder. A script names the files it makes by names alone, which reach that folder here
//! and the twin's own folder under `lua`, and removes them before it ends. The modules it requires
//! are in a folder named after it beside it, and the twin's copies in one beside the twin, so
//! `./require/counter.lua` names the same module under both. After the script ends, the state is
//! dropped, so the finalizers that run then print too.
//! A warning goes into the output as `lua -W` writes one to standard error: `Lua warning: `, the
//! warning, and a line feed. Warnings start on, a warning of `@off` or `@on` turns them off or on,
//! and any other that starts with `@` is ignored.
//!
//! Both runs must print the expected bytes, hold no memory address, and give the same collection
//! log. A conformance script's log must also match the one stored in `tests/conformance/logs/`, one
//! line for each collection, as [`Collection`] writes it. Running the runner with
//! `LUNAFERRA_RECORD_LOGS=1` writes the stored logs again instead; read the difference before
//! committing them.
//!
//! A run has no input source, so `io.stdin` is at its end at once, as `cargo xtask record` gives
//! each twin an empty standard input. What a script writes to `io.stderr` goes nowhere here, and
//! to the terminal under `lua`, so a script writes nothing there. The clock is the standard
//! library's, whose zone is UTC, as `cargo xtask record` runs each twin with `TZ=UTC` (ADR-0068).
//! The pass with the JIT forced on comes with the JIT (M5).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use lunaferra::{Collection, FileAccess, Libraries, Limits, Lua, Options};

/// A script and the files the runner compares its run with.
#[derive(Debug, PartialEq, Eq)]
struct Case {
    /// The script, written in Lunaferra.
    script: PathBuf,
    /// The file that holds what it must print.
    expected: PathBuf,
    /// The stored collection log of a conformance script, which an extension script hasn't.
    log: Option<PathBuf>,
}

/// What one run of a script printed, and its collection log.
#[derive(Debug, PartialEq)]
struct Run {
    output: Vec<u8>,
    log: Vec<Collection>,
}

/// The output and the warnings' switch that a run's sinks share.
#[derive(Debug)]
struct Printed {
    output: Vec<u8>,
    warnings_on: bool,
}

impl Printed {
    /// Takes `warning` as `lua -W` does: `@on` and `@off` turn warnings on and off, any other
    /// warning that starts with `@` is ignored, and the rest go into the output while warnings are
    /// on, after `Lua warning: ` and before a line feed.
    fn warn(&mut self, warning: &[u8]) {
        match warning {
            b"@on" => self.warnings_on = true,
            b"@off" => self.warnings_on = false,
            [b'@', ..] => {}
            _ if self.warnings_on => {
                self.output.extend_from_slice(b"Lua warning: ");
                self.output.extend_from_slice(warning);
                self.output.push(b'\n');
            }
            _ => {}
        }
    }
}

/// This crate's folder, as `CARGO_MANIFEST_DIR` names it when the test runs. Cargo sets the
/// variable then, and so does `cargo xtask test` on a device, where the folder that Cargo fixed
/// when it compiled the test doesn't exist.
fn crate_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::path::PathBuf::from,
    )
}

/// Returns the repository's `tests` folder.
fn tests_folder() -> PathBuf {
    crate_folder().join("../../tests")
}

/// Returns the files in `folder` whose extension is `extension`, sorted, without its subfolders.
fn files(folder: &Path, extension: &str) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("{}: {error}", folder.display()))?
            .path();
        if path.is_file() && path.extension() == Some(OsStr::new(extension)) {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Returns the file stem of `path`, such as `gc` for `gc.lua`.
fn stem(path: &Path) -> String {
    path.file_stem()
        .expect("a script has a file name")
        .to_string_lossy()
        .into_owned()
}

/// Pairs each script in `folder`, a folder of conformance scripts, with its twin's recorded output
/// and its stored log, or names each script without a twin or recorded output, and each twin or
/// output without a script.
fn conformance_cases(folder: &Path) -> Result<Vec<Case>, String> {
    let reference = folder.join("reference");
    let scripts: BTreeSet<String> = files(folder, "lua")?
        .iter()
        .map(|path| stem(path))
        .collect();
    let twins: BTreeSet<String> = files(&reference, "lua")?
        .iter()
        .map(|path| stem(path))
        .collect();
    let outputs: BTreeSet<String> = files(&reference, "out")?
        .iter()
        .map(|path| stem(path))
        .collect();
    let mut problems = Vec::new();
    for name in &scripts {
        if !twins.contains(name) {
            problems.push(format!("{name}.lua has no twin in reference/"));
        }
        if !outputs.contains(name) {
            problems.push(format!("{name}.lua has no recorded output in reference/"));
        }
    }
    for name in twins.difference(&scripts) {
        problems.push(format!("reference/{name}.lua has no script"));
    }
    for name in outputs.difference(&scripts) {
        problems.push(format!("reference/{name}.out has no script"));
    }
    if problems.is_empty() {
        Ok(scripts
            .iter()
            .map(|name| Case {
                script: folder.join(format!("{name}.lua")),
                expected: reference.join(format!("{name}.out")),
                log: Some(folder.join("logs").join(format!("{name}.log"))),
            })
            .collect())
    } else {
        Err(problems.join("\n"))
    }
}

/// Pairs each script in `folder`, a folder of extension scripts, and in each folder inside it, with
/// the written output beside it, or names each script without one and each output without a script.
fn extension_cases(folder: &Path) -> Result<Vec<Case>, String> {
    let mut cases = Vec::new();
    let mut problems = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut inner = Vec::new();
        for entry in
            fs::read_dir(&folder).map_err(|error| format!("{}: {error}", folder.display()))?
        {
            let path = entry
                .map_err(|error| format!("{}: {error}", folder.display()))?
                .path();
            if path.is_dir() {
                inner.push(path);
            }
        }
        inner.sort();
        pending.extend(inner.into_iter().rev());
        let scripts = files(&folder, "lua")?;
        let outputs = files(&folder, "out")?;
        for script in &scripts {
            let expected = script.with_extension("out");
            if outputs.contains(&expected) {
                cases.push(Case {
                    script: script.clone(),
                    expected,
                    log: None,
                });
            } else {
                problems.push(format!("{} has no written output", script.display()));
            }
        }
        for output in &outputs {
            if !scripts.contains(&output.with_extension("lua")) {
                problems.push(format!("{} has no script", output.display()));
            }
        }
    }
    cases.sort_by(|a, b| a.script.cmp(&b.script));
    if problems.is_empty() {
        Ok(cases)
    } else {
        Err(problems.join("\n"))
    }
}

/// Runs `script` in a fresh state, and returns what it printed, its warnings included, and its
/// collection log, or the error that stopped it, with what it had printed. The state has every
/// library and no limits, as PUC-Rio's `lua` has them (ADR-0075), and reaches the files of its own
/// folder and the script's modules.
fn run(script: &Path) -> Result<Run, String> {
    let source = fs::read(script).map_err(|error| format!("{}: {error}", script.display()))?;
    let file = script
        .file_name()
        .expect("a script has a file name")
        .to_string_lossy();
    let printed = Rc::new(RefCell::new(Printed {
        output: Vec::new(),
        warnings_on: true,
    }));
    let options = Options::default()
        .hash_seed(0)
        .limits(Limits::none())
        .libraries(Libraries::ALL)
        .file_access(FileAccess::ReadWrite(files_folder(script)))
        .loader(FileAccess::ReadOnly(
            script
                .parent()
                .expect("a script has a folder")
                .to_path_buf(),
        ));
    let mut lua = Lua::new(options).map_err(|error| error.to_string())?;
    lua.record_collections();
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().output.extend_from_slice(text));
    let sink = Rc::clone(&printed);
    lua.set_warning_sink(move |warning| sink.borrow_mut().warn(warning));
    let ran = lua.load(&source).name(format!("@{file}")).exec();
    let log = lua.collections().to_vec();
    // Dropping the state runs the finalizers of the objects still marked, which may print.
    drop(lua);
    let output = Rc::try_unwrap(printed)
        .expect("the state is dropped")
        .into_inner()
        .output;
    match ran {
        Ok(()) => Ok(Run { output, log }),
        Err(error) => Err(format!(
            "stopped with: {error}\nafter printing:\n{}",
            String::from_utf8_lossy(&output)
        )),
    }
}

/// Returns whether `output` holds a memory address: `0x` and 12 or more hexadecimal digits.
fn holds_an_address(output: &[u8]) -> bool {
    output.windows(2).enumerate().any(|(start, pair)| {
        pair == b"0x"
            && output[start + 2..]
                .iter()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count()
                >= 12
    })
}

/// Returns the text of `log`, one line for each collection.
fn log_text(log: &[Collection]) -> String {
    log.iter().fold(String::new(), |mut text, collection| {
        writeln!(text, "{collection}").expect("a string takes any text");
        text
    })
}

/// Returns the first line where `printed` and `expected` differ, numbered from 1, with the line
/// of each, or `None` past its end.
fn first_difference(printed: &[u8], expected: &[u8]) -> String {
    let lines = |text: &[u8]| -> Vec<String> {
        text.split_inclusive(|&byte| byte == b'\n')
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect()
    };
    let (printed, expected) = (lines(printed), lines(expected));
    let index = (0..printed.len().max(expected.len()))
        .find(|&index| printed.get(index) != expected.get(index))
        .unwrap_or(0);
    format!(
        "line {}: printed {:?}, expected {:?}",
        index + 1,
        printed.get(index),
        expected.get(index)
    )
}

/// Checks `case`: two runs of its script, which must print the expected bytes, hold no address,
/// and give the same log, which must match a conformance script's stored log, or be stored as it
/// when `LUNAFERRA_RECORD_LOGS` is set. Returns what failed.
fn check(case: &Case) -> Result<(), String> {
    let expected = fs::read(&case.expected)
        .map_err(|error| format!("{}: {error}", case.expected.display()))?;
    let runs = [run(&case.script)?, run(&case.script)?];
    for run in &runs {
        if run.output != expected {
            return Err(first_difference(&run.output, &expected));
        }
        if holds_an_address(&run.output) {
            return Err("the output holds a memory address".to_owned());
        }
    }
    if runs[0].log != runs[1].log {
        return Err(format!(
            "two runs gave different collection logs:\n{}\n{}",
            log_text(&runs[0].log),
            log_text(&runs[1].log)
        ));
    }
    let Some(stored) = &case.log else {
        return Ok(());
    };
    let log = log_text(&runs[0].log);
    if std::env::var_os("LUNAFERRA_RECORD_LOGS").is_some() {
        fs::write(stored, &log).map_err(|error| format!("{}: {error}", stored.display()))?;
    }
    let expected_log =
        fs::read_to_string(stored).map_err(|error| format!("{}: {error}", stored.display()))?;
    if log == expected_log {
        Ok(())
    } else {
        Err(format!(
            "the collection log differs from the stored one; if the change is meant, record it \
             again with LUNAFERRA_RECORD_LOGS=1 and read the difference\nstored:\n{expected_log}\n\
             logged:\n{log}"
        ))
    }
}

/// Checks every case, and panics with each script that failed and why.
#[track_caller]
fn check_all(cases: &[Case]) {
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            check(case)
                .err()
                .map(|why| format!("{}: {why}", case.script.display()))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} scripts failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n\n")
    );
}

#[test]
fn every_conformance_script_prints_what_puc_rio_printed_for_its_twin() {
    let cases = conformance_cases(&tests_folder().join("conformance")).expect("every script pairs");
    assert_eq!(cases.len(), 22);
    check_all(&cases);
}

#[test]
fn every_extension_script_prints_its_written_output() {
    let cases = extension_cases(&tests_folder().join("extensions")).expect("every script pairs");
    assert_eq!(cases.len(), 15);
    check_all(&cases);
}

/// The folder for tests' files: the one `CARGO_TARGET_TMPDIR` names when the test runs, as
/// `cargo xtask test` sets it on a device, or else the one Cargo fixed when it compiled the test.
fn tmp_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        std::path::PathBuf::from,
    )
}

/// Returns an empty folder for the test `name`, in the folder Cargo keeps for tests' files.
fn scratch(name: &str) -> PathBuf {
    let folder = tmp_folder().join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the old folder is removed");
    }
    fs::create_dir_all(&folder).expect("the folder is made");
    folder
}

/// Returns an empty folder for the files a run of `script` makes, named after the script's path
/// under `tests/`, so that the runs of two scripts never share one.
fn files_folder(script: &Path) -> PathBuf {
    let relative = script.strip_prefix(tests_folder()).unwrap_or(script);
    let name: String = relative
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    scratch(&format!("files-{name}"))
}

/// Writes an empty file at each of `paths`, inside `folder`.
fn touch(folder: &Path, paths: &[&str]) {
    for path in paths {
        let path = folder.join(path);
        fs::create_dir_all(path.parent().expect("a file has a folder"))
            .expect("the folder is made");
        fs::write(path, b"").expect("the file is written");
    }
}

#[test]
fn conformance_scripts_pair_with_their_twins_outputs_and_logs() {
    let folder = scratch("pairs");
    touch(
        &folder,
        &[
            "a.lua",
            "b.lua",
            "reference/a.lua",
            "reference/a.out",
            "reference/b.lua",
            "reference/b.out",
        ],
    );
    assert_eq!(
        conformance_cases(&folder),
        Ok(["a", "b"]
            .map(|name| Case {
                script: folder.join(format!("{name}.lua")),
                expected: folder.join(format!("reference/{name}.out")),
                log: Some(folder.join(format!("logs/{name}.log"))),
            })
            .into())
    );
}

#[test]
fn a_script_without_a_twin_fails_the_runner() {
    let folder = scratch("no_twin");
    touch(
        &folder,
        &[
            "a.lua",
            "b.lua",
            "reference/a.lua",
            "reference/a.out",
            "reference/b.out",
        ],
    );
    assert_eq!(
        conformance_cases(&folder),
        Err("b.lua has no twin in reference/".to_owned())
    );
}

#[test]
fn a_script_without_recorded_output_fails_the_runner() {
    let folder = scratch("no_output");
    touch(&folder, &["a.lua", "reference/a.lua"]);
    assert_eq!(
        conformance_cases(&folder),
        Err("a.lua has no recorded output in reference/".to_owned())
    );
}

#[test]
fn a_twin_without_a_script_fails_the_runner() {
    let folder = scratch("no_script");
    touch(&folder, &["reference/a.lua", "reference/a.out"]);
    assert_eq!(
        conformance_cases(&folder),
        Err("reference/a.lua has no script\nreference/a.out has no script".to_owned())
    );
}

#[test]
fn an_extension_script_without_written_output_fails_the_runner() {
    let folder = scratch("extensions");
    touch(&folder, &["a.lua", "a.out", "inner/b.lua", "inner/c.out"]);
    assert_eq!(
        extension_cases(&folder),
        Err(format!(
            "{} has no written output\n{} has no script",
            folder.join("inner").join("b.lua").display(),
            folder.join("inner").join("c.out").display()
        ))
    );
    fs::remove_file(folder.join("inner/c.out")).expect("the file is removed");
    touch(&folder, &["inner/b.out"]);
    assert_eq!(
        extension_cases(&folder),
        Ok(vec![
            Case {
                script: folder.join("a.lua"),
                expected: folder.join("a.out"),
                log: None,
            },
            Case {
                script: folder.join("inner/b.lua"),
                expected: folder.join("inner/b.out"),
                log: None,
            },
        ])
    );
}

#[test]
fn a_script_that_prints_something_else_fails_with_the_first_different_line() {
    let folder = scratch("wrong_output");
    fs::write(folder.join("a.lua"), "print('one')\nprint('two')\n").expect("written");
    fs::write(folder.join("a.out"), "one\nthree\n").expect("written");
    let case = Case {
        script: folder.join("a.lua"),
        expected: folder.join("a.out"),
        log: None,
    };
    assert_eq!(
        check(&case),
        Err("line 2: printed Some(\"two\\n\"), expected Some(\"three\\n\")".to_owned())
    );
    fs::write(folder.join("a.out"), "one\ntwo\nthree\n").expect("written");
    assert_eq!(
        check(&case),
        Err("line 3: printed None, expected Some(\"three\\n\")".to_owned())
    );
}

#[test]
fn a_script_that_stops_with_an_error_fails_the_runner() {
    let folder = scratch("error");
    fs::write(folder.join("a.lua"), "print('before')\nerror('stop')\n").expect("written");
    fs::write(folder.join("a.out"), "before\n").expect("written");
    let case = Case {
        script: folder.join("a.lua"),
        expected: folder.join("a.out"),
        log: None,
    };
    assert_eq!(
        check(&case),
        Err("stopped with: a.lua:2: stop\nafter printing:\nbefore\n".to_owned())
    );
}

#[test]
fn warnings_go_into_the_output_as_lua_w_writes_them() {
    let mut printed = Printed {
        output: Vec::new(),
        warnings_on: true,
    };
    for warning in [
        &b"first"[..],
        b"@off",
        b"hidden",
        b"@other",
        b"@on",
        b"@",
        b"second",
    ] {
        printed.warn(warning);
    }
    assert_eq!(
        String::from_utf8_lossy(&printed.output),
        "Lua warning: first\nLua warning: second\n"
    );
}

#[test]
fn an_address_is_found_in_output_and_an_id_is_not() {
    assert!(holds_an_address(b"table: 0x5581f1a3c2a0\n"));
    assert!(!holds_an_address(b"table: 0x5581f1a3c2a\n"));
    assert!(!holds_an_address(b"table: #42\n"));
    assert!(!holds_an_address(b"0x"));
}
