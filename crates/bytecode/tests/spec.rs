//! Checks the opcode tables of `docs/specs/bytecode.md` against the code: the tables list every
//! opcode once, with its byte, its name, its form, and its operands, and the words those operands
//! allow are exactly the words that decode.
//!
//! The spec is the description that the compiler, the VM, and the JIT are written from, so a table
//! that drifts from the code would mislead each of them.

use std::fs;

use lunaferra_bytecode::{Error, Instruction, Opcode};

/// One row of an opcode table: `| byte | `NAME` | form | `operands` | effect |`.
#[derive(Debug)]
struct Row {
    byte: u8,
    name: String,
    form: String,
    operands: Vec<String>,
}

/// This crate's folder, as `CARGO_MANIFEST_DIR` names it when the test runs. Cargo sets the
/// variable then, and so does `cargo xtask test` on a device, where the folder that Cargo fixed
/// when it compiled the test doesn't exist.
fn crate_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::path::PathBuf::from,
    )
}

/// Reads every row of the spec's opcode tables, in the order the spec lists them.
fn rows() -> Vec<Row> {
    let path = crate_folder().join("../../docs/specs/bytecode.md");
    let spec = fs::read_to_string(&path).expect("the bytecode spec is in `docs/specs/`");
    spec.lines()
        .filter_map(|line| {
            // An effect may hold `\|`, so only the first four cells, which never do, are split.
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            let byte = cells.get(1)?.parse().ok()?;
            let name = cells.get(2)?.strip_prefix('`')?.strip_suffix('`')?;
            let operands = match *cells.get(4)? {
                "none" => Vec::new(),
                cell => cell
                    .trim_matches('`')
                    .split_whitespace()
                    .map(String::from)
                    .collect(),
            };
            Some(Row {
                byte,
                name: String::from(name),
                form: String::from(*cells.get(3)?),
                operands,
            })
        })
        .collect()
}

#[test]
fn the_tables_list_every_opcode_once_in_byte_order() {
    let rows = rows();
    let bytes: Vec<u8> = rows.iter().map(|row| row.byte).collect();
    let expected: Vec<u8> = Opcode::ALL.iter().map(|opcode| opcode.byte()).collect();
    assert_eq!(bytes, expected);
}

#[test]
fn each_row_names_its_opcode_and_form() {
    for row in rows() {
        let opcode = Opcode::from_byte(row.byte).expect("each row's byte names an opcode");
        assert_eq!(row.name, opcode.name(), "the name of byte {}", row.byte);
        assert_eq!(row.form, opcode.form().name(), "the form of `{}`", row.name);
    }
}

/// What an operand byte of a word may hold, by the operands the spec gives its opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    /// The opcode doesn't use the byte, so it must be 0.
    Unused,
    /// The byte holds an operand, or part of one, which may take any value.
    Any,
    /// The byte holds the flag `k`, 0 or 1.
    Flag,
}

/// Returns what each of the operand bytes `A`, `B`, and `C` may hold, from a row's operands, and
/// checks that the operands come in their order and fit the row's form.
fn uses(row: &Row) -> [Use; 3] {
    let mut uses = [Use::Unused; 3];
    let mut next = 0;
    for operand in &row.operands {
        let (first, used, given) = match operand.as_str() {
            "A" => (0, 1, Use::Any),
            "B" | "sB" => (1, 1, Use::Any),
            "C" | "sC" => (2, 1, Use::Any),
            "k" => (2, 1, Use::Flag),
            "Bx" | "sBx" => (1, 2, Use::Any),
            "sJ" | "Ax" => (0, 3, Use::Any),
            other => panic!("`{}` has the unknown operand `{other}`", row.name),
        };
        assert!(
            first >= next,
            "`{}` lists `{operand}` out of order",
            row.name
        );
        uses[first..first + used].fill(given);
        next = first + used;
    }
    let fits = match row.form.as_str() {
        "ABC" => row
            .operands
            .iter()
            .all(|operand| ["A", "B", "sB", "C", "sC", "k"].contains(&operand.as_str())),
        "ABx" => row.operands == ["A", "Bx"],
        "AsBx" => row.operands == ["A", "sBx"],
        "sJ" => row.operands == ["sJ"],
        "Ax" => row.operands == ["Ax"],
        other => panic!("`{}` has the unknown form `{other}`", row.name),
    };
    assert!(fits, "`{}`'s operands don't fit its form", row.name);
    uses
}

/// Operand byte values that reach each case: 0, which every operand allows; 1, the largest flag;
/// and values that only an operand of any value allows, including each sign of a signed byte.
const VALUES: [u8; 6] = [0, 1, 2, 0x7F, 0x80, 0xFF];

#[test]
fn the_words_that_decode_are_the_words_the_operands_allow() {
    for row in rows() {
        let opcode = Opcode::from_byte(row.byte).expect("each row's byte names an opcode");
        let uses = uses(&row);
        for a in VALUES {
            for b in VALUES {
                for c in VALUES {
                    let word = u32::from_le_bytes([row.byte, a, b, c]);
                    let allowed = uses.iter().zip([a, b, c]).all(|(use_, value)| match use_ {
                        Use::Unused => value == 0,
                        Use::Any => true,
                        Use::Flag => value <= 1,
                    });
                    let decoded = Instruction::decode(word);
                    if allowed {
                        assert_eq!(decoded.map(Instruction::encode), Ok(word), "`{}`", row.name);
                    } else {
                        assert_eq!(
                            decoded,
                            Err(Error::InvalidOperand { opcode, word }),
                            "`{}` decodes {word:#010x}",
                            row.name
                        );
                    }
                }
            }
        }
    }
}
