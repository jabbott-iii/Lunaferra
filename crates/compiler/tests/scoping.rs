//! The scoping property of the language spec (invariant 8): an assignment writes a global only
//! where a `global` declaration covers it.
//!
//! The test generates functions nested in each other that assign names, declare locals, open
//! blocks, and declare names `global`, `nonlocal`, or `global *`. It works out what each assignment
//! assigns with a model of the rules in the language spec's "Scoping" section, written apart from
//! the compiler: a direct recursive walk over the generated program. Then it checks that the
//! resolution agrees with the model for every assignment, and that every assignment it makes a
//! global has a `global` declaration in its own function or an enclosing one.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use lunaferra_compiler::{Meaning, resolve};
use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
use lunaferra_testkit::{Config, Source};

/// The names that generated programs assign.
const NAMES: [&str; 3] = ["a", "b", "c"];

/// A generated function: its declarations, which come first in its body, and its statements.
#[derive(Clone, Debug)]
struct Func {
    declarations: Vec<Decl>,
    body: Vec<Stmt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decl {
    Global(usize),
    GlobalAll,
    Nonlocal(usize),
}

#[derive(Clone, Debug)]
enum Stmt {
    /// `name = 1`.
    Assign(usize),
    /// `local name = 1`.
    Local(usize),
    /// `do ... end`.
    Do(Vec<Stmt>),
    /// `local function fN() ... end`, a nested function.
    Func(Func),
}

/// Chooses a number below `bound`.
fn below(source: &mut Source, bound: usize) -> usize {
    let bound = u64::try_from(bound).expect("small");
    usize::try_from(source.below(bound)).expect("below its bound")
}

fn generate_func(source: &mut Source, depth: u32) -> Func {
    let mut declarations = Vec::new();
    // Each loop goes on only for a choice of 1, so a shrunk case's 0s end it.
    while declarations.len() < 4 && below(source, 2) == 1 {
        let declaration = match below(source, 3) {
            0 => Decl::Global(below(source, NAMES.len())),
            1 => Decl::GlobalAll,
            _ => Decl::Nonlocal(below(source, NAMES.len())),
        };
        // One declaration of each name, so that none says otherwise than another.
        let name = |decl: Decl| match decl {
            Decl::Global(name) | Decl::Nonlocal(name) => Some(name),
            Decl::GlobalAll => None,
        };
        let repeated = declarations.iter().any(|&earlier| {
            earlier == declaration || name(earlier).is_some() && name(earlier) == name(declaration)
        });
        if !repeated {
            declarations.push(declaration);
        }
    }
    Func {
        declarations,
        body: generate_block(source, depth),
    }
}

fn generate_block(source: &mut Source, depth: u32) -> Vec<Stmt> {
    let mut block = Vec::new();
    while block.len() < 6 && below(source, 2) == 1 {
        let kinds = if depth == 0 { 2 } else { 4 };
        block.push(match below(source, kinds) {
            0 => Stmt::Assign(below(source, NAMES.len())),
            1 => Stmt::Local(below(source, NAMES.len())),
            2 => Stmt::Do(generate_block(source, depth - 1)),
            _ => Stmt::Func(generate_func(source, depth - 1)),
        });
    }
    block
}

/// One function of the model's walk: what it declares, its function-wide locals, and its locals
/// in scope.
#[derive(Clone, Debug)]
struct Level {
    declarations: Vec<Decl>,
    wide: BTreeSet<usize>,
    /// The locals in scope, innermost last; for an enclosing function, those in scope where the
    /// function nested in it starts.
    visible: Vec<usize>,
}

impl Level {
    fn declares(&self, name: usize) -> Option<Decl> {
        self.declarations
            .iter()
            .copied()
            .find(|&decl| decl == Decl::Global(name) || decl == Decl::Nonlocal(name))
    }

    fn collective(&self) -> bool {
        self.declarations.contains(&Decl::GlobalAll)
    }
}

/// The source the model writes, and what it expects of each assignment.
#[derive(Default)]
struct Program {
    source: String,
    /// The offset of each assignment's name, whether the model expects a global, and whether a
    /// `global` declaration covers the name there.
    assignments: Vec<(u32, bool, bool)>,
    functions: usize,
}

/// Returns whether `name`, where the levels are as given, innermost last, names a global, by the
/// rules of the language spec: a local in scope, then a `global` or `nonlocal` declaration, then a
/// function-wide local, in each function from the innermost out; a `nonlocal` declaration sends
/// the name to the next function out.
fn is_global(levels: &[Level], name: usize) -> bool {
    for level in levels.iter().rev() {
        if level.visible.contains(&name) {
            return false;
        }
        match level.declares(name) {
            Some(Decl::Global(_)) => return true,
            Some(Decl::Nonlocal(_)) => continue,
            Some(Decl::GlobalAll) | None => {}
        }
        if level.wide.contains(&name) {
            return false;
        }
    }
    true
}

/// Returns whether a `nonlocal` declaration of `name` in a function nested in `outer` names a
/// variable: the nearest enclosing function that binds the name binds it as a variable.
fn names_a_variable(outer: &[Level], name: usize) -> bool {
    for level in outer.iter().rev() {
        if level.visible.contains(&name) || level.wide.contains(&name) {
            return true;
        }
        match level.declares(name) {
            Some(Decl::Global(_)) => return false,
            Some(Decl::Nonlocal(_) | Decl::GlobalAll) | None => {}
        }
    }
    false
}

/// Returns the names `body` assigns where no local of that name is in scope, `visible` being the
/// locals in scope before it.
fn assigned_names(body: &[Stmt], visible: &mut Vec<usize>, out: &mut BTreeSet<usize>) {
    let mark = visible.len();
    for stmt in body {
        match stmt {
            Stmt::Assign(name) => {
                if !visible.contains(name) {
                    out.insert(*name);
                }
            }
            Stmt::Local(name) => visible.push(*name),
            Stmt::Do(block) => assigned_names(block, visible, out),
            Stmt::Func(_) => {}
        }
    }
    visible.truncate(mark);
}

/// Writes `func`'s declarations and body to `program`, nested in `outer`, after dropping each
/// `nonlocal` declaration that names no variable, and records what the model expects of each
/// assignment.
fn write_func(func: &mut Func, outer: &mut Vec<Level>, program: &mut Program) {
    func.declarations
        .retain(|&decl| !matches!(decl, Decl::Nonlocal(name) if !names_a_variable(outer, name)));
    let mut candidates = BTreeSet::new();
    assigned_names(&func.body, &mut Vec::new(), &mut candidates);
    let covered = |name: usize| {
        let declares = |level: &Level| level.declares(name).is_some() || level.collective();
        func.declarations.iter().any(|&decl| {
            decl == Decl::GlobalAll || decl == Decl::Global(name) || decl == Decl::Nonlocal(name)
        }) || outer.iter().any(declares)
    };
    let wide = candidates
        .into_iter()
        .filter(|&name| !covered(name))
        .collect();
    for decl in &func.declarations {
        let text = match decl {
            Decl::Global(name) => format!("global {}\n", NAMES[*name]),
            Decl::GlobalAll => "global *\n".to_owned(),
            Decl::Nonlocal(name) => format!("nonlocal {}\n", NAMES[*name]),
        };
        program.source.push_str(&text);
    }
    let level = Level {
        declarations: func.declarations.clone(),
        wide,
        visible: Vec::new(),
    };
    outer.push(level);
    write_block(&mut func.body, outer, program);
    outer.pop();
}

/// Writes a block's statements, whose locals go out of scope at its end.
fn write_block(body: &mut [Stmt], levels: &mut Vec<Level>, program: &mut Program) {
    let mark = levels.last().map_or(0, |level| level.visible.len());
    for stmt in body {
        match stmt {
            Stmt::Assign(name) => {
                let offset = u32::try_from(program.source.len()).expect("short");
                let global = is_global(levels, *name);
                let declared = levels.iter().any(|level| {
                    level.declarations.contains(&Decl::Global(*name)) || level.collective()
                });
                program.assignments.push((offset, global, declared));
                let _ = writeln!(program.source, "{} = 1", NAMES[*name]);
            }
            Stmt::Local(name) => {
                let _ = writeln!(program.source, "local {} = 1", NAMES[*name]);
                if let Some(level) = levels.last_mut() {
                    level.visible.push(*name);
                }
            }
            Stmt::Do(block) => {
                program.source.push_str("do\n");
                write_block(block, levels, program);
                program.source.push_str("end\n");
            }
            Stmt::Func(func) => {
                program.functions += 1;
                let _ = writeln!(program.source, "local function f{}()", program.functions);
                write_func(func, levels, program);
                program.source.push_str("end\n");
            }
        }
    }
    if let Some(level) = levels.last_mut() {
        level.visible.truncate(mark);
    }
}

/// Writes a generated chunk and what the model expects of each assignment.
fn write_chunk(chunk: &Func) -> Program {
    let mut chunk = chunk.clone();
    let mut program = Program::default();
    write_func(&mut chunk, &mut Vec::new(), &mut program);
    program
}

/// Checks that the resolution of `chunk`'s source agrees with the model for every assignment.
fn agrees(chunk: &Func) -> Result<(), String> {
    let program = write_chunk(chunk);
    let bytes = program.source.as_bytes();
    let lexed = lex(bytes, SourceId::new(0), Origin::String, &Limits::default())
        .map_err(|error| error.to_string())?;
    let tree = CompactTree::build(
        bytes,
        &lexed,
        &parse(bytes, &lexed).expect("the source reads within the budget"),
    )
    .map_err(|error| format!("{error} in\n{}", program.source))?;
    let resolution =
        resolve(bytes, &lexed, &tree).map_err(|error| format!("{error} in\n{}", program.source))?;
    for (offset, expected, declared) in program.assignments {
        let global = matches!(resolution.meaning(offset), Some(Meaning::Global { .. }));
        if global != expected {
            return Err(format!(
                "the assignment at byte {offset} is {}a global in\n{}",
                if global { "" } else { "not " },
                program.source
            ));
        }
        if global && !declared {
            return Err(format!(
                "the assignment at byte {offset} is a global that no declaration covers in\n{}",
                program.source
            ));
        }
    }
    Ok(())
}

#[test]
fn only_names_under_a_global_declaration_compile_to_global_writes() {
    Config::default()
        .with_cases(2_000)
        .assert(|source| generate_func(source, 3), agrees);
}

#[test]
fn the_model_writes_each_kind_of_statement_and_declaration() {
    // A fixed case, so the test shows the model meets every rule at least once.
    let chunk = Func {
        declarations: vec![Decl::Global(0)],
        body: vec![
            Stmt::Assign(0),
            Stmt::Assign(1),
            Stmt::Local(2),
            Stmt::Do(vec![Stmt::Assign(2), Stmt::Local(1), Stmt::Assign(1)]),
            Stmt::Func(Func {
                declarations: vec![Decl::Nonlocal(1), Decl::Nonlocal(0), Decl::GlobalAll],
                body: vec![Stmt::Assign(0), Stmt::Assign(1), Stmt::Assign(2)],
            }),
        ],
    };
    let program = write_chunk(&chunk);
    assert_eq!(
        program.source,
        "global a\na = 1\nb = 1\nlocal c = 1\ndo\nc = 1\nlocal b = 1\nb = 1\nend\n\
         local function f1()\nnonlocal b\nglobal *\na = 1\nb = 1\nc = 1\nend\n"
    );
    // `a` is global; `b` is the chunk's own; `c` and the second `b` are locals in scope, and no
    // declaration covers any of the three. In `f1`, the `nonlocal a` that names a global is
    // dropped, `global *` covers every name, `b` is the chunk's, and `c` is the chunk's local in
    // scope where `f1` starts.
    let expected: Vec<(bool, bool)> = program
        .assignments
        .iter()
        .map(|&(_, global, declared)| (global, declared))
        .collect();
    assert_eq!(
        expected,
        [
            (true, true),
            (false, false),
            (false, false),
            (false, false),
            (true, true),
            (false, true),
            (false, true)
        ]
    );
    assert_eq!(agrees(&chunk), Ok(()));
}
