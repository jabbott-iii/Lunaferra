//! `lunaferra-webtest` is the WebAssembly module that the browser test harness runs. It checks the
//! conformance and extension scripts, their stored collection logs, and the saved fuzz inputs
//! through the API of the `lunaferra` crate, in a browser, and hands its report to the page that
//! loaded it, as the [quality document] describes.
//!
//! `cargo xtask test --target wasm32-unknown-unknown` builds the crate's binary for
//! `wasm32-unknown-unknown`, serves it with the page `xtask/webtest/page.html` from a local HTTP
//! server, and opens the page in a headless browser. Rust's test harness can't run in a browser,
//! so the crate's own tests run natively.
//!
//! # How the module talks to the page
//!
//! A module built for `wasm32-unknown-unknown` reaches the page only through the functions it
//! exports, and exporting one by name takes `#[unsafe(no_mangle)]`, which the workspace forbids.
//! The binary's `main` is exported without it, so the page calls `main` again and again, and
//! each call returns one byte of the report as its exit status, through [`next_byte`]. The state
//! of the run lives in a thread local between calls (ADR-0076: the module reports through repeated
//! calls of `main`, with no `unsafe`). The report is lines of text:
//!
//! - `run <path>` before the module checks a case, so that the page can name the case if the
//!   module traps while checking it;
//! - then `pass <path>`, `fail <path>: <why>`, or `skip <path>: <why>`, where `<why>` holds no
//!   control character: a line feed is written `\n`, a backslash `\\`, and any other control
//!   character `\u{...}`.
//!
//! After the last line, every call returns 0, a byte the report never holds.
//!
//! # The cases
//!
//! The build script embeds the files in the module, because a browser gives it no file system.
//!
//! - Each conformance script in `tests/conformance/` runs twice, as the conformance runner runs it,
//!   and must print its twin's recorded output both times, hold no memory address, and give the
//!   collection log stored for it in `tests/conformance/logs/` both times.
//! - Each extension script in `tests/extensions/` and the folders inside it runs twice, and must
//!   print its written output both times, hold no memory address, and give the same collection log
//!   both times.
//! - Each saved fuzz input in `fuzz/regressions/` runs once under the limits of the fuzzer's
//!   `interpreter` target, as a precompiled chunk for the `chunk` target and as source text for
//!   the others, and must run without a crash. The inputs of the fuzzer's fixtures, which fail on
//!   purpose, are left out.
//! - `tests/conformance/io.lua`, `tests/conformance/os.lua`, and `tests/extensions/files.lua` are
//!   left out, because they open files (ADR-0076).
//!
//! Each script runs in a fresh state with hash seed 0, every library, and no limits, as the
//! conformance runner's states have them, under the chunk name `@` and its file name alone. Its
//! clock stays at the Unix epoch: a state in a browser has no clock of its own, and without one
//! its `os` library would lack the time functions, so it would count fewer bytes than the
//! runner's. Its
//! `package` loader gives the embedded files of its own folder and the folders inside it, as the
//! runner's read-only file access policy on the script's folder gives them, and it has no other
//! file access. Warnings go into the output as `lua -W` writes them.
//!
//! [quality document]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/04-quality.md#lunaferra-webtest

mod cases;
mod check;
mod files;
mod session;

use std::cell::RefCell;

use crate::files::FILES;
use crate::session::Session;

thread_local! {
    /// The run through the embedded cases, kept from one call of `main` to the next.
    static SESSION: RefCell<Session> = RefCell::new(Session::new(FILES));
}

/// Returns the next byte of the report of the run through the embedded cases, or 0 after its end,
/// checking the next case when the bytes so far run out.
///
/// The first call starts the run, and the run lives as long as the thread, so a module calls this
/// once from each call of its `main`.
///
/// # Example
///
/// ```
/// let mut line = Vec::new();
/// loop {
///     let byte = lunaferra_webtest::next_byte();
///     if byte == b'\n' {
///         break;
///     }
///     line.push(byte);
/// }
/// assert_eq!(line, b"run fuzz/regressions/chunk/52d5f58586dd4de9.bin");
/// ```
pub fn next_byte() -> u8 {
    SESSION.with_borrow_mut(Session::next_byte)
}
