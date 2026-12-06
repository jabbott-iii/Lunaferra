//! The format specification mini-language of Python's `format`, which an f-string field's spec,
//! the base function `format(value, spec)`, and a `__format` metamethod take (ADR-0025: f-strings;
//! ADR-0026: `format` and `__format`), for numbers and strings:
//!
//! ```text
//! spec ::= [[fill]align][sign]['z']['#']['0'][width][grouping]['.' precision][type]
//! ```
//!
//! It is a module of its own because it is a pure function of a value and a spec, with as many
//! cases as CPython 3.12's `formatter_unicode.c`, which it follows rule by rule, and its unit tests
//! check each one. [`format`] returns the pieces of the text, whose length is known before they are
//! written, so the caller counts a work unit for each byte and makes room for them first.
//!
//! The settled details (ADR-0061):
//!
//! - The width, the precision, and the fill count characters: each sequence of bytes that is one
//!   code point in UTF-8, as `utf8.len` accepts it, and each other byte on its own.
//! - Each error has CPython 3.12's message, with a lowercase first letter, no final period, and
//!   Lunaferra's type names, `integer`, `float`, and `string`.
//! - A float with neither a type nor a precision writes the digits `tostring` writes for it, as the
//!   standard library spec says, where Python writes the shortest digits that read back.
//! - `n` formats as `d` or `g` does, because Lunaferra has no locale.

use std::borrow::Cow;

use crate::Value;
use crate::float::{self, FloatText, Notation};
use crate::number;

/// The largest width or precision a spec can give: Python's `PY_SSIZE_T_MAX` on a 64-bit target.
const MAX_COUNT: u64 = i64::MAX.unsigned_abs();

/// The largest precision of a float: C's `INT_MAX`, past which CPython raises `precision too big`.
const MAX_FLOAT_PRECISION: u64 = 2_147_483_647;

/// The default precision of a float formatted with a type.
const DEFAULT_PRECISION: usize = 6;

/// A value that the mini-language formats itself: a number or a string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Subject<'a> {
    /// An integer.
    Integer(i64),
    /// A float.
    Float(f64),
    /// A string's bytes.
    String(&'a [u8]),
}

impl Subject<'_> {
    /// Returns the subject of `value` when it is a number, or `None`; a string's bytes are in the
    /// heap, so the caller makes its subject.
    pub(crate) const fn of_number(value: Value) -> Option<Self> {
        match value {
            Value::Integer(integer) => Some(Self::Integer(integer)),
            Value::Float(float) => Some(Self::Float(float)),
            _ => None,
        }
    }

    /// Returns the name a message gives the subject's type.
    const fn type_name(self) -> &'static str {
        match self {
            Self::Integer(_) => "integer",
            Self::Float(_) => "float",
            Self::String(_) => "string",
        }
    }
}

/// Returns each character of `bytes` with its code point: a sequence of bytes that is one code
/// point in UTF-8, or a byte that is part of none, with its own value.
fn characters(bytes: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    bytes.utf8_chunks().flat_map(|chunk| {
        let valid = chunk.valid();
        let valid = valid.char_indices().map(move |(at, character)| {
            let end = at + character.len_utf8();
            (u32::from(character), &valid.as_bytes()[at..end])
        });
        let invalid = chunk
            .invalid()
            .chunks(1)
            .map(|byte| (u32::from(byte[0]), byte));
        valid.chain(invalid)
    })
}

/// Returns the number of characters in `bytes`, as [`characters`] reads them.
fn count(bytes: &[u8]) -> u64 {
    bytes
        .utf8_chunks()
        .map(|chunk| chunk.valid().chars().count() + chunk.invalid().len())
        .map(|n| u64::try_from(n).unwrap_or(u64::MAX))
        .fold(0, u64::saturating_add)
}

/// Returns the first `n` characters of `bytes`, as [`characters`] reads them.
fn first_characters(bytes: &[u8], n: u64) -> &[u8] {
    let end = characters(bytes)
        .take(usize::try_from(n).unwrap_or(usize::MAX))
        .map(|(_, character)| character.len())
        .sum();
    &bytes[..end]
}

/// A spec's alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    /// `<`: padding after the text.
    Left,
    /// `>`: padding before the text.
    Right,
    /// `^`: padding on both sides, the extra one after.
    Center,
    /// `=`: padding after a number's sign and prefix.
    AfterSign,
}

impl Align {
    /// Returns the alignment `code` names, if it names one.
    const fn of(code: u32) -> Option<Self> {
        match code {
            0x3c => Some(Self::Left),
            0x3e => Some(Self::Right),
            0x5e => Some(Self::Center),
            0x3d => Some(Self::AfterSign),
            _ => None,
        }
    }
}

/// A spec as CPython's `parse_internal_render_format_spec` reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec<'s> {
    /// The fill character, given only with an alignment.
    fill: Option<&'s [u8]>,
    /// The alignment, if the spec gives one.
    align: Option<Align>,
    /// The sign: `+`, `-`, or a space.
    sign: Option<u8>,
    /// Whether `z` asks for a negative zero to lose its sign.
    coerce_zero: bool,
    /// Whether `#` asks for the alternate form.
    alternate: bool,
    /// Whether a `0` before the width, with no fill given, asks for zeros as the fill.
    zero: bool,
    /// The width, in characters.
    width: Option<u64>,
    /// The thousands separator: `,` or `_`.
    grouping: Option<u8>,
    /// The precision.
    precision: Option<u64>,
    /// The type's code point, the subject's default when the spec gives none: `d` for an integer
    /// and `s` for a string; a float has none.
    kind: Option<u32>,
}

/// Returns `code` as a message quotes a type: the character itself from `!` to `~`, and `\x`
/// and its value in hexadecimal otherwise, as CPython writes it.
fn code_text(code: u32) -> String {
    match char::from_u32(code).filter(|_| (33..128).contains(&code)) {
        Some(character) => character.to_string(),
        None => format!("\\x{code:x}"),
    }
}

/// The characters of a spec still to read, each a code point, or a byte that starts no UTF-8
/// sequence, with its bytes in the spec.
type Characters<'r, 's> = &'r [(u32, &'s [u8])];

/// Reads the digits at the start of `rest` as a count, and returns it with the rest, `None` for
/// no digits, or `too many decimal digits in format string` past [`MAX_COUNT`].
fn read_count<'r, 's>(
    rest: Characters<'r, 's>,
) -> Result<(Option<u64>, Characters<'r, 's>), Vec<u8>> {
    let digits = rest
        .iter()
        .take_while(|(code, _)| (0x30..=0x39).contains(code))
        .count();
    if digits == 0 {
        return Ok((None, rest));
    }
    rest[..digits]
        .iter()
        .try_fold(0_u64, |n, &(code, _)| {
            n.checked_mul(10)
                .and_then(|n| n.checked_add(u64::from(code - 0x30)))
                .filter(|&n| n <= MAX_COUNT)
        })
        .map(|n| (Some(n), &rest[digits..]))
        .ok_or_else(|| b"too many decimal digits in format string".to_vec())
}

/// Reads `spec` for `subject`, as CPython's `parse_internal_render_format_spec` reads it, or
/// returns the message of its first error.
fn parse<'s>(spec: &'s [u8], subject: Subject<'_>) -> Result<Spec<'s>, Vec<u8>> {
    let all: Vec<(u32, &'s [u8])> = characters(spec).collect();
    let mut rest = all.as_slice();
    let mut parsed = Spec {
        fill: None,
        align: None,
        sign: None,
        coerce_zero: false,
        alternate: false,
        zero: false,
        width: None,
        grouping: None,
        precision: None,
        kind: match subject {
            Subject::Integer(_) => Some(u32::from(b'd')),
            Subject::Float(_) => None,
            Subject::String(_) => Some(u32::from(b's')),
        },
    };
    let is =
        |rest: &[(u32, &[u8])], byte: u8| rest.first().is_some_and(|&(c, _)| c == u32::from(byte));
    if let [(_, fill), (code, _), ..] = rest
        && let Some(align) = Align::of(*code)
    {
        parsed.fill = Some(*fill);
        parsed.align = Some(align);
        rest = &rest[2..];
    } else if let Some(align) = rest.first().and_then(|&(code, _)| Align::of(code)) {
        parsed.align = Some(align);
        rest = &rest[1..];
    }
    if let Some(&(code, _)) = rest.first()
        && matches!(code, 0x2b | 0x2d | 0x20)
    {
        parsed.sign = u8::try_from(code).ok();
        rest = &rest[1..];
    }
    if is(rest, b'z') {
        parsed.coerce_zero = true;
        rest = &rest[1..];
    }
    if is(rest, b'#') {
        parsed.alternate = true;
        rest = &rest[1..];
    }
    if parsed.fill.is_none() && is(rest, b'0') {
        parsed.zero = true;
        rest = &rest[1..];
    }
    let (width, after) = read_count(rest)?;
    parsed.width = width;
    rest = after;
    if is(rest, b',') {
        parsed.grouping = Some(b',');
        rest = &rest[1..];
    }
    if is(rest, b'_') {
        if parsed.grouping.is_some() {
            return Err(b"cannot specify both ',' and '_'".to_vec());
        }
        parsed.grouping = Some(b'_');
        rest = &rest[1..];
    }
    if is(rest, b',') && parsed.grouping == Some(b'_') {
        return Err(b"cannot specify both ',' and '_'".to_vec());
    }
    if is(rest, b'.') {
        let (precision, after) = read_count(&rest[1..])?;
        if precision.is_none() {
            return Err(b"format specifier missing precision".to_vec());
        }
        parsed.precision = precision;
        rest = after;
    }
    match rest {
        [] => {}
        [(code, _)] => parsed.kind = Some(*code),
        _ => {
            let message = [
                &b"invalid format specifier '"[..],
                spec,
                b"' for object of type '",
                subject.type_name().as_bytes(),
                b"'",
            ];
            return Err(message.concat());
        }
    }
    check_grouping(&mut parsed)?;
    Ok(parsed)
}

/// Checks that the spec's thousands separator suits its type, as CPython does after reading a
/// spec: `,` and `_` go with `d`, `e`, `f`, `g`, `E`, `F`, `G`, `%`, and no type, and `_` also with
/// `b`, `o`, `x`, and `X`, which group by four digits.
fn check_grouping(spec: &mut Spec<'_>) -> Result<(), Vec<u8>> {
    let Some(separator) = spec.grouping else {
        return Ok(());
    };
    let allowed = match spec.kind.and_then(|code| u8::try_from(code).ok()) {
        None if spec.kind.is_none() => true,
        Some(b'd' | b'e' | b'f' | b'g' | b'E' | b'F' | b'G' | b'%') => true,
        Some(b'b' | b'o' | b'x' | b'X') => separator == b'_',
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        let code = code_text(spec.kind.unwrap_or_default());
        Err(format!("cannot specify '{}' with '{code}'", char::from(separator)).into_bytes())
    }
}

/// A piece of a formatted text.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece<'a> {
    /// Bytes written once.
    Bytes(Cow<'a, [u8]>),
    /// The fill, written this many times.
    Fill(u64),
    /// A number's integer digits after `zeros` zeros, with a separator between groups of
    /// `group` digits counted from the right, if there is one.
    Digits {
        digits: String,
        zeros: u64,
        group: Option<(u64, u8)>,
    },
    /// The rest of a float's text, after its integer digits.
    Float(FloatText),
}

/// A value's formatted text: its pieces, and the fill they repeat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Formatted<'a> {
    /// The fill character's bytes.
    fill: Cow<'a, [u8]>,
    /// The pieces, in order.
    pieces: Vec<Piece<'a>>,
}

impl Formatted<'_> {
    /// Returns the length of the text in bytes, or `None` when it would pass `u64::MAX`.
    pub(crate) fn len(&self) -> Option<u64> {
        // A length in bytes always fits in a u64; u64::MAX makes the sum overflow if it didn't.
        let fill = u64::try_from(self.fill.len()).unwrap_or(u64::MAX);
        self.pieces.iter().try_fold(0_u64, |len, piece| {
            let more = match piece {
                Piece::Bytes(bytes) => u64::try_from(bytes.len()).ok(),
                Piece::Fill(n) => n.checked_mul(fill),
                Piece::Digits {
                    digits,
                    zeros,
                    group,
                } => grouped_len(
                    u64::try_from(digits.len()).unwrap_or(u64::MAX),
                    *zeros,
                    *group,
                ),
                Piece::Float(text) => text.len().and_then(|len| u64::try_from(len).ok()),
            };
            more.and_then(|more| len.checked_add(more))
        })
    }

    /// Appends the text to `out`, whose room for [`Formatted::len`] bytes the caller made.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        for piece in &self.pieces {
            match piece {
                Piece::Bytes(bytes) => out.extend_from_slice(bytes),
                Piece::Fill(n) => (0..*n).for_each(|_| out.extend_from_slice(&self.fill)),
                Piece::Digits {
                    digits,
                    zeros,
                    group,
                } => write_grouped(digits.as_bytes(), *zeros, *group, out),
                Piece::Float(text) => text.write(out),
            }
        }
    }
}

/// Returns the length of `digits` digits after `zeros` zeros with a separator between groups of
/// `group` digits, or `None` past `u64::MAX`.
fn grouped_len(digits: u64, zeros: u64, group: Option<(u64, u8)>) -> Option<u64> {
    // A width is at most 2^63 - 1, so `digits + zeros` never passes u64::MAX; a sum that did
    // would stay at u64::MAX, which no memory limit or allocation lets through.
    let total = digits.saturating_add(zeros);
    let separators = group.map_or(0, |(size, _)| total.saturating_sub(1) / size);
    total.checked_add(separators)
}

/// Appends `digits` after `zeros` zeros to `out`, with a separator between groups of `group`
/// digits counted from the right.
fn write_grouped(digits: &[u8], zeros: u64, group: Option<(u64, u8)>, out: &mut Vec<u8>) {
    let total = zeros + u64::try_from(digits.len()).unwrap_or(u64::MAX);
    let digit = |at: u64| {
        at.checked_sub(zeros)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| digits.get(at).copied())
            .unwrap_or(b'0')
    };
    for at in 0..total {
        if let Some((size, separator)) = group
            && at > 0
            && (total - at).is_multiple_of(size)
        {
            out.push(separator);
        }
        out.push(digit(at));
    }
}

/// Returns the zeros that go before `digits` digits so that the digits and their separators take
/// at least `min_width` characters, as CPython's `_PyUnicode_InsertThousandsGrouping` adds them
/// for a fill of `0` with `=`: the leftmost group takes as few digits as it can, at least one.
fn padding_zeros(digits: u64, min_width: u64, group: Option<(u64, u8)>) -> u64 {
    let (digits, min_width) = (i128::from(digits), i128::from(min_width));
    let total = match group {
        None => digits.max(min_width).max(1),
        Some((size, _)) => {
            let size = i128::from(size);
            let ceil = |n: i128, d: i128| if n <= 0 { 0 } else { (n + d - 1) / d };
            let full = ceil(digits - size, size).max(ceil(min_width - size, size + 1));
            let first = (digits - full * size)
                .max(min_width - full * (size + 1))
                .max(1);
            full * size + first
        }
    };
    u64::try_from(total - digits).unwrap_or(u64::MAX)
}

/// What a number's text holds before its padding is worked out.
struct Number<'a> {
    /// `-`, `+`, a space, or nothing.
    sign: &'static [u8],
    /// `0b`, `0o`, `0x`, `0X`, or nothing.
    prefix: &'static [u8],
    /// The integer digits, which the separator groups.
    digits: String,
    /// The separator and the size of its groups, if the spec groups the digits.
    group: Option<(u64, u8)>,
    /// What follows the digits: a float's point, fraction, and exponent, or the character of
    /// `c`, with its length in characters.
    rest: Piece<'a>,
    /// The characters of `rest`.
    rest_width: u64,
}

/// Returns `value` formatted by `spec`, as Python's `format` formats a number or a string, or the
/// message of the spec's error. An empty spec gives `None`, because it asks for the value's text
/// as `tostring` writes it, which the caller gives.
pub(crate) fn format<'a>(
    subject: Subject<'a>,
    spec: &'a [u8],
) -> Result<Option<Formatted<'a>>, Vec<u8>> {
    if spec.is_empty() {
        return Ok(None);
    }
    let parsed = parse(spec, subject)?;
    match subject {
        Subject::String(bytes) => string(bytes, &parsed),
        Subject::Integer(integer) => match parsed.kind.and_then(|code| u8::try_from(code).ok()) {
            Some(b'b' | b'c' | b'd' | b'o' | b'x' | b'X' | b'n') => integer_text(integer, &parsed),
            Some(b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'%') => {
                float_text(nearest_float(integer), &parsed)
            }
            _ => Err(unknown(&parsed, subject)),
        },
        Subject::Float(float) => match parsed.kind.and_then(|code| u8::try_from(code).ok()) {
            None if parsed.kind.is_none() => float_text(float, &parsed),
            Some(b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'n' | b'%') => {
                float_text(float, &parsed)
            }
            _ => Err(unknown(&parsed, subject)),
        },
    }
    .map(Some)
}

/// Returns the float nearest `integer`, ties to even, as Python's `float` converts an integer for a
/// float's type.
#[expect(
    clippy::cast_precision_loss,
    reason = "an integer formatted with a float's type becomes the nearest float, as in Python"
)]
const fn nearest_float(integer: i64) -> f64 {
    integer as f64
}

/// Returns the message for a type the subject doesn't take.
fn unknown(spec: &Spec<'_>, subject: Subject<'_>) -> Vec<u8> {
    format!(
        "unknown format code '{}' for object of type '{}'",
        code_text(spec.kind.unwrap_or_default()),
        subject.type_name()
    )
    .into_bytes()
}

/// Returns the fill of `spec`, and its alignment, which `default` gives when the spec gives none,
/// as CPython settles them: a `0` before the width makes zeros the fill, and for a number, with no
/// alignment given, makes the alignment `=`.
fn fill_and_align<'s>(spec: &Spec<'s>, default: Align) -> (Cow<'s, [u8]>, Align) {
    let fill = match spec.fill {
        Some(fill) => Cow::Borrowed(fill),
        None if spec.zero => Cow::Borrowed(&b"0"[..]),
        None => Cow::Borrowed(&b" "[..]),
    };
    let align = match spec.align {
        Some(align) => align,
        None if spec.zero && default == Align::Right => Align::AfterSign,
        None => default,
    };
    (fill, align)
}

/// Formats the string `bytes` by `spec`, as CPython's `format_string_internal` does.
fn string<'a>(bytes: &'a [u8], spec: &Spec<'a>) -> Result<Formatted<'a>, Vec<u8>> {
    if spec.kind != Some(u32::from(b's')) {
        return Err(unknown(spec, Subject::String(bytes)));
    }
    let message: Option<&[u8]> = match spec.sign {
        Some(b' ') => Some(b"space not allowed in string format specifier"),
        Some(_) => Some(b"sign not allowed in string format specifier"),
        None if spec.coerce_zero => {
            Some(b"negative zero coercion (z) not allowed in string format specifier")
        }
        None if spec.alternate => {
            Some(b"alternate form (#) not allowed in string format specifier")
        }
        None if spec.align == Some(Align::AfterSign) => {
            Some(b"'=' alignment not allowed in string format specifier")
        }
        None => None,
    };
    if let Some(message) = message {
        return Err(message.to_vec());
    }
    let text = spec
        .precision
        .map_or(bytes, |precision| first_characters(bytes, precision));
    let (fill, align) = fill_and_align(spec, Align::Left);
    let padding = spec.width.unwrap_or_default().saturating_sub(count(text));
    let (left, right) = split_padding(padding, align);
    Ok(Formatted {
        fill,
        pieces: vec![
            Piece::Fill(left),
            Piece::Bytes(Cow::Borrowed(text)),
            Piece::Fill(right),
        ],
    })
}

/// Returns the padding before and after a text for `align`, where `=` puts none outside.
const fn split_padding(padding: u64, align: Align) -> (u64, u64) {
    match align {
        Align::Left => (0, padding),
        Align::Right => (padding, 0),
        Align::Center => (padding / 2, padding - padding / 2),
        Align::AfterSign => (0, 0),
    }
}

/// Returns the sign a number writes for `spec`: `-` when it is negative, and else `+` or a space
/// when the spec asks for one.
fn sign_of(negative: bool, spec: &Spec<'_>) -> &'static [u8] {
    match (negative, spec.sign) {
        (true, _) => b"-",
        (false, Some(b'+')) => b"+",
        (false, Some(b' ')) => b" ",
        (false, _) => b"",
    }
}

/// Formats `integer` by `spec`, whose type is `b`, `c`, `d`, `o`, `x`, `X`, or `n`, as CPython's
/// `format_long_internal` does.
fn integer_text<'a>(integer: i64, spec: &Spec<'a>) -> Result<Formatted<'a>, Vec<u8>> {
    if spec.precision.is_some() {
        return Err(b"precision not allowed in integer format specifier".to_vec());
    }
    if spec.coerce_zero {
        return Err(b"negative zero coercion (z) not allowed in integer format specifier".to_vec());
    }
    let code = spec
        .kind
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(b'd');
    if code == b'c' {
        return character(integer, spec);
    }
    let magnitude = integer.unsigned_abs();
    let (digits, prefix): (String, &[u8]) = match code {
        b'b' => (format!("{magnitude:b}"), b"0b"),
        b'o' => (format!("{magnitude:o}"), b"0o"),
        b'x' => (format!("{magnitude:x}"), b"0x"),
        b'X' => (format!("{magnitude:X}"), b"0X"),
        _ => (magnitude.to_string(), b""),
    };
    let group = spec.grouping.map(|separator| {
        let size = if matches!(code, b'b' | b'o' | b'x' | b'X') {
            4
        } else {
            3
        };
        (size, separator)
    });
    let number = Number {
        sign: sign_of(integer < 0, spec),
        prefix: if spec.alternate { prefix } else { b"" },
        digits,
        group,
        rest: Piece::Bytes(Cow::Borrowed(b"")),
        rest_width: 0,
    };
    Ok(lay_out(number, spec))
}

/// Formats `integer` as the character of its code point, for the type `c`, in UTF-8.
fn character<'a>(integer: i64, spec: &Spec<'a>) -> Result<Formatted<'a>, Vec<u8>> {
    if spec.sign.is_some() {
        return Err(b"sign not allowed with integer format specifier 'c'".to_vec());
    }
    if spec.alternate {
        return Err(b"alternate form (#) not allowed with integer format specifier 'c'".to_vec());
    }
    let code = u32::try_from(integer)
        .ok()
        .filter(|&code| code < 0x11_0000)
        .ok_or_else(|| b"%c arg not in range(0x110000)".to_vec())?;
    let number = Number {
        sign: b"",
        prefix: b"",
        digits: String::new(),
        group: None,
        rest: Piece::Bytes(Cow::Owned(utf8(code))),
        rest_width: 1,
    };
    Ok(lay_out(number, spec))
}

/// Returns the bytes of `code` in UTF-8, a surrogate's included, as Lua 5.5's `utf8.char` writes
/// them.
fn utf8(code: u32) -> Vec<u8> {
    let byte = |bits: u32| u8::try_from(bits).unwrap_or_default();
    match code {
        0..0x80 => vec![byte(code)],
        0x80..0x800 => vec![byte(0xc0 | code >> 6), byte(0x80 | code & 0x3f)],
        0x800..0x1_0000 => vec![
            byte(0xe0 | code >> 12),
            byte(0x80 | code >> 6 & 0x3f),
            byte(0x80 | code & 0x3f),
        ],
        _ => vec![
            byte(0xf0 | code >> 18),
            byte(0x80 | code >> 12 & 0x3f),
            byte(0x80 | code >> 6 & 0x3f),
            byte(0x80 | code & 0x3f),
        ],
    }
}

/// Formats `float` by `spec`, whose type is `e`, `E`, `f`, `F`, `g`, `G`, `n`, `%`, or none, as
/// CPython's `format_float_internal` does.
fn float_text<'a>(float: f64, spec: &Spec<'a>) -> Result<Formatted<'a>, Vec<u8>> {
    if spec
        .precision
        .is_some_and(|precision| precision > MAX_FLOAT_PRECISION)
    {
        return Err(b"precision too big".to_vec());
    }
    let precision = spec
        .precision
        .map(|precision| usize::try_from(precision).unwrap_or(usize::MAX));
    let code = spec.kind.and_then(|code| u8::try_from(code).ok());
    let (value, percent) = if code == Some(b'%') {
        (float * 100.0, true)
    } else {
        (float, false)
    };
    let mut text = match (code, precision) {
        (None, None) => shortest(value, spec.alternate),
        (None, Some(precision)) => no_type(value, precision, spec.alternate),
        (Some(code), precision) => {
            let notation = match code {
                b'e' | b'E' => Notation::Scientific,
                b'f' | b'F' | b'%' => Notation::Fixed,
                _ => Notation::General,
            };
            let precision = precision.unwrap_or(DEFAULT_PRECISION);
            float::magnitude(value, notation, precision, spec.alternate)
        }
    };
    if matches!(code, Some(b'E' | b'F' | b'G')) {
        text.make_uppercase();
    }
    if percent {
        text.tail.push('%');
    }
    let negative =
        value.is_sign_negative() && !value.is_nan() && !(spec.coerce_zero && text.is_zero());
    let integer_digits = text.head.bytes().take_while(u8::is_ascii_digit).count();
    let digits = text.head[..integer_digits].to_owned();
    text.head.replace_range(..integer_digits, "");
    let rest_width = text
        .len()
        .map_or(u64::MAX, |len| u64::try_from(len).unwrap_or(u64::MAX));
    let number = Number {
        sign: sign_of(negative, spec),
        prefix: b"",
        digits,
        group: spec.grouping.map(|separator| (3, separator)),
        rest: Piece::Float(text),
        rest_width,
    };
    Ok(lay_out(number, spec))
}

/// Returns the magnitude of `float` with the digits `tostring` writes, for a spec with neither a
/// type nor a precision, with a point before the exponent for `#`, which always writes one.
fn shortest(float: f64, alternate: bool) -> FloatText {
    let text = number::text(Value::Float(float.abs())).unwrap_or_default();
    let mut text = FloatText {
        head: text,
        zeros: 0,
        tail: String::new(),
    };
    if alternate
        && !text.head.contains('.')
        && let Some(at) = text.head.find('e')
    {
        text.head.insert(at, '.');
    }
    text
}

/// Returns the magnitude of `float` for a spec with a precision and no type, as `g` writes it,
/// except that it switches to scientific notation one digit sooner, and writes `.0` after a
/// whole number in fixed notation, as Python's `format` does.
fn no_type(float: f64, precision: usize, alternate: bool) -> FloatText {
    if !float.is_finite() {
        return float::magnitude(float, Notation::General, precision, alternate);
    }
    let precision = precision.max(1);
    let mut text = float::general(float.abs(), precision, alternate, precision - 1);
    if text.tail.is_empty() && !text.head.contains('.') {
        text.head.push_str(".0");
    }
    text
}

/// Lays `number` out by the width, fill, and alignment of `spec`, as CPython's
/// `calc_number_widths` and `fill_number` do: a fill of `0` with `=` becomes zeros among the
/// grouped digits.
fn lay_out<'a>(number: Number<'a>, spec: &Spec<'a>) -> Formatted<'a> {
    let (fill, align) = fill_and_align(spec, Align::Right);
    let width = spec.width.unwrap_or_default();
    let digits = u64::try_from(number.digits.len()).unwrap_or(u64::MAX);
    let outside = u64::try_from(number.sign.len() + number.prefix.len())
        .unwrap_or(u64::MAX)
        .saturating_add(number.rest_width);
    let zeros = if digits > 0 && fill.as_ref() == b"0" && align == Align::AfterSign {
        padding_zeros(digits, width.saturating_sub(outside), number.group)
    } else {
        0
    };
    let grouped = grouped_len(digits, zeros, number.group).unwrap_or(u64::MAX);
    let padding = width.saturating_sub(outside.saturating_add(grouped));
    let (left, right) = split_padding(padding, align);
    let inside = if align == Align::AfterSign {
        padding
    } else {
        0
    };
    Formatted {
        fill,
        pieces: vec![
            Piece::Fill(left),
            Piece::Bytes(Cow::Borrowed(number.sign)),
            Piece::Bytes(Cow::Borrowed(number.prefix)),
            Piece::Fill(inside),
            Piece::Digits {
                digits: number.digits,
                zeros,
                group: number.group,
            },
            number.rest,
            Piece::Fill(right),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `subject` formatted by `spec`, as text, or the error's message.
    fn formatted(subject: Subject<'_>, spec: &str) -> String {
        match format(subject, spec.as_bytes()) {
            Ok(Some(formatted)) => {
                let mut out = Vec::new();
                formatted.write(&mut out);
                assert_eq!(
                    formatted.len(),
                    Some(u64::try_from(out.len()).unwrap()),
                    "the length of {subject:?} by {spec:?}"
                );
                String::from_utf8(out).unwrap()
            }
            Ok(None) => "<tostring>".to_owned(),
            Err(message) => format!("error: {}", String::from_utf8(message).unwrap()),
        }
    }

    fn int(n: i64, spec: &str) -> String {
        formatted(Subject::Integer(n), spec)
    }

    fn float(x: f64, spec: &str) -> String {
        formatted(Subject::Float(x), spec)
    }

    fn string(s: &str, spec: &str) -> String {
        formatted(Subject::String(s.as_bytes()), spec)
    }

    #[test]
    fn an_empty_spec_asks_for_the_text_tostring_writes() {
        assert_eq!(int(5, ""), "<tostring>");
        assert_eq!(float(0.5, ""), "<tostring>");
        assert_eq!(string("a", ""), "<tostring>");
    }

    #[test]
    fn integers_take_each_base_with_its_prefix_and_sign() {
        assert_eq!(int(255, "b"), "11111111");
        assert_eq!(int(255, "#b"), "0b11111111");
        assert_eq!(int(255, "o"), "377");
        assert_eq!(int(255, "#o"), "0o377");
        assert_eq!(int(255, "x"), "ff");
        assert_eq!(int(-255, "#x"), "-0xff");
        assert_eq!(int(255, "#X"), "0XFF");
        assert_eq!(int(255, "#d"), "255");
        assert_eq!(int(255, "n"), "255");
        assert_eq!(int(5, "+"), "+5");
        assert_eq!(int(5, " "), " 5");
        assert_eq!(int(-5, " "), "-5");
        assert_eq!(int(5, "-"), "5");
        assert_eq!(int(i64::MIN, "x"), "-8000000000000000");
        assert_eq!(int(i64::MIN, "d"), "-9223372036854775808");
    }

    #[test]
    fn integers_align_and_pad_as_python_does() {
        assert_eq!(int(42, "5"), "   42");
        assert_eq!(int(42, "<5"), "42   ");
        assert_eq!(int(42, "^5"), " 42  ");
        assert_eq!(int(-42, "=6"), "-   42");
        assert_eq!(int(-42, "06"), "-00042");
        assert_eq!(int(42, "*>6"), "****42");
        assert_eq!(int(42, "<05"), "42000");
        assert_eq!(int(42, "x<05"), "42xxx");
        assert_eq!(int(42, "#08x"), "0x00002a");
        assert_eq!(int(42, "1"), "42");
    }

    #[test]
    fn grouping_puts_separators_in_the_digits_and_in_zero_padding() {
        assert_eq!(int(1_234_567, ","), "1,234,567");
        assert_eq!(int(1_234_567, "_"), "1_234_567");
        assert_eq!(int(-1_234, ","), "-1,234");
        assert_eq!(int(123, ","), "123");
        assert_eq!(int(0xdead_beef, "_x"), "dead_beef");
        assert_eq!(int(255, "#_b"), "0b1111_1111");
        assert_eq!(int(1_234, "08,"), "0,001,234");
        assert_eq!(int(1_234, "09,"), "0,001,234");
        assert_eq!(int(1_234, "010,"), "00,001,234");
        assert_eq!(int(1_234, "0=10,"), "00,001,234");
        assert_eq!(int(1_234, "0>10,"), "000001,234");
        assert_eq!(int(-1, "07_"), "-00_001");
        assert_eq!(int(5, "06_x"), "0_0005");
        assert_eq!(int(1, "05"), "00001");
        assert_eq!(float(1_234.5, "012,.2f"), "0,001,234.50");
    }

    #[test]
    fn the_type_c_writes_a_code_point_in_utf8() {
        assert_eq!(int(65, "c"), "A");
        assert_eq!(int(0x263a, "c"), "\u{263a}");
        assert_eq!(int(0x263a, "^5c"), "  \u{263a}  ");
        assert_eq!(int(65, "05c"), "0000A");
        let mut out = Vec::new();
        format(Subject::Integer(0xd800), b"c")
            .unwrap()
            .unwrap()
            .write(&mut out);
        assert_eq!(out, [0xed, 0xa0, 0x80]);
        assert_eq!(int(0x10_ffff, "c"), "\u{10ffff}");
        assert_eq!(int(0x7f, "c"), "\u{7f}");
        assert_eq!(int(0x7ff, "c"), "\u{7ff}");
    }

    #[test]
    fn integers_refuse_what_python_refuses() {
        assert_eq!(
            int(1, ".2"),
            "error: precision not allowed in integer format specifier"
        );
        assert_eq!(
            int(1, "z"),
            "error: negative zero coercion (z) not allowed in integer format specifier"
        );
        assert_eq!(
            int(65, "+c"),
            "error: sign not allowed with integer format specifier 'c'"
        );
        assert_eq!(
            int(65, "#c"),
            "error: alternate form (#) not allowed with integer format specifier 'c'"
        );
        assert_eq!(int(-1, "c"), "error: %c arg not in range(0x110000)");
        assert_eq!(int(0x11_0000, "c"), "error: %c arg not in range(0x110000)");
        assert_eq!(
            int(1, "s"),
            "error: unknown format code 's' for object of type 'integer'"
        );
        assert_eq!(
            int(1, "\u{1}"),
            "error: unknown format code '\\x1' for object of type 'integer'"
        );
        assert_eq!(
            int(1, "5 "),
            "error: unknown format code '\\x20' for object of type 'integer'"
        );
        assert_eq!(
            int(1, "é"),
            "error: unknown format code '\\xe9' for object of type 'integer'"
        );
        assert_eq!(int(1, ",c"), "error: cannot specify ',' with 'c'");
        assert_eq!(int(1, ",x"), "error: cannot specify ',' with 'x'");
        assert_eq!(int(1, ",n"), "error: cannot specify ',' with 'n'");
        assert_eq!(int(1, "_n"), "error: cannot specify '_' with 'n'");
        assert_eq!(int(1, ",,"), "error: cannot specify ',' with ','");
        assert_eq!(int(1, ",é"), "error: cannot specify ',' with '\\xe9'");
        assert_eq!(int(1, "_,"), "error: cannot specify both ',' and '_'");
        assert_eq!(int(1, ",_"), "error: cannot specify both ',' and '_'");
        assert_eq!(
            int(1, "abc"),
            "error: invalid format specifier 'abc' for object of type 'integer'"
        );
    }

    #[test]
    fn integers_take_the_float_types_as_the_nearest_float() {
        assert_eq!(int(5, ".2f"), "5.00");
        assert_eq!(int(5, "e"), "5.000000e+00");
        assert_eq!(int(1, "%"), "100.000000%");
        assert_eq!(int(i64::MAX, "g"), "9.22337e+18");
        assert_eq!(int(-5, "G"), "-5");
        assert_eq!(int(3, "E"), "3.000000E+00");
        assert_eq!(int(3, "F"), "3.000000");
    }

    #[test]
    fn floats_take_each_type() {
        assert_eq!(float(1.5, "e"), "1.500000e+00");
        assert_eq!(float(1.5, ".2E"), "1.50E+00");
        assert_eq!(float(1.5, "f"), "1.500000");
        assert_eq!(float(1.5, ".0f"), "2");
        assert_eq!(float(2.5, ".0f"), "2");
        assert_eq!(float(2.5, "#.0f"), "2.");
        assert_eq!(float(1.5, "g"), "1.5");
        assert_eq!(float(1e-5, "g"), "1e-05");
        assert_eq!(float(1e20, "G"), "1E+20");
        assert_eq!(float(1.5, "#g"), "1.50000");
        assert_eq!(float(1.5, "n"), "1.5");
        assert_eq!(float(0.25, "%"), "25.000000%");
        assert_eq!(float(0.25, ".1%"), "25.0%");
        assert_eq!(float(f64::INFINITY, "F"), "INF");
        assert_eq!(float(f64::NAN, "e"), "nan");
        assert_eq!(float(f64::NAN, "%"), "nan%");
        assert_eq!(float(-f64::INFINITY, "f"), "-inf");
        assert_eq!(float(f64::INFINITY, "E"), "INF");
        assert_eq!(float(f64::NAN, "G"), "NAN");
    }

    #[test]
    fn floats_without_a_type_write_tostring_digits_or_switch_sooner_with_a_precision() {
        assert_eq!(float(0.1, ">6"), "   0.1");
        assert_eq!(float(100.0, "+"), "+100.0");
        assert_eq!(float(1e16, "+"), "+1e+16");
        assert_eq!(float(1e16, "#"), "1.e+16");
        assert_eq!(float(1.5, "#"), "1.5");
        assert_eq!(float(1.0 / 3.0, ","), "0.33333333333333331");
        assert_eq!(float(1_234_567.0, ","), "1,234,567.0");
        assert_eq!(float(1234.5, ".4"), "1.234e+03");
        assert_eq!(float(1234.5, ".5"), "1234.5");
        assert_eq!(float(1.0, ".3"), "1.0");
        assert_eq!(float(10.0, ".3"), "10.0");
        assert_eq!(float(100.0, ".3"), "1e+02");
        assert_eq!(float(1.5, ".0"), "2e+00");
        assert_eq!(float(1.0, "#.3"), "1.00");
        assert_eq!(float(f64::INFINITY, ".3"), "inf");
        assert_eq!(float(f64::NAN, ""), "<tostring>");
        assert_eq!(float(f64::NAN, "+"), "+nan");
        assert_eq!(float(-f64::NAN, "+"), "+nan");
        assert_eq!(float(f64::NEG_INFINITY, ">6"), "  -inf");
    }

    #[test]
    fn floats_keep_or_drop_the_sign_of_a_zero() {
        assert_eq!(float(-0.0, ""), "<tostring>");
        assert_eq!(float(-0.0, "+"), "-0.0");
        assert_eq!(float(-0.0, "z"), "0.0");
        assert_eq!(float(-0.0001, ".2f"), "-0.00");
        assert_eq!(float(-0.0001, "z.2f"), "0.00");
        assert_eq!(float(-0.0001, "z.2e"), "-1.00e-04");
        assert_eq!(float(-0.5, "z.0f"), "0");
        assert_eq!(float(-0.4, "z.0f"), "0");
        assert_eq!(float(-f64::INFINITY, "z"), "-inf");
        assert_eq!(float(-0.0, "+z.1f"), "+0.0");
    }

    #[test]
    fn floats_pad_with_zeros_after_the_sign_and_inside_their_grouping() {
        assert_eq!(float(-1.5, "08.2f"), "-0001.50");
        assert_eq!(float(f64::INFINITY, "010"), "0000000inf");
        assert_eq!(float(-f64::INFINITY, "08"), "-0000inf");
        assert_eq!(float(1.5, "*^9.1f"), "***1.5***");
        assert_eq!(float(12_345.678, ",.2f"), "12,345.68");
        assert_eq!(float(12_345.678, "_.1e"), "1.2e+04");
        assert_eq!(float(1e6, ",.0f"), "1,000,000");
    }

    #[test]
    fn floats_refuse_what_python_refuses() {
        assert_eq!(
            float(1.5, "d"),
            "error: unknown format code 'd' for object of type 'float'"
        );
        assert_eq!(
            float(1.5, "_x"),
            "error: unknown format code 'x' for object of type 'float'"
        );
        assert_eq!(
            float(1.5, "c"),
            "error: unknown format code 'c' for object of type 'float'"
        );
        assert_eq!(float(1.0, "."), "error: format specifier missing precision");
        assert_eq!(float(1.0, ".2147483648f"), "error: precision too big");
        let most = format(Subject::Float(1.0), b".2147483647f")
            .unwrap()
            .unwrap();
        assert_eq!(most.len(), Some(2_147_483_649));
        assert_eq!(float(1.0, "_n"), "error: cannot specify '_' with 'n'");
        assert_eq!(
            float(1.0, "99999999999999999999"),
            "error: too many decimal digits in format string"
        );
        assert_eq!(
            float(1.0, ".99999999999999999999"),
            "error: too many decimal digits in format string"
        );
    }

    #[test]
    fn strings_pad_and_cut_by_characters() {
        assert_eq!(string("ab", "5"), "ab   ");
        assert_eq!(string("ab", ">5"), "   ab");
        assert_eq!(string("ab", "^5"), " ab  ");
        assert_eq!(string("ab", "*^6"), "**ab**");
        assert_eq!(string("abcdef", ".3"), "abc");
        assert_eq!(string("abcdef", "5.3"), "abc  ");
        assert_eq!(string("ab", "05"), "ab000");
        assert_eq!(string("ab", "1"), "ab");
        assert_eq!(string("ab", "s"), "ab");
        assert_eq!(string("é", "<3"), "é  ");
        assert_eq!(string("ab", "★^6"), "★★ab★★");
        assert_eq!(string("ééé", ".2"), "éé");
        assert_eq!(string("ab", ".0"), "");
        let mut out = Vec::new();
        let invalid = [b'a', 0xff, b'b'];
        format(Subject::String(&invalid), b"<5")
            .unwrap()
            .unwrap()
            .write(&mut out);
        assert_eq!(out, [b'a', 0xff, b'b', b' ', b' ']);
        let mut cut = Vec::new();
        format(Subject::String(&invalid), b".2")
            .unwrap()
            .unwrap()
            .write(&mut cut);
        assert_eq!(cut, [b'a', 0xff]);
        let mut filled = Vec::new();
        format(Subject::String(b"a"), b"\xff>3")
            .unwrap()
            .unwrap()
            .write(&mut filled);
        assert_eq!(filled, [0xff, 0xff, b'a']);
    }

    #[test]
    fn strings_refuse_what_python_refuses() {
        assert_eq!(
            string("a", "+"),
            "error: sign not allowed in string format specifier"
        );
        assert_eq!(
            string("a", "-"),
            "error: sign not allowed in string format specifier"
        );
        assert_eq!(
            string("a", " "),
            "error: space not allowed in string format specifier"
        );
        assert_eq!(
            string("a", "z"),
            "error: negative zero coercion (z) not allowed in string format specifier"
        );
        assert_eq!(
            string("a", "#"),
            "error: alternate form (#) not allowed in string format specifier"
        );
        assert_eq!(
            string("a", "="),
            "error: '=' alignment not allowed in string format specifier"
        );
        assert_eq!(string("a", ","), "error: cannot specify ',' with 's'");
        assert_eq!(string("a", "_"), "error: cannot specify '_' with 's'");
        assert_eq!(
            string("a", "d"),
            "error: unknown format code 'd' for object of type 'string'"
        );
        assert_eq!(
            string("a", "5.2xy"),
            "error: invalid format specifier '5.2xy' for object of type 'string'"
        );
    }

    #[test]
    fn huge_widths_and_precisions_have_a_length_before_they_are_written() {
        let wide = format(Subject::Integer(1), b"1000000000000")
            .unwrap()
            .unwrap();
        assert_eq!(wide.len(), Some(1_000_000_000_000));
        // A width that a group of a separator and three digits divides exactly can't start
        // with a separator, so one more zero goes first, as `format(1, "04,")` gives `0,001`.
        let grouped = format(Subject::Integer(1), b"01000000000000,")
            .unwrap()
            .unwrap();
        assert_eq!(grouped.len(), Some(1_000_000_000_001));
        let precise = format(Subject::Float(1.5), b".2000000000f")
            .unwrap()
            .unwrap();
        assert_eq!(precise.len(), Some(2_000_000_002));
        let fill = format(Subject::String(b"a"), b"\xe2\x98\x85<9223372036854775807")
            .unwrap()
            .unwrap();
        assert_eq!(fill.len(), None);
    }

    #[test]
    fn zeros_inside_grouping_take_the_fewest_digits_for_the_width() {
        assert_eq!(padding_zeros(4, 8, Some((3, b','))), 3);
        assert_eq!(padding_zeros(4, 0, Some((3, b','))), 0);
        assert_eq!(padding_zeros(3, 0, Some((3, b','))), 0);
        assert_eq!(padding_zeros(1, 5, Some((4, b'_'))), 4);
        assert_eq!(padding_zeros(2, 5, None), 3);
        assert_eq!(padding_zeros(5, 2, None), 0);
    }
}
