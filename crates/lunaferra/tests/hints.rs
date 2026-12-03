//! Tests of where a runtime error points and the hint it carries when it reaches the host, through
//! the embedding API (ADR-0029: runtime errors with their source line, a caret, and a hint;
//! ADR-0056: the span of the value at fault, and hints gathered when an error leaves the script).
//!
//! Each hint has a script that gets it and near misses that get none: a wrong hint misleads, so
//! each applies only where the code shows the fix it names.

use lunaferra::{Error, Lua, Options};

/// What a test compares of a runtime error: its message, the text of the source its location
/// covers, and its hint.
#[derive(Debug, PartialEq, Eq)]
struct Raised {
    message: String,
    at: Option<String>,
    hint: Option<String>,
}

/// Runs `source`, a chunk named `=s`, in a new state, and returns the runtime error it raised.
fn raised(source: &str) -> Raised {
    let mut lua = Lua::new(Options::default().hash_seed(0)).expect("a state");
    match lua.load(source).name("=s").exec() {
        Err(Error::Runtime(error)) => Raised {
            message: String::from_utf8_lossy(&error.message).into_owned(),
            at: error.location.map(|location| {
                assert_eq!(location.chunk, b"=s");
                source[location.start..location.end].to_owned()
            }),
            hint: error.hint,
        },
        other => Raised {
            message: format!("not a runtime error: {other:?}"),
            at: None,
            hint: None,
        },
    }
}

/// Returns the runtime error that `raised` should give: `message`, pointing at `at`, with `hint`.
fn error(message: &str, at: &str, hint: Option<&str>) -> Raised {
    Raised {
        message: message.to_owned(),
        at: Some(at.to_owned()),
        hint: hint.map(str::to_owned),
    }
}

/// Checks that `source` raises `message`, pointing at `at`, with `hint`.
#[track_caller]
fn check(source: &str, message: &str, at: &str, hint: Option<&str>) {
    assert_eq!(raised(source), error(message, at, hint), "{source}");
}

// Where an error points.

#[test]
fn an_error_points_at_the_value_its_message_names() {
    check(
        "pirnt('hi')",
        "s:1: attempt to call a nil value (global 'pirnt')",
        "pirnt",
        Some("did you mean `print`?"),
    );
    check(
        "local t = {}\nt.x.y = 1",
        "s:2: attempt to index a nil value (field 'x')",
        "t.x",
        None,
    );
    check(
        "local a = 1\nreturn a + bb",
        "s:2: attempt to perform arithmetic on a nil value (global 'bb')",
        "bb",
        None,
    );
    check(
        "local up\nreturn (function() return up() end)()",
        "s:2: attempt to call a nil value (upvalue 'up')",
        "up",
        None,
    );
    // A local that a call copies to its own register points at the local's name.
    check(
        "local f\nf()",
        "s:2: attempt to call a nil value (local 'f')",
        "f",
        None,
    );
}

#[test]
fn an_error_with_no_value_read_by_an_instruction_points_at_the_whole_expression() {
    // A local or an upvalue that the instruction reads in place.
    check(
        "local t\nreturn t.x",
        "s:2: attempt to index a nil value (local 't')",
        "t.x",
        None,
    );
    check(
        "local up\nreturn (function() return up.x end)()",
        "s:2: attempt to index a nil value (upvalue 'up')",
        "up.x",
        None,
    );
    // A message that names no value.
    check(
        "return 1 < {}",
        "s:1: attempt to compare number with table",
        "1 < {}",
        None,
    );
    check(
        "for k, v in 5 do end",
        "s:1: attempt to call a number value (for iterator 'for iterator')",
        "for k, v in 5",
        None,
    );
}

#[test]
fn an_error_that_error_raises_points_nowhere_and_has_no_hint() {
    assert_eq!(
        raised("error('boom')"),
        Raised {
            message: String::from("s:1: boom"),
            at: None,
            hint: None,
        }
    );
}

#[test]
fn a_script_that_catches_an_error_sees_its_message_alone() {
    let mut lua = Lua::new(Options::default().hash_seed(0)).expect("a state");
    let message: String = lua
        .load("local ok, message = pcall(function() pirnt('hi') end) return message")
        .name("=s")
        .eval()
        .expect("pcall catches the error");
    assert_eq!(message, "s:1: attempt to call a nil value (global 'pirnt')");
}

// Did you mean.

#[test]
fn an_undefined_global_suggests_the_closest_global_or_local() {
    check(
        "local counter = 0\nreturn countr.x",
        "s:2: attempt to index a nil value (global 'countr')",
        "countr",
        Some("did you mean `counter`?"),
    );
    // An upvalue of the function counts; a local of an enclosing function that it doesn't use
    // isn't one.
    check(
        "local up = 1\nreturn (function() return up + #upp end)()",
        "s:2: attempt to get length of a nil value (global 'upp')",
        "upp",
        Some("did you mean `up`?"),
    );
    check(
        "local up = 1\nreturn (function() return #upp end)()",
        "s:2: attempt to get length of a nil value (global 'upp')",
        "upp",
        None,
    );
    check(
        "return 1 in prnt",
        "s:1: attempt to test membership in a nil value (global 'prnt')",
        "prnt",
        Some("did you mean `print`?"),
    );
}

#[test]
fn a_local_out_of_scope_or_the_name_itself_is_never_suggested() {
    check(
        "do local counter = 0 end\nreturn countr.x",
        "s:2: attempt to index a nil value (global 'countr')",
        "countr",
        None,
    );
    check(
        "countr.x = 1\nlocal counter = 0",
        "s:1: attempt to index a nil value (global 'countr')",
        "countr",
        None,
    );
    // `_ENV.x` reads the global, not the local `x` of the same name.
    check(
        "local x = 1\n_ENV.x()",
        "s:2: attempt to call a nil value (global 'x')",
        "_ENV.x",
        None,
    );
}

#[test]
fn an_undefined_field_suggests_a_key_of_its_table() {
    // A key that isn't a string, such as the 0 of `10`, is no candidate.
    check(
        "local t = {10, name = 1}\nreturn t.nmae + 1",
        "s:2: attempt to perform arithmetic on a nil value (field 'nmae')",
        "t.nmae",
        Some("did you mean `name`?"),
    );
    // A key in a register isn't a name the message can give.
    check(
        "local t, k = {width = 2}, 'widht'\nreturn t[k] | 1",
        "s:2: attempt to perform bitwise operation on a nil value (field '?')",
        "t[k]",
        None,
    );
    check(
        "local t = {width = 2}\nreturn t['widht'] | 1",
        "s:2: attempt to perform bitwise operation on a nil value (field 'widht')",
        "t['widht']",
        Some("did you mean `width`?"),
    );
}

#[test]
fn an_undefined_method_suggests_one_its_object_s_index_leads_to() {
    check(
        "local Point = {}\nPoint.__index = Point\nfunction Point.draw(self) end\n\
         local p = setmetatable({}, Point)\np:darw()",
        "s:5: attempt to call a nil value (method 'darw')",
        "p:darw",
        Some("did you mean `draw`?"),
    );
}

#[test]
fn a_name_with_no_close_match_gets_no_suggestion() {
    check(
        "frobnicate()",
        "s:1: attempt to call a nil value (global 'frobnicate')",
        "frobnicate",
        None,
    );
    // A one-letter name is one edit from every other one-letter name.
    check(
        "local t = {y = {}}\nreturn t.x.z",
        "s:2: attempt to index a nil value (field 'x')",
        "t.x",
        None,
    );
    // Only a name a script can write is suggested.
    check(
        "local t = {['na me'] = 1}\nreturn t.name()",
        "s:2: attempt to call a nil value (field 'name')",
        "t.name",
        None,
    );
}

#[test]
fn a_value_that_isn_t_nil_or_a_name_that_isn_t_looked_up_gets_no_suggestion() {
    // The value isn't `nil`.
    check(
        "local t = {name = 'x'}\nreturn t.name()",
        "s:2: attempt to call a string value (field 'name')",
        "t.name",
        None,
    );
    // A local holds `nil`, and the field read into it is gone.
    check(
        "local tbl = {alpha = 1}\nlocal x = tbl.alpah\nreturn x + 1",
        "s:3: attempt to perform arithmetic on a nil value (local 'x')",
        "x + 1",
        None,
    );
    // The table was in the register its field went to.
    check(
        "local function get() return {name = 1} end\nreturn get().nmae()",
        "s:2: attempt to call a nil value (field 'nmae')",
        "get().nmae",
        None,
    );
    // An `__index` function hides what it would find.
    check(
        "return setmetatable({}, {__index = function() end}):drw()",
        "s:1: attempt to call a nil value (method 'drw')",
        "setmetatable({}, {__index = function() end}):drw",
        None,
    );
}

#[test]
fn a_name_too_long_or_too_many_candidates_get_no_suggestion() {
    // A name of 64 bytes gets a suggestion, and one of 65 none.
    let (longest, key) = ("n".repeat(64), format!("{}x", "n".repeat(63)));
    check(
        &format!("local t = {{{key} = 1}}\nreturn t.{longest}()"),
        &format!("s:2: attempt to call a nil value (field '{longest}')"),
        &format!("t.{longest}"),
        Some(&format!("did you mean `{key}`?")),
    );
    let long = "n".repeat(65);
    check(
        &format!("local t = {{{longest} = 1}}\nreturn t.{long}()"),
        &format!("s:2: attempt to call a nil value (field '{long}')"),
        &format!("t.{long}"),
        None,
    );
    let fields = |count: usize| {
        let names: Vec<String> = (0..count).map(|at| format!("k{at} = 1")).collect();
        format!(
            "local t = {{name = 1, {}}}\nreturn t.nmae()",
            names.join(", ")
        )
    };
    // 1,000 candidate names are looked at, and 1,001 aren't.
    check(
        &fields(999),
        "s:2: attempt to call a nil value (field 'nmae')",
        "t.nmae",
        Some("did you mean `name`?"),
    );
    check(
        &fields(1_000),
        "s:2: attempt to call a nil value (field 'nmae')",
        "t.nmae",
        None,
    );
}

#[test]
fn the_suggestion_follows_100_tables_of_index_fields_and_stops_at_a_cycle() {
    // A chain of `depth` tables, each the `__index` of the one before, ends in one with `name`.
    // The loop runs as Python's `range` does, `depth - 1` times.
    let chain = |depth: usize| {
        format!(
            "local t = {{name = 1}}\nfor i = 0, {} do t = setmetatable({{}}, {{__index = t}}) end\n\
             return t.nmae()",
            depth - 1
        )
    };
    check(
        &chain(100),
        "s:3: attempt to call a nil value (field 'nmae')",
        "t.nmae",
        Some("did you mean `name`?"),
    );
    check(
        &chain(101),
        "s:3: attempt to call a nil value (field 'nmae')",
        "t.nmae",
        None,
    );
    // A table that became its own `__index` after the read is looked in once: with 600 keys,
    // looking in it twice would pass the 1,000 candidate names.
    let names: Vec<String> = (0..599).map(|at| format!("k{at} = 1")).collect();
    check(
        &format!(
            "local t = {{name = 1, {}}}\nt.__index = t\nreturn t.nmae(setmetatable(t, t))",
            names.join(", ")
        ),
        "s:3: attempt to call a nil value (field 'nmae')",
        "t.nmae",
        Some("did you mean `name`?"),
    );
}

// nonlocal.

#[test]
fn a_local_read_before_assignment_suggests_nonlocal_for_an_enclosing_local() {
    let message = "s:1: local 'count' read before assignment";
    check(
        "local function counter() count = 0 local function add() count = count + 1 end \
         add() end counter()",
        message,
        "count",
        Some("add `nonlocal count`"),
    );
    // A parameter of a function further out.
    check(
        "local function outer(count) return function() return function() count = count + 1 \
         end end end outer(1)()()",
        message,
        "count",
        Some("add `nonlocal count`"),
    );
}

#[test]
fn a_local_read_before_assignment_with_no_visible_enclosing_local_gets_no_hint() {
    check(
        "local function f() total = total + 1 end f()",
        "s:1: local 'total' read before assignment",
        "total",
        None,
    );
    // The enclosing local is declared after the closure is made.
    check(
        "local function outer() local function add() count = count + 1 end \
         local count = 0 add() end outer()",
        "s:1: local 'count' read before assignment",
        "count",
        None,
    );
    // The enclosing local's block ended before the closure is made.
    check(
        "local function outer() do local count = 0 end \
         local function add() count = count + 1 end add() end outer()",
        "s:1: local 'count' read before assignment",
        "count",
        None,
    );
}

// tostring.

#[test]
fn a_string_plus_a_number_suggests_tostring_or_an_f_string() {
    let hint = Some("convert with `tostring(n)`, or use an f-string");
    check(
        "local n = 3\nreturn 'total: ' + n",
        "s:2: attempt to add a 'string' with a 'number'",
        "'total: ' + n",
        hint,
    );
    check(
        "return 1 + 'x'",
        "s:1: attempt to add a 'number' with a 'string'",
        "1 + 'x'",
        hint,
    );
}

#[test]
fn another_operator_or_operand_with_a_string_gets_no_hint() {
    check(
        "return 'a' - 1",
        "s:1: attempt to sub a 'string' with a 'number'",
        "'a' - 1",
        None,
    );
    check(
        "return 'a' + {}",
        "s:1: attempt to add a 'string' with a 'table'",
        "'a' + {}",
        None,
    );
}

// Call it with `:`.

#[test]
fn a_method_called_with_a_dot_suggests_a_colon() {
    check(
        "local Dog = {}\nfunction Dog:speak() return self.name end\nreturn Dog.speak()",
        "s:2: attempt to index a nil value (local 'self')",
        "self.name",
        Some("call it with `:`"),
    );
}

#[test]
fn a_self_that_isn_t_a_method_s_or_isn_t_nil_gets_no_hint() {
    check(
        "local self = nil\nreturn self.x",
        "s:2: attempt to index a nil value (local 'self')",
        "self.x",
        None,
    );
    check(
        "local function f(a, self) return self.x end\nreturn f(1)",
        "s:1: attempt to index a nil value (local 'self')",
        "self.x",
        None,
    );
    check(
        "local Dog = {}\nfunction Dog:speak() return self.name end\nreturn Dog.speak(5)",
        "s:2: attempt to index a number value (local 'self')",
        "self.name",
        None,
    );
}

// Length.

#[test]
fn a_list_or_a_tuple_indexed_out_of_range_gives_its_length() {
    check(
        "local l = [10, 20, 30]\nreturn l[5]",
        "s:2: list index out of range",
        "l[5]",
        Some("the list has 3 elements, at indexes -3 to 2"),
    );
    check(
        "local l = []\nl[0] = 1",
        "s:2: list index out of range",
        "l[0]",
        Some("the list is empty"),
    );
    check(
        "local i, l = 7, [1]\nl[i] = 1",
        "s:2: list index out of range",
        "l[i]",
        Some("the list has 1 element, at indexes -1 to 0"),
    );
    check(
        "local t = (1, 2)\nreturn t[-3]",
        "s:2: tuple index out of range",
        "t[-3]",
        Some("the tuple has 2 elements, at indexes -2 to 1"),
    );
    // The list was in the register the element goes to.
    check(
        "local function make() return [1] end\nreturn make()[3]",
        "s:2: list index out of range",
        "make()[3]",
        Some("the list has 1 element, at indexes -1 to 0"),
    );
}

#[test]
fn a_list_an_index_metamethod_led_to_gives_no_length() {
    check(
        "local t = setmetatable({}, {__index = [1]})\nreturn t[5]",
        "s:2: list index out of range",
        "t[5]",
        None,
    );
}
