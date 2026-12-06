//! Invariant 7 of the language spec: an f-string gives the string that joining its text with
//! `format(v, spec)` of each field's value gives (ADR-0025: f-strings; ADR-0026: their details;
//! ADR-0061: each field is written when it is evaluated). A property test generates f-strings of
//! text and fields, each field with a value of every kind, a conversion, `=`, and a spec of the
//! format specification mini-language that may hold fields of its own, and runs each beside the
//! same text joined with `+` and `format`, through the embedding API. Both must give the same
//! string, or raise the same error, apart from the name of the variable an f-string's error gives.

use lunaferra::{Error, Lua, Options};
use lunaferra_testkit::{Config, Source};

/// The locals a field can format, each with the expression that sets it: integers, floats with
/// the infinities, NaN, and a subnormal number, strings with braces, a quote, text that isn't
/// ASCII, and a byte that isn't UTF-8, `nil`, booleans, a plain table, a table with `__tostring`,
/// and one with `__format` too.
const VALUES: [(&str, &str); 28] = [
    ("i0", "0"),
    ("i1", "42"),
    ("i2", "-7"),
    ("i3", "1234567"),
    ("i4", "9223372036854775807"),
    ("i5", "-9223372036854775807 - 1"),
    ("i6", "65"),
    ("f0", "1.5"),
    ("f1", "-0.0"),
    ("f2", "0.1"),
    ("f3", "1e15"),
    ("f4", "1e400"),
    ("f5", "-1e400"),
    ("f6", "1e400 - 1e400"),
    ("f7", "123456.789"),
    ("f8", "5e-324"),
    ("f9", "1 / 3"),
    ("s0", "''"),
    ("s1", "'ab'"),
    ("s2", "'é日'"),
    ("s3", "'{x}'"),
    ("s4", "'a\"b\\xff'"),
    ("n0", "nil"),
    ("b0", "true"),
    ("b1", "false"),
    ("t0", "{}"),
    (
        "t1",
        "setmetatable({}, {__tostring = function() return 'T1' end})",
    ),
    (
        "t2",
        "setmetatable({}, {__format = function(v, spec) return '<' + spec + '>' end, \
         __tostring = function() return 'T2' end})",
    ),
];

/// The locals a field inside a spec can write: widths and precisions.
const NESTED: [(&str, &str); 4] = [("w0", "0"), ("w1", "7"), ("w2", "12"), ("p1", "3")];

/// The pieces of text between fields, as an f-string writes them, with each brace doubled, and as
/// a plain string's text.
const TEXT: [(&str, &str); 6] = [
    ("a", "a"),
    (" ", " "),
    ("{{", "{"),
    ("}}", "}"),
    ("é", "é"),
    ("%d", "%d"),
];

/// One piece of a spec: text of the mini-language, or a field that writes one of [`NESTED`].
#[derive(Clone, Debug)]
enum SpecPiece {
    Text(String),
    Nested(usize),
}

/// A field's conversion.
#[derive(Clone, Copy, Debug)]
enum Conversion {
    None,
    Str,
    Repr,
}

/// One part of an f-string.
#[derive(Clone, Debug)]
enum Part {
    /// The text at this index of [`TEXT`].
    Text(usize),
    /// A field of the value at `value` in [`VALUES`], with `=` when `debug` is set, its
    /// conversion, and its spec, if it has `:`.
    Field {
        value: usize,
        debug: bool,
        conversion: Conversion,
        spec: Option<Vec<SpecPiece>>,
    },
}

/// Returns a number below `bound` from `source`, as a `usize`.
fn below(source: &mut Source, bound: usize) -> usize {
    let bound = u64::try_from(bound).expect("a bound fits");
    usize::try_from(source.below(bound)).expect("a choice below a usize fits")
}

/// Returns one of `choices` from `source`, the first when the choice is 0.
fn pick<'c>(source: &mut Source, choices: &[&'c str]) -> &'c str {
    choices[below(source, choices.len())]
}

/// Returns the type letters that suit the value at `value` in [`VALUES`] most of the time, and
/// any type letter otherwise, so that some specs are errors.
fn kind(source: &mut Source, value: usize) -> &'static str {
    let name = VALUES[value].0;
    let all = [
        "", "b", "c", "d", "o", "x", "X", "n", "e", "E", "f", "F", "g", "G", "%", "s",
    ];
    match (below(source, 4), name.as_bytes()[0]) {
        (0, _) => pick(source, &all),
        (_, b'i') => pick(
            source,
            &["", "d", "x", "b", "o", "X", "n", "c", "e", "f", "%"],
        ),
        (_, b'f') => pick(source, &["", "f", "e", "g", "G", "%", "F", "E", "n"]),
        _ => pick(source, &["", "s"]),
    }
}

/// Returns a spec for the value at `value` in [`VALUES`]: each part of the mini-language, in its
/// order, chosen or left out, with the width and the precision written as digits or as fields.
fn spec(source: &mut Source, value: usize) -> Vec<SpecPiece> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    if below(source, 3) == 1 {
        text.push_str(pick(source, &["*", " ", "0", "★", "_"]));
        text.push_str(pick(source, &["<", ">", "^", "="]));
    } else if below(source, 3) == 1 {
        text.push_str(pick(source, &["<", ">", "^", "="]));
    }
    if below(source, 3) == 1 {
        text.push_str(pick(source, &["+", "-", " "]));
    }
    for flag in ["z", "#", "0"] {
        if below(source, 6) == 1 {
            text.push_str(flag);
        }
    }
    count(source, &mut pieces, &mut text);
    if below(source, 4) == 1 {
        text.push_str(pick(source, &[",", "_"]));
    }
    if below(source, 2) == 1 {
        text.push('.');
        count(source, &mut pieces, &mut text);
        if text.ends_with('.') {
            text.push_str(&below(source, 21).to_string());
        }
    }
    text.push_str(kind(source, value));
    pieces.push(SpecPiece::Text(text));
    pieces
}

/// Adds a width or a precision to a spec from `source`: none, digits in `text`, or a field that
/// ends the text so far.
fn count(source: &mut Source, pieces: &mut Vec<SpecPiece>, text: &mut String) {
    match below(source, 3) {
        0 => {}
        1 => text.push_str(&below(source, 13).to_string()),
        _ => {
            pieces.push(SpecPiece::Text(std::mem::take(text)));
            pieces.push(SpecPiece::Nested(below(source, NESTED.len())));
        }
    }
}

/// Returns an f-string's parts from `source`: up to 8 pieces of text and fields, each part chosen
/// after a choice to add another, so that the case shrinks part by part.
fn generate(source: &mut Source) -> Vec<Part> {
    let mut parts = Vec::new();
    while parts.len() < 8 && source.below(5) != 0 {
        if source.below(3) == 0 {
            parts.push(Part::Text(below(source, TEXT.len())));
            continue;
        }
        let value = below(source, VALUES.len());
        let debug = source.below(5) == 0;
        let conversion = match source.below(5) {
            0 => Conversion::Str,
            1 => Conversion::Repr,
            _ => Conversion::None,
        };
        let spec = (source.below(3) != 0).then(|| spec(source, value));
        parts.push(Part::Field {
            value,
            debug,
            conversion,
            spec,
        });
    }
    parts
}

/// Returns the spec's text as an f-string writes it, and as an expression that joins its text
/// with `format` of each nested field.
fn spec_source(pieces: &[SpecPiece]) -> (String, String) {
    let mut written = String::new();
    let mut joined = vec!["''".to_owned()];
    for piece in pieces {
        match piece {
            SpecPiece::Text(text) => {
                written.push_str(text);
                joined.push(format!("'{text}'"));
            }
            SpecPiece::Nested(index) => {
                let name = NESTED[*index].0;
                written.push_str(&format!("{{{name}}}"));
                joined.push(format!("format({name})"));
            }
        }
    }
    (written, joined.join(" + "))
}

/// Returns the f-string of `parts`, and the expression that joins their text with `format` of
/// each field's value, which the f-string must equal.
fn sources(parts: &[Part]) -> (String, String) {
    let mut written = String::from("f\"");
    let mut joined = vec!["''".to_owned()];
    for part in parts {
        match part {
            Part::Text(index) => {
                let (text, plain) = TEXT[*index];
                written.push_str(text);
                joined.push(format!("'{plain}'"));
            }
            Part::Field {
                value,
                debug,
                conversion,
                spec,
            } => {
                let name = VALUES[*value].0;
                written.push('{');
                written.push_str(name);
                if *debug {
                    written.push('=');
                    joined.push(format!("'{name}='"));
                }
                // `=` with no conversion and no spec writes the value as `!r` does.
                let converted = match (conversion, debug, spec) {
                    (Conversion::Str, ..) => format!("tostring({name})"),
                    (Conversion::Repr, ..) | (Conversion::None, true, None) => {
                        format!("repr({name})")
                    }
                    (Conversion::None, ..) => name.to_owned(),
                };
                match conversion {
                    Conversion::None => {}
                    Conversion::Str => written.push_str("!s"),
                    Conversion::Repr => written.push_str("!r"),
                }
                match spec {
                    Some(pieces) => {
                        let (text, expression) = spec_source(pieces);
                        written.push(':');
                        written.push_str(&text);
                        joined.push(format!("format({converted}, {expression})"));
                    }
                    None => joined.push(format!("format({converted})")),
                }
                written.push('}');
            }
        }
    }
    written.push('"');
    (written, joined.join(" + "))
}

/// Returns the chunk that sets every local, then runs the f-string of `parts` and the joined form
/// of it, each in a protected call on the same line, so that their errors give the same position,
/// and returns whether each succeeded, with its string or its error's message, without the
/// variable name an f-string's error gives. Each byte past 127 is written as `\` and its code, so
/// that the text converts to a Rust string.
fn chunk(parts: &[Part]) -> String {
    let (written, joined) = sources(parts);
    let locals: String = VALUES
        .iter()
        .chain(&NESTED)
        .map(|(name, value)| format!("local {name} = {value}\n"))
        .collect();
    format!(
        "{locals}\
         local function repr(v)\n\
           if type(v) == 'string' then return string.format('%q', v) end\n\
           return tostring(v)\n\
         end\n\
         local function plain(ok, result)\n\
           if not ok then result = string.gsub(result, ' %(%a+ \\'[%w_]+\\'%)$', '') end\n\
           local function code(c) return '\\\\' + tostring(string.byte(c)) end\n\
           return ok, (string.gsub(result, '[\\128-\\255]', code))\n\
         end\n\
         local ok, written = plain(pcall(function() return {written} end)) \
         local same, joined = plain(pcall(function() return {joined} end))\n\
         return ok, written, same, joined"
    )
}

/// Runs the chunk of `parts` in a new state with hash seed 0, and returns what it returns.
fn run(parts: &[Part]) -> Result<(bool, String, bool, String), Error> {
    let source = chunk(parts);
    Lua::new(Options::default().hash_seed(0))?
        .load(&source)
        .eval()
}

/// Checks that the f-string of `parts` gives what its joined form gives.
fn agrees(parts: &[Part]) -> Result<(), String> {
    let (written, joined) = sources(parts);
    let ran = run(parts).map_err(|error| format!("{written}: {error}"))?;
    let (ok, text, same, expected) = ran;
    if (ok, &text) == (same, &expected) {
        Ok(())
    } else {
        Err(format!(
            "{written} gave {ok} {text:?}, and {joined} gave {same} {expected:?}"
        ))
    }
}

#[test]
fn an_f_string_gives_its_text_joined_with_format_of_each_field() {
    Config::default()
        .with_cases(2_000)
        .assert(generate, |parts| agrees(parts));
}

#[test]
fn the_property_holds_for_fields_that_fail_and_for_nested_specs() {
    let field = |value, conversion, spec: &[SpecPiece]| Part::Field {
        value,
        debug: false,
        conversion,
        spec: Some(spec.to_vec()),
    };
    let text = |text: &str| SpecPiece::Text(text.to_owned());
    for parts in [
        vec![field(
            7,
            Conversion::None,
            &[text(">"), SpecPiece::Nested(1), text(".2f")],
        )],
        vec![field(25, Conversion::None, &[text(">5")])],
        vec![field(7, Conversion::None, &[text("d")])],
        vec![field(27, Conversion::Repr, &[text(">4")])],
        vec![
            Part::Text(2),
            field(17, Conversion::Str, &[]),
            Part::Text(3),
        ],
    ] {
        assert_eq!(agrees(&parts), Ok(()), "{parts:?}");
    }
}

#[test]
fn a_nested_spec_gives_what_format_gives_for_the_same_spec() {
    let mut lua = Lua::new(Options::default().hash_seed(0)).expect("a state");
    for (x, w, p) in [
        ("3.14159", 9, 2),
        ("-2.5", 0, 0),
        ("1e400", 6, 3),
        ("42", 10, 4),
        ("5e-324", 30, 20),
    ] {
        let source = format!(
            "local x, w, p = {x}, {w}, {p} \
             return f\"{{x:>{{w}}.{{p}}f}}\", \
             format(x, '>' + tostring(w) + '.' + tostring(p) + 'f')"
        );
        let (written, formatted): (String, String) =
            lua.load(&source).eval().expect("the chunk runs");
        assert_eq!(written, formatted, "{source}");
    }
}
