//! Precompiled chunks: what [`write_chunk`] writes reads back as the same prototype (invariant 2 of
//! the bytecode spec), a stripped chunk keeps what PUC-Rio's keeps, and [`read_chunk`] refuses
//! every damaged chunk with the error its first damaged byte calls for, never a panic (invariant
//! 3), within the memory its caller gives.

use std::sync::Arc;

use lunaferra_bytecode::{
    ByteRange, ChunkError, Constant, Detail, FORMAT_VERSION, HintType, Instruction, LocalVar,
    MAX_NESTING, MEMORY_PER_BYTE, Malformed, Prototype, Rule, SIGNATURE, TypeHint, UpvalueDesc,
    read_chunk, write_chunk,
};

/// A prototype that returns, with a line and a span, named `source`.
fn leaf(source: &[u8]) -> Prototype {
    let mut prototype = Prototype::default();
    prototype.code = vec![Instruction::Return0.encode()];
    prototype.debug.source = Arc::from(source);
    prototype.debug.lines = vec![7];
    prototype.debug.spans = vec![ByteRange { start: 4, end: 9 }];
    prototype
}

/// A prototype that sets every field the format holds, each in more than one way where it can
/// differ: every kind of constant, both kinds of upvalue, lines that go up and down to the ends
/// of their range, spans that do the same, a local, upvalue names, a running name, a hint of each
/// type, and children whose chunk names are the parent's or their own.
fn everything() -> Prototype {
    let mut main = Prototype::default();
    main.code = [
        Instruction::LoadK {
            dst: 0,
            constant: 0,
        },
        Instruction::Closure { dst: 1, child: 0 },
        Instruction::Closure { dst: 1, child: 1 },
        Instruction::Return1 { src: 0 },
    ]
    .map(Instruction::encode)
    .to_vec();
    main.constants = vec![
        Constant::Nil,
        Constant::Boolean(false),
        Constant::Boolean(true),
        Constant::Integer(i64::MIN),
        Constant::Integer(-1),
        Constant::Float(-0.0),
        Constant::Float(f64::NAN),
        Constant::Float(f64::INFINITY),
        Constant::String(Box::from(&b""[..])),
        Constant::String(Box::from(&b"\x00\xff\x1bLunaferra"[..])),
        Constant::String(vec![b'x'; 300].into_boxed_slice()),
    ];
    main.upvalues = vec![UpvalueDesc::Register(255), UpvalueDesc::Upvalue(7)];
    main.params = 3;
    main.is_vararg = true;
    main.max_registers = 255;
    let debug = &mut main.debug;
    debug.source = Arc::from(&b"@main.lua"[..]);
    debug.lines = vec![u32::MAX, 0, 200, 199];
    debug.spans = vec![
        ByteRange {
            start: u32::MAX,
            end: u32::MAX,
        },
        ByteRange { start: 0, end: 0 },
        ByteRange {
            start: 70_000,
            end: 70_200,
        },
        ByteRange { start: 3, end: 5 },
    ];
    debug.locals = vec![LocalVar {
        name: Box::from("café"),
        register: 254,
        start: 1,
        end: 4,
    }];
    debug.upvalue_names = vec![Box::from("_ENV"), Box::from("")];
    debug.line_defined = 12;
    debug.last_line_defined = 300_000;
    debug.running_name = Some(Box::from("f"));
    let types = [
        HintType::Boolean,
        HintType::Integer,
        HintType::Number,
        HintType::String,
        HintType::Table,
        HintType::Function,
        HintType::Thread,
        HintType::Userdata,
        HintType::List,
        HintType::Tuple,
        HintType::Set,
    ];
    main.hints = types
        .into_iter()
        .zip(0..)
        .map(|(ty, register)| TypeHint {
            register,
            start: 0,
            end: 4,
            ty,
        })
        .collect();
    let mut shared = leaf(b"@main.lua");
    shared.children = vec![leaf(b"@main.lua"), leaf(b"=other")];
    main.children = vec![shared, leaf(b"=own")];
    main
}

/// A chunk of `fields` after the signature and the version.
fn chunk(fields: &[u8]) -> Vec<u8> {
    [&SIGNATURE[..], &[FORMAT_VERSION], fields].concat()
}

/// The fields of a main prototype that returns, with every count 0 but the code's: a name of
/// its own that is empty, lines 0, no parameters, no flags, no registers, the word of
/// `RETURN0`, and no constants, upvalues, debug information, hints, or children.
const RETURNS: [u8; 20] = [0, 0, 0, 0, 0, 0, 1, 79, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// The offset of each field of [`RETURNS`] in a chunk.
mod at {
    pub(super) const LINE_DEFINED: usize = 12;
    pub(super) const FLAGS: usize = 15;
    pub(super) const CONSTANTS: usize = 22;
}

/// [`RETURNS`] with the count at `offset` in the chunk replaced by `fields`.
fn with(offset: usize, fields: &[u8]) -> Vec<u8> {
    let start = offset - SIGNATURE.len() - 1;
    let mut main = RETURNS[..start].to_vec();
    main.extend_from_slice(fields);
    main.extend_from_slice(&RETURNS[start + 1..]);
    chunk(&main)
}

#[test]
fn every_field_reads_back_as_written() {
    let main = everything();
    let chunk = write_chunk(&main, Detail::Full);
    assert_eq!(read_chunk(&chunk, u64::MAX), Ok(main));
}

#[test]
fn a_chunk_starts_with_the_signature_and_the_version() {
    let chunk = write_chunk(&leaf(b""), Detail::Full);
    assert_eq!(&chunk[..10], b"\x1bLunaferra");
    assert_eq!(chunk[10], 1);
    assert_eq!(FORMAT_VERSION, 1);
}

#[test]
fn a_prototype_with_no_name_and_a_return_is_the_shortest_chunk() {
    let mut main = Prototype::default();
    main.code = vec![Instruction::Return0.encode()];
    assert_eq!(write_chunk(&main, Detail::Full), chunk(&RETURNS));
    assert_eq!(read_chunk(&chunk(&RETURNS), u64::MAX), Ok(main));
}

#[test]
fn children_share_the_name_they_have_in_common_with_their_parent() {
    let main = read_chunk(&write_chunk(&everything(), Detail::Full), u64::MAX).unwrap();
    let name = &main.debug.source;
    let shared = &main.children[0];
    assert!(Arc::ptr_eq(name, &shared.debug.source));
    assert!(Arc::ptr_eq(name, &shared.children[0].debug.source));
    assert_eq!(&*shared.children[1].debug.source, b"=other");
    assert_eq!(&*main.children[1].debug.source, b"=own");
}

#[test]
fn a_name_is_written_once_for_a_parent_and_the_children_that_share_it() {
    let name = vec![b'n'; 1000];
    let mut main = leaf(&name);
    main.children = vec![leaf(&name); 50];
    let chunk = write_chunk(&main, Detail::Full);
    assert_eq!(chunk.windows(name.len()).filter(|&w| w == name).count(), 1);
    // The signature and the version, the main prototype with its 1,000 bytes of name, and 23
    // bytes for each child, whose name is a single 0.
    assert_eq!(chunk.len(), 11 + 1024 + 50 * 23);
}

#[test]
fn a_stripped_chunk_keeps_the_code_and_the_lines_a_function_spans() {
    let main = everything();
    let stripped = read_chunk(&write_chunk(&main, Detail::Stripped), u64::MAX).unwrap();
    let mut expected = main;
    let mut pending = vec![&mut expected];
    while let Some(prototype) = pending.pop() {
        let debug = &mut prototype.debug;
        debug.source = Arc::from(&b"=?"[..]);
        debug.lines.clear();
        debug.spans.clear();
        debug.locals.clear();
        debug.upvalue_names.clear();
        debug.running_name = None;
        pending.extend(prototype.children.iter_mut());
    }
    assert_eq!(stripped, expected);
    assert_eq!(stripped.debug.line_defined, 12);
    assert_eq!(stripped.debug.last_line_defined, 300_000);
    assert!(Arc::ptr_eq(
        &stripped.debug.source,
        &stripped.children[1].debug.source
    ));
}

#[test]
fn a_stripped_chunk_is_shorter() {
    let main = everything();
    assert!(write_chunk(&main, Detail::Stripped).len() < write_chunk(&main, Detail::Full).len());
    assert_eq!(Detail::default(), Detail::Full);
}

#[test]
fn bytes_that_dont_start_with_the_signature_are_not_a_chunk() {
    for bytes in [&b"return 1"[..], b"\x1bLua", b"\x1bLunaferrb\x01"] {
        assert_eq!(read_chunk(bytes, u64::MAX), Err(ChunkError::NotAChunk));
    }
    assert_eq!(ChunkError::NotAChunk.to_string(), "not a binary chunk");
}

#[test]
fn a_part_of_the_signature_is_a_truncated_chunk() {
    for length in 0..=SIGNATURE.len() {
        assert_eq!(
            read_chunk(&SIGNATURE[..length], u64::MAX),
            Err(ChunkError::Truncated)
        );
    }
    assert_eq!(ChunkError::Truncated.to_string(), "truncated chunk");
}

#[test]
fn a_chunk_of_another_version_is_refused() {
    let mut bytes = chunk(&RETURNS);
    bytes[10] = 2;
    let error = read_chunk(&bytes, u64::MAX).unwrap_err();
    assert_eq!(error, ChunkError::Version { found: 2 });
    assert_eq!(
        error.to_string(),
        "version mismatch: the chunk's format is version 2, not 1"
    );
}

#[test]
fn every_part_of_a_chunk_cut_short_is_truncated() {
    let chunk = write_chunk(&everything(), Detail::Full);
    for length in 0..chunk.len() {
        assert_eq!(
            read_chunk(&chunk[..length], u64::MAX),
            Err(ChunkError::Truncated),
            "{length}"
        );
    }
}

#[test]
fn bytes_after_the_main_function_are_refused() {
    let mut bytes = chunk(&RETURNS);
    bytes.push(0);
    let error = read_chunk(&bytes, u64::MAX).unwrap_err();
    assert_eq!(
        error,
        ChunkError::Malformed {
            offset: 31,
            problem: Malformed::TrailingBytes
        }
    );
    assert_eq!(
        error.to_string(),
        "malformed chunk at byte 31: bytes after the main function"
    );
}

#[test]
fn a_number_past_64_bits_is_refused() {
    // Ten bytes of seven bits each hold 70 bits; the tenth may hold only the 64th.
    let mut number = vec![0xff; 9];
    number.push(0x02);
    assert_eq!(
        read_chunk(&with(at::LINE_DEFINED, &number), u64::MAX),
        Err(ChunkError::Malformed {
            offset: at::LINE_DEFINED,
            problem: Malformed::Number
        })
    );
    // An eleventh byte is refused the same way, at the tenth.
    number[9] = 0x81;
    number.push(0x00);
    assert_eq!(
        read_chunk(&with(at::LINE_DEFINED, &number), u64::MAX),
        Err(ChunkError::Malformed {
            offset: at::LINE_DEFINED,
            problem: Malformed::Number
        })
    );
}

#[test]
fn a_number_too_large_for_its_field_is_refused() {
    // 2^32 and 2^63, the largest a tenth byte holds, are both past a line's 32 bits.
    for number in [
        &[0x80, 0x80, 0x80, 0x80, 0x10][..],
        &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
    ] {
        assert_eq!(
            read_chunk(&with(at::LINE_DEFINED, number), u64::MAX),
            Err(ChunkError::Malformed {
                offset: at::LINE_DEFINED,
                problem: Malformed::TooLarge
            })
        );
    }
    // The largest line reads.
    let main = read_chunk(
        &with(at::LINE_DEFINED, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(main.debug.line_defined, u32::MAX);
}

#[test]
fn a_count_past_the_bytes_left_is_truncated() {
    // A count of 2^64 - 1 constants.
    let mut count = vec![0xff; 9];
    count.push(0x01);
    assert_eq!(
        read_chunk(&with(at::CONSTANTS, &count), u64::MAX),
        Err(ChunkError::Truncated)
    );
    assert_eq!(
        read_chunk(&with(at::CONSTANTS, &[9]), u64::MAX),
        Err(ChunkError::Truncated)
    );
}

#[test]
fn a_list_whose_padded_numbers_pass_its_count_is_truncated_where_its_bytes_end() {
    // Two hints of register 0, from word 0 to word 1, of the type `boolean`, take 4 bytes each,
    // the least a hint takes. The first writes its start, 0, in 5 bytes instead of 1, so the 8
    // bytes the list's count checks for hold only the first hint.
    let mut fields = RETURNS.to_vec();
    fields[5] = 1;
    let hints = [2, 0, 0x80, 0x80, 0x80, 0x80, 0, 1, 0, 0, 0, 1, 0];
    fields.splice(18..19, hints);
    let whole = chunk(&fields);
    let hint = TypeHint {
        register: 0,
        start: 0,
        end: 1,
        ty: HintType::Boolean,
    };
    let main = read_chunk(&whole, u64::MAX).unwrap();
    assert_eq!(main.hints, vec![hint; 2]);
    // The second hint's 4 bytes come just before the count of children, the last byte.
    let children = whole.len() - 1;
    for length in children - 4..children {
        assert_eq!(
            read_chunk(&whole[..length], u64::MAX),
            Err(ChunkError::Truncated),
            "{length}"
        );
    }
}

#[test]
fn flags_other_than_the_vararg_flag_are_refused() {
    let main = read_chunk(&with(at::FLAGS, &[1]), u64::MAX).unwrap();
    assert!(main.is_vararg);
    assert_eq!(
        read_chunk(&with(at::FLAGS, &[2]), u64::MAX),
        Err(ChunkError::Malformed {
            offset: at::FLAGS,
            problem: Malformed::Flags
        })
    );
}

#[test]
fn each_malformed_value_is_refused_at_its_byte() {
    // Each replaces a count of RETURNS with a list of one element whose byte at `offset` is wrong.
    let cases: [(usize, &[u8], usize, Malformed); 8] = [
        (22, &[1, 6], 23, Malformed::ConstantKind),
        (23, &[1, 2, 0], 24, Malformed::UpvalueKind),
        (24, &[1, 1], 25, Malformed::Line),
        (25, &[1, 1, 0], 26, Malformed::Span),
        (25, &[1, 0, 1], 27, Malformed::Span),
        (27, &[1, 1, 0xff], 29, Malformed::Utf8),
        (28, &[2, 0xc3], 29, Malformed::Utf8),
        (29, &[1, 0, 0, 0, 11], 33, Malformed::HintType),
    ];
    for (count, fields, offset, problem) in cases {
        assert_eq!(
            read_chunk(&with(count, fields), u64::MAX),
            Err(ChunkError::Malformed { offset, problem }),
            "{fields:?}"
        );
    }
}

#[test]
fn a_local_with_a_name_that_isnt_utf8_is_refused() {
    assert_eq!(
        read_chunk(&with(26, &[1, 1, 0xff, 0, 0, 0]), u64::MAX),
        Err(ChunkError::Malformed {
            offset: 28,
            problem: Malformed::Utf8
        })
    );
}

#[test]
fn each_malformed_value_reads_as_what_is_wrong() {
    let texts = [
        (Malformed::Number, "a number that doesn't fit in 64 bits"),
        (Malformed::TooLarge, "a number too large for its field"),
        (Malformed::Flags, "flags other than the vararg flag"),
        (Malformed::ConstantKind, "a constant of no known kind"),
        (Malformed::UpvalueKind, "an upvalue of no known kind"),
        (Malformed::HintType, "a hint of no known type"),
        (Malformed::Utf8, "a name that isn't UTF-8"),
        (Malformed::Line, "a line outside 0 to 4294967295"),
        (Malformed::Span, "a span outside offsets 0 to 4294967295"),
        (Malformed::TrailingBytes, "bytes after the main function"),
    ];
    for (problem, text) in texts {
        assert_eq!(problem.to_string(), text);
    }
}

#[test]
fn prototypes_nest_at_most_max_nesting_levels() {
    let nested = |levels| {
        let mut main = leaf(b"=deep");
        for _ in 1..levels {
            let mut parent = leaf(b"=deep");
            parent.children = vec![main];
            main = parent;
        }
        main
    };
    let deepest = nested(MAX_NESTING);
    assert_eq!(
        read_chunk(&write_chunk(&deepest, Detail::Full), u64::MAX),
        Ok(deepest)
    );
    let error = read_chunk(
        &write_chunk(&nested(MAX_NESTING + 1), Detail::Full),
        u64::MAX,
    )
    .unwrap_err();
    assert_eq!(error, ChunkError::TooDeep);
    assert_eq!(
        error.to_string(),
        "functions nest more than 200 levels deep"
    );
}

#[test]
fn a_chunk_that_needs_more_memory_than_given_is_over_budget() {
    // The shortest chunk allocates an empty name, 16 bytes for its counts, and a word of code.
    let bytes = chunk(&RETURNS);
    assert!(read_chunk(&bytes, 20).is_ok());
    let error = read_chunk(&bytes, 19).unwrap_err();
    assert_eq!(error, ChunkError::OverBudget { budget: 19 });
    assert_eq!(
        error.to_string(),
        "reading the chunk would take more than 19 bytes of memory"
    );
}

#[test]
fn every_budget_below_what_a_chunk_needs_is_over_budget() {
    // `everything` has a buffer of each kind the reader counts, of a name, a string, and UTF-8
    // among them, so each count is the first to pass some budget.
    let main = everything();
    let chunk = write_chunk(&main, Detail::Full);
    let mut budget = 0;
    while let Err(error) = read_chunk(&chunk, budget) {
        assert_eq!(error, ChunkError::OverBudget { budget });
        budget += 1;
    }
    assert_eq!(read_chunk(&chunk, budget), Ok(main));
    let length = u64::try_from(chunk.len()).unwrap();
    assert!(budget <= MEMORY_PER_BYTE * length, "{budget}");
}

#[test]
fn a_chunk_takes_at_most_its_memory_per_byte() {
    // Constants of one byte each are the densest a chunk holds: 24 bytes for each.
    let mut main = leaf(b"");
    main.constants = vec![Constant::Nil; 10_000];
    let bytes = write_chunk(&main, Detail::Full);
    let length = u64::try_from(bytes.len()).unwrap();
    assert!(read_chunk(&bytes, 24 * length).is_ok());
    assert_eq!(MEMORY_PER_BYTE, 64);
}

#[test]
fn a_chunk_whose_verifier_finds_a_rule_broken_reads_as_the_rule() {
    let mut main = leaf(b"=bad");
    main.code.clear();
    main.debug.lines.clear();
    main.debug.spans.clear();
    let error = read_chunk(&write_chunk(&main, Detail::Full), u64::MAX).unwrap_err();
    let ChunkError::Invalid(invalid) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(invalid.rule, Rule::NoReturn);
    assert_eq!(
        error.to_string(),
        "invalid code in the main function: the code doesn't end with a return"
    );
    assert_eq!(
        std::error::Error::source(&error).map(ToString::to_string),
        Some(error.to_string())
    );
    assert!(std::error::Error::source(&ChunkError::Truncated).is_none());
}
