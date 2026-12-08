//! Tests of the values a host holds through the public API: handles to tables, functions, lists,
//! tuples, sets, and threads, what keeps their objects alive, `Lua::collect`, the globals and the
//! registry, the options of the loop collector, and the errors for a handle used after its state
//! is dropped or with another state (ADR-0034).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use lunaferra::{
    Collectable, Error, FromLua, Function, Gc, IntoLua, List, Lua, Options, Set, Table, Thread,
    Tuple, Value,
};

/// Returns a state with seed 0.
fn state() -> Lua {
    Lua::new(Options::default().hash_seed(0)).expect("a state")
}

/// Returns a state with seed 0 and a list that its output sink fills.
fn printing() -> (Lua, Rc<RefCell<Vec<u8>>>) {
    let mut lua = state();
    let printed: Rc<RefCell<Vec<u8>>> = Rc::default();
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
    (lua, printed)
}

/// Returns what `source` gives in `lua`, converted into `T`.
fn eval<T: FromLua>(lua: &mut Lua, source: &str) -> T {
    lua.load(source).eval().expect("the chunk runs")
}

/// One handle of each type, of the state `lua`, in the order of [`Value`]'s variants.
fn one_of_each(lua: &mut Lua) -> [Value; 6] {
    let function: Function = eval(lua, "return function() end");
    let thread = lua.create_thread(&function).expect("a thread");
    [
        eval(lua, "return {}"),
        Value::Function(function),
        eval(lua, "return [1]"),
        eval(lua, "return (1,)"),
        eval(lua, "return set([1])"),
        Value::Thread(thread),
    ]
}

#[test]
fn collect_frees_a_loop_the_host_dropped_and_never_a_held_value() {
    let mut lua = state();
    let source = "local t = {} t.self = t return t";
    let dropped: Table = eval(&mut lua, source);
    let held: Table = eval(&mut lua, source);
    lua.record_collections();
    drop(dropped);
    assert_eq!(lua.collect(), Ok(()));
    assert_eq!(lua.collections().len(), 1);
    assert!(
        matches!(lua.collections()[0].freed[..], [Collectable::Table(_)]),
        "{}",
        lua.collections()[0]
    );
    // The held table and its loop are whole, and a second collection frees nothing.
    assert_eq!(lua.collect(), Ok(()));
    assert_eq!(lua.collections()[1].freed, []);
    let field: Table = held.raw_get(&mut lua, "self").expect("the field");
    assert_eq!(field, held);
}

#[test]
fn a_held_value_is_never_finalized_and_a_dropped_one_is_at_the_next_operation() {
    let (mut lua, printed) = printing();
    let table: Table = eval(
        &mut lua,
        "return setmetatable({}, {__gc = function() print('finalized') end})",
    );
    assert_eq!(lua.collect(), Ok(()));
    assert_eq!(*printed.borrow(), b"");
    let copy = table.clone();
    drop(table);
    assert_eq!(lua.collect(), Ok(()));
    assert_eq!(*printed.borrow(), b"");
    // Dropping the last handle queues the table, which the state's next operation releases.
    drop(copy);
    assert_eq!(*printed.borrow(), b"");
    assert_eq!(lua.load("print('next')").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"finalized\nnext\n");
}

#[test]
fn a_dropped_handle_s_value_is_released_by_any_operation() {
    let (mut lua, printed) = printing();
    let source = "return setmetatable({}, {__gc = function() print('finalized') end})";
    let table: Table = eval(&mut lua, source);
    drop(table);
    assert!(lua.create_table().is_ok());
    assert_eq!(lua.collect(), Ok(()));
    assert_eq!(*printed.borrow(), b"finalized\n");
}

#[test]
fn each_handle_names_its_type_and_converts_from_and_into_its_value() {
    let mut lua = state();
    let values = one_of_each(&mut lua);
    let names = values.clone().map(|value| value.type_name());
    assert_eq!(
        names,
        ["table", "function", "list", "tuple", "set", "thread"]
    );
    let [table, function, list, tuple, set, thread] = values.clone();
    let back = [
        Table::from_lua(table, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
        Function::from_lua(function, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
        List::from_lua(list, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
        Tuple::from_lua(tuple, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
        Set::from_lua(set, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
        Thread::from_lua(thread, &mut lua).and_then(|handle| handle.into_lua(&mut lua)),
    ];
    assert_eq!(back, values.map(Ok));
}

#[test]
fn a_handle_type_refuses_every_other_value() {
    let mut lua = state();
    let refused = [
        Table::from_lua(Value::Nil, &mut lua).map(drop),
        Function::from_lua(Value::Integer(1), &mut lua).map(drop),
        List::from_lua(Value::Boolean(true), &mut lua).map(drop),
        Tuple::from_lua(Value::Float(0.5), &mut lua).map(drop),
        Set::from_lua(Value::String(b"s".to_vec()), &mut lua).map(drop),
        Thread::from_lua(
            lua.create_table().map(Value::Table).expect("a table"),
            &mut lua,
        )
        .map(drop),
    ];
    assert_eq!(
        refused,
        [
            ("nil", "Table"),
            ("number", "Function"),
            ("boolean", "List"),
            ("number", "Tuple"),
            ("string", "Set"),
            ("table", "Thread"),
        ]
        .map(|(from, to)| Err(Error::FromLua { from, to }))
    );
}

#[test]
fn handles_are_equal_when_they_name_the_same_object_of_the_same_state() {
    let mut lua = state();
    let a = lua.create_table().expect("a table");
    let b = lua.create_table().expect("a table");
    assert_eq!(a.clone(), a);
    assert_ne!(a, b);
    assert_eq!(lua.globals(), lua.globals());
    // Two states with the same seed make their first tables in the same slot, but the handles
    // still differ.
    let mut other = state();
    let first: Table = eval(&mut lua, "return {}");
    let other_first: Table = eval(&mut other, "return {}");
    assert_ne!(first, other_first);
}

#[test]
fn using_a_handle_after_its_state_is_dropped_returns_state_dropped() {
    let mut lua = state();
    let table = lua.create_table().expect("a table");
    let function: Function = eval(&mut lua, "return function() return 1 end");
    let list: Value = eval(&mut lua, "return [1, 2]");
    let set: Value = eval(&mut lua, "return set([1])");
    let value = Value::Table(table.clone());
    let mut task = lua.spawn(&function, ()).expect("a task");
    drop(lua);
    let mut other = state();
    assert_eq!(
        task.resume::<_, i64>(&mut other, ()),
        Err(Error::StateDropped)
    );
    assert_eq!(
        other.spawn(&function, ()).map(drop),
        Err(Error::StateDropped)
    );
    assert_eq!(
        table.raw_get::<_, _, Value>(&mut other, 1),
        Err(Error::StateDropped)
    );
    assert_eq!(table.raw_set(&mut other, 1, 2), Err(Error::StateDropped));
    assert_eq!(
        function.call::<_, _, i64>(&mut other, ()),
        Err(Error::StateDropped)
    );
    assert_eq!(
        other.create_thread(&function).map(drop),
        Err(Error::StateDropped)
    );
    assert_eq!(
        Vec::<i64>::from_lua(list, &mut other),
        Err(Error::StateDropped)
    );
    assert_eq!(
        HashSet::<i64>::from_lua(set, &mut other),
        Err(Error::StateDropped)
    );
    assert_eq!(
        HashMap::<i64, i64>::from_lua(value.clone(), &mut other),
        Err(Error::StateDropped)
    );
    assert_eq!(
        other.load("return ...").args([value]).eval::<Value>(),
        Err(Error::StateDropped)
    );
    // Dropping the handles and the task does nothing, and the other state goes on.
    drop((table, function, task));
    assert_eq!(eval::<i64>(&mut other, "return 1"), 1);
}

#[test]
fn using_a_handle_with_another_state_returns_wrong_state() {
    let mut lua = state();
    let mut other = state();
    let table = lua.create_table().expect("a table");
    let function: Function = eval(&mut lua, "return function() return 1 end");
    let key = Value::Table(lua.create_table().expect("a table"));
    assert_eq!(
        table.raw_get::<_, _, Value>(&mut other, 1),
        Err(Error::WrongState)
    );
    assert_eq!(table.raw_set(&mut other, 1, 2), Err(Error::WrongState));
    assert_eq!(
        function.call::<_, _, i64>(&mut other, ()),
        Err(Error::WrongState)
    );
    assert_eq!(
        other.create_thread(&function).map(drop),
        Err(Error::WrongState)
    );
    // A key, a value, or an argument of another state is refused too.
    let mine = other.create_table().expect("a table");
    assert_eq!(
        mine.raw_get::<_, _, Value>(&mut other, key.clone()),
        Err(Error::WrongState)
    );
    assert_eq!(
        mine.raw_set(&mut other, key.clone(), 1),
        Err(Error::WrongState)
    );
    assert_eq!(
        mine.raw_set(&mut other, 1, key.clone()),
        Err(Error::WrongState)
    );
    let id: Function = eval(&mut other, "return function(...) return ... end");
    assert_eq!(
        id.call::<_, _, Value>(&mut other, key.clone()),
        Err(Error::WrongState)
    );
    // Neither state changed.
    assert_eq!(function.call::<_, _, i64>(&mut lua, ()), Ok(1));
    assert_eq!(mine.raw_get::<_, _, Option<i64>>(&mut other, 1), Ok(None));
}

#[test]
fn raw_get_and_raw_set_skip_metamethods() {
    let mut lua = state();
    let table: Table = eval(
        &mut lua,
        "return setmetatable({}, {__index = function() return 'meta' end, \
         __newindex = function() error('never') end})",
    );
    assert_eq!(
        table.raw_get::<_, _, Option<String>>(&mut lua, "k"),
        Ok(None)
    );
    assert_eq!(table.raw_set(&mut lua, "k", "raw"), Ok(()));
    assert_eq!(table.raw_get(&mut lua, "k"), Ok("raw".to_owned()));
    // Setting `nil` removes the entry.
    assert_eq!(table.raw_set(&mut lua, "k", Value::Nil), Ok(()));
    let len: i64 = lua
        .load("local t = ... local n = 0 for _ in pairs(t) do n = n + 1 end return n")
        .args([Value::Table(table)])
        .eval()
        .expect("the count");
    assert_eq!(len, 0);
}

#[test]
fn raw_get_and_raw_set_refuse_the_keys_a_table_refuses() {
    let mut lua = state();
    let table = lua.create_table().expect("a table");
    let list: Value = eval(&mut lua, "return [1]");
    let refused = [
        table.raw_set(&mut lua, Value::Nil, 1),
        table.raw_set(&mut lua, f64::NAN, 1),
        table.raw_set(&mut lua, list.clone(), 1),
        table.raw_get::<_, _, Value>(&mut lua, list).map(drop),
    ];
    let messages = refused.map(|refused| refused.map_err(|error| error.to_string()));
    assert_eq!(
        messages,
        [
            Err("table index is nil".to_owned()),
            Err("table index is NaN".to_owned()),
            Err("unhashable type: 'list'".to_owned()),
            Err("unhashable type: 'list'".to_owned()),
        ]
    );
    // A value of the wrong type for `V` fails to convert.
    assert_eq!(table.raw_set(&mut lua, 0, "zero"), Ok(()));
    assert_eq!(
        table.raw_get::<_, _, i64>(&mut lua, 0),
        Err(Error::FromLua {
            from: "string",
            to: "i64"
        })
    );
}

#[test]
fn the_globals_are_the_table_chunks_read_and_write() {
    let mut lua = state();
    let globals = lua.globals().expect("the globals");
    assert_eq!(globals.raw_set(&mut lua, "width", 640), Ok(()));
    assert_eq!(eval::<i64>(&mut lua, "return width"), 640);
    assert_eq!(lua.load("global height height = 480").exec(), Ok(()));
    assert_eq!(globals.raw_get(&mut lua, "height"), Ok(480));
    let print: Function = globals.raw_get(&mut lua, "print").expect("print");
    assert_eq!(print.call::<_, _, ()>(&mut lua, ()), Ok(()));
}

#[test]
fn the_registry_is_one_table_that_scripts_can_t_reach() {
    let mut lua = state();
    let registry = lua.registry().expect("the registry");
    assert_eq!(registry.raw_set(&mut lua, "host.count", 3), Ok(()));
    assert_eq!(lua.registry(), Ok(registry));
    let again = lua.registry().expect("the registry");
    assert_eq!(again.raw_get(&mut lua, "host.count"), Ok(3));
    assert_ne!(again, lua.globals().expect("the globals"));
    assert_eq!(eval::<Option<i64>>(&mut lua, "return registry"), None);
}

#[test]
fn a_function_handle_calls_its_function_with_any_number_of_values() {
    let mut lua = state();
    let divide: Function = eval(&mut lua, "return function(a, b) return a // b, a % b end");
    assert_eq!(divide.call(&mut lua, (17, 5)), Ok((3, 2)));
    let fail: Function = eval(&mut lua, "return function() error('stopped', 0) end");
    assert_eq!(
        fail.call::<_, _, ()>(&mut lua, ())
            .map_err(|error| error.to_string()),
        Err("stopped".to_owned())
    );
    // A native function from the base library is a function handle too.
    let select: Function = eval(&mut lua, "return select");
    assert_eq!(select.call(&mut lua, ("#", 1, 2, 3)), Ok(3));
}

#[test]
fn into_function_compiles_a_chunk_without_running_it() {
    let (mut lua, printed) = printing();
    let chunk = lua
        .load("print('ran') return select('#', ...)")
        .name("=chunk")
        .args([Value::Integer(1)])
        .into_function()
        .expect("a function");
    assert_eq!(*printed.borrow(), b"");
    assert_eq!(chunk.call(&mut lua, (1, 2)), Ok(2));
    assert_eq!(chunk.call(&mut lua, ()), Ok(0));
    assert_eq!(*printed.borrow(), b"ran\nran\n");
    assert_eq!(
        lua.load("return +").name("=bad").into_function().map(drop),
        Err(Error::Syntax(
            b"bad:1: unexpected symbol near <eof>".to_vec()
        ))
    );
}

#[test]
fn a_thread_runs_its_function_as_a_coroutine() {
    let mut lua = state();
    let body: Function = eval(&mut lua, "return function(a) return a * 2 end");
    let thread = lua.create_thread(&body).expect("a thread");
    let kind: String = lua
        .load("return type(...)")
        .args([Value::Thread(thread)])
        .eval()
        .expect("its type");
    assert_eq!(kind, "thread");
}

#[test]
fn a_script_resumes_a_thread_the_host_made() {
    let mut lua = state();
    let body: Function = eval(
        &mut lua,
        "return function(a) local b = coroutine.yield(a * 2) return b + 1 end",
    );
    let thread = lua.create_thread(&body).expect("a thread");
    let results: (i64, bool, i64, String) = lua
        .load(
            "local co = ...\n\
             local _, doubled = coroutine.resume(co, 21)\n\
             local ok, added = coroutine.resume(co, doubled)\n\
             return doubled, ok, added, coroutine.status(co)",
        )
        .args([Value::Thread(thread)])
        .eval()
        .expect("the script runs");
    assert_eq!(results, (42, true, 43, "dead".to_owned()));
}

#[test]
fn options_fix_the_loop_collector_s_schedule() {
    assert_eq!(
        Gc::default(),
        Gc {
            pause: 100,
            automatic: true
        }
    );
    assert_eq!(Options::default().gc, Gc::default());
    let options = Options::default().gc(Gc {
        pause: 250,
        automatic: false,
    });
    let mut lua = Lua::new(options).expect("a state");
    let (pause, running): (i64, bool) = lua
        .load("return collectgarbage('param', 'pause'), collectgarbage('isrunning')")
        .eval()
        .expect("the schedule");
    assert_eq!((pause, running), (250, false));
    let mut lua = state();
    let (pause, running): (i64, bool) = lua
        .load("return collectgarbage('param', 'pause'), collectgarbage('isrunning')")
        .eval()
        .expect("the schedule");
    assert_eq!((pause, running), (100, true));
}

#[test]
fn a_state_debugs_without_its_contents() {
    let mut lua = state();
    let function = lua.create_function(|_, ()| Ok(())).expect("a function");
    // A `gmatch` iterator is a native function that holds values.
    assert_eq!(
        lua.load("global words words = string.gmatch('a b', '%a')")
            .exec(),
        Ok(())
    );
    let text = format!("{lua:?}");
    assert!(text.contains("Shared { .. }"), "{text}");
    // The heap shows each native function as a Rust function, a function of the VM's own, or a
    // function of the VM's own with values.
    assert!(text.contains("Closure"), "{text}");
    assert!(text.contains("Function"), "{text}");
    assert!(text.contains("Upvalues"), "{text}");
    drop(function);
}
