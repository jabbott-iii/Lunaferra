//! The modules a host adds for `require` with `Lua::add_module` and `Lua::add_source_module`
//! (ADR-0036: modules a host adds for `require`). In a state without `package`, `require` finds
//! them and no others; with `package`, it finds them before `package.loaded` and the searchers.
//! A source module runs once, and the state keeps each loaded module in a cache that no script
//! reaches (ADR-0071). A name that no module answers raises `module 'name' not found`, which,
//! when it leaves the script, has its own kind and the hint of the closest module the host added,
//! and which a script that catches it sees as the string of its message. A source module reads
//! as a file's module does, under the source length, the instruction limit, and the memory limit,
//! and its bytes stay outside the memory the state counts until a script requires it.

use std::collections::BTreeMap;
use std::io::{self, Cursor, ErrorKind as IoErrorKind, Read};

use lunaferra::{
    Error, ErrorKind, Gc, Libraries, Limit, Limits, Loader, Lua, Options, Poll, RuntimeError,
    Table, Value,
};

/// The hash seed of every state here, so that runs repeat.
const SEED: u64 = 5;

/// The modules a host holds in memory, by path, as the loader of `package`.
#[derive(Debug, Default)]
struct Bundled(BTreeMap<&'static str, &'static str>);

impl Loader for Bundled {
    fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>> {
        self.0
            .iter()
            .find(|(name, _)| name.as_bytes() == path)
            .map(|(_, source)| Box::new(Cursor::new(source.as_bytes())) as Box<dyn Read>)
            .ok_or_else(|| IoErrorKind::NotFound.into())
    }
}

/// Returns a new state without `package`, whose loop collections run only when the host runs
/// one, so that the tests see exactly the bytes it holds.
fn state() -> Lua {
    Lua::new(Options::default().hash_seed(SEED).gc(Gc {
        pause: 100,
        automatic: false,
    }))
    .expect("a state")
}

/// Returns a new state with `package`, whose loader opens `files`, each a path and its source.
fn with_package(files: &[(&'static str, &'static str)]) -> Lua {
    let loader = Bundled(files.iter().copied().collect());
    let options = Options::default()
        .hash_seed(SEED)
        .libraries(Libraries::SAFE | Libraries::PACKAGE)
        .loader(loader);
    Lua::new(options).expect("a state")
}

/// Returns the runtime error that running `source`, as the chunk `=main`, raises in `lua`.
fn raised(lua: &mut Lua, source: &str) -> RuntimeError {
    match lua.load(source).name("=main").exec() {
        Err(Error::Runtime(error)) => *error,
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

/// Returns the error of a module `name` not found, as the VM raises it: with what `package`'s
/// searchers said, or `None` in a state without `package`.
fn not_found(name: &str, tried: Option<&str>) -> ErrorKind {
    ErrorKind::ModuleNotFound {
        name: Box::from(name.as_bytes()),
        tried: tried.map(|tried| Box::from(tried.as_bytes())),
    }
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

#[test]
fn require_returns_a_module_the_host_added_in_a_state_without_package() {
    let mut lua = state();
    let game = lua.create_table().expect("a table");
    game.raw_set(&mut lua, "level", 3).expect("a store");
    lua.add_module("game", game).expect("the module is added");
    lua.add_module("version", "1.2")
        .expect("the module is added");
    assert_eq!(
        lua.load(
            "return package == nil, require('game').level, rawequal(require('game'), \
             require('game')), select('#', require('game')), require('version')"
        )
        .eval(),
        Ok((true, 3, true, 1, "1.2".to_owned()))
    );
    // `require` reads the name as a C string, up to its first zero byte, as PUC-Rio's does.
    assert_eq!(
        lua.load("return require('version\\0.lua')").eval(),
        Ok("1.2".to_owned())
    );
}

#[test]
fn a_source_module_runs_once_with_its_name_and_where_it_came_from() {
    let mut lua = state();
    lua.add_source_module(
        "greet",
        "global loads loads = loads + 1 local name, from = ... return {name = name, from = from}",
    )
    .expect("the module is added");
    lua.globals()
        .and_then(|globals| globals.raw_set(&mut lua, "loads", 0))
        .expect("a store");
    // The first `require` returns where the module came from too, as a file's returns its path.
    assert_eq!(
        lua.load(
            "local a, b = require('greet') local c, d = require('greet')\n\
             return loads, a.name, a.from, b, rawequal(a, c), d"
        )
        .eval(),
        Ok((
            1,
            "greet".to_owned(),
            ":host:".to_owned(),
            ":host:".to_owned(),
            true,
            Value::Nil
        ))
    );
    assert_eq!(
        lua.load("return require('greet').name").eval(),
        Ok("greet".to_owned())
    );
    assert_eq!(lua.load("return loads").eval(), Ok(1));
}

#[test]
fn a_module_that_gives_nil_loads_as_true_and_false_stays_false() {
    let mut lua = state();
    lua.add_module("nothing", Value::Nil)
        .expect("the module is added");
    lua.add_module("off", false).expect("the module is added");
    lua.add_source_module("empty", "")
        .expect("the module is added");
    lua.add_source_module("no", "global runs runs = runs + 1 return false")
        .expect("the module is added");
    lua.globals()
        .and_then(|globals| globals.raw_set(&mut lua, "runs", 0))
        .expect("a store");
    assert_eq!(
        lua.load(
            "return require('nothing'), require('off'), require('empty'), require('empty'), \
             require('no'), require('no'), runs"
        )
        .eval(),
        Ok((true, false, true, true, false, false, 1))
    );
}

#[test]
fn adding_a_module_again_replaces_it_from_the_next_require() {
    let mut lua = state();
    lua.add_module("game", 1).expect("the module is added");
    assert_eq!(lua.load("return require('game')").eval(), Ok(1));
    lua.add_module("game", 2).expect("the module is added");
    assert_eq!(lua.load("return require('game')").eval(), Ok(2));
    lua.add_source_module("game", "return 3")
        .expect("the module is added");
    assert_eq!(
        lua.load("return require('game')").eval(),
        Ok((3, ":host:".to_owned()))
    );
    lua.add_module("game", 4).expect("the module is added");
    assert_eq!(lua.load("return require('game')").eval(), Ok(4));
}

#[test]
fn an_unknown_name_raises_module_not_found_with_a_hint_of_the_closest_module() {
    let mut lua = state();
    lua.add_module("game", 1).expect("the module is added");
    lua.add_module("gamepad", 2).expect("the module is added");
    let error = raised(&mut lua, "require('gmae')");
    assert_eq!(error.message, b"main:1: module 'gmae' not found");
    assert_eq!(error.kind(), Some(&not_found("gmae", None)));
    assert_eq!(error.hint.as_deref(), Some("did you mean `game`?"));
    assert_eq!(error.location, None);
    assert_eq!(
        error.value,
        Value::String(b"main:1: module 'gmae' not found".to_vec())
    );
    // No module the host added is within two edits of `physics`.
    let error = raised(&mut lua, "require('physics')");
    assert_eq!(error.message, b"main:1: module 'physics' not found");
    assert_eq!(error.hint, None);
}

#[test]
fn a_state_whose_host_added_no_module_finds_none_and_hints_none() {
    let mut lua = state();
    let error = raised(&mut lua, "\nrequire('game')");
    assert_eq!(error.message, b"main:2: module 'game' not found");
    assert_eq!(error.kind(), Some(&not_found("game", None)));
    assert_eq!(error.hint, None);
}

#[test]
fn without_package_require_finds_no_library_by_name() {
    let mut lua = state();
    assert_eq!(
        lua.load("return pcall(require, 'string')").eval(),
        Ok((false, "module 'string' not found".to_owned()))
    );
    let mut lua = with_package(&[]);
    assert_eq!(
        lua.load("return rawequal(require('string'), string)")
            .eval(),
        Ok(true)
    );
}

#[test]
fn a_script_that_catches_module_not_found_gets_the_string_of_its_message() {
    let mut lua = state();
    lua.add_module("game", 1).expect("the module is added");
    // A protected call, a message handler, and a coroutine of the script each get the string.
    assert_eq!(
        lua.load(
            "local ok, message = pcall(function() require('gmae') end)\n\
             local _, handled = xpcall(require, function(m) return 'handled: ' + m end, 'gmae')\n\
             local co = coroutine.create(function() require('gmae') end)\n\
             local resumed, inside = coroutine.resume(co)\n\
             return ok, message, handled, resumed, inside, type(inside)"
        )
        .name("=main")
        .eval(),
        Ok((
            false,
            "main:1: module 'gmae' not found".to_owned(),
            "handled: module 'gmae' not found".to_owned(),
            false,
            "main:3: module 'gmae' not found".to_owned(),
            "string".to_owned(),
        ))
    );
    // An error value the script raises again reaches the host with no kind and no hint.
    let error = raised(
        &mut lua,
        "local _, message = pcall(require, 'gmae') error(message, 0)",
    );
    assert_eq!(error.message, b"module 'gmae' not found");
    assert_eq!(error.kind(), None);
    assert_eq!(error.hint, None);
}

#[test]
fn a_tasks_module_not_found_reaches_the_host_with_its_hint() {
    let mut lua = state();
    lua.add_module("game", 1).expect("the module is added");
    let body = lua
        .load("require('gmae')")
        .name("=main")
        .into_function()
        .expect("the chunk compiles");
    let mut task = lua.spawn(&body, ()).expect("a task");
    match task.resume::<_, ()>(&mut lua, ()) {
        Ok(Poll::Failed(Error::Runtime(error))) => {
            assert_eq!(error.message, b"main:1: module 'gmae' not found");
            assert_eq!(error.kind(), Some(&not_found("gmae", None)));
            assert_eq!(error.hint.as_deref(), Some("did you mean `game`?"));
        }
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

#[test]
fn with_package_the_hosts_modules_come_before_preload_and_files() {
    let mut lua = with_package(&[
        ("./game.lua", "return 'file game'"),
        ("./level.lua", "return 'file level'"),
    ]);
    lua.add_module("game", "host game")
        .expect("the module is added");
    lua.add_source_module("score", "return 'host score'")
        .expect("the module is added");
    assert_eq!(
        lua.load(
            "package.preload.game = function() return 'preloaded game' end\n\
             package.preload.score = function() return 'preloaded score' end\n\
             package.loaded.score = 'loaded score'\n\
             return require('game'), require('score'), require('level')"
        )
        .eval(),
        Ok((
            "host game".to_owned(),
            "host score".to_owned(),
            "file level".to_owned(),
            "./level.lua".to_owned(),
        ))
    );
    // The host's modules stay out of `package.loaded`, so a script can't replace them there.
    assert_eq!(
        lua.load(
            "package.loaded.game = 'replaced' \
             return package.loaded.game, package.loaded.score, package.loaded.level, \
             require('game')"
        )
        .eval(),
        Ok((
            "replaced".to_owned(),
            "loaded score".to_owned(),
            "file level".to_owned(),
            "host game".to_owned(),
        ))
    );
}

#[test]
fn with_package_module_not_found_lists_the_searchers_and_hints_a_host_module() {
    let mut lua = with_package(&[]);
    lua.add_module("game", 1).expect("the module is added");
    let tried =
        "\n\tno field package.preload['gmae']\n\tno file './gmae.lua'\n\tno file './gmae/init.lua'";
    let error = raised(&mut lua, "require('gmae')");
    assert_eq!(
        String::from_utf8_lossy(&error.message),
        format!("main:1: module 'gmae' not found:{tried}")
    );
    assert_eq!(error.kind(), Some(&not_found("gmae", Some(tried))));
    assert_eq!(error.hint.as_deref(), Some("did you mean `game`?"));
    assert_eq!(
        lua.load("return pcall(require, 'gmae')").eval(),
        Ok((false, format!("module 'gmae' not found:{tried}")))
    );
}

#[test]
fn a_syntax_error_in_a_source_module_names_the_host() {
    let mut lua = state();
    lua.add_source_module("broken", "return +")
        .expect("the module is added");
    let expected = "main:1: error loading module 'broken' from the host:\n\t\
                    broken:1: unexpected symbol near <eof>";
    // The module stays unloaded, so each `require` reads it again.
    for _ in 0..2 {
        let error = raised(&mut lua, "require('broken')");
        assert_eq!(String::from_utf8_lossy(&error.message), expected);
        assert_eq!(error.kind(), None);
    }
}

#[test]
fn a_runtime_error_in_a_source_module_points_at_its_name_and_line() {
    let mut lua = state();
    lua.add_source_module("game", "local t = nil\nreturn t.x")
        .expect("the module is added");
    let error = raised(&mut lua, "require('game')");
    assert_eq!(
        error.message,
        b"game:2: attempt to index a nil value (local 't')"
    );
    // A local read in place points at the whole expression, `t.x`.
    let location = error.location.expect("the error's location");
    assert_eq!(
        (location.chunk, location.line, location.start, location.end),
        (b"=game".to_vec(), 2, 21, 24)
    );
}

#[test]
fn a_module_of_another_state_is_refused() {
    let mut lua = state();
    let mut other = state();
    let table: Table = other.create_table().expect("a table");
    assert_eq!(
        lua.add_module("game", table.clone()),
        Err(Error::WrongState)
    );
    drop(other);
    assert_eq!(lua.add_module("game", table), Err(Error::StateDropped));
    assert_eq!(
        lua.load("return pcall(require, 'game')").eval(),
        Ok((false, "module 'game' not found".to_owned()))
    );
}

#[test]
fn adding_a_module_stops_at_the_memory_limit() {
    let mut lua = state();
    let limit = bytes(&mut lua);
    lua.set_limits(Limits::default().memory(limit));
    let stop = Err(Error::Limit(Limit::Memory(limit)));
    assert_eq!(lua.add_module("game", 1), stop);
    assert_eq!(lua.add_source_module("game", "return 1"), stop);
    lua.set_limits(Limits::default());
    // The first module makes the cache; a module after it adds an entry to it.
    lua.add_module("game", 1).expect("the module is added");
    let limit = bytes(&mut lua);
    lua.set_limits(Limits::default().memory(limit));
    let stop = Err(Error::Limit(Limit::Memory(limit)));
    assert_eq!(lua.add_module("level", 2), stop);
    assert_eq!(lua.add_module("label", "a string of its own"), stop);
    assert_eq!(lua.add_source_module("level", "return 2"), stop);
    lua.set_limits(Limits::default());
    assert_eq!(
        lua.load("return require('game'), pcall(require, 'level')")
            .eval(),
        Ok((1, false, "module 'level' not found".to_owned()))
    );
}

#[test]
fn a_source_modules_bytes_count_only_once_a_script_requires_it() {
    let mut lua = state();
    // A megabyte of source, whose bytes the state doesn't count until it reads them.
    let source = format!("return 1{}", " ".repeat(1 << 20));
    let limit = bytes(&mut lua) + (64 << 10);
    lua.set_limits(Limits::default().memory(limit));
    lua.add_source_module("big", &source)
        .expect("the module is added");
    assert_eq!(
        lua.load("return require('big')").exec(),
        Err(Error::Limit(Limit::Memory(limit)))
    );
    lua.set_limits(Limits::default());
    assert_eq!(
        lua.load("return require('big')").eval(),
        Ok((1, ":host:".to_owned()))
    );
}

#[test]
fn reading_a_source_module_counts_against_the_instruction_limit_and_the_source_length() {
    let mut lua = state();
    // Each of the module's 10,008 bytes counts a work unit as it is read.
    lua.add_source_module("long", format!("return 1{}", " ".repeat(10_000)))
        .expect("the module is added");
    lua.set_limits(Limits::default().instructions(10_000));
    assert_eq!(
        lua.load("return require('long')").exec(),
        Err(Error::Limit(Limit::Instructions(10_000)))
    );
    lua.set_limits(Limits::default().source_len(10_007));
    assert_eq!(
        lua.load("return pcall(require, 'long')").eval(),
        Ok((
            false,
            "error loading module 'long' from the host:\n\t\
             source of 10008 bytes is longer than the limit of 10007 bytes \
             (Limits::source_len)"
                .to_owned()
        ))
    );
    lua.set_limits(Limits::default().instructions(20_000).source_len(10_008));
    assert_eq!(
        lua.load("return require('long')").eval(),
        Ok((1, ":host:".to_owned()))
    );
}

#[test]
fn source_modules_that_require_each_other_with_no_end_raise_c_stack_overflow() {
    // Each `require` runs its module with a plain call, as a file's module runs, so the 200 levels
    // of plain calls run on a thread with room for them, as `package`'s own test of a loop does.
    let ran = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            let mut lua = state();
            lua.add_source_module("a", "return require('b')")
                .expect("the module is added");
            lua.add_source_module("b", "return require('a')")
                .expect("the module is added");
            // A state's values stay on its thread, so the error comes back as its message.
            lua.load("return pcall(require, 'a')")
                .eval::<(bool, String)>()
                .map_err(|error| error.to_string())
        })
        .expect("the thread starts")
        .join()
        .expect("the thread doesn't panic");
    assert_eq!(ran, Ok((false, "C stack overflow".to_owned())));
}

#[test]
fn a_module_one_state_adds_or_loads_is_invisible_to_another() {
    let mut first = state();
    let mut second = state();
    first
        .add_source_module("game", "return {level = 1}")
        .expect("the module is added");
    second.add_module("level", 2).expect("the module is added");
    assert_eq!(first.load("return require('game').level").eval(), Ok(1));
    assert_eq!(
        second.load("return pcall(require, 'game')").eval(),
        Ok((false, "module 'game' not found".to_owned()))
    );
    assert_eq!(
        first.load("return pcall(require, 'level')").eval(),
        Ok((false, "module 'level' not found".to_owned()))
    );
}
