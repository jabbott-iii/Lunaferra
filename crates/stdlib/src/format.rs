//! `string.format`, §6.4 of the Lua 5.5 manual, as the [standard library spec] describes it: each
//! conversion PUC-Rio Lua 5.5.1's `str_format` supports, `%c`, `%d`, `%i`, `%u`, `%o`, `%x`, `%X`,
//! `%a`, `%A`, `%e`, `%E`, `%f`, `%g`, `%G`, `%p`, `%q`, and `%s`, with the flags, widths, and
//! precisions it accepts and the errors it raises. A module of its own because it ports C's
//! `printf` for each conversion, which glibc's writes on Linux, where PUC-Rio's results come from.
//!
//! The digits of `%e`, `%f`, and `%g` come from [`format_float`], which writes them exactly, as
//! glibc does, and `%a` writes a float's bits in hexadecimal here. Every NaN is `nan`, whatever its
//! sign (ADR-0028). `%p` writes an object's ID, as `#` and the number, where PUC-Rio writes an
//! address (ADR-0019), and `(null)` for a value that is no object, as PUC-Rio does. No conversion
//! takes a string for a number (ADR-0023), and the integer conversions take no float (ADR-0024).
//!
//! Each byte of the result counts as a work unit, and the result's buffer makes room for each piece
//! under the memory limit, before the piece is written (ADR-0060).
//!
//! [standard library spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/stdlib.md#number-formatting

use lunaferra_vm::{
    Arenas, Error, Handle, Heap, NativeCall, Notation, Value, format_float, quote, quoted_len,
};

use crate::arguments::{
    argument, argument_error, check_integer, check_number, check_string, raise,
};

/// The bytes PUC-Rio's `getformat` takes into a conversion spec before its specifier: the flags,
/// the digits, and the point.
const SPANNED: &[u8] = b"-+#0 123456789.";

/// The length at which a conversion spec, its flags, width, precision, and specifier, is too long:
/// PUC-Rio's `MAX_FORMAT - 10`.
const TOO_LONG: usize = 22;

/// The flags of `%a`, `%A`, `%e`, `%E`, `%f`, `%g`, and `%G`: PUC-Rio's `L_FMTFLAGSF`.
const FLOAT_FLAGS: &[u8] = b"-+#0 ";

/// The flags of `%o`, `%x`, and `%X`: PUC-Rio's `L_FMTFLAGSX`.
const HEX_FLAGS: &[u8] = b"-#0";

/// The flags of `%d` and `%i`: PUC-Rio's `L_FMTFLAGSI`.
const INTEGER_FLAGS: &[u8] = b"-+0 ";

/// The flags of `%u`: PUC-Rio's `L_FMTFLAGSU`.
const UNSIGNED_FLAGS: &[u8] = b"-0";

/// The flags of `%c`, `%p`, and `%s`: PUC-Rio's `L_FMTFLAGSC`.
const PLAIN_FLAGS: &[u8] = b"-";

/// The length from which `%s` with a width but no precision writes a string whole, unpadded, as
/// PUC-Rio's `str_format` does.
const LONG_STRING: usize = 100;

/// The hexadecimal digits of a float's fraction: 52 bits.
const FRACTION_DIGITS: usize = 13;

/// The bits of a float's fraction.
const FRACTION_BITS: u32 = 52;

/// The flags, the width, and the precision of a conversion, read from its spec.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Conversion {
    /// `-`: pad on the right.
    left: bool,
    /// `+`: write `+` before a number that isn't negative.
    plus: bool,
    /// A space: write a space before a number that isn't negative, unless `+` is given.
    space: bool,
    /// `#`: the alternate form.
    alternate: bool,
    /// `0`: pad a number with zeros after its sign and prefix.
    zero: bool,
    /// The least length of the result, padded to it.
    width: usize,
    /// The precision, if the spec has a point.
    precision: Option<usize>,
}

/// The text `%s` writes: a string's bytes, or a number's text, which a `__tostring` may return.
enum Text {
    /// A string in the heap.
    String(Handle),
    /// A number's text.
    Number(Vec<u8>),
}

impl Text {
    /// Returns the bytes of the text.
    fn bytes<'a>(&'a self, heap: &'a Heap) -> &'a [u8] {
        match self {
            Self::String(handle) => heap.string_bytes(*handle).unwrap_or_default(),
            Self::Number(bytes) => bytes,
        }
    }
}

/// `string.format(formatstring, ...)`: returns `formatstring` with each conversion spec, a `%`
/// and what follows it, replaced by the text of the next argument, as C's `printf` writes it, and
/// `%%` by `%`.
pub(crate) fn format(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let format = check_string(call, 1)?;
    // The arguments keep the format string alive, so its bytes are always there.
    let len = call.heap().string_bytes(format).unwrap_or_default().len();
    let mut out = Vec::new();
    let (mut at, mut arg) = (0, 1);
    while at < len {
        let bytes = call.heap().string_bytes(format).unwrap_or_default();
        let text_end = bytes
            .get(at..)
            .and_then(|rest| rest.iter().position(|&byte| byte == b'%'))
            .map_or(len, |offset| at + offset);
        if text_end > at {
            room(call, &mut out, text_end - at)?;
            out.extend_from_slice(
                call.heap()
                    .string_bytes(format)
                    .unwrap_or_default()
                    .get(at..text_end)
                    .unwrap_or_default(),
            );
            at = text_end;
        } else if bytes.get(at + 1) == Some(&b'%') {
            add(call, &mut out, b"%")?;
            at += 2;
        } else {
            // Reading the spec raises nothing, so the missing argument is still the first error.
            let form = conversion_spec(bytes.get(at + 1..).unwrap_or_default());
            arg += 1;
            if arg > call.arguments().len() {
                return Err(argument_error(call, arg, b"no value"));
            }
            if form.len() > TOO_LONG {
                return Err(raise(call, b"invalid format (too long)"));
            }
            at += form.len();
            convert(call, arg, &form, &mut out)?;
        }
    }
    call.heap()
        .create_string(&out)
        .and_then(|string| call.push(string))
}

/// Returns the conversion spec at the start of `rest`, the bytes after a `%`, as PUC-Rio's
/// `getformat` copies it: a `%`, the flags, digits, and points, and the byte after them, the
/// specifier, which is the byte 0 past the end, as C's terminator.
fn conversion_spec(rest: &[u8]) -> Vec<u8> {
    let spanned = rest
        .iter()
        .take_while(|byte| SPANNED.contains(byte))
        .count();
    let specifier = rest.get(spanned).copied().unwrap_or(0);
    [
        &b"%"[..],
        rest.get(..spanned).unwrap_or_default(),
        &[specifier],
    ]
    .concat()
}

/// Appends the text of argument `arg` by the conversion spec `form` to `out`, checking the
/// argument and the spec in the order PUC-Rio's `str_format` checks them.
fn convert(
    call: &mut NativeCall<'_>,
    arg: usize,
    form: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let specifier = form.last().copied().unwrap_or_default();
    let piece = match specifier {
        b'c' => {
            let conversion = check_form(call, form, PLAIN_FLAGS, false)?;
            let [byte, ..] = check_integer(call, arg)?.to_le_bytes();
            lay_out(&conversion, b"", b"", &[byte], false)
        }
        b'd' | b'i' => {
            let n = check_integer(call, arg)?;
            let conversion = check_form(call, form, INTEGER_FLAGS, true)?;
            let sign = sign(&conversion, n < 0);
            integer(&conversion, sign, n.unsigned_abs(), specifier)
        }
        b'u' | b'o' | b'x' | b'X' => {
            let n = check_integer(call, arg)?;
            let flags = if specifier == b'u' {
                UNSIGNED_FLAGS
            } else {
                HEX_FLAGS
            };
            let conversion = check_form(call, form, flags, true)?;
            integer(&conversion, b"", n.cast_unsigned(), specifier)
        }
        b'a' | b'A' => {
            let conversion = check_form(call, form, FLOAT_FLAGS, true)?;
            let float = check_number(call, arg)?;
            hex_float(&conversion, float, specifier == b'A')
        }
        b'e' | b'E' | b'f' | b'g' | b'G' => {
            let float = check_number(call, arg)?;
            let conversion = check_form(call, form, FLOAT_FLAGS, true)?;
            decimal_float(&conversion, float, specifier)
        }
        b'p' => {
            let conversion = check_form(call, form, PLAIN_FLAGS, false)?;
            let value = argument(call, arg).unwrap_or(Value::Nil);
            let id = call.heap().object_id(value)?;
            let text = id.map_or_else(|| b"(null)".to_vec(), |id| format!("#{id}").into_bytes());
            lay_out(&conversion, b"", b"", &text, false)
        }
        b'q' if form.len() > 2 => return Err(raise(call, b"specifier '%q' cannot have modifiers")),
        b'q' => return literal(call, arg, out),
        b's' => return string(call, arg, form, out),
        _ => {
            let shown = form.split(|&byte| byte == 0).next().unwrap_or_default();
            let message = [&b"invalid conversion '"[..], shown, b"' to 'format'"].concat();
            return Err(raise(call, &message));
        }
    };
    add(call, out, &piece)
}

/// Returns the flags, the width, and the precision of the conversion spec `form`, or raises
/// `invalid conversion specification`, as PUC-Rio's `checkformat` does: after the `%`, any of
/// `flags`, then a width of at most two digits that doesn't start with `0`, then, when `precision`
/// allows one, a point and at most two digits, then the specifier.
fn check_form(
    call: &mut NativeCall<'_>,
    form: &[u8],
    flags: &[u8],
    precision: bool,
) -> Result<Conversion, Error> {
    read_form(form, flags, precision).ok_or_else(|| {
        let message = [&b"invalid conversion specification: '"[..], form, b"'"].concat();
        raise(call, &message)
    })
}

/// Reads the conversion spec `form` as [`check_form`] describes it, or returns `None`.
fn read_form(form: &[u8], flags: &[u8], precision: bool) -> Option<Conversion> {
    let mut conversion = Conversion::default();
    let rest = form.get(1..).unwrap_or_default();
    let given = rest.iter().take_while(|byte| flags.contains(byte)).count();
    for flag in rest.iter().take(given) {
        match flag {
            b'-' => conversion.left = true,
            b'+' => conversion.plus = true,
            b' ' => conversion.space = true,
            b'#' => conversion.alternate = true,
            _ => conversion.zero = true,
        }
    }
    let mut rest = rest.get(given..).unwrap_or_default();
    if rest.first() != Some(&b'0') {
        (conversion.width, rest) = two_digits(rest);
        if precision && rest.first() == Some(&b'.') {
            let (digits, after) = two_digits(rest.get(1..).unwrap_or_default());
            (conversion.precision, rest) = (Some(digits), after);
        }
    }
    rest.first()
        .is_some_and(u8::is_ascii_alphabetic)
        .then_some(conversion)
}

/// Reads at most two digits at the start of `bytes`, as PUC-Rio's `get2digits` skips them, and
/// returns their value, 0 for none, with the bytes after them.
fn two_digits(bytes: &[u8]) -> (usize, &[u8]) {
    let count = bytes
        .iter()
        .take(2)
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let value = bytes
        .iter()
        .take(count)
        .fold(0, |value, &digit| value * 10 + usize::from(digit - b'0'));
    (value, bytes.get(count..).unwrap_or_default())
}

/// Returns the sign `printf` writes before a number: `-` for a negative one, and otherwise `+` for
/// the flag `+`, a space for the flag space, or nothing.
fn sign(conversion: &Conversion, negative: bool) -> &'static [u8] {
    if negative {
        b"-"
    } else if conversion.plus {
        b"+"
    } else if conversion.space {
        b" "
    } else {
        b""
    }
}

/// Returns `sign`, `prefix`, and `body`, padded to the conversion's width as `printf` pads them:
/// with spaces after them for the flag `-`, with zeros between the prefix and the body when
/// `zeros`, and otherwise with spaces before them.
fn lay_out(
    conversion: &Conversion,
    sign: &[u8],
    prefix: &[u8],
    body: &[u8],
    zeros: bool,
) -> Vec<u8> {
    let len = sign.len() + prefix.len() + body.len();
    let padding = conversion.width.saturating_sub(len);
    let mut text = Vec::with_capacity(len + padding);
    if !conversion.left && !zeros {
        text.resize(padding, b' ');
    }
    text.extend_from_slice(sign);
    text.extend_from_slice(prefix);
    if zeros && !conversion.left {
        text.resize(text.len() + padding, b'0');
    }
    text.extend_from_slice(body);
    if conversion.left {
        text.resize(text.len() + padding, b' ');
    }
    text
}

/// Returns the text of the integer whose magnitude is `magnitude` by `%d`, `%i`, `%u`, `%o`, `%x`,
/// or `%X`, the `specifier`, after `sign`: its digits in the specifier's base, at least as many as
/// the precision, none for 0 with a precision of 0; with `#`, a `0` first for `%o`, and `0x` or
/// `0X` before a number other than 0 for `%x` and `%X`.
fn integer(conversion: &Conversion, sign: &[u8], magnitude: u64, specifier: u8) -> Vec<u8> {
    let digits = match specifier {
        b'o' => format!("{magnitude:o}"),
        b'x' => format!("{magnitude:x}"),
        b'X' => format!("{magnitude:X}"),
        _ => magnitude.to_string(),
    };
    let digits = if magnitude == 0 && conversion.precision == Some(0) {
        String::new()
    } else {
        digits
    };
    let mut body = "0".repeat(
        conversion
            .precision
            .unwrap_or_default()
            .saturating_sub(digits.len()),
    );
    body.push_str(&digits);
    if conversion.alternate && specifier == b'o' && !body.starts_with('0') {
        body.insert(0, '0');
    }
    let prefix: &[u8] = match specifier {
        b'x' if conversion.alternate && magnitude != 0 => b"0x",
        b'X' if conversion.alternate && magnitude != 0 => b"0X",
        _ => b"",
    };
    let zeros = conversion.zero && conversion.precision.is_none();
    lay_out(conversion, sign, prefix, body.as_bytes(), zeros)
}

/// Returns the text of `float` by `%e`, `%E`, `%f`, `%g`, or `%G`, the `specifier`, with the
/// precision 6 when the spec gives none.
fn decimal_float(conversion: &Conversion, float: f64, specifier: u8) -> Vec<u8> {
    let notation = match specifier {
        b'e' | b'E' => Notation::Scientific,
        b'f' => Notation::Fixed,
        _ => Notation::General,
    };
    let precision = conversion.precision.unwrap_or(6);
    let mut body = format_float(float, notation, precision, conversion.alternate).into_bytes();
    if specifier.is_ascii_uppercase() {
        body.make_ascii_uppercase();
    }
    let sign = sign(conversion, float.is_sign_negative() && !float.is_nan());
    let zeros = conversion.zero && float.is_finite();
    lay_out(conversion, sign, b"", &body, zeros)
}

/// Returns the text of `float` by `%a`, or `%A` when `upper`, as glibc's `printf` writes it.
fn hex_float(conversion: &Conversion, float: f64, upper: bool) -> Vec<u8> {
    let sign = sign(conversion, float.is_sign_negative() && !float.is_nan());
    let mut body = if float.is_finite() {
        hex_digits(float, conversion.precision, conversion.alternate).into_bytes()
    } else if float.is_nan() {
        b"nan".to_vec()
    } else {
        b"inf".to_vec()
    };
    let mut prefix = if float.is_finite() {
        b"0x".to_vec()
    } else {
        Vec::new()
    };
    if upper {
        body.make_ascii_uppercase();
        prefix.make_ascii_uppercase();
    }
    let zeros = conversion.zero && float.is_finite();
    lay_out(conversion, sign, &prefix, &body, zeros)
}

/// Returns the text of the magnitude of `float`, a finite float, after `0x`, as glibc's `%a`
/// writes it: the leading digit, `1` for a normal number and `0` for 0 or a subnormal one, then a
/// point and the fraction's hexadecimal digits, then `p` and the exponent of 2 in decimal. Without
/// a precision, the fraction has as many digits as it needs, and no point when it needs none
/// unless `alternate`; with one, it is rounded ties to even to that many digits, and a carry goes
/// into the leading digit, as in `0x2.0p+0` for `%.1a` of 1.96875.
fn hex_digits(float: f64, precision: Option<usize>, alternate: bool) -> String {
    let bits = float.abs().to_bits();
    let fraction = bits & ((1 << FRACTION_BITS) - 1);
    let biased = bits >> FRACTION_BITS;
    let (mut lead, exponent) = match (biased, fraction) {
        (0, 0) => (0, 0),
        (0, _) => (0, -1022),
        _ => (1, i64::try_from(biased).unwrap_or_default() - 1023),
    };
    let mut digits = format!("{fraction:013x}");
    match precision {
        None => digits.truncate(digits.trim_end_matches('0').len()),
        Some(precision) if precision >= FRACTION_DIGITS => {
            digits.push_str(&"0".repeat(precision - FRACTION_DIGITS));
        }
        Some(precision) => {
            let dropped = u32::try_from(4 * (FRACTION_DIGITS - precision)).unwrap_or(FRACTION_BITS);
            let half = 1_u64 << (dropped - 1);
            let (mut kept, rest) = (fraction >> dropped, fraction & ((half << 1) - 1));
            let odd = if precision == 0 {
                lead & 1 == 1
            } else {
                kept & 1 == 1
            };
            if rest > half || (rest == half && odd) {
                kept += 1;
            }
            if kept >> (FRACTION_BITS - dropped) == 1 {
                lead += 1;
                kept = 0;
            }
            digits = if precision == 0 {
                String::new()
            } else {
                format!("{kept:0precision$x}")
            };
        }
    }
    let point = if digits.is_empty() && !alternate {
        ""
    } else {
        "."
    };
    format!("{lead}{point}{digits}p{exponent:+}")
}

/// Appends `string.format("%q")`'s text of argument `arg` to `out`, as PUC-Rio's `addliteral`
/// writes it, so that Lua reads it back as the same value: a string quoted, an integer in decimal,
/// or the least integer in hexadecimal, a float by `%a`, or `1e9999`, `-1e9999`, or `(0/0)` for
/// the infinities and NaN, and `nil`, `true`, and `false` as they are. Any other value raises
/// `value has no literal form`.
fn literal(call: &mut NativeCall<'_>, arg: usize, out: &mut Vec<u8>) -> Result<(), Error> {
    let text = match argument(call, arg).unwrap_or(Value::Nil) {
        // The arguments keep the string alive, so its bytes are always there.
        Value::String(handle) => {
            let len = quoted_len(call.heap().string_bytes(handle).unwrap_or_default());
            room(call, out, len)?;
            return quote(call.heap().string_bytes(handle).unwrap_or_default(), out);
        }
        Value::Integer(i64::MIN) => b"0x8000000000000000".to_vec(),
        Value::Integer(n) => n.to_string().into_bytes(),
        Value::Float(float) if float == f64::INFINITY => b"1e9999".to_vec(),
        Value::Float(float) if float == f64::NEG_INFINITY => b"-1e9999".to_vec(),
        Value::Float(float) if float.is_nan() => b"(0/0)".to_vec(),
        Value::Float(float) => hex_float(&Conversion::default(), float, false),
        Value::Nil | Value::Unassigned => b"nil".to_vec(),
        Value::Boolean(truth) => truth.to_string().into_bytes(),
        _ => return Err(argument_error(call, arg, b"value has no literal form")),
    };
    add(call, out, &text)
}

/// Appends `string.format("%s")`'s text of argument `arg` by the conversion spec `form` to `out`:
/// what `tostring` gives for it, whole when the spec has no flag, width, or precision, and
/// otherwise padded to the width and cut to the precision, as PUC-Rio's `str_format` writes it, a
/// string of 100 bytes or more whole when there is no precision.
fn string(
    call: &mut NativeCall<'_>,
    arg: usize,
    form: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let value = call.tostring(argument(call, arg).unwrap_or(Value::Nil))?;
    let text = match value {
        Value::String(handle) => Text::String(handle),
        number => Text::Number(number.to_number_text().unwrap_or_default().into_bytes()),
    };
    let written = padded_string(call, arg, form, &text, out);
    call.heap().release(value).and(written)
}

/// Appends `text` by the conversion spec `form` of `%s` to `out`, as [`string`] describes it.
fn padded_string(
    call: &mut NativeCall<'_>,
    arg: usize,
    form: &[u8],
    text: &Text,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let len = text.bytes(call.heap()).len();
    if form.len() > 2 {
        if text.bytes(call.heap()).contains(&0) {
            return Err(argument_error(call, arg, b"string contains zeros"));
        }
        let conversion = check_form(call, form, PLAIN_FLAGS, true)?;
        if conversion.precision.is_some() || len < LONG_STRING {
            let cut = conversion
                .precision
                .map_or(len, |precision| precision.min(len));
            let body = text
                .bytes(call.heap())
                .get(..cut)
                .unwrap_or_default()
                .to_vec();
            return add(call, out, &lay_out(&conversion, b"", b"", &body, false));
        }
    }
    room(call, out, len)?;
    out.extend_from_slice(text.bytes(call.heap()));
    Ok(())
}

/// Appends `bytes` to `out`, after making room for them as [`room`] does.
fn add(call: &mut NativeCall<'_>, out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
    room(call, out, bytes.len()).map(|()| out.extend_from_slice(bytes))
}

/// Counts a work unit for each of `more` bytes about to be added to `out`, makes room under the
/// memory limit for `out` with them, and reserves them, so that the work stops at either limit
/// before it is done (ADR-0060).
pub(crate) fn room(call: &mut NativeCall<'_>, out: &mut Vec<u8>, more: usize) -> Result<(), Error> {
    let total = u64::try_from(out.len().saturating_add(more)).unwrap_or(u64::MAX);
    call.heap().spend(more)?;
    call.heap().make_room(total)?;
    out.try_reserve(more).map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(form: &str, flags: &[u8], precision: bool) -> Option<Conversion> {
        read_form(form.as_bytes(), flags, precision)
    }

    #[test]
    fn a_spec_takes_its_flags_a_width_and_a_precision_of_two_digits_at_most() {
        assert_eq!(
            read("%-+ #0d", FLOAT_FLAGS, true),
            Some(Conversion {
                left: true,
                plus: true,
                space: true,
                alternate: true,
                zero: true,
                ..Conversion::default()
            })
        );
        assert_eq!(
            read("%99.99f", FLOAT_FLAGS, true),
            Some(Conversion {
                width: 99,
                precision: Some(99),
                ..Conversion::default()
            })
        );
        assert_eq!(
            read("%.f", FLOAT_FLAGS, true),
            Some(Conversion {
                precision: Some(0),
                ..Conversion::default()
            })
        );
        assert_eq!(read("%100d", INTEGER_FLAGS, true), None);
        assert_eq!(read("%1.100f", FLOAT_FLAGS, true), None);
        assert_eq!(read("%.5c", PLAIN_FLAGS, false), None);
        assert_eq!(read("%05c", PLAIN_FLAGS, false), None);
        assert_eq!(read("%#d", INTEGER_FLAGS, true), None);
        assert_eq!(read("%1.2.3d", INTEGER_FLAGS, true), None);
    }

    #[test]
    fn a_spec_is_the_percent_sign_what_it_spans_and_one_byte_more() {
        assert_eq!(conversion_spec(b"-5.2fx"), b"%-5.2f");
        assert_eq!(conversion_spec(b"d"), b"%d");
        assert_eq!(conversion_spec(b"5"), b"%5\0");
        assert_eq!(conversion_spec(b""), b"%\0");
    }

    fn hex(float: f64, form: &str) -> String {
        let conversion = read_form(form.as_bytes(), FLOAT_FLAGS, true).unwrap();
        let upper = form.ends_with('A');
        String::from_utf8(hex_float(&conversion, float, upper)).unwrap()
    }

    #[test]
    fn hex_floats_round_ties_to_even_and_carry_into_the_leading_digit() {
        // Each expected text is what glibc 2.39's printf wrote on 2026-12-05.
        assert_eq!(hex(1.5, "%a"), "0x1.8p+0");
        assert_eq!(hex(1.5, "%.0a"), "0x2p+0");
        assert_eq!(hex(2.5, "%.0a"), "0x1p+1");
        assert_eq!(hex(1.031_25, "%.1a"), "0x1.0p+0");
        assert_eq!(hex(1.093_75, "%.1a"), "0x1.2p+0");
        assert_eq!(hex(1.968_75, "%.1a"), "0x2.0p+0");
        assert_eq!(hex(0.1, "%.3a"), "0x1.99ap-4");
        assert_eq!(hex(0.1, "%.20a"), "0x1.999999999999a0000000p-4");
        assert_eq!(hex(1.0 / 3.0, "%.0a"), "0x1p-2");
    }

    #[test]
    fn hex_floats_write_zero_subnormals_and_the_special_values() {
        assert_eq!(hex(0.0, "%a"), "0x0p+0");
        assert_eq!(hex(-0.0, "%.1a"), "-0x0.0p+0");
        assert_eq!(hex(0.0, "%#a"), "0x0.p+0");
        assert_eq!(hex(5e-324, "%a"), "0x0.0000000000001p-1022");
        assert_eq!(hex(5e-324, "%.0a"), "0x0p-1022");
        assert_eq!(
            hex(2.225_073_858_507_201e-308, "%A"),
            "0X0.FFFFFFFFFFFFFP-1022"
        );
        assert_eq!(hex(2.225_073_858_507_201e-308, "%.0a"), "0x1p-1022");
        assert_eq!(hex(f64::MAX, "%a"), "0x1.fffffffffffffp+1023");
        assert_eq!(hex(f64::INFINITY, "%012a"), "         inf");
        assert_eq!(hex(f64::NEG_INFINITY, "%A"), "-INF");
        assert_eq!(hex(-f64::NAN, "%+a"), "+nan");
    }

    #[test]
    fn hex_floats_pad_with_zeros_after_the_prefix() {
        assert_eq!(hex(1.5, "%012a"), "0x00001.8p+0");
        assert_eq!(hex(-0.0, "%012a"), "-0x000000p+0");
        assert_eq!(hex(1.5, "%+012.2A"), "+0X001.80P+0");
        assert_eq!(hex(1.5, "%-12a"), "0x1.8p+0    ");
        assert_eq!(hex(1.5, "% a"), " 0x1.8p+0");
        assert_eq!(hex(1.5, "%#.0a"), "0x2.p+0");
    }
}
