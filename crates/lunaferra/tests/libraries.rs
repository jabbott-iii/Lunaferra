//! The set of flags with which a host grants a state its libraries (ADR-0074: libraries granted
//! with a set of flags): its three sets, how sets combine and come apart, and how a set prints.
//! What each flag grants a script is checked in `hostile_sandbox.rs`.

use lunaferra::{Libraries, Options};

/// Every flag, in the sandbox spec's order.
const FLAGS: [Libraries; 15] = [
    Libraries::BASE,
    Libraries::STRING,
    Libraries::TABLE,
    Libraries::LIST,
    Libraries::TUPLE,
    Libraries::SET,
    Libraries::MATH,
    Libraries::UTF8,
    Libraries::COROUTINE,
    Libraries::OS_TIME,
    Libraries::OS_SYSTEM,
    Libraries::IO,
    Libraries::PACKAGE,
    Libraries::DEBUG,
    Libraries::BINARY_CHUNKS,
];

#[test]
fn the_safe_set_is_the_default() {
    assert_eq!(Libraries::default(), Libraries::SAFE);
    assert_eq!(Options::default().libraries, Libraries::SAFE);
}

#[test]
fn no_two_flags_overlap_and_the_sets_hold_the_flags_the_spec_lists() {
    for (index, &flag) in FLAGS.iter().enumerate() {
        assert_ne!(flag, Libraries::NONE);
        for &other in &FLAGS[index + 1..] {
            assert_eq!(flag - other, flag, "{flag:?} and {other:?}");
        }
    }
    let union = |flags: &[Libraries]| {
        flags
            .iter()
            .fold(Libraries::NONE, |set, &flag| set.union(flag))
    };
    // The safe set ends with the time functions of `os`, and the rest reach outside the state.
    assert_eq!(union(&FLAGS[..10]), Libraries::SAFE);
    assert_eq!(union(&FLAGS), Libraries::ALL);
}

#[test]
fn sets_combine_and_come_apart() {
    let modding = Libraries::SAFE | Libraries::IO;
    assert_eq!(modding, Libraries::SAFE.union(Libraries::IO));
    assert_eq!(modding - Libraries::SAFE, Libraries::IO);
    assert_eq!(modding.difference(Libraries::IO), Libraries::SAFE);
    assert_eq!(Libraries::ALL - Libraries::ALL, Libraries::NONE);
    assert_eq!(Libraries::NONE | Libraries::NONE, Libraries::NONE);
    // A set made in a `const`.
    const RULES: Libraries = Libraries::SAFE.difference(Libraries::COROUTINE);
    assert_eq!(RULES | Libraries::COROUTINE, Libraries::SAFE);
}

#[test]
fn a_set_contains_each_set_whose_flags_it_holds() {
    let modding = Libraries::SAFE | Libraries::IO;
    assert!(modding.contains(Libraries::IO));
    assert!(modding.contains(Libraries::SAFE));
    assert!(modding.contains(Libraries::NONE));
    assert!(!modding.contains(Libraries::DEBUG));
    assert!(!modding.contains(Libraries::IO | Libraries::DEBUG));
    assert!(!Libraries::SAFE.contains(modding));
    assert!(Libraries::ALL.contains(modding));
    assert!(Libraries::NONE.contains(Libraries::NONE));
    assert!(!Libraries::NONE.contains(Libraries::BASE));
}

#[test]
fn a_set_prints_the_names_of_its_flags() {
    assert_eq!(format!("{:?}", Libraries::NONE), "Libraries(NONE)");
    assert_eq!(format!("{:?}", Libraries::DEBUG), "Libraries(DEBUG)");
    assert_eq!(
        format!("{:?}", Libraries::UTF8 | Libraries::MATH),
        "Libraries(MATH | UTF8)"
    );
    assert_eq!(
        format!("{:?}", Libraries::SAFE),
        "Libraries(BASE | STRING | TABLE | LIST | TUPLE | SET | MATH | UTF8 | COROUTINE | OS_TIME)"
    );
    assert_eq!(
        format!("{:?}", Libraries::ALL),
        "Libraries(BASE | STRING | TABLE | LIST | TUPLE | SET | MATH | UTF8 | COROUTINE | OS_TIME \
         | OS_SYSTEM | IO | PACKAGE | DEBUG | BINARY_CHUNKS)"
    );
}
