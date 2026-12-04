//! Tests of the host's API described once through the public API: `Api`, which lists functions,
//! constants, modules, and userdata types with their docs, parameter names, and types, and
//! `Lua::install`, which makes their bindings in a state for scripts to use.

use std::cell::Cell;
use std::rc::Rc;

use lunaferra::{
    Api, Error, ItemKind, Lua, Options, Signature, Table, Type, Types, UserData, UserDataMethods,
};

/// Returns a state with seed 0.
fn state() -> Lua {
    Lua::new(Options::default().hash_seed(0)).expect("a state")
}

/// Returns what `source` returns in `lua`, as a string, or the message of what it raised.
fn outcome(lua: &mut Lua, source: &str) -> Result<String, String> {
    lua.load(source)
        .name("=s")
        .eval::<String>()
        .map_err(|error| error.to_string())
}

thread_local! {
    /// How many times `Counter::add_methods` ran on this thread, which each state does once when
    /// it builds the type's metatable.
    static BUILT: Cell<usize> = const { Cell::new(0) };
}

/// A counter, which counts each time a state builds its metatable.
#[derive(Debug, PartialEq)]
struct Counter {
    count: i64,
}

impl UserData for Counter {
    const NAME: &'static str = "Counter";

    fn add_methods(methods: &mut UserDataMethods<Self>) {
        BUILT.with(|built| built.set(built.get() + 1));
        methods.add_getter("count", |_, counter| Ok(counter.count));
        methods.add_method_mut("add", |_, counter, n: i64| {
            counter.count += n;
            Ok(counter.count)
        });
    }
}

/// Returns an `Api` with a function, a constant, a module with a function that makes a `Counter`,
/// and the `Counter` type, each with a doc comment.
fn counter_api() -> Api {
    Api::new()
        .function("greet", |_, name: String| Ok(format!("hello, {name}")))
        .doc("Returns a greeting for `name`.")
        .params(["name"])
        .constant("START", 10_i64)
        .doc("The count a new counter starts at.")
        .module(
            "counters",
            Api::new()
                .function("new", |cx, start: Option<i64>| {
                    cx.create_userdata(Counter {
                        count: start.unwrap_or(0),
                    })
                })
                .doc("Returns a counter at `start`, or 0.")
                .params(["start"]),
        )
        .doc("Counters.")
        .userdata::<Counter>()
        .doc("A count that only grows.")
}

#[test]
fn an_api_installs_a_function_a_module_and_a_userdata_type_that_scripts_use() {
    let mut lua = state();
    lua.install(&counter_api()).expect("an install");
    assert_eq!(
        outcome(&mut lua, "return greet('world')"),
        Ok("hello, world".to_owned())
    );
    let source = "local c = counters.new(START) c:add(5) return f'{type(c)} {c.count} {c:add(1)}'";
    assert_eq!(outcome(&mut lua, source), Ok("userdata 15 16".to_owned()));
    assert_eq!(
        outcome(&mut lua, "return f'{counters.new().count}'"),
        Ok("0".to_owned())
    );
}

#[test]
fn an_installed_function_converts_its_arguments_and_raises_its_errors() {
    let api = Api::new()
        .function("greet", |_, name: String| Ok(format!("hello, {name}")))
        .function("fail", |_, ()| -> Result<(), Error> {
            Err(Error::runtime("no such thing"))
        })
        .module(
            "game",
            Api::new().function("spawn", |_, (x, y): (f64, f64)| Ok(x + y)),
        );
    let mut lua = state();
    lua.install(&api).expect("an install");
    assert_eq!(
        outcome(&mut lua, "return greet(1)"),
        Err("s:1: bad argument #1 to 'greet' (String expected, got number)".to_owned())
    );
    assert_eq!(
        outcome(&mut lua, "return f'{game.spawn(1, 2.5)}'"),
        Ok("3.5".to_owned())
    );
    assert_eq!(
        outcome(&mut lua, "return game.spawn(1)"),
        Err("s:1: bad argument #2 to 'spawn' (f64 expected, got no value)".to_owned())
    );
    assert_eq!(
        outcome(&mut lua, "local ok, e = pcall(fail) return f'{ok} {e}'"),
        Ok("false no such thing".to_owned())
    );
}

#[test]
fn installing_a_userdata_type_builds_its_metatable_once_for_each_state() {
    let api = Api::new().userdata::<Counter>();
    let built = || BUILT.with(Cell::get);
    let before = built();
    let mut lua = state();
    lua.install(&api).expect("an install");
    assert_eq!(built(), before + 1);
    // Values made after the install, and a second install, use the metatable already built.
    lua.create_userdata(Counter { count: 1 })
        .expect("a userdata");
    lua.install(&api).expect("a second install");
    assert_eq!(built(), before + 1);
    // A userdata type in a module is installed in the state, not in the module's table.
    let mut other = state();
    other
        .install(&Api::new().module("m", api))
        .expect("an install");
    assert_eq!(built(), before + 2);
    assert_eq!(
        outcome(&mut other, "return f'{next(m)}'"),
        Ok("nil".to_owned())
    );
}

#[test]
fn one_api_installs_in_several_states_whose_functions_share_its_closure() {
    let calls = Rc::new(Cell::new(0));
    let counted = Rc::clone(&calls);
    let api = Api::new().function("tick", move |_, ()| {
        counted.set(counted.get() + 1);
        Ok(counted.get())
    });
    let (mut first, mut second) = (state(), state());
    first.install(&api).expect("an install");
    second.install(&api).expect("an install");
    assert_eq!(first.load("return tick()").eval::<i64>(), Ok(1));
    assert_eq!(second.load("return tick()").eval::<i64>(), Ok(2));
    assert_eq!(first.load("return tick()").eval::<i64>(), Ok(3));
    // Each state has a function of its own, which lives on without the `Api` and the other state.
    drop((api, first));
    assert_eq!(second.load("return tick()").eval::<i64>(), Ok(4));
    assert_eq!(calls.get(), 4);
}

#[test]
fn a_constant_is_converted_anew_in_each_state() {
    let api = Api::new()
        .constant("SIZES", vec![1_i64, 2, 3])
        .constant("NAME", "lunaferra")
        .constant("NOTHING", None::<bool>);
    let (mut first, mut second) = (state(), state());
    first.install(&api).expect("an install");
    second.install(&api).expect("an install");
    let read = "return f'{type(SIZES)} {SIZES[0]} {SIZES[2]} {#SIZES} {NAME} {NOTHING}'";
    assert_eq!(
        outcome(&mut first, &format!("SIZES[0] = 7 {read}")),
        Ok("list 7 3 3 lunaferra nil".to_owned())
    );
    assert_eq!(
        outcome(&mut second, read),
        Ok("list 1 3 3 lunaferra nil".to_owned())
    );
}

#[test]
fn a_failed_install_returns_its_error_and_keeps_the_items_before_it() {
    let mut owner = state();
    let table: Table = owner.load("return {}").eval().expect("a table");
    let api = Api::new()
        .constant("FIRST", 1_i64)
        .constant("TABLE", table)
        .constant("LAST", 3_i64);
    let mut lua = state();
    assert_eq!(lua.install(&api), Err(Error::WrongState));
    assert_eq!(
        outcome(&mut lua, "return f'{FIRST} {TABLE} {LAST}'"),
        Ok("1 nil nil".to_owned())
    );
    // The table's own state installs it.
    owner.install(&api).expect("an install");
    assert_eq!(
        outcome(&mut owner, "return f'{FIRST} {type(TABLE)} {LAST}'"),
        Ok("1 table 3".to_owned())
    );
    drop(owner);
    let mut third = state();
    assert_eq!(third.install(&api), Err(Error::StateDropped));
}

#[test]
fn a_module_holds_its_items_and_its_own_modules() {
    let api = Api::new().module(
        "outer",
        Api::new()
            .constant("depth", 1_i64)
            .module("inner", Api::new().constant("depth", 2_i64)),
    );
    let mut lua = state();
    lua.install(&api).expect("an install");
    assert_eq!(
        outcome(
            &mut lua,
            "return f'{outer.depth} {outer.inner.depth} {inner}'"
        ),
        Ok("1 2 nil".to_owned())
    );
}

#[test]
fn installing_replaces_a_global_of_the_same_name() {
    let mut lua = state();
    lua.load("global print, VERSION print = 'mine' VERSION = 0")
        .exec()
        .expect("a run");
    lua.install(&Api::new().constant("VERSION", 2_i64))
        .expect("an install");
    assert_eq!(
        outcome(&mut lua, "return f'{print} {VERSION}'"),
        Ok("mine 2".to_owned())
    );
}

#[test]
fn an_item_replaces_an_earlier_item_with_its_name_or_its_userdata_type() {
    let api = Api::new()
        .function("x", |_, ()| Ok(1_i64))
        .doc("the function")
        .userdata::<Counter>()
        .module("Counter", Api::new())
        .constant("x", 2_i64)
        .userdata::<Counter>()
        .doc("the type");
    let described: Vec<_> = api
        .items()
        .iter()
        .map(|item| (item.name(), item.doc()))
        .collect();
    assert_eq!(
        described,
        [
            ("Counter", None),
            ("x", None),
            ("Counter", Some("the type"))
        ]
    );
    let mut lua = state();
    lua.install(&api).expect("an install");
    assert_eq!(
        outcome(&mut lua, "return f'{x} {type(Counter)}'"),
        Ok("2 table".to_owned())
    );
}

#[test]
fn doc_and_params_describe_the_item_added_last() {
    let api = Api::new()
        .doc("no item yet")
        .params(["nothing"])
        .function("add", |_, (a, b): (i64, i64)| Ok(a + b))
        .params(["first"])
        .params(["a", "b"])
        .doc("an older doc")
        .doc("Returns `a + b`.")
        .constant("ZERO", 0_i64)
        .params(["ignored"]);
    let items = api.items();
    assert_eq!(items.len(), 2);
    assert_eq!(
        (items[0].name(), items[0].doc()),
        ("add", Some("Returns `a + b`."))
    );
    assert!(matches!(
        items[0].kind(),
        ItemKind::Function(Signature { param_names, .. }) if *param_names == ["a", "b"]
    ));
    assert_eq!((items[1].name(), items[1].doc()), ("ZERO", None));
    assert!(matches!(items[1].kind(), ItemKind::Constant(Type::Integer)));
}

#[test]
fn items_give_each_kind_with_its_types() {
    let api = counter_api();
    let items = api.items();
    let names: Vec<_> = items.iter().map(|item| item.name()).collect();
    assert_eq!(names, ["greet", "START", "counters", "Counter"]);
    let ItemKind::Function(greet) = items[0].kind() else {
        panic!("greet is a function, not {:?}", items[0].kind());
    };
    assert_eq!(greet.param_names, ["name"]);
    assert_eq!(greet.params, Types::new(vec![Type::String], None));
    assert_eq!(greet.results, Types::new(vec![Type::String], None));
    assert!(matches!(items[1].kind(), ItemKind::Constant(Type::Integer)));
    let ItemKind::Module(counters) = items[2].kind() else {
        panic!("counters is a module, not {:?}", items[2].kind());
    };
    let new = &counters.items()[0];
    assert_eq!(
        (new.name(), new.doc()),
        ("new", Some("Returns a counter at `start`, or 0."))
    );
    let ItemKind::Function(signature) = new.kind() else {
        panic!("new is a function, not {:?}", new.kind());
    };
    assert_eq!(signature.param_names, ["start"]);
    assert_eq!(
        signature.params,
        Types::new(vec![Type::Optional(Box::new(Type::Integer))], None)
    );
    assert_eq!(signature.results, Types::new(vec![Type::Userdata], None));
    assert!(matches!(items[3].kind(), ItemKind::UserData));
    assert_eq!(items[3].doc(), Some("A count that only grows."));
}

#[test]
fn an_item_s_debug_form_shows_its_description() {
    let api = Api::new()
        .function("tick", |_, ()| Ok(()))
        .doc("Ticks.")
        .module("m", Api::new().constant("ON", true))
        .userdata::<Counter>();
    assert_eq!(
        format!("{api:?}"),
        "Api { items: [\
         Item { name: \"tick\", doc: Some(\"Ticks.\"), kind: Function(Signature { \
         param_names: [], params: Types { values: [], rest: None }, \
         results: Types { values: [], rest: None } }) }, \
         Item { name: \"m\", doc: None, kind: Module(Api { items: [\
         Item { name: \"ON\", doc: None, kind: Constant(Boolean) }] }) }, \
         Item { name: \"Counter\", doc: None, kind: UserData }] }"
    );
}
