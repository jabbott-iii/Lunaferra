//! The debug interface where a host's native function reaches what the `debug` library never
//! passes it (ADR-0072): a thread or a value that was freed, a level past the last, the host's
//! level, a value that isn't a function, and a function whose debug information names no upvalue.
//! The `debug` library in `lunaferra-stdlib` is built on this interface, and its tests cover the
//! rest.

use lunaferra_bytecode::{Instruction, Prototype, UpvalueDesc};
use lunaferra_vm::{Arenas, Error, Handle, HookSpec, NativeCall, NativeFunction, Value, Vm};

/// Calls the native function `native` with `arguments` in a new state, and returns its results,
/// or the kind of its error.
fn run(native: NativeFunction, arguments: &[Value]) -> Result<Vec<Value>, Error> {
    let mut vm = Vm::with_seed(0).expect("a state");
    let function = vm
        .heap_mut()
        .create_native(native)
        .expect("a native function");
    vm.call(function, arguments)
        .map_err(|error| error.kind().clone())
}

/// Makes a coroutine of the running native function and frees it, and returns its handle, which
/// names no live thread then.
fn freed_thread(call: &mut NativeCall<'_>) -> Result<Handle, Error> {
    let callee = call.callee();
    let thread = call.heap().create_thread(callee)?;
    call.heap().release(thread)?;
    match thread {
        Value::Thread(handle) => Ok(handle),
        _ => Err(Error::InvalidCode),
    }
}

/// Makes a table and frees it, and returns it and its handle, which names no live object then.
fn freed_table(call: &mut NativeCall<'_>) -> Result<(Value, Handle), Error> {
    let table = call.heap().create_table(0, 0)?;
    call.heap().release(table)?;
    match table {
        Value::Table(handle) => Ok((table, handle)),
        _ => Err(Error::InvalidCode),
    }
}

/// Returns `true` as the call's result when `result` is the error of the handle `handle`, which
/// names no live object, and `result` as the call's error otherwise.
fn stale(
    call: &mut NativeCall<'_>,
    result: Result<(), Error>,
    handle: Handle,
) -> Result<(), Error> {
    match result {
        Err(Error::StaleHandle(stale)) if stale == handle => call.push(Value::Boolean(true)),
        other => other,
    }
}

/// Returns the number of levels of the running thread, and whether there are none.
fn count_levels(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let levels = call.stack_levels(None)?;
    call.push(Value::Integer(i64::try_from(levels.len()).unwrap_or(-1)))?;
    call.push(Value::Boolean(levels.is_empty()))
}

#[test]
fn a_native_function_the_host_calls_is_a_level_above_the_hosts() {
    assert_eq!(
        run(count_levels, &[]),
        Ok(vec![Value::Integer(2), Value::Boolean(false)])
    );
}

/// Reads the levels of a coroutine that was freed.
fn levels_of_a_freed_thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let thread = freed_thread(call)?;
    let result = call.stack_levels(Some(thread)).map(drop);
    stale(call, result, thread)
}

/// Reads the hook of a coroutine that was freed.
fn hook_of_a_freed_thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let thread = freed_thread(call)?;
    let result = call.hook(Some(thread)).map(drop);
    stale(call, result, thread)
}

/// Sets the hook of a coroutine that was freed to this function, on each call.
fn set_hook_of_a_freed_thread(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let thread = freed_thread(call)?;
    let hook = HookSpec {
        function: call.callee(),
        on_call: true,
        ..HookSpec::default()
    };
    let result = call.set_hook(Some(thread), hook);
    stale(call, result, thread)
}

#[test]
fn a_thread_that_was_freed_has_no_levels_and_no_hook() {
    for native in [
        levels_of_a_freed_thread,
        hook_of_a_freed_thread,
        set_hook_of_a_freed_thread,
    ] {
        assert_eq!(run(native, &[]), Ok(vec![Value::Boolean(true)]));
    }
}

/// Sets the running thread's hook to a table that was freed.
fn set_a_freed_hook(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (table, handle) = freed_table(call)?;
    let hook = HookSpec {
        function: table,
        on_call: true,
        ..HookSpec::default()
    };
    let result = call.set_hook(None, hook);
    stale(call, result, handle)
}

/// Sets local 0 of level 0, its first argument, to a table that was freed.
fn set_a_freed_local(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let levels = call.stack_levels(None)?;
    let (table, handle) = freed_table(call)?;
    let result = call.set_local(&levels, 0, 0, table).map(drop);
    stale(call, result, handle)
}

#[test]
fn a_hook_or_a_local_set_to_a_value_that_was_freed_is_refused() {
    assert_eq!(run(set_a_freed_hook, &[]), Ok(vec![Value::Boolean(true)]));
    assert_eq!(
        run(set_a_freed_local, &[Value::Integer(1)]),
        Ok(vec![Value::Boolean(true)])
    );
}

/// Returns whether level 0, past the last level, and the host's level have local 0 and local -1;
/// whether setting local 0 past the last level and at the host's sets it; and whether the level
/// past the last has information.
fn locals_of_each_level(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let levels = call.stack_levels(None)?;
    let (host, past) = (levels.len() - 1, levels.len());
    let mut found = Vec::new();
    for level in [0, past, host] {
        for n in [0, -1] {
            found.push(call.local(&levels, level, n));
        }
    }
    let set = [
        call.set_local(&levels, past, 0, Value::Nil)?,
        call.set_local(&levels, host, 0, Value::Nil)?,
    ];
    let info = call.level_info(&levels, past);
    for local in found {
        call.push(Value::Boolean(local.is_some()))?;
    }
    for name in set {
        call.push(Value::Boolean(name.is_some()))?;
    }
    call.push(Value::Boolean(info.is_some()))
}

#[test]
fn a_native_functions_level_has_its_arguments_and_no_other_level_has_locals() {
    // Level 0, the native function, has its argument as local 0 and no extra arguments; the
    // level past the last and the host's level have no locals.
    let mut expected = vec![Value::Boolean(true)];
    expected.extend([Value::Boolean(false); 8]);
    assert_eq!(
        run(locals_of_each_level, &[Value::Integer(7)]),
        Ok(expected)
    );
}

/// Returns the name and the value of local 0 of level 0, the native function's first argument.
fn first_argument(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let levels = call.stack_levels(None)?;
    let (name, value) = call.local(&levels, 0, 0).ok_or(Error::InvalidCode)?;
    let name = call.heap().create_string(name.as_bytes())?;
    call.push(name)?;
    call.push(value)
}

#[test]
fn a_native_functions_argument_is_a_c_temporary() {
    let mut vm = Vm::with_seed(0).expect("a state");
    let function = vm
        .heap_mut()
        .create_native(first_argument)
        .expect("a native function");
    let results = vm.call(function, &[Value::Integer(7)]).expect("the call");
    let [Value::String(name), value] = results[..] else {
        panic!("a name and a value: {results:?}");
    };
    assert_eq!(vm.heap().string_bytes(name), Ok(&b"(C temporary)"[..]));
    assert_eq!(value, Value::Integer(7));
}

/// Returns whether an integer has upvalue 0, and whether setting it sets it.
fn upvalues_of_an_integer(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let found = call.function_upvalue(Value::Integer(1), 0);
    let set = call.set_function_upvalue(Value::Integer(1), 0, Value::Nil)?;
    call.push(Value::Boolean(found.is_some()))?;
    call.push(Value::Boolean(set.is_some()))
}

#[test]
fn a_value_that_isnt_a_function_has_no_upvalues() {
    assert_eq!(
        run(upvalues_of_an_integer, &[]),
        Ok(vec![Value::Boolean(false), Value::Boolean(false)])
    );
}

/// Sets upvalue 0 of its first argument to 5, and returns the name that getting the upvalue gives,
/// the one setting it gives, and the value it then holds.
fn rename_upvalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let function = call.arguments().first().copied().unwrap_or(Value::Nil);
    let (got, _) = call
        .function_upvalue(function, 0)
        .ok_or(Error::InvalidCode)?;
    let set = call
        .set_function_upvalue(function, 0, Value::Integer(5))?
        .ok_or(Error::InvalidCode)?;
    let (_, value) = call
        .function_upvalue(function, 0)
        .ok_or(Error::InvalidCode)?;
    for name in [got, set] {
        let name = call.heap().create_string(name.as_bytes())?;
        call.push(name)?;
    }
    call.push(value)
}

#[test]
fn an_upvalue_the_debug_information_doesnt_name_has_no_name() {
    let mut vm = Vm::with_seed(0).expect("a state");
    let mut prototype = Prototype::default();
    prototype.code = vec![Instruction::Return0.encode()];
    prototype.upvalues = vec![UpvalueDesc::Upvalue(0)];
    prototype.max_registers = 1;
    let function = vm.load(prototype).expect("the prototype loads");
    let rename = vm
        .heap_mut()
        .create_native(rename_upvalue)
        .expect("a native function");
    let results = vm.call(rename, &[function]).expect("the call");
    let [Value::String(got), Value::String(set), value] = results[..] else {
        panic!("two names and a value: {results:?}");
    };
    assert_eq!(vm.heap().string_bytes(got), Ok(&b"(no name)"[..]));
    assert_eq!(vm.heap().string_bytes(set), Ok(&b"(no name)"[..]));
    assert_eq!(value, Value::Integer(5));
}

#[test]
fn the_heap_gives_no_information_of_a_value_that_isnt_a_live_function() {
    let mut vm = Vm::with_seed(0).expect("a state");
    let function = vm
        .load_text(b"local a = 1 return a", b"=f", None)
        .expect("the chunk compiles");
    let other = vm
        .load_text(b"return 2", b"=g", None)
        .expect("the chunk compiles");
    vm.heap_mut().release(function).expect("a release");
    let heap = vm.heap_mut();
    for value in [Value::Integer(1), function] {
        assert_eq!(heap.function_info(value), None, "{value:?}");
        assert_eq!(heap.active_lines(value), None, "{value:?}");
        assert_eq!(heap.parameter_name(value, 0), None, "{value:?}");
        assert_eq!(heap.function_source(value), b"=[C]", "{value:?}");
    }
    assert_eq!(heap.upvalue_id(Value::Integer(1), 0), Ok(None));
    assert_eq!(
        heap.join_upvalues(Value::Integer(1), 0, other, 0),
        Ok(false)
    );
    assert_eq!(
        heap.join_upvalues(other, 0, Value::Integer(1), 0),
        Ok(false)
    );
    assert_eq!(heap.join_upvalues(other, 5, other, 0), Ok(false));
    assert_eq!(heap.join_upvalues(other, 0, other, 5), Ok(false));
}
