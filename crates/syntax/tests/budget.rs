//! Tests of the budget for the memory of reading a source, through the public API: the peak charge
//! of each step of reading a short source, worked out by hand from the charges; every budget below
//! a source's peak refused, and the peak read, for sources that use each part of the syntax, and
//! budgets below the peak refused for generated programs; and the default budgets.
//!
//! A reading charges the same bytes in the same order whatever its budget, until the meter refuses
//! a charge, so a source reads under every budget at its peak charge or above, and is refused
//! under every budget below it. The smallest budget that reads a source is its peak.

use lunaferra_syntax::{CompactTree, Error, Event, Lexed, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, generate_program};

/// Returns the default limits, with a budget of `memory` bytes.
fn budget(memory: u64) -> Limits {
    let mut limits = Limits::default();
    limits.memory = memory;
    limits
}

/// Lexes `source` as a string under a budget of `memory` bytes.
fn lexed(source: &[u8], memory: u64) -> Result<Lexed, Error> {
    lex(source, SourceId::new(0), Origin::String, &budget(memory))
}

/// What reading a source gives: its events, and its compact tree, or the error that a source with
/// an error gives for it.
#[derive(Debug, PartialEq)]
struct Read {
    events: Vec<Event>,
    tree: Result<CompactTree, Error>,
}

/// Lexes `source` with `origin`, parses it, and builds its compact tree, under a budget of
/// `memory` bytes, and returns [`Error::OverBudget`] from whichever step refuses it.
fn read(source: &[u8], origin: Origin, memory: u64) -> Result<Read, Error> {
    let lexed = lex(source, SourceId::new(0), origin, &budget(memory))?;
    let events = parse(source, &lexed)?;
    let tree = match CompactTree::build(source, &lexed, &events) {
        Err(Error::OverBudget { budget }) => return Err(Error::OverBudget { budget }),
        tree => tree,
    };
    Ok(Read { events, tree })
}

/// Returns the smallest budget under which `source` reads, found by bisection.
fn peak(source: &[u8]) -> u64 {
    let (mut low, mut high) = (0, u64::from(u32::MAX));
    assert!(
        read(source, Origin::String, high).is_ok(),
        "reads within 4 GB"
    );
    while low < high {
        let middle = low + (high - low) / 2;
        if read(source, Origin::String, middle).is_ok() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

#[test]
fn reads_x_eq_1_at_the_peak_of_each_step_that_its_charges_add_up_to() {
    let source = b"x = 1";
    // Lexing: the line map's one start, 4 bytes; 4 tokens, `x`, `=`, `1`, and the end, in a list
    // of 4, at 28 bytes each, 112; and the 2 spaces, as trivia, in a list of 4 at 16 bytes, 64.
    // The peak is 180. The lexer then gives back the trivia's 2 spare places, so the tokens, the
    // trivia, and the line map hold 148.
    assert_eq!(lexed(source, 179), Err(Error::OverBudget { budget: 179 }));
    let lexed_at_180 = lexed(source, 180).expect("lexing peaks at 180 bytes");
    assert_eq!(
        parse(source, &lexed_at_180),
        Err(Error::OverBudget { budget: 180 })
    );
    // Parsing: on top of the 148, the parser reserves 8 of its own events, 2 for each token, at 8
    // bytes, 64, and 4 nodes, 1 for each token, at 16 bytes, 64. Its 18 events double that list to
    // 16 and then 32, another 64 and 128, and its 7 nodes double theirs to 8, another 64, so it
    // holds 532. Then it gives back 14 events and 1 node, 112 and 16, so it holds 404. It reserves
    // the 18 events it returns, at 16 bytes, 288, and a list of 4 node kinds at 1 byte, for the 3
    // nodes that start at `x`. The peak is 696, and the tokens and the events returned hold 436.
    let lexed_at_695 = lexed(source, 695).expect("lexing takes less");
    assert_eq!(
        parse(source, &lexed_at_695),
        Err(Error::OverBudget { budget: 695 })
    );
    let lexed_at_696 = lexed(source, 696).expect("lexing takes less");
    let events = parse(source, &lexed_at_696).expect("parsing peaks at 696 bytes");
    assert_eq!(events.len(), 18);
    assert_eq!(
        CompactTree::build(source, &lexed_at_696, &events),
        Err(Error::OverBudget { budget: 696 })
    );
    // Building the compact tree: on top of the 436, the tree's copy of the line map, 4. Counting
    // the events for the reservations takes a stack of 5 open nodes, doubled to 8 at 24 bytes,
    // 192, and a list of 4 targets' positions at 8 bytes, 32, which it frees. It reserves 1
    // statement, 60 bytes, 1 statement's id in the lists, 4, 1 expression, 64, 1 target, 40, and
    // 3 items at 24 bytes, 72, so it holds 680. Building takes a stack of 5 open nodes, doubled to
    // 8 at 40 bytes, 320; 8 bytes for the name's text; and a list of 8 ids of expressions and one
    // of 8 ids of the block's statements, at 4 bytes, 32 each. The peak is 1072.
    let lexed_at_1071 = lexed(source, 1071).expect("lexing takes less");
    let events = parse(source, &lexed_at_1071).expect("parsing takes less");
    assert_eq!(
        CompactTree::build(source, &lexed_at_1071, &events),
        Err(Error::OverBudget { budget: 1071 })
    );
    assert_eq!(peak(source), 1072);
    assert_eq!(
        read(source, Origin::String, 1072),
        read(source, Origin::String, u64::MAX)
    );
}

/// Sources that use each part of reading that charges: strings with each kind of escape,
/// f-strings with fields and format specs, long strings and comments, each statement and
/// expression, a conditional expression that becomes an `if` statement, and lexical and syntax
/// errors, each with the text it is near.
const SOURCES: &[(Origin, &str)] = &[
    (Origin::String, ""),
    (Origin::String, "x = 1"),
    (Origin::File, "#!/usr/bin/env lua\nx = 1\n"),
    (
        Origin::String,
        "local s <const> = 'a\\n\\u{7FFFFFFF}\\x41\\z\n  b' + \"q\"\n",
    ),
    (
        Origin::String,
        "x = f\"a{b!r:>8}{{c}}\\t{d=}\" + f[[t{e}]]\n",
    ),
    (Origin::String, "x = f\"{a:{w}.2}\" + f\"{f\"{b}\"}\"\n"),
    (Origin::String, "x = [==[long]==] --[[comment]]\n-- line\n"),
    (
        Origin::String,
        "function t.a:m(p, ...) return p, ... end\nlocal function g(...args) end\n",
    ),
    (Origin::String, "for i = 0, 9 do while i do break end end\n"),
    (
        Origin::String,
        "for k, v in pairs(t) do repeat goto c until v ::c:: end\n",
    ),
    (
        Origin::String,
        "x = a if b else c\ny = d if e then z = 1 end\n",
    ),
    (Origin::String, "x = y if (y if z else w) else v\n"),
    (
        Origin::String,
        "t = {1, [2] = 3, k = 4; [ [5] ]}\nl = [1, 2,]\nu = (1, 2)\nv = ()\n",
    ),
    (Origin::String, "a, b.c, d[1] = 1, 2, 3\nnonlocal h, i\n"),
    (
        Origin::String,
        "if a < b <= c then elseif not d is not e then else f() end\n",
    ),
    (
        Origin::String,
        "o:m 's'\nf {1}\nx = -#a ** 2 // 3 not in b\n",
    ),
    (
        Origin::String,
        "global function g() return end\nlocal <const> a, b <close> = 1, 2\n",
    ),
    (Origin::String, "global <const> *\ndo ;; end return 1;"),
    (Origin::String, "x = = 1\nif then end\n"),
    (Origin::String, "local x <bad> = 1\n"),
    (Origin::String, "x = 'unfinished\ny = 0x\nz = '\\q'\n"),
    (Origin::String, "x = [= y\n"),
    (Origin::String, "x = f\"\\q{a}\" + f\"a{b"),
    (Origin::String, "x = [[unfinished"),
    (Origin::String, "break\nfunction f() return ... end\n"),
    (Origin::String, "return a if b\n"),
];

#[test]
fn refuses_every_budget_below_a_sources_peak_and_reads_it_at_the_peak() {
    for &(origin, source) in SOURCES {
        let source = source.as_bytes();
        let unbounded = read(source, origin, u64::MAX).expect("reads without a budget");
        let mut memory = 0;
        let at_peak = loop {
            match read(source, origin, memory) {
                Ok(at_peak) => break at_peak,
                Err(error) => assert_eq!(
                    error,
                    Error::OverBudget { budget: memory },
                    "{}",
                    String::from_utf8_lossy(source)
                ),
            }
            memory += 1;
        };
        assert_eq!(at_peak, unbounded, "{}", String::from_utf8_lossy(source));
        assert!(read(source, origin, memory + 1).is_ok());
    }
}

#[test]
fn reads_generated_programs_at_their_peak_and_refuses_each_budget_below_it() {
    Config::default().assert(generate_program, |program| {
        let source = program.as_bytes();
        let peak = peak(source);
        // A refusal can come anywhere below the peak, so eight budgets spread below it are tried.
        for memory in (0..8).map(|eighth| peak / 8 * eighth).chain([peak - 1]) {
            let refused = read(source, Origin::String, memory);
            if refused != Err(Error::OverBudget { budget: memory }) {
                return Err(format!("{refused:?} at {memory}, below the peak of {peak}"));
            }
        }
        if read(source, Origin::String, peak) == read(source, Origin::String, u64::MAX) {
            Ok(())
        } else {
            Err(format!("reads otherwise at the peak of {peak}"))
        }
    });
}

#[test]
fn builds_no_tree_when_the_tokens_and_events_alone_pass_the_budget() {
    // The events come from a reading without a budget, so only the build counts against the
    // budget of 439 bytes: the tokens and events of `x = 1` take 436, and the tree's copy of the
    // line map 4 more.
    let source = b"x = 1";
    let unbounded = lexed(source, u64::MAX).expect("lexes");
    let events = parse(source, &unbounded).expect("parses");
    for memory in [435, 439] {
        let tight = lexed(source, memory).expect("lexing takes 180");
        assert_eq!(
            CompactTree::build(source, &tight, &events),
            Err(Error::OverBudget { budget: memory })
        );
    }
}

#[test]
fn gives_a_sandbox_176_bytes_for_each_byte_of_its_longest_source_and_trusted_code_no_budget() {
    assert_eq!(Limits::default().memory, 176 * 16 * 1024 * 1024);
    assert_eq!(Limits::default().memory, 2_952_790_016);
    assert_eq!(Limits::trusted().memory, u64::MAX);
}

#[test]
fn says_which_budget_reading_a_source_would_pass() {
    assert_eq!(
        Error::OverBudget { budget: 100 }.to_string(),
        "reading the source takes more memory than the budget of 100 bytes"
    );
}
