//! Runs the module's binary natively: each process is a fresh run, so its one call of `main`
//! returns the report's first byte as the exit status.

use std::process::Command;

#[test]
fn main_returns_the_reports_first_byte_as_its_exit_status() {
    let status = Command::new(env!("CARGO_BIN_EXE_lunaferra-webtest"))
        .status()
        .expect("the module's binary runs");
    assert_eq!(status.code(), Some(i32::from(b'r')));
}
