//! Hostile-input tests of name resolution: the upvalue limit and one under it, nesting at the
//! parser's limit, chains as long as a source allows, and sources large enough that a step taking
//! time in proportion to the square of their size would not finish.
//!
//! The messages of the upvalue limit are the ones PUC-Rio Lua 5.5.1 printed on 2026-11-30 for the
//! same sources, loaded with `load(source, "=input")`.

use lunaferra_compiler::{
    Binding, Error, ErrorKind, Meaning, Place, Resolution, Slot, UpvalueSource, VarId, resolve,
};
use lunaferra_syntax::{CompactTree, Event, Limits, Near, Origin, SourceId, lex, parse};

/// Resolves `source`, which must have no syntax error.
fn resolved(source: &str) -> Result<Resolution, Error> {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    resolve(bytes, &lexed, &tree)
}

/// Returns the error's message as `load` will write it, after the chunk name `input`.
fn message(error: &Error) -> String {
    format!("input:{}: {error}", error.line)
}

/// Returns a chunk whose function `g`, nested in `h`, names `count` locals of the chunk and of
/// `h`, `a1` to `a<count>`, one per line, and then `tail`: 150 locals of the chunk and the rest of
/// `h`, as no function may have more than 200.
fn upvalues(count: usize, tail: &str) -> String {
    let local = |at: usize| format!("local a{at} = {at}");
    let outer: Vec<String> = (1..=150).map(local).collect();
    let inner: Vec<String> = (151..=count).map(local).collect();
    let uses: Vec<String> = (1..=count).map(|at| format!("a{at}")).collect();
    format!(
        "{}\nlocal function h()\n{}\n  local function g()\n    return {}{tail}\n  end\nend",
        outer.join("\n"),
        inner.join("\n"),
        uses.join(" +\n"),
    )
}

#[test]
fn a_function_with_255_upvalues_resolves() {
    let resolution = resolved(&upvalues(255, "")).expect("255 upvalues are allowed");
    let g = &resolution.functions()[1].1;
    assert_eq!(g.upvalues.len(), 255);
    assert_eq!(g.upvalues[254].source, UpvalueSource::Local);
    assert_eq!(&*resolution[g.upvalues[254].var].name, b"a255");
}

#[test]
fn a_256th_upvalue_is_puc_rio_s_error_near_the_token_after_its_name() {
    let error = resolved(&upvalues(256, "")).expect_err("256 upvalues are too many");
    assert_eq!(
        message(&error),
        "input:515: too many upvalues (limit is 255) in function at line 258 near 'end'"
    );
    assert_eq!(error.kind, ErrorKind::TooManyUpvalues { line_defined: 258 });
    assert_eq!(error.near, Some(Near::Text(b"end".to_vec())));
    let error = resolved(&upvalues(256, " 'str'")).expect_err("256 upvalues are too many");
    assert_eq!(
        message(&error),
        "input:514: too many upvalues (limit is 255) in function at line 258 near ''str''"
    );
}

#[test]
fn env_as_a_256th_upvalue_is_the_same_error() {
    let local = |at: usize| format!("local a{at} = {at}");
    let outer: Vec<String> = (1..=150).map(local).collect();
    let inner: Vec<String> = (151..=255).map(local).collect();
    let uses: Vec<String> = (1..=255).map(|at| format!("a{at}")).collect();
    let source = format!(
        "{}\nlocal function h()\n{}\n  local function g()\n    return {} + print\n  end\nend",
        outer.join("\n"),
        inner.join("\n"),
        uses.join(" + "),
    );
    let error = resolved(&source).expect_err("256 upvalues are too many");
    assert_eq!(
        message(&error),
        "input:259: too many upvalues (limit is 255) in function at line 257 near 'end'"
    );
}

#[test]
fn an_intermediate_function_past_the_limit_is_the_one_the_error_names() {
    // `g` names 150 locals of the chunk and 150 of `p`, which reach it through `h`, so `h` reaches
    // the limit first, at `b128`, its 256th upvalue.
    let a: Vec<String> = (1..=150).map(|at| format!("local a{at} = {at}")).collect();
    let b: Vec<String> = (1..=150)
        .map(|at| format!("  local b{at} = {at}"))
        .collect();
    let uses: Vec<String> = (1..=150).map(|at| format!("a{at} + b{at}")).collect();
    let source = format!(
        "{}\nlocal function p()\n{}\n  local function h()\n    local function g()\n      return {}\n    end\n  end\nend",
        a.join("\n"),
        b.join("\n"),
        uses.join(" +\n"),
    );
    let error = resolved(&source).expect_err("300 upvalues are too many");
    assert_eq!(
        message(&error),
        "input:431: too many upvalues (limit is 255) in function at line 302 near '+'"
    );
}

#[test]
fn a_running_closure_as_a_256th_upvalue_is_the_same_error() {
    // `f` is self-recursive, so `g` gets it from `f`'s running closure, as its 256th upvalue.
    let a: Vec<String> = (1..=150).map(|at| format!("local a{at} = {at}")).collect();
    let b: Vec<String> = (1..=105)
        .map(|at| format!("  local b{at} = {at}"))
        .collect();
    let uses: Vec<String> = (1..=150)
        .map(|at| format!("a{at}"))
        .chain((1..=105).map(|at| format!("b{at}")))
        .collect();
    let source = format!(
        "{}\nlocal function f()\n{}\n  local function g()\n    return {} + f()\n  end\nend",
        a.join("\n"),
        b.join("\n"),
        uses.join(" + "),
    );
    let error = resolved(&source).expect_err("256 upvalues are too many");
    assert_eq!(
        message(&error),
        "input:258: too many upvalues (limit is 255) in function at line 257 near '('"
    );
}

#[test]
fn a_break_outside_a_loop_in_a_tree_built_without_its_error_resolves() {
    // The parser reports `break outside loop`, but the compact tree checks only the shape of its
    // nodes, so events without that error still build a tree.
    let source = b"x = 1 break print(x)";
    let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())
        .expect("the source lexes");
    let events: Vec<Event> = parse(source, &lexed)
        .expect("the source reads within the budget")
        .into_iter()
        .filter(|event| !matches!(event, Event::Error(_)))
        .collect();
    let tree = CompactTree::build(source, &lexed, &events).expect("the events build a tree");
    let resolution = resolve(source, &lexed, &tree).expect("the names resolve");
    assert_eq!(resolution.chunk().locals.len(), 1);
}

/// Returns the source that nests `open` and `close` around `middle` as deep as the parser
/// accepts, at most `deepest` times, and how deep that is.
fn deepest(open: &str, middle: &str, close: &str, deepest: usize) -> (String, usize) {
    (0..=deepest)
        .rev()
        .map(|depth| {
            (
                format!("{}{middle}{}", open.repeat(depth), close.repeat(depth)),
                depth,
            )
        })
        .find(|(source, _)| {
            let bytes = source.as_bytes();
            lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).is_ok_and(|lexed| {
                CompactTree::build(
                    bytes,
                    &lexed,
                    &parse(bytes, &lexed).expect("the source reads within the budget"),
                )
                .is_ok()
            })
        })
        .expect("a source with no nesting parses")
}

#[test]
fn an_upvalue_passes_through_every_level_of_nested_functions_the_parser_accepts() {
    let (body, depth) = deepest("local function f() ", "return x ", "end ", 197);
    assert_eq!(depth, 195);
    let source = format!("local x = 1 {body}");
    let resolution = resolved(&source).expect("the names resolve");
    let functions = resolution.functions();
    assert_eq!(functions.len(), depth);
    assert_eq!(functions[0].1.upvalues[0].source, UpvalueSource::Local);
    for (_, scope) in &functions[1..] {
        assert_eq!(scope.upvalues[0].source, UpvalueSource::Upvalue(0));
    }
    let x = functions[0].1.upvalues[0].var;
    let read =
        u32::try_from(source.find("return x").expect("the source returns x") + 7).expect("short");
    assert_eq!(
        resolution.meaning(read),
        Some(Meaning::Bound(Binding::Variable(Place {
            var: x,
            slot: Slot::Upvalue(0),
            check: false
        })))
    );
}

#[test]
fn chains_of_100_000_operators_fields_and_calls_resolve_without_recursion() {
    for unit in ["a + ", "a.", "a()."] {
        let source = format!("x = {}b", unit.repeat(100_000));
        let resolution = resolved(&source).expect("the names resolve");
        // The chain's first name, at byte 4, is the first operand of its innermost node.
        assert!(
            matches!(resolution.meaning(4), Some(Meaning::Global { .. })),
            "{unit}"
        );
    }
}

#[test]
fn nesting_at_the_parser_s_limit_resolves() {
    resolve_each_construct_at_the_parser_s_limit();
}

#[test]
fn nesting_at_the_parser_s_limit_resolves_on_a_thread_with_a_256_kb_stack() {
    // Mobile threads and browsers give smaller stacks than desktop threads, so the compiler must
    // fit one that size at the nesting limit, as the parser does (ADR-0028). A stack that
    // overflows ends the test process.
    let thread = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            resolve_each_construct_at_the_parser_s_limit();
            an_upvalue_passes_through_every_level_of_nested_functions_the_parser_accepts();
        })
        .expect("a thread starts");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

/// Checks that each construct nested as deep as the parser accepts resolves, with the depth the
/// parser's limit of 197 levels gives it: a statement in the innermost block takes one more, and a
/// function expression takes two or three.
fn resolve_each_construct_at_the_parser_s_limit() {
    for (open, middle, close, limit) in [
        ("do ", "x = y ", "end ", 195),
        ("while x do ", "x = y ", "end ", 195),
        ("if x then ", "x = y ", "end ", 195),
        ("repeat ", "x = y ", "until x ", 195),
        ("function f() ", "x = y ", "end ", 195),
        ("return function() ", "return x ", "end ", 97),
        ("local function f() ", "return x ", "end ", 195),
        ("for i = 0, 1 do ", "x = y ", "end ", 195),
        ("for k, v in t do ", "x = y ", "end ", 195),
        ("x = { y, ", "x", "} ", 195),
        ("x = f(function() ", "x = y ", "end) ", 65),
    ] {
        let (source, depth) = deepest(open, middle, close, 197);
        assert_eq!(depth, limit, "{open}");
        assert!(resolved(&source).is_ok(), "{open}");
    }
}

#[test]
fn many_function_wide_locals_and_branches_resolve_in_proportion_to_their_size() {
    // Each branch costs what it assigns, not what the function holds, so 40,000 locals and 40,000
    // `if` statements resolve as fast as either alone. Copying the set of assigned locals at each
    // branch would take 1.6 billion steps.
    let mut source = String::new();
    for at in 0..40_000 {
        source.push_str(&format!("v{at} = 1\n"));
    }
    for at in 0..40_000 {
        source.push_str(&format!("if c then w{at} = 1 else w{at} = 2 end\n"));
    }
    source.push_str("return v0, w0");
    let resolution = resolved(&source).expect("the names resolve");
    assert_eq!(resolution.chunk().locals.len(), 80_000);
}

#[test]
fn many_names_in_one_statement_and_many_labels_resolve() {
    // The parser reads at most 195 targets of an assignment and 194 names of a `global`
    // declaration with values, as PUC-Rio's does.
    let names: Vec<String> = (0..50_000).map(|at| format!("n{at}")).collect();
    let functions = vec!["function() return n0 end"; 190];
    for source in [
        format!("{} = {}", names[..190].join(", "), functions.join(", ")),
        format!("global {} = 1", names[..190].join(", ")),
        format!("global {}", names.join(", ")),
        format!("local {} = 1", names.join(", ")),
        format!("for {} in f() do end", names.join(", ")),
        format!(
            "do {} end",
            names
                .iter()
                .map(|name| format!("{name} = 1 ::{name}::"))
                .collect::<String>()
        ),
    ] {
        assert!(resolved(&source).is_ok());
    }
}

#[test]
fn many_reads_of_an_upvalue_deep_in_nested_functions_find_it_once() {
    let source = format!(
        "local x = 1 {}return {}x {}",
        "local function f() ".repeat(150),
        "x + ".repeat(100_000),
        "end ".repeat(150)
    );
    let resolution = resolved(&source).expect("the names resolve");
    assert!(
        resolution
            .functions()
            .iter()
            .all(|(_, scope)| scope.upvalues.len() == 1)
    );
}

#[test]
fn an_empty_source_has_only_the_chunk_s_env() {
    let resolution = resolved("").expect("an empty source resolves");
    assert_eq!(resolution.chunk().upvalues.len(), 1);
    assert_eq!(resolution.chunk().upvalues[0].var, VarId::ENV);
    assert_eq!(resolution.chunk().upvalues[0].source, UpvalueSource::Host);
    assert_eq!(resolution.variables().len(), 1);
    assert!(resolution.functions().is_empty());
    assert_eq!(resolution.meaning(0), None);
}
