//! The text format of diagnostics and runtime errors, for people, as the [diagnostics spec]
//! describes: [`render`] writes a diagnostic's place, severity, code, and message on one line,
//! then the source line it is on with the span underlined.
//!
//! ```text
//! broken.lua:2:1: error[P0013]: 'then' expected near 'print'
//! 2 | print(x)
//!   | ^^^^^
//! ```
//!
//! The first line has the `file:line:column:` shape that editors and terminals turn into a link
//! to the place. The source is untrusted, so the text keeps a source line short and shows each
//! control character and invisible character as an escape, as [`render`] says.
//!
//! A runtime error isn't a diagnostic: its message comes first, as PUC-Rio's `lua` writes it, and
//! [`render_runtime`] writes what follows it, the place, the source line with the span underlined,
//! and the hint.
//!
//! ```text
//! lunaferra: game.lua:1: attempt to call a nil value (global 'pirnt')
//!  --> game.lua:1:1
//! 1 | pirnt("hi")
//!   | ^^^^^
//!   = hint: did you mean `print`?
//! ```
//!
//! [diagnostics spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/diagnostics.md#output-formats

use std::ops::Range;
use std::path::Path;

use lunaferra_syntax::{Diagnostic, LineMap};

/// How many bytes of a source line, at most, come before the span's start in the text.
const BEFORE: usize = 40;

/// How many bytes of a source line, at most, the text shows.
const SHOWN: usize = 100;

/// Returns `diagnostic` in the text format, ending with a line break: its place in `path`, whose
/// bytes are `source` and whose line map is `lines`, its severity, code, and message, then the
/// line its span starts on, with a caret under each character of the span on that line, or one
/// caret where an empty span is.
///
/// Columns count bytes, as [`LineMap::line_col`] does. The text shows at most 100 bytes of the
/// line, of which at most 40 come before the span, and `...` marks each end it cuts, so a source
/// of one long line can't make the text long. Bytes that aren't valid UTF-8 show as U+FFFD, the
/// replacement character. A character that a terminal wouldn't show as itself, other than a tab,
/// shows as its escape, such as `\u{1b}` for escape and `\n` for a line break in a message, so
/// neither the message nor the source line can move the terminal's cursor or change its colors.
/// A character a terminal shows two columns wide, such as `界`, gets one caret, so a caret after
/// one falls a column short.
pub(crate) fn render(
    path: &Path,
    source: &[u8],
    lines: &LineMap,
    diagnostic: &Diagnostic,
) -> String {
    let (line, column) = lines.line_col(diagnostic.span.start);
    let mut text = format!(
        "{}:{line}:{column}: {}[{}]: ",
        path.display(),
        diagnostic.severity,
        diagnostic.code
    );
    for c in diagnostic.message.chars() {
        push_shown(c, &mut text);
    }
    text.push('\n');
    text.push_str(&excerpt(
        source,
        (line, column),
        &(diagnostic.span.start..diagnostic.span.end),
    ));
    text
}

/// Returns what follows a runtime error's message in the text format, each line ending with a line
/// break, as the [`render`] of a diagnostic writes its own lines after the first.
///
/// When `span` is given, a range of offsets in `source`, the file at `path`, the text starts with
/// ` --> `, the path, and the line and column of the span's start, then shows the line it starts
/// on with the span underlined, as [`render`] shows it. When `hint` is given, `= hint:` and the
/// hint follow, with the `=` under the bars before the source line, or after two spaces when
/// there is none. With neither, the text is empty.
///
/// The line and column are the span's, counted as [`render`] counts them, which can differ from
/// the line in the message: that is the line of the instruction that raised the error, and the
/// span can be an operand on a line of its own.
pub(crate) fn render_runtime(
    path: &Path,
    source: &[u8],
    span: Option<Range<u32>>,
    hint: Option<&str>,
) -> String {
    // A source too long for a line map is one `run` never loads, as the lexer refuses it.
    let place = span.and_then(|span| {
        LineMap::new(source)
            .ok()
            .map(|lines| (lines.line_col(span.start), span))
    });
    let (mut text, blank) = match place {
        Some(((line, column), span)) => {
            let blank = blank_gutter(line);
            let place = format!("{blank}--> {}:{line}:{column}\n", path.display());
            (place + &excerpt(source, (line, column), &span), blank)
        }
        None => (String::new(), blank_gutter(1)),
    };
    if let Some(hint) = hint {
        text.push_str(&blank);
        text.push_str(" = hint: ");
        for c in hint.chars() {
            push_shown(c, &mut text);
        }
        text.push('\n');
    }
    text
}

/// Returns the line of `source` that `span` starts on, at `line` and `column`, after the line's
/// number and a bar, and below it a bar and a caret under each character of the span on that
/// line, or one caret where an empty span is, each line ending with a line break.
///
/// The text shows at most 100 bytes of the line, of which at most 40 come before the span, and
/// marks each end it cuts with `...`, and it shows each character as [`render`] says.
fn excerpt(source: &[u8], (line, column): (u32, u32), span: &Range<u32>) -> String {
    let start = index(span.start).min(source.len());
    let line_start = start.saturating_sub(index(column).saturating_sub(1));
    let line_end = source
        .get(start..)
        .unwrap_or(&[])
        .iter()
        .position(|&byte| byte == b'\n' || byte == b'\r')
        .map_or(source.len(), |length| start + length);
    let from = line_start.max(start.saturating_sub(BEFORE));
    let to = line_end.min(from.saturating_add(SHOWN)).max(start);
    let end = index(span.end).min(to).max(start);
    let bytes =
        |from: usize, to: usize| String::from_utf8_lossy(source.get(from..to).unwrap_or(&[]));

    let mut shown = String::new();
    let mut under = String::new();
    if from > line_start {
        shown.push_str("...");
        under.push_str("   ");
    }
    show(&bytes(from, start), false, &mut shown, &mut under);
    let marked = under.len();
    show(&bytes(start, end), true, &mut shown, &mut under);
    if under.len() == marked {
        under.push('^');
    }
    show(&bytes(end, to), false, &mut shown, &mut String::new());
    if to < line_end {
        shown.push_str("...");
    }

    format!("{line} | {shown}\n{} | {under}\n", blank_gutter(line))
}

/// Returns as many spaces as `line`'s number has digits: the gutter that holds it, left blank.
fn blank_gutter(line: u32) -> String {
    " ".repeat(line.to_string().len())
}

/// Appends each character of `text` to `shown`, as [`push_shown`] writes it, and appends to
/// `under` what goes below each character it writes: a caret when `marked`, and otherwise a
/// space, or a tab below a tab, so the next caret lines up with the character above it.
fn show(text: &str, marked: bool, shown: &mut String, under: &mut String) {
    for c in text.chars() {
        let from = shown.len();
        push_shown(c, shown);
        let written = shown.get(from..).unwrap_or("");
        under.extend(written.chars().map(|written| match (marked, written) {
            (true, _) => '^',
            (false, '\t') => '\t',
            (false, _) => ' ',
        }));
    }
}

/// Appends `c` to `text` as a terminal should show it: a tab, a quote, a backslash, and each
/// character a terminal shows as itself stay as they are, and every other character, such as a
/// control character that could move the cursor or change the colors, or an invisible one such
/// as U+FEFF, the byte order mark, is written as [`char::escape_debug`] writes it, such as
/// `\u{1b}`.
fn push_shown(c: char, text: &mut String) {
    if matches!(c, '\t' | '\'' | '"' | '\\') {
        text.push(c);
    } else {
        text.extend(c.escape_debug());
    }
}

/// Converts a byte offset to a `usize`. Every offset of a source fits, because the source is in
/// memory.
fn index(offset: u32) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use lunaferra_syntax::{
        Code, Diagnostic, Limits, LineMap, Origin, Severity, SourceId, Span, Tool, diagnostics,
        lex, parse,
    };

    use super::{render, render_runtime};

    /// The text of each diagnostic of `source`, read as the file `test.lua`.
    fn rendered(source: &[u8]) -> String {
        let lexed = lex(source, SourceId::new(0), Origin::File, &Limits::default()).unwrap();
        let events = parse(source, &lexed).expect("the source reads within the budget");
        diagnostics(&lexed, &events)
            .iter()
            .map(|diagnostic| render(Path::new("test.lua"), source, lexed.lines(), diagnostic))
            .collect()
    }

    /// The text of a parser diagnostic with `message` at `start..end` of `source`.
    fn rendered_at(source: &[u8], start: u32, end: u32, message: &str) -> String {
        let span = Span {
            source: SourceId::new(0),
            start,
            end,
        };
        let diagnostic =
            Diagnostic::new(Code::new(Tool::Parser, 15), Severity::Error, message, span);
        render(
            Path::new("test.lua"),
            source,
            &LineMap::new(source).unwrap(),
            &diagnostic,
        )
    }

    #[test]
    fn writes_the_place_code_and_message_then_the_line_with_the_span_underlined() {
        assert_eq!(
            rendered(b"if x\nprint(x)\nend\n"),
            "test.lua:2:1: error[P0013]: 'then' expected near 'print'\n\
             2 | print(x)\n  \
               | ^^^^^\n"
        );
    }

    #[test]
    fn writes_each_diagnostic_in_turn() {
        assert_eq!(
            rendered(b"x = = 1\ny = 0x\n"),
            "test.lua:1:5: error[P0015]: unexpected symbol near '='\n\
             1 | x = = 1\n  \
               |     ^\n\
             test.lua:2:5: error[P0001]: malformed number near '0x'\n\
             2 | y = 0x\n  \
               |     ^^\n"
        );
    }

    #[test]
    fn puts_one_caret_at_the_end_of_a_source_with_no_line_break_after_it() {
        assert_eq!(
            rendered(b"if x then"),
            "test.lua:1:10: error[P0013]: 'end' expected near <eof>\n\
             1 | if x then\n  \
               |          ^\n"
        );
    }

    #[test]
    fn shows_the_empty_last_line_of_a_source_that_ends_with_a_line_break() {
        assert_eq!(
            rendered(b"if x then\n"),
            "test.lua:2:1: error[P0014]: 'end' expected (to close 'if' at line 1) near <eof>\n\
             2 | \n  \
               | ^\n"
        );
    }

    #[test]
    fn widens_the_gutter_to_the_line_number() {
        let mut source = b"\n".repeat(99);
        source.extend_from_slice(b"x = = 1\n");
        assert_eq!(
            rendered(&source),
            "test.lua:100:5: error[P0015]: unexpected symbol near '='\n\
             100 | x = = 1\n    \
                 |     ^\n"
        );
    }

    #[test]
    fn ends_the_line_at_a_carriage_return() {
        assert_eq!(
            rendered(b"x = = 1\r\ny = 2\r\n"),
            "test.lua:1:5: error[P0015]: unexpected symbol near '='\n\
             1 | x = = 1\n  \
               |     ^\n"
        );
    }

    #[test]
    fn underlines_only_the_first_line_of_a_span_over_several() {
        assert_eq!(
            rendered(b"x = \"ab\ny = 1\n"),
            "test.lua:1:5: error[P0002]: unfinished string near '\"ab'\n\
             1 | x = \"ab\n  \
               |     ^^^\n"
        );
        assert_eq!(
            rendered_at(b"x = [[a\nb]] + 1", 4, 11, "unexpected symbol"),
            "test.lua:1:5: error[P0015]: unexpected symbol\n\
             1 | x = [[a\n  \
               |     ^^^\n"
        );
    }

    #[test]
    fn keeps_tabs_before_the_span_so_the_carets_line_up() {
        assert_eq!(
            rendered(b"\tx = = 1\n"),
            "test.lua:1:6: error[P0015]: unexpected symbol near '='\n\
             1 | \tx = = 1\n  \
               | \t    ^\n"
        );
    }

    #[test]
    fn counts_a_character_of_several_bytes_as_one_column_of_the_underline() {
        assert_eq!(
            rendered("s = \"é\" = 1\n".as_bytes()),
            "test.lua:1:10: error[P0015]: unexpected symbol near '='\n\
             1 | s = \"é\" = 1\n  \
               |         ^\n"
        );
    }

    #[test]
    fn shows_bytes_that_are_not_utf8_as_the_replacement_character() {
        assert_eq!(
            rendered(b"s = \"\xff\" = 1\n"),
            "test.lua:1:9: error[P0015]: unexpected symbol near '='\n\
             1 | s = \"\u{fffd}\" = 1\n  \
               |         ^\n"
        );
    }

    #[test]
    fn escapes_control_characters_in_the_line_and_the_message() {
        // The string holds an escape sequence that would turn a terminal's text red, and the
        // message copies it after `near`.
        assert_eq!(
            rendered(b"local \"\x1b[31m\"\n"),
            "test.lua:1:7: error[P0013]: <name> expected near '\"\\u{1b}[31m\"'\n\
             1 | local \"\\u{1b}[31m\"\n  \
               |       ^^^^^^^^^^^^\n"
        );
        assert_eq!(
            rendered_at(b"\x07x = 1", 1, 2, "a\nb"),
            "test.lua:1:2: error[P0015]: a\\nb\n\
             1 | \\u{7}x = 1\n  \
               |      ^\n"
        );
    }

    #[test]
    fn escapes_an_invisible_character_and_lines_the_carets_up_after_it() {
        // A file's byte order mark is three bytes on the first line, which the columns count.
        assert_eq!(
            rendered(b"\xef\xbb\xbfx = = 1\n"),
            "test.lua:1:8: error[P0015]: unexpected symbol near '='\n\
             1 | \\u{feff}x = = 1\n  \
               |             ^\n"
        );
    }

    #[test]
    fn cuts_a_long_line_to_its_bytes_around_the_span() {
        let mut source = b"x = ".to_vec();
        source.extend_from_slice(&b"a + ".repeat(30));
        source.extend_from_slice(b"= ");
        source.extend_from_slice(&b"b + ".repeat(30));
        source.extend_from_slice(b"c\n");
        let before = "a + ".repeat(10);
        let after = format!("{}b ", "b + ".repeat(14));
        assert_eq!(
            rendered_at(&source, 124, 125, "unexpected symbol"),
            format!(
                "test.lua:1:125: error[P0015]: unexpected symbol\n\
                 1 | ...{before}= {after}...\n  \
                   |    {}^\n",
                " ".repeat(40)
            )
        );
    }

    #[test]
    fn cuts_only_the_end_of_a_long_line_whose_span_is_near_its_start() {
        let mut source = b"x = = ".to_vec();
        source.extend_from_slice(&b"1 + ".repeat(40));
        source.push(b'1');
        assert_eq!(
            rendered_at(&source, 4, 5, "unexpected symbol"),
            format!(
                "test.lua:1:5: error[P0015]: unexpected symbol\n\
                 1 | x = = {}...\n  \
                   |     ^\n",
                &"1 + ".repeat(24)[..94]
            )
        );
    }

    #[test]
    fn underlines_a_span_only_up_to_the_cut() {
        let source = format!("x = [[{}]]", "a".repeat(200));
        assert_eq!(
            rendered_at(source.as_bytes(), 4, 208, "unexpected symbol"),
            format!(
                "test.lua:1:5: error[P0015]: unexpected symbol\n\
                 1 | x = [[{}...\n  \
                   |     {}\n",
                "a".repeat(94),
                "^".repeat(96)
            )
        );
    }

    #[test]
    fn writes_the_place_the_line_and_the_hint_after_a_runtime_error_s_message() {
        assert_eq!(
            render_runtime(
                Path::new("game.lua"),
                b"print('before')\npirnt('hi')\n",
                Some(16..21),
                Some("did you mean `print`?")
            ),
            " --> game.lua:2:1\n\
             2 | pirnt('hi')\n  \
               | ^^^^^\n  \
               = hint: did you mean `print`?\n"
        );
    }

    #[test]
    fn writes_the_place_and_the_line_alone_without_a_hint() {
        assert_eq!(
            render_runtime(
                Path::new("game.lua"),
                b"local t\nprint(t.x)\n",
                Some(14..17),
                None
            ),
            " --> game.lua:2:7\n\
             2 | print(t.x)\n  \
               |       ^^^\n"
        );
    }

    #[test]
    fn writes_the_hint_alone_without_a_span() {
        assert_eq!(
            render_runtime(
                Path::new("game.lua"),
                b"load('pirnt()')()\n",
                None,
                Some("did you mean `print`?")
            ),
            "  = hint: did you mean `print`?\n"
        );
    }

    #[test]
    fn writes_nothing_without_a_span_or_a_hint() {
        assert_eq!(
            render_runtime(Path::new("game.lua"), b"error('x')\n", None, None),
            ""
        );
    }

    #[test]
    fn lines_the_place_and_the_hint_up_with_a_wide_gutter() {
        let mut source = b"\n".repeat(99);
        source.extend_from_slice(b"x = nil + 1\n");
        assert_eq!(
            render_runtime(
                Path::new("game.lua"),
                &source,
                Some(103..110),
                Some("a hint")
            ),
            "   --> game.lua:100:5\n\
             100 | x = nil + 1\n    \
                 |     ^^^^^^^\n    \
                 = hint: a hint\n"
        );
    }

    #[test]
    fn shows_a_runtime_error_s_line_as_a_diagnostic_s_is_shown() {
        // The source line is cut and escaped as `render` cuts and escapes a diagnostic's: the
        // string at 4..10 holds an escape sequence that would clear a terminal, and the line is
        // cut after 100 bytes.
        let mut source = b"x = \"\x1b[2J\" + ".to_vec();
        source.extend_from_slice(&b"1 + ".repeat(40));
        source.push(b'1');
        assert_eq!(
            render_runtime(Path::new("game.lua"), &source, Some(4..10), None),
            format!(
                " --> game.lua:1:5\n\
                 1 | x = \"\\u{{1b}}[2J\" + {}...\n  \
                   |     ^^^^^^^^^^^\n",
                &"1 + ".repeat(22)[..87]
            )
        );
    }

    #[test]
    fn escapes_control_characters_in_a_hint() {
        assert_eq!(
            render_runtime(Path::new("game.lua"), b"", None, Some("a\x1b[31m\nb")),
            "  = hint: a\\u{1b}[31m\\nb\n"
        );
    }

    #[test]
    fn shows_a_span_past_the_source_at_its_end() {
        assert_eq!(
            rendered_at(b"x", 5, 9, "unexpected symbol"),
            "test.lua:1:2: error[P0015]: unexpected symbol\n\
             1 | x\n  \
               |  ^\n"
        );
    }
}
