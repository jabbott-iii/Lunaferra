//! Tests of prototypes and constants, through the crate's public API: how constants compare and
//! hash, and what an empty prototype holds.

use std::collections::HashSet;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::Arc;

use lunaferra_bytecode::{
    ByteRange, Constant, DebugInfo, HintType, Instruction, LocalVar, Prototype, TypeHint,
    UpvalueDesc,
};

/// Returns the hash of `constant` under the standard library's default hasher with its fixed
/// keys, so the test gives the same hashes on every run.
fn hash(constant: &Constant) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(constant)
}

#[test]
fn constants_of_the_same_kind_and_value_are_equal() {
    let pairs = [
        (Constant::Nil, Constant::Nil),
        (Constant::Boolean(true), Constant::Boolean(true)),
        (Constant::Integer(-7), Constant::Integer(-7)),
        (Constant::Float(2.5), Constant::Float(2.5)),
        (
            Constant::String(Box::from(&b"\xffkey"[..])),
            Constant::String(Box::from(&b"\xffkey"[..])),
        ),
    ];
    for (left, right) in pairs {
        assert_eq!(left, right);
        assert_eq!(hash(&left), hash(&right));
    }
}

#[test]
fn constants_of_different_values_or_kinds_differ() {
    let distinct = [
        Constant::Nil,
        Constant::Boolean(false),
        Constant::Boolean(true),
        Constant::Integer(0),
        Constant::Integer(1),
        Constant::Float(0.0),
        Constant::Float(-0.0),
        Constant::Float(1.0),
        Constant::String(Box::from(&b""[..])),
        Constant::String(Box::from(&b"1"[..])),
    ];
    for (i, left) in distinct.iter().enumerate() {
        for (j, right) in distinct.iter().enumerate() {
            assert_eq!(left == right, i == j, "{left:?} and {right:?}");
        }
    }
}

#[test]
fn a_float_constant_compares_by_its_bits() {
    let nan = Constant::Float(f64::NAN);
    assert_eq!(nan, nan.clone());
    assert_eq!(hash(&nan), hash(&Constant::Float(f64::NAN)));
    let other_nan = Constant::Float(f64::from_bits(f64::NAN.to_bits() ^ 1));
    assert_ne!(nan, other_nan);
    assert_ne!(Constant::Float(0.0), Constant::Float(-0.0));
}

#[test]
fn a_set_of_constants_keeps_one_of_each() {
    let constants = [
        Constant::Nil,
        Constant::Nil,
        Constant::Boolean(true),
        Constant::Boolean(true),
        Constant::Integer(1),
        Constant::Float(1.0),
        Constant::Float(1.0),
        Constant::Float(-0.0),
        Constant::Float(0.0),
        Constant::Float(f64::NAN),
        Constant::Float(f64::NAN),
        Constant::String(Box::from(&b"a"[..])),
        Constant::String(Box::from(&b"a"[..])),
    ];
    let set: HashSet<Constant> = constants.into_iter().collect();
    assert_eq!(set.len(), 8);
}

#[test]
fn a_default_prototype_is_empty() {
    let prototype = Prototype::default();
    assert!(prototype.code.is_empty());
    assert!(prototype.constants.is_empty());
    assert!(prototype.children.is_empty());
    assert!(prototype.upvalues.is_empty());
    assert_eq!(prototype.params, 0);
    assert!(!prototype.is_vararg);
    assert_eq!(prototype.max_registers, 0);
    assert_eq!(prototype.debug, DebugInfo::default());
    assert!(prototype.debug.source.is_empty());
    assert!(prototype.debug.lines.is_empty());
    assert!(prototype.debug.spans.is_empty());
    assert!(prototype.debug.locals.is_empty());
    assert!(prototype.debug.upvalue_names.is_empty());
    assert!(prototype.hints.is_empty());
}

#[test]
fn prototypes_with_the_same_parts_are_equal() {
    let build = || {
        let mut child = Prototype::default();
        child.upvalues = vec![UpvalueDesc::Register(0)];
        child.code = vec![
            Instruction::GetUpval { dst: 0, upvalue: 0 }.encode(),
            Instruction::Return1 { src: 0 }.encode(),
        ];
        child.max_registers = 1;
        child.debug.upvalue_names = vec![Box::from("x")];

        let mut main = Prototype::default();
        main.is_vararg = true;
        main.constants = vec![Constant::Float(f64::NAN)];
        main.code = vec![
            Instruction::LoadK {
                dst: 0,
                constant: 0,
            }
            .encode(),
            Instruction::Closure { dst: 1, child: 0 }.encode(),
            Instruction::Return {
                first: 1,
                values: 2,
            }
            .encode(),
        ];
        main.children = vec![child];
        main.max_registers = 2;
        main.debug.source = Arc::from(&b"=test"[..]);
        main.debug.lines = vec![1, 2, 2];
        main.debug.spans = vec![ByteRange { start: 0, end: 3 }; 3];
        main.debug.locals = vec![LocalVar {
            name: Box::from("x"),
            register: 0,
            start: 1,
            end: 3,
        }];
        main.hints = vec![TypeHint {
            register: 0,
            start: 1,
            end: 3,
            ty: HintType::Number,
        }];
        main
    };
    // A NaN constant compares by its bits, so a prototype that holds one equals its copy.
    assert_eq!(build(), build());
    let mut changed = build();
    changed.children[0].upvalues = vec![UpvalueDesc::Upvalue(0)];
    assert_ne!(build(), changed);
}
