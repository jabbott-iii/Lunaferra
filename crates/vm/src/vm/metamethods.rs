//! Metamethods in the interpreter: how an instruction calls one, and how its result finishes the
//! instruction. It is a module of its own because every kind of instruction that reads a metatable
//! shares this machinery: indexing, assignment, calls, the operators, the tests, and closing
//! `<close>` variables.
//!
//! A metamethod that is a Lua function runs in a frame of its own, as any Lua call does, so a
//! metamethod that calls another uses no native stack. The frame's [`Finish`] says what its return
//! does with its result, as PUC-Rio Lua 5.5.1's `luaV_finishOp` finishes an instruction after a
//! metamethod yields. A native metamethod runs at once, and its result finishes the instruction the
//! same way. Each metamethod counts as a nested call until it returns, and more than 200 nested
//! calls raise `C stack overflow`, as PUC-Rio's `LUAI_MAXCCALLS` does.

use std::iter;

use super::interpreter::slot;
use super::operators::branch;
use super::{CLOSE_CHARGE, Frame, Kind, Vm};
use crate::meta::Event;
use crate::meter;
use crate::stack::MAX_SLOTS;
use crate::{Arenas, Error, Handle, Value};

/// The most `__index` or `__newindex` metamethods that aren't functions an access goes through:
/// PUC-Rio Lua 5.5.1's `MAXTAGLOOP`.
const MAX_TAG_LOOP: usize = 2000;

/// The most `__call` metamethods that a call goes through before it reaches a function: PUC-Rio
/// Lua 5.5.1's `MAX_CCMT`, as §8.1 of the Lua 5.5 manual says.
const MAX_CALL_CHAIN: usize = 15;

/// The most metamethods and finalizers that may wait for their calls to return at once: PUC-Rio
/// Lua 5.5.1's `LUAI_MAXCCALLS`.
pub(super) const MAX_NESTED: usize = 200;

/// What a metamethod's return does to finish the instruction that called it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Finish {
    /// Puts the first result in a register: for `__index`, `__len`, and the operators.
    Store(u8),
    /// Keeps no result: for `__newindex` and `__close`.
    Discard,
    /// Goes on as `Then` says with the first result's truth, which a `__bool` of the result may
    /// decide in turn: for `__eq`, `__lt`, `__le`, and `__contains`.
    Truth(Then),
    /// Goes on as `Then` says with the first result, which must be a boolean: for `__bool`.
    Bool(Then),
}

/// What an instruction that tests truth does with the truth it finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Then {
    /// Skips the next instruction, a jump, unless the truth is this: a test or a comparison.
    Branch(bool),
    /// Puts `not` of the truth in a register: `NOT`.
    Not(u8),
    /// `TESTSET`: copies register `src` to register `dst` when the truth is `jump_if`, and skips
    /// the next instruction otherwise.
    TestSet { dst: u8, src: u8, jump_if: bool },
    /// Gives the truth to the comparison of collections that waits for it, and runs the
    /// instruction that compares again, to go on with the comparison (ADR-0050).
    Element,
}

/// A function a call reaches, once the `__call` metamethods of the values in its way have been put
/// in their place.
#[derive(Clone, Copy, Debug)]
pub(super) enum Callee {
    /// A Lua closure.
    Lua(Handle),
    /// A native function.
    Native(Handle),
}

/// What one step of an access through `__index` or `__newindex` found.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// The access is done: an index found this value, or an assignment stores into the table
    /// whose value this is.
    Done(Value),
    /// The metamethod is a function, which the access calls.
    Call(Value),
    /// The metamethod is another value, which the access goes on to.
    Next(Value),
}

/// Returns what an access does with the metamethod `handler`: calls it when it is a function, and
/// goes on to it otherwise; `None` for `nil`, which is no metamethod.
const fn classify(handler: Value) -> Option<Step> {
    match handler {
        Value::Nil => None,
        Value::Function(_) | Value::Native(_) => Some(Step::Call(handler)),
        other => Some(Step::Next(other)),
    }
}

/// Returns whether `value` is a number, which an arithmetic operator takes without a metamethod.
pub(super) const fn is_number(value: Value) -> bool {
    matches!(value, Value::Integer(_) | Value::Float(_))
}

impl Vm {
    /// Calls the metamethod `function` with `arguments`, from slot `at`, for the instruction the
    /// running frame `frame` runs, and finishes the instruction as `finish` says: at once for a
    /// native function, and when it returns for a Lua function, whose frame becomes the running
    /// one. The values from `at` on are no longer needed, so the call takes their place.
    pub(super) fn call_meta(
        &mut self,
        frame: &mut Frame,
        function: Value,
        arguments: &[Value],
        at: usize,
        finish: Finish,
    ) -> Result<(), Error> {
        if self.nested >= MAX_NESTED {
            return Err(Error::CStackOverflow);
        }
        self.stack
            .truncate(at, &mut self.heap)
            .and_then(|()| {
                iter::once(&function)
                    .chain(arguments)
                    .try_for_each(|&value| {
                        self.heap
                            .increment(value)
                            .and_then(|()| self.stack.push(value, &mut self.heap))
                    })
            })
            .and_then(|()| {
                self.nested += 1;
                self.invoke(frame, at, arguments.len(), Kind::Meta(finish))
            })
            .and_then(|flow| self.proceed(frame, flow))
            .map(drop)
    }

    /// Finishes the instruction that the running frame `frame` ran when it called a metamethod,
    /// whose result, if it kept one, is in slot `at`, as `finish` says.
    pub(super) fn finish(
        &mut self,
        frame: &mut Frame,
        at: usize,
        finish: Finish,
    ) -> Result<(), Error> {
        let result = self.stack.take(at);
        self.stack
            .truncate(at, &mut self.heap)
            .and_then(|()| {
                self.heap
                    .with_room(|heap| self.stack.ensure(frame.extent, &mut heap.meter))
            })
            .and_then(|()| match finish {
                Finish::Store(dst) => self.copy_to(slot(frame, dst), result),
                Finish::Discard => Ok(()),
                Finish::Truth(then) => self.truth_then(frame, result, then),
                Finish::Bool(then) => match result {
                    Value::Boolean(truth) => self.then(frame, truth, then),
                    other => Err(Error::BoolNotBoolean(other.type_name())),
                },
            })
            .and(self.heap.release(result))
    }

    /// Goes on as `then` says with the truth of `value`, or calls `value`'s `__bool` metamethod to
    /// decide it.
    pub(super) fn truth_then(
        &mut self,
        frame: &mut Frame,
        value: Value,
        then: Then,
    ) -> Result<(), Error> {
        self.heap.decide(value).and_then(|decided| match decided {
            Ok(truth) => self.then(frame, truth, then),
            Err(handler) => {
                let at = self.stack.len();
                self.call_meta(frame, handler, &[value], at, Finish::Bool(then))
            }
        })
    }

    /// Goes on as `then` says with `truth`.
    fn then(&mut self, frame: &mut Frame, truth: bool, then: Then) -> Result<(), Error> {
        match then {
            Then::Branch(jump_if) => {
                branch(frame, truth, jump_if);
                Ok(())
            }
            Then::Not(dst) => self.put(slot(frame, dst), Value::Boolean(!truth)),
            Then::TestSet { dst, src, jump_if } => {
                if truth == jump_if {
                    self.copy_to(slot(frame, dst), self.register(frame, src))
                } else {
                    branch(frame, truth, jump_if);
                    Ok(())
                }
            }
            Then::Element => self.decide_element(frame, truth),
        }
    }

    /// Returns the metamethod for `event` of `a`, or of `b` when `a` has none, without a counted
    /// reference of its own: `nil` when neither has one.
    pub(super) fn binary_handler(
        &mut self,
        a: Value,
        b: Value,
        event: Event,
    ) -> Result<Value, Error> {
        self.heap.metamethod(a, event).and_then(|handler| {
            // A unary operator passes its operand twice, which has one metatable to look in.
            if handler == Value::Nil && a != b {
                self.heap.metamethod(b, event)
            } else {
                Ok(handler)
            }
        })
    }

    /// Runs `a op b` for an operator whose metamethod is `event`: `plain` gives the result when
    /// both operands take the operator without one, and otherwise the metamethod of `a` or `b` is
    /// called; when neither has one, `plain` gives the operator's error.
    pub(super) fn binary(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        operands: (Value, Value),
        event: Event,
        needs_metamethod: bool,
        plain: impl FnOnce(&mut Self, Value, Value) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        let (a, b) = operands;
        let handler = if needs_metamethod {
            self.binary_handler(a, b, event)
        } else {
            Ok(Value::Nil)
        };
        handler.and_then(|handler| {
            if handler == Value::Nil {
                plain(self, a, b).and_then(|value| self.put(slot(frame, dst), value))
            } else {
                let at = self.stack.len();
                self.call_meta(frame, handler, &[a, b], at, Finish::Store(dst))
            }
        })
    }

    /// Returns whether `a op b` for an arithmetic operator needs a metamethod: two numbers take
    /// every arithmetic operator without one, and two strings take `+`, which joins them, when
    /// `join` is set.
    pub(super) fn needs_arithmetic_metamethod(join: bool, a: Value, b: Value) -> bool {
        !(is_number(a) && is_number(b)
            || join && matches!((a, b), (Value::String(_), Value::String(_))))
    }

    /// Runs a unary operator whose metamethod is `event` on register `src`: `takes` says whether
    /// the value takes it without one, as `operator` gives it. A metamethod gets the value twice,
    /// as PUC-Rio passes it.
    pub(super) fn unary_meta(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        src: u8,
        event: Event,
        takes: fn(Value) -> bool,
        operator: fn(Value) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        let value = self.register(frame, src);
        self.binary(
            frame,
            dst,
            (value, value),
            event,
            !takes(value),
            |_, value, _| operator(value),
        )
    }

    /// Puts `object[key]` in register `dst`, through `__index` metamethods: a table's own value
    /// when it has one, and otherwise its metatable's `__index`, which is called when it is a
    /// function and indexed in turn when it is any other value, as PUC-Rio's `luaV_finishget`
    /// does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotIndexable`] for a value along the way that isn't a table and has no
    /// `__index`, [`Error::IndexChain`] after 2,000 `__index` values that aren't functions, and, for
    /// a list or a tuple indexed by a number, [`Error::IndexOutOfRange`] or
    /// [`Error::NoIntegerRepresentation`].
    pub(super) fn get_into(
        &mut self,
        frame: &mut Frame,
        dst: u8,
        object: Value,
        key: Value,
    ) -> Result<(), Error> {
        let mut object = object;
        for step in 0..MAX_TAG_LOOP {
            match self.index_step(object, key) {
                Ok(Step::Done(value)) => return self.copy_to(slot(frame, dst), value),
                Ok(Step::Call(handler)) => {
                    let at = self.stack.len();
                    return self.call_meta(frame, handler, &[object, key], at, Finish::Store(dst));
                }
                Ok(Step::Next(next)) => object = next,
                Err(error) => {
                    self.operand_fault = step == 0;
                    return Err(error);
                }
            }
        }
        Err(Error::IndexChain)
    }

    /// Returns `object[key]`, as a counted reference that the caller owns, through `__index`
    /// metamethods, as [`Vm::get_into`] finds it, for a native function that the running frame
    /// `caller` called: an `__index` function is called by a plain call, and its first result kept.
    pub(super) fn index_plain(
        &mut self,
        caller: &Frame,
        object: Value,
        key: Value,
    ) -> Result<Value, Error> {
        let mut object = object;
        for _ in 0..MAX_TAG_LOOP {
            match self.index_step(object, key)? {
                Step::Done(value) => return self.heap.increment(value).map(|()| value),
                Step::Call(handler) => {
                    return self
                        .plain_call(caller, handler, &[object, key])
                        .and_then(|results| self.keep_first(results));
                }
                Step::Next(next) => object = next,
            }
        }
        Err(Error::IndexChain)
    }

    /// Returns the truth of `value`, as [`Vm::truth_then`] finds it, for a native function that
    /// the running frame `caller` called: a table's `__bool` is called by a plain call, and its
    /// first result must be a boolean.
    pub(super) fn truth_plain(&mut self, caller: &Frame, value: Value) -> Result<bool, Error> {
        self.heap.decide(value).and_then(|decided| match decided {
            Ok(truth) => Ok(truth),
            Err(handler) => self
                .plain_call(caller, handler, &[value])
                .and_then(|results| self.keep_first(results))
                .and_then(|result| {
                    let truth = match result {
                        Value::Boolean(truth) => Ok(truth),
                        other => Err(Error::BoolNotBoolean(other.type_name())),
                    };
                    self.heap.release(result).and(truth)
                }),
        })
    }

    /// Sets `object[key]` to `value`, through `__newindex` metamethods, as [`Vm::set_into`] does,
    /// for a native function that the running frame `caller` called: a `__newindex` function is
    /// called by a plain call, and its results dropped.
    pub(super) fn set_plain(
        &mut self,
        caller: &Frame,
        object: Value,
        key: Value,
        value: Value,
    ) -> Result<(), Error> {
        let mut object = object;
        for _ in 0..MAX_TAG_LOOP {
            match self.new_index_step(object, key)? {
                Step::Done(Value::Table(table)) => return self.heap.table_set(table, key, value),
                Step::Done(Value::List(list)) => return self.heap.list_store(list, key, value),
                Step::Call(handler) => {
                    return self
                        .plain_call(caller, handler, &[object, key, value])
                        .and_then(|results| self.keep_first(results))
                        .and_then(|first| self.heap.release(first));
                }
                // As in `set_into`, a step that finds a table or a list to store into is an arm
                // above, so `Done` here never happens; it shares the arm that goes on.
                Step::Done(next) | Step::Next(next) => object = next,
            }
        }
        Err(Error::NewIndexChain)
    }

    /// Returns `#value`, as a counted reference that the caller owns, as PUC-Rio Lua 5.5.1's
    /// `lua_len` finds it, for a native function that the running frame `caller` called: the first
    /// result of the value's `__len`, called by a plain call with the value twice, as the `LEN`
    /// instruction calls it, or without one, what [`Vm::raw_length`] gives. A string, a list, a
    /// tuple, or a set never calls `__len`.
    pub(super) fn length_plain(&mut self, caller: &Frame, value: Value) -> Result<Value, Error> {
        let handler = match value {
            Value::String(_) | Value::List(_) | Value::Tuple(_) | Value::Set(_) => Ok(Value::Nil),
            _ => self.heap.metamethod(value, Event::Len),
        }?;
        if handler == Value::Nil {
            self.raw_length(value)
        } else {
            self.plain_call(caller, handler, &[value, value])
                .and_then(|results| self.keep_first(results))
        }
    }

    /// Returns what indexing `object` with `key` does next. A list or a tuple indexed by a number
    /// gives its element, and by any other key goes to its type's `__index`, as a string does.
    fn index_step(&mut self, object: Value, key: Value) -> Result<Step, Error> {
        match object {
            Value::List(handle) | Value::Tuple(handle) if is_number(key) => self
                .heap
                .element(handle, object.type_name(), key)
                .map(Step::Done),
            Value::Table(table) => self.heap.peek(table, key).and_then(|value| {
                if value == Value::Nil {
                    self.heap
                        .metamethod(object, Event::Index)
                        .map(|handler| classify(handler).unwrap_or(Step::Done(Value::Nil)))
                } else {
                    Ok(Step::Done(value))
                }
            }),
            other => self
                .heap
                .metamethod(other, Event::Index)
                .and_then(|handler| {
                    classify(handler).ok_or(Error::NotIndexable(other.type_name()))
                }),
        }
    }

    /// Sets `object[key]` to `value`, through `__newindex` metamethods: in a table that has the key,
    /// or has no `__newindex`, the table's own entry, and otherwise its metatable's `__newindex`,
    /// which is called when it is a function and assigned to in turn when it is any other value,
    /// as PUC-Rio's `luaV_finishset` does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotIndexable`] for a value along the way that isn't a table and has no
    /// `__newindex`, a tuple or a set among them, [`Error::NewIndexChain`] after 2,000 `__newindex`
    /// values that aren't functions, the errors of [`Heap::table_set`](crate::Heap::table_set), and,
    /// for a list indexed by a number, [`Error::IndexOutOfRange`] or
    /// [`Error::NoIntegerRepresentation`].
    pub(super) fn set_into(
        &mut self,
        frame: &mut Frame,
        object: Value,
        key: Value,
        value: Value,
    ) -> Result<(), Error> {
        let mut object = object;
        for step in 0..MAX_TAG_LOOP {
            match self.new_index_step(object, key) {
                Ok(Step::Done(Value::Table(table))) => {
                    return self.heap.table_set(table, key, value);
                }
                Ok(Step::Done(Value::List(list))) => {
                    return self.heap.list_store(list, key, value);
                }
                Ok(Step::Call(handler)) => {
                    let at = self.stack.len();
                    return self.call_meta(
                        frame,
                        handler,
                        &[object, key, value],
                        at,
                        Finish::Discard,
                    );
                }
                // A step that finds a table or a list to store into is an arm above, so `Done` here
                // never happens; it shares the arm that goes on, which has no branch of its own.
                Ok(Step::Done(next) | Step::Next(next)) => object = next,
                Err(error) => {
                    self.operand_fault = step == 0;
                    return Err(error);
                }
            }
        }
        Err(Error::NewIndexChain)
    }

    /// Returns what assigning to `object[key]` does next: [`Step::Done`] with the table to store
    /// into, or with a list indexed by a number. A tuple, which never changes, and a list indexed by
    /// any other key go to their type's `__newindex`, as a string does.
    fn new_index_step(&mut self, object: Value, key: Value) -> Result<Step, Error> {
        match object {
            Value::List(_) if is_number(key) => Ok(Step::Done(object)),
            Value::Table(table) => self.heap.peek(table, key).and_then(|value| {
                if value == Value::Nil {
                    self.heap
                        .metamethod(object, Event::NewIndex)
                        .map(|handler| classify(handler).unwrap_or(Step::Done(object)))
                } else {
                    Ok(Step::Done(object))
                }
            }),
            other => self
                .heap
                .metamethod(other, Event::NewIndex)
                .and_then(|handler| {
                    classify(handler).ok_or(Error::NotIndexable(other.type_name()))
                }),
        }
    }

    /// Returns the function that a call of the value in slot `func`, with the `count` arguments
    /// after it, reaches, and its number of arguments: for a value that isn't a function, its
    /// `__call` metamethod goes in its place, and the value becomes the first argument, as
    /// PUC-Rio's `tryfuncTM` does, up to 15 times.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotCallable`] for a value that isn't a function and has no `__call`, and
    /// [`Error::CallChain`] for a sixteenth `__call` along the way.
    pub(super) fn callable(&mut self, func: usize, count: usize) -> Result<(Callee, usize), Error> {
        let mut count = count;
        let mut chained = 0;
        loop {
            let object = match self.stack.get(func) {
                Value::Function(closure) => return Ok((Callee::Lua(closure), count)),
                Value::Native(native) => return Ok((Callee::Native(native), count)),
                object => object,
            };
            let step =
                self.heap
                    .metamethod(object, Event::Call)
                    .and_then(|handler| match handler {
                        Value::Nil => Err(Error::NotCallable(object.type_name())),
                        _ if chained == MAX_CALL_CHAIN => Err(Error::CallChain),
                        handler => self.shift_in(func, count, handler),
                    });
            step?;
            chained += 1;
            count += 1;
        }
    }

    /// Moves the value in slot `func` and the `count` arguments after it up one slot, and puts
    /// `handler` in slot `func`, with a counted reference of its own.
    fn shift_in(&mut self, func: usize, count: usize, handler: Value) -> Result<(), Error> {
        self.heap
            .with_room(|heap| self.stack.ensure(func + count + 2, &mut heap.meter))
            .and_then(|()| {
                (func..=func + count).rev().try_for_each(|slot| {
                    let value = self.stack.take(slot);
                    self.put(slot + 1, value)
                })
            })
            .and_then(|()| self.copy_to(func, handler))
    }

    /// Marks the value in register `register` as a `<close>` variable, for `TBC` and `TFORPREP`:
    /// `nil` and `false` need no closing, and any other value must have a `__close` metamethod.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NonClosable`] for a value with no `__close`, naming the local that holds
    /// the register at the running instruction, or `?` when none does, as PUC-Rio's
    /// `checkclosemth` does.
    pub(super) fn mark_closable(&mut self, frame: &Frame, register: usize) -> Result<(), Error> {
        let at = frame.base + register;
        match self.stack.get(at) {
            Value::Nil | Value::Boolean(false) => Ok(()),
            value => self
                .heap
                .metamethod(value, Event::Close)
                .and_then(|handler| {
                    if handler == Value::Nil {
                        Err(Error::NonClosable(self.local_name(frame, register)))
                    } else {
                        let len = self.to_close.len() + 1;
                        self.heap
                            .with_room(|heap| {
                                meter::reserve(
                                    &mut self.to_close,
                                    len,
                                    MAX_SLOTS,
                                    CLOSE_CHARGE,
                                    &mut heap.meter,
                                )
                            })
                            .map(|()| self.to_close.push(at))
                    }
                }),
        }
    }

    /// Closes the open `<close>` variable highest in the stack, if it is at slot `level` or
    /// above, by calling its `__close` metamethod with its value, as PUC-Rio Lua 5.5.1's
    /// `luaF_close` does when no error closes it. The running instruction, `CLOSE` or a return,
    /// then runs again, to close the next one, so this returns whether it called one. The call
    /// goes after the slot `keep`, so the values below it stay, such as a return's results.
    pub(super) fn close_variable(
        &mut self,
        frame: &mut Frame,
        level: usize,
        keep: usize,
    ) -> Result<bool, Error> {
        let Some(&at) = self.to_close.last().filter(|&&at| at >= level) else {
            return Ok(false);
        };
        self.to_close.pop();
        let value = self.stack.get(at);
        let pc = frame.pc;
        frame.pc = pc.saturating_sub(1);
        self.heap
            .metamethod(value, Event::Close)
            .and_then(|handler| {
                self.call_meta(frame, handler, &[value], keep.max(at + 1), Finish::Discard)
            })
            .map(|()| true)
            // An error names the instruction that ran, not the one before it. A call that fails
            // leaves `frame` as it was, or of no function, whose position nothing reads.
            .inspect_err(|_| frame.pc = pc)
    }
}
