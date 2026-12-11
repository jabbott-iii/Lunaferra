//! Native functions with upvalues (ADR-0060): Lua values that a native function keeps between its
//! calls, as a C closure of PUC-Rio Lua 5.5.1 keeps its upvalues, which the heap counts and releases
//! and the loop collector follows; and the work units and memory room that a native function asks
//! for before work it can't count as it goes.

use lunaferra_vm::{Arenas, Error, Heap, Limits, NativeCall, Value, Vm};

/// Returns its upvalue 0, an integer, plus one, and keeps the sum there.
fn counter(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let next = match call.upvalue(0) {
        Some(Value::Integer(n)) => n + 1,
        _ => 0,
    };
    call.set_upvalue(0, Value::Integer(next))?;
    call.push(Value::Integer(next))
}

/// Returns what setting its upvalues 0 to 2 to `true` reports, then upvalues 0 to 2 as `nil`
/// where it has none.
fn probe(call: &mut NativeCall<'_>) -> Result<(), Error> {
    for n in 0..3 {
        let set = call.set_upvalue(n, Value::Boolean(true))?;
        call.push(Value::Boolean(set))?;
    }
    for n in 0..3 {
        call.push(call.upvalue(n).unwrap_or(Value::Nil))?;
    }
    Ok(())
}

/// Returns the handle of the native function `value`.
fn native(value: Value) -> lunaferra_vm::Handle {
    match value {
        Value::Native(handle) => handle,
        other => panic!("not a native function: {other:?}"),
    }
}

#[test]
fn a_native_function_keeps_its_upvalues_between_calls() {
    let mut vm = Vm::with_seed(1).expect("a state");
    let function = vm
        .heap_mut()
        .create_native_with_upvalues(counter, &[Value::Nil])
        .expect("a native function");
    assert_eq!(vm.call(function, &[]), Ok(vec![Value::Integer(0)]));
    assert_eq!(vm.call(function, &[]), Ok(vec![Value::Integer(1)]));
    assert_eq!(
        vm.heap().native_upvalue(native(function), 0),
        Ok(Some(Value::Integer(1)))
    );
}

#[test]
fn an_upvalue_past_the_last_reads_as_none_and_is_never_set() {
    let mut vm = Vm::with_seed(1).expect("a state");
    let with_two = vm
        .heap_mut()
        .create_native_with_upvalues(probe, &[Value::Nil; 2])
        .expect("a native function");
    let true_ = Value::Boolean(true);
    assert_eq!(
        vm.call(with_two, &[]),
        Ok(vec![
            true_,
            true_,
            Value::Boolean(false),
            true_,
            true_,
            Value::Nil
        ])
    );
    let handle = native(with_two);
    assert_eq!(vm.heap().native_upvalue(handle, 2), Ok(None));
    assert_eq!(
        vm.heap_mut()
            .set_native_upvalue(handle, 2, Value::Integer(1)),
        Ok(false)
    );
    let without = vm
        .heap_mut()
        .create_native(probe)
        .expect("a native function");
    let false_ = Value::Boolean(false);
    assert_eq!(
        vm.call(without, &[]),
        Ok(vec![
            false_,
            false_,
            false_,
            Value::Nil,
            Value::Nil,
            Value::Nil
        ])
    );
    assert_eq!(vm.heap().native_upvalue(native(without), 0), Ok(None));
}

#[test]
fn a_native_function_counts_16_bytes_an_upvalue_and_releases_them_when_freed() {
    let mut heap = Heap::with_seed(1);
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Nil; 3])
        .expect("a native function");
    assert_eq!(heap.bytes(), 24 + 3 * 16);
    assert_eq!(
        heap.native_upvalue(native(function), 0),
        Ok(Some(Value::Nil))
    );
    let text = heap
        .create_string(b"held by the function")
        .expect("a string");
    let with_text = heap.bytes();
    assert_eq!(heap.set_native_upvalue(native(function), 1, text), Ok(true));
    heap.release(text).expect("the string is released");
    assert_eq!(heap.bytes(), with_text, "the function keeps the string");
    // Setting the upvalue again releases the string it held.
    assert_eq!(
        heap.set_native_upvalue(native(function), 1, Value::Integer(7)),
        Ok(true)
    );
    assert_eq!(heap.bytes(), 24 + 3 * 16);
    let table = heap.create_table(0, 0).expect("a table");
    heap.set_native_upvalue(native(function), 2, table)
        .expect("the table is set");
    heap.release(table).expect("the table is released");
    heap.release(function).expect("the function is released");
    // Releasing the table while the function held it made it a candidate of the loop collector,
    // whose list keeps 4 entries of 16 bytes until the next collection.
    assert_eq!(heap.bytes(), 64, "freeing the function freed the table");
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn the_loop_collector_frees_a_native_function_and_a_table_that_hold_each_other() {
    let mut heap = Heap::with_seed(1);
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Nil])
        .expect("a native function");
    let table = heap.create_table(0, 1).expect("a table");
    heap.set_native_upvalue(native(function), 0, table)
        .expect("the table is set");
    let key = heap.create_string(b"f").expect("a key");
    if let Value::Table(handle) = table {
        heap.table_set(handle, key, function)
            .expect("the function is set");
    }
    heap.release(key).expect("the key is released");
    heap.release(function).expect("the function is released");
    heap.release(table).expect("the table is released");
    assert!(heap.bytes() > 0, "the loop keeps both alive");
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_native_function_that_reaches_live_objects_keeps_them_through_a_collection() {
    let mut heap = Heap::with_seed(1);
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Nil])
        .expect("a native function");
    let table = heap.create_table(0, 0).expect("a table");
    heap.set_native_upvalue(native(function), 0, table)
        .expect("the table is set");
    heap.release(table).expect("the table is released");
    heap.collect().expect("a collection");
    assert!(matches!(
        heap.native_upvalue(native(function), 0),
        Ok(Some(Value::Table(_)))
    ));
}

#[test]
fn a_native_function_starts_with_the_values_it_is_made_with_and_counts_its_own_references() {
    let mut heap = Heap::with_seed(1);
    let text = heap
        .create_string(b"held by the function")
        .expect("a string");
    let with_text = heap.bytes();
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Integer(7), text])
        .expect("a native function");
    assert_eq!(
        heap.native_upvalue(native(function), 0),
        Ok(Some(Value::Integer(7)))
    );
    assert_eq!(heap.native_upvalue(native(function), 1), Ok(Some(text)));
    heap.release(text).expect("the string is released");
    assert_eq!(
        heap.bytes(),
        with_text + 24 + 2 * 16,
        "the function keeps the string"
    );
    heap.release(function).expect("the function is freed");
    assert_eq!(heap.bytes(), 0, "freeing the function freed the string");
}

#[test]
fn a_stale_value_makes_no_native_function_and_leaves_every_count_as_it_was() {
    let mut heap = Heap::with_seed(1);
    let table = heap.create_table(0, 0).expect("a table");
    let gone = heap.create_table(0, 0).expect("a table");
    heap.release(gone).expect("the table is freed");
    let Value::Table(stale) = gone else {
        panic!("not a table: {gone:?}")
    };
    assert_eq!(
        heap.create_native_with_upvalues(counter, &[table, gone]),
        Err(Error::StaleHandle(stale))
    );
    // A reference the function kept would keep the table through the collection.
    heap.release(table).expect("the table is released");
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_stale_native_function_or_value_is_an_error_that_changes_nothing() {
    let mut heap = Heap::with_seed(1);
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Nil])
        .expect("a native function");
    let gone = heap.create_table(0, 0).expect("a table");
    heap.release(gone).expect("the table is freed");
    let Value::Table(stale) = gone else {
        panic!("not a table: {gone:?}")
    };
    assert_eq!(
        heap.set_native_upvalue(native(function), 0, gone),
        Err(Error::StaleHandle(stale))
    );
    assert_eq!(
        heap.native_upvalue(native(function), 0),
        Ok(Some(Value::Nil))
    );
    heap.release(function).expect("the function is freed");
    assert_eq!(
        heap.native_upvalue(native(function), 0),
        Err(Error::StaleHandle(native(function)))
    );
    assert_eq!(
        heap.set_native_upvalue(native(function), 0, Value::Nil),
        Err(Error::StaleHandle(native(function)))
    );
}

#[test]
fn a_native_function_with_upvalues_stops_at_the_memory_limit() {
    let mut heap = Heap::with_seed(1);
    heap.set_limits(Limits::default().memory(24 + 2 * 16 - 1));
    assert_eq!(
        heap.create_native_with_upvalues(counter, &[Value::Nil; 2]),
        Err(Error::MemoryLimit { limit: 55 })
    );
    assert_eq!(heap.bytes(), 0);
    heap.set_limits(Limits::default().memory(24 + 2 * 16));
    let function = heap
        .create_native_with_upvalues(counter, &[Value::Nil; 2])
        .expect("a native function");
    assert_eq!(heap.bytes(), 56);
    heap.release(function).expect("the function is freed");
}

#[test]
fn work_left_counts_down_from_the_instruction_limit_and_spend_stops_at_it() {
    let mut heap = Heap::with_seed(1);
    // A new heap starts with the default limit of 1,000,000,000 (ADR-0030).
    assert_eq!(heap.work_left(), Some(1_000_000_000));
    heap.set_limits(Limits::none());
    assert_eq!(heap.work_left(), None);
    assert_eq!(heap.spend(usize::MAX), Ok(()), "no limit refuses nothing");
    let mut heap = Heap::with_seed(1);
    heap.set_limits(Limits::default().instructions(10));
    assert_eq!(heap.work_left(), Some(10));
    assert_eq!(heap.spend(4), Ok(()));
    assert_eq!(heap.work_left(), Some(6));
    assert_eq!(heap.spend(7), Err(Error::InstructionLimit { limit: 10 }));
    assert_eq!(heap.work_left(), Some(6), "a refused spend counts nothing");
    assert_eq!(heap.spend(6), Ok(()));
    assert_eq!(heap.work_left(), Some(0));
    assert_eq!(heap.work_units(), 10);
}

#[test]
fn make_room_collects_once_before_it_refuses_and_counts_nothing() {
    let mut heap = Heap::with_seed(1);
    heap.set_limits(Limits::default().memory(1000));
    // A table that holds itself is garbage only the loop collector frees.
    let table = heap.create_table(0, 1).expect("a table");
    let key = heap.create_string(b"self").expect("a key");
    if let Value::Table(handle) = table {
        heap.table_set(handle, key, table)
            .expect("the table holds itself");
    }
    heap.release(key).expect("the key is released");
    heap.release(table).expect("the table is released");
    let held = heap.bytes();
    assert!(held > 0);
    assert_eq!(heap.make_room(1000 - held), Ok(()));
    assert_eq!(
        heap.bytes(),
        held,
        "room within the limit runs no collection"
    );
    assert_eq!(heap.make_room(1000 - held + 1), Ok(()));
    assert_eq!(heap.bytes(), 0, "the collection freed the loop");
    assert_eq!(
        heap.make_room(1001),
        Err(Error::MemoryLimit { limit: 1000 })
    );
}
