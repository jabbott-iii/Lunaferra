//! Hostile scripts against the limits a host sets on a state (ADR-0014: the VM is the sandbox).
//! Each limit stops a script one unit past it, in a plain call and inside `pcall`, `xpcall`, and a
//! metamethod. A limit's error passes every protected call with no message handler and no `__close`
//! run for it. Endless loops, deep recursion, a growing string, keys crafted to collide, and a
//! pattern that backtracks without end are each stopped. Before the memory limit stops a script, a loop collection runs. The instruction limit
//! counts each call from the host on its own, finalizers included (ADR-0021: instructions are
//! limited per call), and the finalizers a limit stops wait for the next collection, or are
//! skipped with a warning when the state is dropped (ADR-0059: no Lua code runs after a limit stops
//! a call). The source length limits `Lua::load` and `load`. Every allocation, in scripts and from
//! the host, stops at the memory limit. Inside a coroutine, which `coroutine.resume` or a function
//! of `coroutine.wrap` runs, each limit stops a script one unit past it too, and its error passes
//! the resume to the host.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra::{
    Collectable, Error, Function, Gc, Limit, Limits, Lua, Options, Table, Thread, UserData,
    UserDataMethods, Value,
};
use lunaferra_vm::{Arenas, Heap};

/// The hash seed of every state here, so that runs repeat and keys can be crafted to collide.
const SEED: u64 = 3;

/// What each context's function does: it makes 65 tables and runs a loop.
const WORK: &str = "local t = {} for i = 0, 64 do t[i] = {i} end";

/// Returns a new state with [`SEED`], whose loop collections run only when the host or the memory
/// limit runs one, so that the tests see exactly when they run.
fn state() -> Lua {
    let options = Options::default().hash_seed(SEED).gc(Gc {
        pause: 100,
        automatic: false,
    });
    Lua::new(options).expect("a state")
}

/// Returns a list that `lua`'s output sink fills.
fn printed(lua: &mut Lua) -> Rc<RefCell<Vec<u8>>> {
    let printed: Rc<RefCell<Vec<u8>>> = Rc::default();
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
    printed
}

/// Returns a list that `lua`'s warning sink fills, one warning to an entry.
fn warned(lua: &mut Lua) -> Rc<RefCell<Vec<Vec<u8>>>> {
    let warned: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
    let sink = Rc::clone(&warned);
    lua.set_warning_sink(move |text| sink.borrow_mut().push(text.to_vec()));
    warned
}

/// Returns the global `name` of `lua`, read with no limits.
fn global<T: lunaferra::FromLua>(lua: &mut Lua, name: &str) -> T {
    lua.set_limits(Limits::default());
    let globals = lua.globals().expect("the globals");
    globals.raw_get(lua, name).expect("the global converts")
}

/// Returns the function `source` compiles to in `lua`.
fn function(lua: &mut Lua, source: &str) -> Function {
    lua.load(source)
        .into_function()
        .expect("the chunk compiles")
}

/// Returns the bytes `lua` counts, after a loop collection.
fn bytes(lua: &mut Lua) -> u64 {
    lua.record_collections();
    lua.collect().expect("a collection");
    let after = lua
        .collections()
        .last()
        .expect("the collection's entry")
        .after;
    lua.record_collections();
    after
}

/// Returns the least limit above `low` and up to `high` at which `passes` holds, by bisection,
/// after checking that it fails at `low` and holds at `high`.
fn least(mut low: u64, mut high: u64, passes: impl Fn(u64) -> bool) -> u64 {
    assert!(!passes(low), "the search starts where the script fails");
    assert!(passes(high), "the search ends where the script runs");
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if passes(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// A way for the host to call `work`, a function that does [`WORK`] and returns `true`, such that
/// the only Lua code the call runs is `work`'s and, for a metamethod, the metamethod's.
#[derive(Clone, Copy, Debug)]
enum Context {
    /// `work` by itself.
    Plain,
    /// `pcall(work)`.
    Pcall,
    /// `xpcall(work, print)`, whose message handler would print the error.
    Xpcall,
    /// `tostring(object)`, whose `__tostring` metamethod calls `work` and returns `done`.
    Metamethod,
    /// `coroutine.resume(co)`, whose coroutine `co` runs `work`.
    Resume,
    /// `wrapped()`, a function that `coroutine.wrap(work)` made.
    Wrap,
}

impl Context {
    /// Every context.
    const ALL: [Self; 6] = [
        Self::Plain,
        Self::Pcall,
        Self::Xpcall,
        Self::Metamethod,
        Self::Resume,
        Self::Wrap,
    ];

    /// Calls `work` in this context in a new state under `limits`, and returns the state, what it
    /// printed, and whether the call ran to its end.
    fn run(self, limits: Limits) -> (Lua, Rc<RefCell<Vec<u8>>>, Result<bool, Error>) {
        let mut lua = state();
        let printed = printed(&mut lua);
        let (work, object, co, wrapped): (Function, Table, Thread, Function) = lua
            .load(&format!(
                "local function work() {WORK} return true end\n\
                 return work, setmetatable({{}}, {{__tostring = function()\n\
                 if work() then return 'done' end end}}), coroutine.create(work), \
                 coroutine.wrap(work)"
            ))
            .eval()
            .expect("the chunk runs");
        let resume: Function = lua
            .load("return coroutine.resume")
            .eval()
            .expect("the chunk runs");
        let pcall: Function = global(&mut lua, "pcall");
        let xpcall: Function = global(&mut lua, "xpcall");
        let print: Function = global(&mut lua, "print");
        let tostring: Function = global(&mut lua, "tostring");
        lua.set_limits(limits);
        let ran = match self {
            Self::Plain => work.call(&mut lua, ()),
            Self::Pcall => pcall.call(&mut lua, Value::Function(work)),
            Self::Xpcall => xpcall.call(&mut lua, (Value::Function(work), Value::Function(print))),
            Self::Metamethod => tostring
                .call(&mut lua, Value::Table(object))
                .map(|text: String| text == "done"),
            Self::Resume => resume
                .call(&mut lua, Value::Thread(co))
                .map(|(resumed, done): (bool, bool)| resumed && done),
            Self::Wrap => wrapped.call(&mut lua, ()),
        };
        (lua, printed, ran)
    }
}

#[test]
fn the_instruction_limit_stops_a_script_one_instruction_past_it_in_each_context() {
    for context in Context::ALL {
        let instructions = |limit| Limits::default().instructions(limit);
        let limit = least(0, 1 << 20, |limit| {
            context.run(instructions(limit)).2 == Ok(true)
        });
        let (_, printed, ran) = context.run(instructions(limit - 1));
        assert_eq!(
            ran,
            Err(Error::Limit(Limit::Instructions(limit - 1))),
            "{context:?}"
        );
        // `xpcall`'s message handler didn't run for the limit's error.
        assert_eq!(printed.borrow().as_slice(), b"", "{context:?}");
    }
}

#[test]
fn the_memory_limit_stops_a_script_one_byte_past_it_in_each_context() {
    for context in Context::ALL {
        let memory = |limit| Limits::default().memory(limit);
        let limit = least(0, 1 << 32, |limit| context.run(memory(limit)).2 == Ok(true));
        let (_, printed, ran) = context.run(memory(limit - 1));
        assert_eq!(
            ran,
            Err(Error::Limit(Limit::Memory(limit - 1))),
            "{context:?}"
        );
        assert_eq!(printed.borrow().as_slice(), b"", "{context:?}");
    }
}

/// Runs `source` in a new state under `limits`, and returns what it printed and the error that
/// stopped it.
fn stopped(source: &str, limits: Limits) -> (Vec<u8>, Error) {
    let mut lua = state();
    let printed = printed(&mut lua);
    let script = function(&mut lua, source);
    lua.set_limits(limits);
    let error = script
        .call::<_, _, ()>(&mut lua, ())
        .expect_err("a limit stops the script");
    let printed = printed.borrow().clone();
    (printed, error)
}

#[test]
fn an_endless_loop_stops_at_the_instruction_limit_inside_each_protected_call_and_metamethod() {
    let limits = Limits::default().instructions(10_000);
    let stop = Error::Limit(Limit::Instructions(10_000));
    for source in [
        "while true do end",
        "pcall(function() while true do end end) print('caught')",
        // The message handler loops too, but it never runs.
        "xpcall(function() while true do end end, function() while true do end end) print('caught')",
        "xpcall(function() while true do end end, print)",
        "local p = setmetatable({}, {__index = function() while true do end end}) print(p.x)",
        "local p = setmetatable({}, {__add = function() while true do end end}) pcall(function() return p + 1 end)",
        // No `__close` runs for the limit's error.
        "do local c <close> = setmetatable({}, {__close = print}) while true do end end",
        "pcall(function() local c <close> = setmetatable({}, {__close = print}) while true do end end)",
        // A recursion that would end in `stack overflow` stops at the limit first.
        "local function f() return 1 + f() end pcall(f)",
        // The limit's error passes each resume, and no `__close` of the coroutine runs for it.
        "print(coroutine.resume(coroutine.create(function() while true do end end)))",
        "print(pcall(coroutine.wrap(function() local c <close> = setmetatable({}, {__close = print}) \
         while true do end end)))",
    ] {
        assert_eq!(
            stopped(source, limits),
            (Vec::new(), stop.clone()),
            "{source}"
        );
    }
}

#[test]
fn endless_growth_stops_at_the_memory_limit_inside_each_protected_call() {
    let mut lua = state();
    let limit = bytes(&mut lua) + 64 * 1024;
    let limits = Limits::default().memory(limit);
    let stop = Error::Limit(Limit::Memory(limit));
    for source in [
        // A table that grows without end.
        "local t, i = {}, 0 while true do t[i] = {} i = i + 1 end",
        "pcall(function() local t, i = {}, 0 while true do t[i] = {} i = i + 1 end end) print('caught')",
        // A string that doubles: strings are as long as memory allows.
        "local s = 'x' while true do s = s + s end",
        "xpcall(function() local s = 'x' while true do s = s + s end end, print)",
        // A recursion whose stack grows past the limit before `stack overflow`.
        "local function f() return 1 + f() end pcall(f) print('caught')",
        "local p = setmetatable({}, {__index = function() local l = [] while true do l = l + [0] * 64 end end}) print(p.x)",
        "do local c <close> = setmetatable({}, {__close = print}) local t, i = {}, 0 while true do t[i] = {} i = i + 1 end end",
        "print(coroutine.resume(coroutine.create(function() local s = 'x' while true do s = s + s end end)))",
    ] {
        assert_eq!(
            stopped(source, limits),
            (Vec::new(), stop.clone()),
            "{source}"
        );
    }
}

#[test]
fn work_units_inside_an_operation_stop_it_before_it_starts() {
    // A list of 100,000,000 elements would take 1.6 GB, but its work units pass the limit first.
    let (printed, error) = stopped(
        "print(pcall(function() return [0] * 100000000 end))",
        Limits::default().instructions(1000),
    );
    assert_eq!(
        (printed, error),
        (Vec::new(), Error::Limit(Limit::Instructions(1000)))
    );
    // Each element is one work unit: a repeat one element longer needs a limit one higher.
    let needs = |count: i64| {
        least(0, 1 << 20, |limit| {
            let mut lua = state();
            let repeat = function(&mut lua, &format!("return #([0] * {count})"));
            lua.set_limits(Limits::default().instructions(limit));
            repeat.call::<_, _, i64>(&mut lua, ()) == Ok(count)
        })
    };
    assert_eq!(needs(1001), needs(1000) + 1);
}

#[test]
fn a_backtracking_pattern_stops_at_the_instruction_limit_in_each_pattern_function() {
    // 25 optional `a`s, then 25 `a`s, against 24 `a`s: the matcher tries each of the 2^25 ways to
    // take or skip the optional ones at the first start alone, taking each first, as `?` does, and
    // finds no match.
    let calls = [
        "pcall(string.find, s, p)",
        "pcall(string.match, s, p)",
        "pcall(string.gmatch(s, p))",
        "pcall(string.gsub, s, p, '')",
    ];
    for call in calls {
        let source =
            format!("local s, p = ('a'):rep(24), ('a?'):rep(25) + ('a'):rep(25) print({call})");
        assert_eq!(
            stopped(&source, Limits::default().instructions(1_000_000)),
            (Vec::new(), Error::Limit(Limit::Instructions(1_000_000))),
            "{call}"
        );
    }
    // In 50 `a`s, the first way it tries, which takes every optional `a`, matches.
    let mut lua = state();
    let output = printed(&mut lua);
    let script = function(
        &mut lua,
        "local s = ('a'):rep(50) print(string.find(s, ('a?'):rep(25) + ('a'):rep(25)))",
    );
    lua.set_limits(Limits::default().instructions(1_000_000));
    assert_eq!(script.call::<_, _, ()>(&mut lua, ()), Ok(()));
    assert_eq!(*output.borrow(), b"0\t50\n");
}

/// Returns `count` short strings: when `collide` is set, strings whose hashes under [`SEED`] have
/// the low 8 bits 0, so that they share a main position in every hash part of up to 256 nodes;
/// otherwise, the first `count` strings of the same form, whose hashes spread them out.
fn keys(count: usize, collide: bool) -> Vec<Vec<u8>> {
    let mut heap = Heap::with_seed(SEED);
    let mut keys = Vec::new();
    for index in 0.. {
        let bytes = format!("key {index}").into_bytes();
        let string = heap.create_string(&bytes).expect("a string");
        let lunaferra_vm::Value::String(handle) = string else {
            unreachable!("a string is a string");
        };
        let hash = heap.string_hash(handle).expect("a hash");
        heap.release(string).expect("a release");
        if !collide || hash & 0xff == 0 {
            keys.push(bytes);
        }
        if keys.len() == count {
            break;
        }
    }
    keys
}

/// Stores each of `keys` in a table, then looks each up 10 times, in a new state under `limits`,
/// and returns whether the script ran to its end.
fn store_and_find(keys: &[Vec<u8>], limits: Limits) -> Result<bool, Error> {
    let mut lua = state();
    let list: Table = lua
        .load("return {...}")
        .args(keys.iter().map(|key| Value::String(key.clone())))
        .eval()
        .expect("the keys' table");
    let script = function(
        &mut lua,
        "local keys = ...\n\
         local t = {}\n\
         for _, k in ipairs(keys) do t[k] = true end\n\
         for round = 0, 9 do for _, k in ipairs(keys) do if not t[k] then return false end end end\n\
         return true",
    );
    lua.set_limits(limits);
    script.call(&mut lua, Value::Table(list))
}

#[test]
fn keys_crafted_to_collide_under_a_known_seed_stop_at_the_instruction_limit() {
    let spread = keys(200, false);
    let colliding = keys(200, true);
    let instructions = |limit| Limits::default().instructions(limit);
    // The least limit that 200 keys of a node each pass.
    let limit = least(0, 1 << 24, |limit| {
        store_and_find(&spread, instructions(limit)) == Ok(true)
    });
    // The same instructions with keys in one chain probe it on each store and lookup.
    assert_eq!(
        store_and_find(&colliding, instructions(limit)),
        Err(Error::Limit(Limit::Instructions(limit)))
    );
    assert_eq!(store_and_find(&colliding, Limits::default()), Ok(true));
}

#[test]
fn a_script_just_under_the_instruction_limit_runs_in_each_of_several_calls_in_a_row() {
    let source = "local s = 0 for i = 0, 1000 do s = s + i end return s == 499500";
    let limit = least(0, 1 << 20, |limit| {
        let mut lua = state();
        let script = function(&mut lua, source);
        lua.set_limits(Limits::default().instructions(limit));
        script.call(&mut lua, ()) == Ok(true)
    });
    let mut lua = state();
    let script = function(&mut lua, source);
    lua.set_limits(Limits::default().instructions(limit));
    for _ in 0..5 {
        assert_eq!(script.call(&mut lua, ()), Ok(true));
    }
    // One instruction less stops it, and the call after that counts from 0 again.
    lua.set_limits(Limits::default().instructions(limit - 1));
    assert_eq!(
        script.call::<_, _, bool>(&mut lua, ()),
        Err(Error::Limit(Limit::Instructions(limit - 1)))
    );
    lua.set_limits(Limits::default().instructions(limit));
    assert_eq!(script.call(&mut lua, ()), Ok(true));
    // `exec` and `eval` count from 0 at each call too.
    for _ in 0..3 {
        assert_eq!(lua.load(source).eval(), Ok(true));
    }
}

#[test]
fn a_script_whose_only_garbage_is_loops_runs_within_a_memory_limit_it_would_pass_without_the_collector()
 {
    let mut lua = state();
    let garbage = function(
        &mut lua,
        "for i = 0, 10000 do local t = {} t.self = t end return true",
    );
    let kept = function(
        &mut lua,
        "local all = {} for i = 0, 10000 do local t = {} t.self = t all[i] = t end return true",
    );
    let limit = bytes(&mut lua) + 64 * 1024;
    lua.set_limits(Limits::default().memory(limit));
    // Automatic collections are off, so only the memory limit runs the collections that free the
    // loops.
    assert_eq!(garbage.call(&mut lua, ()), Ok(true));
    let during = lua.collections().len();
    assert!(during > 1, "{during} collections");
    lua.collect().expect("a collection");
    let tables: usize = lua
        .collections()
        .iter()
        .map(|collection| {
            assert!(collection.before <= limit);
            collection
                .freed
                .iter()
                .filter(|object| matches!(object, Collectable::Table(_)))
                .count()
        })
        .sum();
    assert_eq!(tables, 10_000);
    // Kept alive, the same tables pass the limit.
    assert_eq!(
        kept.call::<_, _, bool>(&mut lua, ()),
        Err(Error::Limit(Limit::Memory(limit)))
    );
}

#[test]
fn a_collection_stopped_at_its_limit_holds_the_finalizers_left_for_the_next_collection() {
    let mut lua = state();
    let printed = printed(&mut lua);
    // Five objects in loops, marked in the order w, x, loop, y, z: a collection finalizes them in
    // the reverse order, and the finalizer of `loop` never ends.
    lua.load(
        "local function mark(name)\n\
         local t = setmetatable({}, {__gc = function()\n\
         print(name)\n\
         if name == 'loop' then while true do end end\n\
         end})\n\
         t.self = t\n\
         end\n\
         mark('w') mark('x') mark('loop') mark('y') mark('z')",
    )
    .exec()
    .expect("the chunk runs");
    lua.set_limits(Limits::default().instructions(10_000));
    assert_eq!(
        lua.collect(),
        Err(Error::Limit(Limit::Instructions(10_000)))
    );
    assert_eq!(printed.take(), b"z\ny\nloop\n");
    // The host's next call runs none of the finalizers left.
    lua.load(
        "print('call')\n\
         local e = setmetatable({}, {__gc = function() print('e') end})\n\
         e.self = e",
    )
    .exec()
    .expect("the chunk runs");
    assert_eq!(printed.take(), b"call\n");
    // The next collection runs them first, in order, then those it queues.
    lua.collect().expect("a collection");
    assert_eq!(printed.take(), b"x\nw\ne\n");
}

#[test]
fn a_finalizer_counts_against_the_call_it_runs_in() {
    let mut lua = state();
    lua.set_limits(Limits::default().instructions(10_000));
    let stop = Err(Error::Limit(Limit::Instructions(10_000)));
    // The table is garbage at once, and its finalizer runs at the next safe point.
    assert_eq!(
        lua.load("setmetatable({}, {__gc = function() while true do end end}) return true")
            .eval::<bool>(),
        stop
    );
    // The finalizer runs as the call returns: the call's results are dropped for the limit's
    // error.
    assert_eq!(
        lua.load(
            "local t = setmetatable({}, {__gc = function() while true do end end}) return true"
        )
        .eval::<bool>(),
        stop
    );
    // The same for an error the call raised: its value is dropped.
    assert_eq!(
        lua.load("local t = setmetatable({}, {__gc = function() while true do end end}) error({})")
            .exec(),
        stop.map(drop)
    );
    // The next call has its whole limit.
    assert_eq!(lua.load("return 1 + 1").eval(), Ok(2));
}

#[test]
fn a_limit_that_stops_the_finalizers_of_a_dropped_state_becomes_a_warning() {
    let mut lua = state();
    let printed = printed(&mut lua);
    let warned = warned(&mut lua);
    // Marked in the order `after`, then `loop`: dropping the state finalizes them in the reverse
    // order, and the loop stops the rest.
    lua.load(
        "local function mark(f) local t = setmetatable({}, {__gc = f}) t.self = t end\n\
         mark(function() print('after') end)\n\
         mark(function() while true do end end)",
    )
    .exec()
    .expect("the chunk runs");
    lua.set_limits(Limits::default().instructions(1000));
    drop(lua);
    assert_eq!(printed.borrow().as_slice(), b"");
    assert_eq!(
        warned.borrow().as_slice(),
        [b"error in __gc (instruction limit of 1000 reached in one call)".to_vec()]
    );
}

#[test]
fn the_source_length_limits_the_chunks_of_the_host_and_of_load() {
    let mut lua = state();
    let script = function(
        &mut lua,
        "local short, long = ...\n\
         local f = load(short)\n\
         local g, message = load(long)\n\
         local h, endless = load(function() return 'xx' end)\n\
         return f(), g == nil and h == nil, message, endless",
    );
    lua.set_limits(Limits::default().source_len(16));
    // 16 bytes are read; 17 aren't.
    assert_eq!(lua.load("return 1 + 2 + 3").eval(), Ok(6));
    assert_eq!(
        lua.load("return 1 + 2 + 34").exec(),
        Err(Error::Syntax(
            b"source of 17 bytes is longer than the limit of 16 bytes".to_vec()
        ))
    );
    // `load` returns `nil` and the message, and stops reading a reader that never ends.
    assert_eq!(
        script.call(&mut lua, ("return 1 + 2 + 3", "return 1 + 2 + 34")),
        Ok((
            6,
            true,
            "source of 17 bytes is longer than the limit of 16 bytes".to_owned(),
            "source of 18 bytes is longer than the limit of 16 bytes".to_owned(),
        ))
    );
}

#[test]
fn reading_a_source_counts_against_the_memory_limit() {
    let mut lua = state();
    let source = "x = 1 ".repeat(1000);
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "source", source.as_str())
        .expect("a store");
    let script = function(&mut lua, "return pcall(load, source)");
    let limit = bytes(&mut lua) + 4096;
    lua.set_limits(Limits::default().memory(limit));
    // Reading 6,000 bytes of source takes more than the 4,096 bytes left.
    assert_eq!(
        lua.load(&source).exec(),
        Err(Error::Limit(Limit::Memory(limit)))
    );
    assert_eq!(
        script.call::<_, _, bool>(&mut lua, ()),
        Err(Error::Limit(Limit::Memory(limit)))
    );
}

/// A userdata type with no methods.
#[derive(Debug)]
struct Plain;

impl UserData for Plain {
    const NAME: &'static str = "Plain";

    fn add_methods(_: &mut UserDataMethods<Self>) {}
}

#[test]
fn the_hosts_allocations_stop_at_the_memory_limit() {
    let mut lua = state();
    let work = function(&mut lua, "return 1");
    let limit = bytes(&mut lua);
    lua.set_limits(Limits::default().memory(limit));
    let stop = Error::Limit(Limit::Memory(limit));
    assert_eq!(lua.create_table().map(drop), Err(stop.clone()));
    assert_eq!(
        lua.create_function(|_, ()| Ok(())).map(drop),
        Err(stop.clone())
    );
    assert_eq!(lua.create_thread(&work).map(drop), Err(stop.clone()));
    assert_eq!(lua.create_userdata(Plain).map(drop), Err(stop.clone()));
    assert_eq!(lua.load("return {}").exec(), Err(stop));
}

/// Scripts that allocate without end, each kind of object in turn, so that some allocation of each
/// kind is the one the memory limit stops.
const GROWING: [&str; 6] = [
    // Tables, their array parts and nodes, cells, and closures.
    "local all, i = {}, 0\n\
     while true do local n = i all[i] = {n, k = function() return n end} i = i + 1 end",
    // Metatables that mark for finalization or make tables weak, and the IDs that `tostring`
    // shows.
    "local all, i = {}, 0\n\
     local gc, weak = {__gc = function() end}, {__mode = 'k'}\n\
     while true do\n\
     all[i] = setmetatable({}, gc)\n\
     all[i + 1] = setmetatable({}, weak)\n\
     all[i + 2] = tostring(all[i]) + tostring(all[i + 1])\n\
     i = i + 3\n\
     end",
    // Lists, tuples, and sets.
    "local all, i = {}, 0\n\
     while true do\n\
     local l = [i, i + 1]\n\
     all[i] = l + [i] * 3\n\
     all[i + 1] = (i, i + 1)\n\
     all[i + 2] = set(l) | set([i + 2])\n\
     all[i + 3] = l\n\
     i = i + 4\n\
     end",
    // Short and long strings.
    "local all, i, s = {}, 0, 'x'\n\
     while true do all[i] = tostring(i) all[i + 1] = s + tostring(i) s = s + 'y' i = i + 2 end",
    // Frames and protected calls nested deep.
    "local function f(n) return pcall(f, n + 1) end f(0)",
    // Varargs and multiple results.
    "local function g(...) return ... end\n\
     local all, i = {}, 0\n\
     while true do all[i] = {g(i, i, i, i, i, i, i, i, i, i, i, i)} i = i + 1 end",
];

#[test]
fn every_allocation_of_a_growing_script_stops_at_the_memory_limit() {
    for source in GROWING {
        for extra in 0..1024 {
            let mut lua = state();
            let script = function(&mut lua, source);
            let limit = bytes(&mut lua) + extra;
            lua.set_limits(Limits::default().memory(limit));
            assert_eq!(
                script.call::<_, _, ()>(&mut lua, ()),
                Err(Error::Limit(Limit::Memory(limit))),
                "{source} under {extra} bytes more"
            );
        }
    }
}

#[test]
fn a_limits_error_from_a_rust_function_passes_every_protected_call() {
    let mut lua = state();
    let stop = lua
        .create_function(|_, ()| -> Result<(), Error> { Err(Error::Limit(Limit::Instructions(5))) })
        .expect("a function");
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "stop", Value::Function(stop))
        .expect("a store");
    assert_eq!(
        lua.load("pcall(stop) error('caught')").exec(),
        Err(Error::Limit(Limit::Instructions(5)))
    );
    assert_eq!(
        Error::Limit(Limit::Instructions(5)).to_string(),
        "instruction limit of 5 reached in one call"
    );
    assert_eq!(
        Error::Limit(Limit::Memory(100)).to_string(),
        "memory limit of 100 bytes reached"
    );
}

#[test]
fn the_limits_a_state_is_made_with_hold_from_its_first_call() {
    let limits = Limits::default().instructions(1000).source_len(64);
    let mut lua = Lua::new(Options::default().hash_seed(SEED).limits(limits)).expect("a state");
    assert_eq!(lua.limits(), limits);
    assert_eq!(
        lua.load("while true do end").exec(),
        Err(Error::Limit(Limit::Instructions(1000)))
    );
    lua.set_limits(Limits::default());
    assert_eq!(lua.limits(), Limits::default());
    assert_eq!(
        lua.load("local n = 0 for i = 0, 2000 do n = n + 1 end return n")
            .eval(),
        Ok(2000)
    );
}
