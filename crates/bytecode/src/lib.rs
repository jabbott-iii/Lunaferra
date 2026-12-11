//! `lunaferra-bytecode` defines Lunaferra's register bytecode: the instructions the compiler emits
//! and the VM runs, the function prototypes that hold them, the binary format of precompiled
//! chunks, and the verifier that checks a chunk before it runs, as the [bytecode spec] describes.
//!
//! It depends on nothing but the standard library. The compiler builds [`Prototype`]s, the VM runs
//! them and reads and writes them as chunks for `load` and `string.dump`, and the JIT will compile
//! them, so all three agree on one format. The format is Lunaferra's own, and chunks compiled by
//! PUC-Rio's `luac` don't load (ADR-0010: Lunaferra's own register bytecode, with every precompiled
//! chunk verified).
//!
//! # The parts
//!
//! - Opcodes: [`Opcode`] names each kind of instruction by the byte that holds it, and [`Form`]
//!   says how a word holds its operands.
//! - Instructions: [`Instruction`] gives each opcode's operands by name, and
//!   [`Instruction::encode`] and [`Instruction::decode`] turn it into a 32-bit word and back.
//!   [`I24`] and [`U24`] hold the operands of 24 bits.
//! - Prototypes: [`Prototype`] holds a function's code and what it refers to: its [`Constant`]s,
//!   the prototypes nested in it, where each upvalue comes from ([`UpvalueDesc`]), its
//!   [`DebugInfo`], with [`ByteRange`]s and [`LocalVar`]s, and its [`TypeHint`]s, each of a
//!   [`HintType`].
//! - Chunks: [`write_chunk`] writes a prototype as a precompiled chunk, with the debug information
//!   a [`Detail`] asks for, and [`read_chunk`] reads one back and verifies it, or returns a
//!   [`ChunkError`], which a [`Malformed`] byte may explain. [`SIGNATURE`], [`FORMAT_VERSION`],
//!   [`MAX_NESTING`], and [`MEMORY_PER_BYTE`] are the format's constants and its reader's limits.
//! - The verifier: [`verify`] checks a prototype against the rules the VM and the JIT rely on, and
//!   returns a [`VerifyError`] that names the [`Rule`] broken.
//! - [`Error`] is the error that decoding a word returns.
//!
//! # Example
//!
//! ```
//! use lunaferra_bytecode::{Constant, Instruction, Prototype};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // `return 40 + 2`, as the compiler might emit it.
//! let mut add = Prototype::default();
//! add.constants = vec![Constant::Integer(2)];
//! add.code = [
//!     Instruction::LoadI { dst: 0, value: 40 },
//!     Instruction::AddK { dst: 0, lhs: 0, constant: 0 },
//!     Instruction::Return1 { src: 0 },
//! ]
//! .map(Instruction::encode)
//! .to_vec();
//! add.max_registers = 1;
//!
//! // The VM decodes each word as it runs it.
//! let second = Instruction::decode(add.code[1])?;
//! assert_eq!(second, Instruction::AddK { dst: 0, lhs: 0, constant: 0 });
//! # Ok(())
//! # }
//! ```
//!
//! # Every word decodes or fails
//!
//! Each [`Instruction`] encodes to exactly one word, with every operand its opcode doesn't use at 0,
//! and [`Instruction::decode`] accepts exactly those words. Any other word, such as one from a
//! damaged or hostile chunk, is an [`Error`], never a panic, so the verifier can decode a chunk's
//! code without checking its bits first.
//!
//! # What is checked where
//!
//! A [`Prototype`] can hold code whose registers, constants, upvalues, children, or jumps are out
//! of range, or an `EXTRA` word in the wrong place. The compiler emits none, and [`read_chunk`]
//! refuses a precompiled chunk that holds any, through [`verify`], before the VM or the JIT runs
//! it. Reading a chunk takes at most [`MEMORY_PER_BYTE`] bytes of memory for each of its bytes,
//! and at most the memory its caller gives it, so a hostile chunk can't make it allocate without
//! bound.
//!
//! The verifier checks the code's structure, not what a register holds when the code runs, which
//! only the compiler guarantees: that `APPEND` finds a list, for example. The VM checks those
//! rules as it runs, and the JIT must too.
//!
//! [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md
//! [roadmap]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/roadmap.md

mod chunk;
mod error;
mod instruction;
mod opcode;
mod prototype;
mod verify;

pub use chunk::{
    ChunkError, Detail, FORMAT_VERSION, MAX_NESTING, MEMORY_PER_BYTE, Malformed, SIGNATURE,
    read_chunk, write_chunk,
};
pub use error::Error;
pub use instruction::{I24, Instruction, U24};
pub use opcode::{Form, Opcode};
pub use prototype::{
    ByteRange, Constant, DebugInfo, HintType, LocalVar, Prototype, TypeHint, UpvalueDesc,
};
pub use verify::{Rule, VerifyError, verify};
