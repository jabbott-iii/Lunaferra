//! The web harness's runner: it builds the module of `lunaferra-webtest` for
//! `wasm32-unknown-unknown`, serves it and the page `webtest/page.html` from a [`Server`] on the
//! loopback address, opens the page in a headless browser, and collects the lines of the report
//! that the page posts back, until the page posts the end of the run.
//!
//! The page answers three ways: `/report` with each line of the module's report, `/done` after
//! the last, and `/trap` with the browser's error when the module traps, as a panic in Rust makes
//! it do. The run fails when the browser exits before the end, and when it sends nothing for
//! [`QUIET_LIMIT`], which stops a script that never ends.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::cargo::{self, Workspace};
use crate::error::Error;
use crate::http::{self, Server};
use crate::test::{Env, Tested};

/// How long the browser may send nothing before the run fails. In Chrome 159 on x86-64 Linux the
/// whole run took about 3 s, and no case took 1 s.
pub(crate) const QUIET_LIMIT: Duration = Duration::from_secs(60);

/// The page that runs the module.
const PAGE: &str = include_str!("../webtest/page.html");

/// The browsers the runner looks for on the `PATH` when `LUNAFERRA_BROWSER` isn't set, in the
/// order it prefers them.
const BROWSERS: [&str; 8] = [
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "chrome",
    "microsoft-edge",
    "msedge",
    "firefox",
];

/// The family of a browser, which decides the flags it is started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    /// Chromium and the browsers built on it: Google Chrome and Microsoft Edge.
    Chromium,
    /// Firefox.
    Firefox,
}

/// The browser that runs the page.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Browser {
    program: PathBuf,
    flavor: Flavor,
}

impl Browser {
    /// Takes the browser that `named`, the value of `LUNAFERRA_BROWSER`, names, or else the first
    /// of [`BROWSERS`] in a folder of `path`, the value of `PATH`. A browser whose file name holds
    /// `firefox` is Firefox, and any other is Chromium or built on it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoBrowser`] when `named` is `None` and no folder of `path` holds one of
    /// [`BROWSERS`].
    fn locate(named: Option<&OsStr>, path: Option<&OsStr>) -> Result<Browser, Error> {
        let program = match named {
            Some(program) => PathBuf::from(program),
            None => {
                let folders: Vec<PathBuf> =
                    path.map(env::split_paths).into_iter().flatten().collect();
                BROWSERS
                    .iter()
                    .flat_map(|name| {
                        folders.iter().map(move |folder| {
                            folder.join(format!("{name}{}", env::consts::EXE_SUFFIX))
                        })
                    })
                    .find(|program| program.is_file())
                    .ok_or(Error::NoBrowser)?
            }
        };
        let flavor = if program.file_name().is_some_and(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .contains("firefox")
        }) {
            Flavor::Firefox
        } else {
            Flavor::Chromium
        };
        Ok(Browser { program, flavor })
    }

    /// The arguments that open `url` headless, with `profile` as the browser's profile folder, so
    /// the run neither reads nor changes the user's own profile.
    fn args(&self, url: &str, profile: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = match self.flavor {
            Flavor::Chromium => {
                let mut data = OsString::from("--user-data-dir=");
                data.push(profile);
                vec![
                    OsString::from("--headless"),
                    OsString::from("--disable-gpu"),
                    OsString::from("--no-first-run"),
                    OsString::from("--no-default-browser-check"),
                    data,
                ]
            }
            Flavor::Firefox => vec![
                OsString::from("--headless"),
                OsString::from("--no-remote"),
                OsString::from("--profile"),
                profile.as_os_str().to_owned(),
            ],
        };
        args.push(OsString::from(url));
        args
    }

    /// Starts the browser on `url`, with its output on standard error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Launch`] when the browser can't start.
    fn launch(&self, url: &str, profile: &Path) -> Result<Child, Error> {
        Command::new(&self.program)
            .args(self.args(url, profile))
            .stdin(Stdio::null())
            .stdout(io::stderr())
            .spawn()
            .map_err(|source| Error::Launch {
                browser: self.program.clone(),
                source,
            })
    }
}

/// Runs the web harness, as `env` says where Cargo and the browser are, and reports each case
/// with `triple` naming the target in the report's last line.
///
/// # Errors
///
/// Returns the error of the first step that fails: finding the browser or the workspace, building
/// or reading the module, emptying the browser's profile, serving, starting the browser, or
/// hearing from it.
pub(crate) fn run(env: &Env, triple: &str) -> Result<Tested, Error> {
    let browser = Browser::locate(env.browser.as_deref(), env.path.as_deref())?;
    let workspace = Workspace::locate(&env.cargo)?;
    let path = cargo::web_module(&env.cargo)?;
    let module = fs::read(&path).map_err(|source| Error::Read { path, source })?;
    let profile = workspace.target.join("webtest").join("profile");
    empty_folder(&profile)?;
    Server::bind()
        .and_then(|server| server.url().map(|url| (server, url)))
        .map_err(Error::Serve)
        .and_then(|(mut server, url)| {
            let results = browser.launch(&url, &profile).and_then(|mut child| {
                let results = serve(&mut server, &module, &mut child, QUIET_LIMIT);
                stop(child);
                results
            });
            // This fails only when a process of the browser still holds a file of the profile,
            // which the next run removes.
            let _ = fs::remove_dir_all(&profile);
            results.map(|results| results.tested(triple))
        })
}

/// Makes `folder` an empty folder: removes it and what it holds, if it exists, and makes it again.
///
/// # Errors
///
/// Returns [`Error::Profile`] when the folder can't be removed or made.
fn empty_folder(folder: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => fs::create_dir_all(folder),
    }
    .map_err(|source| Error::Profile {
        path: folder.to_owned(),
        source,
    })
}

/// Stops `browser`, and waits for it to exit.
fn stop(mut browser: Child) {
    // Each of these fails only when the browser has exited already, and was waited for.
    let _ = browser.kill();
    let _ = browser.wait();
}

/// How a run of the page ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    /// The module reported every case.
    Done,
    /// The module trapped, with the browser's error.
    Trap(String),
}

/// What the page reported.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Results {
    /// The lines that report a case, in the order they came.
    lines: Vec<String>,
    /// The case that the module announced last with `run`, until a line reports it.
    running: Option<String>,
    /// How many cases passed.
    passed: usize,
    /// How many cases failed, with each line that isn't one of the module's counted as a failure.
    failed: usize,
    /// How many cases the module left out.
    skipped: usize,
    /// How the run ended, once it has.
    end: Option<End>,
}

impl Results {
    /// Takes one line of the module's report.
    fn record(&mut self, line: &str) {
        match line.split_once(' ') {
            Some(("run", case)) => {
                self.running = Some(case.to_owned());
                return;
            }
            Some(("pass", _)) => self.passed += 1,
            Some(("skip", _)) => self.skipped += 1,
            _ => self.failed += 1,
        }
        self.running = None;
        self.lines.push(line.to_owned());
    }

    /// The report: each case's line, with the escapes of its reason written out, how the module
    /// trapped if it did, and a summary that names `triple`. It passes only when the module
    /// reported every case, none failed, and at least one passed.
    fn tested(self, triple: &str) -> Tested {
        let mut report = String::new();
        for line in &self.lines {
            report.push_str(&unescape(line));
            report.push('\n');
        }
        if let Some(End::Trap(error)) = &self.end {
            report.push_str(&match &self.running {
                Some(case) => format!("trap while checking {case}: {error}\n"),
                None => format!("trap outside any case: {error}\n"),
            });
        }
        report.push_str(&format!(
            "{triple}: {} passed, {} failed, {} skipped\n",
            self.passed, self.failed, self.skipped
        ));
        Tested {
            report,
            passed: self.end == Some(End::Done) && self.failed == 0 && self.passed > 0,
        }
    }
}

/// Writes out the escapes in a line of the module's report: `\n` becomes a line feed and the
/// indent of a continued line, and `\\` a backslash. Other escapes, which stand for control
/// characters, stay as they are.
fn unescape(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => text.push_str("\n    "),
            Some('\\') => text.push('\\'),
            Some(other) => {
                text.push('\\');
                text.push(other);
            }
            None => text.push('\\'),
        }
    }
    text
}

/// Serves the page and `module` to `browser` until the page reports the end of the run.
///
/// # Errors
///
/// Returns [`Error::BrowserExited`] when the browser exits first, and [`Error::NoReport`] when it
/// sends nothing for `limit`.
fn serve(
    server: &mut Server,
    module: &[u8],
    browser: &mut Child,
    limit: Duration,
) -> Result<Results, Error> {
    const OK: &str = "200 OK";
    const TEXT: &str = "text/plain; charset=utf-8";
    let mut results = Results::default();
    let mut heard = Instant::now();
    loop {
        for (request, mut stream) in server.poll() {
            heard = Instant::now();
            let body = String::from_utf8_lossy(&request.body);
            let (status, content_type, answer): (&str, &str, &[u8]) =
                match (request.method.as_str(), request.path.as_str()) {
                    ("GET", "/") => (OK, "text/html; charset=utf-8", PAGE.as_bytes()),
                    ("GET", "/webtest.wasm") => (OK, "application/wasm", module),
                    ("POST", "/report") => {
                        results.record(&body);
                        (OK, TEXT, b"")
                    }
                    ("POST", "/done") => {
                        results.end = Some(End::Done);
                        (OK, TEXT, b"")
                    }
                    ("POST", "/trap") => {
                        results.end = Some(End::Trap(body.into_owned()));
                        (OK, TEXT, b"")
                    }
                    _ => ("404 Not Found", TEXT, b""),
                };
            // The page waits for each answer. If the browser has gone, `try_wait` finds it below.
            let _ = http::respond(&mut stream, status, content_type, answer);
        }
        if results.end.is_some() {
            return Ok(results);
        }
        if let Ok(Some(status)) = browser.try_wait() {
            return Err(Error::BrowserExited { status });
        }
        if heard.elapsed() > limit {
            return Err(Error::NoReport {
                limit,
                running: results.running,
            });
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{Browser, End, Flavor, Results, empty_folder, serve, unescape};
    use crate::error::Error;
    use crate::http::Server;
    use crate::test::Tested;

    /// Makes an empty folder for the test `name`, beside the folder of the test program.
    fn scratch(name: &str) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let folder = exe
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("xtask-web")
            .join(name);
        // Made first, so that removing it succeeds whether or not an earlier run left it.
        fs::create_dir_all(&folder).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn program(name: &str) -> String {
        format!("{name}{}", std::env::consts::EXE_SUFFIX)
    }

    #[test]
    fn takes_the_browser_that_is_named() {
        let browser = Browser::locate(Some(OsStr::new("/opt/Firefox/firefox-bin")), None).unwrap();
        assert_eq!(
            browser,
            Browser {
                program: PathBuf::from("/opt/Firefox/firefox-bin"),
                flavor: Flavor::Firefox,
            }
        );
        let browser = Browser::locate(Some(OsStr::new("/opt/edge/msedge")), None).unwrap();
        assert_eq!(browser.flavor, Flavor::Chromium);
    }

    #[test]
    fn finds_the_browser_it_prefers_on_the_path() {
        let folder = scratch("path");
        let (first, second) = (folder.join("first"), folder.join("second"));
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(second.join(program("chromium"))).unwrap();
        fs::write(first.join(program("firefox")), b"").unwrap();
        fs::write(second.join(program("google-chrome")), b"").unwrap();
        let path = std::env::join_paths([&first, &second]).unwrap();
        assert_eq!(
            Browser::locate(None, Some(&path)).unwrap(),
            Browser {
                program: second.join(program("google-chrome")),
                flavor: Flavor::Chromium,
            }
        );
        fs::remove_file(second.join(program("google-chrome"))).unwrap();
        assert_eq!(
            Browser::locate(None, Some(&path)).unwrap(),
            Browser {
                program: first.join(program("firefox")),
                flavor: Flavor::Firefox,
            }
        );
    }

    #[test]
    fn fails_without_a_browser() {
        let folder = scratch("no-browser");
        assert!(matches!(
            Browser::locate(None, Some(folder.as_os_str())),
            Err(Error::NoBrowser)
        ));
        assert!(matches!(Browser::locate(None, None), Err(Error::NoBrowser)));
    }

    #[test]
    fn opens_the_page_headless_with_a_profile_of_its_own() {
        let profile = Path::new("target/webtest/profile");
        let chromium = Browser {
            program: PathBuf::from("chromium"),
            flavor: Flavor::Chromium,
        };
        assert_eq!(
            chromium.args("http://127.0.0.1:1/", profile),
            [
                "--headless",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--user-data-dir=target/webtest/profile",
                "http://127.0.0.1:1/",
            ]
            .map(OsString::from)
        );
        let firefox = Browser {
            program: PathBuf::from("firefox"),
            flavor: Flavor::Firefox,
        };
        assert_eq!(
            firefox.args("http://127.0.0.1:1/", profile),
            [
                "--headless",
                "--no-remote",
                "--profile",
                "target/webtest/profile",
                "http://127.0.0.1:1/",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn empties_the_profile_folder() {
        let folder = scratch("profile");
        let profile = folder.join("profile");
        empty_folder(&profile).unwrap();
        fs::write(profile.join("Cookies"), b"").unwrap();
        empty_folder(&profile).unwrap();
        assert_eq!(fs::read_dir(&profile).unwrap().count(), 0);
        fs::remove_dir(&profile).unwrap();
        fs::write(&profile, b"a file where the folder goes").unwrap();
        let source = fs::remove_dir_all(&profile).unwrap_err();
        let error = empty_folder(&profile).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "couldn't make an empty browser profile in `{}`: {source}",
                profile.display()
            )
        );
    }

    #[test]
    fn counts_the_cases_and_names_the_one_running() {
        let mut results = Results::default();
        for line in [
            "run a.lua",
            "pass a.lua",
            "run b.lua",
            "fail b.lua: differs\\nat line 2",
            "run c.lua",
            "skip c.lua: opens files",
            "unexpected",
            "run d.lua",
        ] {
            results.record(line);
        }
        assert_eq!(
            results,
            Results {
                lines: vec![
                    "pass a.lua".to_owned(),
                    "fail b.lua: differs\\nat line 2".to_owned(),
                    "skip c.lua: opens files".to_owned(),
                    "unexpected".to_owned(),
                ],
                running: Some("d.lua".to_owned()),
                passed: 1,
                failed: 2,
                skipped: 1,
                end: None,
            }
        );
    }

    fn ended(lines: &[&str], end: Option<End>) -> Tested {
        let mut results = Results::default();
        for line in lines {
            results.record(line);
        }
        results.end = end;
        results.tested("wasm32-unknown-unknown")
    }

    #[test]
    fn passes_only_when_every_case_is_reported_and_none_failed() {
        assert_eq!(
            ended(
                &["run a.lua", "pass a.lua", "skip b.lua: why"],
                Some(End::Done)
            ),
            Tested {
                report: "pass a.lua\nskip b.lua: why\n\
                         wasm32-unknown-unknown: 1 passed, 0 failed, 1 skipped\n"
                    .to_owned(),
                passed: true,
            }
        );
        let failed = ended(&["pass a.lua", "fail b.lua: x\\ny"], Some(End::Done));
        assert_eq!(
            failed.report,
            "pass a.lua\nfail b.lua: x\n    y\n\
             wasm32-unknown-unknown: 1 passed, 1 failed, 0 skipped\n"
        );
        assert!(!failed.passed);
        assert!(!ended(&["skip a.lua: why"], Some(End::Done)).passed);
        assert!(!ended(&["pass a.lua"], None).passed);
    }

    #[test]
    fn reports_a_trap_with_the_case_it_stopped() {
        assert_eq!(
            ended(
                &["run a.lua", "pass a.lua", "run b.lua"],
                Some(End::Trap("RuntimeError: unreachable".to_owned()))
            ),
            Tested {
                report: "pass a.lua\ntrap while checking b.lua: RuntimeError: unreachable\n\
                         wasm32-unknown-unknown: 1 passed, 0 failed, 0 skipped\n"
                    .to_owned(),
                passed: false,
            }
        );
        assert_eq!(
            ended(&[], Some(End::Trap("CompileError".to_owned()))).report,
            "trap outside any case: CompileError\n\
             wasm32-unknown-unknown: 0 passed, 0 failed, 0 skipped\n"
        );
    }

    #[test]
    fn writes_out_line_feeds_and_backslashes() {
        assert_eq!(unescape("a\\nb\\\\c\\u{7}d\\"), "a\n    b\\c\\u{7}d\\");
        assert_eq!(unescape("plain"), "plain");
    }

    #[test]
    fn fails_when_the_browser_reports_nothing_within_the_limit() {
        let mut server = Server::bind().unwrap();
        // `rustc -` reads its source from standard input, so it waits as long as the pipe is open.
        let mut browser = Command::new("rustc")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let limit = Duration::from_millis(200);
        let result = serve(&mut server, b"", &mut browser, limit);
        assert!(start.elapsed() >= limit);
        browser.kill().unwrap();
        browser.wait().unwrap();
        assert!(matches!(
            result,
            Err(Error::NoReport { limit: l, running: None }) if l == limit
        ));
    }

    #[test]
    fn fails_when_the_browser_exits_before_the_end() {
        let mut server = Server::bind().unwrap();
        let mut browser = Command::new("rustc")
            .arg("--version")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let result = serve(&mut server, b"", &mut browser, Duration::from_secs(60));
        assert!(matches!(
            result,
            Err(Error::BrowserExited { status }) if status.success()
        ));
    }
}
