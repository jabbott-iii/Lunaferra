//! Tests of the compile errors that name resolution finds, each with its exact message and line.
//! The messages and lines of the errors Lunaferra shares with Lua 5.5 are the ones PUC-Rio Lua 5.5.1
//! printed on 2026-11-30 for each case's Lua 5.5 form, loaded with `load(source, "=input")`.

use lunaferra_compiler::{Declaration, Error, ErrorKind, resolve};
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};

/// Resolves `source`, which must have no syntax error, and returns its compile error.
fn error(source: &str) -> Error {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    resolve(bytes, &lexed, &tree).expect_err("the source has a compile error")
}

/// Returns the error's message as `load` will write it, after the chunk name `input`.
fn message(source: &str) -> String {
    let error = error(source);
    format!("input:{}: {error}", error.line)
}

#[test]
fn assigning_a_read_only_variable_is_puc_rio_s_error_on_the_line_of_its_name() {
    let cases = [
        (
            "local x <const> = 1\nx = 2",
            "input:2: attempt to assign to const variable 'x'",
        ),
        // The line is the name's, the last token PUC-Rio's parser used, not the `=`'s.
        (
            "local x <const> = 1\nx\n= 2",
            "input:2: attempt to assign to const variable 'x'",
        ),
        (
            "local x <const> = 1\nlocal y\ny, x\n,\ny = 1, 2, 3",
            "input:3: attempt to assign to const variable 'x'",
        ),
        (
            "local x <close> = nil\nx = 2",
            "input:2: attempt to assign to const variable 'x'",
        ),
        (
            "for i = 0, 3 do\n  i = 1\nend",
            "input:2: attempt to assign to const variable 'i'",
        ),
        // Only a generic `for` loop's first variable is read-only.
        (
            "for k, v in pairs({}) do\n  v = 1\n  k = 2\nend",
            "input:3: attempt to assign to const variable 'k'",
        ),
        (
            "global x <const> = 1\nx = 2",
            "input:2: attempt to assign to const variable 'x'",
        ),
        (
            "global <const> *\nx = 1",
            "input:2: attempt to assign to const variable 'x'",
        ),
        (
            "local function f(...args)\n  args = 1\nend",
            "input:2: attempt to assign to const variable 'args'",
        ),
        (
            "local f <const> = 1\nfunction f() end",
            "input:2: attempt to assign to const variable 'f'",
        ),
        (
            "local f <const> = 1\nfunction f\n() end",
            "input:2: attempt to assign to const variable 'f'",
        ),
        (
            "local x <const> = 1\nlocal t = {}\nt.a, x = 1, 2",
            "input:3: attempt to assign to const variable 'x'",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source), expected, "{source}");
        assert!(matches!(
            error(source).kind,
            ErrorKind::AssignToConst { .. }
        ));
        assert_eq!(error(source).near, None);
    }
}

#[test]
fn assigning_a_read_only_variable_of_an_enclosing_function_is_the_same_error() {
    // Lua 5.5 assigns the upvalue with no declaration; Lunaferra needs `nonlocal`.
    assert_eq!(
        message("local x <const> = {}\nlocal function g()\n  nonlocal x\n  x = 1\nend"),
        "input:4: attempt to assign to const variable 'x'"
    );
    assert_eq!(
        message("local x <const> = 1\nlocal function g()\n  nonlocal x\n  x = 1\nend"),
        "input:4: attempt to assign to const variable 'x'"
    );
}

#[test]
fn the_error_s_span_is_the_name_assigned() {
    let error = error("local x <const> = 1\n  x = 2");
    assert_eq!((error.span.start, error.span.end), (22, 23));
}

#[test]
fn a_nonlocal_declaration_with_no_enclosing_variable_is_an_error() {
    let cases = [
        (
            "nonlocal z",
            "input:1: no enclosing variable for nonlocal 'z'",
        ),
        (
            "function g()\n  nonlocal a, z\nend\na = 1",
            "input:2: no enclosing variable for nonlocal 'z'",
        ),
        // A local of the enclosing function must be in scope where the nested function starts.
        (
            "function g()\n  nonlocal z\nend\nlocal z = 1",
            "input:2: no enclosing variable for nonlocal 'z'",
        ),
        // A `global` declaration in between makes the name a global, not a variable.
        (
            "local z = 1\nfunction f()\n  global z\n  function g()\n    nonlocal z\n  end\nend",
            "input:5: no enclosing variable for nonlocal 'z'",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source), expected, "{source}");
    }
    let error = error("nonlocal z");
    assert_eq!(
        error.kind,
        ErrorKind::NoEnclosingVariable {
            name: b"z".to_vec()
        }
    );
    assert_eq!((error.span.start, error.span.end), (9, 10));
}

#[test]
fn a_declaration_after_the_function_s_first_use_of_its_name_is_an_error() {
    let cases = [
        (
            "x = 1\nglobal x",
            "input:2: global 'x' declared after its use on line 1",
        ),
        (
            "print(x)\n\nglobal x = 1",
            "input:3: global 'x' declared after its use on line 1",
        ),
        (
            "local x = 1\nglobal x",
            "input:2: global 'x' declared after its use on line 1",
        ),
        (
            "f()\nglobal function f() end",
            "input:2: global 'f' declared after its use on line 1",
        ),
        (
            "local y = 1\nfunction g(y)\n  nonlocal y\nend",
            "input:3: nonlocal 'y' declared after its use on line 2",
        ),
        // An earlier declaration of the name that says otherwise counts as a use.
        (
            "local x = 1\nfunction g()\n  global x\n  nonlocal x\nend",
            "input:4: nonlocal 'x' declared after its use on line 3",
        ),
        (
            "global x <const>\nglobal x",
            "input:2: global 'x' declared after its use on line 1",
        ),
        (
            "global function f() end\nglobal f <const>",
            "input:2: global 'f' declared after its use on line 1",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source), expected, "{source}");
    }
    assert_eq!(
        error("x = 1\nglobal x").kind,
        ErrorKind::DeclaredAfterUse {
            declaration: Declaration::Global,
            name: b"x".to_vec(),
            line: 1
        }
    );
}

#[test]
fn a_use_in_a_nested_function_comes_before_no_declaration() {
    // Each global function names the other inside its body, before the other's declaration.
    let bytes = b"global function a() return b() end\nglobal function b() return a() end";
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    assert!(resolve(bytes, &lexed, &tree).is_ok());
}

#[test]
fn a_global_where_env_is_a_global_is_puc_rio_s_error() {
    let cases = [
        (
            "global _ENV\nglobal x = 1",
            "input:2: _ENV is global when accessing variable 'x'",
        ),
        (
            "global _ENV\nglobal function f() end",
            "input:2: _ENV is global when accessing variable 'f'",
        ),
        // PUC-Rio reports the next two as undeclared, a rule Lunaferra doesn't keep (ADR-0026).
        (
            "global _ENV\nprint(1)",
            "input:2: _ENV is global when accessing variable 'print'",
        ),
        (
            "global _ENV\nglobal x\nx\n= 1",
            "input:3: _ENV is global when accessing variable 'x'",
        ),
        // The line of a declaration's value is the `=`'s, the last token read.
        (
            "global _ENV\nglobal x\n=\n1",
            "input:3: _ENV is global when accessing variable 'x'",
        ),
        (
            "global _ENV\nglobal x =\n1",
            "input:2: _ENV is global when accessing variable 'x'",
        ),
        (
            "global _ENV\nglobal function f\n() end",
            "input:2: _ENV is global when accessing variable 'f'",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(message(source), expected, "{source}");
    }
}

#[test]
fn the_first_error_in_the_source_is_the_one_reported() {
    assert_eq!(
        message("local x <const> = 1\nx = 2\nnonlocal z"),
        "input:2: attempt to assign to const variable 'x'"
    );
    assert_eq!(
        message("nonlocal z\nlocal x <const> = 1\nx = 2"),
        "input:1: no enclosing variable for nonlocal 'z'"
    );
    // An error inside a function body comes before one after it.
    assert_eq!(
        message("local function f()\n  nonlocal q\nend\nlocal x <const> = 1\nx = 2"),
        "input:2: no enclosing variable for nonlocal 'q'"
    );
}

#[test]
fn display_writes_the_message_without_the_line() {
    let error = error("local x <const> = 1\nx = 2");
    assert_eq!(error.to_string(), "attempt to assign to const variable 'x'");
    assert_eq!(error.message(), b"attempt to assign to const variable 'x'");
    let source: &dyn std::error::Error = &error;
    assert!(source.source().is_none());
}
