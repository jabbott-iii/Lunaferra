//! The `chunk` target's corpus: each input in `fuzz/corpus/chunk/` is the precompiled chunk, with
//! all its debug information and each function named `=fuzz`, as `string.dump` writes the function
//! that `load` gives for a source named `=fuzz`, of the program of the same name in
//! `fuzz/corpus/compiler/`, so that the corpus follows the chunk format when it changes. Running
//! this test with `LUNAFERRA_RECORD_CORPUS=1` writes the chunks again instead; read why they
//! changed before committing them.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lunaferra_bytecode::{Detail, write_chunk};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};

/// This crate's folder, as `CARGO_MANIFEST_DIR` names it when the test runs. Cargo sets the
/// variable then, and so does `cargo xtask test` on a device, where the folder that Cargo fixed
/// when it compiled the test doesn't exist.
fn crate_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::path::PathBuf::from,
    )
}

/// The folder of each target's corpus folder.
fn corpus() -> PathBuf {
    crate_folder().join("corpus")
}

/// The files in `folder`, sorted by name.
fn files(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(folder)
        .expect("the corpus folder can be read")
        .map(|entry| entry.expect("the corpus folder can be read").path())
        .collect();
    files.sort();
    files
}

/// The chunk of the program `source`, which must compile, with each function named `=fuzz`, as
/// the `chunk` target's generator names its chunks.
fn chunk(source: &[u8]) -> Vec<u8> {
    let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())
        .expect("the source lexes");
    let events = parse(source, &lexed).expect("the source reads within the budget");
    let tree = CompactTree::build(source, &lexed, &events).expect("the source has no syntax error");
    let mut main = compile(source, &lexed, &tree).expect("the source compiles");
    let name: Arc<[u8]> = Arc::from(&b"=fuzz"[..]);
    let mut pending = vec![&mut main];
    while let Some(prototype) = pending.pop() {
        prototype.debug.source = Arc::clone(&name);
        pending.extend(prototype.children.iter_mut());
    }
    write_chunk(&main, Detail::Full)
}

#[test]
fn the_chunk_corpus_holds_the_chunk_of_each_program_in_the_compiler_corpus() {
    let programs = files(&corpus().join("compiler"));
    let chunks = corpus().join("chunk");
    let expected: Vec<(PathBuf, Vec<u8>)> = programs
        .iter()
        .map(|program| {
            let name = program.with_extension("luac");
            let name = name.file_name().expect("a corpus file has a name");
            let source = fs::read(program).expect("the program can be read");
            (chunks.join(name), chunk(&source))
        })
        .collect();
    if std::env::var_os("LUNAFERRA_RECORD_CORPUS").is_some() {
        for (path, chunk) in &expected {
            fs::write(path, chunk).expect("the chunk can be written");
        }
    }
    let paths: Vec<&PathBuf> = expected.iter().map(|(path, _)| path).collect();
    assert_eq!(files(&chunks).iter().collect::<Vec<_>>(), paths);
    for (path, chunk) in &expected {
        assert_eq!(
            &fs::read(path).expect("the chunk can be read"),
            chunk,
            "{} differs from the chunk of its program; if the change is meant, write the corpus \
             again with LUNAFERRA_RECORD_CORPUS=1 and read why it changed",
            path.display()
        );
    }
}
