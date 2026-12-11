//! Invariant 2 of the bytecode spec for the code the compiler makes: every program the generator
//! of valid programs writes compiles to code that passes the verifier, and a precompiled chunk
//! carries its prototype unchanged, with all its debug information, or stripped of all but the
//! lines each function starts and ends on (ADR-0073).

use std::cell::Cell;
use std::sync::Arc;

use lunaferra_bytecode::{Detail, Prototype, read_chunk, verify, write_chunk};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, generate_program};

/// Returns the prototype `source` compiles to, or `None` for a program the compiler refuses, such
/// as one past a limit of the frame.
fn compiled(source: &str) -> Option<Prototype> {
    let bytes = source.as_bytes();
    let lexed = lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).ok()?;
    let events = parse(bytes, &lexed).ok()?;
    let tree = CompactTree::build(bytes, &lexed, &events).ok()?;
    compile(bytes, &lexed, &tree).ok()
}

/// Returns `prototype` as a stripped chunk reads back: named `=?`, with no lines, spans, locals,
/// upvalue names, or running name, in it and in every prototype nested in it.
fn stripped(mut prototype: Prototype) -> Prototype {
    let name: Arc<[u8]> = Arc::from(&b"=?"[..]);
    let mut pending = vec![&mut prototype];
    while let Some(prototype) = pending.pop() {
        let debug = &mut prototype.debug;
        debug.source = Arc::clone(&name);
        debug.lines.clear();
        debug.spans.clear();
        debug.locals.clear();
        debug.upvalue_names.clear();
        debug.running_name = None;
        pending.extend(prototype.children.iter_mut());
    }
    prototype
}

/// Checks that the code `source` compiles to passes the verifier and reads back from a chunk of
/// either detail as it was written, and returns whether `source` compiled.
fn round_trips(source: &str) -> Result<bool, String> {
    let Some(mut prototype) = compiled(source) else {
        return Ok(false);
    };
    prototype.debug.source = Arc::from(&b"@generated.lua"[..]);
    verify(&prototype).map_err(|error| format!("{error}\n{source}"))?;
    let full = read_chunk(&write_chunk(&prototype, Detail::Full), u64::MAX);
    if full.as_ref() != Ok(&prototype) {
        return Err(format!("a full chunk reads back as {full:?}\n{source}"));
    }
    let lean = read_chunk(&write_chunk(&prototype, Detail::Stripped), u64::MAX);
    if lean != Ok(stripped(prototype)) {
        return Err(format!("a stripped chunk reads back as {lean:?}\n{source}"));
    }
    Ok(true)
}

#[test]
fn every_generated_program_compiles_to_verified_code_that_a_chunk_carries_unchanged() {
    // The generator writes programs that parse, and some don't compile, such as one with a `goto`
    // whose label isn't there; the property holds for the rest, 582 of the 1,000 from seed 0.
    let compiled_cases = Cell::new(0);
    Config::default()
        .with_cases(1_000)
        .assert(generate_program, |source| {
            let checked = round_trips(source);
            if checked == Ok(true) {
                compiled_cases.set(compiled_cases.get() + 1);
            }
            checked.map(|_| ())
        });
    assert_eq!(compiled_cases.get(), 582);
}
