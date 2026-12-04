//! The targets that check `lunaferra-syntax`: `lexer`, which checks that the tokens and trivia of
//! every input give it back, and `parser`, which checks that the lossless tree of every input gives
//! it back, that the compact tree is built for exactly the inputs with no error, and that
//! `lunaferra-compiler` resolves the names of each compact tree, and compiles it, the same way
//! every time.
//!
//! Both read each input under [`Limits::default`], the limits of a sandbox, because the fuzzer's
//! inputs stand for scripts that a host doesn't trust. An input longer than those limits allow
//! must be refused for its length, and gets no other check. The parser reads at most
//! [`MAX_DEPTH`](lunaferra_syntax::MAX_DEPTH) levels of nesting, so no input can make it overflow
//! the stack, which would crash the child process instead of panicking.
//!
//! Each check that fails panics with a message that says what went wrong, which the fuzzer
//! reports and `--replay` prints. Every check goes through [`check`], so the code that panics is
//! one line that a test reaches, and the targets hold no branch that only a bug could take.

use std::fmt;

use lunaferra_compiler::{compile, resolve};
use lunaferra_syntax::{
    CompactTree, Error, Event, Lexed, Limits, Origin, SourceId, SyntaxTree, TokenKind, diagnostics,
    lex, parse,
};

/// Lexes `input` both as a string and as a file, and checks that the spans of its tokens and their
/// trivia cover it from start to end, in order, with no gap and no overlap, so that writing them
/// out gives back the input byte for byte. It also checks that the last token is the end of the
/// input, and that each lexical error lies within it.
pub(crate) fn lexer(input: &[u8]) {
    for origin in [Origin::String, Origin::File] {
        let Some(lexed) = lexed(input, origin) else {
            return;
        };
        let len = length(input);
        let mut end = 0;
        for token in lexed.tokens() {
            let leading = lexed.leading(token).iter().map(|trivia| trivia.span);
            let trailing = lexed.trailing(token).iter().map(|trivia| trivia.span);
            for span in leading.chain([token.span]).chain(trailing) {
                check(
                    span.start == end && span.start <= span.end,
                    format_args!(
                        "{origin:?}: {span:?} doesn't start at {end}, where the one before ends"
                    ),
                );
                end = span.end;
            }
        }
        let last = lexed.tokens().last();
        check(
            end == len
                && last
                    .is_some_and(|token| token.kind == TokenKind::Eof && token.span.start == len),
            format_args!("{origin:?}: the tokens end at {end} with {last:?}, not at {len}"),
        );
        for error in lexed.errors() {
            check(
                error.span.start <= error.span.end && error.span.end <= len,
                format_args!("{origin:?}: {error:?} lies outside the input of {len} bytes"),
            );
        }
    }
}

/// Lexes `input` as a string, as `load` reads one, parses it, and checks that the lossless tree
/// built from the events gives back the input byte for byte. It also checks that each diagnostic,
/// and each edit of the fixes it offers, lies within the input, that the compact tree is built
/// exactly when the input has no lexical or syntax error, and that resolving the compact tree's
/// names twice, and compiling it twice, give the same result or the same compile error.
pub(crate) fn parser(input: &[u8]) {
    let Some(lexed) = lexed(input, Origin::String) else {
        return;
    };
    let len = length(input);
    let events = parsed(input, &lexed);
    let tree = SyntaxTree::build(input, &lexed, &events);
    check(
        tree.as_ref().is_ok_and(|tree| tree.root().text() == input),
        format_args!(
            "the events make no tree that gives back the input: {:?}",
            tree.as_ref().err()
        ),
    );
    let diagnostics = diagnostics(&lexed, &events);
    for diagnostic in &diagnostics {
        let edits = diagnostic.fixes.iter().flat_map(|fix| &fix.edits);
        for span in edits.map(|edit| edit.span).chain([diagnostic.span]) {
            check(
                span.start <= span.end && span.end <= len,
                format_args!("{span:?} of {diagnostic:?} lies outside the input of {len} bytes"),
            );
        }
    }
    let compact = CompactTree::build(input, &lexed, &events);
    check(
        compact.is_ok() == diagnostics.is_empty(),
        format_args!(
            "the compact tree gives {:?} for an input with {} errors",
            compact.as_ref().err(),
            diagnostics.len()
        ),
    );
    if let Ok(tree) = &compact {
        let first = resolve(input, &lexed, tree);
        check(
            first == resolve(input, &lexed, tree),
            format_args!("resolving the names twice gives two results, the first {first:?}"),
        );
        let compiled = compile(input, &lexed, tree);
        check(
            compiled == compile(input, &lexed, tree),
            format_args!(
                "compiling twice gives two results, the first {:?}",
                compiled.as_ref().err()
            ),
        );
    }
}

/// Lexes `input` as `origin` says, under the default limits. Returns `None` for an input longer
/// than they allow, after checking that `lex` refused it for its length, and checks that `lex`
/// reads every shorter input.
pub(crate) fn lexed(input: &[u8], origin: Origin) -> Option<Lexed> {
    let limits = Limits::default();
    let lexed = lex(input, SourceId::new(0), origin, &limits);
    // An input too long for a `u64` is far too long for the limit as well.
    let len = u64::try_from(input.len()).unwrap_or(u64::MAX);
    let too_long = len > u64::from(limits.source_len);
    let refused = matches!(lexed, Err(Error::SourceTooLong { .. }));
    check(
        (lexed.is_ok(), refused) == (!too_long, too_long),
        format_args!(
            "lex gives {:?} for an input of {len} bytes, under a limit of {}",
            lexed.as_ref().err(),
            limits.source_len
        ),
    );
    lexed.ok()
}

/// The length of `input`, which `lex` has read, so it fits in a `u32`.
pub(crate) fn length(input: &[u8]) -> u32 {
    u32::try_from(input.len()).unwrap_or(u32::MAX)
}

/// Parses `input`, whose tokens are `lexed`, and checks that it reads within the budget of the
/// default limits that `lexed` was lexed under: 176 bytes for each byte of a 16 MB source, which
/// an input far shorter than that should never pass (ADR-0042).
pub(crate) fn parsed(input: &[u8], lexed: &Lexed) -> Vec<Event> {
    let events = parse(input, lexed);
    check(
        events.is_ok(),
        format_args!(
            "parse gives {:?} for an input of {} bytes",
            events.as_ref().err(),
            input.len()
        ),
    );
    events.unwrap_or_default()
}

/// Panics with `failure` unless `holds`, which fails the input.
pub(crate) fn check(holds: bool, failure: fmt::Arguments<'_>) {
    assert!(holds, "{failure}");
}

#[cfg(test)]
mod tests {
    use lunaferra_syntax::Limits;
    use lunaferra_testkit::{Source, generate_program};

    use super::{check, lexer, parser};

    /// An input one byte longer than the default limit allows.
    fn too_long() -> Vec<u8> {
        let limit = usize::try_from(Limits::default().source_len).unwrap();
        vec![b' '; limit + 1]
    }

    #[test]
    fn lexer_passes_tokens_trivia_a_first_line_and_a_lexical_error() {
        lexer(b"#!/usr/bin/env lunaferra\nlocal s = [==[\nlong]==] -- a comment\nx = 0x1p4 + 'a\\z\n  b'");
        lexer(b"x = \"unfinished\n");
        lexer(b"");
    }

    #[test]
    fn lexer_passes_an_input_longer_than_the_limit_after_checking_it_is_refused() {
        lexer(&too_long());
    }

    #[test]
    fn parser_passes_a_valid_input_and_one_with_errors_and_fixes() {
        parser(b"local function f(...) return f\"{...}\" if x else [1, 2] end\n");
        parser(b"x = = 1\nif a ~= b then\nx = 'unfinished\n");
        parser(b"");
    }

    #[test]
    fn parser_passes_an_input_longer_than_the_limit_after_checking_it_is_refused() {
        parser(&too_long());
    }

    #[test]
    fn both_targets_pass_every_generated_program() {
        for seed in 0..200 {
            let program = generate_program(&mut Source::from_seed(seed));
            lexer(program.as_bytes());
            parser(program.as_bytes());
        }
    }

    #[test]
    fn check_passes_when_its_condition_holds() {
        check(true, format_args!("unused"));
    }

    #[test]
    #[should_panic(expected = "the tokens end at 3")]
    fn check_panics_with_its_message_when_its_condition_fails() {
        check(false, format_args!("the tokens end at {}", 3));
    }
}
