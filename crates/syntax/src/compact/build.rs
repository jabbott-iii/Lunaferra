//! Building a [`CompactTree`] from a source's tokens and the parser's events, which
//! [`CompactTree::build`] does.
//!
//! The builder reads the events in order with a stack of the nodes that are open, so it never
//! recurses. Each node's children become *items*, kept on one list for every node that is open:
//! a token is an item as soon as its event comes, with a name's or a literal's value read, and a
//! node becomes one item when it finishes, made from the items of its children. A node whose
//! items don't make one of its kind's forms fails the build. A module of its own because it holds
//! a rule for every kind of node, apart from the tree's types.
//!
//! Every list the builder fills, its own and the tree's, grows through the budget's functions,
//! which charge each element against the budget the source was lexed under, on top of what the
//! tokens and the events hold (ADR-0042). The builder checks the meter after each event, so it
//! stops at the first event that a charge refused.

use std::ops::{Deref, DerefMut};

use super::{
    Args, AttName, Attrib, BinaryOp, Branch, Bytes, Call, CompactTree, CompareOp, Comparison,
    Conversion, Expr, ExprId, ExprKind, FStringField, FStringPart, Function, FunctionId, List,
    Name, Stat, StatId, StatKind, TableField, Target, TargetKind, UnaryOp, Vararg,
};
use crate::budget::{Charged, Growth, Meter, charge_of, events_charge, make_room, push, release};
use crate::lexer::{Quoting, fstring_text_value, index, string_value};
use crate::{
    Error, Event, Lexed, NodeKind, Number, SourceId, Span, Token, TokenKind, numeral_value,
};

use Item as I;
use NodeKind as K;
use TokenKind as T;

/// The pattern of an item that is a token of kind `TokenKind::$kind`, such as `t!(End)` for an
/// `end`, which has no value of its own.
macro_rules! t {
    ($kind:ident) => {
        I::Token(T::$kind, _)
    };
}

/// Builds the compact tree of `source`, whose tokens are `lexed`, from `events`, as
/// [`CompactTree::build`] describes.
pub(super) fn build(source: &[u8], lexed: &Lexed, events: &[Event]) -> Result<CompactTree, Error> {
    if !lexed.errors().is_empty() {
        return Err(Error::SourceHasErrors);
    }
    // The tokens and the events are held while the tree is built, and the tree keeps a copy of
    // the line map.
    let held = lexed.charge().saturating_add(events_charge(events));
    let mut meter = Meter::new(held, lexed.budget());
    meter.charge(charge_of::<u32>(lexed.lines().line_count()));
    meter.check()?;
    let mut builder = Builder::new(source, lexed, meter);
    builder.reserve(events);
    builder.meter.check()?;
    for (at, event) in events.iter().enumerate() {
        let stepped = builder.step(at, event);
        // A charge refused in a step can leave the node it makes without a part, such as the one
        // expression of a list, which the step then finds malformed, so the budget's error comes
        // first. A step reads back only parts that earlier steps added, so it never indexes a
        // part that a refusal left out.
        builder.meter.check()?;
        stepped?;
    }
    builder.into_tree()
}

/// The builder's state: the tree so far, the nodes that are open, and their items.
struct Builder<'s> {
    /// The source's bytes, which names, strings, and the text of f-strings' fields come from.
    source: &'s [u8],
    /// The source's tokens, which the events must name in order.
    tokens: &'s [Token],
    /// The source that every span names.
    id: SourceId,
    /// The tree so far: everything but its block and its end, which the chunk gives last.
    tree: CompactTree,
    /// The nodes that are open, the innermost last.
    open: Vec<Open>,
    /// The items of every open node, in order: each node's items follow those of the node it is
    /// inside. A block's statements wait in [`Builder::statements`] instead.
    items: Vec<Item>,
    /// The statements of every open block, in order: each block's statements follow those of
    /// the block it is inside. They wait here rather than as items, which take six times the
    /// room, because a chunk can hold millions of them.
    statements: Vec<StatId>,
    /// How many tokens the events have named.
    named: usize,
    /// The charges of what the reading holds, the tree's lists and the builder's among them,
    /// against the budget.
    meter: Meter,
}

/// The tree being built, with the meter that its lists' growth is charged to.
///
/// The rules that make a node, which [`Growing::node`] holds, read the tree as a
/// [`CompactTree`], through `Deref`, and add to its lists through the budget's functions, which
/// take the tree's list and the meter apart.
struct Growing<'b> {
    /// The tree.
    tree: &'b mut CompactTree,
    /// The meter.
    meter: &'b mut Meter,
}

impl Deref for Growing<'_> {
    type Target = CompactTree;

    fn deref(&self) -> &CompactTree {
        self.tree
    }
}

impl DerefMut for Growing<'_> {
    fn deref_mut(&mut self) -> &mut CompactTree {
        self.tree
    }
}

/// A node that is open.
#[derive(Clone, Copy)]
struct Open {
    /// What the node is.
    kind: NodeKind,
    /// The position of the node's `Start` event, which an error names.
    event: usize,
    /// The position in [`Builder::items`] of the node's first item.
    items: usize,
    /// The position in [`Builder::statements`] of the node's first statement, if it is a block.
    statements: usize,
    /// The position in the tokens of the node's first token.
    first: usize,
}

/// A node that is open, as [`Builder::reserve`] follows the events without building them.
#[derive(Clone, Copy)]
struct Counted {
    /// What the node is.
    kind: NodeKind,
    /// How many items every open node held when this one started.
    items: usize,
    /// Whether the node is an assignment's list of targets.
    targets: bool,
    /// Whether the node is a call's arguments written as a string.
    string: bool,
    /// How many targets every open list of targets held when this one started.
    target_exprs: usize,
}

impl Charged for Open {
    const CHARGE: u64 = 40;
}

impl Charged for Counted {
    const CHARGE: u64 = 24;
}

impl Charged for Item {
    const CHARGE: u64 = 24;
}

/// A child of a node that is open: a token, with its value if it has one, or a finished node, as
/// what the tree made of it.
#[derive(Clone, Copy)]
enum Item {
    /// A token that has no value of its own, such as a keyword or a symbol.
    Token(TokenKind, Span),
    /// A [`TokenKind::Name`] token.
    Name(Name),
    /// A [`TokenKind::Integer`] or [`TokenKind::Float`] token's value.
    Number(Number),
    /// A [`TokenKind::String`] token's value, and the token's span.
    String(Bytes, Span),
    /// A [`TokenKind::FStringText`] token's value.
    Text(Bytes),
    /// A chunk: its block, and the span of its end.
    Chunk { block: List<StatId>, eof: Span },
    /// A block.
    Block(List<StatId>),
    /// A statement.
    Stat(StatId),
    /// An empty statement, which the tree leaves out.
    Empty,
    /// An expression.
    Expr(ExprId),
    /// A list of expressions.
    Exprs(List<ExprId>),
    /// A call's arguments.
    Args(Args),
    /// A list of names.
    Names(List<Name>),
    /// The names of a `local` or `global` declaration.
    AttNames(List<AttName>),
    /// A declared name, and its own attribute, if it has one.
    AttName(Name, Option<Attrib>),
    /// An attribute.
    Attrib(Attrib),
    /// The name of a function statement: the names of its path, then its method's name, the
    /// last of `names`, when `method` says it has one. The method's name is kept in the tree's
    /// names, so that an item takes 24 bytes.
    FuncName { names: List<Name>, method: bool },
    /// A function's parameters and body.
    Body(FunctionId),
    /// A function's parameters: their names, then the name of the vararg table, the last of
    /// `names`, when `vararg` says it has one.
    Params {
        names: List<Name>,
        vararg: VarargParam,
    },
    /// A named parameter.
    Param(Name),
    /// A vararg parameter, `...` alone.
    Vararg,
    /// A vararg parameter with the name of its table, as in `function f(...args)`.
    NamedVararg(Name),
    /// An `elseif` clause.
    Elseif(Branch),
    /// An `else` clause's block.
    Else(List<StatId>),
    /// A table field with a key in brackets.
    IndexField { key: ExprId, value: ExprId },
    /// A table field with a name for its key: the name's bytes, where its token starts and
    /// ends, and the value. The token's source is the field's, so that an item takes 24 bytes.
    NamedField {
        text: Bytes,
        start: u32,
        end: u32,
        value: ExprId,
    },
    /// A table field with no key.
    PositionalField(ExprId),
    /// The targets of an assignment.
    Targets(List<Target>),
    /// A field of an f-string, as [`FStringField`] holds it, with each `Option` as a value and
    /// whether it is there, so that an item takes 24 bytes.
    FStringField {
        expr: ExprId,
        expr_text: Bytes,
        has_text: bool,
        conversion: Option<Conversion>,
        spec: List<FStringPart>,
        has_spec: bool,
    },
    /// A format spec's parts.
    Spec(List<FStringPart>),
}

/// What the compact tree makes of a node, as [`Builder::reserve`] counts it.
#[derive(Clone, Copy)]
enum Makes {
    /// A statement.
    Stat,
    /// A call statement, which keeps its call's parts and drops the call's expression.
    CallStat,
    /// An empty statement, which the tree leaves out.
    Empty,
    /// An expression.
    Expr,
    /// A call's arguments, which make an expression when they are a string.
    Args,
    /// A table field.
    Field,
    /// None of these.
    Other,
}

/// Returns what the compact tree makes of a node of `kind`.
const fn makes(kind: NodeKind) -> Makes {
    match kind {
        K::AssignStat
        | K::LabelStat
        | K::BreakStat
        | K::GotoStat
        | K::DoStat
        | K::WhileStat
        | K::RepeatStat
        | K::IfStat
        | K::NumericForStat
        | K::GenericForStat
        | K::FunctionStat
        | K::LocalFunctionStat
        | K::GlobalFunctionStat
        | K::LocalStat
        | K::GlobalStat
        | K::NonlocalStat
        | K::ReturnStat => Makes::Stat,
        K::CallStat => Makes::CallStat,
        K::NameExpr
        | K::ParenExpr
        | K::FieldExpr
        | K::IndexExpr
        | K::CallExpr
        | K::MethodCallExpr
        | K::LiteralExpr
        | K::VarargExpr
        | K::BinaryExpr
        | K::UnaryExpr
        | K::CompareExpr
        | K::ConditionalExpr
        | K::FunctionExpr
        | K::TableExpr
        | K::ListExpr
        | K::TupleExpr
        | K::FStringExpr => Makes::Expr,
        K::Args => Makes::Args,
        K::EmptyStat => Makes::Empty,
        K::IndexField | K::NamedField | K::PositionalField => Makes::Field,
        K::Chunk
        | K::Block
        | K::Error
        | K::ElseifClause
        | K::ElseClause
        | K::FuncName
        | K::AttNameList
        | K::AttName
        | K::Attrib
        | K::NameList
        | K::FuncBody
        | K::ParamList
        | K::Param
        | K::VarargParam
        | K::ExprList
        | K::FStringField
        | K::FormatSpec => Makes::Other,
    }
}

/// Whether a function's parameters end with a vararg parameter, and whether it names its table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VarargParam {
    /// No vararg parameter.
    None,
    /// `...` alone.
    Unnamed,
    /// `...` and the name of the vararg table, which the tree's names hold after the
    /// parameters'.
    Named,
}

/// Whether a list may end with a separator after its last element, as a table's fields may.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trailing {
    /// The list may end with a separator.
    Allowed,
    /// A separator comes only between two elements.
    Refused,
}

impl<'s> Builder<'s> {
    /// Returns a builder for `source`, whose tokens are `lexed`, with nothing read, which charges
    /// its lists to `meter`. The meter must hold the charge of the copy of the line map the tree
    /// keeps.
    fn new(source: &'s [u8], lexed: &'s Lexed, meter: Meter) -> Self {
        let tokens = lexed.tokens();
        // The last token is always `Eof`, and every token names the same source.
        let id = tokens
            .last()
            .map_or(SourceId::new(0), |eof| eof.span.source);
        let tree = CompactTree {
            block: List::EMPTY,
            eof: Span {
                source: id,
                start: 0,
                end: 0,
            },
            lines: lexed.lines().clone(),
            stats: Vec::new(),
            exprs: Vec::new(),
            functions: Vec::new(),
            bytes: Vec::new(),
            stat_lists: Vec::new(),
            expr_lists: Vec::new(),
            names: Vec::new(),
            targets: Vec::new(),
            att_names: Vec::new(),
            branches: Vec::new(),
            fields: Vec::new(),
            comparisons: Vec::new(),
            parts: Vec::new(),
        };
        Self {
            source,
            tokens,
            id,
            tree,
            open: Vec::new(),
            items: Vec::new(),
            statements: Vec::new(),
            named: 0,
            meter,
        }
    }

    /// Returns the tree being built, with the meter its lists are charged to.
    const fn growing(&mut self) -> Growing<'_> {
        Growing {
            tree: &mut self.tree,
            meter: &mut self.meter,
        }
    }

    /// Reserves the lists that a source of many short statements or one wide table fills most at
    /// the most that `events` fill them to: the statements, the expressions, the table fields,
    /// the assignment targets, and the items. It follows the events as [`Builder::finish`] makes
    /// and drops their parts, without building them.
    ///
    /// A list that grows by doubling can end with almost twice the room it needs. Reserving
    /// these once, and growing the rest by a quarter at a time, keeps the peak of reading a
    /// source within 176 bytes for each byte of source (ADR-0042). A source with a syntax error
    /// builds no tree, so its events reserve nothing. The lists this follows the open nodes with
    /// are charged too, and given back before the reservations.
    fn reserve(&mut self, events: &[Event]) {
        let (mut stats, mut fields, mut targets) = (0_usize, 0_usize, 0_usize);
        let (mut items, mut most_items) = (0_usize, 0_usize);
        let (mut exprs, mut most_exprs) = (0_usize, 0_usize);
        let mut open: Vec<Counted> = Vec::new();
        // The position in the tree's expressions of each target of every open list of targets.
        let mut target_exprs: Vec<usize> = Vec::new();
        for (at, event) in events.iter().enumerate() {
            match *event {
                Event::Start(kind) => {
                    let parent = open.last().copied();
                    // An assignment's first item is its targets.
                    let targets = kind == K::ExprList
                        && parent.is_some_and(|parent| {
                            parent.kind == K::AssignStat && parent.items == items
                        });
                    // Arguments written as a string, as in `f "x"`, make an expression of it.
                    let string = kind == K::Args
                        && matches!(events.get(at + 1), Some(Event::Token(T::String, _)));
                    let counted = Counted {
                        kind,
                        items,
                        targets,
                        string,
                        target_exprs: target_exprs.len(),
                    };
                    push(&mut open, counted, Growth::Double, &mut self.meter);
                }
                Event::Token(..) => {
                    items += 1;
                    most_items = most_items.max(items);
                }
                Event::Finish => {
                    let Some(node) = open.pop() else {
                        break;
                    };
                    let parent = open.last().copied();
                    let made = match makes(node.kind) {
                        Makes::Stat => {
                            stats += 1;
                            false
                        }
                        Makes::CallStat => {
                            stats += 1;
                            exprs = exprs.saturating_sub(1);
                            false
                        }
                        Makes::Expr => {
                            if parent.is_some_and(|parent| parent.targets) {
                                targets += 1;
                                push(&mut target_exprs, exprs, Growth::Double, &mut self.meter);
                            }
                            true
                        }
                        Makes::Args => node.string,
                        Makes::Field => {
                            fields += 1;
                            false
                        }
                        Makes::Empty | Makes::Other => false,
                    };
                    if made {
                        exprs += 1;
                        most_exprs = most_exprs.max(exprs);
                    }
                    // A list of targets drops the expressions of the targets that end it.
                    if node.targets {
                        while target_exprs.len() > node.target_exprs
                            && target_exprs.last().is_some_and(|&at| at + 1 == exprs)
                        {
                            target_exprs.pop();
                            exprs -= 1;
                        }
                        target_exprs.truncate(node.target_exprs);
                    }
                    // A block's statements wait apart from the items.
                    items = node.items;
                    let statement = matches!(
                        makes(node.kind),
                        Makes::Stat | Makes::CallStat | Makes::Empty
                    );
                    if !statement || parent.is_none_or(|parent| parent.kind != K::Block) {
                        items += 1;
                        most_items = most_items.max(items);
                    }
                }
                Event::Error(_) => {
                    stats = 0;
                    (fields, targets, most_items, most_exprs) = (0, 0, 0, 0);
                    break;
                }
            }
        }
        release(open, &mut self.meter);
        release(target_exprs, &mut self.meter);
        let (tree, meter) = (&mut self.tree, &mut self.meter);
        make_room(&mut tree.stats, stats, Growth::Exact, meter);
        make_room(&mut tree.stat_lists, stats, Growth::Exact, meter);
        make_room(&mut tree.exprs, most_exprs, Growth::Exact, meter);
        make_room(&mut tree.fields, fields, Growth::Exact, meter);
        make_room(&mut tree.targets, targets, Growth::Exact, meter);
        make_room(&mut self.items, most_items, Growth::Exact, meter);
    }

    /// Reads `event`, the event at position `at`.
    fn step(&mut self, at: usize, event: &Event) -> Result<(), Error> {
        match *event {
            Event::Start(kind) => self.start(kind, at),
            Event::Token(kind, span) => self.token(kind, span, at),
            Event::Finish => self.finish(at),
            Event::Error(_) => Err(Error::SourceHasErrors),
        }
    }

    /// Opens a node of `kind`, whose `Start` is at position `event`.
    fn start(&mut self, kind: NodeKind, event: usize) -> Result<(), Error> {
        if self.open.is_empty() {
            // Only the finished root leaves an item when no node is open.
            if !self.items.is_empty() {
                return Err(Error::EventOutsideRoot { event });
            }
            if kind != K::Chunk {
                return Err(Error::MalformedNode { event });
            }
        }
        let open = Open {
            kind,
            event,
            items: self.items.len(),
            statements: self.statements.len(),
            first: self.named,
        };
        push(&mut self.open, open, Growth::Double, &mut self.meter);
        Ok(())
    }

    /// Adds the token of `kind` and `span`, whose event is at position `event`, to the node that
    /// is open.
    fn token(&mut self, kind: TokenKind, span: Span, event: usize) -> Result<(), Error> {
        if self.open.is_empty() {
            return Err(Error::EventOutsideRoot { event });
        }
        let token = *self
            .tokens
            .get(self.named)
            .filter(|token| token.kind == kind && token.span == span)
            .ok_or(Error::TokenOutOfOrder { event })?;
        self.named += 1;
        let text = bytes_at(self.source, token.span);
        let item = match token.kind {
            T::Name => I::Name(Name {
                text: self.growing().push_bytes(text),
                span: token.span,
            }),
            // The lexer gives a numeral one of these kinds only when it has a value.
            T::Integer | T::Float => numeral_value(text).map_or(I::Token(kind, span), I::Number),
            T::String => I::String(self.growing().push_value(text, None), span),
            T::FStringText => {
                let quoting = self.quoting();
                I::Text(self.growing().push_value(text, Some(quoting)))
            }
            // Every other kind of token is a keyword or a symbol, whose kind is all it says.
            _ => I::Token(kind, span),
        };
        push(&mut self.items, item, Growth::Quarter, &mut self.meter);
        Ok(())
    }

    /// Returns how the innermost f-string that is open is written, which decides how its text
    /// reads: as a long string's when its start, such as `f[[`, opens a long bracket.
    fn quoting(&self) -> Quoting {
        let start = self
            .open
            .iter()
            .rev()
            .find(|open| open.kind == K::FStringExpr)
            .and_then(|open| self.tokens.get(open.first));
        match start.map(|token| bytes_at(self.source, token.span)) {
            Some([_, b'[', ..]) => Quoting::Long,
            _ => Quoting::Short,
        }
    }

    /// Finishes the node that is open, whose `Finish` is at position `event`, and makes it one
    /// item of the node around it.
    fn finish(&mut self, event: usize) -> Result<(), Error> {
        let open = self.open.pop().ok_or(Error::EventOutsideRoot { event })?;
        let tokens = self.tokens.get(open.first..self.named).unwrap_or(&[]);
        let span = match (tokens.first(), tokens.last()) {
            (Some(first), Some(last)) => Span {
                source: first.span.source,
                start: first.span.start,
                end: last.span.end,
            },
            // Only a block can be empty, and a block keeps no span.
            _ => Span {
                source: self.id,
                start: 0,
                end: 0,
            },
        };
        let malformed = Error::MalformedNode { event: open.event };
        let items = self.items.get(open.items..).unwrap_or(&[]);
        let parent = self.open.last().copied();
        let item = if open.kind == K::Block {
            // A block's statements wait apart, so an item in it is one no block may hold.
            if !items.is_empty() {
                return Err(malformed);
            }
            let statements = self.statements.get(open.statements..).unwrap_or(&[]);
            let mut tree = Growing {
                tree: &mut self.tree,
                meter: &mut self.meter,
            };
            let block = tree.statements(statements);
            self.statements.truncate(open.statements);
            I::Block(block)
        } else {
            let mut tree = Growing {
                tree: &mut self.tree,
                meter: &mut self.meter,
            };
            let item = tree
                .node(self.source, open.kind, items, span)
                .ok_or(malformed)?;
            // An assignment's first item is its targets. If a target is no name, field, or
            // index, the list stays one of expressions, which no assignment takes.
            let targets = parent
                .is_some_and(|parent| parent.kind == K::AssignStat && parent.items == open.items);
            match item {
                I::Exprs(list) if targets => tree.targets(list).map_or(item, I::Targets),
                _ => item,
            }
        };
        self.items.truncate(open.items);
        let meter = &mut self.meter;
        match (item, parent) {
            (I::Stat(id), Some(parent)) if parent.kind == K::Block => {
                push(&mut self.statements, id, Growth::Quarter, meter);
            }
            (I::Empty, Some(parent)) if parent.kind == K::Block => {}
            _ => {
                push(&mut self.items, item, Growth::Quarter, meter);
            }
        }
        Ok(())
    }

    /// Returns the tree, once the events have closed the root. The root is a chunk, whose last
    /// token is `Eof`, the source's last, so every token is named once it is closed.
    fn into_tree(mut self) -> Result<CompactTree, Error> {
        if !self.open.is_empty() {
            return Err(Error::EventsEndEarly);
        }
        // With no node open, the items are the root's, or none if no event came.
        let &[I::Chunk { block, eof }] = self.items.as_slice() else {
            return Err(Error::EventsEndEarly);
        };
        self.tree.block = block;
        self.tree.eof = eof;
        Ok(self.tree)
    }
}

impl Growing<'_> {
    /// Makes the node of `kind`, whose span is `span`, from `items`, the items of its children,
    /// and returns it as an item, or `None` if the items don't make one of its kind's forms.
    fn node(&mut self, source: &[u8], kind: NodeKind, items: &[Item], span: Span) -> Option<Item> {
        Some(match (kind, items) {
            (K::Chunk, &[I::Block(block), I::Token(T::Eof, eof)]) => I::Chunk { block, eof },
            (K::EmptyStat, [t!(Semicolon)]) => I::Empty,
            (K::AssignStat, &[I::Targets(targets), t!(Equal), I::Exprs(values)]) => {
                self.stat(StatKind::Assign { targets, values }, span)
            }
            (K::CallStat, &[I::Expr(call)]) => {
                let ExprKind::Call(kind) = self[call].kind else {
                    return None;
                };
                // The statement keeps the call, so the call's expression goes. It is the last one
                // added, because the statement's one item is the call, made just before, and
                // nothing else holds it.
                self.exprs.truncate(index(call.0));
                self.stat(StatKind::Call(kind), span)
            }
            (K::LabelStat, &[t!(ColonColon), I::Name(name), t!(ColonColon)]) => {
                self.stat(StatKind::Label(name), span)
            }
            (K::BreakStat, [t!(Break)]) => self.stat(StatKind::Break, span),
            (K::GotoStat, &[t!(Goto), I::Name(name)]) => self.stat(StatKind::Goto(name), span),
            (K::DoStat, &[t!(Do), I::Block(body), t!(End)]) => self.stat(StatKind::Do(body), span),
            (
                K::WhileStat,
                &[
                    t!(While),
                    I::Expr(condition),
                    t!(Do),
                    I::Block(body),
                    t!(End),
                ],
            ) => self.stat(StatKind::While { condition, body }, span),
            (K::RepeatStat, &[t!(Repeat), I::Block(body), t!(Until), I::Expr(condition)]) => {
                self.stat(StatKind::Repeat { body, condition }, span)
            }
            (
                K::IfStat,
                &[
                    t!(If),
                    I::Expr(condition),
                    t!(Then),
                    I::Block(body),
                    ref clauses @ ..,
                    t!(End),
                ],
            ) => {
                let kind = self.if_stat(Branch { condition, body }, clauses)?;
                self.stat(kind, span)
            }
            (K::ElseifClause, &[t!(Elseif), I::Expr(condition), t!(Then), I::Block(body)]) => {
                I::Elseif(Branch { condition, body })
            }
            (K::ElseClause, &[t!(Else), I::Block(body)]) => I::Else(body),
            (
                K::NumericForStat,
                &[
                    t!(For),
                    I::Name(name),
                    t!(Equal),
                    I::Expr(start),
                    t!(Comma),
                    I::Expr(stop),
                    ref step @ ..,
                    t!(Do),
                    I::Block(body),
                    t!(End),
                ],
            ) => {
                let step = match *step {
                    [] => None,
                    [t!(Comma), I::Expr(step)] => Some(step),
                    _ => return None,
                };
                let kind = StatKind::NumericFor {
                    name,
                    start,
                    stop,
                    step,
                    body,
                };
                self.stat(kind, span)
            }
            (
                K::GenericForStat,
                &[
                    t!(For),
                    I::Names(names),
                    t!(In),
                    I::Exprs(values),
                    t!(Do),
                    I::Block(body),
                    t!(End),
                ],
            ) => self.stat(
                StatKind::GenericFor {
                    names,
                    values,
                    body,
                },
                span,
            ),
            (
                K::FunctionStat,
                &[
                    t!(Function),
                    I::FuncName { names, method },
                    I::Body(function),
                ],
            ) => {
                let (path, method) = self.split_last_name(names, method);
                self.stat(
                    StatKind::Function {
                        path,
                        method,
                        function,
                    },
                    span,
                )
            }
            (K::FuncName, _) => {
                let (path, method) = match *items {
                    [ref path @ .., t!(Colon), I::Name(method)] => (path, Some(method)),
                    _ => (items, None),
                };
                let names = self.name_list(path, T::Dot, I::name)?;
                I::FuncName {
                    names: self.append_name(names, method),
                    method: method.is_some(),
                }
            }
            (
                K::LocalFunctionStat,
                &[t!(Local), t!(Function), I::Name(name), I::Body(function)],
            ) => self.stat(StatKind::LocalFunction { name, function }, span),
            (
                K::GlobalFunctionStat,
                &[t!(Global), t!(Function), I::Name(name), I::Body(function)],
            ) => self.stat(StatKind::GlobalFunction { name, function }, span),
            (K::LocalStat, &[t!(Local), I::AttNames(names), ref values @ ..]) => {
                let values = declared_values(values)?;
                self.stat(StatKind::Local { names, values }, span)
            }
            (K::GlobalStat, &[t!(Global), I::AttNames(names), ref values @ ..]) => {
                let values = declared_values(values)?;
                self.stat(StatKind::Global { names, values }, span)
            }
            (K::GlobalStat, [t!(Global), t!(Star)]) => {
                self.stat(StatKind::GlobalAll { attrib: None }, span)
            }
            (K::GlobalStat, &[t!(Global), I::Attrib(attrib), t!(Star)]) => self.stat(
                StatKind::GlobalAll {
                    attrib: Some(attrib),
                },
                span,
            ),
            (K::NonlocalStat, &[I::Name(keyword), I::Names(names)])
                if &self[keyword.text] == b"nonlocal" =>
            {
                self.stat(StatKind::Nonlocal(names), span)
            }
            (K::ReturnStat, [t!(Return)] | [t!(Return), t!(Semicolon)]) => {
                self.stat(StatKind::Return(List::EMPTY), span)
            }
            (
                K::ReturnStat,
                &([t!(Return), I::Exprs(values)] | [t!(Return), I::Exprs(values), t!(Semicolon)]),
            ) => self.stat(StatKind::Return(values), span),
            (K::AttNameList, _) => I::AttNames(self.att_names(items)?),
            (K::AttName, &[I::Name(name)]) => I::AttName(name, None),
            (K::AttName, &[I::Name(name), I::Attrib(attrib)]) => I::AttName(name, Some(attrib)),
            (K::Attrib, &[t!(Less), I::Name(name), t!(Greater)]) => {
                I::Attrib(match &self[name.text] {
                    b"const" => Attrib::Const,
                    b"close" => Attrib::Close,
                    _ => return None,
                })
            }
            (K::NameList, _) => I::Names(self.name_list(items, T::Comma, I::name)?),
            (K::FuncBody, &[I::Params { names, vararg }, I::Block(body), t!(End)]) => {
                let (params, vararg) = match vararg {
                    VarargParam::None => (names, None),
                    VarargParam::Unnamed => (names, Some(Vararg::Unnamed)),
                    VarargParam::Named => {
                        let (params, name) = self.split_last_name(names, true);
                        (params, name.map(Vararg::Named))
                    }
                };
                let function = Function {
                    params,
                    vararg,
                    body,
                    span,
                };
                let id = FunctionId(count(self.functions.len()));
                push(
                    &mut self.tree.functions,
                    function,
                    Growth::Quarter,
                    self.meter,
                );
                I::Body(id)
            }
            (K::ParamList, &[t!(LeftParen), ref inside @ .., t!(RightParen)]) => {
                let (params, vararg) = match *inside {
                    [ref vararg @ (I::Vararg | I::NamedVararg(_))] => (&[][..], Some(vararg)),
                    [
                        ref params @ ..,
                        t!(Comma),
                        ref vararg @ (I::Vararg | I::NamedVararg(_)),
                    ] if !params.is_empty() => (params, Some(vararg)),
                    _ => (inside, None),
                };
                let params = self.names_or_none(params, T::Comma, I::param)?;
                let (vararg, name) = match vararg {
                    Some(&I::NamedVararg(name)) => (VarargParam::Named, Some(name)),
                    Some(_) => (VarargParam::Unnamed, None),
                    None => (VarargParam::None, None),
                };
                I::Params {
                    names: self.append_name(params, name),
                    vararg,
                }
            }
            (K::Param, &[I::Name(name)]) => I::Param(name),
            (K::VarargParam, [t!(DotDotDot)]) => I::Vararg,
            (K::VarargParam, &[t!(DotDotDot), I::Name(name)]) => I::NamedVararg(name),
            (K::ExprList, _) => I::Exprs(self.exprs(items, Trailing::Refused).filter(non_empty)?),
            (K::NameExpr, &[I::Name(name)]) => self.expr(ExprKind::Name(name.text), span),
            (K::ParenExpr, &[t!(LeftParen), I::Expr(inner), t!(RightParen)]) => {
                self.expr(ExprKind::Paren(inner), span)
            }
            (K::FieldExpr, &[I::Expr(object), t!(Dot), I::Name(field)]) => {
                self.expr(ExprKind::Field { object, field }, span)
            }
            (
                K::IndexExpr,
                &[
                    I::Expr(object),
                    t!(LeftBracket),
                    I::Expr(index),
                    t!(RightBracket),
                ],
            ) => self.expr(ExprKind::Index { object, index }, span),
            (K::CallExpr, &[I::Expr(callee), I::Args(args)]) => {
                self.expr(ExprKind::Call(Call::Function { callee, args }), span)
            }
            (K::MethodCallExpr, &[I::Expr(object), t!(Colon), I::Name(method), I::Args(args)]) => {
                let call = Call::Method {
                    object,
                    method,
                    args,
                };
                self.expr(ExprKind::Call(call), span)
            }
            (K::Args, _) => I::Args(Args {
                values: self.args(items)?,
                span,
            }),
            (K::LiteralExpr, &[item]) => {
                let kind = match item {
                    t!(Nil) => ExprKind::Nil,
                    t!(True) => ExprKind::True,
                    t!(False) => ExprKind::False,
                    I::Number(number) => ExprKind::Number(number),
                    I::String(value, _) => ExprKind::String(value),
                    _ => return None,
                };
                self.expr(kind, span)
            }
            (K::VarargExpr, [t!(DotDotDot)]) => self.expr(ExprKind::Vararg, span),
            (
                K::BinaryExpr,
                &[
                    I::Expr(left),
                    I::Token(operator, operator_span),
                    I::Expr(right),
                ],
            ) => {
                let operator = binary_op(operator)?;
                let kind = ExprKind::Binary {
                    left,
                    operator,
                    operator_span,
                    right,
                };
                self.expr(kind, span)
            }
            (K::UnaryExpr, &[I::Token(operator, _), I::Expr(operand)]) => {
                let operator = unary_op(operator)?;
                self.expr(ExprKind::Unary { operator, operand }, span)
            }
            (K::CompareExpr, &[I::Expr(first), ref rest @ ..]) => {
                let rest = self.comparisons(rest)?;
                self.expr(ExprKind::Compare { first, rest }, span)
            }
            (
                K::ConditionalExpr,
                &[
                    I::Expr(then_value),
                    t!(If),
                    I::Expr(condition),
                    t!(Else),
                    I::Expr(else_value),
                ],
            ) => {
                let kind = ExprKind::Conditional {
                    then_value,
                    condition,
                    else_value,
                };
                self.expr(kind, span)
            }
            (K::FunctionExpr, &[t!(Function), I::Body(function)]) => {
                self.expr(ExprKind::Function(function), span)
            }
            (K::TableExpr, &[t!(LeftBrace), ref inside @ .., t!(RightBrace)]) => {
                let fields = self.table_fields(inside, span.source)?;
                self.expr(ExprKind::Table(fields), span)
            }
            (
                K::IndexField,
                &[
                    t!(LeftBracket),
                    I::Expr(key),
                    t!(RightBracket),
                    t!(Equal),
                    I::Expr(value),
                ],
            ) => I::IndexField { key, value },
            (K::NamedField, &[I::Name(name), t!(Equal), I::Expr(value)]) => I::NamedField {
                text: name.text,
                start: name.span.start,
                end: name.span.end,
                value,
            },
            (K::PositionalField, &[I::Expr(value)]) => I::PositionalField(value),
            (K::ListExpr, &[t!(LeftBracket), ref inside @ .., t!(RightBracket)]) => {
                let elements = self.exprs(inside, Trailing::Allowed)?;
                self.expr(ExprKind::List(elements), span)
            }
            // Only a comma makes a tuple, so `(x)` isn't one.
            (K::TupleExpr, &[t!(LeftParen), ref inside @ .., t!(RightParen)])
                if inside.len() != 1 =>
            {
                let elements = self.exprs(inside, Trailing::Allowed)?;
                self.expr(ExprKind::Tuple(elements), span)
            }
            (K::FStringExpr, &[t!(FStringStart), ref inside @ .., t!(FStringEnd)]) => {
                let parts = self.fstring_parts(inside)?;
                self.expr(ExprKind::FString(parts), span)
            }
            (
                K::FStringField,
                &[
                    t!(FStringFieldStart),
                    I::Expr(expr),
                    ref rest @ ..,
                    t!(FStringFieldEnd),
                ],
            ) => {
                let field = self.fstring_field(source, expr, rest)?;
                I::FStringField {
                    expr: field.expr,
                    expr_text: field.expr_text.unwrap_or(Bytes { start: 0, end: 0 }),
                    has_text: field.expr_text.is_some(),
                    conversion: field.conversion,
                    spec: field.spec.unwrap_or(List::EMPTY),
                    has_spec: field.spec.is_some(),
                }
            }
            (K::FormatSpec, &[t!(FStringSpec), ref inside @ ..]) => {
                I::Spec(self.fstring_parts(inside)?)
            }
            _ => return None,
        })
    }

    /// Adds the statement of `kind` and `span`, and returns it as an item.
    fn stat(&mut self, kind: StatKind, span: Span) -> Item {
        let id = StatId(count(self.stats.len()));
        push(
            &mut self.tree.stats,
            Stat { kind, span },
            Growth::Quarter,
            self.meter,
        );
        I::Stat(id)
    }

    /// Adds the expression of `kind` and `span`, and returns it as an item.
    fn expr(&mut self, kind: ExprKind, span: Span) -> Item {
        I::Expr(self.add_expr(kind, span))
    }

    /// Adds the expression of `kind` and `span`, and returns its id.
    fn add_expr(&mut self, kind: ExprKind, span: Span) -> ExprId {
        let id = ExprId(count(self.exprs.len()));
        push(
            &mut self.tree.exprs,
            Expr { kind, span },
            Growth::Quarter,
            self.meter,
        );
        id
    }

    /// Adds `bytes` to the tree's bytes, and returns where they are.
    fn push_bytes(&mut self, bytes: &[u8]) -> Bytes {
        let start = self.bytes.len();
        if make_room(
            &mut self.tree.bytes,
            bytes.len(),
            Growth::Quarter,
            self.meter,
        ) {
            self.tree.bytes.extend_from_slice(bytes);
        }
        self.bytes_from(start)
    }

    /// Adds the value of `text`, a [`TokenKind::String`] token's bytes for `None`, or else a
    /// [`TokenKind::FStringText`] token's in an f-string written with the quoting given, to the
    /// tree's bytes, and returns where it is. A value is never longer than its token.
    fn push_value(&mut self, text: &[u8], fstring: Option<Quoting>) -> Bytes {
        let start = self.bytes.len();
        if make_room(
            &mut self.tree.bytes,
            text.len(),
            Growth::Quarter,
            self.meter,
        ) {
            match fstring {
                None => string_value(text, &mut self.tree.bytes),
                Some(quoting) => fstring_text_value(text, quoting, &mut self.tree.bytes),
            }
        }
        self.bytes_from(start)
    }

    /// Returns the tree's bytes from `start` to the end.
    fn bytes_from(&self, start: usize) -> Bytes {
        Bytes {
            start: count(start),
            end: count(self.bytes.len()),
        }
    }

    /// Returns the list of a block's statements.
    fn statements(&mut self, statements: &[StatId]) -> List<StatId> {
        let start = self.stat_lists.len();
        for &id in statements {
            push(&mut self.tree.stat_lists, id, Growth::Quarter, self.meter);
        }
        list_from(start, self.stat_lists.len())
    }

    /// Returns the targets of an assignment, the expressions of `list`, each of which must be a
    /// name, a field, or an index, or `None` if one isn't.
    ///
    /// The targets keep what they need of the expressions, so `list`, the last list of
    /// expressions, goes, and so does each target's own expression that no other one follows.
    /// An expression that a later target's parts follow, such as `a`'s in `a, t.x = 1, 2`,
    /// stays, unused.
    fn targets(&mut self, list: List<ExprId>) -> Option<List<Target>> {
        let start = self.targets.len();
        for at in list.range() {
            let target = self[self.expr_lists[at]];
            let kind = match target.kind {
                ExprKind::Name(name) => TargetKind::Name(name),
                ExprKind::Field { object, field } => TargetKind::Field { object, field },
                ExprKind::Index { object, index } => TargetKind::Index { object, index },
                _ => return None,
            };
            let target = Target {
                kind,
                span: target.span,
            };
            push(&mut self.tree.targets, target, Growth::Quarter, self.meter);
        }
        let mut targets = list.range().rev();
        while targets
            .next()
            .is_some_and(|at| index(self.expr_lists[at].0).saturating_add(1) == self.exprs.len())
        {
            self.exprs.pop();
        }
        self.expr_lists.truncate(index(list.start));
        Some(list_from(start, self.targets.len()))
    }

    /// Returns `names`, the last list of names, with `name` after its last when there is one.
    fn append_name(&mut self, names: List<Name>, name: Option<Name>) -> List<Name> {
        match name {
            Some(name) => {
                push(&mut self.tree.names, name, Growth::Quarter, self.meter);
                list_from(index(names.start), self.names.len())
            }
            None => names,
        }
    }

    /// Returns `names` without its last and its last apart, when `last` says the last is a name
    /// apart, as a method's or a vararg table's is, or else `names` and none.
    fn split_last_name(&self, names: List<Name>, last: bool) -> (List<Name>, Option<Name>) {
        if !last {
            return (names, None);
        }
        let len = names.len.saturating_sub(1);
        let name = self
            .names
            .get(index(names.start).saturating_add(index(len)))
            .copied();
        (List::new(names.start, len), name)
    }

    /// Returns the kind of an `if` statement whose first branch is `first`, from `clauses`, the
    /// items of its `elseif` clauses and its `else` clause.
    fn if_stat(&mut self, first: Branch, clauses: &[Item]) -> Option<StatKind> {
        let (elseifs, else_body) = match *clauses {
            [ref elseifs @ .., I::Else(body)] => (elseifs, Some(body)),
            _ => (clauses, None),
        };
        let start = self.branches.len();
        push(&mut self.tree.branches, first, Growth::Quarter, self.meter);
        for item in elseifs {
            let &I::Elseif(branch) = item else {
                return None;
            };
            push(&mut self.tree.branches, branch, Growth::Quarter, self.meter);
        }
        let branches = list_from(start, self.branches.len());
        Some(StatKind::If {
            branches,
            else_body,
        })
    }

    /// Returns the names of a `local` or `global` declaration, from `items`: an attribute if one
    /// comes first, which applies to every name without its own, then the names, with a `,`
    /// between each two.
    fn att_names(&mut self, items: &[Item]) -> Option<List<AttName>> {
        let (default, items) = match *items {
            [I::Attrib(default), ref rest @ ..] => (Some(default), rest),
            _ => (None, items),
        };
        let start = self.att_names.len();
        for item in elements(items, &[T::Comma], Trailing::Refused)? {
            let &I::AttName(name, attrib) = item else {
                return None;
            };
            let attrib = attrib.or(default);
            push(
                &mut self.tree.att_names,
                AttName { name, attrib },
                Growth::Quarter,
                self.meter,
            );
        }
        Some(list_from(start, self.att_names.len())).filter(non_empty)
    }

    /// Returns the names that `items` hold, one in each item that `name` reads, with `separator`
    /// between each two: at least one.
    fn name_list(
        &mut self,
        items: &[Item],
        separator: TokenKind,
        name: fn(&Item) -> Option<Name>,
    ) -> Option<List<Name>> {
        self.names_or_none(items, separator, name).filter(non_empty)
    }

    /// Returns the names that `items` hold, one in each item that `name` reads, with `separator`
    /// between each two: none or more.
    fn names_or_none(
        &mut self,
        items: &[Item],
        separator: TokenKind,
        name: fn(&Item) -> Option<Name>,
    ) -> Option<List<Name>> {
        let start = self.names.len();
        for item in elements(items, &[separator], Trailing::Refused)? {
            push(
                &mut self.tree.names,
                name(item)?,
                Growth::Quarter,
                self.meter,
            );
        }
        Some(list_from(start, self.names.len()))
    }

    /// Returns the expressions of `items`, with a `,` between each two, and after the last when
    /// `trailing` allows it: none or more.
    fn exprs(&mut self, items: &[Item], trailing: Trailing) -> Option<List<ExprId>> {
        let start = self.expr_lists.len();
        for item in elements(items, &[T::Comma], trailing)? {
            let &I::Expr(id) = item else {
                return None;
            };
            push(&mut self.tree.expr_lists, id, Growth::Quarter, self.meter);
        }
        Some(list_from(start, self.expr_lists.len()))
    }

    /// Returns the values of a call's arguments, from `items`: `(`, an expression list if there
    /// are any, and `)`; a string; or a table.
    fn args(&mut self, items: &[Item]) -> Option<List<ExprId>> {
        let one = match *items {
            [t!(LeftParen), t!(RightParen)] => return Some(List::EMPTY),
            [t!(LeftParen), I::Exprs(values), t!(RightParen)] => return Some(values),
            [I::String(value, span)] => self.add_expr(ExprKind::String(value), span),
            [I::Expr(table)] if matches!(self[table].kind, ExprKind::Table(_)) => table,
            _ => return None,
        };
        let start = self.expr_lists.len();
        push(&mut self.tree.expr_lists, one, Growth::Quarter, self.meter);
        Some(list_from(start, self.expr_lists.len()))
    }

    /// Returns the comparisons of a chain after its first operand, from `items`: each operator,
    /// one token or the two of `not in` and `is not`, and the operand after it, at least one.
    fn comparisons(&mut self, mut items: &[Item]) -> Option<List<Comparison>> {
        let start = self.comparisons.len();
        while !items.is_empty() {
            let (operator, first, last, operand, rest) = match *items {
                [
                    I::Token(T::Not, first),
                    I::Token(T::In, last),
                    I::Expr(operand),
                    ref rest @ ..,
                ] => (CompareOp::NotIn, first, last, operand, rest),
                [
                    I::Token(T::Is, first),
                    I::Token(T::Not, last),
                    I::Expr(operand),
                    ref rest @ ..,
                ] => (CompareOp::IsNot, first, last, operand, rest),
                [I::Token(operator, span), I::Expr(operand), ref rest @ ..] => {
                    (compare_op(operator)?, span, span, operand, rest)
                }
                _ => return None,
            };
            let operator_span = Span {
                source: first.source,
                start: first.start,
                end: last.end,
            };
            let comparison = Comparison {
                operator,
                operator_span,
                operand,
            };
            push(
                &mut self.tree.comparisons,
                comparison,
                Growth::Quarter,
                self.meter,
            );
            items = rest;
        }
        Some(list_from(start, self.comparisons.len())).filter(non_empty)
    }

    /// Returns a table's fields, from `items`, the items between its braces: the fields, with a
    /// `,` or `;` after each but the last, and after the last if wanted.
    /// Each named field's name is in `source`, as the table is.
    fn table_fields(&mut self, items: &[Item], source: SourceId) -> Option<List<TableField>> {
        let start = self.fields.len();
        for item in elements(items, &[T::Comma, T::Semicolon], Trailing::Allowed)? {
            let field = match *item {
                I::IndexField { key, value } => TableField::Index { key, value },
                I::NamedField {
                    text,
                    start,
                    end,
                    value,
                } => TableField::Named {
                    name: Name {
                        text,
                        span: Span { source, start, end },
                    },
                    value,
                },
                I::PositionalField(value) => TableField::Positional(value),
                _ => return None,
            };
            push(&mut self.tree.fields, field, Growth::Quarter, self.meter);
        }
        Some(list_from(start, self.fields.len()))
    }

    /// Returns the parts of an f-string or of a format spec, from `items`: its text and fields,
    /// in order.
    fn fstring_parts(&mut self, items: &[Item]) -> Option<List<FStringPart>> {
        let start = self.parts.len();
        for item in items {
            let part = match *item {
                I::Text(text) => FStringPart::Text(text),
                I::FStringField {
                    expr,
                    expr_text,
                    has_text,
                    conversion,
                    spec,
                    has_spec,
                } => FStringPart::Field(FStringField {
                    expr,
                    expr_text: has_text.then_some(expr_text),
                    conversion,
                    spec: has_spec.then_some(spec),
                }),
                _ => return None,
            };
            push(&mut self.tree.parts, part, Growth::Quarter, self.meter);
        }
        Some(list_from(start, self.parts.len()))
    }

    /// Returns the field of an f-string that writes `expr`, from `rest`, the items between the
    /// expression and the field's end: `=` if wanted, a conversion if there is one, and a format
    /// spec if there is one. The conversion's text in `source` is `!s` or `!r`.
    fn fstring_field(
        &mut self,
        source: &[u8],
        expr: ExprId,
        rest: &[Item],
    ) -> Option<FStringField> {
        let (expr_text, rest) = match *rest {
            [t!(Equal), ref rest @ ..] => {
                let span = self[expr].span;
                (Some(self.push_bytes(bytes_at(source, span))), rest)
            }
            _ => (None, rest),
        };
        let (conversion, rest) = match *rest {
            [I::Token(T::FStringConversion, span), ref rest @ ..] => {
                let conversion = if bytes_at(source, span) == b"!s" {
                    Conversion::Str
                } else {
                    Conversion::Repr
                };
                (Some(conversion), rest)
            }
            _ => (None, rest),
        };
        let spec = match *rest {
            [] => None,
            [I::Spec(parts)] => Some(parts),
            _ => return None,
        };
        Some(FStringField {
            expr,
            expr_text,
            conversion,
            spec,
        })
    }
}

impl Item {
    /// Returns the name of a [`TokenKind::Name`] item.
    fn name(&self) -> Option<Name> {
        match *self {
            I::Name(name) => Some(name),
            _ => None,
        }
    }

    /// Returns the name of a parameter's item.
    fn param(&self) -> Option<Name> {
        match *self {
            I::Param(name) => Some(name),
            _ => None,
        }
    }
}

/// Returns the values of a `local` or `global` declaration, from `items`, the items after its
/// names: `=` and an expression list, or nothing.
fn declared_values(items: &[Item]) -> Option<List<ExprId>> {
    match *items {
        [] => Some(List::EMPTY),
        [t!(Equal), I::Exprs(values)] => Some(values),
        _ => None,
    }
}

/// Returns the elements of `items`, which must have one of `separators` between each two, and
/// after the last only when `trailing` allows it, or `None` if they don't.
fn elements<'i>(
    items: &'i [Item],
    separators: &[TokenKind],
    trailing: Trailing,
) -> Option<impl Iterator<Item = &'i Item>> {
    let separated = items
        .iter()
        .skip(1)
        .step_by(2)
        .all(|item| matches!(item, I::Token(kind, _) if separators.contains(kind)));
    let ends_with_separator = !items.is_empty() && items.len().is_multiple_of(2);
    (separated && (trailing == Trailing::Allowed || !ends_with_separator))
        .then(|| items.iter().step_by(2))
}

/// Returns whether `list` has an element.
fn non_empty<T>(list: &List<T>) -> bool {
    list.len > 0
}

/// Returns the list of the elements from `start` to `end` in one of the tree's lists.
fn list_from<T>(start: usize, end: usize) -> List<T> {
    List::new(count(start), count(end.saturating_sub(start)))
}

/// Converts a position or a length in one of the tree's lists to a `u32`. Each fits, because a
/// tree holds fewer parts than its source has bytes, and a source has at most
/// [`MAX_SOURCE_LEN`](crate::MAX_SOURCE_LEN) bytes.
fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Returns the bytes of `span` in `source`, or none if it isn't inside the source.
fn bytes_at(source: &[u8], span: Span) -> &[u8] {
    source
        .get(index(span.start)..index(span.end))
        .unwrap_or(&[])
}

/// Returns the binary operator of a token of `kind`, or `None` if it isn't one.
fn binary_op(kind: TokenKind) -> Option<BinaryOp> {
    Some(match kind {
        T::Or => BinaryOp::Or,
        T::And => BinaryOp::And,
        T::Pipe => BinaryOp::BitOr,
        T::Caret => BinaryOp::BitXor,
        T::Ampersand => BinaryOp::BitAnd,
        T::LessLess => BinaryOp::ShiftLeft,
        T::GreaterGreater => BinaryOp::ShiftRight,
        T::Plus => BinaryOp::Add,
        T::Minus => BinaryOp::Subtract,
        T::Star => BinaryOp::Multiply,
        T::Slash => BinaryOp::Divide,
        T::SlashSlash => BinaryOp::FloorDivide,
        T::Percent => BinaryOp::Modulo,
        T::StarStar => BinaryOp::Power,
        _ => return None,
    })
}

/// Returns the unary operator of a token of `kind`, or `None` if it isn't one.
fn unary_op(kind: TokenKind) -> Option<UnaryOp> {
    Some(match kind {
        T::Not => UnaryOp::Not,
        T::Minus => UnaryOp::Negate,
        T::Plus => UnaryOp::Plus,
        T::Tilde => UnaryOp::BitNot,
        T::Hash => UnaryOp::Length,
        _ => return None,
    })
}

/// Returns the comparison operator of a single token of `kind`, or `None` if it isn't one.
fn compare_op(kind: TokenKind) -> Option<CompareOp> {
    Some(match kind {
        T::Less => CompareOp::Less,
        T::LessEqual => CompareOp::LessEqual,
        T::Greater => CompareOp::Greater,
        T::GreaterEqual => CompareOp::GreaterEqual,
        T::EqualEqual => CompareOp::Equal,
        T::BangEqual => CompareOp::NotEqual,
        T::In => CompareOp::In,
        T::Is => CompareOp::Is,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, Origin, lex, parse};

    /// Builds the compact tree of `source`, which has no error.
    fn tree(source: &[u8]) -> CompactTree {
        let lexed = lexed(source);
        let events = parse(source, &lexed).expect("the source reads within the budget");
        build(source, &lexed, &events).expect("a valid source")
    }

    /// Lexes `source`, which is short.
    fn lexed(source: &[u8]) -> Lexed {
        lex(source, SourceId::new(0), Origin::String, &Limits::default()).expect("a short source")
    }

    /// Returns the kinds of the tree's expressions, in the order they were added.
    fn expr_kinds(tree: &CompactTree) -> Vec<ExprKind> {
        tree.exprs.iter().map(|expr| expr.kind).collect()
    }

    #[test]
    fn keeps_no_expression_for_a_call_statement() {
        let tree = tree(b"f()");
        assert_eq!(
            expr_kinds(&tree),
            [ExprKind::Name(Bytes { start: 0, end: 1 })]
        );
        assert_eq!(tree[tree.block()], [StatId(0)]);
        assert!(matches!(
            tree[StatId(0)].kind,
            StatKind::Call(Call::Function {
                callee: ExprId(0),
                ..
            })
        ));
    }

    #[test]
    fn keeps_no_expression_for_the_targets_of_an_assignment() {
        let tree = tree(b"a, b = 1, 2");
        assert_eq!(
            expr_kinds(&tree),
            [
                ExprKind::Number(Number::Integer(1)),
                ExprKind::Number(Number::Integer(2))
            ]
        );
        // Only the values' list is left.
        assert_eq!(tree.expr_lists, [ExprId(0), ExprId(1)]);
        let targets: Vec<TargetKind> = tree.targets.iter().map(|target| target.kind).collect();
        assert_eq!(
            targets,
            [
                TargetKind::Name(Bytes { start: 0, end: 1 }),
                TargetKind::Name(Bytes { start: 1, end: 2 })
            ]
        );
    }

    #[test]
    fn keeps_the_expression_of_a_target_that_a_later_targets_parts_follow() {
        let tree = tree(b"a, t.x = 1, 2");
        // `t.x` goes, but `a`, which `t` follows, stays, unused.
        assert_eq!(
            expr_kinds(&tree),
            [
                ExprKind::Name(Bytes { start: 0, end: 1 }),
                ExprKind::Name(Bytes { start: 1, end: 2 }),
                ExprKind::Number(Number::Integer(1)),
                ExprKind::Number(Number::Integer(2))
            ]
        );
        let targets: Vec<TargetKind> = tree.targets.iter().map(|target| target.kind).collect();
        let x = Name {
            text: Bytes { start: 2, end: 3 },
            span: Span {
                source: SourceId::new(0),
                start: 5,
                end: 6,
            },
        };
        assert_eq!(
            targets,
            [
                TargetKind::Name(Bytes { start: 0, end: 1 }),
                TargetKind::Field {
                    object: ExprId(1),
                    field: x
                }
            ]
        );
        assert_eq!(&tree.bytes, b"atx");
    }

    /// What building a source showed: the room reserved for items and expressions, the most
    /// of each that were held at once, and the tree.
    struct Built {
        reserved_items: usize,
        most_items: usize,
        reserved_exprs: usize,
        most_exprs: usize,
        tree: CompactTree,
    }

    /// Builds the compact tree of `source`, which has no error, event by event, keeping the most
    /// items and expressions held at once.
    fn built(source: &[u8]) -> Built {
        let lexed = lexed(source);
        let events = parse(source, &lexed).expect("the source reads within the budget");
        let mut builder = Builder::new(source, &lexed, Meter::new(0, u64::MAX));
        builder.reserve(&events);
        let reserved_items = builder.items.capacity();
        let reserved_exprs = builder.tree.exprs.capacity();
        let (mut most_items, mut most_exprs) = (0, 0);
        for (at, event) in events.iter().enumerate() {
            builder.step(at, event).expect("valid events");
            most_items = most_items.max(builder.items.len());
            most_exprs = most_exprs.max(builder.tree.exprs.len());
        }
        Built {
            reserved_items,
            most_items,
            reserved_exprs,
            most_exprs,
            tree: builder.into_tree().expect("valid events"),
        }
    }

    #[test]
    fn reserves_each_counted_list_at_the_length_it_fills() {
        let built = built(
            b"local x = 1\nf()\na, b, t.x = {1, k = 2, [3] = 4}, f 's', 0\n\
            for i = 0, 9 do x = i; end\nreturn x\n",
        );
        assert_eq!(built.reserved_items, built.most_items);
        assert_eq!(built.reserved_exprs, built.most_exprs);
        let tree = built.tree;
        assert_eq!(tree.stats.len(), 6);
        assert_eq!(tree.stats.capacity(), tree.stats.len());
        assert_eq!(tree.stat_lists.capacity(), tree.stat_lists.len());
        assert_eq!(tree.fields.len(), 3);
        assert_eq!(tree.fields.capacity(), tree.fields.len());
        assert_eq!(tree.targets.len(), 4);
        assert_eq!(tree.targets.capacity(), tree.targets.len());
        assert_eq!(tree.exprs.capacity(), tree.exprs.len());
    }

    #[test]
    fn reserves_room_for_the_targets_an_assignment_holds_until_their_list_ends() {
        let built = built(b"a, b, c = 1");
        assert_eq!(built.most_exprs, 3);
        assert_eq!(built.reserved_exprs, 3);
        assert_eq!(
            expr_kinds(&built.tree),
            [ExprKind::Number(Number::Integer(1))]
        );
    }

    #[test]
    fn reserves_nothing_for_events_with_an_error() {
        let source = b"x = = 1";
        let lexed = lexed(source);
        let events = parse(source, &lexed).expect("the source reads within the budget");
        let mut builder = Builder::new(source, &lexed, Meter::new(0, u64::MAX));
        builder.reserve(&events);
        assert_eq!(builder.items.capacity(), 0);
        assert_eq!(builder.tree.stats.capacity(), 0);
        assert_eq!(builder.tree.exprs.capacity(), 0);
    }

    #[test]
    fn grows_a_full_list_by_a_quarter_of_its_length() {
        let mut meter = Meter::new(0, u64::MAX);
        let mut list: Vec<u32> = vec![0; 100];
        assert_eq!(list.capacity(), 100);
        push(&mut list, 1, Growth::Quarter, &mut meter);
        assert_eq!(list.capacity(), 133);
        let mut empty: Vec<u32> = Vec::new();
        push(&mut empty, 1, Growth::Quarter, &mut meter);
        assert_eq!(empty.capacity(), 8);
    }

    // The budget of ADR-0042 rests on this size, measured where a word is 8 bytes.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn keeps_each_item_within_24_bytes() {
        assert_eq!(size_of::<Item>(), 24);
    }

    // The syntax spec's table of charges gives each as its type's size on a 64-bit target.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn charges_each_element_of_its_own_lists_its_size_on_a_64_bit_target() {
        assert_eq!(size_of::<Open>() as u64, Open::CHARGE);
        assert_eq!(size_of::<Counted>() as u64, Counted::CHARGE);
        assert_eq!(size_of::<Item>() as u64, Item::CHARGE);
    }
}
