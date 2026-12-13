//! The module that `cargo xtask test --target wasm32-unknown-unknown` serves to a headless browser.
//! The page calls the exported `main` again and again, and each call returns the next byte of the
//! report as its exit status, as the crate's docs describe.

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(lunaferra_webtest::next_byte())
}
