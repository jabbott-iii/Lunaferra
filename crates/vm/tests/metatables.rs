//! Tests of metatables and weak tables through the heap's public API: which metatable each value
//! has, what a failed `set_metatable` leaves, truth with `__bool`, and how a weak table holds, reads,
//! counts, rehashes, and frees its entries once the objects of their weak parts are freed.

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, Value, Vm};

/// Returns a new empty table in `heap`, and its handle.
fn table(heap: &mut Heap) -> Handle {
    match heap.create_table(0, 0).expect("a table") {
        Value::Table(handle) => handle,
        other => panic!("{other:?} isn't a table"),
    }
}

/// Returns a string with `bytes` in `heap`.
fn string(heap: &mut Heap, bytes: &[u8]) -> Value {
    heap.create_string(bytes).expect("a string")
}

/// Sets `table[key] = value`, where `key` is a string, without metamethods.
fn set_field(heap: &mut Heap, table: Handle, key: &[u8], value: Value) {
    let key = string(heap, key);
    heap.table_set(table, key, value).expect("a store");
    heap.release(key).expect("a release");
}

/// Returns a new metatable whose `__mode` is `mode`.
fn weak_metatable(heap: &mut Heap, mode: &[u8]) -> Handle {
    let metatable = table(heap);
    let mode = string(heap, mode);
    set_field(heap, metatable, b"__mode", mode);
    heap.release(mode).expect("a release");
    metatable
}

/// Returns a new table whose metatable has `__mode` set to `mode`; the table holds the metatable.
fn weak_table(heap: &mut Heap, mode: &[u8]) -> Handle {
    let weak = table(heap);
    let metatable = weak_metatable(heap, mode);
    heap.set_metatable(Value::Table(weak), Some(metatable))
        .expect("a metatable");
    heap.release(Value::Table(metatable)).expect("a release");
    weak
}

/// Makes the names `__mode` and `__gc` in `heap`, which it keeps from the first time it looks them
/// up, so that a test can compare its bytes before and after a weak table.
fn make_names(heap: &mut Heap) {
    let weak = weak_table(heap, b"k");
    heap.release(Value::Table(weak)).expect("a release");
}

/// Does nothing.
fn nothing(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Ok(())
}

#[test]
fn each_value_has_its_own_or_its_type_s_metatable() {
    let mut heap = Heap::with_seed(1);
    let (own, shared, numbers) = (table(&mut heap), table(&mut heap), table(&mut heap));
    let other = table(&mut heap);
    heap.set_metatable(Value::Table(own), Some(shared))
        .expect("a metatable");
    heap.set_metatable(Value::Integer(0), Some(numbers))
        .expect("a metatable");
    let text = string(&mut heap, b"text");
    let native = heap.create_native(nothing).expect("a native");
    for value in [Value::Nil, Value::Boolean(true), text, native] {
        heap.set_metatable(value, Some(shared))
            .expect("a metatable");
    }
    assert_eq!(heap.metatable(Value::Table(own)), Ok(Some(shared)));
    assert_eq!(heap.metatable(Value::Table(other)), Ok(None));
    assert_eq!(heap.metatable(Value::Float(2.5)), Ok(Some(numbers)));
    for value in [Value::Nil, Value::Boolean(false), text, native] {
        assert_eq!(heap.metatable(value), Ok(Some(shared)));
    }
    // The mark of an unassigned local has no type, and takes no metatable.
    heap.set_metatable(Value::Unassigned, Some(shared))
        .expect("nothing happens");
    assert_eq!(heap.metatable(Value::Unassigned), Ok(None));
}

#[test]
fn replacing_a_type_s_metatable_releases_the_old_one() {
    let mut heap = Heap::with_seed(1);
    let first = table(&mut heap);
    heap.set_metatable(Value::Boolean(true), Some(first))
        .expect("a metatable");
    // The type holds the first metatable after the caller lets go of it.
    heap.release(Value::Table(first)).expect("a release");
    assert_eq!(heap.metatable(Value::Boolean(false)), Ok(Some(first)));
    let bytes = heap.bytes();
    heap.set_metatable(Value::Boolean(true), None)
        .expect("no metatable");
    assert_eq!(heap.metatable(Value::Boolean(true)), Ok(None));
    assert!(heap.bytes() < bytes);
    assert_eq!(heap.table_entries(first), Err(Error::StaleHandle(first)));
}

#[test]
fn a_failed_set_metatable_changes_nothing() {
    let mut heap = Heap::with_seed(1);
    let (target, metatable, stale) = (table(&mut heap), table(&mut heap), table(&mut heap));
    heap.release(Value::Table(stale)).expect("a release");
    assert_eq!(
        heap.set_metatable(Value::Table(target), Some(stale)),
        Err(Error::StaleHandle(stale))
    );
    assert_eq!(
        heap.set_metatable(Value::Table(stale), Some(metatable)),
        Err(Error::StaleHandle(stale))
    );
    assert_eq!(heap.metatable(Value::Table(target)), Ok(None));
    assert_eq!(
        heap.metatable(Value::Table(stale)),
        Err(Error::StaleHandle(stale))
    );
    // The metatable's count went back, so releasing it frees it.
    heap.release(Value::Table(metatable)).expect("a release");
    assert_eq!(
        heap.table_entries(metatable),
        Err(Error::StaleHandle(metatable))
    );
}

#[test]
fn truth_leaves_a_bool_metamethod_to_the_interpreter() {
    let mut heap = Heap::with_seed(1);
    let (empty, object, with_bool, metatable) = (
        table(&mut heap),
        table(&mut heap),
        table(&mut heap),
        table(&mut heap),
    );
    let bool_metatable = table(&mut heap);
    let native = heap.create_native(nothing).expect("a native");
    set_field(&mut heap, bool_metatable, b"__bool", native);
    heap.set_metatable(Value::Table(object), Some(metatable))
        .expect("a metatable");
    heap.set_metatable(Value::Table(with_bool), Some(bool_metatable))
        .expect("a metatable");
    assert_eq!(heap.truth(Value::Table(empty)), Ok(Some(false)));
    assert_eq!(heap.truth(Value::Table(object)), Ok(Some(true)));
    assert_eq!(heap.truth(Value::Table(with_bool)), Ok(None));
    heap.release(Value::Table(empty)).expect("a release");
    assert_eq!(
        heap.truth(Value::Table(empty)),
        Err(Error::StaleHandle(empty))
    );
}

#[test]
fn a_mode_without_k_or_v_keeps_a_table_strong() {
    let mut heap = Heap::with_seed(1);
    let strong = weak_table(&mut heap, b"x");
    let key = table(&mut heap);
    heap.table_set(strong, Value::Table(key), Value::Boolean(true))
        .expect("a store");
    heap.release(Value::Table(key)).expect("a release");
    assert_eq!(heap.table_entries(strong), Ok(1));
    assert_eq!(
        heap.table_get(strong, Value::Table(key)),
        Ok(Value::Boolean(true))
    );
}

#[test]
fn weak_parts_let_go_of_tables_and_functions_but_not_strings() {
    let mut vm = Vm::with_seed(1).expect("a state");
    make_names(vm.heap_mut());
    let bytes = vm.heap().bytes();
    let source = b"return 1";
    let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default()).expect("lexes");
    let tree = CompactTree::build(
        source,
        &lexed,
        &parse(source, &lexed).expect("the source reads within the budget"),
    )
    .expect("parses");
    let closure = vm
        .load(compile(source, &lexed, &tree).expect("compiles"))
        .expect("loads");
    let heap = vm.heap_mut();
    let both = weak_table(heap, b"kv");
    let native = heap.create_native(nothing).expect("a native");
    let name = string(heap, b"name");
    let key = table(heap);
    heap.table_set(both, closure, native).expect("a store");
    heap.table_set(both, name, closure).expect("a store");
    heap.table_set(both, Value::Table(key), name)
        .expect("a store");
    assert_eq!(heap.table_entries(both), Ok(3));
    heap.release(native).expect("a release");
    // The closure's entry went with its value; the string keeps the others.
    assert_eq!(heap.table_entries(both), Ok(2));
    heap.release(closure).expect("a release");
    assert_eq!(heap.table_entries(both), Ok(1));
    assert_eq!(heap.table_get(both, name), Ok(Value::Nil));
    heap.release(Value::Table(key)).expect("a release");
    assert_eq!(heap.table_entries(both), Ok(0));
    heap.release(name).expect("a release");
    heap.release(Value::Table(both)).expect("a release");
    // The table held no count on its weak parts, so every byte is back.
    assert_eq!(vm.heap().bytes(), bytes);
}

#[test]
fn a_weak_table_refuses_a_stale_weak_part() {
    let mut heap = Heap::with_seed(1);
    let weak = weak_table(&mut heap, b"k");
    let stale = table(&mut heap);
    heap.release(Value::Table(stale)).expect("a release");
    assert_eq!(
        heap.table_set(weak, Value::Table(stale), Value::Integer(1)),
        Err(Error::StaleHandle(stale))
    );
    assert_eq!(heap.table_entries(weak), Ok(0));
}

#[test]
fn a_weak_table_may_hold_itself() {
    let mut heap = Heap::with_seed(1);
    make_names(&mut heap);
    let bytes = heap.bytes();
    let weak = weak_table(&mut heap, b"kv");
    heap.table_set(weak, Value::Table(weak), Value::Table(weak))
        .expect("a store");
    assert_eq!(heap.table_entries(weak), Ok(1));
    assert_eq!(heap.table_length(weak), Ok(0));
    heap.release(Value::Table(weak)).expect("a release");
    assert_eq!(heap.bytes(), bytes);
}

#[test]
fn a_rehash_removes_dead_entries_and_releases_their_live_parts() {
    let mut heap = Heap::with_seed(1);
    let weak = weak_table(&mut heap, b"v");
    let values: Vec<Handle> = (0..4).map(|_| table(&mut heap)).collect();
    for (index, &value) in values.iter().enumerate() {
        heap.table_set(
            weak,
            Value::Integer(i64::try_from(index).unwrap()),
            Value::Table(value),
        )
        .expect("a store");
    }
    let names: Vec<Value> = (0..4u8)
        .map(|n| string(&mut heap, &[b'k', b'0' + n]))
        .collect();
    for (&name, &value) in names.iter().zip(&values) {
        heap.table_set(weak, name, Value::Table(value))
            .expect("a store");
    }
    assert_eq!(heap.table_length(weak), Ok(4));
    // Every value goes, and each entry with it.
    for &value in &values {
        heap.release(Value::Table(value)).expect("a release");
    }
    assert_eq!(heap.table_entries(weak), Ok(0));
    assert_eq!(heap.table_length(weak), Ok(0));
    for &name in &names {
        heap.release(name).expect("a release");
    }
    // The dead entries still hold their string keys, until a rehash removes them.
    let Value::String(first) = names[0] else {
        unreachable!("a name is a string");
    };
    assert_eq!(heap.string_bytes(first), Ok(&b"k0"[..]));
    let key = string(&mut heap, b"a new key that rehashes the table");
    heap.table_set(weak, key, Value::Integer(1))
        .expect("a store");
    heap.release(key).expect("a release");
    assert_eq!(heap.table_entries(weak), Ok(1));
    assert_eq!(heap.string_bytes(first), Err(Error::StaleHandle(first)));
}

#[test]
fn changing_a_mode_counts_and_uncounts_the_parts_that_change() {
    let mut heap = Heap::with_seed(1);
    let weak = weak_table(&mut heap, b"k");
    let (dead_key, live_key, value) = (table(&mut heap), table(&mut heap), table(&mut heap));
    let name = string(&mut heap, b"name");
    heap.table_set(weak, Value::Table(dead_key), name)
        .expect("a store");
    heap.table_set(weak, Value::Table(live_key), Value::Table(value))
        .expect("a store");
    heap.release(Value::Table(dead_key)).expect("a release");
    heap.release(name).expect("a release");
    assert_eq!(heap.table_entries(weak), Ok(1));
    // Weak values instead: the live key is counted again, and the value no longer is.
    let values = weak_metatable(&mut heap, b"v");
    heap.set_metatable(Value::Table(weak), Some(values))
        .expect("a metatable");
    heap.release(Value::Table(live_key)).expect("a release");
    assert_eq!(heap.table_entries(weak), Ok(1));
    heap.release(Value::Table(value)).expect("a release");
    assert_eq!(heap.table_entries(weak), Ok(0));
    // No metatable: the table is strong, and counts what it holds.
    let kept = table(&mut heap);
    heap.table_set(weak, Value::Integer(0), Value::Table(kept))
        .expect("a store");
    heap.set_metatable(Value::Table(weak), None)
        .expect("no metatable");
    heap.release(Value::Table(kept)).expect("a release");
    assert_eq!(
        heap.table_get(weak, Value::Integer(0)),
        Ok(Value::Table(kept))
    );
    heap.release(Value::Table(kept)).expect("a release");
    heap.release(Value::Table(values)).expect("a release");
}

#[test]
fn overwriting_and_deleting_weak_entries_gives_back_only_what_was_counted() {
    let mut heap = Heap::with_seed(1);
    make_names(&mut heap);
    let both = weak_table(&mut heap, b"kv");
    let bytes = heap.bytes();
    let (key, first, second) = (table(&mut heap), table(&mut heap), table(&mut heap));
    heap.table_set(both, Value::Table(key), Value::Table(first))
        .expect("a store");
    heap.table_set(both, Value::Table(key), Value::Table(second))
        .expect("a store");
    assert_eq!(
        heap.table_get(both, Value::Table(key)),
        Ok(Value::Table(second))
    );
    heap.release(Value::Table(second)).expect("a release");
    heap.table_set(both, Value::Table(key), Value::Nil)
        .expect("a delete");
    assert_eq!(heap.table_entries(both), Ok(0));
    for object in [key, first, second] {
        heap.release(Value::Table(object)).expect("a release");
        // The table counted none of them, so each went with the test's own reference.
        assert_eq!(heap.table_entries(object), Err(Error::StaleHandle(object)));
    }
    // The table keeps the node of 40 bytes its entry took, as a deleted entry's node stays.
    assert_eq!(heap.bytes(), bytes + 40);
}
