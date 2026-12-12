//! Tests of the minimal embedding API through its public items: making a state, its output and
//! warnings, running chunks, the names messages give them, the conversion of their results into
//! Rust types, the errors a host gets, and the collection log.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra::{
    ChunkMode, Error, ErrorKind, FromLua, FromLuaMulti, Function, Libraries, Lua, Options,
    TopLevel, Value,
};

/// What a test compares of an error: a runtime error's message, its location as the chunk's name,
/// the line, and the text of the source its span covers, and its hint, or any other error's text.
#[derive(Debug, PartialEq, Eq)]
enum Raised {
    Runtime {
        message: String,
        location: Option<(String, u32, String)>,
        hint: Option<String>,
    },
    Other(String),
}

/// Returns what `result`, from running `source`, raised, to compare whole.
fn raised<T>(source: &str, result: Result<T, Error>) -> Result<T, Raised> {
    result.map_err(|error| match error {
        Error::Runtime(error) => Raised::Runtime {
            message: String::from_utf8_lossy(&error.message).into_owned(),
            location: error.location.map(|location| {
                (
                    String::from_utf8_lossy(&location.chunk).into_owned(),
                    location.line,
                    source[location.start..location.end].to_owned(),
                )
            }),
            hint: error.hint,
        },
        other => Raised::Other(other.to_string()),
    })
}

/// Returns a runtime error with `message`, which points nowhere and has no hint, as an error that
/// `error` raises.
fn message(message: &str) -> Raised {
    Raised::Runtime {
        message: message.to_owned(),
        location: None,
        hint: None,
    }
}

/// Returns a state with seed 0 and a list that its output sink fills.
fn state() -> (Lua, Rc<RefCell<Vec<u8>>>) {
    let mut lua = Lua::new(Options::default().hash_seed(0)).expect("a state");
    let printed: Rc<RefCell<Vec<u8>>> = Rc::default();
    let sink = Rc::clone(&printed);
    lua.set_output_sink(move |text| sink.borrow_mut().extend_from_slice(text));
    (lua, printed)
}

/// Returns what `source`'s first result converts into as `T`, in a new state.
fn eval<T: FromLua>(source: &str) -> Result<T, Error> {
    state().0.load(source).eval()
}

#[test]
fn a_state_runs_a_chunk_that_prints() {
    let (mut lua, printed) = state();
    assert_eq!(lua.load("print('hello', 1, 2.5, nil, true)").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"hello\t1\t2.5\tnil\ttrue\n");
}

#[test]
fn a_state_without_an_output_sink_drops_what_it_prints() {
    let mut lua = Lua::new(Options::default()).expect("a state");
    assert_eq!(
        lua.load("print('nowhere') return 'done'").eval(),
        Ok(Value::String(b"done".to_vec()))
    );
}

#[test]
fn options_start_with_a_random_seed_and_take_a_fixed_one() {
    assert_eq!(Options::default().hash_seed, None);
    assert_eq!(Options::default().hash_seed(9).hash_seed, Some(9));
}

#[test]
fn two_states_with_the_same_seed_visit_keys_in_the_same_order() {
    let order = "local t = {} for i = 0, 40 do t['k' + tostring(i)] = i end \
                 local keys = '' for k in pairs(t) do keys = keys + k + ',' end return keys";
    let first: String = state().0.load(order).eval().expect("keys");
    let second: String = state().0.load(order).eval().expect("keys");
    assert_eq!(first, second);
}

#[test]
fn the_base_library_is_in_every_state() {
    assert_eq!(
        eval::<String>("return type(print) + _VERSION + tostring(#set([1, 2]))"),
        Ok("functionLua 5.52".to_owned())
    );
}

#[test]
fn the_state_s_globals_last_from_one_chunk_to_the_next() {
    let (mut lua, _) = state();
    assert_eq!(lua.load("global counter = 41").exec(), Ok(()));
    assert_eq!(lua.load("return counter + 1").eval(), Ok(42_i64));
}

#[test]
fn a_chunk_gets_its_arguments_as_varargs() {
    let (mut lua, printed) = state();
    let args = [
        Value::Nil,
        Value::Boolean(true),
        Value::Integer(-3),
        Value::Float(0.5),
        Value::String(b"caf\xc3\xa9 \xff".to_vec()),
    ];
    assert_eq!(
        lua.load("print(select('#', ...), ...)").args(args).exec(),
        Ok(())
    );
    assert_eq!(
        *printed.borrow(),
        b"5\tnil\ttrue\t-3\t0.5\tcaf\xc3\xa9 \xff\n"
    );
}

#[test]
fn a_chunk_without_arguments_gets_none() {
    assert_eq!(eval::<i64>("return select('#', ...)"), Ok(0));
}

#[test]
fn the_arguments_given_last_replace_the_ones_before() {
    let (mut lua, _) = state();
    let chunk = lua
        .load("return select('#', ...) * 10 + ...")
        .args([Value::Integer(1), Value::Integer(2)])
        .name("=input")
        .args([Value::Integer(7)]);
    assert_eq!(chunk.eval(), Ok(17_i64));
}

#[test]
fn a_chunk_with_an_env_reads_and_writes_its_globals_there() {
    let (mut lua, printed) = state();
    let env = lua.create_table().expect("a table");
    let globals = lua.globals().expect("the globals");
    let print: Value = globals
        .raw_get(&mut lua, "print")
        .expect("the global `print`");
    env.raw_set(&mut lua, "print", print).expect("a field");
    env.raw_set(&mut lua, "x", 1).expect("a field");
    assert_eq!(
        lua.load("global x, y; y = x + 1; global function f() return x + y end")
            .env(env.clone())
            .exec(),
        Ok(())
    );
    assert_eq!(env.raw_get(&mut lua, "y"), Ok(2_i64));
    // A function the chunk made finds its globals in the same table.
    let f: Function = env.raw_get(&mut lua, "f").expect("the function `f`");
    assert_eq!(f.call(&mut lua, ()), Ok(3_i64));
    // The state's own globals have none of them.
    assert_eq!(eval_in::<Option<i64>>(&mut lua, "return x or y"), Ok(None));
    let function = lua
        .load("print(x)")
        .env(env.clone())
        .into_function()
        .expect("a function");
    assert_eq!(function.call(&mut lua, ()), Ok(()));
    assert_eq!(*printed.borrow(), b"1\n");
}

/// Returns what `source`'s results convert into as `T`, in `lua`.
fn eval_in<T: FromLuaMulti>(lua: &mut Lua, source: &str) -> Result<T, Error> {
    lua.load(source).eval()
}

#[test]
fn a_precompiled_chunk_takes_an_env_too() {
    let options = Options::default().libraries(Libraries::SAFE | Libraries::BINARY_CHUNKS);
    let mut lua = Lua::new(options).expect("a state");
    let chunk: Vec<u8> = lua
        .load("return string.dump(function() return answer end)")
        .eval()
        .expect("a chunk");
    let env = lua.create_table().expect("a table");
    env.raw_set(&mut lua, "answer", 42).expect("a field");
    assert_eq!(
        lua.load(&chunk).mode(ChunkMode::Binary).env(env).eval(),
        Ok(42_i64)
    );
}

#[test]
fn an_env_of_another_state_or_of_one_dropped_is_refused() {
    let (mut lua, _) = state();
    let (mut other, _) = state();
    let foreign = other.create_table().expect("a table");
    assert_eq!(
        lua.load("x = 1").env(foreign.clone()).exec(),
        Err(Error::WrongState)
    );
    assert_eq!(
        lua.load("x = 1")
            .env(foreign.clone())
            .into_function()
            .map(drop),
        Err(Error::WrongState)
    );
    drop(other);
    assert_eq!(
        lua.load("x = 1").env(foreign).exec(),
        Err(Error::StateDropped)
    );
}

#[test]
fn top_level_globals_make_what_the_main_function_assigns_global() {
    let (mut lua, _) = state();
    assert_eq!(
        lua.load("count = 1 function bump() count = 10 return count end")
            .top_level(TopLevel::Globals)
            .exec(),
        Ok(())
    );
    // `bump` keeps the language's rule inside, so its `count` is a local of its own.
    assert_eq!(
        eval_in(&mut lua, "return bump(), count"),
        Ok((10_i64, 1_i64))
    );
    // By default, the main function's names are its locals, gone once it returns.
    assert_eq!(lua.load("gone = 1").exec(), Ok(()));
    assert_eq!(
        lua.load("gone = 1").top_level(TopLevel::Locals).exec(),
        Ok(())
    );
    assert_eq!(eval_in::<Option<i64>>(&mut lua, "return gone"), Ok(None));
}

#[test]
fn a_session_table_that_falls_back_to_the_globals_keeps_each_line_s_names() {
    // The interactive prompt's way to run each line: its globals go to a table of the session,
    // whose `__index` reads the state's globals for every name the session hasn't assigned.
    let (mut lua, printed) = state();
    let globals = lua.globals().expect("the globals");
    let session: Value = lua
        .load("return setmetatable({}, {__index = ...})")
        .args([Value::Table(globals)])
        .eval()
        .expect("a table");
    let Value::Table(session) = session else {
        panic!("`setmetatable` returns its table");
    };
    for line in [
        "x = 20",
        "function double(n) return n * 2 end",
        "print(double(x) + 2)",
    ] {
        assert_eq!(
            lua.load(line)
                .env(session.clone())
                .top_level(TopLevel::Globals)
                .exec(),
            Ok(()),
            "{line}"
        );
    }
    assert_eq!(*printed.borrow(), b"42\n");
    assert_eq!(session.raw_get(&mut lua, "x"), Ok(20_i64));
    assert_eq!(eval_in::<Option<i64>>(&mut lua, "return x"), Ok(None));
}

#[test]
fn a_chunk_s_arguments_are_released_once_it_returns() {
    let (mut lua, _) = state();
    let count = "return collectgarbage('count')";
    // The first chunk a state runs leaves 64 bytes that the state keeps, so the count runs once
    // before the one the test compares.
    assert_eq!(lua.load(count).exec(), Ok(()));
    let before: Value = lua.load(count).eval().expect("a count");
    let long = Value::String(vec![b'x'; 100_000]);
    assert_eq!(lua.load("local s = ...").args([long]).exec(), Ok(()));
    assert_eq!(lua.load(count).eval(), Ok(before));
}

#[test]
fn a_chunk_that_doesn_t_compile_gives_the_syntax_error() {
    let (mut lua, _) = state();
    assert_eq!(
        lua.load("x = = 1").name("=input").exec(),
        Err(Error::Syntax(
            b"input:1: unexpected symbol near '='".to_vec()
        ))
    );
    assert_eq!(
        lua.load("return ..").name("=input").eval::<Value>(),
        Err(Error::Syntax(
            b"input:1: unexpected symbol near '..'".to_vec()
        ))
    );
}

#[test]
fn a_runtime_error_gives_its_message_and_leaves_the_state_ready() {
    let (mut lua, printed) = state();
    let source = "local t = nil\nprint(t.x)";
    assert_eq!(
        raised(source, lua.load(source).name("@main.lua").exec()),
        Err(Raised::Runtime {
            message: String::from("main.lua:2: attempt to index a nil value (local 't')"),
            // A local that the instruction reads in place points at the whole failing expression.
            location: Some((String::from("@main.lua"), 2, String::from("t.x"))),
            hint: None,
        })
    );
    let source = "return 1 + {}";
    assert_eq!(
        raised(source, lua.load(source).name("=calc").eval::<i64>()),
        Err(Raised::Runtime {
            message: String::from("calc:1: attempt to perform arithmetic on a table value"),
            location: Some((String::from("=calc"), 1, String::from("1 + {}"))),
            hint: None,
        })
    );
    assert_eq!(lua.load("print('still here')").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"still here\n");
}

#[test]
fn an_error_value_gives_its_text_as_lua_writes_it() {
    let (mut lua, _) = state();
    assert_eq!(
        raised("", lua.load("error('boom')").name("=chunk").exec()),
        Err(message("chunk:1: boom"))
    );
    assert_eq!(raised("", lua.load("error(42)").exec()), Err(message("42")));
    assert_eq!(
        raised("", lua.load("error({})").eval::<Value>()),
        Err(message("(error object is a table value)"))
    );
}

#[test]
fn the_value_of_an_error_is_released() {
    let (mut lua, printed) = state();
    let result = lua
        .load("error(setmetatable({}, {__gc = function() print('released') end}))")
        .exec();
    assert_eq!(
        raised("", result),
        Err(message("(error object is a table value)"))
    );
    assert_eq!(lua.load("print('after')").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"released\nafter\n");
}

#[test]
fn a_chunk_without_a_name_is_named_by_its_source() {
    let (mut lua, _) = state();
    assert_eq!(
        raised("", lua.load("error('boom')").exec()),
        Err(message("[string \"error('boom')\"]:1: boom"))
    );
    assert_eq!(
        raised("", lua.load("error('first')\nprint('second')").exec()),
        Err(message("[string \"error('first')...\"]:1: first"))
    );
    let long = format!("error('long') -- {}", "x".repeat(100));
    assert_eq!(
        raised("", lua.load(&long).exec()),
        Err(message(&format!(
            "[string \"error('long') -- {}...\"]:1: long",
            "x".repeat(28)
        )))
    );
    assert_eq!(
        lua.load("=named\nerror('x')").exec(),
        Err(Error::Syntax(
            b"named\nerror('x'):1: unexpected symbol near '='".to_vec()
        ))
    );
}

#[test]
fn a_nameless_chunk_that_starts_with_an_at_sign_keeps_its_whole_name() {
    let source = format!("@{}", "a".repeat(70));
    assert_eq!(
        state().0.load(&source).exec(),
        Err(Error::Syntax(
            format!("...{}:1: unexpected symbol near '@'", "a".repeat(56)).into_bytes()
        ))
    );
}

#[test]
fn eval_gives_the_first_result_or_nil() {
    assert_eq!(eval::<i64>("return 1, 2, 3"), Ok(1));
    assert_eq!(eval::<Value>("local x = 1"), Ok(Value::Nil));
    assert_eq!(eval::<Option<i64>>("return"), Ok(None));
    assert_eq!(eval::<Option<i64>>("return 5"), Ok(Some(5)));
}

#[test]
fn eval_converts_each_kind_of_value() {
    assert_eq!(eval::<Value>("return nil"), Ok(Value::Nil));
    assert_eq!(eval::<Value>("return true"), Ok(Value::Boolean(true)));
    assert_eq!(eval::<Value>("return 7"), Ok(Value::Integer(7)));
    assert_eq!(eval::<Value>("return 7 / 2"), Ok(Value::Float(3.5)));
    assert_eq!(
        eval::<Value>("return 'abc'"),
        Ok(Value::String(b"abc".to_vec()))
    );
    assert_eq!(eval::<bool>("return 1 < 2"), Ok(true));
    assert_eq!(eval::<f64>("return 0.25"), Ok(0.25));
    assert_eq!(
        eval::<f64>("return 9007199254740993"),
        Ok(9_007_199_254_740_992.0)
    );
    assert_eq!(eval::<String>("return 'é'"), Ok("é".to_owned()));
    assert_eq!(eval::<Vec<u8>>("return '\\xff\\x00'"), Ok(vec![0xff, 0]));
}

#[test]
fn eval_converts_nothing_between_types() {
    let cases: [(Result<(), Error>, &str, &str); 9] = [
        (eval::<bool>("return nil").map(drop), "nil", "bool"),
        (eval::<bool>("return 0").map(drop), "number", "bool"),
        (eval::<i64>("return 3.0").map(drop), "number", "i64"),
        (eval::<i64>("return '3'").map(drop), "string", "i64"),
        (eval::<f64>("return '0.5'").map(drop), "string", "f64"),
        (eval::<String>("return 12").map(drop), "number", "String"),
        (
            eval::<String>("return '\\xff'").map(drop),
            "string",
            "String",
        ),
        (
            eval::<Vec<u8>>("return false").map(drop),
            "boolean",
            "Vec<u8>",
        ),
        (eval::<Option<i64>>("return 'x'").map(drop), "string", "i64"),
    ];
    for (result, from, to) in cases {
        assert_eq!(result, Err(Error::FromLua { from, to }), "{from} to {to}");
    }
}

#[test]
fn a_result_of_each_object_type_gives_its_handle_and_no_number() {
    for (source, from) in [
        ("return {}", "table"),
        ("return print", "function"),
        ("return function() end", "function"),
        ("return [1]", "list"),
        ("return (1,)", "tuple"),
        ("return set()", "set"),
    ] {
        let variant = match eval::<Value>(source) {
            Ok(Value::Table(_)) => "table",
            Ok(Value::Function(_)) => "function",
            Ok(Value::List(_)) => "list",
            Ok(Value::Tuple(_)) => "tuple",
            Ok(Value::Set(_)) => "set",
            other => panic!("{source} gives {other:?}"),
        };
        assert_eq!(variant, from, "{source}");
        assert_eq!(
            eval::<i64>(source),
            Err(Error::FromLua { from, to: "i64" }),
            "{source}"
        );
    }
}

#[test]
fn value_names_its_type_as_type_does() {
    let names = [
        Value::Nil,
        Value::Boolean(false),
        Value::Integer(1),
        Value::Float(1.0),
        Value::String(Vec::new()),
    ]
    .map(|value| value.type_name());
    assert_eq!(names, ["nil", "boolean", "number", "number", "string"]);
}

#[test]
fn each_error_writes_its_message() {
    let (mut lua, _) = state();
    let runtime = lua
        .load("pirnt('hi')")
        .name("@main.lua")
        .exec()
        .expect_err("`pirnt` is no function");
    let texts = [
        Error::Syntax(b"input:1: unexpected symbol near '\xff'".to_vec()),
        runtime.clone(),
        Error::FromLua {
            from: "table",
            to: "Value",
        },
        Error::Memory,
        Error::Internal(ErrorKind::InvalidCode),
        Error::StateDropped,
        Error::WrongState,
    ]
    .map(|error| error.to_string());
    // A runtime error writes its message alone, without its location or its hint.
    assert_eq!(
        texts,
        [
            "input:1: unexpected symbol near '\u{fffd}'",
            "main.lua:1: attempt to call a nil value (global 'pirnt')",
            "can't convert a table value to Value",
            "not enough memory",
            "internal error: the code breaks a rule of the bytecode verifier",
            "the value's state was dropped",
            "the value belongs to another state",
        ]
    );
    let error: Box<dyn std::error::Error> = Box::new(runtime);
    assert_eq!(
        error.to_string(),
        "main.lua:1: attempt to call a nil value (global 'pirnt')"
    );
    // Only an internal error has a source: the VM's error.
    assert!(error.source().is_none());
    let internal: Box<dyn std::error::Error> = Box::new(Error::Internal(ErrorKind::InvalidCode));
    let source = internal.source().expect("the VM's error");
    assert_eq!(
        source.downcast_ref::<ErrorKind>(),
        Some(&ErrorKind::InvalidCode)
    );
}

#[test]
fn warnings_reach_the_warning_sink_with_control_messages() {
    let (mut lua, _) = state();
    let warnings: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
    let sink = Rc::clone(&warnings);
    lua.set_warning_sink(move |warning| sink.borrow_mut().push(warning.to_vec()));
    let source = "warn('@on') warn('a', 'b') \
                  local t = setmetatable({}, {__gc = function() error('in gc', 0) end}) t = nil";
    assert_eq!(lua.load(source).exec(), Ok(()));
    assert_eq!(
        *warnings.borrow(),
        [
            b"@on".to_vec(),
            b"ab".to_vec(),
            b"error in __gc (in gc)".to_vec()
        ]
    );
}

#[test]
fn dropping_a_state_runs_the_finalizers_still_waiting() {
    let (mut lua, printed) = state();
    let source =
        "global kept = setmetatable({}, {__gc = function() print('finalized at the end') end})";
    assert_eq!(lua.load(source).exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"");
    drop(lua);
    assert_eq!(*printed.borrow(), b"finalized at the end\n");
}

#[test]
fn the_collection_log_records_each_loop_collection_once_started() {
    let source = "local function loop() local a = {} a.self = a end loop() collectgarbage()";
    let (mut lua, _) = state();
    assert_eq!(lua.load(source).exec(), Ok(()));
    assert_eq!(lua.collections(), []);
    lua.record_collections();
    assert_eq!(lua.load(source).exec(), Ok(()));
    assert_eq!(lua.load(source).exec(), Ok(()));
    let log = lua.collections();
    assert_eq!(log.len(), 2);
    for collection in log {
        assert_eq!(collection.freed.len(), 1, "{collection}");
        assert!(collection.before > collection.after, "{collection}");
    }
}
