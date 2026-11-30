//! Tests of the instruction words, through the crate's public API: each opcode's byte and the
//! place of each operand, the round trip from instruction to word and back, and the words that
//! decode to an error.

use lunaferra_bytecode::{Error, Form, I24, Instruction, Opcode, U24};
use lunaferra_testkit::{Config, Source};

/// Returns the offset `value` as an `I24`, for a value the test knows is in range.
fn i24(value: i32) -> I24 {
    I24::new(value).expect("the test's offsets fit in 24 bits")
}

/// Returns `value` as a `U24`, for a value the test knows is in range.
fn u24(value: u32) -> U24 {
    U24::new(value).expect("the test's values fit in 24 bits")
}

/// One instruction of each opcode, in the order of the opcode's byte, with the bytes of the word it
/// encodes to, lowest first: the opcode's byte, then `A`, `B`, and `C`. Each operand is set to a
/// value that shows where it goes, so a change of byte or of place fails the test.
fn cases() -> Vec<(Instruction, [u8; 4])> {
    use Instruction as I;
    vec![
        (I::Move { dst: 1, src: 2 }, [0, 1, 2, 0]),
        (I::LoadI { dst: 3, value: -2 }, [1, 3, 0xFE, 0xFF]),
        (
            I::LoadF {
                dst: 4,
                value: 0x1234,
            },
            [2, 4, 0x34, 0x12],
        ),
        (
            I::LoadK {
                dst: 5,
                constant: 0xABCD,
            },
            [3, 5, 0xCD, 0xAB],
        ),
        (I::LoadKx { dst: 6 }, [4, 6, 0, 0]),
        (I::LoadFalse { dst: 7 }, [5, 7, 0, 0]),
        (I::LFalseSkip { dst: 8 }, [6, 8, 0, 0]),
        (I::LoadTrue { dst: 9 }, [7, 9, 0, 0]),
        (
            I::LoadNil {
                first: 10,
                count: 3,
            },
            [8, 10, 3, 0],
        ),
        (
            I::Unassign {
                first: 11,
                count: 4,
            },
            [9, 11, 4, 0],
        ),
        (
            I::CheckAssigned {
                src: 12,
                name: 0x0102,
            },
            [10, 12, 0x02, 0x01],
        ),
        (
            I::CheckGlobal {
                src: 13,
                name: 0xFFFF,
            },
            [11, 13, 0xFF, 0xFF],
        ),
        (
            I::GetUpval {
                dst: 14,
                upvalue: 15,
            },
            [12, 14, 15, 0],
        ),
        (
            I::SetUpval {
                src: 16,
                upvalue: 17,
            },
            [13, 16, 17, 0],
        ),
        (I::LoadSelf { dst: 18 }, [14, 18, 0, 0]),
        (
            I::GetTabUp {
                dst: 19,
                upvalue: 20,
                key: 21,
            },
            [15, 19, 20, 21],
        ),
        (
            I::GetTable {
                dst: 22,
                table: 23,
                key: 24,
            },
            [16, 22, 23, 24],
        ),
        (
            I::GetI {
                dst: 25,
                table: 26,
                index: -1,
            },
            [17, 25, 26, 0xFF],
        ),
        (
            I::GetField {
                dst: 27,
                table: 28,
                key: 29,
            },
            [18, 27, 28, 29],
        ),
        (
            I::SetTabUp {
                upvalue: 30,
                key: 31,
                src: 32,
            },
            [19, 30, 31, 32],
        ),
        (
            I::SetTable {
                table: 33,
                key: 34,
                src: 35,
            },
            [20, 33, 34, 35],
        ),
        (
            I::SetI {
                table: 36,
                index: -128,
                src: 37,
            },
            [21, 36, 0x80, 37],
        ),
        (
            I::SetField {
                table: 38,
                key: 39,
                src: 40,
            },
            [22, 38, 39, 40],
        ),
        (
            I::Method {
                dst: 41,
                object: 42,
                key: 43,
            },
            [23, 41, 42, 43],
        ),
        (
            I::NewTable {
                dst: 44,
                array: 45,
                hash: 46,
            },
            [24, 44, 45, 46],
        ),
        (
            I::SetList {
                table: 47,
                count: 48,
            },
            [25, 47, 48, 0],
        ),
        (
            I::NewList {
                dst: 49,
                capacity: 0x0203,
            },
            [26, 49, 0x03, 0x02],
        ),
        (I::Append { list: 50, count: 0 }, [27, 50, 0, 0]),
        (I::Tuple { list: 51 }, [28, 51, 0, 0]),
        (
            I::Add {
                dst: 1,
                lhs: 2,
                rhs: 3,
            },
            [29, 1, 2, 3],
        ),
        (
            I::Sub {
                dst: 4,
                lhs: 5,
                rhs: 6,
            },
            [30, 4, 5, 6],
        ),
        (
            I::Mul {
                dst: 7,
                lhs: 8,
                rhs: 9,
            },
            [31, 7, 8, 9],
        ),
        (
            I::Mod {
                dst: 10,
                lhs: 11,
                rhs: 12,
            },
            [32, 10, 11, 12],
        ),
        (
            I::Pow {
                dst: 13,
                lhs: 14,
                rhs: 15,
            },
            [33, 13, 14, 15],
        ),
        (
            I::Div {
                dst: 16,
                lhs: 17,
                rhs: 18,
            },
            [34, 16, 17, 18],
        ),
        (
            I::IDiv {
                dst: 19,
                lhs: 20,
                rhs: 21,
            },
            [35, 19, 20, 21],
        ),
        (
            I::BAnd {
                dst: 22,
                lhs: 23,
                rhs: 24,
            },
            [36, 22, 23, 24],
        ),
        (
            I::BOr {
                dst: 25,
                lhs: 26,
                rhs: 27,
            },
            [37, 25, 26, 27],
        ),
        (
            I::BXor {
                dst: 28,
                lhs: 29,
                rhs: 30,
            },
            [38, 28, 29, 30],
        ),
        (
            I::Shl {
                dst: 31,
                lhs: 32,
                rhs: 33,
            },
            [39, 31, 32, 33],
        ),
        (
            I::Shr {
                dst: 34,
                lhs: 35,
                rhs: 36,
            },
            [40, 34, 35, 36],
        ),
        (
            I::AddK {
                dst: 1,
                lhs: 2,
                constant: 255,
            },
            [41, 1, 2, 255],
        ),
        (
            I::SubK {
                dst: 3,
                lhs: 4,
                constant: 5,
            },
            [42, 3, 4, 5],
        ),
        (
            I::MulK {
                dst: 6,
                lhs: 7,
                constant: 8,
            },
            [43, 6, 7, 8],
        ),
        (
            I::ModK {
                dst: 9,
                lhs: 10,
                constant: 11,
            },
            [44, 9, 10, 11],
        ),
        (
            I::PowK {
                dst: 12,
                lhs: 13,
                constant: 14,
            },
            [45, 12, 13, 14],
        ),
        (
            I::DivK {
                dst: 15,
                lhs: 16,
                constant: 17,
            },
            [46, 15, 16, 17],
        ),
        (
            I::IDivK {
                dst: 18,
                lhs: 19,
                constant: 20,
            },
            [47, 18, 19, 20],
        ),
        (
            I::BAndK {
                dst: 21,
                lhs: 22,
                constant: 23,
            },
            [48, 21, 22, 23],
        ),
        (
            I::BOrK {
                dst: 24,
                lhs: 25,
                constant: 26,
            },
            [49, 24, 25, 26],
        ),
        (
            I::BXorK {
                dst: 27,
                lhs: 28,
                constant: 29,
            },
            [50, 27, 28, 29],
        ),
        (
            I::ShlK {
                dst: 30,
                lhs: 31,
                constant: 32,
            },
            [51, 30, 31, 32],
        ),
        (
            I::ShrK {
                dst: 33,
                lhs: 34,
                constant: 35,
            },
            [52, 33, 34, 35],
        ),
        (
            I::AddI {
                dst: 1,
                lhs: 2,
                value: -3,
            },
            [53, 1, 2, 0xFD],
        ),
        (I::Unm { dst: 1, src: 2 }, [54, 1, 2, 0]),
        (I::Plus { dst: 3, src: 4 }, [55, 3, 4, 0]),
        (I::BNot { dst: 5, src: 6 }, [56, 5, 6, 0]),
        (I::Not { dst: 7, src: 8 }, [57, 7, 8, 0]),
        (I::Len { dst: 9, src: 10 }, [58, 9, 10, 0]),
        (I::Repr { dst: 11, src: 12 }, [59, 11, 12, 0]),
        (
            I::Format {
                dst: 13,
                value: 14,
                spec: 15,
            },
            [60, 13, 14, 15],
        ),
        (
            I::Join {
                first: 16,
                count: 17,
            },
            [61, 16, 17, 0],
        ),
        (I::Jmp { offset: i24(-2) }, [62, 0xFE, 0xFF, 0xFF]),
        (
            I::Eq {
                lhs: 1,
                rhs: 2,
                jump_if: true,
            },
            [63, 1, 2, 1],
        ),
        (
            I::Lt {
                lhs: 3,
                rhs: 4,
                jump_if: false,
            },
            [64, 3, 4, 0],
        ),
        (
            I::Le {
                lhs: 5,
                rhs: 6,
                jump_if: true,
            },
            [65, 5, 6, 1],
        ),
        (
            I::EqK {
                lhs: 7,
                constant: 8,
                jump_if: true,
            },
            [66, 7, 8, 1],
        ),
        (
            I::EqI {
                lhs: 9,
                value: -5,
                jump_if: false,
            },
            [67, 9, 0xFB, 0],
        ),
        (
            I::LtI {
                lhs: 10,
                value: 127,
                jump_if: true,
            },
            [68, 10, 0x7F, 1],
        ),
        (
            I::LeI {
                lhs: 11,
                value: -128,
                jump_if: true,
            },
            [69, 11, 0x80, 1],
        ),
        (
            I::GtI {
                lhs: 12,
                value: 0,
                jump_if: false,
            },
            [70, 12, 0, 0],
        ),
        (
            I::GeI {
                lhs: 13,
                value: 1,
                jump_if: true,
            },
            [71, 13, 1, 1],
        ),
        (
            I::In {
                lhs: 14,
                rhs: 15,
                jump_if: true,
            },
            [72, 14, 15, 1],
        ),
        (
            I::Is {
                lhs: 16,
                rhs: 17,
                jump_if: false,
            },
            [73, 16, 17, 0],
        ),
        (
            I::Test {
                src: 18,
                jump_if: true,
            },
            [74, 18, 0, 1],
        ),
        (
            I::TestSet {
                dst: 19,
                src: 20,
                jump_if: true,
            },
            [75, 19, 20, 1],
        ),
        (
            I::Call {
                func: 21,
                args: 22,
                results: 23,
            },
            [76, 21, 22, 23],
        ),
        (I::TailCall { func: 24, args: 0 }, [77, 24, 0, 0]),
        (
            I::Return {
                first: 25,
                values: 26,
            },
            [78, 25, 26, 0],
        ),
        (I::Return0, [79, 0, 0, 0]),
        (I::Return1 { src: 27 }, [80, 27, 0, 0]),
        (
            I::Vararg {
                dst: 28,
                results: 3,
            },
            [81, 28, 0, 3],
        ),
        (
            I::VarargTab {
                dst: 29,
                table: 30,
                results: 31,
            },
            [82, 29, 30, 31],
        ),
        (I::VarargPack { dst: 32 }, [83, 32, 0, 0]),
        (
            I::ForPrep {
                base: 33,
                skip: 0x0405,
            },
            [84, 33, 0x05, 0x04],
        ),
        (
            I::ForLoop {
                base: 34,
                back: 0x0607,
            },
            [85, 34, 0x07, 0x06],
        ),
        (I::TForPrep { base: 35, skip: 8 }, [86, 35, 8, 0]),
        (
            I::TForCall {
                base: 36,
                results: 2,
            },
            [87, 36, 0, 2],
        ),
        (
            I::TForLoop {
                base: 37,
                back: 0x0900,
            },
            [88, 37, 0x00, 0x09],
        ),
        (
            I::Closure {
                dst: 38,
                child: 0x0A0B,
            },
            [89, 38, 0x0B, 0x0A],
        ),
        (I::Close { first: 39 }, [90, 39, 0, 0]),
        (I::Tbc { src: 40 }, [91, 40, 0, 0]),
        (
            I::Extra {
                value: u24(0x12_3456),
            },
            [92, 0x56, 0x34, 0x12],
        ),
    ]
}

#[test]
fn cases_cover_every_opcode_in_byte_order() {
    let opcodes: Vec<Opcode> = cases()
        .iter()
        .map(|(instruction, _)| instruction.opcode())
        .collect();
    assert_eq!(opcodes, Opcode::ALL);
}

#[test]
fn each_instruction_encodes_to_its_word() {
    for (instruction, bytes) in cases() {
        assert_eq!(
            instruction.encode().to_le_bytes(),
            bytes,
            "{instruction:?} encodes to the wrong word"
        );
    }
}

#[test]
fn each_word_decodes_to_its_instruction() {
    for (instruction, bytes) in cases() {
        assert_eq!(
            Instruction::decode(u32::from_le_bytes(bytes)),
            Ok(instruction),
            "{bytes:?} decodes to the wrong instruction"
        );
    }
}

#[test]
fn opcode_bytes_count_from_zero_in_order() {
    for (index, opcode) in Opcode::ALL.into_iter().enumerate() {
        assert_eq!(usize::from(opcode.byte()), index);
        assert_eq!(Opcode::from_byte(opcode.byte()), Some(opcode));
    }
}

#[test]
fn bytes_above_extra_name_no_opcode() {
    assert_eq!(Opcode::from_byte(92), Some(Opcode::Extra));
    for byte in 93..=u8::MAX {
        assert_eq!(Opcode::from_byte(byte), None);
    }
}

#[test]
fn opcode_names_are_distinct_and_uppercase() {
    let mut names: Vec<&str> = Opcode::ALL.into_iter().map(Opcode::name).collect();
    assert!(names.iter().all(|name| {
        name.bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    }));
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), Opcode::ALL.len());
}

#[test]
fn self_is_the_name_of_load_self() {
    assert_eq!(Opcode::LoadSelf.name(), "SELF");
}

#[test]
fn form_names_match_the_spec() {
    assert_eq!(Form::Abc.name(), "ABC");
    assert_eq!(Form::Abx.name(), "ABx");
    assert_eq!(Form::AsBx.name(), "AsBx");
    assert_eq!(Form::Sj.name(), "sJ");
    assert_eq!(Form::Ax.name(), "Ax");
}

#[test]
fn rejects_each_byte_that_names_no_opcode() {
    for byte in 93..=u8::MAX {
        let word = u32::from_le_bytes([byte, 1, 2, 3]);
        assert_eq!(
            Instruction::decode(word),
            Err(Error::UnknownOpcode { byte })
        );
    }
}

#[test]
fn rejects_an_unused_operand_that_isnt_zero() {
    // `MOVE` uses `A` and `B`, but not `C`.
    let word = u32::from_le_bytes([0, 1, 2, 3]);
    assert_eq!(
        Instruction::decode(word),
        Err(Error::InvalidOperand {
            opcode: Opcode::Move,
            word
        })
    );
    // `RETURN0` uses no operand.
    let word = u32::from_le_bytes([79, 0, 1, 0]);
    assert_eq!(
        Instruction::decode(word),
        Err(Error::InvalidOperand {
            opcode: Opcode::Return0,
            word
        })
    );
}

#[test]
fn rejects_a_flag_above_one() {
    let word = u32::from_le_bytes([63, 1, 2, 2]);
    assert_eq!(
        Instruction::decode(word),
        Err(Error::InvalidOperand {
            opcode: Opcode::Eq,
            word
        })
    );
    let word = u32::from_le_bytes([74, 1, 0, 0xFF]);
    assert_eq!(
        Instruction::decode(word),
        Err(Error::InvalidOperand {
            opcode: Opcode::Test,
            word
        })
    );
}

#[test]
fn error_messages_name_the_byte_or_the_word() {
    assert_eq!(
        Error::UnknownOpcode { byte: 93 }.to_string(),
        "byte 93 names no opcode"
    );
    assert_eq!(
        Error::InvalidOperand {
            opcode: Opcode::Move,
            word: 0x0302_0100
        }
        .to_string(),
        "word 0x03020100 sets an operand that `MOVE` doesn't allow"
    );
}

#[test]
fn jump_offsets_reach_both_ends_of_24_bits() {
    for offset in [I24::MIN, i24(-1), i24(0), i24(1), I24::MAX] {
        let jump = Instruction::Jmp { offset };
        assert_eq!(Instruction::decode(jump.encode()), Ok(jump));
    }
    assert_eq!(
        Instruction::Jmp { offset: I24::MIN }.encode().to_le_bytes(),
        [62, 0x00, 0x00, 0x80]
    );
    assert_eq!(
        Instruction::Jmp { offset: I24::MAX }.encode().to_le_bytes(),
        [62, 0xFF, 0xFF, 0x7F]
    );
}

#[test]
fn i24_holds_exactly_its_range() {
    assert_eq!(I24::MIN.get(), -8_388_608);
    assert_eq!(I24::MAX.get(), 8_388_607);
    assert_eq!(I24::new(-8_388_608), Some(I24::MIN));
    assert_eq!(I24::new(8_388_607), Some(I24::MAX));
    assert_eq!(I24::new(-8_388_609), None);
    assert_eq!(I24::new(8_388_608), None);
    assert_eq!(I24::new(i32::MIN), None);
    assert_eq!(I24::new(i32::MAX), None);
    assert_eq!(i24(-5).get(), -5);
}

#[test]
fn u24_holds_exactly_its_range() {
    assert_eq!(U24::MAX.get(), 16_777_215);
    assert_eq!(U24::new(0).map(U24::get), Some(0));
    assert_eq!(U24::new(16_777_215), Some(U24::MAX));
    assert_eq!(U24::new(16_777_216), None);
    assert_eq!(U24::new(u32::MAX), None);
    let extra = Instruction::Extra { value: U24::MAX };
    assert_eq!(extra.encode().to_le_bytes(), [92, 0xFF, 0xFF, 0xFF]);
    assert_eq!(Instruction::decode(extra.encode()), Ok(extra));
}

/// Generates a word with a random low byte, from 0 to 255, and operand bytes that are often 0 or 1,
/// so that words of every opcode, valid or not, come up.
fn word(source: &mut Source) -> u32 {
    let mut bytes = [0; 4];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let choice = source.below(256);
        *byte = u8::try_from(choice).expect("the choice is below 256");
        if index > 0 {
            // Each operand byte is 0 half the time and 1 a quarter of the time.
            *byte = match source.below(4) {
                0 | 1 => 0,
                2 => 1,
                _ => *byte,
            };
        }
    }
    u32::from_le_bytes(bytes)
}

/// Every word decodes to an instruction that encodes back to it and has the word's opcode, or to
/// the error its low byte or its operands call for.
fn decodes_or_fails_as_its_bytes_say(word: u32) -> Result<(), String> {
    let [byte, ..] = word.to_le_bytes();
    match (Opcode::from_byte(byte), Instruction::decode(word)) {
        (Some(opcode), Ok(instruction)) if instruction.opcode() == opcode => {
            if instruction.encode() == word
                && Instruction::decode(instruction.encode()) == Ok(instruction)
            {
                Ok(())
            } else {
                Err(format!(
                    "{instruction:?} doesn't encode back to {word:#010x}"
                ))
            }
        }
        (
            Some(opcode),
            Err(Error::InvalidOperand {
                opcode: reported,
                word: reported_word,
            }),
        ) if reported == opcode && reported_word == word => Ok(()),
        (None, Err(Error::UnknownOpcode { byte: reported })) if reported == byte => Ok(()),
        (opcode, result) => Err(format!("{word:#010x} ({opcode:?}) gave {result:?}")),
    }
}

#[test]
fn every_word_decodes_to_an_instruction_that_encodes_back_or_fails() {
    Config::default()
        .with_cases(20_000)
        .assert(word, |word| decodes_or_fails_as_its_bytes_say(*word));
}

#[test]
fn every_opcode_decodes_a_word_with_every_operand_zero() {
    for opcode in Opcode::ALL {
        let word = u32::from(opcode.byte());
        let instruction = Instruction::decode(word);
        assert_eq!(instruction.map(Instruction::opcode), Ok(opcode));
        assert_eq!(instruction.map(Instruction::encode), Ok(word));
    }
}
