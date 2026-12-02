//! The text that f-strings write: `JOIN`, which joins the text of its parts, and `REPR`, which
//! writes a field's `!r` form. A module of its own because both write values as text, which
//! `tostring` and `string.format("%q")` will share (M2.13, M3.4).
//!
//! A value's text is what `tostring` gives for it. Until M2.13 assigns object IDs and M2.10 adds
//! `__tostring`, only `nil`, booleans, numbers, and strings have one, and `JOIN` and `REPR` raise
//! [`Error::NotRunYet`] for any other value (ADR-0047).

use lunaferra_bytecode::Opcode;

use super::interpreter::slot;
use super::{Frame, Vm};
use crate::{Error, Heap, Value, number};

/// Appends `bytes` to `out`.
fn extend(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
    out.try_reserve(bytes.len())
        .map_err(Error::from)
        .map(|()| out.extend_from_slice(bytes))
}

/// Returns the text of a value that isn't a string: `nil`, `true`, `false`, or a number's, or
/// `None` for a value with no text yet.
fn plain_text(value: Value) -> Option<String> {
    match value {
        Value::Nil => Some("nil".to_owned()),
        Value::Boolean(value) => Some(value.to_string()),
        other => number::text(other),
    }
}

/// Appends the text of `value` to `out`, as `tostring` writes it, for the instruction `opcode`.
///
/// # Errors
///
/// Returns [`Error::NotRunYet`] naming `opcode` for a value other than `nil`, a boolean, a number,
/// or a string.
fn append_text(heap: &Heap, value: Value, opcode: Opcode, out: &mut Vec<u8>) -> Result<(), Error> {
    match value {
        Value::String(handle) => heap
            .string_bytes(handle)
            .and_then(|bytes| extend(out, bytes)),
        other => plain_text(other).map_or(Err(Error::NotRunYet(opcode)), |text| {
            extend(out, text.as_bytes())
        }),
    }
}

/// Appends `bytes` to `out` in double quotes, as PUC-Rio Lua 5.5.1's `string.format("%q")` writes
/// a string: a backslash before `"`, `\`, and a line feed, which stays in the text, and each other
/// control byte as `\` and its value in decimal, with three digits when a digit follows it. Every
/// other byte is written as it is, so the text reads back as the same string.
fn quote(bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    extend(out, b"\"")
        .and_then(|()| {
            bytes
                .iter()
                .enumerate()
                .try_for_each(|(index, &byte)| escape(bytes, index, byte, out))
        })
        .and_then(|()| extend(out, b"\""))
}

/// Appends the byte at `index` of `bytes`, `byte`, to `out`, escaped as [`quote`] escapes it.
fn escape(bytes: &[u8], index: usize, byte: u8, out: &mut Vec<u8>) -> Result<(), Error> {
    match byte {
        b'"' | b'\\' | b'\n' => extend(out, &[b'\\', byte]),
        0..=31 | 127 => {
            let digit_follows = bytes.get(index + 1).is_some_and(u8::is_ascii_digit);
            let escape = if digit_follows {
                format!("\\{byte:03}")
            } else {
                format!("\\{byte}")
            };
            extend(out, escape.as_bytes())
        }
        _ => extend(out, &[byte]),
    }
}

impl Vm {
    /// Runs `JOIN`: puts in register `first` one string, the text of each of the `count` registers
    /// from `first`, joined in order.
    pub(super) fn join(&mut self, frame: &Frame, first: u8, count: u8) -> Result<(), Error> {
        let start = slot(frame, first);
        let mut joined = Vec::new();
        (0..usize::from(count))
            .try_for_each(|index| {
                append_text(
                    &self.heap,
                    self.stack.get(start + index),
                    Opcode::Join,
                    &mut joined,
                )
            })
            .and_then(|()| self.heap.create_string(&joined))
            .and_then(|string| self.put(start, string))
    }

    /// Runs `REPR`: puts in register `dst` the text an f-string field's `!r` writes for register
    /// `src`: a string quoted, as `string.format("%q")` quotes it, and any other value's text.
    pub(super) fn repr(&mut self, frame: &Frame, dst: u8, src: u8) -> Result<(), Error> {
        let mut text = Vec::new();
        let written = match self.register(frame, src) {
            Value::String(handle) => self
                .heap
                .string_bytes(handle)
                .and_then(|bytes| quote(bytes, &mut text)),
            other => append_text(&self.heap, other, Opcode::Repr, &mut text),
        };
        written
            .and_then(|()| self.heap.create_string(&text))
            .and_then(|string| self.put(slot(frame, dst), string))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quoted(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        quote(bytes, &mut out).unwrap();
        out
    }

    #[test]
    fn quoting_escapes_quotes_backslashes_line_feeds_and_control_bytes() {
        assert_eq!(quoted(b"Ada"), b"\"Ada\"");
        assert_eq!(quoted(b"say \"hi\"\\"), b"\"say \\\"hi\\\"\\\\\"");
        assert_eq!(quoted(b"a\nb"), b"\"a\\\nb\"");
        assert_eq!(quoted(b"\r\t\x7f"), b"\"\\13\\9\\127\"");
        assert_eq!(quoted(b"\x001"), b"\"\\0001\"");
        assert_eq!(quoted(b"\x01a"), b"\"\\1a\"");
        assert_eq!(quoted("é\u{80}".as_bytes()), "\"é\u{80}\"".as_bytes());
        assert_eq!(quoted(b""), b"\"\"");
    }
}
