//! Tests of name resolution through the public API: what each name means, the function-wide locals
//! and upvalues of each function, the reads that check for an assignment, and the self-recursive
//! functions that need no upvalue for their own names.

use lunaferra_compiler::{
    Binding, Declaration, Error, ErrorKind, FunctionRef, FunctionScope, Meaning, Place, Resolution,
    Slot, TopLevel, Upvalue, UpvalueSource, VarId, VariableKind, resolve, resolve_with,
};
use lunaferra_syntax::compact::Attrib;
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};

/// A chunk's source and the resolution of its names.
struct Chunk {
    source: &'static str,
    resolution: Resolution,
}

/// Resolves `source`, which must have no syntax or compile error.
fn chunk(source: &'static str) -> Chunk {
    let resolution = resolved(source, None).expect("the names resolve");
    Chunk { source, resolution }
}

/// Resolves `source`, which must have no syntax or compile error, as the interactive prompt
/// resolves a line, with [`TopLevel::Globals`].
fn prompt_chunk(source: &'static str) -> Chunk {
    let resolution = resolved(source, Some(TopLevel::Globals)).expect("the names resolve");
    Chunk { source, resolution }
}

/// Resolves `source`, which must have no syntax error, with [`resolve`] when `top_level` is
/// `None`, and otherwise with [`resolve_with`] and `top_level`.
fn resolved(source: &str, top_level: Option<TopLevel>) -> Result<Resolution, Error> {
    let bytes = source.as_bytes();
    let lexed =
        lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).expect("the source lexes");
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .expect("the source has no syntax error");
    match top_level {
        Some(top_level) => resolve_with(bytes, &lexed, &tree, top_level),
        None => resolve(bytes, &lexed, &tree),
    }
}

impl Chunk {
    /// Returns the offset of the `nth` appearance of `name` as a whole word, counting from 0.
    fn offset(&self, name: &str, nth: usize) -> u32 {
        let bytes = self.source.as_bytes();
        let word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        let at = (0..bytes.len())
            .filter(|&at| {
                bytes[at..].starts_with(name.as_bytes())
                    && (at == 0 || !word(&bytes[at - 1]))
                    && !bytes.get(at + name.len()).is_some_and(word)
            })
            .nth(nth)
            .expect("the name appears that many times");
        u32::try_from(at).expect("the source is short")
    }

    /// Returns what the `nth` appearance of `name` means.
    fn meaning(&self, name: &str, nth: usize) -> Meaning {
        self.resolution
            .meaning(self.offset(name, nth))
            .expect("the name has a meaning")
    }

    /// Returns the place of the variable that the `nth` appearance of `name` names.
    fn place(&self, name: &str, nth: usize) -> Place {
        match self.meaning(name, nth) {
            Meaning::Bound(Binding::Variable(place)) => place,
            other => panic!("`{name}` #{nth} means {other:?}, not a variable"),
        }
    }

    /// Returns the variable or the constant that the `nth` appearance of `name` names.
    fn var(&self, name: &str, nth: usize) -> VarId {
        match self.meaning(name, nth) {
            Meaning::Bound(Binding::Constant(var)) => var,
            _ => self.place(name, nth).var,
        }
    }

    /// Returns the scope of the `nth` function body in the source, counting from 0.
    fn scope(&self, nth: usize) -> &FunctionScope {
        &self.resolution.functions()[nth].1
    }

    /// Returns the names of a scope's upvalues and their sources.
    fn upvalues(&self, scope: &FunctionScope) -> Vec<(String, UpvalueSource)> {
        scope
            .upvalues
            .iter()
            .map(|&Upvalue { var, source }| (self.name(var), source))
            .collect()
    }

    /// Returns the names of a scope's function-wide locals.
    fn locals(&self, scope: &FunctionScope) -> Vec<String> {
        scope.locals.iter().map(|&var| self.name(var)).collect()
    }

    fn name(&self, var: VarId) -> String {
        String::from_utf8_lossy(&self.resolution[var].name).into_owned()
    }
}

/// The place of a variable in a register, read with or without a check.
fn register(var: VarId, check: bool) -> Meaning {
    Meaning::Bound(Binding::Variable(Place {
        var,
        slot: Slot::Register,
        check,
    }))
}

/// The place of a variable in an upvalue, read with or without a check.
fn upvalue(var: VarId, index: u8, check: bool) -> Meaning {
    Meaning::Bound(Binding::Variable(Place {
        var,
        slot: Slot::Upvalue(index),
        check,
    }))
}

/// A global in the chunk, where `_ENV` is the chunk's upvalue 0.
fn chunk_global() -> Meaning {
    Meaning::Global {
        env: Binding::Variable(Place {
            var: VarId::ENV,
            slot: Slot::Upvalue(0),
            check: false,
        }),
    }
}

// Function-wide locals.

#[test]
fn a_name_both_branches_assign_is_a_function_wide_local_read_with_no_check() {
    let chunk = chunk("if c then x = 1 else x = 2 end print(x)");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["x"]);
    assert_eq!(chunk.resolution[x].kind, VariableKind::FunctionWide);
    assert_eq!(chunk.resolution[x].function, Some(FunctionRef::Chunk));
    assert_eq!(chunk.meaning("x", 1), register(x, false));
    assert_eq!(chunk.meaning("x", 2), register(x, false));
    assert_eq!(chunk.meaning("c", 0), chunk_global());
    assert_eq!(chunk.meaning("print", 0), chunk_global());
}

#[test]
fn a_read_that_one_branch_may_skip_the_assignment_before_is_checked() {
    let chunk = chunk("if c then x = 1 elseif d then x = 2 end print(x)");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 2), register(x, true));
}

#[test]
fn a_read_after_an_if_whose_every_branch_assigns_is_not_checked() {
    let chunk = chunk("if c then x = 1 elseif d then y = 0 x = 2 else x = 3 end print(x)");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 3), register(x, false));
    // `y` is assigned in one branch only.
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["x", "y"]);
}

#[test]
fn a_read_before_the_first_assignment_is_checked_and_one_after_is_not() {
    let chunk = chunk("print(x) x = 1 print(x) x = x + 1");
    let x = chunk.var("x", 1);
    assert_eq!(chunk.meaning("x", 0), register(x, true));
    assert_eq!(chunk.meaning("x", 2), register(x, false));
    // The value is read before the assignment that follows it.
    assert_eq!(chunk.meaning("x", 4), register(x, false));
}

#[test]
fn a_value_read_in_its_own_first_assignment_is_checked() {
    let chunk = chunk("x = x");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 0), register(x, false));
    assert_eq!(chunk.meaning("x", 1), register(x, true));
}

#[test]
fn branches_that_end_without_reaching_the_end_of_the_if_count_as_assigning() {
    let chunk = chunk("if c then return elseif d then x = 1 else error() end print(x)");
    let x = chunk.var("x", 0);
    // `error()` returns, as far as the compiler knows, so the `else` path counts.
    assert_eq!(chunk.meaning("x", 1), register(x, true));
    let chunk = self::chunk("if c then return elseif d then x = 1 else return end print(x)");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 1), register(x, false));
}

#[test]
fn code_after_a_return_a_goto_or_a_break_needs_no_check() {
    let chunk = chunk(
        "do return print(x) end print(x) x = 1\n\
         while c do goto out print(y) end y = 2 ::out::\n\
         while c do break print(z) end z = 3",
    );
    assert!(chunk.place("x", 0).check);
    assert!(!chunk.place("x", 1).check);
    assert!(!chunk.place("y", 0).check);
    assert!(!chunk.place("z", 0).check);
}

#[test]
fn an_if_that_no_path_leaves_makes_the_code_after_it_unreachable() {
    let chunk = chunk("if c then return else return end print(x) x = 1");
    assert!(!chunk.place("x", 0).check);
    let chunk = self::chunk("do return end if c then x = 1 end print(x)");
    assert!(!chunk.place("x", 1).check);
}

#[test]
fn a_loop_body_may_run_no_times_so_what_it_assigns_is_checked_after_it() {
    let chunk = chunk(
        "while c do x = 1 print(x) end print(x)\n\
         for i = 0, 3 do y = 1 end print(y)\n\
         for k, v in pairs(t) do z = 1 end print(z)",
    );
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 1), register(x, false));
    assert_eq!(chunk.meaning("x", 2), register(x, true));
    assert!(chunk.place("y", 1).check);
    assert!(chunk.place("z", 1).check);
}

#[test]
fn a_numeric_for_reads_its_start_stop_and_step_before_its_variable_is_in_scope() {
    let chunk = chunk("local i = 0 for i = i, last, step do print(i) end");
    let outer = chunk.var("i", 0);
    let control = chunk.var("i", 1);
    assert_eq!(chunk.meaning("i", 2), register(outer, false));
    assert_eq!(chunk.meaning("i", 3), register(control, false));
    assert_eq!(chunk.meaning("last", 0), chunk_global());
    assert_eq!(chunk.meaning("step", 0), chunk_global());
    assert_eq!(chunk.resolution[control].kind, VariableKind::ForControl);
}

#[test]
fn a_repeat_body_runs_once_so_what_it_assigns_is_not_checked_after_it() {
    let chunk = chunk("repeat x = 1 local y = x until x print(x)");
    assert!(!chunk.place("x", 2).check);
    assert!(!chunk.place("x", 3).check);
    // The condition sees the body's locals.
    let y = chunk.var("y", 0);
    assert_eq!(chunk.resolution[y].kind, VariableKind::Local(None));
}

#[test]
fn a_repeat_body_that_may_break_early_leaves_what_it_assigns_checked() {
    let chunk = chunk("repeat if c then break end x = 1 until x print(x)");
    assert!(!chunk.place("x", 1).check);
    assert!(chunk.place("x", 2).check);
    // A `break` in a loop inside the body leaves that loop, not the `repeat`.
    let chunk = self::chunk("repeat while c do break end x = 1 until c print(x)");
    assert!(!chunk.place("x", 1).check);
}

#[test]
fn a_label_goes_back_to_what_was_assigned_when_its_block_began() {
    let chunk = chunk("x = 1 do y = 1 ::again:: print(x, y) y = 2 end print(y)");
    // A `goto` may reach the label from anywhere in its block, after the block's start.
    assert!(!chunk.place("x", 1).check);
    assert!(chunk.place("y", 1).check);
    // `y = 2` runs on every path out of the block.
    assert!(!chunk.place("y", 3).check);
}

#[test]
fn a_closure_reads_an_outer_local_with_no_check_once_it_is_assigned_where_the_closure_is_made() {
    let chunk = chunk(
        "x = 1 g = function() return x, y end y = 2\n\
         function h() return y end",
    );
    let (x, y) = (chunk.var("x", 0), chunk.var("y", 1));
    assert_eq!(chunk.meaning("x", 1), upvalue(x, 0, false));
    assert_eq!(chunk.meaning("y", 0), upvalue(y, 1, true));
    assert_eq!(chunk.meaning("y", 2), upvalue(y, 0, false));
    // What a closure assigns runs only when it is called.
    let chunk = self::chunk("function f() nonlocal z z = 1 end print(z) z = 2");
    assert!(chunk.place("z", 2).check);
}

#[test]
fn a_function_reads_its_own_function_wide_locals_by_its_own_paths() {
    let chunk = chunk("function f() if c then x = 1 end return x end");
    let x = chunk.var("x", 0);
    assert_eq!(
        chunk.resolution[x].function,
        Some(FunctionRef::Body(chunk.resolution.functions()[0].0))
    );
    assert_eq!(chunk.meaning("x", 1), register(x, true));
    assert_eq!(chunk.locals(chunk.scope(0)), ["x"]);
}

#[test]
fn an_assignment_in_a_nested_function_makes_its_own_local() {
    let chunk = chunk("x = 1 local n = 0 function g() x = 2 n = 3 return x end");
    let outer = chunk.var("x", 0);
    let inner = chunk.var("x", 1);
    assert_ne!(outer, inner);
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["x", "g"]);
    assert_eq!(chunk.locals(chunk.scope(0)), ["x", "n"]);
    assert_eq!(chunk.meaning("x", 2), register(inner, false));
    assert!(chunk.scope(0).upvalues.is_empty());
}

#[test]
fn nonlocal_names_the_variable_of_the_nearest_enclosing_function_that_has_one() {
    let chunk = chunk(
        "x = 1 local n = 0\n\
         function g()\n\
           nonlocal x, n\n\
           x = 2 n = n + 1\n\
           function h() x = 3 end\n\
         end",
    );
    let x = chunk.var("x", 0);
    let n = chunk.var("n", 0);
    assert_eq!(chunk.locals(chunk.scope(0)), ["h"]);
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [
            ("x".to_owned(), UpvalueSource::Local),
            ("n".to_owned(), UpvalueSource::Local)
        ]
    );
    assert_eq!(chunk.meaning("x", 2), upvalue(x, 0, false));
    assert_eq!(chunk.meaning("n", 3), upvalue(n, 1, false));
    // A `nonlocal` declaration covers the functions nested in its own, too.
    assert!(chunk.locals(chunk.scope(1)).is_empty());
    assert_eq!(chunk.meaning("x", 3), upvalue(x, 0, false));
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [("x".to_owned(), UpvalueSource::Upvalue(0))]
    );
    assert!(chunk.resolution[x].captured);
    assert!(chunk.resolution[n].captured);
    assert_eq!(chunk.resolution.meaning(chunk.offset("x", 1)), None);
}

#[test]
fn a_nonlocal_chain_reaches_the_variable_through_each_function() {
    let chunk = chunk(
        "local count = 0\n\
         function f()\n\
           nonlocal count\n\
           function g() nonlocal count count = 1 end\n\
         end",
    );
    let count = chunk.var("count", 0);
    assert_eq!(chunk.meaning("count", 3), upvalue(count, 0, false));
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("count".to_owned(), UpvalueSource::Local)]
    );
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [("count".to_owned(), UpvalueSource::Upvalue(0))]
    );
}

#[test]
fn a_global_declaration_makes_its_names_global_in_its_function_and_those_nested_in_it() {
    let chunk = chunk(
        "global x\n\
         x = 1 y = 2\n\
         function g() x = 3 return x end",
    );
    assert_eq!(chunk.meaning("x", 1), chunk_global());
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["y", "g"]);
    assert!(chunk.locals(chunk.scope(0)).is_empty());
    let env = Binding::Variable(Place {
        var: VarId::ENV,
        slot: Slot::Upvalue(0),
        check: false,
    });
    assert_eq!(chunk.meaning("x", 2), Meaning::Global { env });
    assert_eq!(chunk.meaning("x", 3), Meaning::Global { env });
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("_ENV".to_owned(), UpvalueSource::Upvalue(0))]
    );
    // A declaration without a value generates no code.
    assert_eq!(chunk.resolution.meaning(chunk.offset("x", 0)), None);
}

#[test]
fn global_star_makes_every_name_its_function_and_those_nested_in_it_assign_global() {
    let chunk = chunk(
        "global *\n\
         x = 1\n\
         function g() y = 2 local z = 3 z = 4 end",
    );
    assert!(chunk.resolution.chunk().locals.is_empty());
    assert!(chunk.scope(0).locals.is_empty());
    assert_eq!(chunk.meaning("x", 0), chunk_global());
    assert_eq!(chunk.meaning("g", 0), chunk_global());
    assert!(matches!(chunk.meaning("y", 0), Meaning::Global { .. }));
    // A local in scope is still the local.
    let z = chunk.var("z", 0);
    assert_eq!(chunk.meaning("z", 1), register(z, false));
}

#[test]
fn global_star_leaves_an_enclosing_function_s_variable_to_the_name_that_names_it() {
    let chunk = chunk(
        "x = 1\n\
         function f()\n\
           global *\n\
           x = 2\n\
           print(x)\n\
         end",
    );
    // `global *` restores Lua's rule: an assignment writes the variable in scope, or a global.
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 1), upvalue(x, 0, false));
    assert_eq!(chunk.meaning("x", 2), upvalue(x, 0, false));
}

// The top level of the interactive prompt.

#[test]
fn resolve_with_locals_resolves_as_resolve_does() {
    let source = "x = 1 local y = 2 function f() z = x + y end global w w = 3";
    assert_eq!(
        resolved(source, Some(TopLevel::Locals)),
        resolved(source, None)
    );
    assert_eq!(TopLevel::default(), TopLevel::Locals);
}

#[test]
fn top_level_globals_make_what_the_main_function_assigns_global() {
    let chunk = prompt_chunk(
        "x = 1\n\
         if x then y = 2 end\n\
         function g() return x + y end\n\
         print(x, y)",
    );
    assert!(chunk.resolution.chunk().locals.is_empty());
    for (name, nth) in [("x", 0), ("x", 1), ("y", 0), ("g", 0), ("x", 3), ("y", 2)] {
        assert_eq!(chunk.meaning(name, nth), chunk_global(), "{name} #{nth}");
    }
    // A function nested in the main function finds them as globals too, through its upvalue for
    // the chunk's `_ENV`.
    assert!(matches!(chunk.meaning("x", 2), Meaning::Global { .. }));
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("_ENV".to_owned(), UpvalueSource::Upvalue(0))]
    );
}

#[test]
fn top_level_globals_leave_a_local_in_scope_the_local() {
    let chunk = prompt_chunk("local z = 1 z = 2 do local w w = 3 end w = 4");
    let z = chunk.var("z", 0);
    assert_eq!(chunk.meaning("z", 1), register(z, false));
    let w = chunk.var("w", 0);
    assert_eq!(chunk.meaning("w", 1), register(w, false));
    assert_eq!(chunk.meaning("w", 2), chunk_global());
    assert!(chunk.resolution.chunk().locals.is_empty());
}

#[test]
fn top_level_globals_leave_nested_functions_their_own_locals() {
    // Unlike `global *`, which covers the functions nested in its own, the prompt's top level
    // leaves each function the language's rule, so `x` in `f` and in `h` is a local of each.
    let chunk = prompt_chunk(
        "x = 0\n\
         function f()\n\
           x = 1\n\
           local function h() x = 2 return x end\n\
           return x\n\
         end",
    );
    assert_eq!(chunk.meaning("x", 0), chunk_global());
    assert_eq!(chunk.meaning("f", 0), chunk_global());
    assert_eq!(chunk.locals(chunk.scope(0)), ["x"]);
    assert_eq!(chunk.locals(chunk.scope(1)), ["x"]);
    let in_f = chunk.var("x", 1);
    let in_h = chunk.var("x", 2);
    assert_ne!(in_f, in_h);
    assert_eq!(chunk.meaning("x", 3), register(in_h, false));
    assert_eq!(chunk.meaning("x", 4), register(in_f, false));
}

#[test]
fn top_level_globals_keep_the_declarations_of_the_line() {
    // `global <const> *` still makes every global of the line read-only, and `nonlocal` in a
    // nested function finds no variable of the main function, as Python finds none at a module's
    // top level.
    assert_eq!(
        resolved("global <const> *\nx = 1", Some(TopLevel::Globals))
            .expect_err("the line assigns a read-only global")
            .kind,
        ErrorKind::AssignToConst {
            name: b"x".to_vec()
        }
    );
    assert_eq!(
        resolved(
            "x = 1 function f() nonlocal x x = 2 end",
            Some(TopLevel::Globals)
        )
        .expect_err("the main function has no variable `x`")
        .kind,
        ErrorKind::NoEnclosingVariable {
            name: b"x".to_vec()
        }
    );
    assert_eq!(
        resolved("x = 1 global x", Some(TopLevel::Globals))
            .expect_err("the declaration comes after the use")
            .kind,
        ErrorKind::DeclaredAfterUse {
            declaration: Declaration::Global,
            name: b"x".to_vec(),
            line: 1,
        }
    );
}

#[test]
fn a_global_declaration_with_a_value_and_a_global_function_assign_their_globals() {
    let chunk = chunk("global x, y = 1, 2 global function f() return f end");
    assert_eq!(chunk.meaning("x", 0), chunk_global());
    assert_eq!(chunk.meaning("y", 0), chunk_global());
    assert_eq!(chunk.meaning("f", 0), chunk_global());
    // A global function reads its name as a global, through `_ENV`.
    assert!(matches!(chunk.meaning("f", 1), Meaning::Global { .. }));
    assert!(chunk.resolution.chunk().locals.is_empty());
}

#[test]
fn a_repeated_global_declaration_that_agrees_with_the_first_is_allowed() {
    let chunk = chunk("global x = 1 global x = 2");
    assert_eq!(chunk.meaning("x", 1), chunk_global());
}

#[test]
fn a_local_in_scope_takes_the_assignment_and_one_out_of_scope_does_not() {
    let chunk = chunk("local x = 1 x = 2 do local y = 1 y = 2 end y = 3");
    let x = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 1), register(x, false));
    assert_eq!(chunk.resolution[x].kind, VariableKind::Local(None));
    let block = chunk.var("y", 0);
    assert_eq!(chunk.var("y", 1), block);
    let wide = chunk.var("y", 2);
    assert_ne!(wide, block);
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["y"]);
}

#[test]
fn a_local_s_value_reads_the_name_in_scope_before_the_local() {
    let chunk = chunk("local x = 1 do local x = x end");
    let outer = chunk.var("x", 0);
    assert_eq!(chunk.meaning("x", 2), register(outer, false));
    assert_ne!(chunk.var("x", 1), outer);
}

#[test]
fn each_kind_of_variable_is_declared_with_its_kind() {
    let chunk = chunk(
        "local function f(a, ...rest)\n\
           for i = 0, 3 do end\n\
           for k, v in pairs(rest) do end\n\
           local c <close>, d <const> = nil, {}\n\
           return a\n\
         end",
    );
    let kinds = [
        ("f", VariableKind::LocalFunction),
        ("a", VariableKind::Parameter),
        ("rest", VariableKind::VarargTable),
        ("i", VariableKind::ForControl),
        ("k", VariableKind::ForControl),
        ("v", VariableKind::ForVariable),
        ("c", VariableKind::Local(Some(Attrib::Close))),
        ("d", VariableKind::Local(Some(Attrib::Const))),
    ];
    for (name, kind) in kinds {
        let var = chunk.var(name, 0);
        assert_eq!(chunk.resolution[var].kind, kind, "{name}");
        assert_eq!(
            kind.is_read_only(),
            matches!(name, "rest" | "i" | "k" | "c" | "d"),
            "{name}"
        );
    }
    let function = chunk.resolution.functions()[0].0;
    assert_eq!(
        chunk.resolution[chunk.var("a", 0)].function,
        Some(FunctionRef::Body(function))
    );
    assert_eq!(
        chunk.resolution[chunk.var("f", 0)].function,
        Some(FunctionRef::Chunk)
    );
    assert!(!VariableKind::FunctionWide.is_read_only());
    assert!(!VariableKind::Environment.is_read_only());
}

#[test]
fn a_const_local_with_a_constant_value_is_a_constant_that_no_closure_captures() {
    let chunk = chunk(
        "local n <const> = 10\n\
         local a <const>, b <const> = 1, 'two'\n\
         local p <const> = (n)\n\
         local q <const> = nil\n\
         local r <const>, s <const> = true\n\
         local t <const> = {}\n\
         local u <const> = false\n\
         local w <const> = 1, 2\n\
         function g() return n, a, b, p, q, u end",
    );
    for name in ["n", "b", "p", "q", "u"] {
        let var = chunk
            .resolution
            .variables()
            .iter()
            .position(|v| &*v.name == name.as_bytes())
            .expect("declared");
        assert!(
            matches!(
                chunk.resolution.variables()[var].kind,
                VariableKind::Constant(_)
            ),
            "{name}"
        );
    }
    for name in ["a", "r", "s", "t", "w"] {
        let var = chunk.var(name, 0);
        assert_eq!(
            chunk.resolution[var].kind,
            VariableKind::Local(Some(Attrib::Const)),
            "{name}"
        );
    }
    let Meaning::Bound(Binding::Constant(n)) = chunk.meaning("n", 2) else {
        panic!("`n` in `g` is the constant");
    };
    assert_eq!(&*chunk.resolution[n].name, b"n");
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("a".to_owned(), UpvalueSource::Local)]
    );
}

#[test]
fn a_const_local_whose_value_folds_to_a_constant_is_a_constant_too() {
    // PUC-Rio's `luaK_exp2const` takes the constants its parser folds, with Lunaferra's operators
    // and truth here.
    let chunk = chunk(
        "local a <const> = 2 ** 10\n\
         local b <const> = -1\n\
         local c <const> = a + b\n\
         local d <const> = 'x' + 'y'\n\
         local e <const> = true and 5\n\
         local f <const> = 0 or 6\n\
         local g <const> = not ''\n\
         local h <const> = f'text'\n\
         local i <const> = 1 // 0\n\
         local j <const> = 0.0 * -1\n\
         local k <const> = 1 or 2\n\
         local l <const> = 1 < 2\n\
         local m <const> = x + 1\n\
         function z() return a, b, c, d, e, f, g, h, i, j, k, l, m end",
    );
    for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        let var = chunk.var(name, 0);
        assert!(
            matches!(chunk.resolution[var].kind, VariableKind::Constant(_)),
            "{name}"
        );
    }
    for name in ["i", "j", "k", "l", "m"] {
        let var = chunk.var(name, 0);
        assert_eq!(
            chunk.resolution[var].kind,
            VariableKind::Local(Some(Attrib::Const)),
            "{name}"
        );
    }
    let captured: Vec<String> = chunk
        .upvalues(chunk.scope(0))
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(captured, ["i", "j", "k", "l", "m"]);
}

#[test]
fn a_method_s_self_is_its_first_parameter() {
    let chunk = chunk(
        "local t = {}\n\
         function t:m(a) return self, a end\n\
         function t.f() return self end",
    );
    let place = chunk.place("self", 0);
    assert_eq!(place.slot, Slot::Register);
    assert!(!place.check);
    let variable = &chunk.resolution[place.var];
    assert_eq!(&*variable.name, b"self");
    assert_eq!(variable.kind, VariableKind::Parameter);
    let (id, _) = chunk.resolution.functions()[0];
    assert_eq!(variable.function, Some(FunctionRef::Body(id)));
    // `self` comes before the method's parameters, which follow it.
    assert!(chunk.var("a", 0) > place.var);
    // A function with a `.` has no `self`, so its `self` is a global.
    assert_eq!(chunk.meaning("self", 1), chunk_global());
}

#[test]
fn a_function_s_upvalues_come_in_the_order_it_first_names_them() {
    let chunk = chunk(
        "local a, b = 1, 2\n\
         function g() return b, a, print, b end\n\
         function h() function k() return a, b end end",
    );
    let (a, b) = (chunk.var("a", 0), chunk.var("b", 0));
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [
            ("b".to_owned(), UpvalueSource::Local),
            ("a".to_owned(), UpvalueSource::Local),
            ("_ENV".to_owned(), UpvalueSource::Upvalue(0)),
        ]
    );
    assert_eq!(chunk.meaning("b", 1), upvalue(b, 0, false));
    assert_eq!(chunk.meaning("b", 2), upvalue(b, 0, false));
    // An upvalue passes through each function between the variable's and the one that names it.
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [
            ("a".to_owned(), UpvalueSource::Local),
            ("b".to_owned(), UpvalueSource::Local)
        ]
    );
    assert_eq!(
        chunk.upvalues(chunk.scope(2)),
        [
            ("a".to_owned(), UpvalueSource::Upvalue(0)),
            ("b".to_owned(), UpvalueSource::Upvalue(1))
        ]
    );
    assert_eq!(chunk.meaning("a", 2), upvalue(a, 0, false));
    assert!(chunk.resolution[a].captured);
    assert_eq!(
        chunk.upvalues(chunk.resolution.chunk()),
        [("_ENV".to_owned(), UpvalueSource::Host)]
    );
    assert!(!chunk.resolution[VarId::ENV].captured);
    assert_eq!(chunk.resolution[VarId::ENV].kind, VariableKind::Environment);
    assert_eq!(chunk.resolution[VarId::ENV].function, None);
}

#[test]
fn a_local_env_changes_where_globals_are_found() {
    let chunk = chunk("local _ENV = {} return x, function() return y end");
    let env = chunk.var("_ENV", 0);
    assert_eq!(
        chunk.meaning("x", 0),
        Meaning::Global {
            env: Binding::Variable(Place {
                var: env,
                slot: Slot::Register,
                check: false
            })
        }
    );
    assert_eq!(
        chunk.meaning("y", 0),
        Meaning::Global {
            env: Binding::Variable(Place {
                var: env,
                slot: Slot::Upvalue(0),
                check: false
            })
        }
    );
}

#[test]
fn assigning_env_makes_a_function_wide_local_that_globals_before_it_check() {
    let chunk = chunk("print(1) _ENV = {} print(2)");
    let env = chunk.var("_ENV", 0);
    assert_eq!(chunk.resolution[env].kind, VariableKind::FunctionWide);
    let global = |check| Meaning::Global {
        env: Binding::Variable(Place {
            var: env,
            slot: Slot::Register,
            check,
        }),
    };
    assert_eq!(chunk.meaning("print", 0), global(true));
    assert_eq!(chunk.meaning("print", 1), global(false));
}

#[test]
fn nonlocal_env_names_the_chunk_s_env() {
    let chunk = chunk("nonlocal _ENV _ENV = {} function g() nonlocal _ENV _ENV = {} end");
    assert_eq!(chunk.meaning("_ENV", 1), upvalue(VarId::ENV, 0, false));
    assert_eq!(chunk.meaning("_ENV", 3), upvalue(VarId::ENV, 0, false));
    assert_eq!(chunk.locals(chunk.resolution.chunk()), ["g"]);
}

#[test]
fn a_constant_env_and_a_self_recursive_env_are_what_globals_index() {
    let chunk = chunk("local _ENV <const> = nil return x");
    let env = chunk.var("_ENV", 0);
    assert_eq!(
        chunk.meaning("x", 0),
        Meaning::Global {
            env: Binding::Constant(env)
        }
    );
    let chunk = self::chunk("local function _ENV() return x end");
    assert_eq!(
        chunk.meaning("x", 0),
        Meaning::Global {
            env: Binding::Running
        }
    );
}

#[test]
fn the_names_in_every_kind_of_expression_are_resolved() {
    let chunk = chunk(
        "local t = {key = a, [b] = c, d}\n\
         local l = [e, (f, g)]\n\
         local s = f\"{h!r:>{w}} text {m=}\"\n\
         local q = i < j <= -k\n\
         local r = n if o else #p\n\
         t:method(u)[v].z(...)\n\
         local y = (x) + -aa or not bb\n\
         a.b.c = cc d[ee] = ff",
    );
    for name in [
        "a", "b", "c", "d", "e", "f", "g", "h", "w", "m", "i", "j", "k", "n", "o", "p", "u", "v",
        "x", "aa", "bb", "cc", "ee", "ff",
    ] {
        assert_eq!(
            chunk.resolution.meaning(chunk.offset(name, 0)),
            Some(chunk_global()),
            "{name}"
        );
    }
    let t = chunk.var("t", 0);
    assert_eq!(chunk.meaning("t", 1), register(t, false));
    // A field's name is no variable's.
    assert_eq!(chunk.resolution.meaning(chunk.offset("key", 0)), None);
    assert_eq!(chunk.resolution.meaning(chunk.offset("method", 0)), None);
}

#[test]
fn a_function_statement_with_a_path_reads_its_first_name() {
    let chunk = chunk("local a = {} function a.b.c() end function a:m() end");
    let a = chunk.var("a", 0);
    assert_eq!(chunk.meaning("a", 1), register(a, false));
    assert_eq!(chunk.meaning("a", 2), register(a, false));
    assert!(chunk.resolution.chunk().locals.is_empty());
}

#[test]
fn a_function_id_of_another_tree_has_no_scope() {
    let first = chunk("local function f() end");
    let second = chunk("local x = 1 local function f() end local function g() end");
    let (id, _) = second.resolution.functions()[1];
    assert!(first.resolution.function(id).is_none());
    assert_eq!(second.resolution.function(id), Some(second.scope(1)));
}

#[test]
fn resolving_the_same_source_twice_gives_equal_resolutions() {
    let source =
        "x = 1 local function f(n) return f(n - 1) + x end function g() nonlocal x x = 2 end";
    let first = chunk(source);
    let second = chunk(source);
    assert_eq!(first.resolution, second.resolution);
    assert_eq!(
        format!("{:?}", first.resolution),
        format!("{:?}", second.resolution)
    );
}

// Self-recursion.

#[test]
fn a_self_recursive_local_function_has_no_upvalue_for_its_own_name() {
    let chunk = chunk("local function f(n) if n then return f(n - 1) end end");
    assert_eq!(chunk.meaning("f", 1), Meaning::Bound(Binding::Running));
    assert!(chunk.scope(0).upvalues.is_empty());
    assert!(!chunk.resolution[chunk.var("f", 0)].captured);
}

#[test]
fn a_reassigned_local_function_has_an_upvalue_for_its_own_name() {
    let chunk = chunk("local function f(n) return f(n) end f = nil");
    let f = chunk.var("f", 0);
    assert_eq!(chunk.meaning("f", 1), upvalue(f, 0, false));
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("f".to_owned(), UpvalueSource::Local)]
    );
    assert!(chunk.resolution[f].captured);
}

#[test]
fn a_function_statement_at_the_top_level_that_nothing_else_assigns_is_self_recursive() {
    let chunk = chunk("function fact(n) return n * fact(n - 1) end print(fact(3))");
    assert_eq!(chunk.meaning("fact", 1), Meaning::Bound(Binding::Running));
    let fact = chunk.var("fact", 0);
    assert_eq!(chunk.resolution[fact].kind, VariableKind::FunctionWide);
    assert!(chunk.scope(0).upvalues.iter().all(|up| up.var != fact));
    assert_eq!(chunk.meaning("fact", 2), register(fact, false));
    // An assignment of a function expression counts the same way.
    let chunk = self::chunk("f = function() return f end");
    assert_eq!(chunk.meaning("f", 1), Meaning::Bound(Binding::Running));
}

#[test]
fn a_function_statement_that_something_else_assigns_is_not_self_recursive() {
    for source in [
        "function f() return f end f = 1",
        "function f() return f end function f() end",
        "function f() return f end function g() nonlocal f f = 1 end",
        "local function f() return f end function g() nonlocal f f = 1 end",
    ] {
        let chunk = chunk(source);
        let f = chunk.var("f", 0);
        assert_eq!(chunk.meaning("f", 1), upvalue(f, 0, false), "{source}");
    }
}

#[test]
fn a_definition_that_may_run_again_in_one_call_is_not_self_recursive() {
    for source in [
        "while c do function f() return f end end",
        "for i = 0, 1 do f = function() return f end end",
        "::again:: function f() return f end",
        "do ::again:: function f() return f end end",
    ] {
        let chunk = chunk(source);
        let f = chunk.var("f", 0);
        // The closure runs only once the definition has assigned it, so the read has no check.
        assert_eq!(chunk.meaning("f", 1), upvalue(f, 0, false), "{source}");
    }
    // A label in a block that has ended, or in another function, doesn't make it run again.
    for source in [
        "do ::again:: end function f() return f end",
        "function g() ::again:: end function f() return f end",
    ] {
        let chunk = chunk(source);
        assert_eq!(
            chunk.meaning("f", 1),
            Meaning::Bound(Binding::Running),
            "{source}"
        );
    }
}

#[test]
fn a_function_statement_that_assigns_an_enclosing_function_s_variable_is_not_self_recursive() {
    let chunk = chunk("f = nil function g() nonlocal f function f() return f end end");
    let f = chunk.var("f", 0);
    assert_eq!(chunk.meaning("f", 3), upvalue(f, 0, false));
    // A local function's name assigned by a function statement is assigned twice.
    let chunk = self::chunk("local function f() return f end function f() return f end");
    let f = chunk.var("f", 0);
    assert_eq!(chunk.meaning("f", 1), upvalue(f, 0, false));
}

#[test]
fn a_closure_nested_in_a_self_recursive_function_captures_the_running_closure() {
    let chunk = chunk(
        "local function f()\n\
           return function() return function() return f end, f end\n\
         end",
    );
    let f = chunk.var("f", 0);
    assert!(chunk.scope(0).upvalues.is_empty());
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [("f".to_owned(), UpvalueSource::Running)]
    );
    assert_eq!(
        chunk.upvalues(chunk.scope(2)),
        [("f".to_owned(), UpvalueSource::Upvalue(0))]
    );
    assert_eq!(chunk.meaning("f", 1), upvalue(f, 0, false));
    assert_eq!(chunk.meaning("f", 2), upvalue(f, 0, false));
    assert!(!chunk.resolution[f].captured);
}

#[test]
fn mutually_recursive_functions_capture_each_other() {
    let chunk = chunk("function a() return b() end function b() return a() end");
    let (a, b) = (chunk.var("a", 0), chunk.var("b", 0));
    assert_eq!(
        chunk.upvalues(chunk.scope(0)),
        [("b".to_owned(), UpvalueSource::Local)]
    );
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [("a".to_owned(), UpvalueSource::Local)]
    );
    // `b` is assigned after `a` is made, so `a` checks it.
    assert_eq!(chunk.meaning("b", 0), upvalue(b, 0, true));
    assert_eq!(chunk.meaning("a", 1), upvalue(a, 0, false));
}

#[test]
fn a_parameter_that_shadows_the_function_s_name_is_the_parameter() {
    let chunk = chunk("local function f(f) return f end");
    let param = chunk.var("f", 1);
    assert_eq!(chunk.resolution[param].kind, VariableKind::Parameter);
    assert_eq!(chunk.meaning("f", 2), register(param, false));
}

#[test]
fn a_sibling_function_calls_a_self_recursive_function_through_an_ordinary_upvalue() {
    let chunk = chunk("local function f() return f end local function g() return f, f end");
    let f = chunk.var("f", 0);
    assert_eq!(chunk.meaning("f", 1), Meaning::Bound(Binding::Running));
    assert_eq!(chunk.meaning("f", 2), upvalue(f, 0, false));
    assert_eq!(chunk.meaning("f", 3), upvalue(f, 0, false));
    assert_eq!(
        chunk.upvalues(chunk.scope(1)),
        [("f".to_owned(), UpvalueSource::Local)]
    );
}
