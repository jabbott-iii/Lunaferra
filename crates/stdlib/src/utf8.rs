//! The `utf8` library, §6.5 of the Lua 5.5 manual: `utf8.char`, `charpattern`, `codes`,
//! `codepoint`, `len`, and `offset`, as the [standard library spec] describes them. Each is a port
//! of PUC-Rio Lua 5.5.1's `lutf8lib.c`, and returns what PUC-Rio's returns and raises the errors it
//! raises, with each byte position counted from 0 and each range stopping before its end, and with
//! the `lax` argument of `codes`, `codepoint`, and `len`, which accepts any code point up to
//! 2^31 − 1, surrogates included, tested by Python's truth, as `string.find`'s `plain` is
//! (ADR-0025). `utf8.offset` counts characters from 0 as well: 0 is the character that holds its
//! byte, 1 the next, and -1 the one before (ADR-0064).
//!
//! Each function counts a work unit for each byte it reads or makes (ADR-0064): `len` and
//! `codepoint` one for each byte of their range, before they read it; `offset` one for each byte it
//! moves its position over; `codes`'s iteration function one for each byte from its position to
//! the end of the character it returns; and `char` one for each byte it makes.
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, NativeFunction, Value, Vm};

use crate::arguments::{
    argument, argument_error, check_integer, check_string, opt_integer, raise, value,
};
use crate::base::{open_library, push_copy, set};
use crate::string::{buffer, integer, push_bytes, text};

/// The `utf8` functions but `codes`, by name, in the order of PUC-Rio Lua 5.5.1's `funcs`.
const FUNCTIONS: [(&[u8], NativeFunction); 4] = [
    (b"offset", offset),
    (b"codepoint", codepoint),
    (b"char", char_of),
    (b"len", len),
];

/// The fields the library holds besides [`FUNCTIONS`]: `codes` and `charpattern`.
const OTHER_FIELDS: usize = 2;

/// The largest code point the functions encode, and decode with `lax`: 2^31 − 1, PUC-Rio's
/// `MAXUTF`.
const MAX_UTF: u32 = 0x7fff_ffff;

/// The largest code point of Unicode, which the functions decode without `lax`: PUC-Rio's
/// `MAXUNICODE`.
const MAX_UNICODE: u32 = 0x10_ffff;

/// The least code point that each length of encoding may hold, by its number of continuation
/// bytes, so that a longer encoding than a code point needs is refused; the first entry refuses a
/// byte from 0x80 to 0xBF where a character starts.
const LEAST: [u32; 6] = [u32::MAX, 0x80, 0x800, 0x1_0000, 0x20_0000, 0x400_0000];

/// The pattern that matches one character's encoding, as PUC-Rio's `UTF8PATT` is.
const CHAR_PATTERN: &[u8] = b"[\0-\x7F\xC2-\xFD][\x80-\xBF]*";

/// The error of a byte sequence that encodes no code point, PUC-Rio's `MSGInvalid`.
const INVALID: &[u8] = b"invalid UTF-8 code";

/// The error of a position in the middle of a character, where `utf8.offset` needs its start.
const CONTINUATION: &[u8] = b"initial position is a continuation byte";

/// Puts the `utf8` library in `vm`: the table `utf8`, with `offset`, `codepoint`, `char`, `len`,
/// `codes`, and `charpattern`, in the table of globals and in the registry's `_LOADED`, as
/// PUC-Rio's `luaopen_utf8` leaves them.
///
/// # Errors
///
/// Returns [`Error::OutOfMemory`] when the system refuses an allocation, and [`Error::MemoryLimit`]
/// when the library would take the heap past its memory limit.
///
/// # Example
///
/// ```
/// use lunaferra_stdlib::{open_base, open_utf8};
/// use lunaferra_vm::{Error, Value, Vm};
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// open_base(&mut vm)?;
/// open_utf8(&mut vm)?;
/// let source = "return utf8.len('añb'), utf8.codepoint('añb', 1), utf8.offset('añb', 2)";
/// let chunk = vm.load_text(source.as_bytes(), b"=demo", None)?;
/// let results = vm.call(chunk, &[])?;
/// assert_eq!(
///     results,
///     [3, 241, 3, 4].map(Value::Integer)
/// );
/// # Ok(())
/// # }
/// ```
pub fn open_utf8(vm: &mut Vm) -> Result<(), Error> {
    let fields = FUNCTIONS.len() + OTHER_FIELDS;
    open_library(vm, b"utf8", &FUNCTIONS, fields, |heap, library| {
        open_codes(heap, library).and_then(|()| {
            heap.create_string(CHAR_PATTERN).and_then(|pattern| {
                let set = set(heap, library, b"charpattern", pattern);
                heap.release(pattern).and(set)
            })
        })
    })
}

/// Sets `codes` in `library`: a native function that holds its two iteration functions, the strict
/// one and the lax one, so that it returns the same function on every call, as PUC-Rio's returns
/// the same C function.
fn open_codes(heap: &mut Heap, library: Value) -> Result<(), Error> {
    heap.create_native(next_strict)
        .and_then(|strict| {
            let made = heap.create_native(next_lax).and_then(|lax| {
                let made = heap.create_native_with_upvalues(codes, &[strict, lax]);
                heap.release(lax).and(made)
            });
            heap.release(strict).and(made)
        })
        .and_then(|native| {
            let set = set(heap, library, b"codes", native);
            heap.release(native).and(set)
        })
}

/// Returns whether `byte` continues a character: a byte from 0x80 to 0xBF.
const fn is_continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// Returns byte `at` of `bytes`, or 0 past the end, where PUC-Rio's C reads the zero byte that ends
/// a string.
fn byte(bytes: &[u8], at: usize) -> u8 {
    bytes.get(at).copied().unwrap_or(0)
}

/// Returns the low 8 bits of `bits`.
const fn low_byte(bits: u32) -> u8 {
    bits.to_le_bytes()[0]
}

/// Decodes the character that starts at byte `at` of `bytes`, as PUC-Rio's `utf8_decode` does, and
/// returns its code point and the position after it; or `None` for a sequence that encodes none:
/// a byte from 0x80 to 0xBF or from 0xFE up where a character starts, too few continuation bytes,
/// an encoding longer than the code point needs, or one past 2^31 − 1, and when `strict`, a code
/// point past U+10FFFF or a surrogate, from U+D800 to U+DFFF.
fn decode(bytes: &[u8], at: usize, strict: bool) -> Option<(u32, usize)> {
    let mut first = u32::from(byte(bytes, at));
    let mut code = first;
    let mut count = 0;
    if first >= 0xfe {
        return None;
    }
    if first >= 0x80 {
        code = 0;
        while first & 0x40 != 0 {
            count += 1;
            let next = byte(bytes, at + count);
            if !is_continuation(next) {
                return None;
            }
            code = (code << 6) | u32::from(next & 0x3f);
            first <<= 1;
        }
        code |= (first & 0x7f) << (count * 5);
        let least = LEAST.get(count).copied().unwrap_or(u32::MAX);
        if code > MAX_UTF || code < least {
            return None;
        }
    }
    let refused = strict && (code > MAX_UNICODE || (0xd800..=0xdfff).contains(&code));
    (!refused).then_some((code, at + count + 1))
}

/// Appends the encoding of `code`, at most 2^31 − 1, to `out`, in one to six bytes, as PUC-Rio's
/// `luaO_utf8esc` writes it.
fn encode(code: u32, out: &mut Vec<u8>) {
    if code < 0x80 {
        out.push(low_byte(code));
        return;
    }
    let mut rest = code;
    let mut room: u32 = 0x3f;
    let mut continuation = Vec::new();
    loop {
        continuation.push(0x80 | low_byte(rest & 0x3f));
        rest >>= 6;
        room >>= 1;
        if rest <= room {
            break;
        }
    }
    out.push(low_byte((!room << 1) | rest));
    out.extend(continuation.iter().rev());
}

/// Returns the position that `i` names in a string of `len` bytes: `i` itself when it isn't
/// negative, and counted back from the end otherwise, with -1 the last byte; or `None` for one
/// before the start, where PUC-Rio's `u_posrelat` gives 0.
fn start_of(i: i64, len: usize) -> Option<usize> {
    if i >= 0 {
        usize::try_from(i).ok()
    } else {
        usize::try_from(i.unsigned_abs())
            .ok()
            .and_then(|back| len.checked_sub(back))
    }
}

/// Returns the position after the last byte of a range that stops before `j` in a string of `len`
/// bytes: `j` itself when it isn't negative, and counted back from the end otherwise, so that -1
/// stops before the last byte, and 0 for one before the start.
fn end_of(j: i64, len: usize) -> usize {
    if j >= 0 {
        usize::try_from(j).unwrap_or(usize::MAX)
    } else {
        usize::try_from(j.unsigned_abs()).map_or(0, |back| len.saturating_sub(back))
    }
}

/// Returns the most bytes a scan may read before it counts them: one more than the work units
/// left, so that counting them refuses them, or every byte when the state runs without an
/// instruction limit.
fn scan_limit(heap: &Heap) -> usize {
    heap.work_left().map_or(usize::MAX, |left| {
        usize::try_from(left).map_or(usize::MAX, |left| left.saturating_add(1))
    })
}

/// Returns the position after the continuation bytes of the string `string` from byte `from` on,
/// after counting a work unit for each.
fn skip_forward(call: &mut NativeCall<'_>, string: Handle, from: usize) -> Result<usize, Error> {
    let limit = scan_limit(call.heap());
    let count = text(call.heap(), string)
        .get(from..)
        .unwrap_or_default()
        .iter()
        .take(limit)
        .take_while(|&&byte| is_continuation(byte))
        .count();
    call.heap().spend(count).map(|()| from + count)
}

/// Returns the position of the string `string` that moving back from byte `from` over
/// continuation bytes reaches, stopping at byte 0, after counting a work unit for each byte it
/// moves over, as PUC-Rio's `while (posi > 0 && iscontp(s + posi)) posi--` moves.
fn skip_back(call: &mut NativeCall<'_>, string: Handle, from: usize) -> Result<usize, Error> {
    let limit = scan_limit(call.heap());
    let count = text(call.heap(), string)
        .get(1..=from)
        .unwrap_or_default()
        .iter()
        .rev()
        .take(limit)
        .take_while(|&&byte| is_continuation(byte))
        .count();
    call.heap().spend(count).map(|()| from - count)
}

/// Returns argument `n`'s truth, by Python's rule, as the `lax` arguments read it (ADR-0025).
fn lax(call: &mut NativeCall<'_>, n: usize) -> Result<bool, Error> {
    let lax = value(call, n);
    call.truth(lax)
}

/// `utf8.char(...)`: returns the string of the encodings of its arguments, each an integer from 0
/// to 2^31 − 1, after counting a work unit for each byte.
fn char_of(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let mut encoded = Vec::new();
    for n in 1..=call.arguments().len() {
        let code = check_integer(call, n)?;
        let code = u32::try_from(code)
            .ok()
            .filter(|&code| code <= MAX_UTF)
            .ok_or_else(|| argument_error(call, n, b"value out of range"))?;
        encode(code, &mut encoded);
    }
    let mut bytes = buffer(call, encoded.len())?;
    bytes.extend_from_slice(&encoded);
    push_bytes(call, &bytes)
}

/// Returns the code points of the characters that start from byte `start` up to `end` of `bytes`,
/// or `None` at the first that encodes none.
fn decode_all(bytes: &[u8], start: usize, end: usize, strict: bool) -> Option<Vec<u32>> {
    let mut codes = Vec::new();
    let mut at = start;
    while at < end {
        let (code, next) = decode(bytes, at, strict)?;
        codes.push(code);
        at = next;
    }
    Some(codes)
}

/// `utf8.codepoint(s [, i [, j [, lax]]])`: returns the code points of the characters of `s` that
/// start from byte i up to j, after counting a work unit for each byte of the range. i is 0 by
/// default, and j the position after i once i is placed, so that a lone i names the character
/// there, -1 included. A position before the start raises `out of bounds` for i, and a j past the
/// end `out of bounds` for j; a range of more bytes than the stack has room for values raises
/// `stack overflow (string slice too long)`, and a byte sequence that encodes no code point
/// `invalid UTF-8 code`.
fn codepoint(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let string = check_string(call, 1)?;
    let size = text(call.heap(), string).len();
    let i = opt_integer(call, 2, 0)?;
    let start = start_of(i, size);
    let after = start.map_or(0, |start| integer_of(start).saturating_add(1));
    let j = opt_integer(call, 3, after)?;
    let strict = !lax(call, 4)?;
    let start = start.ok_or_else(|| argument_error(call, 2, b"out of bounds"))?;
    let end = end_of(j, size);
    if end > size {
        return Err(argument_error(call, 3, b"out of bounds"));
    }
    if start >= end {
        return Ok(());
    }
    if !call.can_push(end - start) {
        return Err(raise(call, b"stack overflow (string slice too long)"));
    }
    call.heap().spend(end - start)?;
    match decode_all(text(call.heap(), string), start, end, strict) {
        Some(codes) => codes
            .into_iter()
            .try_for_each(|code| call.push(Value::Integer(i64::from(code)))),
        None => Err(raise(call, INVALID)),
    }
}

/// Returns `n`, a position in a string, as an integer.
fn integer_of(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// The outcome of counting characters: their number, or the position of the first byte sequence
/// that encodes none.
enum Count {
    /// Every character in the range decoded, and this many start in it.
    Characters(usize),
    /// The character that starts at this byte encodes no code point.
    Invalid(usize),
}

/// Counts the characters that start from byte `start` up to `end` of `bytes`.
fn count_characters(bytes: &[u8], start: usize, end: usize, strict: bool) -> Count {
    let mut count = 0;
    let mut at = start;
    while at < end {
        match decode(bytes, at, strict) {
            Some((_, next)) => {
                count += 1;
                at = next;
            }
            None => return Count::Invalid(at),
        }
    }
    Count::Characters(count)
}

/// `utf8.len(s [, i [, j [, lax]]])`: returns the number of characters of `s` that start from byte
/// i up to j, or `fail` and the position of the first byte sequence in the range that encodes no
/// code point, after counting a work unit for each byte of the range. i is 0 and j `#s` by
/// default. An i outside the string raises `initial position out of bounds`, and a j past its end
/// `final position out of bounds`.
fn len(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let string = check_string(call, 1)?;
    let size = text(call.heap(), string).len();
    let i = opt_integer(call, 2, 0)?;
    let j = opt_integer(call, 3, integer_of(size))?;
    let strict = !lax(call, 4)?;
    let start = start_of(i, size)
        .filter(|&start| start <= size)
        .ok_or_else(|| argument_error(call, 2, b"initial position out of bounds"))?;
    let end = end_of(j, size);
    if end > size {
        return Err(argument_error(call, 3, b"final position out of bounds"));
    }
    call.heap().spend(end.saturating_sub(start))?;
    match count_characters(text(call.heap(), string), start, end, strict) {
        Count::Characters(count) => call.push(integer(count)),
        Count::Invalid(at) => call.push(Value::Nil).and_then(|()| call.push(integer(at))),
    }
}

/// Returns the start of the character after the one at byte `at` of the string `string`, after
/// counting a work unit for each byte it moves over, as PUC-Rio's
/// `do { posi++; } while (iscontp(s + posi))` moves.
fn next_start(call: &mut NativeCall<'_>, string: Handle, at: usize) -> Result<usize, Error> {
    call.heap()
        .spend(1)
        .and_then(|()| skip_forward(call, string, at + 1))
}

/// Returns the start of the character before byte `at`, which isn't 0, of the string `string`,
/// after counting a work unit for each byte it moves over, as PUC-Rio's
/// `do { posi--; } while (posi > 0 && iscontp(s + posi))` moves.
fn previous_start(call: &mut NativeCall<'_>, string: Handle, at: usize) -> Result<usize, Error> {
    call.heap()
        .spend(1)
        .and_then(|()| skip_back(call, string, at - 1))
}

/// Returns the start of the character `n` characters from the one that starts at byte `at` of the
/// string `string`, forward for a positive `n` and back for a negative one, or `None` when the
/// string ends first, as PUC-Rio's `byteoffset` moves.
fn move_by(
    call: &mut NativeCall<'_>,
    string: Handle,
    mut at: usize,
    n: i64,
) -> Result<Option<usize>, Error> {
    let size = text(call.heap(), string).len();
    let mut steps = n.unsigned_abs();
    while steps > 0 {
        if n > 0 && at < size {
            at = next_start(call, string, at)?;
        } else if n < 0 && at > 0 {
            at = previous_start(call, string, at)?;
        } else {
            return Ok(None);
        }
        steps -= 1;
    }
    Ok(Some(at))
}

/// `utf8.offset(s, n [, i])`: returns the position of the first byte of character `n` counted from
/// byte i, and the position after its last, so that `s:sub(utf8.offset(s, n))` is the character;
/// or `fail` when the string ends first (ADR-0064). Character 0 is the one that holds byte i, 1 the
/// next, and -1 the one before. i is 0 when n isn't negative, and `#s` when it is, so that
/// `utf8.offset(s, -1)` is the last character. An i outside the string raises
/// `position out of bounds`, and an i in the middle of a character, unless n is 0,
/// `initial position is a continuation byte`.
fn offset(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let string = check_string(call, 1)?;
    let size = text(call.heap(), string).len();
    let n = check_integer(call, 2)?;
    let default = if n >= 0 { 0 } else { integer_of(size) };
    let i = opt_integer(call, 3, default)?;
    let at = start_of(i, size)
        .filter(|&at| at <= size)
        .ok_or_else(|| argument_error(call, 3, b"position out of bounds"))?;
    let found = if n == 0 {
        Some(skip_back(call, string, at)?)
    } else if is_continuation(byte(text(call.heap(), string), at)) {
        return Err(raise(call, CONTINUATION));
    } else {
        move_by(call, string, at, n)?
    };
    let Some(start) = found else {
        return call.push(Value::Nil);
    };
    let first = byte(text(call.heap(), string), start);
    if is_continuation(first) {
        return Err(raise(call, CONTINUATION));
    }
    let end = if first >= 0x80 {
        skip_forward(call, string, start + 1)?
    } else {
        start + 1
    };
    call.push(integer(start))
        .and_then(|()| call.push(integer(end)))
}

/// `utf8.codes(s [, lax])`: returns an iteration function, `s`, and -1, so that a generic `for`
/// visits the position of each character's first byte and its code point; the iteration function
/// raises `invalid UTF-8 code` at a byte sequence that encodes none. A string that starts with a
/// continuation byte raises `invalid UTF-8 code` for `s` at once, as in PUC-Rio.
fn codes(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let lax = lax(call, 2)?;
    let string = check_string(call, 1)?;
    if is_continuation(byte(text(call.heap(), string), 0)) {
        return Err(argument_error(call, 1, INVALID));
    }
    let next = call.upvalue(usize::from(lax)).unwrap_or(Value::Nil);
    push_copy(call, next)
        .and_then(|()| push_copy(call, Value::String(string)))
        .and_then(|()| call.push(Value::Integer(-1)))
}

/// The strict iteration function of `utf8.codes`.
fn next_strict(call: &mut NativeCall<'_>) -> Result<(), Error> {
    next_code(call, true)
}

/// The lax iteration function of `utf8.codes`.
fn next_lax(call: &mut NativeCall<'_>) -> Result<(), Error> {
    next_code(call, false)
}

/// The iteration function of `utf8.codes`: from the byte after `i`, the position of the last
/// character it gave, or -1, it moves over continuation bytes to the next character's start, and
/// returns that position and the character's code point, or nothing past the end. A control value
/// that isn't an integer stands for -1, as PUC-Rio's `lua_tointeger` reads a value it can't
/// convert as 0. A byte sequence that encodes no code point, or one followed by a continuation
/// byte, raises `invalid UTF-8 code`. It counts a work unit for each byte from its position to the
/// end of the character.
fn next_code(call: &mut NativeCall<'_>, strict: bool) -> Result<(), Error> {
    let string = check_string(call, 1)?;
    let from = match argument(call, 2) {
        Some(Value::Integer(last)) => {
            usize::try_from(last.wrapping_add(1).cast_unsigned()).unwrap_or(usize::MAX)
        }
        _ => 0,
    };
    let at = skip_forward(call, string, from)?;
    let bytes = text(call.heap(), string);
    if at >= bytes.len() {
        return Ok(());
    }
    match decode(bytes, at, strict) {
        Some((code, next)) if !is_continuation(byte(bytes, next)) => call
            .heap()
            .spend(next - at)
            .and_then(|()| call.push(integer(at)))
            .and_then(|()| call.push(Value::Integer(i64::from(code)))),
        _ => Err(raise(call, INVALID)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the encoding of `code`.
    fn encoded(code: u32) -> Vec<u8> {
        let mut out = Vec::new();
        encode(code, &mut out);
        out
    }

    #[test]
    fn encodes_each_length_as_puc_rio_does() {
        let cases: [(u32, &[u8]); 8] = [
            (0, b"\0"),
            (0x7f, b"\x7f"),
            (0x80, b"\xc2\x80"),
            (0x7ff, b"\xdf\xbf"),
            (0xffff, b"\xef\xbf\xbf"),
            (0x10_ffff, b"\xf4\x8f\xbf\xbf"),
            (0x3ff_ffff, b"\xfb\xbf\xbf\xbf\xbf"),
            (MAX_UTF, b"\xfd\xbf\xbf\xbf\xbf\xbf"),
        ];
        for (code, bytes) in cases {
            assert_eq!(encoded(code), bytes, "{code:#x}");
            assert_eq!(
                decode(bytes, 0, false),
                Some((code, bytes.len())),
                "{code:#x}"
            );
        }
    }

    #[test]
    fn decodes_strictly_only_unicode_scalar_values() {
        for code in [0xd800, 0xdfff, 0x11_0000, MAX_UTF] {
            let bytes = encoded(code);
            assert_eq!(decode(&bytes, 0, true), None, "{code:#x}");
            assert_eq!(decode(&bytes, 0, false), Some((code, bytes.len())));
        }
        assert_eq!(decode("\u{d7ff}".as_bytes(), 0, true), Some((0xd7ff, 3)));
        assert_eq!(decode("\u{e000}".as_bytes(), 0, true), Some((0xe000, 3)));
    }

    #[test]
    fn refuses_what_encodes_no_code_point() {
        let cases: [&[u8]; 7] = [
            b"\x80",
            b"\xfe",
            b"\xff",
            b"\xc2",
            b"\xc2a",
            b"\xc0\x80",
            b"\xe0\x9f\xbf",
        ];
        for bytes in cases {
            assert_eq!(decode(bytes, 0, false), None, "{bytes:?}");
        }
        // A zero byte past the end ends a character, as the terminator does in PUC-Rio's C.
        assert_eq!(decode(b"", 0, true), Some((0, 1)));
    }

    #[test]
    fn places_positions_from_either_end() {
        assert_eq!(start_of(0, 3), Some(0));
        assert_eq!(start_of(5, 3), Some(5));
        assert_eq!(start_of(-1, 3), Some(2));
        assert_eq!(start_of(-3, 3), Some(0));
        assert_eq!(start_of(-4, 3), None);
        assert_eq!(start_of(i64::MIN, 3), None);
        assert_eq!(end_of(2, 3), 2);
        assert_eq!(end_of(-1, 3), 2);
        assert_eq!(end_of(-9, 3), 0);
        assert_eq!(end_of(i64::MIN, 3), 0);
    }
}
