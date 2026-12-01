//! The scan of one function's body that comes before its walk: the names its `global` and
//! `nonlocal` declarations name, whether it holds a `global *`, and the names it assigns where no
//! local of its own is in scope, which become its function-wide locals unless a declaration covers
//! them. Declarations and function-wide locals reach the whole function, so the walk needs them
//! before it meets the first statement.
//!
//! The scan reads statements only: an assignment is a statement, and the functions an expression
//! holds are scanned when the walk enters them. Like the walk, it keeps a stack of tasks instead of
//! recursing, so a block nested to the parser's limit takes no more of the call stack than one.

use std::collections::{HashMap, HashSet};

use lunaferra_syntax::Span;
use lunaferra_syntax::compact::{AttName, Attrib, Name, StatId, StatKind, TargetKind, Vararg};
use lunaferra_syntax::{CompactTree, compact::List};

use crate::error::Declaration;

/// What one function's declarations and assignments are, before its walk.
#[derive(Debug, Default)]
pub(super) struct Scan<'t> {
    /// The first declaration of each name that a `global` or `nonlocal` declaration names.
    pub(super) declarations: HashMap<&'t [u8], Decl>,
    /// Whether the function holds `global *`, and if so, whether any of its `global *`
    /// declarations is `global <const> *`.
    pub(super) collective: Option<bool>,
    /// Each name that the function assigns, by an assignment or a function statement, where no
    /// local of its own is in scope, with the name of its first such assignment, in the order of
    /// the source.
    pub(super) assigned: Vec<(&'t [u8], Span)>,
}

/// A declaration that a `global` or `nonlocal` statement makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Decl {
    /// What the declaration makes the name.
    pub(super) kind: DeclKind,
    /// The name in the declaration.
    pub(super) span: Span,
}

/// What a declaration makes a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeclKind {
    /// A global, read-only when the declaration says `<const>`.
    Global {
        /// Whether the declaration says `<const>`.
        read_only: bool,
    },
    /// The variable of an enclosing function.
    Nonlocal,
}

impl DeclKind {
    /// Returns the declaration that writes this kind.
    pub(super) const fn declaration(self) -> Declaration {
        match self {
            Self::Global { .. } => Declaration::Global,
            Self::Nonlocal => Declaration::Nonlocal,
        }
    }

    /// Returns the kind that a `global` declaration of a name with `attrib` makes.
    pub(super) fn global(attrib: Option<Attrib>) -> Self {
        Self::Global {
            read_only: attrib == Some(Attrib::Const),
        }
    }
}

/// Scans the body of a function whose parameters are `params` and whose vararg is `vararg`, after
/// a `self` parameter if `method` says it is a method.
pub(super) fn scan<'t>(
    tree: &'t CompactTree,
    method: bool,
    params: &'t [Name],
    vararg: Option<Vararg>,
    body: List<StatId>,
) -> Scan<'t> {
    let mut scanner = Scanner {
        tree,
        locals: HashMap::new(),
        declared: Vec::new(),
        seen: HashSet::new(),
        tasks: Vec::new(),
        scan: Scan::default(),
    };
    if method {
        scanner.declare_text(b"self");
    }
    for param in params {
        scanner.declare(*param);
    }
    if let Some(Vararg::Named(name)) = vararg {
        scanner.declare(name);
    }
    scanner.push_block(body);
    while let Some(task) = scanner.tasks.pop() {
        match task {
            ScanTask::Stat(stat) => scanner.statement(stat),
            ScanTask::Unwind(mark) => scanner.unwind(mark),
        }
    }
    scanner.scan
}

/// A step of the scan.
#[derive(Clone, Copy, Debug)]
enum ScanTask {
    /// Scans a statement.
    Stat(StatId),
    /// Ends a block: takes the locals declared since this many were in scope out of scope.
    Unwind(usize),
}

/// The state of one scan: the locals in scope, and what it has found.
struct Scanner<'t> {
    tree: &'t CompactTree,
    /// How many locals of each name are in scope.
    locals: HashMap<&'t [u8], u32>,
    /// The names of the locals in scope, in the order they were declared, so a block can take
    /// its own out of scope when it ends.
    declared: Vec<&'t [u8]>,
    /// The names already in `scan.assigned`.
    seen: HashSet<&'t [u8]>,
    /// The scan's stack of tasks, whose next is last.
    tasks: Vec<ScanTask>,
    scan: Scan<'t>,
}

impl<'t> Scanner<'t> {
    /// Pushes the tasks that scan a block, whose locals go out of scope at its end. A loop's
    /// variables, declared before its body is pushed, go with the body's.
    fn push_block(&mut self, body: List<StatId>) {
        self.push_block_from(body, self.declared.len());
    }

    /// Pushes the tasks that scan a block, and take the locals declared since `mark` out of scope
    /// at its end.
    fn push_block_from(&mut self, body: List<StatId>, mark: usize) {
        let tree = self.tree;
        self.tasks.push(ScanTask::Unwind(mark));
        self.tasks
            .extend(tree[body].iter().rev().map(|&stat| ScanTask::Stat(stat)));
    }

    /// Takes the locals declared since `mark` out of scope.
    fn unwind(&mut self, mark: usize) {
        for name in self.declared.drain(mark..) {
            self.locals
                .entry(name)
                .and_modify(|count| *count = count.saturating_sub(1));
        }
    }

    fn statement(&mut self, stat: StatId) {
        let tree = self.tree;
        match tree[stat].kind {
            StatKind::Assign { targets, .. } => {
                for target in &tree[targets] {
                    if let TargetKind::Name(name) = target.kind {
                        self.assign(&tree[name], target.span);
                    }
                }
            }
            StatKind::Function { path, method, .. } => {
                if let ([name], None) = (&tree[path], method) {
                    self.assign(&tree[name.text], name.span);
                }
            }
            StatKind::LocalFunction { name, .. } => self.declare(name),
            StatKind::Local { names, .. } => {
                for &AttName { name, .. } in &tree[names] {
                    self.declare(name);
                }
            }
            StatKind::Global { names, .. } => {
                for &AttName { name, attrib, .. } in &tree[names] {
                    self.declaration(name, DeclKind::global(attrib));
                }
            }
            StatKind::GlobalFunction { name, .. } => {
                self.declaration(name, DeclKind::global(None));
            }
            StatKind::GlobalAll { attrib } => {
                let read_only = self.scan.collective == Some(true) || attrib == Some(Attrib::Const);
                self.scan.collective = Some(read_only);
            }
            StatKind::Nonlocal(names) => {
                for &name in &tree[names] {
                    self.declaration(name, DeclKind::Nonlocal);
                }
            }
            StatKind::Do(body) | StatKind::While { body, .. } | StatKind::Repeat { body, .. } => {
                self.push_block(body);
            }
            StatKind::If {
                branches,
                else_body,
            } => {
                // Pushed in reverse, so that the blocks are scanned in the order of the source.
                if let Some(body) = else_body {
                    self.push_block(body);
                }
                for branch in tree[branches].iter().rev() {
                    self.push_block(branch.body);
                }
            }
            StatKind::NumericFor { name, body, .. } => {
                let mark = self.declared.len();
                self.declare(name);
                self.push_block_from(body, mark);
            }
            StatKind::GenericFor { names, body, .. } => {
                let mark = self.declared.len();
                for &name in &tree[names] {
                    self.declare(name);
                }
                self.push_block_from(body, mark);
            }
            StatKind::Call(_)
            | StatKind::Label(_)
            | StatKind::Break
            | StatKind::Goto(_)
            | StatKind::Return(_) => {}
        }
    }

    /// Puts a local named `name` in scope.
    fn declare(&mut self, name: Name) {
        self.declare_text(&self.tree[name.text]);
    }

    /// Puts a local named `text` in scope.
    fn declare_text(&mut self, text: &'t [u8]) {
        *self.locals.entry(text).or_insert(0) += 1;
        self.declared.push(text);
    }

    /// Records an assignment to `name`, whose span is `span`, unless a local of that name is in
    /// scope or the name is already recorded.
    fn assign(&mut self, name: &'t [u8], span: Span) {
        let local = self.locals.get(name).is_some_and(|&count| count > 0);
        if !local && self.seen.insert(name) {
            self.scan.assigned.push((name, span));
        }
    }

    /// Records a declaration of `name`, unless an earlier one names it, which the walk checks this
    /// one against.
    fn declaration(&mut self, name: Name, kind: DeclKind) {
        self.scan
            .declarations
            .entry(&self.tree[name.text])
            .or_insert(Decl {
                kind,
                span: name.span,
            });
    }
}
