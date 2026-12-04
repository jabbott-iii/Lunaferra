//! Tests of userdata (M3.26) through the heap's and the state's public APIs: a userdata's charges,
//! its host value and user values, its metatable of its own and the metamethods scripts reach
//! through it, its type, text, and object ID, its use as a key, its finalizer, the loop
//! collector's view of its user values, and weak tables. The scripts get natives that make and
//! inspect userdata, as the embedding API's `UserData` types do.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra_compiler::compile;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_vm::{
    Arenas, Collectable, Error, Handle, Heap, NativeCall, NativeFunction, Value, Vm,
};

thread_local! {
    /// What the running script said, one entry for each call of `say`.
    static SAID: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Returns the text of `value` for `say`: `nil`, a boolean, a number, a string, a userdata's host
/// value, or the type of any other value.
fn text(heap: &Heap, value: Value) -> String {
    match value {
        Value::Nil => "nil".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::String(handle) => {
            String::from_utf8_lossy(heap.string_bytes(handle).expect("a live string")).into_owned()
        }
        Value::Integer(_) | Value::Float(_) => value.to_number_text().expect("a number"),
        Value::Userdata(handle) => heap
            .userdata(handle)
            .expect("a live userdata")
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "a userdata of another type".to_owned()),
        other => other.type_name().to_owned(),
    }
}

/// Returns the argument at `index`, `nil` past the last.
fn argument(call: &NativeCall<'_>, index: usize) -> Value {
    call.arguments().get(index).copied().unwrap_or(Value::Nil)
}

/// Returns the handle of the userdata that is argument `index`.
fn userdata_argument(call: &NativeCall<'_>, index: usize) -> Result<Handle, Error> {
    match argument(call, index) {
        Value::Userdata(handle) => Ok(handle),
        other => Err(Error::NotIndexable(other.type_name())),
    }
}

/// Returns the integer that is argument `index`, as a user value's number.
fn number_argument(call: &NativeCall<'_>, index: usize) -> u16 {
    match argument(call, index) {
        Value::Integer(n) => u16::try_from(n).expect("a user value's number"),
        _ => 0,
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

/// Returns a new userdata whose host value is the string that is its first argument, with as many
/// user values as its second.
fn userdata(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let first = argument(call, 0);
    let data = text(call.heap(), first);
    let user_values = number_argument(call, 1);
    let userdata = call.heap().create_userdata(Rc::new(data), user_values)?;
    call.push(userdata)
}

/// Gives the object that is its first argument the metatable that is its second, and returns the
/// object.
fn setmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = argument(call, 0);
    let metatable = match argument(call, 1) {
        Value::Table(metatable) => Some(metatable),
        _ => None,
    };
    call.heap().set_metatable(object, metatable)?;
    call.heap().increment(object)?;
    call.push(object)
}

/// Returns the metatable of its argument, or `nil`.
fn getmetatable(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let object = argument(call, 0);
    let metatable = call
        .heap()
        .metatable(object)?
        .map_or(Value::Nil, Value::Table);
    call.heap().increment(metatable)?;
    call.push(metatable)
}

/// Returns user value `n` of a userdata, and whether it has one, as `debug.getuservalue` does.
fn getuservalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (userdata, n) = (userdata_argument(call, 0)?, number_argument(call, 1));
    let value = call.heap().user_value(userdata, n)?;
    let found = value.unwrap_or(Value::Nil);
    call.heap().increment(found)?;
    call.push(found)?;
    call.push(Value::Boolean(value.is_some()))
}

/// Sets user value `n` of a userdata, and returns whether it has one.
fn setuservalue(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let (userdata, n) = (userdata_argument(call, 0)?, number_argument(call, 1));
    let value = argument(call, 2);
    let set = call.heap().set_user_value(userdata, n, value)?;
    call.push(Value::Boolean(set))
}

/// Runs a loop collection and returns whether it ran, as `collectgarbage("step")` does.
fn collect(call: &mut NativeCall<'_>) -> Result<(), Error> {
    let ran = call.heap().collect()?;
    call.push(Value::Boolean(ran))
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

/// The native functions the scripts call by name.
const NATIVES: [(&str, NativeFunction); 8] = [
    ("say", say),
    ("userdata", userdata),
    ("setmetatable", setmetatable),
    ("getmetatable", getmetatable),
    ("getuservalue", getuservalue),
    ("setuservalue", setuservalue),
    ("collect", collect),
    ("entries", entries),
];

/// Returns a state with seed 0, its log on and its automatic collections off, whose globals hold
/// [`NATIVES`], and whose warnings are said.
fn state() -> Vm {
    let mut vm = Vm::with_seed(0).expect("a state");
    vm.heap_mut().record_collections();
    vm.heap_mut().set_automatic(false);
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

/// Compiles `source` and runs it in `vm`, and returns its results, or the kind of the error it
/// raised.
fn run_in(vm: &mut Vm, source: &str) -> Result<Vec<Value>, Error> {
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
    let results = vm.call(chunk, &[]).map_err(|error| error.kind().clone());
    vm.heap_mut().release(chunk).expect("a release");
    results
}

/// Runs `source` in `vm` and returns what it said, failing the test if it raises an error.
#[track_caller]
fn says(vm: &mut Vm, source: &str) -> Vec<String> {
    let results = run_in(vm, source).expect("the script runs");
    for value in results {
        vm.heap_mut().release(value).expect("a release");
    }
    SAID.with_borrow_mut(std::mem::take)
}

/// The bytes the heap keeps for the name of `__gc` once a metatable is searched for it: a short
/// string of 4 bytes, and its entry in the intern table.
const GC_NAME: u64 = 48 + 4 + 32;

/// The bytes the first candidate for the loop collector adds, until a collection frees the list:
/// room for 4 entries of 16 bytes.
const CANDIDATES: u64 = 4 * 16;

/// Returns the handle of a new userdata in `heap` that holds `data`, with `user_values` user
/// values.
fn new_userdata(heap: &mut Heap, data: &str, user_values: u16) -> Handle {
    match heap
        .create_userdata(Rc::new(data.to_owned()), user_values)
        .expect("a userdata")
    {
        Value::Userdata(handle) => handle,
        other => panic!("{other:?} isn't a userdata"),
    }
}

#[test]
fn a_userdata_counts_its_slot_and_its_user_values_and_holds_the_host_s_value() {
    let mut heap = Heap::with_seed(0);
    let none = new_userdata(&mut heap, "empty", 0);
    assert_eq!(heap.bytes(), 64);
    let two = new_userdata(&mut heap, "two", 2);
    assert_eq!(heap.bytes(), 64 + 64 + 2 * 16);
    let data = heap.userdata(two).expect("a live userdata");
    assert_eq!(
        data.downcast_ref::<String>().map(String::as_str),
        Some("two")
    );
    assert_eq!(heap.user_value(none, 0), Ok(None));
    assert_eq!(heap.user_value(two, 1), Ok(Some(Value::Nil)));
    assert_eq!(heap.user_value(two, 2), Ok(None));
    heap.release(Value::Userdata(none)).expect("a release");
    heap.release(Value::Userdata(two)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_user_value_holds_a_counted_reference_until_it_is_replaced_or_its_userdata_freed() {
    let mut heap = Heap::with_seed(0);
    let userdata = new_userdata(&mut heap, "holder", 1);
    let table = heap.create_table(0, 0).expect("a table");
    assert_eq!(heap.set_user_value(userdata, 0, table), Ok(true));
    heap.release(table).expect("a release");
    // Only the user value holds the table now, which the release made a candidate.
    assert_eq!(heap.user_value(userdata, 0), Ok(Some(table)));
    assert_eq!(heap.bytes(), 64 + 16 + 104 + CANDIDATES);
    assert!(heap.collect().expect("a collection"));
    assert_eq!(heap.bytes(), 64 + 16 + 104);
    // A userdata with one user value has no user value 1, and keeps what it holds.
    assert_eq!(
        heap.set_user_value(userdata, 1, Value::Integer(1)),
        Ok(false)
    );
    assert_eq!(heap.user_value(userdata, 0), Ok(Some(table)));
    // Replacing the value releases the table.
    assert_eq!(
        heap.set_user_value(userdata, 0, Value::Boolean(true)),
        Ok(true)
    );
    assert_eq!(heap.bytes(), 64 + 16);
    assert_eq!(heap.user_value(userdata, 0), Ok(Some(Value::Boolean(true))));
    // Freeing the userdata releases its user values.
    let other = heap.create_table(0, 0).expect("a table");
    assert_eq!(heap.set_user_value(userdata, 0, other), Ok(true));
    heap.release(other).expect("a release");
    heap.release(Value::Userdata(userdata)).expect("a release");
    assert!(heap.collect().expect("a collection"));
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn using_a_freed_userdata_or_storing_a_freed_value_returns_a_stale_handle() {
    let mut heap = Heap::with_seed(0);
    let userdata = new_userdata(&mut heap, "gone", 1);
    let table = heap.create_table(0, 0).expect("a table");
    let Value::Table(metatable) = table else {
        unreachable!("a table");
    };
    heap.release(Value::Userdata(userdata)).expect("a release");
    let stale = Error::StaleHandle(userdata);
    assert_eq!(heap.userdata(userdata).err(), Some(stale.clone()));
    assert_eq!(heap.user_value(userdata, 0), Err(stale.clone()));
    assert_eq!(
        heap.set_user_value(userdata, 0, Value::Nil),
        Err(stale.clone())
    );
    assert_eq!(
        heap.metatable(Value::Userdata(userdata)),
        Err(stale.clone())
    );
    assert_eq!(
        heap.set_metatable(Value::Userdata(userdata), Some(metatable)),
        Err(stale)
    );
    // A failed `setmetatable` keeps no reference to the metatable, which releasing frees, but it
    // looked for `__gc` first.
    heap.release(table).expect("a release");
    assert!(heap.collect().expect("a collection"));
    assert_eq!(heap.bytes(), GC_NAME);

    let live = new_userdata(&mut heap, "live", 1);
    let freed = heap.create_table(0, 0).expect("a table");
    heap.release(freed).expect("a release");
    let Value::Table(freed_handle) = freed else {
        unreachable!("a table");
    };
    assert_eq!(
        heap.set_user_value(live, 0, freed),
        Err(Error::StaleHandle(freed_handle))
    );
    assert_eq!(heap.user_value(live, 0), Ok(Some(Value::Nil)));
}

#[test]
fn a_userdata_has_a_metatable_of_its_own_that_setmetatable_replaces() {
    let mut vm = state();
    let mut after = Vec::new();
    for _ in 0..2 {
        assert_eq!(
            says(
                &mut vm,
                "local a, b = userdata('a'), userdata('b')
                 local meta = {}
                 say(getmetatable(a), getmetatable(b))
                 setmetatable(a, meta)
                 say(getmetatable(a) == meta, getmetatable(b))
                 setmetatable(a, {})
                 say(getmetatable(a) == meta)
                 setmetatable(a, nil)
                 say(getmetatable(a))"
            ),
            ["nil nil", "true nil", "false", "nil"]
        );
        vm.heap_mut().collect().expect("a collection");
        after.push(vm.heap().bytes());
    }
    // Each metatable was freed when the userdata let go of it, and no loop was left, so the second
    // run leaves the heap as the first did, which made the names of the events it looked for.
    let log = vm.heap().collections();
    assert_eq!(
        log.iter()
            .map(|collection| collection.freed.len())
            .collect::<Vec<_>>(),
        [0, 0]
    );
    assert_eq!(after[1], after[0]);
}

#[test]
fn scripts_see_a_userdata_s_type_and_its_text_by_id() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local a, b = userdata('a'), userdata('b')
             say(f'{b}', f'{a}', f'{b}')
             setmetatable(a, {__name = 'Point'})
             say(f'{a}', a == a, a == b, a is a)
             local t = {}
             t[a], t[b], t[(a, 1)] = 'first', 'second', 'tuple'
             say(t[a], t[b], t[(a, 1)], t[(b, 1)])"
        ),
        [
            "userdata: #1 userdata: #2 userdata: #1",
            "Point: #2 true false true",
            "first second tuple nil"
        ]
    );
}

#[test]
fn an_object_id_s_entry_goes_when_its_userdata_is_freed() {
    let mut heap = Heap::with_seed(0);
    let userdata = new_userdata(&mut heap, "named", 0);
    assert_eq!(heap.object_id(Value::Userdata(userdata)), Ok(Some(1)));
    assert_eq!(heap.bytes(), 64 + 32);
    heap.release(Value::Userdata(userdata)).expect("a release");
    assert_eq!(heap.bytes(), 0);
}

#[test]
fn a_userdata_without_a_metatable_raises_the_errors_of_lua() {
    let mut vm = state();
    for (source, error) in [
        ("return userdata('u').x", Error::NotIndexable("userdata")),
        ("userdata('u').x = 1", Error::NotIndexable("userdata")),
        ("return #userdata('u')", Error::Length("userdata")),
        ("userdata('u')()", Error::NotCallable("userdata")),
    ] {
        assert_eq!(run_in(&mut vm, source), Err(error), "{source}");
    }
    assert_eq!(
        says(
            &mut vm,
            "local u = userdata('u') if u then say('true') end say(u == userdata('u'))"
        ),
        ["true", "false"]
    );
}

#[test]
fn a_userdata_runs_the_metamethods_of_its_own_metatable() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local meta = {
               __index = function(u, k) return k + '!' end,
               __newindex = function(u, k, v) say('set', k, v) end,
               __call = function(u, x) return x * 2 end,
               __add = function(a, b) return 'added' end,
               __len = function(u) return 42 end,
               __eq = function(a, b) say('eq') return true end,
               __lt = function(a, b) return true end,
               __unm = function(u) return 'negated' end,
               __bool = function(u) return false end,
               __contains = function(u, k) return k == 'in' end,
               __close = function(u) say('closed') end,
             }
             local a, b = setmetatable(userdata('a'), meta), setmetatable(userdata('b'), meta)
             say(a.name, a(21), a + 1, 1 + a, #a, -a)
             a.size = 3
             say(a == b, a != b, a < b, b > a, 'in' in a, 'out' in a)
             if a then say('true') else say('false') end
             say([a] == [b], (a,) == (b,))
             do local closing <close> = a end"
        ),
        [
            "name! 42 added added 42 negated",
            "set size 3",
            "eq",
            "eq",
            "true false true true true false",
            "false",
            "eq",
            "eq",
            "true true",
            "closed",
        ]
    );
}

#[test]
fn a_userdata_and_a_table_are_never_equal_by_eq() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local meta = {__eq = function() say('eq') return true end}
             local u, t = setmetatable(userdata('u'), meta), setmetatable({}, meta)
             say(u == t, t == u, [u] == [t])"
        ),
        ["false false false"]
    );
}

#[test]
fn a_userdata_s_finalizer_runs_once_when_its_count_reaches_zero() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local u = setmetatable(userdata('window', 1), {__gc = function(u) say('gc', u) end})
             setuservalue(u, 0, {})
             u = nil
             say('after')"
        ),
        ["gc window", "after"]
    );
    assert_eq!(says(&mut vm, "collect() collect()"), Vec::<String>::new());
}

#[test]
fn a_userdata_whose_metatable_gains_gc_later_is_not_marked() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local meta = {}
             local u = setmetatable(userdata('late'), meta)
             meta.__gc = function(u) say('gc', u) end
             u = nil
             local v = setmetatable(userdata('again'), meta)
             setmetatable(v, meta)
             v = nil
             say('after')"
        ),
        ["gc again", "after"]
    );
}

#[test]
fn a_loop_through_a_userdata_s_user_values_is_freed_by_a_collection_and_finalized_once() {
    let mut vm = state();
    let mut after = Vec::new();
    for run in 0..2 {
        assert_eq!(
            says(
                &mut vm,
                "local function make()
                   local u = setmetatable(userdata('loop', 2), {__gc = function(u) say('gc', u) end})
                   local holder = {u = u}
                   setuservalue(u, 1, holder)
                 end
                 make()
                 say('made')
                 collect()
                 say('collected once')
                 collect()
                 say('collected twice')"
            ),
            ["made", "gc loop", "collected once", "collected twice"]
        );
        // The first collection finds the loop and queues the finalizer, which keeps the loop
        // alive; the second frees it.
        let log = vm.heap().collections();
        assert_eq!(log.len(), 3 * run + 2);
        assert_eq!(log[3 * run].freed, []);
        assert!(
            log[3 * run + 1]
                .freed
                .iter()
                .any(|object| matches!(object, Collectable::Userdata(_)))
        );
        vm.heap_mut().collect().expect("a collection");
        after.push(vm.heap().bytes());
    }
    // The metatable and its finalizer went with the loop, so the second run leaves the heap as the
    // first did, which made the name of `__gc` and room in the lists of marks and finalizers.
    assert_eq!(after[1], after[0]);
}

#[test]
fn a_loop_through_an_unmarked_userdata_is_freed_by_one_collection() {
    let mut vm = state();
    says(
        &mut vm,
        "local function make()
           local u = userdata('plain', 1)
           setuservalue(u, 0, {u = u})
           say(f'{u}')
         end
         make()
         collect()",
    );
    let log = vm.heap().collections();
    assert_eq!(log.len(), 1);
    let freed: Vec<String> = log[0].freed.iter().map(ToString::to_string).collect();
    assert_eq!(freed.len(), 2);
    assert!(freed[0].starts_with("table "), "{freed:?}");
    assert!(freed[1].starts_with("userdata "), "{freed:?}");
}

#[test]
fn a_userdata_that_its_metatable_reaches_is_freed_with_the_loop() {
    let mut vm = state();
    says(
        &mut vm,
        "local function make()
           local meta = {}
           meta.instance = setmetatable(userdata('in its metatable'), meta)
         end
         make()
         collect()",
    );
    let log = vm.heap().collections();
    let kinds: Vec<String> = log[0]
        .freed
        .iter()
        .map(|object| {
            object
                .to_string()
                .split(' ')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(kinds, ["table", "userdata"]);
}

#[test]
fn dropping_the_state_finalizes_a_marked_userdata_still_held() {
    let mut vm = state();
    says(
        &mut vm,
        "global kept = setmetatable(userdata('kept'), {__gc = function(u) say('gc', u) end})",
    );
    drop(vm);
    assert_eq!(SAID.with_borrow_mut(std::mem::take), ["gc kept"]);
}

#[test]
fn a_weak_table_lets_go_of_a_userdata_that_nothing_else_holds() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "local values = setmetatable({}, {__mode = 'v'})
             local keys = setmetatable({}, {__mode = 'k'})
             local u = userdata('weak')
             values[0], keys[u] = u, true
             say(entries(values), entries(keys), values[0] == u, keys[u])
             u = nil
             say(entries(values), entries(keys), values[0])"
        ),
        ["1 1 true true", "0 0 nil"]
    );
}

#[test]
fn a_userdata_being_finalized_leaves_the_tables_of_weak_values() {
    let mut vm = state();
    assert_eq!(
        says(
            &mut vm,
            "global values = setmetatable({}, {__mode = 'v'})
             local function make()
               local u = setmetatable(userdata('weak', 1), {
                 __gc = function(u) say('gc', u, entries(values)) end,
               })
               setuservalue(u, 0, {u = u})
               values[0] = u
             end
             make()
             collect()
             say(entries(values))"
        ),
        ["gc weak 0", "0"]
    );
}
