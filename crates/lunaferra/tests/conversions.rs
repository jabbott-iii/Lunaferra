//! Tests of the conversions between Rust and Lua values through the public API: `FromLua` and
//! `IntoLua` for each type that implements them, `Vec` to and from lists, `HashSet` to and from
//! sets, `HashMap` to and from tables (ADR-0026), and `FromLuaMulti` and `IntoLuaMulti` for the
//! values of calls.

use std::collections::{HashMap, HashSet};

use lunaferra::{
    Error, FromLua, FromLuaMulti, Function, IntoLua, IntoLuaMulti, Lua, Options, Value, Values,
    Variadic,
};

/// Returns a state with seed 0.
fn state() -> Lua {
    Lua::new(Options::default().hash_seed(0)).expect("a state")
}

/// Returns what `source` gives in a new state, converted into `R`.
fn eval<R: FromLuaMulti>(source: &str) -> Result<R, Error> {
    state().load(source).eval()
}

/// Returns what the script `check` returns when it gets `value`, converted into a Lua value, as
/// `...`.
fn checked<T: IntoLua>(value: T, check: &str) -> Result<String, Error> {
    let mut lua = state();
    let value = value.into_lua(&mut lua)?;
    lua.load(check).args([value]).eval()
}

/// Returns the error for a value of Lua type `from` that the Rust type `to` can't hold.
fn refused<T>(from: &'static str, to: &'static str) -> Result<T, Error> {
    Err(Error::FromLua { from, to })
}

#[test]
fn values_are_taken_in_order_then_nil() {
    let mut values = Values::new(vec![Value::Integer(1), Value::Boolean(true)]);
    assert_eq!((values.len(), values.is_empty()), (2, false));
    assert_eq!(values.next_value(), Value::Integer(1));
    assert_eq!(values.next_value(), Value::Boolean(true));
    assert_eq!((values.len(), values.is_empty()), (0, true));
    assert_eq!(values.next_value(), Value::Nil);
    assert_eq!(Values::default(), Values::new(Vec::new()));
}

#[test]
fn scalars_and_strings_convert_both_ways() {
    let mut lua = state();
    let id: Function = lua
        .load("return function(...) return ... end")
        .eval()
        .expect("a function");
    let results: (bool, i64, f64, String, Vec<u8>, Value) = id
        .call(
            &mut lua,
            (
                true,
                -3,
                0.5,
                "text".to_owned(),
                b"\xffbytes".to_vec(),
                Value::Nil,
            ),
        )
        .expect("the results");
    assert_eq!(
        results,
        (
            true,
            -3,
            0.5,
            "text".to_owned(),
            b"\xffbytes".to_vec(),
            Value::Nil
        )
    );
    let strings: (Value, Value) = id
        .call(&mut lua, ("str", b"bytes".as_slice()))
        .expect("the results");
    assert_eq!(
        strings,
        (
            Value::String(b"str".to_vec()),
            Value::String(b"bytes".to_vec())
        )
    );
}

#[test]
fn a_float_is_never_an_integer_but_an_integer_becomes_the_nearest_float() {
    assert_eq!(eval::<f64>("return 7"), Ok(7.0));
    assert_eq!(
        eval::<f64>("return 9007199254740993"),
        Ok(9_007_199_254_740_992.0)
    );
    assert_eq!(eval::<i64>("return 7.0"), refused("number", "i64"));
    assert_eq!(eval::<f64>("return '7'"), refused("string", "f64"));
}

#[test]
fn no_conversion_tests_truth_or_turns_strings_into_numbers() {
    assert_eq!(eval::<bool>("return nil"), refused("nil", "bool"));
    assert_eq!(eval::<bool>("return 0"), refused("number", "bool"));
    assert_eq!(eval::<i64>("return '1'"), refused("string", "i64"));
    assert_eq!(eval::<String>("return 1"), refused("number", "String"));
    assert_eq!(eval::<Vec<u8>>("return 1"), refused("number", "Vec<u8>"));
    // A list is never a string's bytes.
    assert_eq!(eval::<Vec<u8>>("return [1]"), refused("list", "Vec<u8>"));
}

#[test]
fn a_string_that_isn_t_utf_8_converts_only_to_bytes() {
    assert_eq!(
        eval::<String>("return '\\xff'"),
        refused("string", "String")
    );
    assert_eq!(eval::<Vec<u8>>("return '\\xff'"), Ok(vec![0xff]));
}

#[test]
fn option_holds_nil_as_none() {
    assert_eq!(eval::<Option<i64>>("return nil"), Ok(None));
    assert_eq!(eval::<Option<i64>>("return 2"), Ok(Some(2)));
    assert_eq!(
        eval::<Option<i64>>("return true"),
        refused("boolean", "i64")
    );
    assert_eq!(
        checked(None::<i64>, "return tostring(...)"),
        Ok("nil".to_owned())
    );
    assert_eq!(
        checked(Some(5_i64), "return tostring(...)"),
        Ok("5".to_owned())
    );
}

#[test]
fn a_vec_converts_from_a_list_or_a_table_s_keys_from_0() {
    assert_eq!(eval::<Vec<i64>>("return [3, 4, 5]"), Ok(vec![3, 4, 5]));
    assert_eq!(eval::<Vec<i64>>("return []"), Ok(Vec::new()));
    assert_eq!(eval::<Vec<i64>>("return {10, 20}"), Ok(vec![10, 20]));
    assert_eq!(
        eval::<Vec<String>>("return {[0] = 'a', [1] = 'b', [5] = 'far', name = 'x'}"),
        Ok(vec!["a".to_owned(), "b".to_owned()])
    );
    assert_eq!(
        eval::<Vec<Vec<i64>>>("return [ [1], [], [2, 3] ]"),
        Ok(vec![vec![1], Vec::new(), vec![2, 3]])
    );
    assert_eq!(eval::<Vec<i64>>("return (1, 2)"), refused("tuple", "Vec"));
    assert_eq!(
        eval::<Vec<i64>>("return [1, 'two']"),
        refused("string", "i64")
    );
    assert_eq!(
        eval::<Vec<i64>>("return {1, 'two'}"),
        refused("string", "i64")
    );
}

#[test]
fn a_vec_converts_into_a_new_list() {
    let check = "local xs = ... return f'{type(xs)} {#xs} {xs[0]} {xs[-1]}'";
    assert_eq!(
        checked(vec![1_i64, 2, 3], check),
        Ok("list 3 1 3".to_owned())
    );
    assert_eq!(
        checked(
            Vec::<i64>::new(),
            "local xs = ... return f'{type(xs)} {#xs}'"
        ),
        Ok("list 0".to_owned())
    );
    assert_eq!(
        checked(
            vec![vec!["a"], vec!["b", "c"]],
            "local xs = ... return xs[1][1]"
        ),
        Ok("c".to_owned())
    );
}

#[test]
fn a_hash_set_converts_from_and_into_a_set() {
    assert_eq!(
        eval::<HashSet<i64>>("return set([1, 2, 2, 3])"),
        Ok(HashSet::from([1, 2, 3]))
    );
    assert_eq!(eval::<HashSet<i64>>("return set([])"), Ok(HashSet::new()));
    assert_eq!(
        eval::<HashSet<i64>>("return {1}"),
        refused("table", "HashSet")
    );
    assert_eq!(
        eval::<HashSet<i64>>("return set(['one'])"),
        refused("string", "i64")
    );
    let check = "local s = ... return f'{type(s)} {#s} {2 in s} {4 in s}'";
    assert_eq!(
        checked(HashSet::from([1_i64, 2, 3]), check),
        Ok("set 3 true false".to_owned())
    );
}

#[test]
fn a_hash_map_converts_from_and_into_a_table() {
    assert_eq!(
        eval::<HashMap<String, i64>>("return {width = 640, height = 480}"),
        Ok(HashMap::from([
            ("width".to_owned(), 640),
            ("height".to_owned(), 480)
        ]))
    );
    assert_eq!(
        eval::<HashMap<i64, String>>("return {'a', 'b'}"),
        Ok(HashMap::from([(0, "a".to_owned()), (1, "b".to_owned())]))
    );
    assert_eq!(eval::<HashMap<i64, i64>>("return {}"), Ok(HashMap::new()));
    assert_eq!(
        eval::<HashMap<i64, i64>>("return [1]"),
        refused("list", "HashMap")
    );
    assert_eq!(
        eval::<HashMap<i64, i64>>("return {a = 1}"),
        refused("string", "i64")
    );
    assert_eq!(
        eval::<HashMap<i64, i64>>("return {'x'}"),
        refused("string", "i64")
    );
    let check = "local t = ... return f'{type(t)} {t.width} {t.height}'";
    assert_eq!(
        checked(HashMap::from([("width", 640_i64), ("height", 480)]), check),
        Ok("table 640 480".to_owned())
    );
}

#[test]
fn a_hash_map_with_a_key_a_table_refuses_fails_to_convert() {
    let mut lua = state();
    let refused = HashMap::from([(None::<i64>, 1_i64)]).into_lua(&mut lua);
    assert_eq!(
        refused.map_err(|error| error.to_string()),
        Err("table index is nil".to_owned())
    );
}

#[test]
fn a_collection_of_another_state_s_handles_fails_to_convert() {
    let mut lua = state();
    let mut other = state();
    let foreign = Value::Table(other.create_table().expect("a table"));
    assert_eq!(
        vec![Value::Integer(1), foreign.clone()].into_lua(&mut lua),
        Err(Error::WrongState)
    );
    assert_eq!(
        HashMap::from([(1_i64, foreign.clone())]).into_lua(&mut lua),
        Err(Error::WrongState)
    );
    assert_eq!(
        Some(vec![foreign]).into_lua(&mut lua),
        Err(Error::WrongState)
    );
}

#[test]
fn results_convert_into_tuples_of_every_size() {
    let source = "return 1, 2, 3, 4, 5, 6, 7, 8, 9";
    assert_eq!(eval::<()>(source), Ok(()));
    assert_eq!(eval::<(i64,)>(source), Ok((1,)));
    assert_eq!(eval::<(i64, i64)>(source), Ok((1, 2)));
    assert_eq!(eval::<(i64, i64, i64)>(source), Ok((1, 2, 3)));
    assert_eq!(eval::<(i64, i64, i64, i64)>(source), Ok((1, 2, 3, 4)));
    assert_eq!(
        eval::<(i64, i64, i64, i64, i64)>(source),
        Ok((1, 2, 3, 4, 5))
    );
    assert_eq!(
        eval::<(i64, i64, i64, i64, i64, i64)>(source),
        Ok((1, 2, 3, 4, 5, 6))
    );
    assert_eq!(
        eval::<(i64, i64, i64, i64, i64, i64, i64)>(source),
        Ok((1, 2, 3, 4, 5, 6, 7))
    );
    assert_eq!(
        eval::<(i64, i64, i64, i64, i64, i64, i64, i64)>(source),
        Ok((1, 2, 3, 4, 5, 6, 7, 8))
    );
    assert_eq!(
        eval::<Variadic<i64>>(source),
        Ok(Variadic((1..=9).collect()))
    );
    // A value past the last is `nil`, and the first that fails stops the conversion.
    assert_eq!(eval::<(i64, Option<i64>)>("return 1"), Ok((1, None)));
    assert_eq!(eval::<(i64, i64)>("return 1"), refused("nil", "i64"));
    assert_eq!(
        eval::<(i64, bool)>("return 1, 2"),
        refused("number", "bool")
    );
    assert_eq!(
        eval::<Variadic<i64>>("return 1, 'x'"),
        refused("string", "i64")
    );
    assert_eq!(eval::<Variadic<i64>>("return"), Ok(Variadic(Vec::new())));
}

#[test]
fn arguments_convert_from_tuples_of_every_size() {
    let mut lua = state();
    let count: Function = lua
        .load("return function(...) return select('#', ...) end")
        .eval()
        .expect("a function");
    let mut call =
        |args: Vec<Value>| -> i64 { count.call(&mut lua, Variadic(args)).expect("the count") };
    assert_eq!(call(Vec::new()), 0);
    let counts = [
        count.call(&mut lua, ()),
        count.call(&mut lua, (1,)),
        count.call(&mut lua, (1, 2)),
        count.call(&mut lua, (1, 2, 3)),
        count.call(&mut lua, (1, 2, 3, 4)),
        count.call(&mut lua, (1, 2, 3, 4, 5)),
        count.call(&mut lua, (1, 2, 3, 4, 5, 6)),
        count.call(&mut lua, (1, 2, 3, 4, 5, 6, 7)),
        count.call(&mut lua, (1, 2, 3, 4, 5, 6, 7, 8)),
        count.call(&mut lua, Variadic(vec![1_i64; 9])),
    ];
    assert_eq!(counts, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(Ok));
    // A handle becomes a value as it is; the call checks its state.
    let mut other = state();
    let foreign = other.create_table().expect("a table");
    assert_eq!(
        (1, foreign.clone()).into_lua_multi(&mut lua),
        Ok(vec![Value::Integer(1), Value::Table(foreign.clone())])
    );
    assert_eq!(
        count.call::<_, _, i64>(&mut lua, (1, foreign.clone())),
        Err(Error::WrongState)
    );
    assert_eq!(
        count.call::<_, _, i64>(&mut lua, Variadic(vec![foreign])),
        Err(Error::WrongState)
    );
    // The first part that fails to convert stops the conversion.
    assert_eq!(
        (1, HashMap::from([(None::<i64>, 1_i64)]), 2)
            .into_lua_multi(&mut lua)
            .map_err(|error| error.to_string()),
        Err("table index is nil".to_owned())
    );
}

#[test]
fn a_value_converts_into_itself() {
    let mut lua = state();
    let value = Value::Float(0.25);
    assert_eq!(Value::from_lua(value.clone(), &mut lua), Ok(value.clone()));
    assert_eq!(value.clone().into_lua(&mut lua), Ok(value));
}
