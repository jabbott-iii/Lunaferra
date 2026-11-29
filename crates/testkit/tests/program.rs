//! Tests of the program generator through the public API: that a seed writes the same program
//! every time, the same one a property test's case with that seed gets, that a failing program
//! shrinks to the empty one, and that the programs hold every statement and expression.
//!
//! That every program is valid is checked where the parser is, by
//! `accepts_every_generated_program_of_every_statement_and_expression` in
//! `crates/syntax/tests/parser.rs`, because this crate depends on no other.

use lunaferra_testkit::{Config, Source, generate_program};

/// Fails every case.
fn never(_: &String) -> bool {
    false
}

#[test]
fn writes_the_same_program_from_the_same_seed() {
    for seed in 0..100 {
        assert_eq!(
            generate_program(&mut Source::from_seed(seed)),
            generate_program(&mut Source::from_seed(seed))
        );
    }
}

#[test]
fn writes_the_program_that_a_property_tests_case_gets_from_the_same_seed() {
    let failure = Config::default()
        .with_seed(41)
        .with_shrink_limit(0)
        .check(generate_program, never)
        .unwrap_err();
    assert_eq!(failure.seed, 41);
    assert_eq!(
        failure.original,
        generate_program(&mut Source::from_seed(41))
    );
}

#[test]
fn shrinks_a_failing_program_to_the_empty_one() {
    let failure = Config::default()
        .check(generate_program, never)
        .unwrap_err();
    assert_eq!(failure.shrunk, "");
}

/// A piece of each statement, with a `local` attribute and a `;` after a statement.
const STATEMENTS: [&str; 24] = [
    " = ",
    "::",
    "goto ",
    "break",
    "local ",
    "<const> ",
    " <const>",
    "do\n",
    "while ",
    "repeat\n",
    "until ",
    "if ",
    "elseif ",
    "else\n",
    "for ",
    " in ",
    "function ",
    "local function ",
    "global function ",
    "global *",
    "global <const> *",
    "nonlocal ",
    "return",
    ";\n",
];

/// Each binary operator, with the line break that may come after an operator, and each unary one.
const OPERATORS: [&str; 30] = [
    " or ", " and ", " < ", " <= ", " > ", " >= ", " == ", " != ", " in ", " not in ", " is ",
    " is not ", " | ", " ^ ", " & ", " << ", " >> ", " + ", " - ", " * ", " / ", " // ", " % ",
    " ** ", " <\n ", "- ", "+ ", "~ ", "# ", "not ",
];

/// A piece of each other expression: conditionals, constructors, f-strings, functions, literals,
/// and the suffixes of a prefix expression.
const EXPRESSIONS: [&str; 27] = [
    " if ",
    " else ",
    "{",
    "] = ",
    "] + [ ]",
    "[ ",
    ",)",
    "f\"a",
    "{(",
    "=}",
    "!r",
    ":>{(",
    ")}.2",
    "{{b}}",
    "function(",
    "...",
    "nil",
    "true",
    "false",
    "12",
    "0x1p4",
    "'s'",
    "[==[\nlong]==]",
    " 'arg'",
    "()",
    ":",
    ".",
];

#[test]
fn writes_every_statement_and_expression_within_2000_programs() {
    let programs: Vec<String> = (0..2000)
        .map(|seed| generate_program(&mut Source::from_seed(seed)))
        .collect();
    for piece in STATEMENTS.into_iter().chain(OPERATORS).chain(EXPRESSIONS) {
        assert!(
            programs.iter().any(|program| program.contains(piece)),
            "no program holds {piece:?}"
        );
    }
}
