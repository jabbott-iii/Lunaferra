//! Tests of `TypeInfo` and `TypeInfoMulti` through the public API: the Lunaferra type of every
//! type that `FromLua` and `IntoLua` support, as `Type` writes it, the types of a call's values,
//! and that each type admits the value its conversion makes.

use std::collections::{HashMap, HashSet};
use std::fmt::Debug;

use lunaferra::{
    FromLua, Function, IntoLua, List, Lua, Options, Set, Table, Thread, Tuple, Type, TypeInfo,
    TypeInfoMulti, Types, UserData, UserDataRef, Value, Variadic,
};

/// A userdata type.
#[derive(Clone, Debug, PartialEq)]
struct Point;

impl UserData for Point {
    const NAME: &'static str = "Point";
}

/// Returns the type of `T`, as `Display` writes it.
fn written<T: TypeInfo>() -> String {
    T::type_info().to_string()
}

#[test]
fn each_value_type_has_its_lunaferra_type() {
    let types = [
        written::<Value>(),
        written::<bool>(),
        written::<i64>(),
        written::<f64>(),
        written::<String>(),
        written::<&str>(),
        written::<Vec<u8>>(),
        written::<&[u8]>(),
    ];
    assert_eq!(
        types,
        [
            "any", "boolean", "integer", "number", "string", "string", "string", "string"
        ]
    );
}

#[test]
fn an_option_is_its_type_or_nil_once() {
    let types = [
        written::<Option<i64>>(),
        written::<Option<Option<i64>>>(),
        written::<Option<Value>>(),
        written::<Option<Vec<String>>>(),
        written::<Vec<Option<String>>>(),
        written::<Option<HashMap<String, i64>>>(),
    ];
    assert_eq!(
        types,
        [
            "integer?",
            "integer?",
            "any",
            "list<string>?",
            "list<string?>",
            "{[string]: integer}?"
        ]
    );
    assert_eq!(
        <Option<Option<i64>>>::type_info(),
        Type::Optional(Box::new(Type::Integer))
    );
}

#[test]
fn each_collection_type_has_the_type_of_its_items() {
    let types = [
        written::<Vec<i64>>(),
        written::<Vec<Vec<f64>>>(),
        written::<HashSet<String>>(),
        written::<HashMap<String, Vec<bool>>>(),
        written::<HashMap<i64, HashSet<i64>>>(),
    ];
    assert_eq!(
        types,
        [
            "list<integer>",
            "list<list<number>>",
            "set<string>",
            "{[string]: list<boolean>}",
            "{[integer]: set<integer>}"
        ]
    );
}

#[test]
fn each_handle_and_userdata_type_has_its_lunaferra_type() {
    let types = [
        written::<Table>(),
        written::<Function>(),
        written::<List>(),
        written::<Tuple>(),
        written::<Set>(),
        written::<Thread>(),
        written::<UserDataRef>(),
        written::<Point>(),
        written::<Option<Point>>(),
        written::<Vec<Point>>(),
    ];
    assert_eq!(
        types,
        [
            "table",
            "function",
            "list<any>",
            "tuple",
            "set<any>",
            "thread",
            "userdata",
            "Point",
            "Point?",
            "list<Point>"
        ]
    );
    assert_eq!(Point::type_info(), Type::Named("Point"));
}

#[test]
fn a_call_s_values_have_a_type_each_or_any_number_of_one_type() {
    let one = |ty| vec![ty];
    assert_eq!(<()>::type_info_multi(), Types::default());
    assert_eq!(<()>::type_info_multi(), Types::new(Vec::new(), None));
    assert_eq!(i64::type_info_multi(), Types::new(one(Type::Integer), None));
    assert_eq!(
        <Variadic<String>>::type_info_multi(),
        Types::new(Vec::new(), Some(Type::String))
    );
    assert_eq!(
        <(i64,)>::type_info_multi(),
        Types::new(one(Type::Integer), None)
    );
    assert_eq!(
        <(i64, bool)>::type_info_multi().values,
        [Type::Integer, Type::Boolean]
    );
    assert_eq!(
        <(i64, bool, f64)>::type_info_multi().values,
        [Type::Integer, Type::Boolean, Type::Number]
    );
    assert_eq!(
        <(i64, bool, f64, String)>::type_info_multi().values,
        [Type::Integer, Type::Boolean, Type::Number, Type::String]
    );
    assert_eq!(
        <(i64, bool, f64, String, Table)>::type_info_multi().values,
        [
            Type::Integer,
            Type::Boolean,
            Type::Number,
            Type::String,
            Type::Table
        ]
    );
    assert_eq!(
        <(i64, bool, f64, String, Table, Value)>::type_info_multi().values,
        [
            Type::Integer,
            Type::Boolean,
            Type::Number,
            Type::String,
            Type::Table,
            Type::Any
        ]
    );
    assert_eq!(
        <(i64, bool, f64, String, Table, Value, Thread)>::type_info_multi().values,
        [
            Type::Integer,
            Type::Boolean,
            Type::Number,
            Type::String,
            Type::Table,
            Type::Any,
            Type::Thread
        ]
    );
    let eight = <(i64, bool, f64, String, Table, Value, Thread, Point)>::type_info_multi();
    assert_eq!(
        eight,
        Types::new(
            vec![
                Type::Integer,
                Type::Boolean,
                Type::Number,
                Type::String,
                Type::Table,
                Type::Any,
                Type::Thread,
                Type::Named("Point")
            ],
            None
        )
    );
}

#[test]
fn a_type_built_by_the_host_writes_as_an_annotation() {
    let ty = Type::Map(
        Box::new(Type::Named("Point")),
        Box::new(Type::Optional(Box::new(Type::Set(Box::new(
            Type::Function,
        ))))),
    );
    assert_eq!(ty.to_string(), "{[Point]: set<function>?}");
}

/// Returns whether a value of the type `ty` may be `value`, checking the value's own type only, not
/// the types of a collection's items, which converting the value back checks.
fn admits(ty: &Type, value: &Value) -> bool {
    match (ty, value) {
        (Type::Optional(inner), value) => matches!(value, Value::Nil) || admits(inner, value),
        (Type::Any, _)
        | (Type::Boolean, Value::Boolean(_))
        | (Type::Integer, Value::Integer(_))
        | (Type::Number, Value::Integer(_) | Value::Float(_))
        | (Type::String, Value::String(_))
        | (Type::Table | Type::Map(..), Value::Table(_))
        | (Type::Function, Value::Function(_))
        | (Type::Thread, Value::Thread(_))
        | (Type::Tuple, Value::Tuple(_))
        | (Type::List(_), Value::List(_))
        | (Type::Set(_), Value::Set(_))
        | (Type::Userdata, Value::UserData(_)) => true,
        (Type::Named(name), Value::UserData(userdata)) => {
            *name == Point::NAME && userdata.borrow::<Point>().is_ok()
        }
        _ => false,
    }
}

/// Checks that `T`'s type admits the value that `sample` converts into in `lua`, and that the
/// value converts back into `sample`.
fn check<T>(lua: &mut Lua, sample: T)
where
    T: FromLua + IntoLua + Clone + Debug + PartialEq,
{
    let value = sample.clone().into_lua(lua).expect("a conversion");
    assert!(
        admits(&T::type_info(), &value),
        "{} doesn't admit {value:?}",
        T::type_info()
    );
    assert_eq!(T::from_lua(value, lua).expect("a conversion back"), sample);
}

#[test]
fn each_type_admits_the_value_its_conversion_makes() {
    let mut lua = Lua::new(Options::default().hash_seed(0)).expect("a state");
    check(&mut lua, Value::Integer(1));
    check(&mut lua, true);
    check(&mut lua, -7_i64);
    check(&mut lua, 0.5_f64);
    check(&mut lua, "text".to_owned());
    check(&mut lua, b"\xff".to_vec());
    check(&mut lua, Some(3_i64));
    check(&mut lua, None::<i64>);
    check(&mut lua, vec![vec![1.5_f64], Vec::new()]);
    check(&mut lua, HashSet::from([1_i64, 2]));
    check(&mut lua, HashMap::from([("a".to_owned(), vec![true])]));
    let (table, function, list, tuple, set): (Table, Function, List, Tuple, Set) = lua
        .load("return {}, print, [1], (1, 2), set([1])")
        .eval()
        .expect("one value of each type");
    let thread = lua.create_thread(&function).expect("a thread");
    check(&mut lua, table);
    check(&mut lua, function);
    check(&mut lua, list);
    check(&mut lua, tuple);
    check(&mut lua, set);
    check(&mut lua, thread);
    let point = lua.create_userdata(Point).expect("a userdata");
    check(&mut lua, point.clone());
    let value = Point.into_lua(&mut lua).expect("a userdata");
    assert!(admits(&Point::type_info(), &value));
    assert!(!admits(&Point::type_info(), &Value::Nil));
}
