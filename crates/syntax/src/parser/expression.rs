//! Expressions, read by precedence climbing with the precedence table of the language spec, which
//! is Python's: conditional expressions, `or`, `and`, `not`, chained comparisons, the bitwise
//! operators, `+` and `-`, `*`, `/`, `//`, and `%`, the unary operators, and `**`. Their operands
//! are literals, `...`, f-strings, function expressions, table constructors, lists, tuples, and
//! the names and parenthesized expressions that fields, indexes, calls, and method calls follow,
//! which PUC-Rio Lua 5.5.1's `suffixedexp` and `primaryexp` read.
//!
//! After an operand, Lua's `..`, `~=`, and binary `~` get a message that names the operator to
//! write instead.

use super::{Done, Marker, ParseErrorKind, Parser, PendingIf, Raw, Skip};
use crate::budget::charge_of;
use crate::{NodeKind, TokenKind};

use NodeKind as N;
use TokenKind as T;

/// The levels of the precedence table, from the loosest binding to the tightest, as the language
/// spec numbers them. A binary operator's right operand holds only operators that bind more
/// tightly than its own level, which makes each binary operator but `**` group from left to
/// right.
mod level {
    /// No operator yet: the whole of an `orexp`.
    pub(super) const NONE: u8 = 0;
    /// `or`.
    pub(super) const OR: u8 = 2;
    /// `and`.
    pub(super) const AND: u8 = 3;
    /// Unary `not`, whose operand may hold comparisons.
    pub(super) const NOT: u8 = 4;
    /// The comparisons, which chain.
    pub(super) const COMPARE: u8 = 5;
    /// `|`.
    pub(super) const BIT_OR: u8 = 6;
    /// `^`.
    pub(super) const BIT_XOR: u8 = 7;
    /// `&`.
    pub(super) const BIT_AND: u8 = 8;
    /// `<<` and `>>`.
    pub(super) const SHIFT: u8 = 9;
    /// `+` and `-`.
    pub(super) const SUM: u8 = 10;
    /// `*`, `/`, `//`, and `%`.
    pub(super) const TERM: u8 = 11;
    /// Unary `-`, `+`, `~`, and `#`, and the right operand of `**`.
    pub(super) const UNARY: u8 = 12;
    /// `**`.
    pub(super) const POWER: u8 = 13;
}

/// What an `if` right after an expression may start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IfAfter {
    /// Only a conditional expression, because the statement can't end after the expression.
    Conditional,
    /// A conditional expression, or an `if` statement after the statement that the expression
    /// ends, as in `x = f if c then g() end`. The token after the condition decides: `else`
    /// makes a conditional expression.
    ConditionalOrStatement,
}

impl Parser<'_> {
    /// Reads an expression, and returns its node, or `None` after an error that leaves none.
    ///
    /// Most nesting passes through it, so it is inlined even in a debug build, where a frame of
    /// its own would take stack on every level.
    #[inline(always)]
    pub(super) fn expr(&mut self) -> Option<Done> {
        self.expr_before(IfAfter::Conditional)
    }

    /// Reads an expression, after which an `if` may start what `if_after` says.
    ///
    /// Most nesting passes through it, so it is inlined even in a debug build, where a frame of
    /// its own would take stack on every level.
    #[inline(always)]
    pub(super) fn expr_before(&mut self, if_after: IfAfter) -> Option<Done> {
        let value = self.sub_expr(level::NONE)?;
        Some(self.conditional(value, if_after))
    }

    /// Reads expressions with a `,` between each two, in an expression list.
    ///
    /// Most nesting passes through it, so it is inlined even in a debug build, where a frame of
    /// its own would take stack on every level.
    #[inline(always)]
    pub(super) fn expr_list(&mut self) {
        self.expr_list_before(IfAfter::Conditional);
    }

    /// Reads expressions with a `,` between each two, in an expression list, after each of
    /// which an `if` may start what `if_after` says. It ends at an `if` statement.
    ///
    /// Nested calls put this frame on the stack once for each level, so it reads each expression
    /// in one place: a debug build gives each inlined call of [`Parser::expr_before`] slots of
    /// its own in the frame.
    pub(super) fn expr_list_before(&mut self, if_after: IfAfter) {
        let list = self.start();
        loop {
            self.expr_before(if_after);
            if self.pending_if.is_some() || !self.eat(T::Comma) {
                break;
            }
        }
        self.complete(list, N::ExprList);
    }

    /// Reads a conditional expression whose first value, `value`, the parser has read, if an
    /// `if` follows it, and returns its node, or `value` itself.
    ///
    /// When the token after the condition isn't `else` and `if_after` allows it, the `if` and
    /// the condition start an `if` statement instead, so their events move to
    /// [`Parser::pending_if`] and `value` ends the expression.
    ///
    /// The condition may hold another conditional expression in parentheses, so this function's
    /// frame is on the stack once for each such level. What it does after the condition is in
    /// functions of their own, so that their locals don't make that frame larger.
    pub(super) fn conditional(&mut self, value: Done, if_after: IfAfter) -> Done {
        if !self.at(T::If) {
            return value;
        }
        let mark = self.events.len();
        let line = self.line();
        self.bump();
        let condition = self.sub_expr(level::NONE);
        // The real token decides, so that after an error in the condition, an `else` at the stop
        // still makes the expression conditional, and its `expect` ends the unwinding.
        if self.token().kind != T::Else && if_after == IfAfter::ConditionalOrStatement {
            self.defer_if(mark, line, condition);
            return value;
        }
        self.else_value(value, if_after)
    }

    /// Moves the events from `mark` on, an `if` that ends on `line` and its condition, whose node
    /// is `condition`, to [`Parser::pending_if`], for the `if` statement they start.
    fn defer_if(&mut self, mark: usize, line: u32, condition: Option<Done>) {
        // The events from `mark` on move to a list of their own, exactly as long.
        let mark = mark.min(self.events.len());
        if !self
            .meter
            .charge(charge_of::<Raw>(self.events.len() - mark))
        {
            self.stop();
            return;
        }
        let events = self.events.split_off(mark);
        self.pending_if = Some(PendingIf {
            events,
            line,
            condition,
        });
    }

    /// Reads the `else` of a conditional expression whose first value, `value`, and condition the
    /// parser has read, and the value after it, after which an `if` may start what `if_after`
    /// says, and returns the expression's node.
    fn else_value(&mut self, value: Done, if_after: IfAfter) -> Done {
        let node = self.precede(value);
        self.expect(T::Else);
        // The value after `else` may be another conditional expression, read by a call of its
        // own, so it is a level of nesting that no `sub_expr` counts. The value before `if` was
        // read one level deeper than this, so this level fits, and the value's own `sub_expr`
        // stops a chain that goes too deep.
        self.depth = self.depth.saturating_add(1);
        self.expr_before(if_after);
        self.leave(1);
        self.complete(node, N::ConditionalExpr)
    }

    /// Reads an operand and the binary operators after it that bind more tightly than `limit`,
    /// as PUC-Rio's `subexpr` does: a unary operator and its operand, or a simple expression,
    /// then each binary operator above `limit` and its right operand.
    ///
    /// Each call is one level of nesting, as each call of PUC-Rio's `subexpr` is.
    ///
    /// It is one function, not a counting one around a reading one, because the parser calls it
    /// once for each level of most nesting, and each frame it saves is stack that a deep source
    /// doesn't use.
    fn sub_expr(&mut self, limit: u8) -> Option<Done> {
        if !self.enter() {
            return None;
        }
        let operand = match self.current() {
            // `not` binds more loosely than a comparison, so it may start only an operand of
            // `and`, `or`, or `not`, not one of a comparison or of a tighter operator.
            T::Not if limit <= level::NOT => Some(self.unary(level::NOT)),
            T::Minus | T::Plus | T::Tilde | T::Hash => Some(self.unary(level::UNARY)),
            _ => self.simple_expr(),
        };
        let Some(operand) = operand else {
            self.leave(1);
            return None;
        };
        let done = self.binary_rest(operand, limit);
        self.leave(1);
        Some(done)
    }

    /// Reads a unary operator and its operand, whose operators must bind more tightly than
    /// `operand_limit`, and returns the node of both.
    fn unary(&mut self, operand_limit: u8) -> Done {
        let unary = self.start();
        self.bump();
        self.sub_expr(operand_limit);
        self.complete(unary, N::UnaryExpr)
    }

    /// Reads each binary operator that binds more tightly than `limit` after `left`, an operand
    /// already read, with its right operand, and returns the node of the whole. A comparison
    /// takes every comparison after it into one chain. Then, after the last operand, it reports
    /// Lua's `..`, `~=`, and binary `~`.
    fn binary_rest(&mut self, mut left: Done, limit: u8) -> Done {
        while let Some(level) = self.binary_level().filter(|&level| level > limit) {
            if level == level::COMPARE {
                left = self.comparison(left);
                continue;
            }
            let binary = self.precede(left);
            self.bump();
            // `**` groups from right to left, and its right operand may start with a unary
            // operator, so `2 ** -1` is `2 ** (-1)`.
            let right_limit = if level == level::POWER {
                level::UNARY
            } else {
                level
            };
            self.sub_expr(right_limit);
            left = self.complete(binary, N::BinaryExpr);
        }
        let lua_operator = match self.current() {
            T::DotDot => Some(ParseErrorKind::LuaConcatenation),
            T::TildeEqual => Some(ParseErrorKind::LuaNotEqual),
            T::Tilde => Some(ParseErrorKind::LuaBitwiseXor),
            _ => None,
        };
        if let Some(kind) = lua_operator {
            self.error_without_near(kind);
        }
        left
    }

    /// Returns the level of the binary operator at the current token, if one starts there.
    fn binary_level(&self) -> Option<u8> {
        let level = match self.current() {
            T::Or => level::OR,
            T::And => level::AND,
            T::Less
            | T::LessEqual
            | T::Greater
            | T::GreaterEqual
            | T::EqualEqual
            | T::BangEqual
            | T::In
            | T::Is => level::COMPARE,
            T::Not if self.next_kind() == T::In => level::COMPARE,
            T::Pipe => level::BIT_OR,
            T::Caret => level::BIT_XOR,
            T::Ampersand => level::BIT_AND,
            T::LessLess | T::GreaterGreater => level::SHIFT,
            T::Plus | T::Minus => level::SUM,
            T::Star | T::Slash | T::SlashSlash | T::Percent => level::TERM,
            T::StarStar => level::POWER,
            _ => return None,
        };
        Some(level)
    }

    /// Reads a chain of comparisons after `first`, its first operand: each comparison operator,
    /// `not in` and `is not` included, with its right operand.
    fn comparison(&mut self, first: Done) -> Done {
        let compare = self.precede(first);
        while self.binary_level() == Some(level::COMPARE) {
            let first_token = self.current();
            self.bump();
            match first_token {
                // `binary_level` takes `not` only before `in`.
                T::Not => self.bump(),
                T::Is => {
                    self.eat(T::Not);
                }
                _ => {}
            }
            self.sub_expr(level::COMPARE);
        }
        self.complete(compare, N::CompareExpr)
    }

    /// Reads an operand that no unary operator starts: a literal, `...`, an f-string, a function
    /// expression, a table constructor, a list, an expression that starts with a name or `(`, or
    /// a token the lexer couldn't read.
    ///
    /// Most nesting passes through this function, so each kind of operand is read by a function
    /// of its own, whose locals don't make this frame larger. A name or a `(`, and the suffixes
    /// after it, are read here, as [`Parser::suffixed_expr_or_skip`] reads them, so that nested
    /// parentheses and calls don't put that function's frame on the stack too.
    fn simple_expr(&mut self) -> Option<Done> {
        let prefix = match self.current() {
            T::Nil | T::True | T::False | T::Integer | T::Float | T::String => {
                return Some(self.token_node(N::LiteralExpr));
            }
            T::DotDotDot => return Some(self.vararg_expr()),
            // A token the lexer couldn't read, such as a malformed number or a string with a bad
            // escape, stands where it is as an operand, in an error node. The lexer has reported
            // it, so the parser reports nothing and goes on.
            T::Error => return Some(self.token_node(N::Error)),
            T::FStringStart => return Some(self.fstring()),
            T::Function => return Some(self.function_expr()),
            T::LeftBrace => return Some(self.table()),
            T::LeftBracket => return Some(self.list()),
            T::Name => self.token_node(N::NameExpr),
            T::LeftParen => self.paren_expr(),
            _ => {
                self.unexpected_symbol(Skip::ToStop);
                return None;
            }
        };
        Some(self.suffixes(prefix))
    }

    /// Reads the current token as a node of `kind` of its own, such as a literal.
    fn token_node(&mut self, kind: NodeKind) -> Done {
        let node = self.start();
        self.bump();
        self.complete(node, kind)
    }

    /// Reads `...`, which only a vararg function may hold.
    fn vararg_expr(&mut self) -> Done {
        if !self.function().vararg {
            self.report(ParseErrorKind::VarargOutsideVarargFunction);
        }
        self.token_node(N::VarargExpr)
    }

    /// Reads a function expression: `function` and the function's body.
    fn function_expr(&mut self) -> Done {
        let line = self.line();
        let function = self.start();
        self.bump();
        self.func_body(line);
        self.complete(function, N::FunctionExpr)
    }

    /// Reads a name or a parenthesized expression, then each field, index, call, and method call
    /// after it. Each of those holds the expression before it, so its node starts before that
    /// expression's. A tuple takes none of them, because it isn't a prefix expression.
    pub(super) fn suffixed_expr(&mut self) -> Option<Done> {
        self.suffixed_expr_or_skip(Skip::ToStop)
    }

    /// Reads what [`Parser::suffixed_expr`] reads: a name, or what starts with `(`, and the
    /// suffixes after it. After any other token, which is an `unexpected symbol`, recovery skips
    /// as `skip` says.
    pub(super) fn suffixed_expr_or_skip(&mut self, skip: Skip) -> Option<Done> {
        let done = match self.current() {
            T::Name => self.token_node(N::NameExpr),
            T::LeftParen => self.paren_expr(),
            _ => {
                self.unexpected_symbol(skip);
                return None;
            }
        };
        Some(self.suffixes(done))
    }

    /// Reads each field, index, call, and method call after `done`, a name or a parenthesized
    /// expression, and returns the node of the whole. A function of its own, so that its locals
    /// don't make the frame of [`Parser::simple_expr`] larger, which most nesting puts on the
    /// stack once for each level.
    ///
    /// Nested calls and indexes put this frame on the stack once for each level too, so it finds
    /// the suffix's kind first and reads each kind with the same few locals, and an index's
    /// expression is read by a function of its own.
    fn suffixes(&mut self, mut done: Done) -> Done {
        if done.kind == N::TupleExpr {
            return done;
        }
        loop {
            let kind = match self.current() {
                T::Dot => N::FieldExpr,
                T::LeftBracket => N::IndexExpr,
                T::Colon => N::MethodCallExpr,
                T::LeftParen | T::String | T::LeftBrace => N::CallExpr,
                _ => return done,
            };
            let suffix = self.precede(done);
            if kind == N::IndexExpr {
                self.index();
            } else if kind != N::CallExpr {
                // A field's or a method call's `.` or `:`, and its name.
                self.bump();
                self.expect(T::Name);
            }
            if kind == N::CallExpr || kind == N::MethodCallExpr {
                self.args();
            }
            done = self.complete(suffix, kind);
        }
    }

    /// Reports the current token as an `unexpected symbol`, and recovers as `skip` says.
    fn unexpected_symbol(&mut self, skip: Skip) {
        let near = self.near(self.token());
        self.error_with(ParseErrorKind::UnexpectedSymbol, near, skip);
    }

    /// Reads an index's `[`, its expression, and `]`.
    fn index(&mut self) {
        self.bump();
        let outer = std::mem::replace(&mut self.in_brackets, true);
        self.expr();
        self.in_brackets = outer;
        self.expect(T::RightBracket);
    }

    /// Reads what starts with `(`: a parenthesized expression, `(`, an expression, and `)`, or a
    /// tuple, which a `,` after the first expression or a `)` right after the `(` makes.
    ///
    /// Nested parentheses put this frame on the stack once for each level, so it sets and restores
    /// [`Parser::in_brackets`] itself, as each reader of elements between brackets does, rather
    /// than through a closure, whose frames would each take more stack for every level.
    fn paren_expr(&mut self) -> Done {
        let line = self.line();
        let paren = self.start();
        self.bump();
        let kind = if self.at(T::RightParen) {
            N::TupleExpr
        } else {
            let outer = std::mem::replace(&mut self.in_brackets, true);
            self.expr();
            let kind = if self.at(T::Comma) {
                self.more_elements(T::RightParen);
                N::TupleExpr
            } else {
                N::ParenExpr
            };
            self.in_brackets = outer;
            kind
        };
        self.expect_closing(T::RightParen, T::LeftParen, line);
        self.complete(paren, kind)
    }

    /// Reads the elements of a list or a tuple after its first: each `,` and the element after
    /// it, up to a `,` before `close`, which ends the elements.
    fn more_elements(&mut self, close: TokenKind) {
        while self.eat(T::Comma) {
            if self.at(close) {
                return;
            }
            self.expr();
        }
    }

    /// Reads a list literal: `[`, its elements, and `]`.
    fn list(&mut self) -> Done {
        let line = self.line();
        let list = self.start();
        self.bump();
        if !self.at(T::RightBracket) {
            let outer = std::mem::replace(&mut self.in_brackets, true);
            self.expr();
            self.more_elements(T::RightBracket);
            self.in_brackets = outer;
        }
        self.expect_closing(T::RightBracket, T::LeftBracket, line);
        self.complete(list, N::ListExpr)
    }

    /// Reads a table constructor: `{`, its fields with a `,` or `;` after each, and `}`, as
    /// PUC-Rio's `constructor` does.
    fn table(&mut self) -> Done {
        let line = self.line();
        let table = self.start();
        self.bump();
        let outer = std::mem::replace(&mut self.in_brackets, true);
        while !self.at(T::RightBrace) {
            self.field();
            if !self.eat(T::Comma) && !self.eat(T::Semicolon) {
                break;
            }
        }
        self.in_brackets = outer;
        self.expect_closing(T::RightBrace, T::LeftBrace, line);
        self.complete(table, N::TableExpr)
    }

    /// Reads a field of a table constructor: a name, `=`, and a value; a key in brackets, `=`,
    /// and a value; or a value alone, as PUC-Rio's `field` tells them apart.
    fn field(&mut self) {
        let field = self.start();
        match self.current() {
            T::Name if self.next_kind() == T::Equal => {
                self.bump();
                self.bump();
                self.expr();
                self.complete(field, N::NamedField);
            }
            T::LeftBracket => self.bracket_field(field),
            _ => {
                self.expr();
                self.complete(field, N::PositionalField);
            }
        }
    }

    /// Reads a field that starts with `[`: a key in brackets when one expression, `]`, and `=`
    /// follow, and otherwise a value that starts with a list, such as `[1, 2]` or `[1] + xs`.
    fn bracket_field(&mut self, field: Marker) {
        let line = self.line();
        let list = self.start();
        self.bump();
        if !self.at(T::RightBracket) {
            self.expr();
            if self.at(T::Comma) {
                self.more_elements(T::RightBracket);
                self.expect_closing(T::RightBracket, T::LeftBracket, line);
                let list = self.complete(list, N::ListExpr);
                self.positional_from(field, list);
                return;
            }
            // A key's `]` is PUC-Rio's, which never names the `[` it closes.
            if !self.eat(T::RightBracket) {
                self.error(ParseErrorKind::Expected(T::RightBracket));
                self.abandon(list);
                self.complete(field, N::IndexField);
                return;
            }
            if self.at(T::Equal) {
                self.abandon(list);
                self.bump();
                self.expr();
                self.complete(field, N::IndexField);
                return;
            }
        } else {
            self.bump();
        }
        let list = self.complete(list, N::ListExpr);
        self.positional_from(field, list);
    }

    /// Reads the rest of a positional field whose value starts with `first`, a list already
    /// read: the operators after it, and a conditional expression.
    fn positional_from(&mut self, field: Marker, first: Done) {
        let value = self.binary_rest(first, level::NONE);
        self.conditional(value, IfAfter::Conditional);
        self.complete(field, N::PositionalField);
    }

    /// Reads an f-string: its start, its text and fields, and its end.
    fn fstring(&mut self) -> Done {
        let fstring = self.start();
        self.bump();
        self.fstring_parts();
        self.expect(T::FStringEnd);
        self.complete(fstring, N::FStringExpr)
    }

    /// Reads the text and the fields of an f-string or of a format spec, up to what ends them. A
    /// stretch of text with a lexical error, which the lexer made an error token, is text too.
    fn fstring_parts(&mut self) {
        loop {
            match self.current() {
                T::FStringText | T::Error => self.bump(),
                T::FStringFieldStart => self.fstring_field(),
                _ => return,
            }
        }
    }

    /// Reads a field of an f-string: `{`, an expression, `=` if wanted, a conversion if there is
    /// one, a format spec if there is one, and `}`.
    fn fstring_field(&mut self) {
        let field = self.start();
        self.bump();
        let outer = std::mem::replace(&mut self.in_brackets, true);
        self.expr();
        self.in_brackets = outer;
        self.eat(T::Equal);
        self.eat(T::FStringConversion);
        if self.at(T::FStringSpec) {
            let spec = self.start();
            self.bump();
            self.fstring_parts();
            self.complete(spec, N::FormatSpec);
        }
        self.expect(T::FStringFieldEnd);
        self.complete(field, N::FStringField);
    }

    /// Reads a call's arguments: `(`, the expressions, and `)`; one string; or one table
    /// constructor, as PUC-Rio's `funcargs` does.
    ///
    /// It is inlined into [`Parser::suffixes`], its one caller, even in a debug build, so that
    /// nested calls don't put a frame of its own on the stack for each level. The arguments that
    /// aren't in parentheses are read by a function of their own, whose locals don't make that
    /// frame larger.
    #[inline(always)]
    fn args(&mut self) {
        if !self.at(T::LeftParen) {
            self.arg_without_parens();
            return;
        }
        let line = self.line();
        let args = self.start();
        self.bump();
        if !self.at(T::RightParen) {
            let outer = std::mem::replace(&mut self.in_brackets, true);
            self.expr_list();
            self.in_brackets = outer;
        }
        self.expect_closing(T::RightParen, T::LeftParen, line);
        self.complete(args, N::Args);
    }

    /// Reads a call's argument that isn't in parentheses: one string, or one table constructor.
    fn arg_without_parens(&mut self) {
        match self.current() {
            T::String => {
                let args = self.start();
                self.bump();
                self.complete(args, N::Args);
            }
            T::LeftBrace => {
                let args = self.start();
                self.table();
                self.complete(args, N::Args);
            }
            _ => self.error(ParseErrorKind::FunctionArgumentsExpected),
        }
    }
}
