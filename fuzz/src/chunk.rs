//! The `chunk` target, which reads each input as a precompiled chunk, as `load` reads one in
//! binary mode, and runs each chunk that the reader and the verifier accept (ADR-0073).
//!
//! The verifier is all that stands between a chunk and the VM, so a chunk it accepts must run
//! without a panic, whatever its code does; a hole in the verifier shows up here as a panic in the
//! VM. For each input, the target:
//!
//! 1. reads it with [`read_chunk`], with no budget but the reader's own of
//!    [`MEMORY_PER_BYTE`](lunaferra_bytecode::MEMORY_PER_BYTE) bytes for each byte of the chunk,
//!    which also runs the verifier;
//! 2. for a chunk it reads, checks that writing the prototype with all its debug information and
//!    reading it back gives the same prototype, and that a stripped chunk of it reads back too and
//!    writes the same stripped chunk again;
//! 3. loads it with `Vm::load_binary` in a state with the libraries and limits of the
//!    [`interpreter`] target, and checks that the VM loads exactly the chunks the reader reads, or
//!    stops at the memory limit;
//! 4. runs the function it loads as the [`interpreter`] target runs one, and checks that no step
//!    gives [`Error::StaleHandle`], which only a bug in Lunaferra raises.
//!
//! A step may give [`Error::InvalidCode`], which code that breaks the bytecode's rules raises
//! (ADR-0051). The verifier checks the code's structure, not what each register holds when the
//! code runs, which only the compiler guarantees, so a chunk it accepts can still break a rule
//! about one, such as an `APPEND` to a register that holds a string. The VM checks those rules as
//! it runs, and refuses the code with `InvalidCode`, which ends the host's call (ADR-0073).
//!
//! Its generator compiles a program that `generate_program` writes and writes its chunk, with all
//! its debug information on three runs in four and stripped on the fourth, so a mutated generated
//! chunk differs from a valid one in a few bytes. Its corpus, in `fuzz/corpus/chunk/`, holds the
//! chunks of the programs in the `compiler` target's corpus, which `fuzz/tests/corpus.rs` checks.
//!
//! Like the other targets, it fails an input through [`check`], so it holds no branch that only a
//! bug could take.

use std::sync::Arc;

use lunaferra_bytecode::{ChunkError, Detail, Prototype, read_chunk, write_chunk};
use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Origin};
use lunaferra_testkit::{Source, generate_program};
use lunaferra_vm::{Error, Value};

use crate::interpreter;
use crate::syntax::{check, lexed, parsed};

/// The name of the chunk that the target loads each input as, and that the generator writes in
/// each chunk.
const CHUNK: &[u8] = b"=fuzz";

/// How many programs the generator writes, at most, to find one that compiles. About 58% of the
/// programs that `generate_program` writes compile, so 16 all fail about once in a million chunks;
/// the generator then writes the chunk of an empty prototype, which the verifier refuses.
const TRIES: usize = 16;

/// Reads `input` as a precompiled chunk, loads it, and runs it, checking each step, as the
/// module's docs describe.
pub(crate) fn chunk(input: &[u8]) {
    let read = read_chunk(input, u64::MAX);
    if let Ok(main) = &read {
        round_trip(main);
    }
    let ran = interpreter::state().and_then(|mut vm| {
        vm.heap_mut().set_limits(interpreter::limits());
        let loaded = vm.load_binary(input, CHUNK, None);
        check(
            agrees(&read, &loaded),
            format_args!("`Vm::load_binary` gives {loaded:?} for a chunk that reads as {read:?}"),
        );
        loaded.map_or(Ok(()), |function| {
            interpreter::run(&mut vm, function, stale)
        })
    });
    check(
        !ran.as_ref().is_err_and(stale),
        format_args!("running the chunk gives the internal error {ran:?}"),
    );
}

/// Whether `error` is [`Error::StaleHandle`], which only a bug in Lunaferra raises, unlike
/// [`Error::InvalidCode`], which a verified chunk can raise too.
fn stale(error: &Error) -> bool {
    matches!(error.kind(), Error::StaleHandle(_))
}

/// Checks that `main`, a prototype read from a chunk, reads back from a chunk of all its debug
/// information as it is, and from a stripped chunk as a prototype that writes the same stripped
/// chunk again.
fn round_trip(main: &Prototype) {
    let full = read_chunk(&write_chunk(main, Detail::Full), u64::MAX);
    check(
        full.as_ref() == Ok(main),
        format_args!("{main:?} reads back from a full chunk as {full:?}"),
    );
    let stripped = write_chunk(main, Detail::Stripped);
    let again = read_chunk(&stripped, u64::MAX).map(|lean| write_chunk(&lean, Detail::Stripped));
    check(
        again.as_ref() == Ok(&stripped),
        format_args!("{main:?} reads back from a stripped chunk as {again:?}"),
    );
}

/// Whether `loaded`, what `Vm::load_binary` gives for a chunk, agrees with `read`, what the reader
/// gives for it with no budget of its own: a function for a chunk it reads, and a syntax error for
/// any other, or for either the memory limit's error, since the VM reads within the memory left.
fn agrees(read: &Result<Prototype, ChunkError>, loaded: &Result<Value, Error>) -> bool {
    match (read, loaded) {
        (Ok(_), Ok(value)) => matches!(value, Value::Function(_)),
        (Err(_), Ok(_)) => false,
        (Ok(_), Err(error)) => matches!(error, Error::MemoryLimit { .. }),
        (Err(_), Err(error)) => matches!(error, Error::Syntax(_) | Error::MemoryLimit { .. }),
    }
}

/// Writes the chunk of the first of [`TRIES`] programs from `source` that compiles: stripped on
/// one choice in four, and with all its debug information on the others.
pub(crate) fn generate(source: &mut Source) -> Vec<u8> {
    let detail = if source.below(4) == 0 {
        Detail::Stripped
    } else {
        Detail::Full
    };
    first_chunk(std::iter::repeat_with(|| generate_program(source)), detail)
}

/// Writes the chunk of the first of [`TRIES`] `programs` that compiles, or of an empty prototype
/// when none does, with each function in it named [`CHUNK`], as `load` names each function of a
/// chunk.
fn first_chunk(programs: impl Iterator<Item = String>, detail: Detail) -> Vec<u8> {
    let mut main = programs
        .take(TRIES)
        .find_map(|program| compiled(program.as_bytes()))
        .unwrap_or_default();
    let name: Arc<[u8]> = Arc::from(CHUNK);
    let mut pending = vec![&mut main];
    while let Some(prototype) = pending.pop() {
        prototype.debug.source = Arc::clone(&name);
        pending.extend(prototype.children.iter_mut());
    }
    write_chunk(&main, detail)
}

/// Returns the prototype that `source` compiles to, or `None` for a source with a lexical,
/// syntax, or compile error, or one longer than the lexer's limit.
fn compiled(source: &[u8]) -> Option<Prototype> {
    let lexed = lexed(source, Origin::String)?;
    let events = parsed(source, &lexed);
    let tree = CompactTree::build(source, &lexed, &events).ok()?;
    compile(source, &lexed, &tree).ok()
}

#[cfg(test)]
mod tests {
    use lunaferra_bytecode::{
        ChunkError, Detail, Instruction, Prototype, read_chunk, verify, write_chunk,
    };
    use lunaferra_syntax::Limits;
    use lunaferra_testkit::{Source, generate_program};
    use lunaferra_vm::{Arenas, Error, Heap, Value, Vm};

    use super::{agrees, chunk, compiled, first_chunk, generate, stale};

    /// The chunk of `source`, which must compile, as the generator writes it.
    fn chunk_of(source: &str, detail: Detail) -> Vec<u8> {
        first_chunk([source.to_owned()].into_iter(), detail)
    }

    #[test]
    fn passes_the_chunks_of_programs_that_return_loop_raise_and_keep_what_they_make() {
        for source in [
            "local t = {1, 2} return t, 's', 1.5, [t], (t,)",
            "while true do end",
            "error({})",
            "a()",
            "local s = 's' while true do s = s + s end",
            "local n = 0 return function() nonlocal n n = n + 1 return n end",
        ] {
            chunk(&chunk_of(source, Detail::Full));
            chunk(&chunk_of(source, Detail::Stripped));
        }
    }

    #[test]
    fn passes_chunks_the_reader_or_the_verifier_refuses() {
        let valid = chunk_of("return 1", Detail::Full);
        chunk(b"");
        chunk(b"return 1");
        chunk(&valid[..valid.len() - 1]);
        let mut trailing = valid.clone();
        trailing.push(0);
        chunk(&trailing);
        chunk(&write_chunk(&Prototype::default(), Detail::Full));
    }

    #[test]
    fn passes_a_verified_chunk_whose_code_the_vm_refuses_as_it_runs() {
        // `[]` makes a list in R[0] and `APPEND` adds to it; the `REPR` written in place of the
        // `NEWLIST` leaves a string there, which the verifier can't see and the VM refuses.
        let mut written = chunk_of("return [...]", Detail::Full);
        let main = read_chunk(&written, u64::MAX).unwrap();
        let newlist = main
            .code
            .iter()
            .find(|&&word| {
                matches!(
                    Instruction::decode(word),
                    Ok(Instruction::NewList { dst: 0, .. })
                )
            })
            .unwrap();
        let at = written
            .windows(4)
            .position(|word| word == newlist.to_le_bytes())
            .unwrap();
        let repr = Instruction::Repr { dst: 0, src: 0 }.encode().to_le_bytes();
        written[at..at + 4].copy_from_slice(&repr);
        let mut vm = Vm::with_seed(0).unwrap();
        let function = vm.load_binary(&written, b"=t", None).unwrap();
        assert_eq!(vm.call(function, &[]), Err(Error::InvalidCode));
        chunk(&written);
    }

    #[test]
    fn holds_a_stale_handle_alone_to_be_a_bug() {
        let mut heap = Heap::with_seed(0);
        let table = heap.create_table(0, 0).unwrap();
        heap.release(table).unwrap();
        let error = heap.release(table).unwrap_err();
        assert!(stale(&error));
        assert!(!stale(&Error::InvalidCode));
        assert!(!stale(&Error::MemoryLimit { limit: 1 }));
    }

    #[test]
    fn passes_every_generated_chunk() {
        for seed in 0..200 {
            chunk(&generate(&mut Source::from_seed(seed)));
        }
    }

    #[test]
    fn writes_verified_chunks_named_fuzz_of_both_details_from_generated_programs() {
        let mut details = [0; 2];
        for seed in 0..200 {
            let written = generate(&mut Source::from_seed(seed));
            let main = read_chunk(&written, u64::MAX).unwrap();
            assert_eq!(verify(&main), Ok(()));
            let stripped = &*main.debug.source == b"=?";
            let name: &[u8] = if stripped { b"=?" } else { b"=fuzz" };
            let mut pending = vec![&main];
            while let Some(prototype) = pending.pop() {
                assert_eq!(&*prototype.debug.source, name);
                pending.extend(&prototype.children);
            }
            details[usize::from(stripped)] += 1;
        }
        assert_eq!(details, [148, 52]);
    }

    #[test]
    fn writes_the_chunk_that_string_dump_writes_for_the_function_load_gives() {
        let source = "local function f() return function() return 1 end end return f";
        let mut vm = Vm::with_seed(0).unwrap();
        let function = vm.load_text(source.as_bytes(), b"=fuzz", None).unwrap();
        for detail in [Detail::Full, Detail::Stripped] {
            assert_eq!(
                vm.dump(function, detail).unwrap(),
                Some(chunk_of(source, detail))
            );
        }
    }

    #[test]
    fn writes_the_chunk_of_the_first_program_that_compiles() {
        let programs = ["goto a", "x = = 1", "return 2", "return 3"].map(str::to_owned);
        let written = first_chunk(programs.into_iter(), Detail::Full);
        assert_eq!(written, chunk_of("return 2", Detail::Full));
        assert_ne!(written, chunk_of("return 3", Detail::Full));
    }

    #[test]
    fn writes_the_chunk_of_an_empty_prototype_when_no_program_compiles() {
        let mut empty = Prototype::default();
        empty.debug.source = std::sync::Arc::from(&b"=fuzz"[..]);
        let written = first_chunk(std::iter::repeat_with(|| "goto a".to_owned()), Detail::Full);
        assert_eq!(written, write_chunk(&empty, Detail::Full));
        // The sixteenth program would compile, but the generator stops after the first fifteen.
        let programs = std::iter::repeat_n("goto a".to_owned(), 16).chain(["return".to_owned()]);
        assert_eq!(first_chunk(programs, Detail::Full), written);
        let programs = std::iter::repeat_n("goto a".to_owned(), 15).chain(["return".to_owned()]);
        assert_eq!(
            first_chunk(programs, Detail::Full),
            chunk_of("return", Detail::Full)
        );
    }

    #[test]
    fn compiles_each_program_but_one_with_an_error_or_past_the_length_limit() {
        assert!(compiled(b"return 1").is_some());
        assert!(compiled(b"return '").is_none());
        assert!(compiled(b"x = = 1").is_none());
        assert!(compiled(b"goto a").is_none());
        let limit = usize::try_from(Limits::default().source_len).unwrap();
        assert!(compiled(&vec![b' '; limit + 1]).is_none());
        assert!(compiled(generate_program(&mut Source::from_seed(0)).as_bytes()).is_some());
    }

    #[test]
    fn agrees_on_a_function_for_a_chunk_read_and_an_error_for_one_refused() {
        let mut vm = Vm::with_seed(0).unwrap();
        let valid = chunk_of("return 1", Detail::Full);
        let read = read_chunk(&valid, u64::MAX);
        let loaded = vm.load_binary(&valid, b"=t", None);
        assert!(matches!(loaded, Ok(Value::Function(_))));
        assert!(agrees(&read, &loaded));
        let refused: Result<Prototype, ChunkError> = Err(ChunkError::NotAChunk);
        let syntax = Err(Error::Syntax(Box::from(&b"t: bad binary format"[..])));
        let memory = Err(Error::MemoryLimit { limit: 1 });
        assert!(agrees(&refused, &syntax));
        assert!(agrees(&refused, &memory));
        assert!(agrees(&read, &memory));
        assert!(!agrees(&read, &syntax));
        assert!(!agrees(&read, &Ok(Value::Integer(1))));
        assert!(!agrees(&refused, &loaded));
        assert!(!agrees(&refused, &Err(Error::InvalidCode)));
    }
}
