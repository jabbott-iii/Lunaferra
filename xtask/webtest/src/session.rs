//! The session: the cases the module checks, one at a time, and the report it hands out a byte at
//! a time.

use std::collections::VecDeque;
use std::vec;

use crate::cases::{Case, Check, cases};
use crate::check;
use crate::files::Embedded;

/// A run through every case among the embedded files, which writes its report as lines of text:
///
/// - `run <path>` before it checks a case, so that the page can name the case if the module
///   traps while checking it;
/// - then `pass <path>`, `fail <path>: <why>`, or `skip <path>: <why>`.
///
/// Each line ends with a line feed, and `<why>` holds no line feed or other control character, as
/// [`escape`] writes it. After the last case, the session gives 0, a byte the report never holds.
#[derive(Debug)]
pub(crate) struct Session {
    /// The embedded files.
    files: &'static [Embedded],
    /// The cases not yet announced.
    cases: vec::IntoIter<Case>,
    /// The case announced with `run`, which the next step checks.
    current: Option<Case>,
    /// The bytes of the report not yet handed out.
    queue: VecDeque<u8>,
}

impl Session {
    /// Starts a session through the cases among `files`.
    pub(crate) fn new(files: &'static [Embedded]) -> Session {
        Session {
            files,
            cases: cases(files).into_iter(),
            current: None,
            queue: VecDeque::new(),
        }
    }

    /// Returns the report's next byte, or 0 after its end. When no byte is waiting, it announces
    /// the next case, or checks the case it announced, and writes the line that says so.
    pub(crate) fn next_byte(&mut self) -> u8 {
        loop {
            if let Some(byte) = self.queue.pop_front() {
                return byte;
            }
            let line = if let Some(case) = self.current.take() {
                self.check(&case)
            } else if let Some(case) = self.cases.next() {
                let line = format!("run {}\n", case.path);
                self.current = Some(case);
                line
            } else {
                return 0;
            };
            self.queue.extend(line.bytes());
        }
    }

    /// Checks `case`, and returns the line that reports how it went.
    fn check(&self, case: &Case) -> String {
        let outcome = match case.check {
            Check::Script {
                source,
                expected,
                log,
            } => check::script(self.files, case.path, source, expected, log),
            Check::Input { bytes, binary } => {
                check::input(bytes, binary);
                Ok(())
            }
            Check::Skip(why) => return format!("skip {}: {why}\n", case.path),
            Check::Missing(problem) => Err(problem.to_owned()),
        };
        match outcome {
            Ok(()) => format!("pass {}\n", case.path),
            Err(why) => format!("fail {}: {}\n", case.path, escape(&why)),
        }
    }
}

/// Writes `text` on one line, with no control character: a backslash as `\\`, a line feed as
/// `\n`, and any other control character as `\u{...}` with its code point in hexadecimal.
pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            c if c.is_control() => escaped.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{Session, escape};
    use crate::cases::{FIXTURE, NO_FILE_SYSTEM};
    use crate::files::{Embedded, FILES};

    /// Returns the whole report of a session through `files`, which must end within `limit`
    /// bytes.
    fn report(files: &'static [Embedded], limit: usize) -> String {
        let mut session = Session::new(files);
        let mut bytes = Vec::new();
        loop {
            let byte = session.next_byte();
            if byte == 0 {
                break;
            }
            bytes.push(byte);
            assert!(bytes.len() <= limit, "the report ends");
        }
        assert_eq!(session.next_byte(), 0, "the report stays ended");
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn announces_each_case_then_reports_how_it_went() {
        static FILES: &[Embedded] = &[
            Embedded {
                path: "fuzz/regressions/fixture-panic/1.bin",
                bytes: b"",
            },
            Embedded {
                path: "fuzz/regressions/interpreter/2.bin",
                bytes: b"while true do end",
            },
            Embedded {
                path: "tests/conformance/a.lua",
                bytes: b"print('a')",
            },
            Embedded {
                path: "tests/conformance/b.lua",
                bytes: b"print('b')\nprint('\\\\\\t')",
            },
            Embedded {
                path: "tests/conformance/io.lua",
                bytes: b"",
            },
            Embedded {
                path: "tests/conformance/logs/b.log",
                bytes: b"",
            },
            Embedded {
                path: "tests/conformance/reference/b.out",
                bytes: b"b\n\\\n",
            },
        ];
        assert_eq!(
            report(FILES, 1000),
            "run fuzz/regressions/fixture-panic/1.bin\n\
             skip fuzz/regressions/fixture-panic/1.bin: a fixture of the fuzzer fails on purpose\n\
             run fuzz/regressions/interpreter/2.bin\n\
             pass fuzz/regressions/interpreter/2.bin\n\
             run tests/conformance/a.lua\n\
             fail tests/conformance/a.lua: has no recorded output in reference/\n\
             run tests/conformance/b.lua\n\
             fail tests/conformance/b.lua: line 2: printed Some(\"\\\\\\\\\\\\t\\\\n\"), \
             expected Some(\"\\\\\\\\\\\\n\")\n\
             run tests/conformance/io.lua\n\
             skip tests/conformance/io.lua: it opens files, and a browser has no file system\n"
        );
    }

    #[test]
    fn a_session_without_cases_ends_at_once() {
        assert_eq!(report(&[], 0), "");
    }

    #[test]
    fn every_case_passes_natively_but_those_left_out() {
        let report = report(FILES, 1 << 20);
        let lines: Vec<&str> = report.lines().collect();
        let count = |start: &str| lines.iter().filter(|line| line.starts_with(start)).count();
        let failed: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| line.starts_with("fail "))
            .collect();
        assert_eq!(failed, Vec::<&str>::new());
        assert_eq!(count("run "), 39);
        assert_eq!(count("pass "), 35);
        let skipped: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|line| line.starts_with("skip "))
            .collect();
        assert_eq!(
            skipped,
            [
                format!("skip fuzz/regressions/fixture-panic/c6d0a3857a0d9820.bin: {FIXTURE}"),
                format!("skip tests/conformance/io.lua: {NO_FILE_SYSTEM}"),
                format!("skip tests/conformance/os.lua: {NO_FILE_SYSTEM}"),
                format!("skip tests/extensions/files.lua: {NO_FILE_SYSTEM}"),
            ]
        );
    }

    #[test]
    fn escapes_backslashes_line_feeds_and_other_control_characters() {
        assert_eq!(
            escape("a\\b\nc\td\0e\u{7f}é"),
            "a\\\\b\\nc\\u{9}d\\u{0}e\\u{7f}é"
        );
    }
}
