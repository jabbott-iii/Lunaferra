//! Embeds the files that the web harness checks in `lunaferra-webtest`, because a module running in
//! a browser has no file system to read them from.
//!
//! It writes `files.rs` in Cargo's `OUT_DIR`: a slice of `Embedded` values, one for each file, in
//! the order of their paths as text, each with its path from the repository's root, written with
//! `/`, and its bytes, which `include_bytes!` takes from the file itself. The files are:
//!
//! - every file in `tests/conformance/` and the folders inside it, except those in `reference/`,
//!   of which only the recorded `.out` files directly inside it, since the Lua 5.5 twins and their
//!   modules never run here;
//! - every file in `tests/extensions/` and the folders inside it;
//! - every saved fuzz input in `fuzz/regressions/`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// The folders it embeds, from the repository's root.
const FOLDERS: [&str; 3] = ["tests/conformance", "tests/extensions", "fuzz/regressions"];

/// The folder of the Lua 5.5 twins, of which only the recorded outputs are embedded.
const REFERENCE: &str = "tests/conformance/reference";

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets it"));
    let root = manifest.join("../..");
    let mut files = Vec::new();
    for folder in FOLDERS {
        println!("cargo::rerun-if-changed={}", root.join(folder).display());
        collect(&root, Path::new(folder), &mut files);
    }
    // The module finds a file by a binary search on its path as text, so sort by that text, not
    // by `Path`'s order, which compares a component at a time.
    let mut files: Vec<(String, PathBuf)> = files
        .into_iter()
        .map(|path| {
            let relative = path
                .iter()
                .map(|part| {
                    part.to_str()
                        .expect("every path in the repository is UTF-8")
                })
                .collect::<Vec<_>>()
                .join("/");
            (relative, root.join(path))
        })
        .collect();
    files.sort();
    let mut text = String::from("&[\n");
    for (relative, absolute) in &files {
        writeln!(
            text,
            "    Embedded {{ path: {relative:?}, bytes: include_bytes!({:?}) }},",
            absolute.to_str().expect("the repository's path is UTF-8")
        )
        .expect("a string takes any text");
    }
    text.push_str("]\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets it"));
    fs::write(out.join("files.rs"), text).expect("the build script can write in OUT_DIR");
}

/// Adds the files in `folder`, a path from `root`, and in the folders inside it to `files`, as
/// paths from `root`, leaving out what the module never reads from `reference/`.
fn collect(root: &Path, folder: &Path, files: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(root.join(folder)).expect("the embedded folders can be read");
    for entry in entries {
        let entry = entry.expect("the embedded folders can be read");
        let path = folder.join(entry.file_name());
        let kind = entry.file_type().expect("the embedded files can be read");
        let in_reference = folder == Path::new(REFERENCE);
        if kind.is_dir() {
            if !in_reference {
                collect(root, &path, files);
            }
        } else if !in_reference || path.extension().is_some_and(|extension| extension == "out") {
            files.push(path);
        }
    }
}
