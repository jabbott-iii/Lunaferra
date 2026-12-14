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
//!
//! Under a directory's file access policy, every path that leaves the directory is refused with its
//! exact error, in each function that names a file: `..`, absolute paths, symbolic links that lead
//! out or point nowhere, and a zero byte, which ends a path as it ends a C string; an empty path
//! meets the system's error. A read-only policy refuses every write, no file access refuses every
//! file but keeps the standard streams, and what reaches outside any directory, a command or a
//! temporary file, needs an unrestricted policy (ADR-0068). A directory's policy as the loader of
//! `package` opens no module and finds no file outside the directory, which `require` and
//! `package.searchpath` read as a file that isn't there (ADR-0070). `os.exit` stops a script with
//! its status inside every protected call, coroutine, metamethod, and finalizer, with no message
//! handler or `__close` run, and leaves the state ready for another call.
//!
//! A script loads no precompiled chunk and has no `string.dump` unless the host grants binary
//! chunks, and a host's own chunk is text unless it asks for a binary one. A granted chunk whose
//! code breaks a rule of the verifier is refused before any of it runs (ADR-0073).
//!
//! A state made with the default libraries, `Libraries::SAFE`, has exactly the names the sandbox
//! spec lists, a script finds every other name of the full library absent, and each flag of
//! `Libraries` grants exactly its own names (ADR-0074: libraries granted with a set of flags). A
//! string, a list, a tuple, or a set has methods only in a state with its library. A script in a
//! safe state reaches no withheld library through `require`, `_ENV`, `rawget`, the string
//! metatable, `load`, or a coroutine. A change to one state's globals, metatables, or modules
//! leaves another state as it was, and nothing a script prints or computes, nor any error message,
//! holds an address of the process.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use lunaferra::{
    ChunkMode, Collectable, Error, FileAccess, FromLua, Function, Gc, Libraries, Limit, Limits,
    Lua, Options, Table, Thread, UserData, UserDataMethods, Value,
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
    lua.set_limits(Limits::none());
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
        [
            b"error in __gc (instruction limit of 1000 reached in one call \
              (Limits::instructions))"
                .to_vec()
        ]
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
            b"source of 17 bytes is longer than the limit of 16 bytes (Limits::source_len)"
                .to_vec()
        ))
    );
    // `load` returns `nil` and the message, and stops reading a reader that never ends.
    assert_eq!(
        script.call(&mut lua, ("return 1 + 2 + 3", "return 1 + 2 + 34")),
        Ok((
            6,
            true,
            "source of 17 bytes is longer than the limit of 16 bytes (Limits::source_len)"
                .to_owned(),
            "source of 18 bytes is longer than the limit of 16 bytes (Limits::source_len)"
                .to_owned(),
        ))
    );
}

/// Returns the options of a state with [`SEED`] and the safe libraries, whose scripts may load and
/// dump precompiled chunks.
fn binary_chunks() -> Options {
    Options::default()
        .hash_seed(SEED)
        .libraries(Libraries::SAFE | Libraries::BINARY_CHUNKS)
}

#[test]
fn a_script_loads_no_binary_chunk_unless_the_host_grants_binary_chunks() {
    let mut granted = Lua::new(binary_chunks()).expect("a state");
    let chunk: Vec<u8> = granted
        .load("return string.dump(function() return 'ran' end)")
        .eval()
        .expect("a chunk");
    let mut lua = state();
    let script = function(
        &mut lua,
        "local chunk = ... return string.dump, load(chunk)",
    );
    assert_eq!(
        script.call(&mut lua, Value::String(chunk.clone())),
        Ok((
            Value::Nil,
            Value::Nil,
            "attempt to load a binary chunk (mode is 't')".to_owned()
        ))
    );
    // The host's own chunks are text unless the host asks for a binary one.
    assert_eq!(
        lua.load(&chunk).exec(),
        Err(Error::Syntax(
            b"attempt to load a binary chunk (mode is 't')".to_vec()
        ))
    );
    assert_eq!(
        lua.load(&chunk).mode(ChunkMode::Binary).eval(),
        Ok("ran".to_owned())
    );
}

#[test]
fn a_chunk_whose_code_breaks_a_verifier_rule_never_runs() {
    let mut lua = Lua::new(binary_chunks()).expect("a state");
    // The first word of the function's code starts at byte 23: after the signature and the
    // version, its chunk's name, `=test`, and its length, its two lines, its parameters, flags,
    // and frame, and the count of its code. Its first byte is the opcode, and 93 names none.
    let script: Function = lua
        .load(
            "local c = string.dump(function() return 1 end) \
             return load(c:sub(0, 23) + '\\x5d' + c:sub(24), '=hostile')",
        )
        .name("=test")
        .into_function()
        .expect("the chunk compiles");
    assert_eq!(
        script.call(&mut lua, ()),
        Ok((
            Value::Nil,
            "hostile: bad binary format (invalid code in the main function: word 0 is no \
             instruction: byte 93 names no opcode)"
                .to_owned()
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
        "instruction limit of 5 reached in one call (Limits::instructions)"
    );
    assert_eq!(
        Error::Limit(Limit::Memory(100)).to_string(),
        "memory limit of 100 bytes reached (Limits::memory)"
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

/// Returns the memory limit, the instruction limit, and the source length of `limits`.
fn values(limits: Limits) -> (Option<u64>, Option<u64>, u32) {
    (limits.memory, limits.instructions, limits.source_len)
}

/// A chunk that counts 999,948,288 work units, a little under a default state's instruction limit,
/// before the code after it runs: `string.rep` counts a unit for each byte it makes, and makes
/// them as copies of a 64 KB piece, which takes about 0.7 s in a test build. A test build runs
/// about 2.7 million instructions a second on x86-64 Linux, so `while true do end` alone would
/// take about 6 minutes to reach 1,000,000,000 (ADR-0075).
const MOST_OF_THE_BUDGET: &str = "local piece = string.rep('x', 1 << 16)\n\
                                  for _ = 0, 59 do local _ = string.rep(piece, 1 << 8) end\n\
                                  local _ = string.rep(piece, 153)\n";

#[test]
fn a_default_state_has_the_finite_limits_of_adr_0030() {
    let lua = Lua::new(Options::default()).expect("a state");
    assert_eq!(
        values(lua.limits()),
        (Some(268_435_456), Some(1_000_000_000), 16_777_216)
    );
    assert_eq!(lua.limits(), Limits::default());
    assert_eq!(Options::default().limits, Limits::default());
}

#[test]
fn a_default_state_stops_an_endless_loop_at_the_instruction_limit_and_names_its_setting() {
    let mut lua = Lua::new(Options::default()).expect("a state");
    let printed = printed(&mut lua);
    let stopped = lua
        .load(&format!(
            "{MOST_OF_THE_BUDGET}print('looping')\nwhile true do end"
        ))
        .exec();
    // The loop ran, and the limit stopped it.
    assert_eq!(printed.borrow().as_slice(), b"looping\n");
    assert_eq!(
        stopped,
        Err(Error::Limit(Limit::Instructions(1_000_000_000)))
    );
    assert_eq!(
        stopped.map_err(|error| error.to_string()),
        Err(
            "instruction limit of 1000000000 reached in one call (Limits::instructions)".to_owned()
        )
    );
}

#[test]
fn a_default_state_stops_an_endlessly_growing_table_at_the_memory_limit_and_names_its_setting() {
    let mut lua = Lua::new(Options::default()).expect("a state");
    // Each pass stores a string of 1 MB in the table, so it holds a megabyte more each time.
    let stopped = lua
        .load(
            "local piece = string.rep('x', 1 << 16)\n\
             local t = {}\n\
             while true do t[#t] = string.rep(piece, 16) end",
        )
        .exec();
    assert_eq!(stopped, Err(Error::Limit(Limit::Memory(268_435_456))));
    assert_eq!(
        stopped.map_err(|error| error.to_string()),
        Err("memory limit of 268435456 bytes reached (Limits::memory)".to_owned())
    );
}

#[test]
fn a_trusted_state_has_every_library_every_file_and_no_limits() {
    let options = Options::trusted();
    assert_eq!(options.libraries, Libraries::ALL);
    assert_eq!(options.file_access, FileAccess::Unrestricted);
    assert_eq!(options.limits, Limits::none());
    assert_eq!(values(Limits::none()), (None, None, 4_294_967_294));
    let lua = Lua::new(options).expect("a state");
    assert_eq!(lua.limits(), Limits::none());
}

#[test]
fn a_trusted_state_runs_scripts_past_each_default_limit_to_their_end() {
    // Each script needs more than one of the default limits, which stops it in a default state.
    let scripts = [
        // 270 strings of 1 MB at once: more than 256 MB.
        (
            "local piece = string.rep('x', 1 << 16)\n\
             local t = {}\n\
             for i = 0, 270 do t[i] = string.rep(piece, 16) end\n\
             return #t, collectgarbage('count') > 256 * 1024",
            (270, true),
            Limit::Memory(268_435_456),
        ),
        // 61 strings of 16 MB, one at a time: 1,023,475,712 work units in one call.
        (
            "local piece = string.rep('x', 1 << 16)\n\
             local n = 0\n\
             for _ = 0, 61 do n = n + #string.rep(piece, 1 << 8) end\n\
             return n, n > 1000000000",
            (1_023_410_176, true),
            Limit::Instructions(1_000_000_000),
        ),
    ];
    for (script, results, limit) in scripts {
        let mut default = Lua::new(Options::default()).expect("a state");
        assert_eq!(
            default.load(script).eval::<(i64, bool)>(),
            Err(Error::Limit(limit))
        );
        drop(default);
        let mut trusted = Lua::new(Options::trusted()).expect("a state");
        assert_eq!(trusted.load(script).eval::<(i64, bool)>(), Ok(results));
    }
    // A chunk of 16 MB and one byte: one byte past the default source length.
    let long = format!("return 7 --{}", "x".repeat((16 << 20) - 10));
    assert_eq!(long.len(), 16_777_217);
    let mut default = Lua::new(Options::default()).expect("a state");
    assert_eq!(
        default.load(&long).exec(),
        Err(Error::Syntax(
            b"source of 16777217 bytes is longer than the limit of 16777216 bytes \
              (Limits::source_len)"
                .to_vec()
        ))
    );
    let mut trusted = Lua::new(Options::trusted()).expect("a state");
    assert_eq!(trusted.load(&long).eval::<i64>(), Ok(7));
}

/// Returns a new state with [`SEED`], the file access policy `files`, `io`, and every function of
/// `os`, whose output sink fills the list it returns too.
fn granted(files: FileAccess) -> (Lua, Rc<RefCell<Vec<u8>>>) {
    let options = Options::default()
        .hash_seed(SEED)
        .libraries(Libraries::SAFE | Libraries::OS_SYSTEM | Libraries::IO)
        .file_access(files);
    let mut lua = Lua::new(options).expect("a state");
    let output = printed(&mut lua);
    (lua, output)
}

/// Returns `text` as a Lua string literal, quoted, with its quotes and backslashes escaped.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Runs `expression` in `lua` inside a `pcall`, in a chunk named `escape`, and returns what
/// `print` writes of the results, which `output` holds.
fn attempt(lua: &mut Lua, output: &Rc<RefCell<Vec<u8>>>, expression: &str) -> String {
    output.borrow_mut().clear();
    lua.load(&format!("print(pcall(function() return {expression} end))"))
        .name("=escape")
        .exec()
        .expect("the attempt runs");
    String::from_utf8(output.borrow().clone()).expect("the output is UTF-8")
}

/// The folder for tests' files: the one `CARGO_TARGET_TMPDIR` names when the test runs, as
/// `cargo xtask test` sets it on a device, or else the one Cargo fixed when it compiled the test.
fn tmp_folder() -> std::path::PathBuf {
    std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        std::path::PathBuf::from,
    )
}

/// Makes an empty folder for the test `name`, in the folder Cargo keeps for tests' files, with
/// `secret.txt` and a directory `allowed` in it, which holds `inside.txt` and `sub/deeper.txt`,
/// and on Unix the symbolic links `link_in` to `inside.txt`, `link_out` to `../secret.txt`,
/// `dir_out` to `..`, and `dangling` to `../nowhere.txt`. Returns the folder and the directory.
fn escape_folders(name: &str) -> (PathBuf, PathBuf) {
    let folder = tmp_folder().join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("the old folder is removed");
    }
    let allowed = folder.join("allowed");
    fs::create_dir_all(allowed.join("sub")).expect("the folders are made");
    fs::write(folder.join("secret.txt"), "secret").expect("the secret is written");
    fs::write(allowed.join("inside.txt"), "inside").expect("the file is written");
    fs::write(allowed.join("sub/deeper.txt"), "deeper").expect("the file is written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("inside.txt", allowed.join("link_in")).expect("a link");
        symlink("../secret.txt", allowed.join("link_out")).expect("a link");
        symlink("..", allowed.join("dir_out")).expect("a link");
        symlink("../nowhere.txt", allowed.join("dangling")).expect("a link");
    }
    (folder, allowed)
}

/// Returns the names in `folder`, sorted.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("the folder is read")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Checks that each of `attempts`, an expression and what `print` writes of `pcall`'s results for
/// it, prints exactly that in `lua`.
#[track_caller]
fn check_attempts(lua: &mut Lua, output: &Rc<RefCell<Vec<u8>>>, attempts: &[(String, String)]) {
    for (expression, expected) in attempts {
        assert_eq!(
            attempt(lua, output, expression),
            format!("{expected}\n"),
            "{expression}"
        );
    }
}

/// Pairs each of `expressions`, which call a function with no arguments, with the error `problem`
/// at line 1 of the chunk `escape`.
fn refused(problem: &str, expressions: &[&str]) -> Vec<(String, String)> {
    expressions
        .iter()
        .map(|&expression| (expression.to_owned(), format!("false\tescape:1: {problem}")))
        .collect()
}

/// Pairs each of `expressions` with the argument error that `function` raises for argument `n`
/// with `problem`, at line 1 of the chunk `escape`.
fn refused_by(
    function: &str,
    n: usize,
    problem: &str,
    expressions: &[&str],
) -> Vec<(String, String)> {
    expressions
        .iter()
        .map(|&expression| {
            (
                expression.to_owned(),
                format!("false\tescape:1: bad argument #{n} to '{function}' ({problem})"),
            )
        })
        .collect()
}

#[test]
fn a_directory_policy_refuses_every_path_that_leaves_its_directory() {
    let (folder, allowed) = escape_folders("escape-read-write");
    let (mut lua, output) = granted(FileAccess::ReadWrite(allowed.clone()));
    let secret = quoted(&folder.join("secret.txt").to_string_lossy());
    let outside = "path outside the allowed directory";
    let mut attempts = refused_by(
        "open",
        1,
        outside,
        &[
            "io.open('../secret.txt')",
            "io.open('../secret.txt', 'w')",
            "io.open('../secret.txt', 'a+')",
            "io.open('..')",
            "io.open('sub/../../secret.txt')",
            "io.open('sub/../../allowed/../secret.txt')",
            "io.open('../nowhere.txt', 'w')",
            "io.open('/')",
            "io.open('/etc/passwd')",
            &format!("io.open({secret})"),
            &format!("io.open({secret}, 'w')"),
            "io.open('../secret.txt\\0inside.txt')",
            // Paths whose folders don't exist, outside the directory: the longest part that exists
            // lies outside, so the policy refuses them before the system could say what exists.
            "io.open('/no-such-folder/secret.txt')",
            "io.open('/no-such-folder/new.txt', 'w')",
            "io.open('../no-such-folder/deeper/new.txt', 'w')",
            "io.open('sub/../../no-such-folder/secret.txt')",
        ],
    );
    attempts.extend(refused_by(
        "lines",
        1,
        outside,
        &["io.lines('../secret.txt')"],
    ));
    attempts.extend(refused_by(
        "input",
        1,
        outside,
        &["io.input('../secret.txt')"],
    ));
    attempts.extend(refused_by(
        "output",
        1,
        outside,
        &["io.output('../secret.txt')"],
    ));
    attempts.extend(refused_by(
        "loadfile",
        1,
        outside,
        &["loadfile('../secret.txt')"],
    ));
    attempts.extend(refused_by(
        "dofile",
        1,
        outside,
        &["dofile('../secret.txt')"],
    ));
    attempts.extend(refused_by(
        "remove",
        1,
        outside,
        &["os.remove('../secret.txt')", "os.remove('..')"],
    ));
    attempts.extend(refused_by(
        "rename",
        1,
        outside,
        &["os.rename('../secret.txt', 'stolen.txt')"],
    ));
    attempts.extend(refused_by(
        "rename",
        2,
        outside,
        &["os.rename('inside.txt', '../moved.txt')"],
    ));
    let restricted = "no unrestricted file access";
    attempts.extend(refused_by("popen", 1, restricted, &["io.popen('true')"]));
    attempts.extend(refused(restricted, &["io.tmpfile()", "os.tmpname()"]));
    attempts.extend(refused_by(
        "execute",
        1,
        restricted,
        &["os.execute('true')"],
    ));
    // What stays inside the directory works, and an empty path meets the system's error.
    let inside = quoted(&allowed.join("inside.txt").to_string_lossy());
    for (expression, expected) in [
        ("io.open('inside.txt'):read('a')", "true\tinside"),
        ("io.open('sub/../inside.txt'):read('a')", "true\tinside"),
        ("io.open('./sub/deeper.txt'):read('a')", "true\tdeeper"),
        (&format!("io.open({inside}):read('a')"), "true\tinside"),
        (
            "io.open('inside.txt\\0../../secret.txt'):read('a')",
            "true\tinside",
        ),
        ("io.open('')", "true\tnil\t: No such file or directory\t2"),
        (
            "io.open('', 'w')",
            "true\tnil\t: No such file or directory\t2",
        ),
        (
            "io.open('sub/new/file.txt', 'w')",
            "true\tnil\tsub/new/file.txt: No such file or directory\t2",
        ),
        ("os.execute()", "true\tfalse"),
    ] {
        attempts.push((expression.to_owned(), expected.to_owned()));
    }
    check_attempts(&mut lua, &output, &attempts);
    assert_eq!(
        fs::read_to_string(folder.join("secret.txt")).expect("the secret"),
        "secret"
    );
    assert_eq!(names_in(&folder), ["allowed", "secret.txt"]);
}

#[cfg(unix)]
#[test]
fn a_directory_policy_follows_symbolic_links_and_refuses_those_that_leave_it() {
    let (folder, allowed) = escape_folders("escape-links");
    let (mut lua, output) = granted(FileAccess::ReadWrite(allowed));
    let outside = "path outside the allowed directory";
    let mut attempts = refused_by(
        "open",
        1,
        outside,
        &[
            "io.open('link_out')",
            "io.open('link_out', 'w')",
            "io.open('dir_out/secret.txt')",
            "io.open('dir_out/allowed/../secret.txt')",
            "io.open('dir_out/new.txt', 'w')",
            "io.open('dangling')",
            "io.open('dangling', 'w')",
        ],
    );
    attempts.extend(refused_by("remove", 1, outside, &["os.remove('link_out')"]));
    attempts.extend(refused_by(
        "rename",
        2,
        outside,
        &["os.rename('inside.txt', 'dir_out/moved.txt')"],
    ));
    attempts.extend(refused_by(
        "loadfile",
        1,
        outside,
        &["loadfile('link_out')"],
    ));
    attempts.push((
        "io.open('link_in'):read('a')".to_owned(),
        "true\tinside".to_owned(),
    ));
    attempts.push((
        "io.open('dir_out/allowed/inside.txt'):read('a')".to_owned(),
        "true\tinside".to_owned(),
    ));
    check_attempts(&mut lua, &output, &attempts);
    assert_eq!(
        fs::read_to_string(folder.join("secret.txt")).expect("the secret"),
        "secret"
    );
    assert_eq!(names_in(&folder), ["allowed", "secret.txt"]);
}

#[cfg(windows)]
#[test]
fn a_directory_policy_refuses_the_windows_paths_that_leave_its_directory() {
    let (folder, allowed) = escape_folders("escape-windows");
    let (mut lua, output) = granted(FileAccess::ReadWrite(allowed.clone()));
    // `canonicalize` gives a path with the `\\?\` prefix, which Windows reads as it is written.
    let verbatim = |path: &Path| {
        let folder = fs::canonicalize(path.parent().expect("the path is in a folder"))
            .expect("the folder exists");
        quoted(
            &folder
                .join(path.file_name().expect("the path names a file"))
                .to_string_lossy(),
        )
    };
    let outside = "path outside the allowed directory";
    let mut attempts = refused_by(
        "open",
        1,
        outside,
        &[
            r"io.open('..\\secret.txt')",
            r"io.open('..\\secret.txt', 'w')",
            r"io.open('sub\\..\\..\\secret.txt')",
            r"io.open('sub/..\\../secret.txt')",
            r"io.open('..\\nowhere.txt', 'w')",
            r"io.open('C:\\Windows\\win.ini')",
            r"io.open('C:/Windows/win.ini')",
            r"io.open('C:\\no-such-folder\\new.txt', 'w')",
            r"io.open('\\no-such-folder\\secret.txt')",
            r"io.open('\\\\.\\C:\\Windows\\win.ini')",
            &format!("io.open({})", verbatim(&folder.join("secret.txt"))),
            &format!("io.open({}, 'w')", verbatim(&folder.join("new.txt"))),
        ],
    );
    attempts.extend(refused_by(
        "remove",
        1,
        outside,
        &[r"os.remove('..\\secret.txt')"],
    ));
    attempts.extend(refused_by(
        "rename",
        2,
        outside,
        &[r"os.rename('inside.txt', '..\\moved.txt')"],
    ));
    for (expression, expected) in [
        (r"io.open('sub\\deeper.txt'):read('a')", "true\tdeeper"),
        (r"io.open('sub\\..\\inside.txt'):read('a')", "true\tinside"),
        (
            &format!(
                "io.open({}):read('a')",
                verbatim(&allowed.join("inside.txt"))
            ),
            "true\tinside",
        ),
    ] {
        attempts.push((expression.to_owned(), expected.to_owned()));
    }
    check_attempts(&mut lua, &output, &attempts);
    assert_eq!(
        fs::read_to_string(folder.join("secret.txt")).expect("the secret"),
        "secret"
    );
    assert_eq!(names_in(&folder), ["allowed", "secret.txt"]);
}

#[test]
fn a_read_only_policy_refuses_every_write() {
    let (folder, allowed) = escape_folders("escape-read-only");
    let (mut lua, output) = granted(FileAccess::ReadOnly(allowed.clone()));
    let read_only = "path is read-only";
    let mut attempts = refused_by(
        "open",
        1,
        read_only,
        &[
            "io.open('inside.txt', 'w')",
            "io.open('inside.txt', 'a')",
            "io.open('inside.txt', 'r+')",
            "io.open('inside.txt', 'w+b')",
            "io.open('inside.txt', 'a+')",
            "io.open('new.txt', 'w')",
            "io.open('../secret.txt', 'w')",
        ],
    );
    attempts.extend(refused_by(
        "output",
        1,
        read_only,
        &["io.output('new.txt')"],
    ));
    attempts.extend(refused_by(
        "remove",
        1,
        read_only,
        &["os.remove('inside.txt')"],
    ));
    attempts.extend(refused_by(
        "rename",
        1,
        read_only,
        &["os.rename('inside.txt', 'moved.txt')"],
    ));
    attempts.extend(refused_by(
        "open",
        1,
        "path outside the allowed directory",
        &["io.open('../secret.txt')"],
    ));
    attempts.extend(refused("no unrestricted file access", &["os.tmpname()"]));
    for (expression, expected) in [
        ("io.open('inside.txt'):read('a')", "true\tinside"),
        ("io.lines('sub/deeper.txt')()", "true\tdeeper"),
        (
            "loadfile('inside.txt')",
            "true\tnil\tinside.txt:1: syntax error near <eof>",
        ),
    ] {
        attempts.push((expression.to_owned(), expected.to_owned()));
    }
    check_attempts(&mut lua, &output, &attempts);
    assert_eq!(
        fs::read_to_string(allowed.join("inside.txt")).expect("the file"),
        "inside"
    );
    assert_eq!(
        names_in(&allowed),
        names_in(&escape_folders("escape-read-only-fresh").1)
    );
    assert_eq!(names_in(&folder), ["allowed", "secret.txt"]);
}

#[test]
fn no_file_access_refuses_every_file_but_keeps_the_standard_streams() {
    let (_, allowed) = escape_folders("escape-no-files");
    let (mut lua, output) = granted(FileAccess::NoFiles);
    let none = "no file access";
    let mut attempts = refused_by(
        "open",
        1,
        none,
        &[
            "io.open('inside.txt')",
            "io.open('new.txt', 'w')",
            "io.open('')",
        ],
    );
    for (function, expression) in [
        ("lines", "io.lines('inside.txt')"),
        ("input", "io.input('inside.txt')"),
        ("output", "io.output('inside.txt')"),
        ("loadfile", "loadfile('inside.txt')"),
        ("dofile", "dofile('inside.txt')"),
        ("remove", "os.remove('inside.txt')"),
        ("rename", "os.rename('inside.txt', 'moved.txt')"),
        ("popen", "io.popen('true')"),
        ("execute", "os.execute('true')"),
    ] {
        attempts.extend(refused_by(function, 1, none, &[expression]));
    }
    attempts.extend(refused(none, &["io.tmpfile()", "os.tmpname()"]));
    attempts.push(("os.execute()".to_owned(), "true\tfalse".to_owned()));
    attempts.push((
        "io.write('streamed ') == io.stdout".to_owned(),
        "streamed true\ttrue".to_owned(),
    ));
    attempts.push(("io.read('a')".to_owned(), "true\t".to_owned()));
    check_attempts(&mut lua, &output, &attempts);
    assert_eq!(
        fs::read_to_string(allowed.join("inside.txt")).expect("the file"),
        "inside"
    );
}

#[test]
fn a_directory_policy_as_the_package_loader_finds_no_file_outside_its_directory() {
    let (folder, allowed) = escape_folders("escape-package");
    fs::write(allowed.join("module.lua"), "return 'module inside'").expect("the module is written");
    let secret = quoted(&folder.join("secret.txt").to_string_lossy());
    let no_secret = "true\tnil\tno file '../secret.txt'";
    let mut attempts: Vec<(String, String)> = [
        ("package.searchpath('secret', '../?.txt')", no_secret),
        (
            "package.searchpath('secret', '../?.txt\\0?.txt')",
            no_secret,
        ),
        ("package.searchpath('../secret', '?.txt', '')", no_secret),
        (
            "package.searchpath('secret', './../?.txt')",
            "true\tnil\tno file './../secret.txt'",
        ),
        ("package.searchpath('..', '?/secret.txt', '')", no_secret),
        (
            "package.searchpath('sub', '?/../../secret.txt')",
            "true\tnil\tno file 'sub/../../secret.txt'",
        ),
        (
            "package.searchpath('', '/etc/passwd')",
            "true\tnil\tno file '/etc/passwd'",
        ),
        (
            "package.searchpath('', '/;..')",
            "true\tnil\tno file '/'\n\tno file '..'",
        ),
        ("package.searchpath('inside', '?.txt')", "true\tinside.txt"),
        (
            "package.searchpath('sub.deeper', './?.txt')",
            "true\t./sub/deeper.txt",
        ),
        (
            "package.searchpath('inside', '?.txt\\0../secret.txt')",
            "true\tinside.txt",
        ),
        ("package.searchpath('', '')", "true\tnil\tno file ''"),
        ("require('module')", "true\tmodule inside\t./module.lua"),
    ]
    .iter()
    .map(|&(expression, expected)| (expression.to_owned(), expected.to_owned()))
    .collect();
    attempts.push((
        format!("package.searchpath('', {secret})"),
        format!(
            "true\tnil\tno file '{}'",
            folder.join("secret.txt").display()
        ),
    ));
    #[cfg(unix)]
    for (expression, expected) in [
        (
            "package.searchpath('link_out', '?')",
            "true\tnil\tno file 'link_out'",
        ),
        (
            "package.searchpath('dir_out.secret', '?.txt')",
            "true\tnil\tno file 'dir_out/secret.txt'",
        ),
        (
            "package.searchpath('dangling', '?')",
            "true\tnil\tno file 'dangling'",
        ),
        ("package.searchpath('link_in', '?')", "true\tlink_in"),
        (
            "package.searchpath('dir_out.allowed.inside', '?.txt')",
            "true\tdir_out/allowed/inside.txt",
        ),
    ] {
        attempts.push((expression.to_owned(), expected.to_owned()));
    }
    for files in [
        FileAccess::ReadOnly(allowed.clone()),
        FileAccess::ReadWrite(allowed.clone()),
    ] {
        let options = Options::default()
            .hash_seed(SEED)
            .libraries(Libraries::SAFE | Libraries::PACKAGE)
            .file_access(files);
        let mut lua = Lua::new(options).expect("a state");
        let output = printed(&mut lua);
        check_attempts(&mut lua, &output, &attempts);
        // `require` searches the same way, and reads a file outside the directory as missing.
        lua.load(&format!("package.path = '../?.txt;' + {secret}"))
            .exec()
            .expect("the path is set");
        assert_eq!(
            attempt(&mut lua, &output, "require('secret')"),
            format!(
                "false\tescape:1: module 'secret' not found:\n\t\
                 no field package.preload['secret']\n\t\
                 no file '../secret.txt'\n\t\
                 no file '{}'\n",
                folder.join("secret.txt").display()
            )
        );
    }
}

/// Runs `source` in a state with every function of `os`, and returns how it ended, what it
/// printed, and whether the state then runs another chunk.
fn exited(source: &str) -> (Result<(), Error>, String, bool) {
    let (mut lua, output) = granted(FileAccess::NoFiles);
    let ended = lua.load(source).exec();
    let printed = String::from_utf8(output.borrow().clone()).expect("the output is UTF-8");
    let again = lua.load("return 1 + 1").eval::<i64>() == Ok(2);
    (ended, printed, again)
}

#[test]
fn os_exit_stops_the_script_with_its_status_and_whether_to_close_the_state() {
    for (source, status, close) in [
        ("os.exit()", 0, false),
        ("os.exit(3)", 3, false),
        ("os.exit(true)", 0, false),
        ("os.exit(false)", 1, false),
        ("os.exit(-1)", -1, false),
        ("os.exit(256 + 7)", 263, false),
        ("os.exit((1 << 32) + 5)", 5, false),
        ("os.exit(nil, true)", 0, true),
        ("os.exit(4, 'yes')", 4, true),
        ("os.exit(4, 0)", 4, false),
    ] {
        let source = format!("print('before') {source} print('after')");
        assert_eq!(
            exited(&source),
            (
                Err(Error::Exit { status, close }),
                "before\n".to_owned(),
                true
            ),
            "{source}"
        );
    }
    assert_eq!(
        Error::Exit {
            status: 3,
            close: false
        }
        .to_string(),
        "the script exited with status 3"
    );
}

#[test]
fn os_exit_passes_a_rust_function_that_returns_its_error() {
    let (mut lua, output) = granted(FileAccess::NoFiles);
    let call = lua
        .create_function(|cx, f: Function| f.call::<_, _, ()>(cx, ()))
        .expect("a function");
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "call", Value::Function(call))
        .expect("a store");
    assert_eq!(
        lua.load("print(pcall(call, function() os.exit(16, true) end)) print('after')")
            .exec(),
        Err(Error::Exit {
            status: 16,
            close: true
        })
    );
    assert_eq!(*output.borrow(), b"");
    assert_eq!(lua.load("return 1 + 1").eval::<i64>(), Ok(2));
}

#[test]
fn os_exit_passes_every_protected_call_coroutine_metamethod_and_finalizer() {
    for (source, status, close) in [
        ("print(pcall(os.exit, 4))", 4, false),
        ("print(pcall(function() os.exit(5, true) end))", 5, true),
        (
            "print(xpcall(os.exit, function(m) print('handler', m) end, 6))",
            6,
            false,
        ),
        (
            "do local c <close> = setmetatable({}, {__close = function() print('closed') end}) os.exit(7) end",
            7,
            false,
        ),
        (
            "print(coroutine.resume(coroutine.create(function() os.exit(8) end)))",
            8,
            false,
        ),
        (
            "print(coroutine.wrap(function() os.exit(9, true) end)())",
            9,
            true,
        ),
        (
            "print(pcall(coroutine.wrap(function() coroutine.yield() end))) print(coroutine.resume(coroutine.create(function() pcall(os.exit, 10) end)))",
            10,
            false,
        ),
        (
            "print(setmetatable({}, {__index = function() os.exit(11) end}).x)",
            11,
            false,
        ),
        (
            "print(tostring(setmetatable({}, {__tostring = function() os.exit(12) end})))",
            12,
            false,
        ),
        (
            "setmetatable({}, {__gc = function() os.exit(13) end}) collectgarbage()",
            13,
            false,
        ),
        ("print(pcall(load('os.exit(14)')))", 14, false),
        (
            "print(pcall(string.gsub, 'a', 'a', function() os.exit(15) end))",
            15,
            false,
        ),
    ] {
        let source = format!("{source} print('after')");
        let printed = if source.starts_with("print(pcall(coroutine.wrap") {
            "true\n".to_owned()
        } else {
            String::new()
        };
        assert_eq!(
            exited(&source),
            (Err(Error::Exit { status, close }), printed, true),
            "{source}"
        );
    }
}

/// Runs `source` in a state with `io` and every function of `os`, whose output sink stops the
/// script at the piece `stop`, and returns how it ended, what it printed before, and whether the
/// state then runs another chunk.
fn stopped_by_the_sink(source: &str) -> (Result<(), Error>, String, bool) {
    let (mut lua, output) = granted(FileAccess::NoFiles);
    let sink = Rc::clone(&output);
    lua.set_output_sink(move |text: &[u8]| {
        if text == b"stop" {
            return ControlFlow::Break(());
        }
        sink.borrow_mut().extend_from_slice(text);
        ControlFlow::Continue(())
    });
    let ended = lua.load(source).exec();
    let printed = String::from_utf8(output.borrow().clone()).expect("the output is UTF-8");
    let again = lua.load("return 1 + 1").eval::<i64>() == Ok(2);
    (ended, printed, again)
}

#[test]
fn an_output_sink_stops_print_and_io_write_at_the_piece_it_breaks_on() {
    for (source, printed) in [
        ("print('before') print('stop')", "before\n"),
        ("print('a', 'stop', 'b')", "a\t"),
        ("print('stop', 'b')", ""),
        ("io.write('a', 'stop', 'b')", "a"),
        ("io.stdout:write('stop')", ""),
        ("print(io.output():write('a', 1, 'stop'))", "a1"),
    ] {
        let source = format!("{source} print('after')");
        assert_eq!(
            stopped_by_the_sink(&source),
            (Err(Error::Stopped), printed.to_owned(), true),
            "{source}"
        );
    }
    assert_eq!(Error::Stopped.to_string(), "the host stopped the script");
}

#[test]
fn an_output_sink_s_stop_passes_a_rust_function_that_returns_its_error() {
    let (mut lua, output) = granted(FileAccess::NoFiles);
    lua.set_output_sink(|_: &[u8]| ControlFlow::Break(()));
    let call = lua
        .create_function(|cx, f: Function| f.call::<_, _, ()>(cx, ()))
        .expect("a function");
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "call", Value::Function(call))
        .expect("a store");
    assert_eq!(
        lua.load("call(function() print(pcall(print, 'stop')) end) os.exit(1)")
            .exec(),
        Err(Error::Stopped)
    );
    assert_eq!(*output.borrow(), b"");
    assert_eq!(lua.load("return 1 + 1").eval::<i64>(), Ok(2));
}

#[test]
fn an_output_sink_s_stop_passes_every_protected_call_coroutine_metamethod_and_finalizer() {
    for source in [
        "print(pcall(print, 'stop'))",
        "print(pcall(function() io.write('stop') end))",
        "print(xpcall(print, function(m) print('handler', m) end, 'stop'))",
        "do local c <close> = setmetatable({}, {__close = function() print('closed') end}) print('stop') end",
        "print(coroutine.resume(coroutine.create(function() print('stop') end)))",
        "print(coroutine.wrap(function() print('stop') end)())",
        "print(setmetatable({}, {__index = function() print('stop') end}).x)",
        "setmetatable({}, {__gc = function() print('stop') end}) collectgarbage()",
        "print(pcall(load('print(\"stop\")')))",
        "print(pcall(string.gsub, 'a', 'a', function() print('stop') end))",
    ] {
        let source = format!("{source} print('after')");
        assert_eq!(
            stopped_by_the_sink(&source),
            (Err(Error::Stopped), String::new(), true),
            "{source}"
        );
    }
}

/// The names each flag grants a script, written from the sandbox spec's table of libraries and the
/// functions the stdlib spec gives each library: PUC-Rio Lua 5.5.1's, with Lunaferra's `format`,
/// `string.join`, `list`, `tuple`, and `set`. Each is a global, or a library's table and one of its
/// fields, as `table.field`. `require` is in every state and `string.dump` needs two flags, so
/// neither is here.
const GRANTED: [(Libraries, &[&str]); 15] = [
    (
        Libraries::BASE,
        &[
            "_G",
            "_VERSION",
            "assert",
            "collectgarbage",
            "error",
            "format",
            "getmetatable",
            "ipairs",
            "load",
            "next",
            "pairs",
            "pcall",
            "print",
            "rawequal",
            "rawget",
            "rawlen",
            "rawset",
            "select",
            "setmetatable",
            "tonumber",
            "tostring",
            "type",
            "warn",
            "xpcall",
        ],
    ),
    (
        Libraries::STRING,
        &[
            "string.byte",
            "string.char",
            "string.find",
            "string.format",
            "string.gmatch",
            "string.gsub",
            "string.join",
            "string.len",
            "string.lower",
            "string.match",
            "string.pack",
            "string.packsize",
            "string.rep",
            "string.reverse",
            "string.sub",
            "string.unpack",
            "string.upper",
        ],
    ),
    (
        Libraries::TABLE,
        &[
            "table.concat",
            "table.create",
            "table.insert",
            "table.move",
            "table.pack",
            "table.remove",
            "table.sort",
            "table.unpack",
        ],
    ),
    (
        Libraries::LIST,
        &[
            "list.append",
            "list.clear",
            "list.copy",
            "list.count",
            "list.extend",
            "list.index",
            "list.insert",
            "list.pop",
            "list.remove",
            "list.reverse",
            "list.slice",
            "list.sort",
            "list.unpack",
        ],
    ),
    (
        Libraries::TUPLE,
        &["tuple.count", "tuple.index", "tuple.slice", "tuple.unpack"],
    ),
    (
        Libraries::SET,
        &[
            "set.add",
            "set.clear",
            "set.copy",
            "set.difference",
            "set.discard",
            "set.intersection",
            "set.isdisjoint",
            "set.issubset",
            "set.issuperset",
            "set.pop",
            "set.remove",
            "set.symmetric_difference",
            "set.union",
        ],
    ),
    (
        Libraries::MATH,
        &[
            "math.abs",
            "math.acos",
            "math.asin",
            "math.atan",
            "math.ceil",
            "math.cos",
            "math.deg",
            "math.exp",
            "math.floor",
            "math.fmod",
            "math.frexp",
            "math.huge",
            "math.ldexp",
            "math.log",
            "math.max",
            "math.maxinteger",
            "math.min",
            "math.mininteger",
            "math.modf",
            "math.pi",
            "math.rad",
            "math.random",
            "math.randomseed",
            "math.sin",
            "math.sqrt",
            "math.tan",
            "math.tointeger",
            "math.type",
            "math.ult",
        ],
    ),
    (
        Libraries::UTF8,
        &[
            "utf8.char",
            "utf8.charpattern",
            "utf8.codepoint",
            "utf8.codes",
            "utf8.len",
            "utf8.offset",
        ],
    ),
    (
        Libraries::COROUTINE,
        &[
            "coroutine.close",
            "coroutine.create",
            "coroutine.isyieldable",
            "coroutine.resume",
            "coroutine.running",
            "coroutine.status",
            "coroutine.wrap",
            "coroutine.yield",
        ],
    ),
    (
        Libraries::OS_TIME,
        &["os.clock", "os.date", "os.difftime", "os.time"],
    ),
    (
        Libraries::OS_SYSTEM,
        &[
            "os.execute",
            "os.exit",
            "os.getenv",
            "os.remove",
            "os.rename",
            "os.setlocale",
            "os.tmpname",
        ],
    ),
    (
        Libraries::IO,
        &[
            "dofile",
            "loadfile",
            "io.close",
            "io.flush",
            "io.input",
            "io.lines",
            "io.open",
            "io.output",
            "io.popen",
            "io.read",
            "io.stderr",
            "io.stdin",
            "io.stdout",
            "io.tmpfile",
            "io.type",
            "io.write",
        ],
    ),
    (
        Libraries::PACKAGE,
        &[
            "package.config",
            "package.cpath",
            "package.loaded",
            "package.loadlib",
            "package.path",
            "package.preload",
            "package.searchers",
            "package.searchpath",
        ],
    ),
    (
        Libraries::DEBUG,
        &[
            "debug.debug",
            "debug.gethook",
            "debug.getinfo",
            "debug.getlocal",
            "debug.getmetatable",
            "debug.getregistry",
            "debug.getupvalue",
            "debug.getuservalue",
            "debug.sethook",
            "debug.setlocal",
            "debug.setmetatable",
            "debug.setupvalue",
            "debug.setuservalue",
            "debug.traceback",
            "debug.upvalueid",
            "debug.upvaluejoin",
        ],
    ),
    (Libraries::BINARY_CHUNKS, &[]),
];

/// Returns the names the sandbox spec gives a state with `libraries`, sorted: those [`GRANTED`]
/// gives each of their flags, `require`, and `string.dump` when they hold both `STRING` and
/// `BINARY_CHUNKS`.
fn expected(libraries: Libraries) -> Vec<String> {
    let mut names: Vec<String> = GRANTED
        .iter()
        .filter(|&&(flag, _)| libraries.contains(flag))
        .flat_map(|&(_, names)| names.iter().map(|&name| name.to_owned()))
        .collect();
    names.push("require".to_owned());
    if libraries.contains(Libraries::STRING | Libraries::BINARY_CHUNKS) {
        names.push("string.dump".to_owned());
    }
    names.sort();
    names
}

/// Returns a new state with [`SEED`] and `libraries`.
fn with(libraries: Libraries) -> Lua {
    Lua::new(Options::default().hash_seed(SEED).libraries(libraries)).expect("a state")
}

/// Returns every name a script in `lua` reaches without a metatable, sorted: each global, and each
/// field of a global that holds a table other than `_G`, as `table.field`. The host's API reads
/// them, so a state without the base library lists its names too.
fn names(lua: &mut Lua) -> Vec<String> {
    let globals = lua.globals().expect("the globals");
    let globals = HashMap::<String, Value>::from_lua(Value::Table(globals), lua)
        .expect("the globals convert");
    let mut names = Vec::new();
    for (name, value) in globals {
        match value {
            Value::Table(library) if name != "_G" => {
                let fields = HashMap::<String, Value>::from_lua(Value::Table(library), lua)
                    .expect("a library's fields convert");
                names.extend(fields.into_keys().map(|field| format!("{name}.{field}")));
            }
            _ => names.push(name),
        }
    }
    names.sort();
    names
}

#[test]
fn a_safe_state_has_exactly_the_names_the_sandbox_spec_lists() {
    let mut lua = Lua::new(Options::default().hash_seed(SEED)).expect("a state");
    assert_eq!(names(&mut lua), expected(Libraries::SAFE));
    // A script finds none of the rest of the full library: each name is `nil`, or its library is.
    let safe = expected(Libraries::SAFE);
    let withheld: Vec<String> = expected(Libraries::ALL)
        .into_iter()
        .filter(|name| !safe.contains(name))
        .collect();
    assert_eq!(withheld.len(), 48);
    let output = printed(&mut lua);
    for name in &withheld {
        let library = name.split_once('.').map(|(library, _)| library);
        let found = match library {
            Some(library)
                if !safe
                    .iter()
                    .any(|name| name.starts_with(&format!("{library}."))) =>
            {
                format!("false\tescape:1: attempt to index a nil value (global '{library}')\n")
            }
            _ => "true\tnil\n".to_owned(),
        };
        assert_eq!(attempt(&mut lua, &output, name), found, "{name}");
    }
}

#[test]
fn each_flag_grants_exactly_the_names_the_sandbox_spec_lists_for_it() {
    for (flag, _) in GRANTED {
        assert_eq!(names(&mut with(flag)), expected(flag), "{flag:?}");
    }
    for libraries in [
        Libraries::NONE,
        Libraries::OS_TIME | Libraries::OS_SYSTEM,
        Libraries::STRING | Libraries::BINARY_CHUNKS,
        Libraries::ALL,
    ] {
        assert_eq!(
            names(&mut with(libraries)),
            expected(libraries),
            "{libraries:?}"
        );
    }
    assert_eq!(expected(Libraries::NONE), ["require"]);
}

#[test]
fn each_type_has_methods_only_in_a_state_with_its_library() {
    let methods = |lua: &mut Lua| -> Vec<String> {
        let set = HashSet::from([1_i64]);
        let call = function(lua, "local s = ... return s:copy()");
        [
            lua.load("return ('abc'):upper()")
                .name("=methods")
                .eval::<String>(),
            lua.load("return ([1, 2, 1]):count(1)")
                .name("=methods")
                .eval::<i64>()
                .map(|n| n.to_string()),
            lua.load("return ((1, 2, 1)):count(1)")
                .name("=methods")
                .eval::<i64>()
                .map(|n| n.to_string()),
            call.call::<_, _, HashSet<i64>>(lua, set)
                .map(|copy| format!("{copy:?}")),
        ]
        .into_iter()
        .map(|result| result.unwrap_or_else(|error| error.to_string()))
        .collect()
    };
    assert_eq!(
        methods(&mut with(Libraries::NONE)),
        [
            "methods:1: attempt to index a string value (constant 'abc')",
            "methods:1: attempt to index a list value",
            "methods:1: attempt to index a tuple value",
            "[string \"local s = ... return s:copy()\"]:1: attempt to index a set value (local 's')",
        ]
    );
    let libraries = Libraries::STRING | Libraries::LIST | Libraries::TUPLE | Libraries::SET;
    assert_eq!(methods(&mut with(libraries)), ["ABC", "2", "2", "{1}"]);
}

#[test]
fn a_safe_script_reaches_no_withheld_library_by_another_route() {
    let mut lua = Lua::new(Options::default().hash_seed(SEED)).expect("a state");
    let output = printed(&mut lua);
    let mut attempts = Vec::new();
    // `require` without `package` finds the host's modules alone, and no library by its name.
    for library in ["io", "os", "debug", "package", "string"] {
        attempts.push((
            format!("require('{library}')"),
            format!("false\tescape:1: module '{library}' not found"),
        ));
    }
    for expression in [
        "rawget(_G, 'debug')",
        "_ENV.io",
        "_G.package",
        "getmetatable('').__index.dump",
        "load('return debug')()",
        "load('return io', 'io', 't', {})()",
        "coroutine.wrap(function() return package end)()",
        "getmetatable(_G)",
    ] {
        attempts.push((expression.to_owned(), "true\tnil".to_owned()));
    }
    attempts.push((
        "load('\\27Lunaferra')".to_owned(),
        "true\tnil\tattempt to load a binary chunk (mode is 't')".to_owned(),
    ));
    check_attempts(&mut lua, &output, &attempts);
}

#[test]
fn a_change_to_one_states_globals_metatables_or_modules_is_invisible_to_another() {
    let libraries = Libraries::SAFE | Libraries::PACKAGE;
    let (mut changed, mut other) = (with(libraries), with(libraries));
    let check = "return f'{x} {y} {rawget(_G, \"print\") != nil} {string.upper(\"a\")} \
                 {(\"abc\"):len()} {([1]):count(1)} {math.pi} {table.insert != nil} \
                 {getmetatable(_G)} {package.loaded.string == string} {package.preload.planted}'";
    let unchanged = "nil nil true A 3 1 3.1415926535897931 true nil true nil";
    assert_eq!(other.load(check).eval(), Ok(unchanged.to_owned()));
    changed
        .load(
            "global x, print
             x = 1
             string.upper = function() return 'changed' end
             getmetatable('').__index = {len = function() return -1 end}
             getmetatable([]).__index = {count = function() return -1 end}
             math.pi = 3
             table.insert = nil
             package.loaded.string = 'replaced'
             package.preload.planted = 'planted'
             setmetatable(_G, {__index = function() return 'leaked' end})
             print = nil",
        )
        .exec()
        .expect("the changes run");
    assert_eq!(
        changed.load(check).eval(),
        Ok("1 leaked false changed -1 -1 3 false table: #1 false planted".to_owned())
    );
    assert_eq!(other.load(check).eval(), Ok(unchanged.to_owned()));
}

/// Returns the ranges of addresses the test process has mapped, each from its start up to its
/// end, read from `/proc/self/maps`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn mapped() -> Vec<(u64, u64)> {
    fs::read_to_string("/proc/self/maps")
        .expect("the maps are read")
        .lines()
        .map(|line| {
            let range = line.split(' ').next().expect("a range");
            let (start, end) = range.split_once('-').expect("a start and an end");
            let address = |text| u64::from_str_radix(text, 16).expect("an address");
            (address(start), address(end))
        })
        .collect()
}

/// Returns each number `text` holds as an address could be written: each run of decimal digits
/// read in decimal, and each run of hexadecimal digits read in hexadecimal, so `0x7f3a` and
/// `table: #12` give 0, 32570, 12, and so on. A run too long for 64 bits is no address either.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn numbers(text: &str) -> Vec<u64> {
    let decimal = text
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|run| run.parse().ok());
    let hexadecimal = text
        .split(|c: char| !c.is_ascii_hexdigit())
        .filter_map(|run| u64::from_str_radix(run, 16).ok());
    decimal.chain(hexadecimal).collect()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn nothing_a_script_prints_or_computes_holds_an_address_of_the_process() {
    let options = Options::default()
        .hash_seed(SEED)
        .libraries(Libraries::ALL)
        .file_access(FileAccess::NoFiles);
    let mut lua = Lua::new(options).expect("a state");
    let output = printed(&mut lua);
    let host_function = lua.create_function(|_, ()| Ok(())).expect("a function");
    let userdata = lua.create_userdata(Plain).expect("a userdata");
    let mut texts: Vec<String> = lua
        .load(
            "local host_function, userdata = ...
             local up = 1
             local function closure() return up end
             local values = [nil, true, 42, 2.5, 'text', {}, print, closure,
                 coroutine.running(), coroutine.create(closure), io.stdout, [1], (1, 2),
                 set([1]), host_function, userdata, debug.getregistry()]
             local texts = []
             local function add(...)
                 for _, text in ipairs([...]) do texts:append(tostring(text)) end
             end
             for i = 0, #values do
                 local v = values[i]
                 print(v)
                 add(tostring(v), string.format('%p', v), string.format('%s', v), f'{v}')
                 add((select(1, pcall(function() return v() end))))
                 add((select(1, pcall(function() return v.field end))))
                 add((select(1, pcall(function() return v + 1 end))))
                 add((select(1, pcall(function() return #v end))))
                 add((select(1, pcall(function() return v < v end))))
                 add((select(1, pcall(error, v))))
             end
             add(debug.upvalueid(closure, 0), debug.traceback('here'))
             add(debug.getinfo(closure, 'S').source, collectgarbage('count'))
             return texts",
        )
        .name("=addresses")
        .args([Value::Function(host_function), Value::UserData(userdata)])
        .eval()
        .expect("the script runs");
    assert_eq!(texts.len(), 17 * 10 + 4);
    texts.push(String::from_utf8(output.borrow().clone()).expect("the output is UTF-8"));
    for source in ["error({})", "local t = {} t()", "local s = set() s[0] = 1"] {
        let error = lua.load(source).exec().expect_err("the chunk fails");
        texts.push(error.to_string());
    }
    let mapped = mapped();
    let address = |number: u64| {
        mapped
            .iter()
            .any(|&(start, end)| (start..end).contains(&number))
    };
    // The check finds an address that Rust writes.
    assert!(numbers(&format!("{:p}", &mapped)).into_iter().any(address));
    for text in &texts {
        for number in numbers(text) {
            assert!(!address(number), "{text:?} holds {number:#x}, an address");
        }
    }
}
