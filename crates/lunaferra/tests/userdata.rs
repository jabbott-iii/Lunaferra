//! Tests of userdata through the public API: `UserData` types with methods, fields, and
//! metamethods, which scripts use; `UserDataRef`, the host's handle to one, with its Rust value and
//! its user values; and the loop collector and finalizers, which free a userdata and run its
//! `__gc`.

use std::cell::Cell;
use std::rc::Rc;

use lunaferra::{
    Collectable, Error, Function, Lua, MetaMethod, Options, Table, UserData, UserDataMethods,
    UserDataRef, Value,
};

/// Returns a state with seed 0, whose loop collector runs only when asked.
fn state() -> Lua {
    let gc = lunaferra::Gc {
        pause: 100,
        automatic: false,
    };
    Lua::new(Options::default().hash_seed(0).gc(gc)).expect("a state")
}

/// A point, with fields, methods, and metamethods.
#[derive(Debug, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

impl UserData for Point {
    const NAME: &'static str = "Point";

    fn add_methods(methods: &mut UserDataMethods<Self>) {
        methods.add_getter("x", |_, point| Ok(point.x));
        methods.add_getter("y", |_, point| Ok(point.y));
        methods.add_setter("x", |_, point, x: f64| {
            point.x = x;
            Ok(())
        });
        // A second method of the same name replaces the first.
        methods.add_method("length", |_, _, ()| Ok(0.0));
        methods.add_method("length", |_, point, ()| Ok(point.x.hypot(point.y)));
        methods.add_method_mut("scale", |_, point, factor: f64| {
            point.x *= factor;
            point.y *= factor;
            Ok(())
        });
        methods.add_method("visit", |cx, _, visitor: Function| {
            visitor.call::<_, _, ()>(cx, ())
        });
        methods.add_method_mut("visit_mut", |cx, _, visitor: Function| {
            visitor.call::<_, _, ()>(cx, ())
        });
        methods.add_meta_function(MetaMethod::Add, |_, (a, b): (UserDataRef, UserDataRef)| {
            let (a, b) = (a.borrow::<Self>()?, b.borrow::<Self>()?);
            Ok(Self {
                x: a.x + b.x,
                y: a.y + b.y,
            })
        });
        methods.add_meta_method(MetaMethod::Len, |_, _, ()| Ok(2));
        methods.add_meta_method(MetaMethod::Eq, |_, point, other: UserDataRef| {
            let other = other.borrow::<Self>()?;
            Ok(point.x == other.x && point.y == other.y)
        });
        methods.add_meta_method_mut(MetaMethod::Call, |_, point, dx: f64| {
            point.x += dx;
            Ok(point.x)
        });
    }
}

/// A counter, with methods but no fields, and two user values.
#[derive(Debug)]
struct Counter(i64);

impl UserData for Counter {
    const NAME: &'static str = "Counter";
    const USER_VALUES: u16 = 2;

    fn add_methods(methods: &mut UserDataMethods<Self>) {
        methods.add_method_mut("increment", |_, counter, ()| {
            counter.0 += 1;
            Ok(counter.0)
        });
    }
}

/// A value with nothing for scripts to use.
struct Opaque;

impl UserData for Opaque {
    const NAME: &'static str = "Opaque";
}

/// A value whose every key is read and written by its `__index` and `__newindex` metamethods.
#[derive(Default)]
struct Dynamic {
    written: Vec<String>,
}

impl UserData for Dynamic {
    const NAME: &'static str = "Dynamic";

    fn add_methods(methods: &mut UserDataMethods<Self>) {
        assert_eq!(format!("{methods:?}"), "UserDataMethods { .. }");
        methods.add_meta_method(MetaMethod::Index, |_, _, key: Value| {
            Ok(format!("<{}>", key.type_name()))
        });
        methods.add_meta_method_mut(
            MetaMethod::NewIndex,
            |_, dynamic, (key, value): (String, i64)| {
                dynamic.written.push(format!("{key}={value}"));
                Ok(())
            },
        );
    }
}

/// A node of a graph, which counts the calls of its finalizer and the drops of its Rust value.
struct Node {
    finalized: Rc<Cell<u32>>,
    dropped: Rc<Cell<u32>>,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.dropped.set(self.dropped.get() + 1);
    }
}

impl UserData for Node {
    const NAME: &'static str = "Node";
    const USER_VALUES: u16 = 1;

    fn add_methods(methods: &mut UserDataMethods<Self>) {
        methods.add_meta_method(MetaMethod::Gc, |_, node, ()| {
            node.finalized.set(node.finalized.get() + 1);
            Ok(())
        });
    }
}

/// Returns a state with the globals `Point`, `NewPoint`, `Counter`, `Opaque`, and `Dynamic`,
/// functions that make each type's values: `Point` through its call's `Context`, and the rest by
/// returning the Rust value.
fn with_types() -> Lua {
    let mut lua = state();
    let globals = lua.globals().expect("the globals");
    let point = lua
        .create_function(|cx, (x, y): (f64, f64)| cx.create_userdata(Point { x, y }))
        .expect("a function");
    let new_point = lua
        .create_function(|_, (x, y): (f64, f64)| Ok(Point { x, y }))
        .expect("a function");
    let counter = lua
        .create_function(|_, start: i64| Ok(Counter(start)))
        .expect("a function");
    let opaque = lua.create_function(|_, ()| Ok(Opaque)).expect("a function");
    let dynamic = lua
        .create_function(|_, ()| Ok(Dynamic::default()))
        .expect("a function");
    for (name, function) in [
        ("Point", point),
        ("NewPoint", new_point),
        ("Counter", counter),
        ("Opaque", opaque),
        ("Dynamic", dynamic),
    ] {
        globals.raw_set(&mut lua, name, function).expect("a store");
    }
    lua
}

/// Returns what `source`, run in `lua` as the chunk `s`, returned as a string, or the message of
/// its error.
fn outcome(lua: &mut Lua, source: &str) -> Result<String, String> {
    lua.load(source)
        .name("=s")
        .eval::<String>()
        .map_err(|error| error.to_string())
}

/// Returns the message of the error that `body`, the body of a function, raises in `lua`, as a
/// script's `pcall` catches it.
fn caught(lua: &mut Lua, body: &str) -> String {
    let source =
        format!("local ok, e = pcall(function() {body} end) assert(not ok, 'no error') return e");
    outcome(lua, &source).expect("pcall returns the message")
}

#[test]
fn a_script_reads_and_writes_fields_and_calls_methods() {
    let mut lua = with_types();
    assert_eq!(
        outcome(
            &mut lua,
            "local a = Point(3, 4)
             local before = f'{a.x} {a.y} {a:length()}'
             a.x = 6
             a:scale(0.5)
             return f'{type(a)} {before} {a.x} {a.y} {a.missing} {a[1]}'"
        ),
        Ok("userdata 3.0 4.0 5.0 3.0 2.0 nil nil".to_owned())
    );
    assert_eq!(
        outcome(
            &mut lua,
            "local c = Counter(41) return f'{c:increment()} {c:increment()} {type(c)}'"
        ),
        Ok("42 43 userdata".to_owned())
    );
}

#[test]
fn a_script_uses_a_userdata_s_metamethods() {
    let mut lua = with_types();
    assert_eq!(
        outcome(
            &mut lua,
            "local a, b = Point(1, 2), NewPoint(10, 20)
             local sum = a + b
             return f'{sum.x} {sum.y} {#a} {a == NewPoint(1, 2)} {a == b} {a(0.5)} {a.x}'"
        ),
        Ok("11.0 22.0 2 true false 1.5 1.5".to_owned())
    );
}

#[test]
fn a_userdata_is_written_by_its_type_s_name_and_its_object_id() {
    let mut lua = with_types();
    assert_eq!(
        outcome(
            &mut lua,
            "local a, b, o = Point(0, 0), Counter(0), Opaque()
             return f'{b} {a} {o} {b}'"
        ),
        Ok("Counter: #1 Point: #2 Opaque: #3 Counter: #1".to_owned())
    );
}

#[test]
fn every_value_of_a_type_shares_one_metatable_and_its_methods() {
    let mut lua = with_types();
    assert_eq!(
        outcome(
            &mut lua,
            "local a, b, c = Point(0, 0), NewPoint(1, 1), Counter(0)
             return f'{getmetatable(a) == getmetatable(b)} {getmetatable(a) == getmetatable(c)} \
                       {a.length == b.length} {getmetatable(a).__name}'"
        ),
        Ok("true false true Point".to_owned())
    );
}

#[test]
fn a_type_without_fields_or_methods_can_t_be_indexed() {
    let mut lua = with_types();
    assert_eq!(
        caught(&mut lua, "local o = Opaque() return o.x"),
        "s:1: attempt to index a userdata value (local 'o')"
    );
    assert_eq!(
        caught(&mut lua, "local o = Opaque() o.x = 1"),
        "s:1: attempt to index a userdata value (local 'o')"
    );
    assert_eq!(
        caught(&mut lua, "local c = Counter(0) c.count = 1"),
        "s:1: attempt to index a userdata value (local 'c')"
    );
}

#[test]
fn a_type_s_index_and_newindex_metamethods_get_what_no_field_takes() {
    let mut lua = with_types();
    let dynamic: UserDataRef = lua
        .load("local d = Dynamic() d.size = 3 d.depth = 4 return d")
        .eval()
        .expect("a userdata");
    assert_eq!(
        dynamic.borrow::<Dynamic>().expect("a borrow").written,
        ["size=3", "depth=4"]
    );
    let globals = lua.globals().expect("the globals");
    globals.raw_set(&mut lua, "d", dynamic).expect("a store");
    assert_eq!(
        outcome(&mut lua, "return f'{d.size} {d[1]} {d[true]}'"),
        Ok("<string> <number> <boolean>".to_owned())
    );
}

#[test]
fn a_method_called_on_another_value_raises_lua_s_argument_error() {
    let mut lua = with_types();
    assert_eq!(
        caught(&mut lua, "local f = Point(0, 0).length f(1)"),
        "s:1: bad argument #1 to 'f' (Point expected, got number)"
    );
    assert_eq!(
        caught(
            &mut lua,
            "local t = {length = Point(0, 0).length} t:length()"
        ),
        "s:1: calling 'length' on bad self (Point expected, got table)"
    );
    assert_eq!(
        caught(&mut lua, "local a = Point(0, 0) a.length(Counter(0))"),
        "s:1: bad argument #1 to 'length' (Point expected, got userdata)"
    );
    assert_eq!(
        caught(&mut lua, "local a = Point(0, 0) a:scale('x')"),
        "s:1: bad argument #1 to 'scale' (f64 expected, got string)"
    );
}

#[test]
fn writing_a_field_without_a_setter_or_with_a_bad_value_raises_an_error() {
    let mut lua = with_types();
    for (body, message) in [
        (
            "local a = Point(0, 0) a.x = 'far'",
            "bad value for field 'x' of Point (can't convert a string value to f64)",
        ),
        (
            "local a = Point(0, 0) a.y = 1",
            "Point has no field 'y' to set",
        ),
        (
            "local a = Point(0, 0) a.z = 1",
            "Point has no field 'z' to set",
        ),
        (
            "local a = Point(0, 0) a[1] = 1",
            "Point has no field to set at a number key",
        ),
    ] {
        assert_eq!(caught(&mut lua, body), message, "{body}");
    }
}

#[test]
fn a_method_that_borrows_a_value_borrowed_mutably_raises_an_error() {
    let mut lua = with_types();
    assert_eq!(
        caught(
            &mut lua,
            "local a = Point(3, 4) a:visit_mut(function() return a:length() end)"
        ),
        "the Point value is already borrowed"
    );
    assert_eq!(
        caught(
            &mut lua,
            "local a = Point(3, 4) a:visit(function() a:scale(2) end)"
        ),
        "the Point value is already borrowed"
    );
    // Methods that only read nest.
    assert_eq!(
        outcome(
            &mut lua,
            "local a, n = Point(3, 4), nil
             a:visit(function() nonlocal n n = a:length() end)
             return f'{n}'"
        ),
        Ok("5.0".to_owned())
    );
}

#[test]
fn the_host_borrows_a_userdata_s_rust_value() {
    let mut lua = with_types();
    let point = lua
        .create_userdata(Point { x: 1.0, y: 2.0 })
        .expect("a userdata");
    assert_eq!(
        *point.borrow::<Point>().expect("a borrow"),
        Point { x: 1.0, y: 2.0 }
    );
    point.borrow_mut::<Point>().expect("a borrow").x = 5.0;
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "p", point.clone())
        .expect("a store");
    assert_eq!(outcome(&mut lua, "return f'{p.x}'"), Ok("5.0".to_owned()));

    assert_eq!(
        point.borrow::<Counter>().map(|_| ()),
        Err(Error::FromLua {
            from: "userdata",
            to: "Counter"
        })
    );
    assert_eq!(
        point.borrow_mut::<Counter>().map(|_| ()),
        Err(Error::FromLua {
            from: "userdata",
            to: "Counter"
        })
    );
    {
        let held = point.borrow_mut::<Point>().expect("a borrow");
        assert_eq!(
            point.borrow::<Point>().map(|_| ()),
            Err(Error::Borrowed("Point"))
        );
        assert_eq!(held.x, 5.0);
        // A script that reads the field while the host holds the borrow gets the same error.
        assert_eq!(
            caught(&mut lua, "return p.x"),
            "the Point value is already borrowed"
        );
    }
    let read = point.borrow::<Point>().expect("a borrow");
    assert_eq!(
        point.borrow_mut::<Point>().map(|_| ()),
        Err(Error::Borrowed("Point"))
    );
    assert_eq!(read.y, 2.0);
    assert_eq!(
        Error::Borrowed("Point").to_string(),
        "the Point value is already borrowed"
    );
}

#[test]
fn a_userdata_handle_converts_from_and_into_its_value() {
    let mut lua = with_types();
    let counter = lua.create_userdata(Counter(0)).expect("a userdata");
    let globals = lua.globals().expect("the globals");
    globals
        .raw_set(&mut lua, "c", counter.clone())
        .expect("a store");
    let value: Value = lua.load("return c").eval().expect("a value");
    assert_eq!(value.type_name(), "userdata");
    assert_eq!(value, Value::UserData(counter.clone()));
    let again: UserDataRef = lua.load("return c").eval().expect("a userdata");
    assert_eq!(again, counter);
    let other = lua.create_userdata(Counter(0)).expect("a userdata");
    assert_ne!(other, counter);
    assert_eq!(
        lua.load("return 1").eval::<UserDataRef>(),
        Err(Error::FromLua {
            from: "number",
            to: "UserDataRef"
        })
    );
    assert!(format!("{counter:?}").starts_with("UserDataRef {"));
}

#[test]
fn a_userdata_s_user_values_hold_lua_values_for_the_host() {
    let mut lua = with_types();
    let counter = lua.create_userdata(Counter(0)).expect("a userdata");
    assert_eq!(counter.user_value::<_, Value>(&mut lua, 0), Ok(Value::Nil));
    assert_eq!(counter.set_user_value(&mut lua, 0, "first"), Ok(true));
    assert_eq!(counter.set_user_value(&mut lua, 1, 2), Ok(true));
    assert_eq!(
        counter.user_value::<_, String>(&mut lua, 0),
        Ok("first".to_owned())
    );
    assert_eq!(counter.user_value::<_, i64>(&mut lua, 1), Ok(2));
    // Past the last user value, nothing is set and `nil` is read.
    assert_eq!(counter.set_user_value(&mut lua, 2, 3), Ok(false));
    assert_eq!(counter.user_value::<_, Option<i64>>(&mut lua, 2), Ok(None));
    assert_eq!(
        counter.user_value::<_, i64>(&mut lua, 0),
        Err(Error::FromLua {
            from: "string",
            to: "i64"
        })
    );
    let table = lua.create_table().expect("a table");
    assert_eq!(counter.set_user_value(&mut lua, 0, table.clone()), Ok(true));
    assert_eq!(counter.user_value::<_, Table>(&mut lua, 0), Ok(table));
}

#[test]
fn a_userdata_handle_is_checked_against_its_state() {
    let mut lua = with_types();
    let mut other = with_types();
    let counter = lua.create_userdata(Counter(0)).expect("a userdata");
    let foreign = other.create_table().expect("a table");
    assert_eq!(
        counter.user_value::<_, Value>(&mut other, 0),
        Err(Error::WrongState)
    );
    assert_eq!(
        counter.set_user_value(&mut other, 0, 1),
        Err(Error::WrongState)
    );
    assert_eq!(
        counter.set_user_value(&mut lua, 0, foreign),
        Err(Error::WrongState)
    );
    // Each state builds the type's metatable of its own.
    let point = other
        .create_userdata(Point { x: 3.0, y: 4.0 })
        .expect("a userdata");
    let globals = other.globals().expect("the globals");
    globals.raw_set(&mut other, "p", point).expect("a store");
    assert_eq!(
        outcome(&mut other, "return f'{p:length()}'"),
        Ok("5.0".to_owned())
    );

    drop(lua);
    assert_eq!(
        counter.user_value::<_, Value>(&mut other, 0),
        Err(Error::StateDropped)
    );
    assert_eq!(
        counter.set_user_value(&mut other, 0, 1),
        Err(Error::StateDropped)
    );
    // The Rust value outlives its state.
    assert_eq!(counter.borrow::<Counter>().expect("a borrow").0, 0);
}

/// Returns a new node in `lua`, and the counts of its finalizer's calls and its Rust value's drops.
fn node(lua: &mut Lua) -> (UserDataRef, Rc<Cell<u32>>, Rc<Cell<u32>>) {
    let (finalized, dropped) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let node = lua
        .create_userdata(Node {
            finalized: Rc::clone(&finalized),
            dropped: Rc::clone(&dropped),
        })
        .expect("a userdata");
    (node, finalized, dropped)
}

#[test]
fn collect_frees_a_loop_through_a_user_value_that_the_host_dropped_and_finalizes_it_once() {
    let mut lua = state();
    let (node, finalized, dropped) = node(&mut lua);
    let holder = lua.create_table().expect("a table");
    holder
        .raw_set(&mut lua, "node", node.clone())
        .expect("a store");
    assert_eq!(node.set_user_value(&mut lua, 0, holder.clone()), Ok(true));
    lua.record_collections();

    // While the host holds the loop, nothing is freed or finalized.
    lua.collect().expect("a collection");
    assert_eq!((finalized.get(), dropped.get()), (0, 0));
    drop((node, holder));

    // The first collection finds the loop and runs the finalizer, which keeps it alive until it
    // returns; the next frees the loop and drops the Rust value.
    lua.collect().expect("a collection");
    assert_eq!((finalized.get(), dropped.get()), (1, 0));
    lua.collect().expect("a collection");
    assert_eq!((finalized.get(), dropped.get()), (1, 1));
    lua.collect().expect("a collection");
    assert_eq!((finalized.get(), dropped.get()), (1, 1));

    let freed: Vec<_> = lua
        .collections()
        .iter()
        .map(|collection| collection.freed.len())
        .collect();
    assert_eq!(freed, [0, 0, 2, 0]);
    let mut kinds: Vec<_> = lua.collections()[2]
        .freed
        .iter()
        .map(|object| match object {
            Collectable::Userdata(_) => "userdata",
            Collectable::Table(_) => "table",
            _ => "other",
        })
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["table", "userdata"]);
}

#[test]
fn dropping_the_state_finalizes_a_userdata_the_host_still_holds() {
    let mut lua = state();
    let (node, finalized, dropped) = node(&mut lua);
    drop(lua);
    assert_eq!((finalized.get(), dropped.get()), (1, 0));
    // The handle keeps the Rust value, which goes with the last handle.
    assert_eq!(node.borrow::<Node>().map(|_| ()), Ok(()));
    drop(node);
    assert_eq!(dropped.get(), 1);
}

#[test]
fn a_userdata_that_the_host_drops_is_finalized_at_the_next_operation() {
    let mut lua = state();
    let (node, finalized, dropped) = node(&mut lua);
    drop(node);
    assert_eq!((finalized.get(), dropped.get()), (0, 0));
    lua.load("local x = 1").exec().expect("a run");
    assert_eq!((finalized.get(), dropped.get()), (1, 1));
}
