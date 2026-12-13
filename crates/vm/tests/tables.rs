//! Tests of tables through the crate's public API: `#` against the output PUC-Rio Lua 5.5.1
//! recorded for the length conformance script's twin, the order of keys under a seed, functions
//! among them, work units for keys crafted to collide, keys, entries, references, `next`, and
//! errors.

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{Arenas, Error, Handle, Heap, NativeCall, Value, Vm};

/// The bytes a table's object counts.
const TABLE: u64 = 104;
/// The bytes each slot of an array part counts.
const SLOT: u64 = 16;
/// The bytes each node of a hash part counts.
const NODE: u64 = 40;

/// Makes a table with room for `array` and `hash` entries in `heap`, and returns its handle.
fn table(heap: &mut Heap, array: usize, hash: usize) -> Handle {
    match heap.create_table(array, hash) {
        Ok(Value::Table(handle)) => handle,
        other => panic!("`create_table` returned {other:?}"),
    }
}

/// Makes a string with `bytes` in `heap`, and returns it.
fn string(heap: &mut Heap, bytes: &[u8]) -> Value {
    heap.create_string(bytes).expect("a string")
}

/// Sets `key` to `value` in `table`.
fn set(heap: &mut Heap, table: Handle, key: Value, value: Value) {
    heap.table_set(table, key, value).expect("a store");
}

/// Sets the integer `key` to `value` in `table`, `nil` for `None`.
fn set_integer(heap: &mut Heap, table: Handle, key: i64, value: Option<i64>) {
    set(
        heap,
        table,
        Value::Integer(key),
        value.map_or(Value::Nil, Value::Integer),
    );
}

/// Returns the value of `key` in `table`, dropping the reference the caller gets.
fn get(heap: &mut Heap, table: Handle, key: Value) -> Value {
    let value = heap.table_get(table, key).expect("a lookup");
    heap.release(value).expect("a release");
    value
}

/// Returns `#table`.
fn length(heap: &mut Heap, table: Handle) -> i64 {
    heap.table_length(table).expect("a length")
}

/// Returns the keys of `table` in the order `next` visits them, dropping the references the caller
/// gets.
fn keys(heap: &mut Heap, table: Handle) -> Vec<Value> {
    let mut keys = Vec::new();
    let mut key = Value::Nil;
    while let Some((next, value)) = heap.table_next(table, key).expect("an entry") {
        heap.release(next).expect("a release");
        heap.release(value).expect("a release");
        keys.push(next);
        key = next;
    }
    keys
}

/// Builds a table as a constructor does in PUC-Rio Lua 5.5.1: room for its positional and named
/// fields, the named fields set as they come, each to 1, and the positional ones, with the keys
/// 0, 1, 2, and so on, set at the end.
fn construct(heap: &mut Heap, positional: &[Option<i64>], named: &[&str]) -> Handle {
    let table = table(heap, positional.len(), named.len());
    for name in named {
        let key = string(heap, name.as_bytes());
        set(heap, table, key, Value::Integer(1));
        heap.release(key).expect("a release");
    }
    for (key, &value) in (0..).zip(positional) {
        set_integer(heap, table, key, value);
    }
    table
}

/// Returns `#` of a table built by [`construct`], and frees the table.
fn constructed_length(heap: &mut Heap, positional: &[Option<i64>], named: &[&str]) -> i64 {
    let table = construct(heap, positional, named);
    let border = length(heap, table);
    heap.release(Value::Table(table)).expect("a release");
    border
}

/// Joins lengths with tabs, as `print` does.
fn line(lengths: &[i64]) -> String {
    lengths
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join("\t")
}

/// Builds the tables of `tests/conformance/length.lua`, as the script does once M2.14 can run it,
/// and returns the lines it prints.
fn length_script(heap: &mut Heap) -> Vec<String> {
    let mut out = Vec::new();
    let mut lengths = |sets: &[(&[Option<i64>], &[&str])]| {
        line(
            &sets
                .iter()
                .map(|&(positional, named)| constructed_length(heap, positional, named))
                .collect::<Vec<_>>(),
        )
    };
    // Constructors, whose positional fields fill the array part.
    out.push(lengths(&[
        (&[], &[]),
        (&[Some(10)], &[]),
        (&[Some(10), Some(20), Some(30)], &[]),
        (&[None], &[]),
        (&[Some(10), None], &[]),
        (&[None, Some(20)], &[]),
    ]));
    out.push(lengths(&[
        (&[Some(10), None, Some(30)], &[]),
        (&[None, None, Some(30)], &[]),
        (&[Some(10), Some(20), None], &[]),
        (&[None, Some(20), None], &[]),
    ]));
    out.push(lengths(&[
        (&[Some(10), None, Some(30), None, Some(50)], &[]),
        (&[Some(10), Some(20), None, None, Some(50), None], &[]),
        (&[None, Some(20), Some(30), Some(40)], &[]),
    ]));
    out.push(lengths(&[
        (&[None, None, None, None, None, None, None, Some(80)], &[]),
        (&[], &["x"]),
        (&[Some(10), Some(20)], &["x", "y"]),
    ]));

    // A sequence built by assignment, then emptied from its end.
    let t = construct(heap, &[], &[]);
    for i in 0..10 {
        set_integer(heap, t, i, Some(i));
    }
    out.push(length(heap, t).to_string());
    for i in (0..10).rev() {
        set_integer(heap, t, i, None);
        out.push(length(heap, t).to_string());
    }

    // Appends with `a[#a] = v`, then holes in the middle.
    let a = construct(heap, &[], &[]);
    for i in 0..20 {
        let end = length(heap, a);
        set_integer(heap, a, end, Some(i));
    }
    out.push(length(heap, a).to_string());
    set_integer(heap, a, 10, None);
    out.push(length(heap, a).to_string());
    set_integer(heap, a, 19, None);
    out.push(length(heap, a).to_string());
    set_integer(heap, a, 5, None);
    set_integer(heap, a, 18, None);
    out.push(length(heap, a).to_string());
    for i in [17, 16, 15, 14] {
        set_integer(heap, a, i, None);
    }
    out.push(length(heap, a).to_string());

    // Tables whose border is in the hash part.
    let h = construct(heap, &[], &["x", "y", "z"]);
    set_integer(heap, h, 0, Some(10));
    out.push(length(heap, h).to_string());
    set_integer(heap, h, 1, Some(20));
    out.push(length(heap, h).to_string());
    let g = construct(heap, &[Some(10), Some(20)], &["x", "y", "z"]);
    set_integer(heap, g, 2, Some(30));
    out.push(length(heap, g).to_string());
    set_integer(heap, g, 3, Some(40));
    out.push(length(heap, g).to_string());

    // A key past the array part's end, which makes a rehash grow the array part past it.
    let s = construct(heap, &[Some(10), Some(20), None], &[]);
    set_integer(heap, s, 5, Some(60));
    out.push(length(heap, s).to_string());

    // An array part that a rehash finds almost empty and removes.
    let eight: Vec<Option<i64>> = (1..=8).map(Some).collect();
    let w = construct(heap, &eight, &[]);
    for i in 0..7 {
        set_integer(heap, w, i, None);
    }
    set_integer(heap, w, 100, Some(1));
    out.push(length(heap, w).to_string());
    set_integer(heap, w, 0, Some(1));
    out.push(length(heap, w).to_string());

    // Integer keys in the hash part, two of them deleted before more are added.
    let p = construct(heap, &[], &[]);
    for key in [9, 19, 29, 39] {
        set_integer(heap, p, key, Some(1));
    }
    set_integer(heap, p, 19, None);
    set_integer(heap, p, 29, None);
    set_integer(heap, p, 0, Some(1));
    out.push(length(heap, p).to_string());
    set_integer(heap, p, 2, Some(1));
    out.push(length(heap, p).to_string());
    set_integer(heap, p, 3, Some(1));
    set_integer(heap, p, 5, Some(1));
    out.push(length(heap, p).to_string());

    for table in [t, a, h, g, s, w, p] {
        heap.release(Value::Table(table)).expect("a release");
    }
    out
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

#[test]
fn gives_puc_rios_border_for_each_table_of_the_length_conformance_script() {
    let path = crate_folder().join("../../tests/conformance/reference/length.out");
    let recorded = std::fs::read_to_string(path).expect("the recorded output");
    let recorded: Vec<&str> = recorded.lines().collect();
    // The search of the hash part uses random bits, so every seed must give the same lengths: no
    // table in the script has more than one border there.
    for seed in [0, 1, 2, 0x5eed] {
        let mut heap = Heap::with_seed(seed);
        assert_eq!(length_script(&mut heap), recorded, "seed {seed}");
        assert_eq!(heap.bytes(), 0);
    }
}

/// Returns what tells the keys of a table apart across two heaps: a string's bytes, or a table's
/// handle, which two heaps that make the same objects in the same order give alike.
fn describe(heap: &Heap, key: Value) -> String {
    match key {
        Value::String(handle) => {
            String::from_utf8_lossy(heap.string_bytes(handle).expect("a string")).into_owned()
        }
        other => format!("{other:?}"),
    }
}

/// Returns `count` Lua functions that a chunk run in `vm` makes, as counted references the caller
/// owns.
fn lua_functions(vm: &mut Vm, count: usize) -> Vec<Value> {
    let source = format!("return {}", vec!["function() end"; count].join(", "));
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source parses");
    let chunk = vm
        .load(compile(bytes, &lexed, &tree).expect("the source compiles"))
        .expect("the chunk loads");
    let functions = vm.call(chunk, &[]).expect("the chunk runs");
    vm.heap_mut().release(chunk).expect("a release");
    functions
}

/// Does nothing: a native function to use as a key.
fn nothing(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Ok(())
}

/// Returns the bytes a state with `seed` counts once it has made 6 Lua functions and released
/// them.
fn settled(seed: u64) -> u64 {
    let mut vm = Vm::with_seed(seed).expect("a state");
    for function in lua_functions(&mut vm, 6) {
        vm.heap_mut().release(function).expect("a release");
    }
    // A collection frees the list of candidates, whose size depends on what each state dropped.
    vm.heap_mut().collect().expect("a collection");
    vm.heap().bytes()
}

/// Builds a table with strings, tables, Lua functions, native functions, integers, floats, and
/// booleans as keys in a state with `seed`, and returns the keys in the order `next` visits them.
fn order(seed: u64) -> Vec<String> {
    let mut vm = Vm::with_seed(seed).expect("a state");
    let functions = lua_functions(&mut vm, 6);
    let heap = vm.heap_mut();
    let t = table(heap, 0, 0);
    let mut keys = Vec::new();
    for index in 0..24 {
        keys.push(string(heap, format!("key {index}").as_bytes()));
    }
    keys.push(string(heap, &[b'l'; 50]));
    for _ in 0..12 {
        keys.push(Value::Table(table(heap, 0, 0)));
    }
    keys.extend(functions);
    for _ in 0..6 {
        keys.push(heap.create_native(nothing).expect("a native function"));
    }
    keys.extend([
        Value::Integer(-5),
        Value::Integer(1000),
        Value::Float(1.5),
        Value::Boolean(true),
    ]);
    for (value, &key) in (0..).zip(&keys) {
        set(heap, t, key, Value::Integer(value));
        heap.release(key).expect("a release");
    }
    let visited = keys_of(heap, t);
    heap.release(Value::Table(t)).expect("a release");
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), settled(seed));
    visited
}

/// Returns the descriptions of the keys of `table`, in the order `next` visits them.
fn keys_of(heap: &mut Heap, table: Handle) -> Vec<String> {
    keys(heap, table)
        .into_iter()
        .map(|key| describe(heap, key))
        .collect()
}

#[test]
fn two_heaps_with_the_same_seed_visit_a_tables_keys_in_the_same_order() {
    let first = order(7);
    assert_eq!(first.len(), 53);
    assert_eq!(order(7), first);
    // Another seed puts strings, tables, and functions in other nodes.
    assert_ne!(order(8), first);
}

/// Returns `count` short strings whose hashes under `seed` have the low 3 bits 0, so that each has
/// the main position 0 in a hash part of 8 nodes, or when `collide` is false, low bits that differ,
/// so that each has a main position of its own.
fn crafted(seed: u64, count: usize, collide: bool) -> Vec<Vec<u8>> {
    let mut heap = Heap::with_seed(seed);
    let mut chosen: Vec<(Vec<u8>, u64)> = Vec::new();
    for index in 0.. {
        let bytes = format!("crafted {index}").into_bytes();
        let Value::String(handle) = string(&mut heap, &bytes) else {
            panic!("not a string");
        };
        let low = heap.string_hash(handle).expect("a hash") & 7;
        let fits = if collide {
            low == 0
        } else {
            chosen.iter().all(|&(_, other)| other != low)
        };
        if fits {
            chosen.push((bytes, low));
        }
        if chosen.len() == count {
            break;
        }
    }
    chosen.into_iter().map(|(bytes, _)| bytes).collect()
}

/// Sets each of the strings `names` in a new table with 8 nodes in a heap with `seed`, then reads
/// each, and returns the work units each store and each lookup counted.
fn units(seed: u64, names: &[Vec<u8>]) -> (Vec<u64>, Vec<u64>) {
    let mut heap = Heap::with_seed(seed);
    let t = table(&mut heap, 0, 8);
    let keys: Vec<Value> = names.iter().map(|name| string(&mut heap, name)).collect();
    let mut stores = Vec::new();
    for &key in &keys {
        let before = heap.work_units();
        set(&mut heap, t, key, Value::Boolean(true));
        stores.push(heap.work_units() - before);
    }
    let mut lookups = Vec::new();
    for &key in &keys {
        let before = heap.work_units();
        assert_eq!(get(&mut heap, t, key), Value::Boolean(true));
        lookups.push(heap.work_units() - before);
    }
    (stores, lookups)
}

#[test]
fn each_probe_step_past_the_first_counts_one_work_unit_for_keys_crafted_to_collide() {
    let seed = 11;
    // Six keys in one chain from node 0. The k-th store walks the k − 1 links of the chain, then
    // takes the next free node down from the end, which it examines; the first takes its main
    // position. Each new key goes second in the chain, so the first key is found at once and the
    // second last.
    let colliding = crafted(seed, 6, true);
    assert_eq!(
        units(seed, &colliding),
        (vec![0, 1, 2, 3, 4, 5], vec![0, 5, 4, 3, 2, 1])
    );
    // Six keys with a node each probe nothing past their main positions.
    let spread = crafted(seed, 6, false);
    assert_eq!(units(seed, &spread), (vec![0; 6], vec![0; 6]));
}

#[test]
fn a_float_with_an_integer_value_is_the_integers_key() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    set(&mut heap, t, Value::Float(2.0), Value::Integer(20));
    set(&mut heap, t, Value::Float(-0.0), Value::Integer(0));
    assert_eq!(get(&mut heap, t, Value::Integer(2)), Value::Integer(20));
    assert_eq!(get(&mut heap, t, Value::Float(2.0)), Value::Integer(20));
    assert_eq!(get(&mut heap, t, Value::Integer(0)), Value::Integer(0));
    // 2^63 is past every integer, so it stays a float; so do 1.5 and the infinities.
    let huge = 9_223_372_036_854_775_808.0;
    for key in [huge, 1.5, f64::INFINITY, f64::NEG_INFINITY, 5e-324] {
        set(&mut heap, t, Value::Float(key), Value::Boolean(true));
        assert_eq!(get(&mut heap, t, Value::Float(key)), Value::Boolean(true));
    }
    assert_eq!(get(&mut heap, t, Value::Integer(i64::MAX)), Value::Nil);
    let mut keys = keys(&mut heap, t);
    keys.sort_by_key(|key| format!("{key:?}"));
    assert_eq!(
        keys,
        [
            Value::Float(f64::NEG_INFINITY),
            Value::Float(1.5),
            Value::Float(5e-324),
            Value::Float(huge),
            Value::Float(f64::INFINITY),
            Value::Integer(0),
            Value::Integer(2),
        ]
    );
}

#[test]
fn a_nil_or_nan_key_is_an_error_to_set_and_absent_to_get() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    let name = string(&mut heap, b"name");
    assert_eq!(heap.table_set(t, Value::Nil, name), Err(Error::IndexIsNil));
    assert_eq!(
        heap.table_set(t, Value::Nil, Value::Nil),
        Err(Error::IndexIsNil)
    );
    assert_eq!(
        heap.table_set(t, Value::Float(f64::NAN), name),
        Err(Error::IndexIsNan)
    );
    assert_eq!(
        heap.table_set(t, Value::Float(f64::NAN), Value::Nil),
        Err(Error::IndexIsNan)
    );
    assert_eq!(get(&mut heap, t, Value::Nil), Value::Nil);
    assert_eq!(get(&mut heap, t, Value::Float(f64::NAN)), Value::Nil);
    assert_eq!(heap.table_entries(t), Ok(0));
    // The failed stores took no reference to the string.
    heap.release(name).expect("a release");
    heap.release(Value::Table(t)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_table_counts_the_entries_whose_value_isnt_nil() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 2, 0);
    assert_eq!(heap.table_entries(t), Ok(0));
    set_integer(&mut heap, t, 0, Some(1));
    set(&mut heap, t, Value::Boolean(false), Value::Boolean(false));
    set_integer(&mut heap, t, 7, Some(7));
    assert_eq!(heap.table_entries(t), Ok(3));
    // Setting a value again, deleting an entry twice, and deleting an absent key.
    set_integer(&mut heap, t, 0, Some(2));
    set_integer(&mut heap, t, 7, None);
    set_integer(&mut heap, t, 7, None);
    set_integer(&mut heap, t, 9, None);
    assert_eq!(heap.table_entries(t), Ok(2));
    set_integer(&mut heap, t, 0, None);
    set(&mut heap, t, Value::Boolean(false), Value::Nil);
    assert_eq!(heap.table_entries(t), Ok(0));
}

#[test]
fn a_table_holds_a_reference_to_each_key_and_value_until_the_entry_goes() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    let key = string(&mut heap, b"key");
    let value = string(&mut heap, b"value");
    let (Value::String(key_handle), Value::String(value_handle)) = (key, value) else {
        panic!("not strings");
    };
    set(&mut heap, t, key, value);
    heap.release(key).expect("a release");
    heap.release(value).expect("a release");
    // The table's references keep both strings.
    assert_eq!(heap.string_bytes(key_handle), Ok(&b"key"[..]));
    assert_eq!(heap.string_bytes(value_handle), Ok(&b"value"[..]));

    // Deleting the entry drops both.
    let again = string(&mut heap, b"key");
    set(&mut heap, t, again, Value::Nil);
    heap.release(again).expect("a release");
    assert_eq!(
        heap.string_bytes(key_handle),
        Err(Error::StaleHandle(key_handle))
    );
    assert_eq!(
        heap.string_bytes(value_handle),
        Err(Error::StaleHandle(value_handle))
    );
    assert_eq!(heap.table_entries(t), Ok(0));
    heap.release(Value::Table(t)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_deleted_key_set_again_takes_its_reference_again() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    let key = string(&mut heap, b"key");
    set(&mut heap, t, key, Value::Integer(1));
    set(&mut heap, t, key, Value::Nil);
    set(&mut heap, t, key, Value::Integer(2));
    heap.release(key).expect("a release");
    assert_eq!(get(&mut heap, t, key), Value::Integer(2));
    assert_eq!(keys(&mut heap, t), [key]);
    heap.release(Value::Table(t)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn overwriting_a_value_drops_the_old_one() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 1, 0);
    let old = string(&mut heap, b"old");
    let Value::String(old_handle) = old else {
        panic!("not a string");
    };
    set_integer(&mut heap, t, 0, None);
    set(&mut heap, t, Value::Integer(0), old);
    heap.release(old).expect("a release");
    set_integer(&mut heap, t, 0, Some(1));
    assert_eq!(
        heap.string_bytes(old_handle),
        Err(Error::StaleHandle(old_handle))
    );
    assert_eq!(get(&mut heap, t, Value::Integer(0)), Value::Integer(1));
}

#[test]
fn freeing_a_table_frees_what_only_it_held_without_recursion() {
    let mut heap = Heap::with_seed(1);
    // Each table holds the next, 100,000 deep, as a value and as a key.
    let first = table(&mut heap, 0, 0);
    let mut last = first;
    for _ in 0..100_000 {
        let next = table(&mut heap, 0, 0);
        set(&mut heap, last, Value::Integer(0), Value::Table(next));
        set(&mut heap, last, Value::Table(next), Value::Boolean(true));
        heap.release(Value::Table(next)).expect("a release");
        last = next;
    }
    let name = string(&mut heap, b"held by the last table");
    set(&mut heap, last, name, name);
    heap.release(name).expect("a release");
    assert!(heap.bytes() > 0);
    heap.release(Value::Table(first)).expect("a release");
    // Only the list of candidates is left: each table was recorded when its creator's reference
    // went, and the list grew to 131,072 entries of 16 bytes (ADR-0049). A collection frees it.
    assert_eq!(heap.bytes(), 131_072 * 16);
    assert_eq!(heap.table_entries(last), Err(Error::StaleHandle(last)));
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_table_that_holds_itself_stays_until_a_loop_collection() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    set(&mut heap, t, Value::Table(t), Value::Table(t));
    heap.release(Value::Table(t)).expect("a release");
    // Counting alone keeps the table alive; only a loop collection frees it.
    assert_eq!(heap.table_entries(t), Ok(1));
    assert_eq!(get(&mut heap, t, Value::Table(t)), Value::Table(t));
    heap.collect().expect("a collection");
    assert_eq!(heap.table_entries(t), Err(Error::StaleHandle(t)));
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn next_visits_every_entry_once_while_the_loop_deletes_them() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 4, 0);
    for key in [0, 1, 3, 10, 20, -1] {
        set_integer(&mut heap, t, key, Some(key));
    }
    let name = string(&mut heap, b"name");
    set(&mut heap, t, name, Value::Boolean(true));
    heap.release(name).expect("a release");
    let mut visited = Vec::new();
    let mut key = Value::Nil;
    while let Some((next, value)) = heap.table_next(t, key).expect("an entry") {
        // Delete the entry, then go on from its key.
        heap.table_set(t, next, Value::Nil).expect("a deletion");
        visited.push(describe(&heap, next));
        heap.release(value).expect("a release");
        if key != Value::Nil {
            heap.release(key).expect("a release");
        }
        key = next;
    }
    heap.release(key).expect("a release");
    // The array part comes first, in order.
    assert_eq!(visited[..3], ["Integer(0)", "Integer(1)", "Integer(3)"]);
    visited.sort();
    assert_eq!(
        visited,
        [
            "Integer(-1)",
            "Integer(0)",
            "Integer(1)",
            "Integer(10)",
            "Integer(20)",
            "Integer(3)",
            "name"
        ]
    );
    assert_eq!(heap.table_entries(t), Ok(0));
    heap.release(Value::Table(t)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn next_rejects_a_key_the_table_doesnt_hold() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 2, 0);
    assert_eq!(heap.table_next(t, Value::Nil), Ok(None));
    set_integer(&mut heap, t, 0, Some(10));
    assert_eq!(
        heap.table_next(t, Value::Integer(5)),
        Err(Error::InvalidKeyToNext)
    );
    // A float doesn't name the integer's entry in `next`, as in PUC-Rio.
    assert_eq!(
        heap.table_next(t, Value::Float(0.0)),
        Err(Error::InvalidKeyToNext)
    );
    assert_eq!(
        heap.table_next(t, Value::Float(1.0)),
        Err(Error::InvalidKeyToNext)
    );
    let absent = string(&mut heap, b"absent");
    assert_eq!(heap.table_next(t, absent), Err(Error::InvalidKeyToNext));
    assert_eq!(
        heap.table_next(t, Value::Integer(0)),
        Ok(None),
        "the slot after 0 is empty"
    );
}

#[test]
fn long_strings_with_the_same_bytes_are_one_key() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 0);
    let first = string(&mut heap, &[b'x'; 41]);
    let second = string(&mut heap, &[b'x'; 41]);
    assert_ne!(first, second);
    set(&mut heap, t, first, Value::Integer(1));
    assert_eq!(get(&mut heap, t, second), Value::Integer(1));
    set(&mut heap, t, second, Value::Integer(2));
    assert_eq!(keys(&mut heap, t), [first]);
    // Deleting the entry through the second string drops the first, the key the table held.
    set(&mut heap, t, second, Value::Nil);
    heap.release(first).expect("a release");
    let Value::String(first_handle) = first else {
        panic!("not a string");
    };
    assert_eq!(
        heap.string_bytes(first_handle),
        Err(Error::StaleHandle(first_handle))
    );
    // A long string with the bytes of a deleted key's makes a new entry.
    set(&mut heap, t, second, Value::Integer(3));
    assert_eq!(keys(&mut heap, t), [second]);
    assert_eq!(heap.table_entries(t), Ok(1));
}

#[test]
fn a_long_string_doesnt_match_a_deleted_key_with_its_bytes() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 0, 1);
    let first = string(&mut heap, &[b'y'; 41]);
    let second = string(&mut heap, &[b'y'; 41]);
    set(&mut heap, t, first, Value::Integer(1));
    set(&mut heap, t, first, Value::Nil);
    // The deleted entry's node keeps `first`, which no longer counts as held: `second` passes it
    // by and takes the node, as a new key.
    assert_eq!(get(&mut heap, t, second), Value::Nil);
    set(&mut heap, t, second, Value::Integer(2));
    assert_eq!(keys(&mut heap, t), [second]);
}

#[test]
fn a_stale_table_key_or_value_returns_the_internal_error_and_changes_nothing() {
    let mut heap = Heap::with_seed(1);
    let gone = table(&mut heap, 0, 0);
    heap.release(Value::Table(gone)).expect("a release");
    let stale = Err(Error::StaleHandle(gone));
    assert_eq!(
        heap.table_get(gone, Value::Integer(0)),
        stale.clone().map(|()| Value::Nil)
    );
    assert_eq!(heap.table_set(gone, Value::Integer(0), Value::Nil), stale);
    assert_eq!(heap.table_length(gone), stale.clone().map(|()| 0));
    assert_eq!(
        heap.table_next(gone, Value::Nil),
        stale.clone().map(|()| None)
    );
    assert_eq!(heap.table_entries(gone), stale.clone().map(|()| 0));

    let t = table(&mut heap, 0, 0);
    let name = string(&mut heap, b"name");
    // A stale table as a key or a value: nothing is stored, and the key's count is as it was.
    assert_eq!(heap.table_set(t, Value::Table(gone), name), stale);
    assert_eq!(heap.table_set(t, name, Value::Table(gone)), stale);
    assert_eq!(heap.table_entries(t), Ok(0));
    // A stale table as a key is in no table.
    assert_eq!(get(&mut heap, t, Value::Table(gone)), Value::Nil);
    heap.release(name).expect("a release");
    heap.release(Value::Table(t)).expect("a release");
    assert_eq!(heap.bytes(), 0);

    // Storing into a stale table drops the references taken for the key and the value.
    let key = string(&mut heap, b"key");
    assert_eq!(heap.table_set(gone, key, key), stale);
    heap.release(key).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn freeing_a_table_that_holds_a_stale_reference_still_drops_the_others() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 2, 0);
    let (lost, kept) = (string(&mut heap, b"lost"), string(&mut heap, b"kept"));
    set(&mut heap, t, Value::Integer(0), lost);
    set(&mut heap, t, Value::Integer(1), kept);
    heap.release(kept).expect("a release");
    // A bug drops the table's reference to `lost` behind its back.
    heap.release(lost).expect("a release");
    heap.release(lost).expect("a release");
    let Value::String(lost_handle) = lost else {
        panic!("not a string");
    };
    assert_eq!(
        heap.release(Value::Table(t)),
        Err(Error::StaleHandle(lost_handle))
    );
    // `kept` waits on its dying list, and the next pass frees it.
    assert_eq!(heap.free_dying(), Ok(true));
    assert_eq!(heap.free_dying(), Ok(false));
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_table_counts_its_object_its_slots_and_its_nodes() {
    let mut heap = Heap::with_seed(1);
    let t = table(&mut heap, 3, 3);
    // 3 keys need 4 nodes.
    assert_eq!(heap.bytes(), TABLE + 3 * SLOT + 4 * NODE);
    let empty = table(&mut heap, 0, 0);
    assert_eq!(heap.bytes(), 2 * TABLE + 3 * SLOT + 4 * NODE);
    // A rehash sizes the parts again: 0 to 4 make an array part of 4.
    for key in 0..5 {
        set_integer(&mut heap, empty, key, Some(key));
    }
    assert_eq!(heap.bytes(), 2 * TABLE + 3 * SLOT + 4 * NODE + 8 * SLOT);
    heap.release(Value::Table(t)).expect("a release");
    heap.release(Value::Table(empty)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_table_too_large_overflows() {
    let mut heap = Heap::with_seed(1);
    assert_eq!(
        heap.create_table((1 << 31) + 1, 0),
        Err(Error::TableOverflow)
    );
    assert_eq!(
        heap.create_table(0, (1 << 30) + 1),
        Err(Error::TableOverflow)
    );
    assert_eq!(heap.bytes(), 0);
}
