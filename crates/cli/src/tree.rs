//! The lossless tree as text, which `lunaferra parse --tree` prints: [`write`] writes each node,
//! token, and piece of trivia on a line of its own, indented two spaces for each node it is in.
//!
//! ```text
//! Chunk
//!   Block
//!     LocalStat
//!       Local 0..5 "local"
//!         trailing Whitespace 5..6 " "
//! ```
//!
//! A node's line gives its kind. A token's line gives its kind, its span, and its bytes, and the
//! token's leading trivia, then its trailing trivia, follow it one level deeper, each with its
//! kind, span, and bytes. The kinds are the names of the variants of `NodeKind`, `TokenKind`, and
//! `TriviaKind` in `lunaferra-syntax`. Writing out every quoted text in order, each token's
//! leading trivia before it, gives back the source.

use std::fmt::Debug;
use std::io::{self, Write};

use lunaferra_syntax::{Children, Span, SyntaxElement, SyntaxNode, SyntaxTree};

/// Writes `tree` to `out` as text, one line for each node, token, and piece of trivia.
///
/// It walks the tree with a stack of its own, not by recursion, so a tree nested as deep as the
/// parser allows can't overflow the call stack.
///
/// # Errors
///
/// Returns the error of the first write to `out` that fails.
pub(crate) fn write(tree: &SyntaxTree, out: &mut impl Write) -> io::Result<()> {
    let source = tree.source();
    let mut line = String::new();
    for (depth, element) in Walk::new(tree.root()) {
        line.clear();
        match element {
            SyntaxElement::Node(node) => {
                line.push_str(&format!(
                    "{:indent$}{:?}\n",
                    "",
                    node.kind(),
                    indent = depth * 2
                ));
            }
            SyntaxElement::Token(token) => {
                piece(&mut line, depth, "", token.kind(), token.span(), source);
                let leading = token.leading().iter().map(|trivia| ("leading ", trivia));
                let trailing = token.trailing().iter().map(|trivia| ("trailing ", trivia));
                for (role, trivia) in leading.chain(trailing) {
                    piece(&mut line, depth + 1, role, trivia.kind, trivia.span, source);
                }
            }
        }
        out.write_all(line.as_bytes())?;
    }
    Ok(())
}

/// Appends the line of a token or a piece of trivia to `line`, `depth` levels deep: `role`, its
/// `kind`, its `span`, and its bytes in `source`, quoted.
fn piece(line: &mut String, depth: usize, role: &str, kind: impl Debug, span: Span, source: &[u8]) {
    let bytes = source
        .get(index(span.start)..index(span.end))
        .unwrap_or(&[]);
    line.push_str(&format!(
        "{:indent$}{role}{kind:?} {}..{} {}\n",
        "",
        span.start,
        span.end,
        quote(bytes),
        indent = depth * 2
    ));
}

/// Returns `bytes` in double quotes, with each character that would be hard to read written as
/// an escape, as [`char::escape_debug`] writes it: `\"`, `\\`, and each character a terminal
/// wouldn't show as itself, such as `\n`, `\u{1b}` for escape, or `\u{feff}` for the byte order
/// mark. Each byte that isn't part of valid UTF-8 is written as `\x` and two hexadecimal digits,
/// such as `\xff`.
fn quote(bytes: &[u8]) -> String {
    let mut quoted = String::from("\"");
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            // `escape_debug` writes `'` as `\'`, which a string in double quotes doesn't need.
            if c == '\'' {
                quoted.push(c);
            } else {
                quoted.extend(c.escape_debug());
            }
        }
        for byte in chunk.invalid() {
            quoted.push_str(&format!("\\x{byte:02x}"));
        }
    }
    quoted.push('"');
    quoted
}

/// Converts a byte offset to a `usize`. Every offset of a source fits, because the source is in
/// memory.
fn index(offset: u32) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}

/// The nodes and tokens of a tree in the order of its source, each node before what it holds,
/// with how many nodes each is inside: 0 for the root.
struct Walk<'t> {
    /// The root, until the walk gives it.
    root: Option<SyntaxNode<'t>>,
    /// The children still to give of each node the walk is inside, the innermost last.
    open: Vec<Children<'t>>,
}

impl<'t> Walk<'t> {
    fn new(root: SyntaxNode<'t>) -> Self {
        Self {
            root: Some(root),
            open: Vec::new(),
        }
    }
}

impl<'t> Iterator for Walk<'t> {
    type Item = (usize, SyntaxElement<'t>);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(root) = self.root.take() {
            self.open.push(root.children());
            return Some((0, SyntaxElement::Node(root)));
        }
        loop {
            let depth = self.open.len();
            let children = self.open.last_mut()?;
            if let Some(element) = children.next() {
                if let SyntaxElement::Node(node) = element {
                    self.open.push(node.children());
                }
                return Some((depth, element));
            }
            self.open.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use lunaferra_syntax::{Limits, Origin, SourceId, SyntaxTree, lex, parse};

    use super::{quote, write};

    /// The text of the lossless tree of `source`, read as a file.
    fn printed(source: &[u8]) -> String {
        let lexed = lex(source, SourceId::new(0), Origin::File, &Limits::default()).unwrap();
        let events = parse(source, &lexed).expect("the source reads within the budget");
        let tree = SyntaxTree::build(source, &lexed, &events).unwrap();
        let mut out = Vec::new();
        write(&tree, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn writes_each_node_and_token_with_its_trivia_one_level_deeper() {
        assert_eq!(
            printed(b"-- one\nlocal x = 1\n"),
            "\
Chunk
  Block
    LocalStat
      Local 7..12 \"local\"
        leading Comment 0..6 \"-- one\"
        leading LineBreak 6..7 \"\\n\"
        trailing Whitespace 12..13 \" \"
      AttNameList
        AttName
          Name 13..14 \"x\"
            trailing Whitespace 14..15 \" \"
      Equal 15..16 \"=\"
        trailing Whitespace 16..17 \" \"
      ExprList
        LiteralExpr
          Integer 17..18 \"1\"
  Eof 19..19 \"\"
    leading LineBreak 18..19 \"\\n\"
"
        );
    }

    #[test]
    fn writes_an_empty_source_as_a_chunk_of_an_empty_block() {
        assert_eq!(printed(b""), "Chunk\n  Block\n  Eof 0..0 \"\"\n");
    }

    #[test]
    fn writes_the_error_node_of_a_source_with_a_syntax_error() {
        // The parser puts the tokens from the unexpected `=` to the end of the source in an
        // error node, inside the list of values it was reading.
        assert_eq!(
            printed(b"x = = 1"),
            "\
Chunk
  Block
    AssignStat
      ExprList
        NameExpr
          Name 0..1 \"x\"
            trailing Whitespace 1..2 \" \"
      Equal 2..3 \"=\"
        trailing Whitespace 3..4 \" \"
      ExprList
        Error
          Equal 4..5 \"=\"
            trailing Whitespace 5..6 \" \"
          Integer 6..7 \"1\"
  Eof 7..7 \"\"
"
        );
    }

    #[test]
    fn writes_the_shebang_and_byte_order_mark_of_a_file_as_trivia() {
        assert_eq!(
            printed(b"\xef\xbb\xbf#!lunaferra\nx()"),
            "\
Chunk
  Block
    CallStat
      CallExpr
        NameExpr
          Name 15..16 \"x\"
            leading ByteOrderMark 0..3 \"\\u{feff}\"
            leading Shebang 3..14 \"#!lunaferra\"
            leading LineBreak 14..15 \"\\n\"
        Args
          LeftParen 16..17 \"(\"
          RightParen 17..18 \")\"
  Eof 18..18 \"\"
"
        );
    }

    #[test]
    fn walks_a_tree_nested_as_deep_as_the_parser_reads() {
        // `x = ` and 195 parentheses are 197 levels, the most the parser reads, as the syntax
        // crate's hostile-input tests count them.
        let source = format!("x = {}1{}", "(".repeat(195), ")".repeat(195));
        let printed = printed(source.as_bytes());
        assert!(!printed.contains("Error"), "{printed}");
        assert_eq!(printed.matches("ParenExpr").count(), 195);
        // The chunk, the block, the statement, its values, the parentheses, and the literal hold
        // the `1`, 200 levels down.
        let innermost = format!("\n{:indent$}Integer 199..200 \"1\"\n", "", indent = 2 * 200);
        assert!(printed.contains(&innermost), "{printed}");
        assert!(printed.ends_with("\n  Eof 395..395 \"\"\n"), "{printed}");
    }

    #[test]
    fn quotes_bytes_with_escapes_for_what_is_hard_to_read() {
        assert_eq!(quote(b""), "\"\"");
        assert_eq!(quote("plain 'é' 界".as_bytes()), "\"plain 'é' 界\"");
        assert_eq!(quote(b"\"q\" \\"), "\"\\\"q\\\" \\\\\"");
        assert_eq!(quote(b"\t\r\n\x1b\x7f"), "\"\\t\\r\\n\\u{1b}\\u{7f}\"");
        assert_eq!(
            quote("\u{feff}\u{202e}".as_bytes()),
            "\"\\u{feff}\\u{202e}\""
        );
        assert_eq!(quote(b"a\xffb\xe2\x82"), "\"a\\xffb\\xe2\\x82\"");
    }

    #[test]
    fn stops_at_the_first_write_that_fails() {
        let source = b"x = 1";
        let lexed = lex(source, SourceId::new(0), Origin::File, &Limits::default()).unwrap();
        let tree = SyntaxTree::build(
            source,
            &lexed,
            &parse(source, &lexed).expect("the source reads within the budget"),
        )
        .unwrap();
        // A full buffer takes no byte, so the first write fails.
        let mut full: &mut [u8] = &mut [];
        let error = write(&tree, &mut full).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    }
}
