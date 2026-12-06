//! `string.pack`, `string.packsize`, and `string.unpack`, §6.4.2 of the Lua 5.5 manual, as the
//! [standard library spec] describes them: each format option PUC-Rio Lua 5.5.1's `lstrlib.c`
//! reads, with the errors it raises, and `string.unpack`'s positions counted from 0. A module of its
//! own because the three functions share the reading of a format, PUC-Rio's `getoption` and
//! `getdetails`.
//!
//! A format is a list of items, each an option and its size: `i4`, `c10`, `<`, a space, or `X` with
//! the option after it, such as `Xi8`. Its sizes and its byte order are the same on every target, so
//! a string packed on one reads back the same on another, and only a NaN's bits can differ
//! (ADR-0028: the same results on every target). Each size that PUC-Rio takes from C is the one it
//! has on x86-64 Linux, where the conformance scripts' output is recorded: `l`, `L`, `j`, `J`, `T`,
//! `n`, and `d` take 8 bytes, `i` and `I` 4 without a size, `=` is little-endian, and `!` without a
//! size aligns to 16 bytes, the alignment of C's `long double` there.
//!
//! Each function counts a work unit for each item it reads, and `pack` one for each byte of its
//! result and `unpack` one for each byte of each string it returns, counted before they are made,
//! with room made for them under the memory limit (ADR-0060).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#libraries

use lunaferra_vm::{Error, Handle, NativeCall, Value};

use crate::arguments::{
    argument_error, check_integer, check_number, check_string, opt_integer, raise,
};
use crate::format::room;
use crate::string::{buffer, integer, push_bytes, search_start, text};

/// The largest size of a string or a result: the largest integer, PUC-Rio's `MAX_SIZE` on a 64-bit
/// target, on every target.
const MAX_SIZE: u64 = i64::MAX.unsigned_abs();

/// The largest number before whose next digit PUC-Rio's `getnum` reads no more: one that can't
/// pass [`MAX_SIZE`] with one digit more.
const DIGITS_LIMIT: u64 = (MAX_SIZE - 9) / 10;

/// The most bytes an integer, or the length before a string, can take: PUC-Rio's `MAXINTSIZE`.
const MAX_INT_SIZE: u64 = 16;

/// The bytes of a Lua integer: PUC-Rio's `SZINT`.
const INTEGER_SIZE: u64 = 8;

/// The bytes of C's `short`: `h` and `H`.
const SHORT_SIZE: u64 = 2;

/// The bytes of C's `int`: `i` and `I` without a size.
const INT_SIZE: u64 = 4;

/// The bytes of C's `long` on x86-64 Linux: `l` and `L`.
const LONG_SIZE: u64 = 8;

/// The bytes of C's `size_t` on a 64-bit target: `T`, and `s` without a size.
const SIZE_T_SIZE: u64 = 8;

/// The alignment that `!` sets without a size: that of C's `long double` on x86-64 Linux,
/// PUC-Rio's alignment of `LUAI_MAXALIGN` there.
const NATIVE_ALIGN: u64 = 16;

/// The byte order that `=` sets: little-endian, as on every target Lunaferra supports.
const NATIVE_LITTLE: bool = true;

/// The error of an `X` with no option after it that it can align to.
const BAD_ALIGN_OPTION: &[u8] = b"invalid next option for option 'X'";

/// An option of a format, with the size it gives, as PUC-Rio's `KOption` and `getoption` classify
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// A signed integer of this many bytes: `b`, `h`, `i`, `l`, and `j`.
    Signed(u64),
    /// An unsigned integer of this many bytes: `B`, `H`, `I`, `L`, `J`, and `T`.
    Unsigned(u64),
    /// A float of 4 bytes, C's `float`: `f`.
    Single,
    /// A float of 8 bytes, a Lua float: `n` and `d`.
    Double,
    /// A string of this many bytes, padded with zeros: `c`.
    Fixed(u64),
    /// A string after its length, an unsigned integer of this many bytes: `s`.
    Counted(u64),
    /// A string ended by a zero byte: `z`.
    Zero,
    /// One byte of padding: `x`.
    Padding,
    /// Padding to the alignment of the option after it, which is otherwise ignored: `X`.
    Align,
    /// A space, or a setting: `<`, `>`, `=`, or `!`.
    Nothing,
}

impl Item {
    /// Returns the bytes the item takes before alignment, as `getoption` gives them, which is also
    /// the alignment it asks for: none for `z`, `X`, a space, or a setting.
    const fn size(self) -> u64 {
        match self {
            Self::Signed(size) | Self::Unsigned(size) | Self::Fixed(size) | Self::Counted(size) => {
                size
            }
            Self::Single => 4,
            Self::Double => 8,
            Self::Padding => 1,
            Self::Zero | Self::Align | Self::Nothing => 0,
        }
    }
}

/// An item of a format and the padding before it that aligns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    /// The item.
    item: Item,
    /// The zero bytes before it, fewer than [`MAX_INT_SIZE`].
    pad: usize,
}

/// Why a format can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fault {
    /// An error with this message, which PUC-Rio raises with `luaL_error`.
    Message(Vec<u8>),
    /// A bad first argument, the format, for this reason, which PUC-Rio raises with
    /// `luaL_argerror`.
    Format(&'static [u8]),
}

/// Reads the items of a format in turn, with the settings its options change, as PUC-Rio's
/// `Header` keeps them. A format ends at its end or at its first zero byte, where its C string
/// ends in PUC-Rio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reader {
    /// Where the next item starts.
    at: usize,
    /// Whether integers and floats take their least significant byte first.
    little: bool,
    /// The most that an item is aligned to.
    max_align: u64,
}

impl Reader {
    /// Returns a reader at the start of a format, little-endian and aligning nothing, as
    /// `initheader` leaves PUC-Rio's `Header`.
    const fn new() -> Self {
        Self {
            at: 0,
            little: NATIVE_LITTLE,
            max_align: 1,
        }
    }

    /// Returns the byte of `format` where the reader is, or `None` at the format's end.
    fn peek(&self, format: &[u8]) -> Option<u8> {
        format.get(self.at).copied().filter(|&byte| byte != 0)
    }

    /// Returns the next byte of `format` and moves past it, or `None` at the format's end.
    fn take(&mut self, format: &[u8]) -> Option<u8> {
        let byte = self.peek(format)?;
        self.at += 1;
        Some(byte)
    }

    /// Reads a decimal number, or returns `None` where none starts, as PUC-Rio's `getnum` does:
    /// it stops before a digit that could take the number past [`MAX_SIZE`], which the next item
    /// then reads as an option.
    fn number(&mut self, format: &[u8]) -> Option<u64> {
        let digit = |reader: &Self| {
            reader
                .peek(format)
                .filter(u8::is_ascii_digit)
                .map(|digit| u64::from(digit - b'0'))
        };
        let mut number = digit(self)?;
        self.at += 1;
        while number <= DIGITS_LIMIT
            && let Some(next) = digit(self)
        {
            number = number * 10 + next;
            self.at += 1;
        }
        Some(number)
    }

    /// Reads the size of an integer, or `default` where no number follows, as PUC-Rio's
    /// `getnumlimit` does: from 1 to [`MAX_INT_SIZE`].
    fn int_size(&mut self, format: &[u8], default: u64) -> Result<u64, Fault> {
        let size = self.number(format).unwrap_or(default);
        if (1..=MAX_INT_SIZE).contains(&size) {
            Ok(size)
        } else {
            let message = format!(
                "integral size ({}) out of limits [1,{MAX_INT_SIZE}]",
                c_int(size)
            );
            Err(Fault::Message(message.into_bytes()))
        }
    }

    /// Reads what follows the option `option` in `format` and returns its item, as PUC-Rio's
    /// `getoption` does, after applying a setting.
    fn option(&mut self, format: &[u8], option: u8) -> Result<Item, Fault> {
        Ok(match option {
            b'b' => Item::Signed(1),
            b'B' => Item::Unsigned(1),
            b'h' => Item::Signed(SHORT_SIZE),
            b'H' => Item::Unsigned(SHORT_SIZE),
            b'l' => Item::Signed(LONG_SIZE),
            b'L' => Item::Unsigned(LONG_SIZE),
            b'j' => Item::Signed(INTEGER_SIZE),
            b'J' => Item::Unsigned(INTEGER_SIZE),
            b'T' => Item::Unsigned(SIZE_T_SIZE),
            b'f' => Item::Single,
            b'n' | b'd' => Item::Double,
            b'i' => Item::Signed(self.int_size(format, INT_SIZE)?),
            b'I' => Item::Unsigned(self.int_size(format, INT_SIZE)?),
            b's' => Item::Counted(self.int_size(format, SIZE_T_SIZE)?),
            b'c' => {
                Item::Fixed(self.number(format).ok_or_else(|| {
                    Fault::Message(b"missing size for format option 'c'".to_vec())
                })?)
            }
            b'z' => Item::Zero,
            b'x' => Item::Padding,
            b'X' => Item::Align,
            b' ' => Item::Nothing,
            b'<' | b'>' | b'=' => {
                self.little = match option {
                    b'<' => true,
                    b'>' => false,
                    _ => NATIVE_LITTLE,
                };
                Item::Nothing
            }
            b'!' => {
                self.max_align = self.int_size(format, NATIVE_ALIGN)?;
                Item::Nothing
            }
            other => {
                let message = [&b"invalid format option '"[..], &[other], b"'"].concat();
                return Err(Fault::Message(message));
            }
        })
    }

    /// Reads the next item of `format`, with the padding that aligns it after `offset` bytes, or
    /// returns `None` at the format's end, as PUC-Rio's `getdetails` does. An `X` reads the option
    /// after it, which must ask for an alignment, and aligns to that.
    fn item(&mut self, format: &[u8], offset: u64) -> Result<Option<Step>, Fault> {
        let Some(option) = self.take(format) else {
            return Ok(None);
        };
        let item = self.option(format, option)?;
        let align = if item == Item::Align {
            let next = self.take(format).ok_or(Fault::Format(BAD_ALIGN_OPTION))?;
            match self.option(format, next)? {
                Item::Fixed(_) => 0,
                next => next.size(),
            }
        } else {
            item.size()
        };
        if item == Item::Align && align == 0 {
            return Err(Fault::Format(BAD_ALIGN_OPTION));
        }
        if align <= 1 || matches!(item, Item::Fixed(_)) {
            return Ok(Some(Step { item, pad: 0 }));
        }
        let align = align.min(self.max_align);
        if !align.is_power_of_two() {
            return Err(Fault::Format(b"format asks for alignment not power of 2"));
        }
        let pad = (align - (offset & (align - 1))) & (align - 1);
        Ok(Some(Step {
            item,
            pad: usize::try_from(pad).unwrap_or_default(),
        }))
    }
}

/// Returns what C's `%d` writes for `size` passed where an `int` goes, as PUC-Rio passes a
/// `size_t` to `luaL_error`: the value of its low 32 bits as a signed integer, which every 64-bit
/// calling convention gives.
fn c_int(size: u64) -> i32 {
    u32::try_from(size & u64::from(u32::MAX))
        .unwrap_or_default()
        .cast_signed()
}

/// Reads the next item of the format, the string `format`, and counts a work unit for it, or
/// returns `None` at the format's end.
fn next_item(
    call: &mut NativeCall<'_>,
    format: Handle,
    reader: &mut Reader,
    offset: u64,
) -> Result<Option<Step>, Error> {
    match reader.item(text(call.heap(), format), offset) {
        Ok(Some(step)) => call.heap().spend(1).map(|()| Some(step)),
        Ok(None) => Ok(None),
        Err(Fault::Message(message)) => Err(raise(call, &message)),
        Err(Fault::Format(reason)) => Err(argument_error(call, 1, reason)),
    }
}

/// Writes `n`, the bits of an integer, in `size` bytes to `out`, as PUC-Rio's `packint` does: the
/// bytes past the eighth are all ones when `negative`, so that they extend the sign, and zeros
/// otherwise, and `little` puts the least significant byte first.
fn pack_integer(out: &mut Vec<u8>, n: u64, size: u64, little: bool, negative: bool) {
    let fill = if negative { u8::MAX } else { 0 };
    let start = out.len();
    let bytes = n.to_le_bytes();
    out.extend((0..size).map(|i| {
        usize::try_from(i)
            .ok()
            .and_then(|i| bytes.get(i).copied())
            .unwrap_or(fill)
    }));
    if !little && let Some(written) = out.get_mut(start..) {
        written.reverse();
    }
}

/// Returns the bits of the integer in `bytes` that fit in 64 bits: its eight least significant
/// bytes, which `little` says come first.
fn low_bits(bytes: &[u8], little: bool) -> u64 {
    let size = bytes.len();
    (0..size.min(8)).rev().fold(0, |bits, i| {
        let at = if little { i } else { size - 1 - i };
        (bits << 8) | u64::from(bytes.get(at).copied().unwrap_or_default())
    })
}

/// Returns the integer in `bytes`, at most [`MAX_INT_SIZE`] of them, as PUC-Rio's `unpackint`
/// reads it: one of fewer than 8 bytes extends its sign when `signed`, and `None` stands for one
/// of more than 8 bytes whose bytes past the eighth don't extend the sign of the first eight.
fn unpack_integer(bytes: &[u8], little: bool, signed: bool) -> Option<i64> {
    let size = bytes.len();
    let bits = low_bits(bytes, little);
    if size < 8 {
        let bits = if signed {
            let sign = 1_u64 << (size * 8 - 1);
            (bits ^ sign).wrapping_sub(sign)
        } else {
            bits
        };
        return Some(bits.cast_signed());
    }
    let value = bits.cast_signed();
    let fill = if signed && value < 0 { u8::MAX } else { 0 };
    (8..size)
        .all(|i| bytes.get(if little { i } else { size - 1 - i }) == Some(&fill))
        .then_some(value)
}

/// Returns the float nearest `x` with 4 bytes, ties to even, as C's conversion of a `double` to
/// a `float` gives it.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a float of 4 bytes is the nearest to the float of 8, as C converts it"
)]
const fn single(x: f64) -> f32 {
    x as f32
}

/// Returns argument `n` of a call of `string.pack`, checked by `check`, which expects a value of
/// type `expected`. The first argument past the last is the `nil` that PUC-Rio's `str_pack`
/// pushes to mark the arguments' end, so its error names `nil` where other functions name
/// `no value`.
fn packed<T>(
    call: &mut NativeCall<'_>,
    n: usize,
    expected: &str,
    check: fn(&mut NativeCall<'_>, usize) -> Result<T, Error>,
) -> Result<T, Error> {
    if n > call.arguments().len() {
        let message = format!("{expected} expected, got nil");
        Err(argument_error(call, n, message.as_bytes()))
    } else {
        check(call, n)
    }
}

/// Adds `pad` zero bytes to `out`.
fn zeros(out: &mut Vec<u8>, pad: usize) {
    out.resize(out.len().saturating_add(pad), 0);
}

/// Returns `size`, a size that fits in a string, or the largest `usize` for one that doesn't fit in
/// memory, which then can't be made.
fn length(size: u64) -> usize {
    usize::try_from(size).unwrap_or(usize::MAX)
}

/// `string.pack(fmt, v1, v2, ...)`: returns a string of the values `v1`, `v2`, ... written as the
/// format `fmt` says, as PUC-Rio's `str_pack` writes them.
pub(crate) fn pack(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let format = check_string(call, 1)?;
    let mut reader = Reader::new();
    let (mut out, mut total, mut arg) = (Vec::new(), 0_u64, 1);
    while let Some(Step { item, pad }) = next_item(call, format, &mut reader, total)? {
        let size = item.size();
        let pad_size = u64::try_from(pad).unwrap_or_default();
        if size + pad_size > MAX_SIZE.saturating_sub(total) {
            return Err(argument_error(call, arg, b"result too long"));
        }
        total += pad_size + size;
        let little = reader.little;
        match item {
            Item::Signed(size) => {
                arg += 1;
                let n = packed(call, arg, "number", check_integer)?;
                if size < INTEGER_SIZE {
                    let limit = 1_i64 << (size * 8 - 1);
                    if !(-limit..limit).contains(&n) {
                        return Err(argument_error(call, arg, b"integer overflow"));
                    }
                }
                room(call, &mut out, pad + length(size))?;
                zeros(&mut out, pad);
                pack_integer(&mut out, n.cast_unsigned(), size, little, n < 0);
            }
            Item::Unsigned(size) => {
                arg += 1;
                let n = packed(call, arg, "number", check_integer)?;
                if size < INTEGER_SIZE && n.cast_unsigned() >= 1_u64 << (size * 8) {
                    return Err(argument_error(call, arg, b"unsigned overflow"));
                }
                room(call, &mut out, pad + length(size))?;
                zeros(&mut out, pad);
                pack_integer(&mut out, n.cast_unsigned(), size, little, false);
            }
            Item::Single | Item::Double => {
                arg += 1;
                let x = packed(call, arg, "number", check_number)?;
                let bits = if item == Item::Single {
                    u64::from(single(x).to_bits())
                } else {
                    x.to_bits()
                };
                room(call, &mut out, pad + length(size))?;
                zeros(&mut out, pad);
                pack_integer(&mut out, bits, size, little, false);
            }
            Item::Fixed(size) => {
                arg += 1;
                let string = packed(call, arg, "string", check_string)?;
                let len = text(call.heap(), string).len();
                if u64::try_from(len).unwrap_or(u64::MAX) > size {
                    return Err(argument_error(call, arg, b"string longer than given size"));
                }
                room(call, &mut out, length(size))?;
                out.extend_from_slice(text(call.heap(), string));
                zeros(&mut out, length(size) - len);
            }
            Item::Counted(size) => {
                arg += 1;
                let string = packed(call, arg, "string", check_string)?;
                let len = text(call.heap(), string).len();
                let len_bits = u64::try_from(len).unwrap_or(u64::MAX);
                if size < INTEGER_SIZE && len_bits >= 1_u64 << (size * 8) {
                    let reason = b"string length does not fit in given size";
                    return Err(argument_error(call, arg, reason));
                }
                room(call, &mut out, pad + length(size) + len)?;
                zeros(&mut out, pad);
                pack_integer(&mut out, len_bits, size, little, false);
                out.extend_from_slice(text(call.heap(), string));
                total = total.saturating_add(len_bits);
            }
            Item::Zero => {
                arg += 1;
                let string = packed(call, arg, "string", check_string)?;
                let len = text(call.heap(), string).len();
                if text(call.heap(), string).contains(&0) {
                    return Err(argument_error(call, arg, b"string contains zeros"));
                }
                room(call, &mut out, len + 1)?;
                out.extend_from_slice(text(call.heap(), string));
                out.push(0);
                total = total.saturating_add(u64::try_from(len + 1).unwrap_or(u64::MAX));
            }
            Item::Padding => {
                room(call, &mut out, pad + 1)?;
                zeros(&mut out, pad + 1);
            }
            Item::Align | Item::Nothing => {
                room(call, &mut out, pad)?;
                zeros(&mut out, pad);
            }
        }
    }
    push_bytes(call, &out)
}

/// `string.packsize(fmt)`: returns the length of a string that `string.pack` writes with the
/// format `fmt`, which can't hold a string of a length it doesn't fix, as PUC-Rio's `str_packsize`
/// does.
pub(crate) fn packsize(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let format = check_string(call, 1)?;
    let mut reader = Reader::new();
    let mut total = 0_u64;
    while let Some(Step { item, pad }) = next_item(call, format, &mut reader, total)? {
        if matches!(item, Item::Counted(_) | Item::Zero) {
            return Err(argument_error(call, 1, b"variable-length format"));
        }
        let size = item.size() + u64::try_from(pad).unwrap_or_default();
        if total > MAX_SIZE.saturating_sub(size) {
            return Err(argument_error(call, 1, b"format result too large"));
        }
        total += size;
    }
    call.push(Value::Integer(total.cast_signed()))
}

/// Pushes what `push` made as a result of `string.unpack`, or raises PUC-Rio's
/// `stack overflow (too many results)` when the stack has no room for it.
fn result(call: &mut NativeCall<'_>, pushed: Result<(), Error>) -> Result<(), Error> {
    match pushed {
        Err(Error::StackOverflow) => Err(raise(call, b"stack overflow (too many results)")),
        other => other,
    }
}

/// Pushes the bytes of the string `data` in `range` as a new string, after counting a work unit
/// for each and making room for them under the memory limit.
fn push_slice(
    call: &mut NativeCall<'_>,
    data: Handle,
    range: std::ops::Range<usize>,
) -> Result<(), Error> {
    let mut bytes = buffer(call, range.len())?;
    bytes.extend_from_slice(text(call.heap(), data).get(range).unwrap_or_default());
    let pushed = push_bytes(call, &bytes);
    result(call, pushed)
}

/// `string.unpack(fmt, s [, pos])`: returns the values written in `s` from `pos` on as the format
/// `fmt` says, then the position after the last byte it read, as PUC-Rio's `str_unpack` reads
/// them. `pos` is 0 by default, and a negative `pos` counts back from the end of `s`.
pub(crate) fn unpack(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let format = check_string(call, 1)?;
    let data = check_string(call, 2)?;
    let len = text(call.heap(), data).len();
    let init = opt_integer(call, 3, 0)?;
    let mut pos = search_start(init, len)
        .ok_or_else(|| argument_error(call, 3, b"initial position out of string"))?;
    let mut reader = Reader::new();
    let offset = |pos: usize| u64::try_from(pos).unwrap_or(u64::MAX);
    while let Some(Step { item, pad }) = next_item(call, format, &mut reader, offset(pos))? {
        let size = item.size();
        if offset(pad) + size > offset(len - pos) {
            return Err(argument_error(call, 2, b"data string too short"));
        }
        pos += pad;
        let size = length(size);
        let little = reader.little;
        match item {
            Item::Signed(_) | Item::Unsigned(_) | Item::Counted(_) => {
                let bytes = text(call.heap(), data).get(pos..pos + size);
                let signed = matches!(item, Item::Signed(_));
                let Some(n) = unpack_integer(bytes.unwrap_or_default(), little, signed) else {
                    let message = format!("{size}-byte integer does not fit into Lua Integer");
                    return Err(raise(call, message.as_bytes()));
                };
                if matches!(item, Item::Counted(_)) {
                    let string_len = n.cast_unsigned();
                    if string_len > offset(len - pos - size) {
                        return Err(argument_error(call, 2, b"data string too short"));
                    }
                    let start = pos + size;
                    pos += length(string_len);
                    push_slice(call, data, start..pos + size)?;
                } else {
                    let pushed = call.push(Value::Integer(n));
                    result(call, pushed)?;
                }
            }
            Item::Single | Item::Double => {
                let bytes = text(call.heap(), data).get(pos..pos + size);
                let bits = low_bits(bytes.unwrap_or_default(), little);
                let x = if item == Item::Single {
                    f64::from(f32::from_bits(u32::try_from(bits).unwrap_or_default()))
                } else {
                    f64::from_bits(bits)
                };
                let pushed = call.push(Value::Float(x));
                result(call, pushed)?;
            }
            Item::Fixed(_) => push_slice(call, data, pos..pos + size)?,
            Item::Zero => {
                let rest = text(call.heap(), data).get(pos..).unwrap_or_default();
                let Some(string_len) = rest.iter().position(|&byte| byte == 0) else {
                    let reason = b"unfinished string for format 'z'";
                    return Err(argument_error(call, 2, reason));
                };
                push_slice(call, data, pos..pos + string_len)?;
                pos += string_len + 1;
            }
            Item::Padding | Item::Align | Item::Nothing => {}
        }
        pos += size;
    }
    let pushed = call.push(integer(pos));
    result(call, pushed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the items of `format` with their padding, from offset 0, and the reader's settings
    /// after them, or the fault that stopped it.
    fn items(format: &[u8]) -> Result<(Vec<(Item, usize)>, Reader), Fault> {
        let mut reader = Reader::new();
        let mut items = Vec::new();
        let mut offset = 0;
        while let Some(Step { item, pad }) = reader.item(format, offset)? {
            offset += u64::try_from(pad).unwrap() + item.size();
            items.push((item, pad));
        }
        Ok((items, reader))
    }

    fn message(text: &str) -> Fault {
        Fault::Message(text.as_bytes().to_vec())
    }

    #[test]
    fn each_option_gives_its_item_and_size() {
        let (found, _) = items(b"bBhHlLjJTfndi3I5s2c7zx iIs<>=!").unwrap();
        let found: Vec<_> = found
            .into_iter()
            .map(|(item, pad)| {
                assert_eq!(pad, 0, "nothing is aligned before `!`");
                item
            })
            .collect();
        assert_eq!(
            found,
            [
                Item::Signed(1),
                Item::Unsigned(1),
                Item::Signed(2),
                Item::Unsigned(2),
                Item::Signed(8),
                Item::Unsigned(8),
                Item::Signed(8),
                Item::Unsigned(8),
                Item::Unsigned(8),
                Item::Single,
                Item::Double,
                Item::Double,
                Item::Signed(3),
                Item::Unsigned(5),
                Item::Counted(2),
                Item::Fixed(7),
                Item::Zero,
                Item::Padding,
                Item::Nothing,
                Item::Signed(4),
                Item::Unsigned(4),
                Item::Counted(8),
                Item::Nothing,
                Item::Nothing,
                Item::Nothing,
                Item::Nothing,
            ]
        );
        let sizes = [
            Item::Single,
            Item::Double,
            Item::Padding,
            Item::Align,
            Item::Zero,
        ];
        assert_eq!(sizes.map(Item::size), [4, 8, 1, 0, 0]);
    }

    #[test]
    fn x_aligns_to_the_option_after_it_and_refuses_one_without_alignment() {
        assert_eq!(
            items(b"!b Xi4 i2").map(|(found, _)| found),
            Ok(vec![
                (Item::Nothing, 0),
                (Item::Signed(1), 0),
                (Item::Nothing, 0),
                (Item::Align, 3),
                (Item::Nothing, 0),
                (Item::Signed(2), 0),
            ])
        );
        let refused = Err(Fault::Format(BAD_ALIGN_OPTION));
        for format in [&b"X"[..], b"X\0i4", b"Xc1", b"Xz", b"X ", b"X<", b"X!"] {
            assert_eq!(items(format).map(|_| ()), refused, "{format:?}");
        }
        assert_eq!(
            items(b"Xc").map(|_| ()),
            Err(message("missing size for format option 'c'"))
        );
        assert_eq!(
            items(b"Xx").map(|(found, _)| found),
            Ok(vec![(Item::Align, 0)])
        );
    }

    #[test]
    fn a_format_ends_at_its_first_zero_byte() {
        assert_eq!(
            items(b"i\0i").map(|(found, _)| found),
            Ok(vec![(Item::Signed(4), 0)])
        );
        assert_eq!(items(b"").map(|(found, _)| found), Ok(Vec::new()));
    }

    #[test]
    fn settings_change_the_byte_order_and_the_alignment() {
        let reader =
            |format: &[u8]| items(format).map(|(_, reader)| (reader.little, reader.max_align));
        assert_eq!(reader(b""), Ok((true, 1)));
        assert_eq!(reader(b">"), Ok((false, 1)));
        assert_eq!(reader(b"><"), Ok((true, 1)));
        assert_eq!(reader(b">="), Ok((true, 1)));
        assert_eq!(reader(b"!"), Ok((true, 16)));
        assert_eq!(reader(b"!2"), Ok((true, 2)));
        assert_eq!(
            reader(b"!3 i4"),
            Err(Fault::Format(b"format asks for alignment not power of 2"))
        );
        // An alignment past the most is cut to it, so 3 bytes align to 2 under `!2`.
        assert_eq!(
            items(b"!2 b i3").map(|(found, _)| found),
            Ok(vec![
                (Item::Nothing, 0),
                (Item::Nothing, 0),
                (Item::Signed(1), 0),
                (Item::Nothing, 0),
                (Item::Signed(3), 1),
            ])
        );
        // A string of fixed size and a zero-ended one are never aligned.
        assert_eq!(
            items(b"!8 b c8 z").map(|(found, _)| found),
            Ok(vec![
                (Item::Nothing, 0),
                (Item::Nothing, 0),
                (Item::Signed(1), 0),
                (Item::Nothing, 0),
                (Item::Fixed(8), 0),
                (Item::Nothing, 0),
                (Item::Zero, 0),
            ])
        );
    }

    #[test]
    fn an_integer_size_runs_from_1_to_16() {
        assert_eq!(
            items(b"i1i16").map(|(found, _)| found),
            Ok(vec![(Item::Signed(1), 0), (Item::Signed(16), 0)])
        );
        for (format, size) in [
            (&b"i0"[..], "0"),
            (b"I17", "17"),
            (b"s0", "0"),
            (b"!17", "17"),
            // PUC-Rio writes the size's low 32 bits as a C `int`.
            (b"i4294967297", "1"),
            (b"i4294967295", "-1"),
            (b"i2147483648", "-2147483648"),
        ] {
            let text = format!("integral size ({size}) out of limits [1,16]");
            assert_eq!(items(format).map(|_| ()), Err(message(&text)), "{format:?}");
        }
    }

    #[test]
    fn a_number_stops_before_a_digit_that_could_pass_the_largest_size() {
        assert_eq!(
            items(b"c9223372036854775799").map(|(found, _)| found),
            Ok(vec![(Item::Fixed(9_223_372_036_854_775_799), 0)])
        );
        assert_eq!(
            items(b"c9223372036854775807").map(|_| ()),
            Err(message("invalid format option '7'"))
        );
        assert_eq!(
            items(b"c").map(|_| ()),
            Err(message("missing size for format option 'c'"))
        );
        assert_eq!(
            items(b"c0").map(|(found, _)| found),
            Ok(vec![(Item::Fixed(0), 0)])
        );
    }

    #[test]
    fn an_unknown_option_is_named_byte_for_byte() {
        assert_eq!(
            items(b"y").map(|_| ()),
            Err(message("invalid format option 'y'"))
        );
        assert_eq!(
            items(b"\xC8").map(|_| ()),
            Err(Fault::Message(b"invalid format option '\xC8'".to_vec()))
        );
    }

    #[test]
    fn integers_round_trip_in_either_byte_order_and_any_size() {
        let pack = |n: i64, size: u64, little: bool, signed: bool| {
            let mut out = Vec::new();
            pack_integer(&mut out, n.cast_unsigned(), size, little, signed && n < 0);
            out
        };
        assert_eq!(pack(1, 4, true, true), [1, 0, 0, 0]);
        assert_eq!(pack(1, 4, false, true), [0, 0, 0, 1]);
        assert_eq!(pack(-2, 3, true, true), [0xfe, 0xff, 0xff]);
        assert_eq!(pack(-1, 10, false, true), [0xff; 10]);
        assert_eq!(
            pack(-1, 10, true, false),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0]
        );
        for n in [
            0,
            1,
            -1,
            127,
            -128,
            i64::MAX,
            i64::MIN,
            0x0102_0304_0506_0708,
        ] {
            for size in 1..=16 {
                for little in [true, false] {
                    let bytes = pack(n, size, little, true);
                    // An integer of fewer than 8 bytes keeps its low bytes and their sign.
                    let expected = if size >= 8 {
                        n
                    } else {
                        let shift = 64 - 8 * u32::try_from(size).unwrap();
                        (n << shift) >> shift
                    };
                    assert_eq!(
                        unpack_integer(&bytes, little, true),
                        Some(expected),
                        "{n} {size} {little}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_integer_past_eight_bytes_must_extend_its_sign() {
        let mut bytes = vec![0xff; 8];
        bytes.push(0);
        assert_eq!(unpack_integer(&bytes, true, true), None);
        assert_eq!(unpack_integer(&bytes, true, false), Some(-1));
        bytes[8] = 0xff;
        assert_eq!(unpack_integer(&bytes, true, true), Some(-1));
        assert_eq!(unpack_integer(&bytes, true, false), None);
        // Big-endian, the byte past the eighth comes first.
        assert_eq!(
            unpack_integer(&[1, 0, 0, 0, 0, 0, 0, 0, 2], false, true),
            None
        );
        assert_eq!(
            unpack_integer(&[0, 0, 0, 0, 0, 0, 0, 0, 2], false, true),
            Some(2)
        );
        assert_eq!(unpack_integer(&[0x80], true, false), Some(128));
        assert_eq!(unpack_integer(&[0x80], true, true), Some(-128));
    }

    #[test]
    fn a_c_int_keeps_the_low_32_bits() {
        assert_eq!(c_int(17), 17);
        assert_eq!(c_int(u64::from(u32::MAX)), -1);
        assert_eq!(c_int(1 << 32), 0);
    }
}
