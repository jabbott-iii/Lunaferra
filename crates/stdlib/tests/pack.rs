//! Round trips of `string.pack` and `string.unpack`: for every valid format and values that fit
//! it, `string.unpack(fmt, string.pack(fmt, ...))` returns the values, with each string of fixed
//! size padded with zeros, then the position after the packed bytes, and `string.packsize(fmt)` is
//! the packed string's length when the format fixes it. A property test generates formats of
//! every option, byte order, and alignment, with integers at the ends of their sizes and floats of
//! any bits, NaNs among them for `d` and `n`, and unpacks each from the start of the string, from a
//! position after 16 other bytes, or from a negative position.

use lunaferra_stdlib::{open_base, open_string};
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{Arenas, Value, Vm};

/// A field of a format and the value it packs.
#[derive(Clone, Debug, PartialEq)]
enum Field {
    /// `<`, `>`, `=`, or a space.
    Setting(u8),
    /// `!` and the most an item is aligned to.
    MaxAlign(u64),
    /// `i` and its size, with an integer that fits in it.
    Signed(u64, i64),
    /// `I` and its size, with an integer that fits in it.
    Unsigned(u64, i64),
    /// `f` and a float of 4 bytes that isn't a NaN.
    Single(f32),
    /// `d` or `n`, and a float of any bits.
    Double(u8, f64),
    /// `c` and its size, with a string no longer than that.
    Fixed(u64, Vec<u8>),
    /// `s` and the size of its length, with a string.
    Counted(u64, Vec<u8>),
    /// `z` and a string without a zero byte.
    Zero(Vec<u8>),
    /// `x`.
    Padding,
    /// `X` and the size of the integer option after it, which it aligns to.
    AlignTo(u64),
}

impl Field {
    /// Returns the field's text in a format.
    fn text(&self) -> String {
        match self {
            Self::Setting(byte) => char::from(*byte).to_string(),
            Self::MaxAlign(align) => format!("!{align}"),
            Self::Signed(size, _) => format!("i{size}"),
            Self::Unsigned(size, _) => format!("I{size}"),
            Self::Single(_) => "f".to_owned(),
            Self::Double(option, _) => char::from(*option).to_string(),
            Self::Fixed(size, _) => format!("c{size}"),
            Self::Counted(size, _) => format!("s{size}"),
            Self::Zero(_) => "z".to_owned(),
            Self::Padding => "x".to_owned(),
            Self::AlignTo(size) => format!("Xi{size}"),
        }
    }

    /// Returns the value the field packs, if it packs one.
    fn argument(&self) -> Option<Got> {
        match self {
            Self::Signed(_, n) | Self::Unsigned(_, n) => Some(Got::Integer(*n)),
            Self::Single(x) => Some(Got::Float(f64::from(*x).to_bits())),
            Self::Double(_, x) => Some(Got::Float(x.to_bits())),
            Self::Fixed(_, bytes) | Self::Counted(_, bytes) | Self::Zero(bytes) => {
                Some(Got::Bytes(bytes.clone()))
            }
            Self::Setting(_) | Self::MaxAlign(_) | Self::Padding | Self::AlignTo(_) => None,
        }
    }

    /// Returns the value `string.unpack` gives back for the field, if it gives one: a string of
    /// fixed size comes back padded with zeros to its size.
    fn unpacked(&self) -> Option<Got> {
        match self {
            Self::Fixed(size, bytes) => {
                let mut padded = bytes.clone();
                padded.resize(usize::try_from(*size).expect("a small size"), 0);
                Some(Got::Bytes(padded))
            }
            other => other.argument(),
        }
    }
}

/// Where `string.unpack` starts reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// At 0, the default, in the packed string itself.
    Default,
    /// At 16, after 16 other bytes, so alignment counts the same as from 0.
    After,
    /// At minus the packed string's length, after 16 other bytes, or at 0 when it is empty.
    FromEnd,
}

/// A case: the fields of a format, and where `string.unpack` starts.
#[derive(Clone, Debug, PartialEq)]
struct Case {
    fields: Vec<Field>,
    start: Start,
}

/// A value that a call returns, compared by its bits or bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Got {
    Integer(i64),
    Float(u64),
    Bytes(Vec<u8>),
}

/// The bytes put before the packed string for [`Start::After`] and [`Start::FromEnd`].
const PREFIX: &[u8; 16] = b"0123456789abcdef";

/// Returns a number below `bound` from `source`.
fn below(source: &mut Source, bound: u64) -> u64 {
    source.below(bound)
}

/// Returns a string of up to `most` bytes from `source`, each from 1 to 255 when `nonzero`.
fn bytes(source: &mut Source, most: u64, nonzero: bool) -> Vec<u8> {
    let len = below(source, most + 1);
    (0..len)
        .map(|_| {
            let byte = if nonzero {
                below(source, 255) + 1
            } else {
                below(source, 256)
            };
            u8::try_from(byte).expect("a byte fits")
        })
        .collect()
}

/// Returns an integer from `source` that fits in `size` bytes, signed or not: near zero, near the
/// largest unsigned value, near the sign's boundary, where the signed range ends, or any.
fn integer(source: &mut Source, size: u64, signed: bool) -> i64 {
    let bits = u32::try_from(size.min(8) * 8).expect("a small size");
    let mask = u64::MAX >> (64 - bits);
    let near = below(source, 256);
    let raw = match below(source, 4) {
        0 => near,
        1 => mask.wrapping_sub(near),
        2 => (1_u64 << (bits - 1)).wrapping_add(near).wrapping_sub(128),
        _ => source.below(u64::MAX),
    } & mask;
    if signed && bits < 64 {
        // Extend the sign of the field's top bit.
        let shift = 64 - bits;
        (raw.cast_signed() << shift) >> shift
    } else {
        raw.cast_signed()
    }
}

/// Returns `size`, or the next power of two when `size` would ask for an alignment that isn't
/// one under `max_align`, which the format would refuse.
const fn aligned(size: u64, max_align: u64) -> u64 {
    let align = if size < max_align { size } else { max_align };
    if align.is_power_of_two() {
        size
    } else {
        size.next_power_of_two()
    }
}

/// Returns a field from `source`, valid under `max_align`, which a `!` field changes.
fn field(source: &mut Source, max_align: &mut u64) -> Field {
    match below(source, 11) {
        0 => Field::Setting(b"<>= "[usize::try_from(below(source, 4)).expect("fits")]),
        1 => {
            *max_align = 1 << below(source, 5);
            Field::MaxAlign(*max_align)
        }
        2 => {
            let size = aligned(below(source, 16) + 1, *max_align);
            Field::Signed(size, integer(source, size, true))
        }
        3 => {
            let size = aligned(below(source, 16) + 1, *max_align);
            Field::Unsigned(size, integer(source, size, false))
        }
        4 => {
            let x = f32::from_bits(u32::try_from(below(source, 1 << 32)).expect("fits"));
            Field::Single(if x.is_nan() { 0.0 } else { x })
        }
        5 => {
            let option = if below(source, 2) == 0 { b'd' } else { b'n' };
            Field::Double(option, f64::from_bits(source.below(u64::MAX)))
        }
        6 => {
            let size = below(source, 9);
            Field::Fixed(size, bytes(source, size, false))
        }
        7 => {
            let size = aligned(below(source, 16) + 1, *max_align);
            Field::Counted(size, bytes(source, 20, false))
        }
        8 => Field::Zero(bytes(source, 10, true)),
        9 => Field::Padding,
        _ => Field::AlignTo(1 << below(source, 5)),
    }
}

/// Returns a case from `source`: up to 10 fields, and where to start reading.
fn generate(source: &mut Source) -> Case {
    let count = below(source, 11);
    let mut max_align = 1;
    let fields = (0..count).map(|_| field(source, &mut max_align)).collect();
    let start = match below(source, 3) {
        0 => Start::Default,
        1 => Start::After,
        _ => Start::FromEnd,
    };
    Case { fields, start }
}

/// A state with the base and string libraries, and its `string.pack`, `string.packsize`, and
/// `string.unpack`, which the library keeps.
struct State {
    vm: Vm,
    pack: Value,
    packsize: Value,
    unpack: Value,
}

impl State {
    /// Returns a state with seed 0 and the base and string libraries.
    fn new() -> Self {
        let mut vm = Vm::with_seed(0).expect("a state");
        open_base(&mut vm).expect("the base library opens");
        open_string(&mut vm).expect("the string library opens");
        let chunk = vm
            .load_text(
                b"return string.pack, string.packsize, string.unpack",
                b"=pack",
                None,
            )
            .expect("the source compiles");
        let functions = vm.call(chunk, &[]).expect("the chunk runs");
        vm.heap_mut().release(chunk).expect("a release");
        let [pack, packsize, unpack] = functions[..] else {
            panic!("the chunk returns three values: {functions:?}");
        };
        for function in functions {
            vm.heap_mut().release(function).expect("a release");
        }
        Self {
            vm,
            pack,
            packsize,
            unpack,
        }
    }

    /// Returns a new string of `bytes`, which the caller releases.
    fn string(&mut self, bytes: &[u8]) -> Value {
        self.vm.heap_mut().create_string(bytes).expect("a string")
    }

    /// Calls `function` with the values `arguments`, made as strings, integers, and floats, and
    /// returns its results as values to compare, or the text of its error.
    fn call(&mut self, function: Value, arguments: &[Got]) -> Result<Vec<Got>, String> {
        let values: Vec<Value> = arguments
            .iter()
            .map(|argument| match argument {
                Got::Integer(n) => Value::Integer(*n),
                Got::Float(bits) => Value::Float(f64::from_bits(*bits)),
                Got::Bytes(bytes) => self.string(bytes),
            })
            .collect();
        let results = self.vm.call(function, &values);
        for value in values {
            self.vm.heap_mut().release(value).expect("a release");
        }
        let results = results.map_err(|error| {
            String::from_utf8_lossy(&self.vm.heap().error_text(&error)).into_owned()
        })?;
        let got = results
            .iter()
            .map(|result| match *result {
                Value::Integer(n) => Got::Integer(n),
                Value::Float(x) => Got::Float(x.to_bits()),
                Value::String(handle) => Got::Bytes(
                    self.vm
                        .heap()
                        .string_bytes(handle)
                        .expect("a string")
                        .to_vec(),
                ),
                other => panic!("a call returned {other:?}"),
            })
            .collect();
        for result in results {
            self.vm.heap_mut().release(result).expect("a release");
        }
        Ok(got)
    }
}

/// Checks that `case`'s values pack and unpack back, with the position after them, and that
/// `string.packsize` gives the packed length where the format fixes it.
fn round_trip(case: &Case) -> Result<(), String> {
    let mut state = State::new();
    let format = Got::Bytes(
        case.fields
            .iter()
            .map(Field::text)
            .collect::<String>()
            .into_bytes(),
    );
    let mut arguments = vec![format.clone()];
    arguments.extend(case.fields.iter().filter_map(Field::argument));
    let packed = match &state.call(state.pack, &arguments)?[..] {
        [Got::Bytes(packed)] => packed.clone(),
        other => return Err(format!("pack returned {other:?}")),
    };
    let len = i64::try_from(packed.len()).expect("a length fits");
    let fixed = !case
        .fields
        .iter()
        .any(|field| matches!(field, Field::Counted(..) | Field::Zero(_)));
    if fixed {
        let size = state.call(state.packsize, std::slice::from_ref(&format))?;
        if size != [Got::Integer(len)] {
            return Err(format!("packsize returned {size:?} for {len} bytes"));
        }
    }
    let prefixed = [&PREFIX[..], &packed].concat();
    let (data, position, start) = match case.start {
        Start::Default => (packed, None, 0),
        Start::After => (prefixed, Some(16), 16),
        Start::FromEnd if len > 0 => (prefixed, Some(-len), 16),
        Start::FromEnd => (prefixed, Some(0), 0),
    };
    let mut arguments = vec![format, Got::Bytes(data)];
    arguments.extend(position.map(Got::Integer));
    let mut expected: Vec<Got> = case.fields.iter().filter_map(Field::unpacked).collect();
    expected.push(Got::Integer(start + len));
    let unpacked = state.call(state.unpack, &arguments)?;
    if unpacked == expected {
        Ok(())
    } else {
        Err(format!(
            "unpack returned {unpacked:?}, expected {expected:?}"
        ))
    }
}

#[test]
fn unpack_reads_back_what_pack_writes() {
    Config::default()
        .with_cases(2_000)
        .assert(generate, round_trip);
}

#[test]
fn the_round_trip_holds_for_each_kind_of_field() {
    // One case of each field, so each is checked whatever the generator chooses.
    let fields = [
        vec![
            Field::Setting(b'>'),
            Field::Signed(3, -8_388_608),
            Field::Signed(16, i64::MIN),
        ],
        vec![
            Field::MaxAlign(8),
            Field::Padding,
            Field::Unsigned(8, -1),
            Field::AlignTo(4),
        ],
        vec![
            Field::Single(-0.0),
            Field::Double(b'n', f64::NAN),
            Field::Double(b'd', 1e300),
        ],
        vec![
            Field::Fixed(4, b"ab".to_vec()),
            Field::Counted(1, vec![0; 3]),
            Field::Zero(b"z".to_vec()),
        ],
        vec![
            Field::MaxAlign(16),
            Field::Padding,
            Field::Counted(16, b"x".to_vec()),
        ],
    ];
    for fields in fields {
        for start in [Start::Default, Start::After, Start::FromEnd] {
            let case = Case {
                fields: fields.clone(),
                start,
            };
            assert_eq!(round_trip(&case), Ok(()), "{case:?}");
        }
    }
    let empty = Case {
        fields: Vec::new(),
        start: Start::FromEnd,
    };
    assert_eq!(round_trip(&empty), Ok(()));
}
