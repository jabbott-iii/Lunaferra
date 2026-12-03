//! Tests of the minimal embedding API through its public items: making a state, its output and
//! warnings, running chunks, the names messages give them, the conversion of their results into
//! Rust types, the errors a host gets, and the collection log.

use std::cell::RefCell;
use std::rc::Rc;

use lunaferra::{Error, FromLua, Lua, Options, Value};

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
    assert_eq!(
        lua.load("local t = nil\nprint(t.x)")
            .name("@main.lua")
            .exec(),
        Err(Error::Runtime(
            b"main.lua:2: attempt to index a nil value (local 't')".to_vec()
        ))
    );
    assert_eq!(
        lua.load("return 1 + {}").name("=calc").eval::<i64>(),
        Err(Error::Runtime(
            b"calc:1: attempt to perform arithmetic on a table value".to_vec()
        ))
    );
    assert_eq!(lua.load("print('still here')").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"still here\n");
}

#[test]
fn an_error_value_gives_its_text_as_lua_writes_it() {
    let (mut lua, _) = state();
    assert_eq!(
        lua.load("error('boom')").name("=chunk").exec(),
        Err(Error::Runtime(b"chunk:1: boom".to_vec()))
    );
    assert_eq!(
        lua.load("error(42)").exec(),
        Err(Error::Runtime(b"42".to_vec()))
    );
    assert_eq!(
        lua.load("error({})").eval::<Value>(),
        Err(Error::Runtime(b"(error object is a table value)".to_vec()))
    );
}

#[test]
fn the_value_of_an_error_is_released() {
    let (mut lua, printed) = state();
    let raised = lua
        .load("error(setmetatable({}, {__gc = function() print('released') end}))")
        .exec();
    assert_eq!(
        raised,
        Err(Error::Runtime(b"(error object is a table value)".to_vec()))
    );
    assert_eq!(lua.load("print('after')").exec(), Ok(()));
    assert_eq!(*printed.borrow(), b"released\nafter\n");
}

#[test]
fn a_chunk_without_a_name_is_named_by_its_source() {
    let (mut lua, _) = state();
    assert_eq!(
        lua.load("error('boom')").exec(),
        Err(Error::Runtime(
            b"[string \"error('boom')\"]:1: boom".to_vec()
        ))
    );
    assert_eq!(
        lua.load("error('first')\nprint('second')").exec(),
        Err(Error::Runtime(
            b"[string \"error('first')...\"]:1: first".to_vec()
        ))
    );
    let long = format!("error('long') -- {}", "x".repeat(100));
    assert_eq!(
        lua.load(&long).exec(),
        Err(Error::Runtime(
            format!(
                "[string \"error('long') -- {}...\"]:1: long",
                "x".repeat(28)
            )
            .into_bytes()
        ))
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
fn a_result_the_minimal_value_can_t_hold_fails_to_convert() {
    for (source, from) in [
        ("return {}", "table"),
        ("return print", "function"),
        ("return [1]", "list"),
        ("return (1,)", "tuple"),
        ("return set()", "set"),
    ] {
        assert_eq!(
            eval::<Value>(source),
            Err(Error::FromLua { from, to: "Value" }),
            "{source}"
        );
        assert_eq!(
            eval::<i64>(source),
            Err(Error::FromLua { from, to: "Value" }),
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
    let texts = [
        Error::Syntax(b"input:1: unexpected symbol near '\xff'".to_vec()),
        Error::Runtime(b"main.lua:2: boom".to_vec()),
        Error::FromLua {
            from: "table",
            to: "Value",
        },
    ]
    .map(|error| error.to_string());
    assert_eq!(
        texts,
        [
            "input:1: unexpected symbol near '\u{fffd}'",
            "main.lua:2: boom",
            "can't convert a table value to Value",
        ]
    );
    let error: Box<dyn std::error::Error> = Box::new(Error::Runtime(b"boom".to_vec()));
    assert_eq!(error.to_string(), "boom");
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
