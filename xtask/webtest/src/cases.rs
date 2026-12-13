//! The cases the module checks, found among the embedded files as the conformance runner finds
//! them in the repository's folders.

use crate::files::{Embedded, find};

/// The folder of the conformance scripts.
const CONFORMANCE: &str = "tests/conformance/";

/// The folder of the extension scripts.
const EXTENSIONS: &str = "tests/extensions/";

/// The folder of the saved fuzz inputs, one folder inside it for each target.
const REGRESSIONS: &str = "fuzz/regressions/";

/// The scripts that open files, which a browser has none of, so the module leaves them out
/// (ADR-0076).
const NEEDS_FILES: [&str; 3] = [
    "tests/conformance/io.lua",
    "tests/conformance/os.lua",
    "tests/extensions/files.lua",
];

/// Why the module leaves out a script of [`NEEDS_FILES`].
pub(crate) const NO_FILE_SYSTEM: &str = "it opens files, and a browser has no file system";

/// Why the module leaves out the saved inputs of the fuzzer's fixtures.
pub(crate) const FIXTURE: &str = "a fixture of the fuzzer fails on purpose";

/// One thing the module checks, by the path of its file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Case {
    /// The file's path from the repository's root, which names the case in the report.
    pub(crate) path: &'static str,
    /// What the module does with it.
    pub(crate) check: Check,
}

/// What the module does with a case.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Check {
    /// Runs a script twice and compares what it prints with `expected`, and its collection log
    /// with `log`, the stored one, which only a conformance script has.
    Script {
        source: &'static [u8],
        expected: &'static [u8],
        log: Option<&'static [u8]>,
    },
    /// Runs a saved fuzz input, which must run without a crash, as a precompiled chunk when
    /// `binary` is set and as source text otherwise.
    Input { bytes: &'static [u8], binary: bool },
    /// Leaves the case out, for the reason given.
    Skip(&'static str),
    /// Fails the case at once, for the problem given, such as a script without its output.
    Missing(&'static str),
}

/// Returns the cases among `files`, which are in the order of their paths, in that order: each
/// conformance script directly in `tests/conformance/`, each extension script in
/// `tests/extensions/` and the folders inside it, and each saved fuzz input.
pub(crate) fn cases(files: &'static [Embedded]) -> Vec<Case> {
    files
        .iter()
        .filter_map(|file| {
            let check = if NEEDS_FILES.contains(&file.path) {
                Check::Skip(NO_FILE_SYSTEM)
            } else if let Some(name) = conformance_script(file.path) {
                conformance(files, file, name)
            } else if let Some(stem) = extension_script(file.path) {
                find(files, &format!("{stem}.out")).map_or(
                    Check::Missing("has no written output beside it"),
                    |expected| Check::Script {
                        source: file.bytes,
                        expected,
                        log: None,
                    },
                )
            } else {
                input(file)?
            };
            Some(Case {
                path: file.path,
                check,
            })
        })
        .collect()
}

/// Returns the name of the conformance script at `path`, such as `base` for
/// `tests/conformance/base.lua`, or `None` for any other file.
fn conformance_script(path: &str) -> Option<&str> {
    path.strip_prefix(CONFORMANCE)?
        .strip_suffix(".lua")
        .filter(|name| !name.contains('/'))
}

/// Returns the path without `.lua` of the extension script at `path`, or `None` for any other
/// file.
fn extension_script(path: &str) -> Option<&str> {
    path.strip_prefix(EXTENSIONS).and(path.strip_suffix(".lua"))
}

/// The check of the conformance script `file`, named `name`, with its twin's recorded output and
/// its stored log.
fn conformance(files: &[Embedded], file: &Embedded, name: &str) -> Check {
    let expected = find(files, &format!("{CONFORMANCE}reference/{name}.out"));
    let log = find(files, &format!("{CONFORMANCE}logs/{name}.log"));
    match (expected, log) {
        (Some(expected), Some(log)) => Check::Script {
            source: file.bytes,
            expected,
            log: Some(log),
        },
        (None, _) => Check::Missing("has no recorded output in reference/"),
        (Some(_), None) => Check::Missing("has no stored collection log in logs/"),
    }
}

/// The check of `file` when it is a saved fuzz input, or `None` for any other file. The `chunk`
/// target's inputs are precompiled chunks, and every other target's are source text.
fn input(file: &Embedded) -> Option<Check> {
    let (target, _) = file.path.strip_prefix(REGRESSIONS)?.split_once('/')?;
    Some(if target.starts_with("fixture-") {
        Check::Skip(FIXTURE)
    } else {
        Check::Input {
            bytes: file.bytes,
            binary: target == "chunk",
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{Case, Check, FIXTURE, NO_FILE_SYSTEM, cases};
    use crate::files::{Embedded, FILES};

    #[test]
    fn pairs_each_script_with_its_output_and_a_conformance_script_with_its_log() {
        static FILES: &[Embedded] = &[
            Embedded {
                path: "fuzz/regressions/README.md",
                bytes: b"not an input",
            },
            Embedded {
                path: "fuzz/regressions/chunk/1.bin",
                bytes: b"chunk",
            },
            Embedded {
                path: "fuzz/regressions/fixture-panic/2.bin",
                bytes: b"fixture",
            },
            Embedded {
                path: "fuzz/regressions/lexer/3.bin",
                bytes: b"text",
            },
            Embedded {
                path: "tests/conformance/a.lua",
                bytes: b"a",
            },
            Embedded {
                path: "tests/conformance/logs/a.log",
                bytes: b"log",
            },
            Embedded {
                path: "tests/conformance/reference/a.out",
                bytes: b"out",
            },
            Embedded {
                path: "tests/conformance/require/m.lua",
                bytes: b"module",
            },
            Embedded {
                path: "tests/extensions/g/b.lua",
                bytes: b"b",
            },
            Embedded {
                path: "tests/extensions/g/b.out",
                bytes: b"out b",
            },
        ];
        assert_eq!(
            cases(FILES),
            [
                Case {
                    path: "fuzz/regressions/chunk/1.bin",
                    check: Check::Input {
                        bytes: b"chunk",
                        binary: true,
                    },
                },
                Case {
                    path: "fuzz/regressions/fixture-panic/2.bin",
                    check: Check::Skip(FIXTURE),
                },
                Case {
                    path: "fuzz/regressions/lexer/3.bin",
                    check: Check::Input {
                        bytes: b"text",
                        binary: false,
                    },
                },
                Case {
                    path: "tests/conformance/a.lua",
                    check: Check::Script {
                        source: b"a",
                        expected: b"out",
                        log: Some(b"log"),
                    },
                },
                Case {
                    path: "tests/extensions/g/b.lua",
                    check: Check::Script {
                        source: b"b",
                        expected: b"out b",
                        log: None,
                    },
                },
            ]
        );
    }

    #[test]
    fn fails_a_script_without_its_output_or_log() {
        static FILES: &[Embedded] = &[
            Embedded {
                path: "tests/conformance/a.lua",
                bytes: b"a",
            },
            Embedded {
                path: "tests/conformance/b.lua",
                bytes: b"b",
            },
            Embedded {
                path: "tests/conformance/reference/b.out",
                bytes: b"out",
            },
            Embedded {
                path: "tests/extensions/c.lua",
                bytes: b"c",
            },
        ];
        assert_eq!(
            cases(FILES),
            [
                Case {
                    path: "tests/conformance/a.lua",
                    check: Check::Missing("has no recorded output in reference/"),
                },
                Case {
                    path: "tests/conformance/b.lua",
                    check: Check::Missing("has no stored collection log in logs/"),
                },
                Case {
                    path: "tests/extensions/c.lua",
                    check: Check::Missing("has no written output beside it"),
                },
            ]
        );
    }

    #[test]
    fn leaves_out_the_scripts_that_open_files() {
        static FILES: &[Embedded] = &[
            Embedded {
                path: "tests/conformance/io.lua",
                bytes: b"io",
            },
            Embedded {
                path: "tests/conformance/os.lua",
                bytes: b"os",
            },
            Embedded {
                path: "tests/extensions/files.lua",
                bytes: b"files",
            },
        ];
        assert_eq!(
            cases(FILES),
            FILES
                .iter()
                .map(|file| Case {
                    path: file.path,
                    check: Check::Skip(NO_FILE_SYSTEM),
                })
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn finds_every_conformance_and_extension_script_and_saved_input() {
        let found = cases(FILES);
        let count = |prefix: &str| {
            found
                .iter()
                .filter(|case| case.path.starts_with(prefix))
                .count()
        };
        assert_eq!(count("tests/conformance/"), 22);
        assert_eq!(count("tests/extensions/"), 15);
        assert_eq!(count("fuzz/regressions/"), 2);
    }
}
