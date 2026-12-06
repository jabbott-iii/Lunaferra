//! Comparisons of lists and tuples: `==`, `<`, `<=`, and `in`, which compare elements as `==` and
//! the orderings do, calling `__eq`, `__lt`, or `__le` for a pair of tables (ADR-0050: elements
//! compared with their metamethods). It is a module of its own because such a comparison may need
//! many metamethod calls, and the interpreter makes none by recursion in Rust: the comparison keeps
//! its progress in the state's list of levels, waits while each metamethod runs in a frame of its
//! own, and goes on when the instruction runs again after it returns, as a return runs again after
//! a `__close`.
//!
//! A comparison is a stack of levels, one for each pair of collections being compared, the outer
//! first, which goes no deeper than 200 levels. Each level asks a question of each pair of elements
//! in turn, and takes the answer: from the values themselves, from a level of its own for a pair of
//! collections, or from a metamethod.
//!
//! A native function compares too, as `table.sort` does with `<` (ADR-0062). Its comparison runs
//! the same levels, and calls each metamethod by a plain call, which returns before the comparison
//! goes on, instead of waiting for it in a frame.

use super::metamethods::{Finish, Then};
use super::{Frame, Vm};
use crate::collection::MAX_DEPTH;
use crate::meta::Event;
use crate::meter;
use crate::stack::MAX_SLOTS;
use crate::{Arenas, Error, Handle, Value};

/// The bytes each entry of the list of levels counts.
pub(super) const LEVEL_CHARGE: u64 = 56;

/// The bytes each entry of the list of waiting comparisons counts.
pub(super) const WAITING_CHARGE: u64 = 32;

/// What a level of a comparison works out about its two values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    /// Whether two lists or two tuples are equal: their lengths and each pair of elements.
    Equal,
    /// Whether one list or tuple orders before the other, or, when set, before or equal to it: the
    /// order of the first pair of elements that aren't equal, or of their lengths.
    Order(bool),
    /// Whether a list or a tuple holds an element equal to a value.
    Contains,
}

/// One level of a comparison in progress.
#[derive(Clone, Copy, Debug)]
pub(super) struct Level {
    goal: Goal,
    /// The first list or tuple, or the one searched, a counted reference.
    a: Value,
    /// The second list or tuple, or the value searched for, a counted reference.
    b: Value,
    /// The position of the pair of elements the level asks about.
    index: usize,
    /// For an ordering: the pair at `index` isn't equal, so the level asks for its order.
    ordering: bool,
    /// The slot of register 0 of the frame whose instruction compares, so that an error that
    /// leaves the frame drops the level.
    base: usize,
}

impl Level {
    /// Returns the two values the level holds counted references to.
    pub(super) const fn values(&self) -> [Value; 2] {
        [self.a, self.b]
    }
}

/// A comparison that waits for a metamethod's result.
#[derive(Clone, Copy, Debug)]
pub(super) struct Waiting {
    /// The slot of register 0 of the frame whose instruction compares.
    base: usize,
    /// The index of that instruction, which runs again once the metamethod returns.
    pc: usize,
    /// The position of the comparison's first level in the list of levels.
    start: usize,
    /// The truth of the metamethod's result, once it has returned.
    decided: Option<bool>,
}

/// A question a comparison asks of two values.
#[derive(Clone, Copy, Debug)]
pub(super) enum Question {
    /// `x == y`.
    Equal(Value, Value),
    /// `x < y`, or `x <= y` when set.
    Order(Value, Value, bool),
    /// Whether the list or tuple `x` holds an element equal to `y`.
    Contains(Value, Value),
}

/// What a comparison does next.
#[derive(Clone, Copy, Debug)]
enum Next {
    /// Settles a question.
    Ask(Question),
    /// Gives an answer to the level above.
    Answer(bool),
}

/// What a step of a comparison leads to.
#[derive(Clone, Copy, Debug)]
enum Flow {
    /// The comparison goes on.
    Go(Next),
    /// The comparison has its answer, or waits for a metamethod when it is `None`.
    Done(Option<bool>),
}

/// Where a comparison runs, which decides how it calls a metamethod.
#[derive(Debug)]
enum Site<'f> {
    /// An instruction of the running frame, which waits while each metamethod runs in a frame of
    /// its own, and runs again once it returns.
    Instruction(&'f mut Frame),
    /// A native function that the frame called, which calls each metamethod by a plain call.
    Native(&'f Frame),
}

impl Site<'_> {
    /// Returns the slot of register 0 of the frame, which the comparison's levels record.
    const fn base(&self) -> usize {
        match self {
            Self::Instruction(frame) => frame.base,
            Self::Native(frame) => frame.base,
        }
    }
}

/// How a question was settled.
#[derive(Clone, Copy, Debug)]
enum Settled {
    /// Its answer is known.
    Known(bool),
    /// A level of its own asks the next question.
    Pushed,
    /// A metamethod decides it, and the comparison waits.
    Waiting,
}

/// Returns whether `a` and `b` are two lists or two tuples.
pub(super) const fn sequences(a: Value, b: Value) -> bool {
    matches!(
        (a, b),
        (Value::List(_), Value::List(_)) | (Value::Tuple(_), Value::Tuple(_))
    )
}

/// Returns the handle of a list or a tuple.
const fn sequence_handle(value: Value) -> Option<Handle> {
    match value {
        Value::List(handle) | Value::Tuple(handle) => Some(handle),
        _ => None,
    }
}

impl Vm {
    /// Returns the comparison that waited for a metamethod in `frame`'s running instruction, which
    /// runs again now that the metamethod has returned: the position of its first level and the
    /// truth the metamethod gave. A comparison is resumed only after its metamethod has given its
    /// truth, so the truth is always there.
    fn resume(&mut self, frame: &Frame) -> Option<(usize, bool)> {
        self.resuming(frame)
            .then(|| self.waiting.pop())
            .flatten()
            .map(|waiting| (waiting.start, waiting.decided.unwrap_or(false)))
    }

    /// Gives the truth of the metamethod a comparison waited for to that comparison, the latest
    /// one waiting, and has `frame` run its instruction again, which goes on with the comparison.
    pub(super) fn decide_element(&mut self, frame: &mut Frame, truth: bool) -> Result<(), Error> {
        self.waiting
            .last_mut()
            .map(|waiting| {
                waiting.decided = Some(truth);
                frame.pc = waiting.pc;
            })
            .ok_or(Error::InvalidCode)
    }

    /// Runs the comparison that `question` starts, or goes on with the one that waited for a
    /// metamethod in `frame`'s running instruction, if any. Returns its answer, or `None` while it
    /// waits for a metamethod; the instruction then runs again once the metamethod returns.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Compare`] for a pair of elements with no order, [`Error::CStackOverflow`]
    /// for collections nested more than 200 deep, and the errors of the metamethods' calls.
    pub(super) fn comparison(
        &mut self,
        frame: &mut Frame,
        question: Question,
    ) -> Result<Option<bool>, Error> {
        let (start, next) = match self.resume(frame) {
            Some((start, decided)) => (start, Next::Answer(decided)),
            None => (self.levels.len(), Next::Ask(question)),
        };
        self.drive_from(&mut Site::Instruction(frame), start, next)
    }

    /// Returns the answer to `question`, `x == y`, `x < y`, or `x <= y`, for a native function
    /// that the running frame `caller` called, as the instructions find it, with each metamethod
    /// called by a plain call and the truth of its first result taken, as [`Vm::truth_plain`]
    /// finds it.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Vm::comparison`], and [`Error::Compare`] for an ordering of two
    /// values that have none and no metamethod for it.
    pub(super) fn compare_plain(
        &mut self,
        caller: &Frame,
        question: Question,
    ) -> Result<bool, Error> {
        let start = self.levels.len();
        // A comparison from a native function never waits, so its answer is always there.
        self.drive_from(&mut Site::Native(caller), start, Next::Ask(question))
            .map(|answer| answer.unwrap_or(false))
    }

    /// Runs a comparison whose first level, if it has any, is at position `start`, from `next`, as
    /// [`Vm::drive`] does, and drops its levels and waiting entries when it fails.
    fn drive_from(
        &mut self,
        site: &mut Site<'_>,
        start: usize,
        next: Next,
    ) -> Result<Option<bool>, Error> {
        let driven = self.drive(site, start, next);
        if driven.is_err() {
            // The levels and the waiting entry of a comparison that failed are dropped with it.
            let waiting = self
                .waiting
                .partition_point(|waiting| waiting.start < start);
            self.waiting.truncate(waiting);
            return self.drop_levels(start).and(driven);
        }
        driven
    }

    /// Returns whether a comparison waits for a metamethod in `frame`'s running instruction, which
    /// runs again to go on with it.
    pub(super) fn resuming(&self, frame: &Frame) -> bool {
        self.waiting.last().is_some_and(|waiting| {
            waiting.base == frame.base && waiting.pc == frame.pc.wrapping_sub(1)
        })
    }

    /// Drops the levels from position `start` on, releasing the values they held.
    fn drop_levels(&mut self, start: usize) -> Result<(), Error> {
        let mut released = Ok(());
        while self.levels.len() > start {
            released = released.and(self.pop_level());
        }
        released
    }

    /// Drops the levels and the waiting comparisons of the frames whose registers start above slot
    /// `func`, which an error abandons, releasing the values the levels held.
    pub(super) fn abandon_comparisons(&mut self, func: usize) -> Result<(), Error> {
        let waiting = self.waiting.partition_point(|waiting| waiting.base <= func);
        self.waiting.truncate(waiting);
        let levels = self.levels.partition_point(|level| level.base <= func);
        self.drop_levels(levels)
    }

    /// Runs a comparison from `next` until it has an answer for its first question, or waits for a
    /// metamethod.
    fn drive(
        &mut self,
        site: &mut Site<'_>,
        start: usize,
        mut next: Next,
    ) -> Result<Option<bool>, Error> {
        loop {
            let step = match next {
                Next::Ask(question) => {
                    self.settle(site, start, question)
                        .and_then(|settled| match settled {
                            Settled::Known(answer) => Ok(Flow::Go(Next::Answer(answer))),
                            Settled::Pushed => self.next_question().map(Flow::Go),
                            Settled::Waiting => Ok(Flow::Done(None)),
                        })
                }
                Next::Answer(answer) if self.levels.len() <= start => Ok(Flow::Done(Some(answer))),
                Next::Answer(answer) => {
                    self.take_answer(answer)
                        .and_then(|finished| match finished {
                            Some(finished) => Ok(Flow::Go(Next::Answer(finished))),
                            None => self.next_question().map(Flow::Go),
                        })
                }
            };
            next = match step? {
                Flow::Go(following) => following,
                Flow::Done(answer) => return Ok(answer),
            };
        }
    }

    /// Settles `question` from the values alone where it can, by a level of its own for two lists
    /// or two tuples, or by calling a metamethod, for which the comparison then waits.
    fn settle(
        &mut self,
        site: &mut Site<'_>,
        start: usize,
        question: Question,
    ) -> Result<Settled, Error> {
        match question {
            // A string that names no live string, which only a bug in Lunaferra makes, is unequal.
            Question::Equal(x, y) if self.heap.raw_equal(x, y).unwrap_or(false) => {
                Ok(Settled::Known(true))
            }
            Question::Equal(x, y) => match (x, y) {
                (Value::List(p), Value::List(q)) | (Value::Tuple(p), Value::Tuple(q)) => {
                    if self.heap.len_of(p) == self.heap.len_of(q) {
                        self.push_level(site.base(), start, Goal::Equal, x, y)
                    } else {
                        Ok(Settled::Known(false))
                    }
                }
                (Value::Set(p), Value::Set(q)) => self.heap.sets_equal(p, q).map(Settled::Known),
                (Value::Table(_), Value::Table(_)) | (Value::Userdata(_), Value::Userdata(_)) => {
                    self.binary_handler(x, y, Event::Eq).and_then(|handler| {
                        if handler == Value::Nil {
                            Ok(Settled::Known(false))
                        } else {
                            self.call_for(site, start, handler, x, y)
                        }
                    })
                }
                _ => Ok(Settled::Known(false)),
            },
            Question::Order(x, y, or_equal) => match (x, y) {
                _ if sequences(x, y) => {
                    self.push_level(site.base(), start, Goal::Order(or_equal), x, y)
                }
                (Value::Set(p), Value::Set(q)) => {
                    self.heap.subset(p, q, !or_equal).map(Settled::Known)
                }
                (Value::Integer(_) | Value::Float(_), Value::Integer(_) | Value::Float(_))
                | (Value::String(_), Value::String(_)) => {
                    self.order(x, y, or_equal).map(Settled::Known)
                }
                _ => {
                    let event = if or_equal { Event::Le } else { Event::Lt };
                    self.binary_handler(x, y, event).and_then(|handler| {
                        if handler == Value::Nil {
                            Err(Error::Compare {
                                left: x.type_name(),
                                right: y.type_name(),
                            })
                        } else {
                            self.call_for(site, start, handler, x, y)
                        }
                    })
                }
            },
            Question::Contains(x, y) => self.push_level(site.base(), start, Goal::Contains, x, y),
        }
    }

    /// Puts a level of `goal` for `a` and `b` on top of the comparison that starts at `start`,
    /// with a counted reference to each, for the frame whose register 0 is slot `base`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CStackOverflow`] when the comparison already has 200 levels.
    fn push_level(
        &mut self,
        base: usize,
        start: usize,
        goal: Goal,
        a: Value,
        b: Value,
    ) -> Result<Settled, Error> {
        if self.levels.len() - start >= MAX_DEPTH {
            return Err(Error::CStackOverflow);
        }
        let len = self.levels.len() + 1;
        self.heap
            .with_room(|heap| {
                meter::reserve(
                    &mut self.levels,
                    len,
                    MAX_SLOTS,
                    LEVEL_CHARGE,
                    &mut heap.meter,
                )
            })
            // Both values are elements of live collections or values in registers, so both are live.
            .and_then(|()| self.heap.increment(a))
            .and_then(|()| self.heap.increment(b))
            .map(|()| {
                self.levels.push(Level {
                    goal,
                    a,
                    b,
                    index: 0,
                    ordering: false,
                    base,
                });
                Settled::Pushed
            })
    }

    /// Settles a question by the metamethod `handler`, called with `x` and `y` for the comparison
    /// that starts at `start`: an instruction waits for it, and a native function calls it by a
    /// plain call and takes the truth of its first result at once.
    fn call_for(
        &mut self,
        site: &mut Site<'_>,
        start: usize,
        handler: Value,
        x: Value,
        y: Value,
    ) -> Result<Settled, Error> {
        match site {
            Site::Instruction(frame) => self.wait(frame, start, handler, x, y),
            Site::Native(caller) => self
                .plain_call(caller, handler, &[x, y])
                .and_then(|results| self.keep_first(results))
                .and_then(|result| {
                    let truth = self.truth_plain(caller, result);
                    self.heap.release(result).and(truth)
                })
                .map(Settled::Known),
        }
    }

    /// Calls the metamethod `handler` with `x` and `y` for the comparison that starts at `start`,
    /// which waits for it in `frame`'s running instruction.
    fn wait(
        &mut self,
        frame: &mut Frame,
        start: usize,
        handler: Value,
        x: Value,
        y: Value,
    ) -> Result<Settled, Error> {
        let len = self.waiting.len() + 1;
        self.heap
            .with_room(|heap| {
                meter::reserve(
                    &mut self.waiting,
                    len,
                    MAX_SLOTS,
                    WAITING_CHARGE,
                    &mut heap.meter,
                )
            })
            .and_then(|()| {
                self.waiting.push(Waiting {
                    base: frame.base,
                    pc: frame.pc.wrapping_sub(1),
                    start,
                    decided: None,
                });
                let at = self.stack.len();
                self.call_meta(frame, handler, &[x, y], at, Finish::Truth(Then::Element))
            })
            .map(|()| Settled::Waiting)
    }

    /// Gives `answer` to the question the top level asked. Returns the level's own answer when that
    /// settles it, after dropping the level, or `None` when it goes on.
    fn take_answer(&mut self, answer: bool) -> Result<Option<bool>, Error> {
        let finished = self.levels.last_mut().and_then(|level| match level.goal {
            Goal::Equal if !answer => Some(false),
            Goal::Contains if answer => Some(true),
            Goal::Order(_) if level.ordering => Some(answer),
            Goal::Order(_) if !answer => {
                level.ordering = true;
                None
            }
            Goal::Equal | Goal::Contains | Goal::Order(_) => {
                level.index += 1;
                None
            }
        });
        match finished {
            Some(answer) => self.pop_level().map(|()| Some(answer)),
            None => Ok(None),
        }
    }

    /// Drops the top level, releasing its values.
    fn pop_level(&mut self) -> Result<(), Error> {
        self.levels.pop().map_or(Ok(()), |level| {
            self.heap.release(level.a).and(self.heap.release(level.b))
        })
    }

    /// Returns the next question of the top level, which counts one work unit, or its answer when
    /// it has asked about every pair, after dropping it. Each element is read as it is now, so a
    /// list a metamethod changed is compared as it is.
    fn next_question(&mut self) -> Result<Next, Error> {
        // Only a comparison with a level asks for its next question.
        let level = self.levels.last().copied().unwrap_or(Level {
            goal: Goal::Equal,
            a: Value::Nil,
            b: Value::Nil,
            index: 0,
            ordering: false,
            base: 0,
        });
        let element = |vm: &Self, value: Value, index: usize| {
            sequence_handle(value)
                .and_then(|handle| vm.heap.elements(handle).ok())
                .and_then(|values| values.get(index).copied())
        };
        let len = |vm: &Self, value: Value| {
            sequence_handle(value)
                .and_then(|handle| vm.heap.elements(handle).ok())
                .map_or(0, <[Value]>::len)
        };
        let (index, a, b) = (level.index, level.a, level.b);
        let pair = element(self, a, index).zip(element(self, b, index));
        let next = match (level.goal, pair) {
            (Goal::Contains, _) => match element(self, a, index) {
                Some(x) => Next::Ask(Question::Equal(x, b)),
                None => Next::Answer(false),
            },
            (Goal::Equal, Some((x, y))) => Next::Ask(Question::Equal(x, y)),
            (Goal::Equal, None) => Next::Answer(len(self, a) == len(self, b)),
            (Goal::Order(or_equal), Some((x, y))) if level.ordering => {
                Next::Ask(Question::Order(x, y, or_equal))
            }
            (Goal::Order(_), Some((x, y))) => Next::Ask(Question::Equal(x, y)),
            (Goal::Order(or_equal), None) => {
                let (left, right) = (len(self, a), len(self, b));
                Next::Answer(left < right || or_equal && left == right)
            }
        };
        match next {
            Next::Ask(_) => {
                self.heap.work.step();
                Ok(next)
            }
            Next::Answer(_) => self.pop_level().map(|()| next),
        }
    }

    /// Finishes a test whose comparison gave `answer`, skipping the next instruction unless it is
    /// `jump_if`; a comparison that waits for a metamethod finishes later.
    pub(super) fn finish_test(frame: &mut Frame, answer: Option<bool>, jump_if: bool) {
        if let Some(answer) = answer {
            super::operators::branch(frame, answer, jump_if);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_and_a_waiting_entry_take_no_more_than_their_charges() {
        assert!(size_of::<Level>() as u64 <= LEVEL_CHARGE);
        assert!(size_of::<Waiting>() as u64 <= WAITING_CHARGE);
    }
}
