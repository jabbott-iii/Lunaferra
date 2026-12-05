//! Tests of the loop collector (M2.17) through the heap's and the state's public APIs: loops of
//! each kind freed by one collection, what the host and the registers reach kept, ephemerons, weak
//! tables swept, finalizers queued by a collection in the reverse of the order their tables were
//! marked, §2.5.4 of the Lua 5.5 manual for objects being finalized, the schedule by allocation
//! count and its options, and the collection log.

use std::cell::RefCell;
use std::thread;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, Source};
use lunaferra_vm::{
    Arenas, Collectable, CollectorMode, CollectorParam, Error, Handle, Heap, NativeCall,
    NativeFunction, Value, Vm,
};

thread_local! {
    /// What the running script said, one entry for each call of `say`.
    static SAID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The host's references to the tables only the registers of `check`'s call are to hold.
    static PASSED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

/// Returns the text of `value` for `say`: `nil`, a boolean, a number, a string, or the type of
/// any other value.
fn text(heap: &Heap, value: Value) -> String {
    match value {
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::String(handle) => {
            String::from_utf8_lossy(heap.string_bytes(handle).expect("a live string")).into_owned()
        }
        Value::Integer(_) | Value::Float(_) => value.to_number_text().expect("a number"),
        other => other.type_name().to_owned(),
    }
}

/// Records its arguments, separated by spaces, as one thing said.
fn say(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let arguments = call.arguments().to_vec();
    let line = arguments
        .iter()
        .map(|&argument| text(call.heap(), argument))
        .collect::<Vec<_>>()
        .join(" ");
    SAID.with_borrow_mut(|said| said.push(line));
    Ok(())
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Gives the table that is its first argument the metatable that is its second, and returns the
/// table.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let table = argument(call, 0);
    let metatable = match argument(call, 1) {
        Value::Table(metatable) => Some(metatable),
        _ => None,
    };
    call.heap().set_metatable(table, metatable)?;
    call.heap().increment(table)?;
    call.push(table)
}

/// Runs a loop collection and returns whether it ran, as `collectgarbage("step")` does.
fn collect(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let ran = call.heap().collect()?;
    call.push(Value::Boolean(ran))
}

/// Runs a loop collection, and returns the bytes the heap counts after it.
fn measure(call: &mut NativeCall<'_>) -> Result<(), Error> {
    call.heap().collect()?;
    let bytes = i64::try_from(call.heap().bytes()).expect("a small heap");
    call.push(Value::Integer(bytes))
}

/// Returns the entries of the table that is its argument, without metamethods.
fn entries(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let Value::Table(table) = argument(call, 0) else {
        return Err(Error::NotIndexable("a non-table"));
    };
    let entries = call.heap().table_entries(table)?;
    call.push(Value::Integer(
        i64::try_from(entries).expect("a small table"),
    ))
}

/// Returns whether its two arguments are the same value, without metamethods.
fn same(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (a, b) = (argument(call, 0), argument(call, 1));
    let equal = call.heap().raw_equal(a, b)?;
    call.push(Value::Boolean(equal))
}

/// Does nothing: a native function for a script to hold.
fn nothing(_: &mut NativeCall<'_>) -> Result<(), Error> {
    Ok(())
}

/// The native functions the scripts call by name.
const NATIVES: [(&str, NativeFunction); 7] = [
    ("say", say),
    ("setmetatable", setmetatable),
    ("collect", collect),
    ("measure", measure),
    ("entries", entries),
    ("same", same),
    ("nothing", nothing),
];

/// Returns a state with seed 0, its log on, whose globals hold [`NATIVES`].
fn state() -> Vm {
    let mut vm = Vm::with_seed(0).expect("a state");
    vm.heap_mut().record_collections();
    let Value::Table(globals) = vm.globals() else {
        unreachable!("the globals are a table");
    };
    for (name, function) in NATIVES {
        let heap = vm.heap_mut();
        let native = heap.create_native(function).expect("a native function");
        let key = heap.create_string(name.as_bytes()).expect("a string");
        heap.table_set(globals, key, native).expect("a store");
        heap.release(key).expect("a release");
        heap.release(native).expect("a release");
    }
    vm.set_warning_sink(|warning| {
        SAID.with_borrow_mut(|said| {
            said.push(format!("warning: {}", String::from_utf8_lossy(warning)))
        });
    });
    SAID.with_borrow_mut(Vec::clear);
    vm
}

/// Compiles `source` and runs it in `vm`, and returns its results.
fn run(vm: &mut Vm, source: &str) -> Vec<Value> {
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
    let results = vm.call(chunk, &[]).expect("the chunk runs");
    vm.heap_mut().release(chunk).expect("a release");
    results
}

/// Returns what the scripts run so far said, and forgets it.
fn said() -> Vec<String> {
    SAID.with_borrow_mut(std::mem::take)
}

/// Returns a new empty table in `heap`, and its handle.
fn table(heap: &mut Heap) -> Handle {
    match heap.create_table(0, 0).expect("a table") {
        Value::Table(handle) => handle,
        other => panic!("{other:?} isn't a table"),
    }
}

/// Sets `table[key] = value`, where `key` is a string, without metamethods.
fn set_field(heap: &mut Heap, table: Handle, key: &[u8], value: Value) {
    let key = heap.create_string(key).expect("a string");
    heap.table_set(table, key, value).expect("a store");
    heap.release(key).expect("a release");
}

/// Returns a new table whose metatable has `__mode` set to `mode`.
fn weak_table(heap: &mut Heap, mode: &[u8]) -> Handle {
    let weak = table(heap);
    let metatable = table(heap);
    let mode = heap.create_string(mode).expect("a string");
    set_field(heap, metatable, b"__mode", mode);
    heap.release(mode).expect("a release");
    heap.set_metatable(Value::Table(weak), Some(metatable))
        .expect("a metatable");
    heap.release(Value::Table(metatable)).expect("a release");
    weak
}

/// Returns whether `table` names a live table.
fn alive(heap: &Heap, table: Handle) -> bool {
    heap.table_entries(table).is_ok()
}

#[test]
fn a_hundred_thousand_tables_that_refer_to_themselves_are_freed_by_one_collection() {
    let mut vm = state();
    vm.heap_mut().set_automatic(false);
    let results = run(
        &mut vm,
        "local function make()
           for i = 0, 100000 do
             local t = {}
             t.self = t
           end
         end
         make()
         local before = measure()
         make()
         return before, measure()",
    );
    let [Value::Integer(before), Value::Integer(after)] = results[..] else {
        panic!("{results:?} aren't two counts");
    };
    assert_eq!(after, before);
    let log = vm.heap().collections();
    let last = log.last().expect("a collection");
    assert_eq!(log.len(), 2);
    assert_eq!(last.freed.len(), 100_000);
    assert!(
        last.freed
            .iter()
            .all(|object| matches!(object, Collectable::Table(_)))
    );
    assert_eq!(u64::try_from(after).expect("a count"), last.after);
}

/// A generated graph of tables, and which of them the host, a register, and the registry hold.
#[derive(Clone, Debug)]
struct Graph {
    /// Each table's weak mode: 0 strong, 1 weak keys, 2 weak values, 3 both.
    modes: Vec<u8>,
    /// The entries: the table, its key, and its value. A key or a value below the number of
    /// tables names a table; one above names the string or the integer it is less that number.
    entries: Vec<(usize, usize, usize)>,
    /// What holds each table: 0 nothing, 1 the host, 2 a register, 3 the registry.
    holders: Vec<u8>,
}

/// Generates a graph of 1 to 24 tables.
fn graph(source: &mut Source) -> Graph {
    let tables = usize::try_from(source.below(24)).expect("a small count") + 1;
    let pick = |source: &mut Source, bound: usize| {
        usize::try_from(source.below(u64::try_from(bound).expect("a bound"))).expect("a choice")
    };
    let modes = (0..tables)
        .map(|_| u8::try_from(source.below(4)).expect("a mode"))
        .collect();
    let edges = pick(source, tables * 3 + 1);
    let entries = (0..edges)
        .map(|_| {
            (
                pick(source, tables),
                pick(source, tables + 3),
                pick(source, tables + 3),
            )
        })
        .collect();
    let holders = (0..tables)
        .map(|_| u8::try_from(source.below(4)).expect("a holder"))
        .collect();
    Graph {
        modes,
        entries,
        holders,
    }
}

/// Returns the tables reachable from `roots` through `entries`, each a table, a key, and a value
/// given as positions in the graph, where a weak part keeps nothing alive, and an ephemeron table's
/// value of a table key is reachable only once its key is.
fn reachable(
    modes: &[u8],
    entries: &[(usize, Option<usize>, Option<usize>)],
    roots: &[usize],
) -> Vec<bool> {
    let mut reached = vec![false; modes.len()];
    for &root in roots {
        reached[root] = true;
    }
    loop {
        let mut changed = false;
        for &(owner, key, value) in entries {
            if !reached[owner] {
                continue;
            }
            let mode = modes[owner];
            let strong_keys = mode == 0 || mode == 2;
            let strong_values = mode == 0 || mode == 1;
            let key_alive = key.is_none_or(|key| reached[key]);
            let targets = [
                key.filter(|_| strong_keys),
                value.filter(|_| strong_values && (mode == 0 || key_alive)),
            ];
            for target in targets.into_iter().flatten() {
                if !reached[target] {
                    reached[target] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            return reached;
        }
    }
}

/// What `check` needs to know of the graph, and what it found.
#[derive(Default)]
struct Watch {
    handles: Vec<Handle>,
    modes: Vec<u8>,
    roots: Vec<usize>,
    /// Which tables were live after the first collection.
    first: Vec<bool>,
    /// Which tables were live once more collections changed nothing.
    last: Vec<bool>,
    /// Which tables the roots reach in the heap as it was then.
    reached: Vec<bool>,
}

thread_local! {
    static WATCH: RefCell<Watch> = RefCell::new(Watch::default());
}

/// Returns which of `handles` are live tables.
fn liveness(heap: &Heap, handles: &[Handle]) -> Vec<bool> {
    handles.iter().map(|&table| alive(heap, table)).collect()
}

/// Returns the tables that the roots reach in `heap`, walking the entries each live table holds
/// with `next`, which fails on a reference to a freed object.
fn walk(heap: &mut Heap, watch: &Watch) -> Result<Vec<bool>, Error> {
    let position = |value: Value| match value {
        Value::Table(handle) => watch.handles.iter().position(|&table| table == handle),
        _ => None,
    };
    let mut entries = Vec::new();
    for (owner, &table) in watch.handles.iter().enumerate() {
        if !alive(heap, table) {
            continue;
        }
        let mut key = Value::Nil;
        while let Some((next, value)) = heap.table_next(table, key)? {
            entries.push((owner, position(next), position(value)));
            heap.release(value)?;
            heap.release(key)?;
            key = next;
        }
        heap.release(key)?;
    }
    Ok(reachable(&watch.modes, &entries, &watch.roots))
}

/// Collects with the arguments in the registers of this call, which hold the only references the
/// tables passed to it have: the host's own go first. Then records which watched tables are live
/// after one collection and once more collections change nothing, and which the roots reach then.
fn check(call: &mut NativeCall<'_>) -> Result<(), Error> {
    for passed in PASSED.with_borrow_mut(std::mem::take) {
        call.heap().release(passed)?;
    }
    let mut watch = WATCH.with_borrow_mut(std::mem::take);
    let heap = call.heap();
    heap.collect()?;
    watch.first = liveness(heap, &watch.handles);
    watch.last = watch.first.clone();
    for _ in 0..=watch.handles.len() {
        heap.collect()?;
        let now = liveness(heap, &watch.handles);
        if now == watch.last {
            break;
        }
        watch.last = now;
    }
    watch.reached = walk(heap, &watch)?;
    WATCH.with_borrow_mut(|stored| *stored = watch);
    Ok(())
}

/// Builds `graph` in a state, collects with its roots held, and checks that one collection frees
/// every table the roots never reached, and that once more collections change nothing, the live
/// tables are exactly those the roots reach in the heap as it is then, which holds no reference to
/// a freed table. The second can't be the reach before the first collection: a table of weak values
/// lets go of a strong key at the collection after its value went, and counting frees that value,
/// and so the key, earlier than PUC-Rio Lua 5.5.1's collector does.
fn collects_exactly_the_unreachable(graph: &Graph) -> bool {
    let mut vm = Vm::with_seed(0).expect("a state");
    let heap = vm.heap_mut();
    heap.set_automatic(false);
    let tables = graph.modes.len();
    let handles: Vec<Handle> = (0..tables).map(|_| table(heap)).collect();
    for (&handle, &mode) in handles.iter().zip(&graph.modes) {
        if mode > 0 {
            let metatable = table(heap);
            let name = [b"k".as_slice(), b"v", b"kv"][usize::from(mode - 1)];
            let mode = heap.create_string(name).expect("a string");
            set_field(heap, metatable, b"__mode", mode);
            heap.release(mode).expect("a release");
            heap.set_metatable(Value::Table(handle), Some(metatable))
                .expect("a metatable");
            heap.release(Value::Table(metatable)).expect("a release");
        }
    }
    let value = |heap: &mut Heap, index: usize| -> Value {
        if index < tables {
            Value::Table(handles[index])
        } else if index == tables {
            Value::Integer(7)
        } else {
            heap.create_string(format!("s{index}").as_bytes())
                .expect("a string")
        }
    };
    for &(owner, key, entry) in &graph.entries {
        let (key, entry) = (value(heap, key), value(heap, entry));
        heap.table_set(handles[owner], key, entry).expect("a store");
        // Only the strings were made with a reference of their own.
        for part in [key, entry] {
            if let Value::String(_) = part {
                heap.release(part).expect("a release");
            }
        }
    }
    let registry = table(heap);
    let mut registers = Vec::new();
    let mut held = Vec::new();
    for (index, (&handle, &holder)) in handles.iter().zip(&graph.holders).enumerate() {
        match holder {
            1 => held.push(Value::Table(handle)),
            2 => registers.push(Value::Table(handle)),
            3 => {
                let slot = Value::Integer(i64::try_from(index).expect("a small index"));
                heap.table_set(registry, slot, Value::Table(handle))
                    .expect("a store");
            }
            _ => {}
        }
        if holder == 0 || holder == 3 {
            heap.release(Value::Table(handle)).expect("a release");
        }
    }
    let roots: Vec<usize> = (0..tables)
        .filter(|&index| graph.holders[index] != 0)
        .collect();
    // A later store to the same table and key replaces the value an earlier one stored.
    let mut stored: Vec<(usize, usize, usize)> = Vec::new();
    for &entry in &graph.entries {
        stored.retain(|&(owner, key, _)| (owner, key) != (entry.0, entry.1));
        stored.push(entry);
    }
    let entries: Vec<_> = stored
        .into_iter()
        .map(|(owner, key, value)| {
            let table = |index: usize| (index < tables).then_some(index);
            (owner, table(key), table(value))
        })
        .collect();
    let before = reachable(&graph.modes, &entries, &roots);
    WATCH.with_borrow_mut(|watch| {
        *watch = Watch {
            handles: handles.clone(),
            modes: graph.modes.clone(),
            roots: roots.clone(),
            ..Watch::default()
        };
    });
    PASSED.with_borrow_mut(|passed| passed.clone_from(&registers));
    let check = vm
        .heap_mut()
        .create_native(check)
        .expect("a native function");
    let results = vm.call(check, &registers).expect("the check runs");
    assert_eq!(results, []);
    let watch = WATCH.with_borrow_mut(std::mem::take);
    let heap = vm.heap_mut();
    for value in held.into_iter().chain([check, Value::Table(registry)]) {
        heap.release(value).expect("a release");
    }
    let unreachable_freed = (0..tables).all(|index| before[index] || !watch.first[index]);
    unreachable_freed && watch.last == watch.reached && roots.iter().all(|&root| watch.last[root])
}

#[test]
fn a_collection_frees_exactly_what_the_host_the_registers_and_the_registry_no_longer_reach() {
    Config::default().assert(graph, collects_exactly_the_unreachable);
}

/// The length of the loop that the stack test builds.
const LOOP_LENGTH: usize = 1_000_000;

/// The stack of the thread that runs the stack test: far too small for a recursion `LOOP_LENGTH`
/// deep.
const SMALL_STACK: usize = 256 * 1024;

#[test]
fn collecting_a_loop_of_a_million_tables_does_not_overflow_the_stack() {
    let (freed, bytes) = thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let mut heap = Heap::with_seed(4);
            let first = table(&mut heap);
            let mut last = first;
            for _ in 1..LOOP_LENGTH {
                let next = table(&mut heap);
                heap.table_set(last, Value::Integer(0), Value::Table(next))
                    .expect("a store");
                heap.release(Value::Table(next)).expect("a release");
                last = next;
            }
            heap.table_set(last, Value::Integer(0), Value::Table(first))
                .expect("a store");
            heap.release(Value::Table(first)).expect("a release");
            heap.record_collections();
            heap.collect().expect("a collection");
            (heap.collections()[0].freed.len(), heap.bytes())
        })
        .expect("the thread starts")
        .join()
        .expect("the test thread doesn't panic");
    assert_eq!((freed, bytes), (LOOP_LENGTH, 0));
}

/// Returns the kinds of the objects the last collection in `vm`'s log freed, in order.
fn freed_kinds(vm: &Vm) -> Vec<&'static str> {
    let log = vm.heap().collections();
    log.last()
        .expect("a collection")
        .freed
        .iter()
        .map(|object| match object {
            Collectable::Table(_) => "table",
            Collectable::Function(_) => "function",
            Collectable::Native(_) => "native",
            Collectable::Cell(_) => "cell",
            _ => "other",
        })
        .collect()
}

#[test]
fn a_loop_through_a_closure_frees_its_cells_but_not_one_a_live_closure_shares() {
    let mut vm = state();
    vm.heap_mut().set_automatic(false);
    run(
        &mut vm,
        "global keep = nil
         local function make()
           local shared = {}
           local t = {}
           t.f = function() return t, shared end
           keep = function() return shared end
         end
         make()
         collect()
         say(keep() != nil)",
    );
    // The table, its function, and the function's cell of `t` go; the cell of `shared` stays,
    // because `keep` holds it too.
    assert_eq!(freed_kinds(&vm), ["table", "function", "cell"]);
    assert_eq!(said(), ["true"]);
}

#[test]
fn a_loop_frees_the_open_cell_of_a_local_whose_frame_still_runs() {
    let mut vm = state();
    vm.heap_mut().set_automatic(false);
    let results = run(
        &mut vm,
        "local function g()
           local a = 41
           do
             local t = {}
             t.f = function() return a, t end
           end
           local z = nil
           collect()
           a = a + 1
           return a
         end
         return g()",
    );
    assert_eq!(results, [Value::Integer(42)]);
    // `a`'s cell was open when the collection freed it: only the loop's function held it.
    assert_eq!(freed_kinds(&vm), ["table", "function", "cell", "cell"]);
}

#[test]
fn a_native_function_that_only_an_ephemeron_value_holds_is_freed_with_it() {
    let mut heap = Heap::with_seed(2);
    let before = heap.bytes();
    let ephemerons = weak_table(&mut heap, b"k");
    let native = heap.create_native(nothing).expect("a native function");
    let value = table(&mut heap);
    set_field(&mut heap, value, b"key", native);
    heap.table_set(ephemerons, native, Value::Table(value))
        .expect("a store");
    heap.release(native).expect("a release");
    heap.release(Value::Table(value)).expect("a release");
    heap.record_collections();
    heap.collect().expect("a collection");
    assert_eq!(heap.table_entries(ephemerons), Ok(0));
    assert!(!alive(&heap, value));
    let freed = &heap.collections()[0].freed;
    assert_eq!(
        freed
            .iter()
            .filter(|object| matches!(object, Collectable::Native(_)))
            .count(),
        1
    );
    heap.release(Value::Table(ephemerons)).expect("a release");
    heap.collect().expect("a collection");
    // The names `__mode` and `key` stay with the heap's events and the dead entry's node.
    assert!(heap.bytes() > before);
}

#[test]
fn ephemeron_values_live_while_their_table_and_key_both_do() {
    let mut heap = Heap::with_seed(3);
    let ephemerons = weak_table(&mut heap, b"k");
    // A value that refers back to its key keeps neither alive.
    let (key, value) = (table(&mut heap), table(&mut heap));
    set_field(&mut heap, value, b"key", Value::Table(key));
    heap.table_set(ephemerons, Value::Table(key), Value::Table(value))
        .expect("a store");
    // A key the host holds keeps its value.
    let (held, kept) = (table(&mut heap), table(&mut heap));
    set_field(&mut heap, kept, b"key", Value::Table(held));
    heap.table_set(ephemerons, Value::Table(held), Value::Table(kept))
        .expect("a store");
    // Two entries whose values refer to each other's keys keep nothing alive.
    let (k1, v1, k2, v2) = (
        table(&mut heap),
        table(&mut heap),
        table(&mut heap),
        table(&mut heap),
    );
    set_field(&mut heap, v1, b"next", Value::Table(k2));
    set_field(&mut heap, v2, b"next", Value::Table(k1));
    heap.table_set(ephemerons, Value::Table(k1), Value::Table(v1))
        .expect("a store");
    heap.table_set(ephemerons, Value::Table(k2), Value::Table(v2))
        .expect("a store");
    // A string key holds its value as any table does.
    let named = table(&mut heap);
    named_loop(&mut heap, named);
    set_field(&mut heap, ephemerons, b"name", Value::Table(named));
    for handle in [key, value, kept, k1, v1, k2, v2, named] {
        heap.release(Value::Table(handle)).expect("a release");
    }
    heap.collect().expect("a collection");
    assert_eq!(heap.table_entries(ephemerons), Ok(2));
    let live = [key, value, held, kept, k1, v1, k2, v2, named].map(|handle| alive(&heap, handle));
    assert_eq!(
        live,
        [false, false, true, true, false, false, false, false, true]
    );
}

/// Makes `table` refer to itself.
fn named_loop(heap: &mut Heap, table: Handle) {
    set_field(heap, table, b"self", Value::Table(table));
}

#[test]
fn an_ephemeron_table_that_nothing_reaches_takes_the_values_of_live_keys_with_it() {
    let mut heap = Heap::with_seed(5);
    let ephemerons = weak_table(&mut heap, b"k");
    named_loop(&mut heap, ephemerons);
    let (key, value) = (table(&mut heap), table(&mut heap));
    named_loop(&mut heap, value);
    heap.table_set(ephemerons, Value::Table(key), Value::Table(value))
        .expect("a store");
    // The table also uses itself as a key, which it holds weakly.
    heap.table_set(ephemerons, Value::Table(ephemerons), Value::Integer(1))
        .expect("a store");
    heap.release(Value::Table(value)).expect("a release");
    heap.release(Value::Table(ephemerons)).expect("a release");
    heap.collect().expect("a collection");
    assert_eq!(
        [ephemerons, key, value].map(|handle| alive(&heap, handle)),
        [false, true, false]
    );
}

#[test]
fn an_entry_whose_weak_key_went_releases_its_value_at_the_next_collection() {
    let mut heap = Heap::with_seed(6);
    let ephemerons = weak_table(&mut heap, b"k");
    let (key, value) = (table(&mut heap), table(&mut heap));
    named_loop(&mut heap, value);
    heap.table_set(ephemerons, Value::Table(key), Value::Table(value))
        .expect("a store");
    heap.release(Value::Table(value)).expect("a release");
    // Counting frees the key at once, and the entry is dead, but the table still counts its value.
    heap.release(Value::Table(key)).expect("a release");
    assert!(!alive(&heap, key));
    assert!(alive(&heap, value));
    heap.collect().expect("a collection");
    assert!(!alive(&heap, value));
}

#[test]
fn a_weak_value_freed_by_a_collection_releases_its_strong_key_for_the_next() {
    let mut heap = Heap::with_seed(7);
    let values = weak_table(&mut heap, b"v");
    let (key, value) = (table(&mut heap), table(&mut heap));
    named_loop(&mut heap, key);
    named_loop(&mut heap, value);
    heap.table_set(values, Value::Table(key), Value::Table(value))
        .expect("a store");
    heap.release(Value::Table(key)).expect("a release");
    heap.release(Value::Table(value)).expect("a release");
    heap.collect().expect("a collection");
    // The value went, and the entry with it; its key, a loop the table held, waits for the next.
    assert_eq!(
        [key, value].map(|handle| alive(&heap, handle)),
        [true, false]
    );
    assert_eq!(heap.table_entries(values), Ok(0));
    heap.collect().expect("a collection");
    assert!(!alive(&heap, key));
}

#[test]
fn an_ephemeron_entry_whose_key_and_value_a_collection_frees_goes_with_them() {
    let mut heap = Heap::with_seed(8);
    let ephemerons = weak_table(&mut heap, b"k");
    let (key, value) = (table(&mut heap), table(&mut heap));
    named_loop(&mut heap, key);
    set_field(&mut heap, value, b"key", Value::Table(key));
    heap.table_set(ephemerons, Value::Table(key), Value::Table(value))
        .expect("a store");
    heap.release(Value::Table(key)).expect("a release");
    heap.release(Value::Table(value)).expect("a release");
    let entries = heap.bytes();
    heap.collect().expect("a collection");
    assert_eq!(
        [key, value].map(|handle| alive(&heap, handle)),
        [false, false]
    );
    assert_eq!(heap.table_entries(ephemerons), Ok(0));
    assert!(heap.bytes() < entries);
}

#[test]
fn a_full_list_of_candidates_drops_the_freed_ones_before_it_grows() {
    let mut heap = Heap::with_seed(9);
    let copy_and_drop = |heap: &mut Heap, handle: Handle| {
        heap.increment(Value::Table(handle)).expect("a copy");
        heap.release(Value::Table(handle)).expect("a release");
    };
    let tables: Vec<Handle> = (0..4).map(|_| table(&mut heap)).collect();
    for &handle in &tables {
        copy_and_drop(&mut heap, handle);
    }
    // Four candidates fill a list of 4 entries of 16 bytes.
    assert_eq!(heap.bytes(), 4 * 104 + 4 * 16);
    for &handle in &tables {
        heap.release(Value::Table(handle)).expect("a release");
    }
    assert_eq!(heap.bytes(), 4 * 16);
    // A fifth candidate finds the list full of freed objects, and takes the room they leave.
    let fifth = table(&mut heap);
    copy_and_drop(&mut heap, fifth);
    assert_eq!(heap.bytes(), 104 + 4 * 16);
    // Full of live candidates, the list doubles.
    let more: Vec<Handle> = (0..4).map(|_| table(&mut heap)).collect();
    for &handle in &more {
        copy_and_drop(&mut heap, handle);
    }
    assert_eq!(heap.bytes(), 5 * 104 + 8 * 16);
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), 5 * 104);
}

#[test]
fn a_full_list_of_weak_tables_drops_the_freed_ones_before_it_grows() {
    let mut heap = Heap::with_seed(10);
    // The string `v` stays interned throughout, so making and freeing tables doesn't change it.
    let mode = heap.create_string(b"v").expect("a string");
    let weak = |heap: &mut Heap| weak_table(heap, b"v");
    let first = weak(&mut heap);
    heap.release(Value::Table(first)).expect("a release");
    heap.collect().expect("a collection");
    let base = heap.bytes();
    // Four weak tables fill the list's 4 entries, and their metatables, which each table's own
    // reference keeps, the list of candidates' 4.
    let tables: Vec<Handle> = (0..4).map(|_| weak(&mut heap)).collect();
    for handle in tables {
        heap.release(Value::Table(handle)).expect("a release");
    }
    let freed = heap.bytes();
    // A fifth finds both lists full of freed objects, and takes the room they leave: it adds its
    // table, its metatable, and the metatable's one node, and neither list grows.
    let fifth = weak(&mut heap);
    assert_eq!(heap.bytes() - freed, 104 + 104 + 40);
    // A change from one weak mode to another keeps the table listed once; taking the mode away
    // takes it out.
    let metatable = table(&mut heap);
    let keys = heap.create_string(b"k").expect("a string");
    set_field(&mut heap, metatable, b"__mode", keys);
    heap.release(keys).expect("a release");
    heap.set_metatable(Value::Table(fifth), Some(metatable))
        .expect("a metatable");
    heap.set_metatable(Value::Table(fifth), None)
        .expect("no metatable");
    heap.release(Value::Table(metatable)).expect("a release");
    heap.release(Value::Table(fifth)).expect("a release");
    heap.collect().expect("a collection");
    assert_eq!(heap.bytes(), base);
    heap.release(mode).expect("a release");
}

/// A finalizer that says the name of its table, and what its table's `child` says.
const FINALIZE: &str =
    "local gc = {__gc = function(o) say('finalize', o.name, o.child and o.child.name) end}";

#[test]
fn a_finalized_table_keeps_what_it_reaches_until_the_collection_after_its_finalizer() {
    let mut vm = state();
    vm.heap_mut().set_automatic(false);
    run(
        &mut vm,
        &format!(
            "{FINALIZE}
             global weak = setmetatable({{}}, {{__mode = 'k'}})
             local function make()
               local parent = setmetatable({{name = 'parent'}}, gc)
               parent.child = {{name = 'child', parent = parent}}
               weak[parent.child] = true
             end
             make()
             collect()
             say('entries', entries(weak))
             collect()
             say('entries', entries(weak))"
        ),
    );
    assert_eq!(said(), ["finalize parent child", "entries 1", "entries 0"]);
}

#[test]
fn collecting_from_the_host_runs_the_waiting_finalizers_then_its_own() {
    let mut vm = state();
    vm.heap_mut().set_automatic(false);
    let results = run(
        &mut vm,
        &format!(
            "{FINALIZE}
             local function make()
               local t = setmetatable({{name = 'in a loop'}}, gc)
               t.self = t
             end
             make()
             return setmetatable({{name = 'waiting'}}, gc)"
        ),
    );
    // Dropping the host's reference queues the table's finalizer, which waits for a safe point.
    vm.heap_mut().release(results[0]).expect("a release");
    assert_eq!(said(), Vec::<String>::new());
    vm.collect().expect("a collection");
    assert_eq!(said(), ["finalize waiting nil", "finalize in a loop nil"]);
    assert!(vm.heap_mut().collect().expect("a collection"));
}

#[test]
fn a_collection_asked_for_inside_a_finalizer_runs_nothing() {
    let mut vm = state();
    run(
        &mut vm,
        "local t = setmetatable({}, {__gc = function() say('inside', collect()) end}) \
         t = nil \
         say('outside', collect())",
    );
    assert_eq!(said(), ["inside false", "outside true"]);
}

#[test]
fn the_schedule_collects_once_the_bytes_allocated_pass_the_pause() {
    let source = "local function loops()
                    for i = 0, 2000 do
                      local t = {}
                      t.self = t
                    end
                  end
                  loops()";
    let mut vm = state();
    run(&mut vm, source);
    let scheduled = vm.heap().collections().len();
    assert!(scheduled > 1, "{scheduled} collections");
    // Every loop the schedule found is freed: the last ones go with the next collection.
    let freed: usize = vm
        .heap()
        .collections()
        .iter()
        .map(|collection| collection.freed.len())
        .sum();
    vm.collect().expect("a collection");
    let total = freed + freed_kinds(&vm).len();
    assert_eq!(total, 2000);
    // A smaller pause collects more often; a stopped schedule never does.
    let mut eager = state();
    assert_eq!(
        eager
            .heap_mut()
            .set_collector_param(CollectorParam::Pause, 10),
        100
    );
    run(&mut eager, source);
    assert!(eager.heap().collections().len() > scheduled);
    let mut stopped = state();
    stopped.heap_mut().set_automatic(false);
    assert!(!stopped.heap().is_automatic());
    run(&mut stopped, source);
    assert_eq!(stopped.heap().collections(), []);
    assert!(stopped.heap().instructions() > 2000);
}

#[test]
fn the_collector_stores_its_mode_and_parameters() {
    let mut heap = Heap::with_seed(11);
    assert_eq!(heap.collections(), []);
    assert_eq!(
        heap.set_collector_mode(CollectorMode::Generational),
        CollectorMode::Incremental
    );
    assert_eq!(
        heap.set_collector_mode(CollectorMode::Incremental),
        CollectorMode::Generational
    );
    let params = [
        (CollectorParam::MinorMul, 20),
        (CollectorParam::MajorMinor, 50),
        (CollectorParam::MinorMajor, 70),
        (CollectorParam::Pause, 100),
        (CollectorParam::StepMul, 200),
        (CollectorParam::StepSize, 20_800),
    ];
    for (param, value) in params {
        assert_eq!(heap.collector_param(param), value);
        assert_eq!(heap.set_collector_param(param, value + 1), value);
        assert_eq!(heap.collector_param(param), value + 1);
    }
    assert!(heap.is_automatic());
    heap.set_automatic(false);
    assert!(!heap.is_automatic());
}

#[test]
fn a_candidate_that_the_list_had_no_room_for_is_found_by_looking_at_every_object() {
    let mut heap = Heap::with_seed(9);
    // A table and a userdata that each hold themselves, and one of each that the host holds.
    let looped = table(&mut heap);
    set_field(&mut heap, looped, b"self", Value::Table(looped));
    let Value::Userdata(looped_userdata) = heap
        .create_userdata(std::rc::Rc::new(1_u8), 1)
        .expect("a userdata")
    else {
        unreachable!("a userdata is a userdata");
    };
    heap.set_user_value(looped_userdata, 0, Value::Userdata(looped_userdata))
        .expect("a user value");
    let held = table(&mut heap);
    let held_userdata = heap
        .create_userdata(std::rc::Rc::new(2_u8), 0)
        .expect("a userdata");
    let bytes = heap.bytes();
    // The list of candidates is empty, and the memory limit leaves no room for its first entries,
    // so the releases record no candidate, and still go through.
    heap.set_limits(lunaferra_vm::Limits::default().memory(bytes));
    heap.release(Value::Table(looped)).expect("a release");
    heap.release(Value::Userdata(looped_userdata))
        .expect("a release");
    assert_eq!(heap.bytes(), bytes);
    heap.set_limits(lunaferra_vm::Limits::default());
    heap.record_collections();
    assert_eq!(heap.collect(), Ok(true));
    assert_eq!(
        heap.collections()[0].freed,
        [
            Collectable::Table(looped),
            Collectable::Userdata(looped_userdata)
        ]
    );
    assert!(alive(&heap, held));
    assert_eq!(
        heap.user_value(looped_userdata, 0),
        Err(Error::StaleHandle(looped_userdata))
    );
    // The next collection goes back to the candidates the releases record.
    heap.release(Value::Table(held)).expect("a release");
    heap.release(held_userdata).expect("a release");
    assert_eq!(heap.collect(), Ok(true));
    assert_eq!(heap.collections()[1].freed, []);
    assert_eq!(heap.bytes(), 0);
}
