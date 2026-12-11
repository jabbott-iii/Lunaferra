//! Protected calls: running the call a native function such as `pcall` hands the VM, catching the
//! errors raised inside it, running its message handler, and leaving the frames above it, closing
//! their `<close>` variables with the error's value. It is a module of its own because an error
//! changes the frames, the stack, the open cells and `<close>` variables, and the count of nested
//! calls together, as one protocol.
//!
//! A protected call is a frame of the interpreter's one loop, as any call is (ADR-0051: protected
//! calls as frames of the one loop). Its callee returns with [`Kind::Protected`], which ends it with
//! `true` and the callee's results. An error inside it, which [`Vm::catch`] gets, first runs the
//! message handler, if any, as a frame of [`Kind::Handler`] above the frames the error stopped,
//! where PUC-Rio Lua 5.5.1's `luaG_errormsg` calls it. Then the frames above the protected call are
//! left, the cells of their locals close, and their open `<close>` variables close one at a time,
//! the last opened first, each `__close` called as a frame of [`Kind::Unwind`] with the variable's
//! value and the error's value, as PUC-Rio's `luaD_closeprotected` calls them. An error in a
//! handler or a `__close` is caught by the same protected call, and replaces the error's value.
//!
//! In a coroutine, an error that no protected call catches ends the coroutine instead (ADR-0053),
//! and closing a coroutine closes its `<close>` variables inside a protected call of its own, which
//! ends with [`Kind::Closing`]. A message handler and the `__close` calls of an error can't yield.

use super::metamethods::MAX_NESTED;
use super::{FRAME_CHARGE, Flow, Frame, Kind, PROTECTION_CHARGE, Vm};
use crate::meta::Event;
use crate::meter;
use crate::stack::MAX_SLOTS;
use crate::{Arenas, Error, Value};

/// The most calls that may be nested while a message handler handles an error: PUC-Rio Lua
/// 5.5.1's `LUAI_MAXCCALLS / 10 * 11`. A handler called with more raises
/// `error in error handling` instead.
const MAX_HANDLED: usize = MAX_NESTED / 10 * 11;

/// A protected call in progress.
#[derive(Clone, Copy, Debug)]
pub(super) struct Protection {
    /// The slot of the native function that asked for the protected call, where its results go,
    /// and which holds the message handler, if any, while the protected call runs.
    func: usize,
    /// The slot of the function it calls, the first value the native pushed or its first argument,
    /// and of the error's value while the frames above it are left.
    callee: usize,
    /// What the native function's return does.
    returns: Kind,
    /// The length of the list of suspended frames when the protected call started, with the frame
    /// of the Lua function that called the native function last, when one did.
    frames: usize,
    /// Whether a Lua function called the native function, so that its frame runs again when the
    /// protected call ends.
    caller: bool,
    /// Whether the native's slot holds a message handler.
    handler: bool,
    /// Whether an error reached the protected call, so that it ends with `false`; only the close of
    /// a coroutine that no error ended starts without one.
    erred: bool,
    /// The count of nested calls before the protected call, counted from the thread's base, which
    /// its end restores.
    nested: u32,
    /// The count of calls that can't yield before the protected call, which its end restores.
    nny: u32,
}

impl Protection {
    /// Returns the protected call around the `<close>` variables of a coroutine that a `close`
    /// closes, whose error's value waits in slot 0, and which ends with [`Kind::Closing`]: `erred`
    /// says whether an error ended the coroutine.
    pub(super) const fn closing(erred: bool) -> Self {
        Self {
            func: 0,
            callee: 0,
            returns: Kind::Closing,
            frames: 0,
            caller: false,
            handler: false,
            erred,
            nested: 0,
            nny: 0,
        }
    }
}

/// Returns `count`, a count of nested calls, as the 32 bits a protected call keeps it in: no more
/// than 220 calls are ever nested.
fn narrow(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Returns `count`, a count a protected call kept, as a `usize`.
fn widen(count: u32) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

impl Vm {
    /// Starts the protected call that the native function in slot `func` asked for with the
    /// `pushed` values at the top of the stack, the function and then its arguments, which stay
    /// where they are: the values it pushed, or its own arguments and then those it pushed
    /// (ADR-0069). The message handler `handler`, a counted reference it takes over, goes to the
    /// native's own slot, since nothing reads the native any more. The native's call was of kind
    /// `kind`, from the running frame `frame`, which waits while the protected call runs.
    ///
    /// A protected call counts as a nested call, as PUC-Rio's `lua_pcallk` does, and the 201st
    /// raises `C stack overflow`, which the protected call itself catches, as PUC-Rio's does.
    pub(super) fn protect(
        &mut self,
        frame: &mut Frame,
        func: usize,
        pushed: usize,
        handler: Option<Value>,
        kind: Kind,
    ) -> Result<Flow, Error> {
        let callee = self.stack.len().saturating_sub(pushed);
        let caller = frame.kind != Kind::Base;
        let len = self.protections.len() + 1;
        handler
            .map_or(Ok(()), |handler| self.put(func, handler))
            .and_then(|()| self.suspend(frame))
            .and_then(|()| {
                self.heap.with_room(|heap| {
                    meter::reserve(
                        &mut self.protections,
                        len,
                        MAX_SLOTS,
                        PROTECTION_CHARGE,
                        &mut heap.meter,
                    )
                })
            })
            .and_then(|()| {
                self.protections.push(Protection {
                    func,
                    callee,
                    returns: kind,
                    frames: self.frames.len(),
                    caller,
                    handler: handler.is_some(),
                    erred: true,
                    nested: narrow(self.nested.saturating_sub(self.nested_base)),
                    nny: narrow(self.nny),
                });
                if self.nested >= MAX_NESTED {
                    return Err(Error::CStackOverflow);
                }
                self.nested += 1;
                self.invoke(frame, callee, pushed.saturating_sub(1), Kind::Protected)
            })
    }

    /// Suspends the running frame `frame` while a protected call, a resume, or a close it made runs,
    /// or while its coroutine is suspended, unless it is of no function: it waits in the list of
    /// suspended frames, and a frame of no function takes its place.
    pub(super) fn suspend(&mut self, frame: &mut Frame) -> Result<(), Error> {
        if frame.kind == Kind::Base {
            return Ok(());
        }
        let len = self.frames.len() + 1;
        self.heap
            .with_room(|heap| {
                meter::reserve(
                    &mut self.frames,
                    len,
                    MAX_SLOTS,
                    FRAME_CHARGE,
                    &mut heap.meter,
                )
            })
            .map(|()| {
                self.frames.push(*frame);
                *frame = Frame::base();
            })
    }

    /// Handles `error`, raised while `frame` ran: the innermost protected call of the running
    /// thread that the innermost loop of the interpreter running in it started catches it, and the
    /// loop goes on as [`Vm::proceed`] says. In a coroutine that no such loop runs in, an error that
    /// no protected call catches ends the coroutine, and its resumer goes on. Returns the error when
    /// no protected call of the loop catches it, or when it is an internal error or a limit's, which
    /// no protected call catches (ADR-0051, ADR-0014).
    pub(super) fn catch(
        &mut self,
        frame: &mut Frame,
        error: Error,
    ) -> Result<Option<usize>, Error> {
        let mut error = self.describe(frame, error);
        loop {
            if error.is_uncatchable() {
                return Err(error);
            }
            let caught = self
                .protections
                .get(self.base.unwrap_or(0)..)
                .and_then(<[_]>::last)
                .copied();
            let flow = match (caught, self.base, self.running) {
                (Some(protection), _, _) => {
                    let noted = if protection.returns == Kind::Closing {
                        self.note_close_error(&error)
                    } else {
                        Ok(())
                    };
                    noted.and_then(|()| {
                        let value = self.error_value(error);
                        self.handle(frame, protection, value)
                    })
                }
                (None, None, Some(thread)) => self.kill(frame, thread, error),
                (None, _, _) => return Err(error),
            };
            match flow.and_then(|flow| self.proceed(frame, flow)) {
                Ok(done) => return Ok(done),
                Err(next) => error = self.describe(frame, next),
            }
        }
    }

    /// Returns the Lua value of `error`, a counted reference that the caller owns: an error value's
    /// own value, or the string of any other error's message, as PUC-Rio's runtime errors are.
    /// When the system refuses the string's allocation, the value is `nil`, which needs none.
    pub(super) fn error_value(&mut self, error: Error) -> Value {
        match error {
            Error::Value(value) => value,
            other => self
                .heap
                .create_string(other.to_string().as_bytes())
                .unwrap_or(Value::Nil),
        }
    }

    /// Goes on with the error whose value is `value`, a counted reference it takes over, which the
    /// innermost protected call, `protection`, caught: calls its message handler, if it has one,
    /// or leaves the frames above it. Once 220 calls are nested, the handler isn't called, and the
    /// error's value becomes `error in error handling`, as PUC-Rio's `luaE_checkcstack` makes it.
    fn handle(
        &mut self,
        frame: &mut Frame,
        protection: Protection,
        value: Value,
    ) -> Result<Flow, Error> {
        if !protection.handler {
            return self.unwind_to(frame, protection, value);
        }
        if self.nested >= MAX_HANDLED {
            return self
                .heap
                .release(value)
                .map(|()| self.error_value(Error::ErrorInErrorHandling))
                .and_then(|value| self.unwind_to(frame, protection, value));
        }
        // The call counts before it is set up, so that a handler that can't even be set up, such
        // as one on a full stack, ends with `error in error handling` too. It can't yield.
        self.nested += 1;
        self.nny += 1;
        let at = self.stack.len();
        let handler = self.stack.get(protection.func);
        let pushed = self
            .heap
            .increment(handler)
            .and_then(|()| self.stack.push(handler, &mut self.heap));
        match pushed {
            Ok(()) => self
                .stack
                .push(value, &mut self.heap)
                .and_then(|()| self.invoke(frame, at, 1, Kind::Handler)),
            Err(error) => self.heap.release(value).and(Err(error)),
        }
    }

    /// Leaves the frames above the protected call `protection`, the innermost, with `value`, the
    /// error's value, a counted reference it takes over: `nil` becomes `<no error object>`, as
    /// PUC-Rio's `luaG_errormsg` makes it. The value waits in the callee's slot, which no local
    /// holds, so placing it needs no room on a stack that an overflow filled. The cells of the
    /// locals those frames captured close, and the comparisons of collections they ran are dropped;
    /// their `<close>` variables close next, as [`Vm::close_next`] does.
    pub(super) fn unwind_to(
        &mut self,
        frame: &mut Frame,
        protection: Protection,
        value: Value,
    ) -> Result<Flow, Error> {
        let value = match value {
            Value::Nil => self
                .heap
                .create_string(b"<no error object>")
                .unwrap_or(Value::Nil),
            value => value,
        };
        self.frames.truncate(protection.frames);
        self.drop_natives(protection.callee);
        // Leaving the frames calls `__close` metamethods, which can't yield.
        self.nested = self.nested_base + widen(protection.nested) + 1;
        self.nny = widen(protection.nny) + 1;
        self.protections
            .last_mut()
            .into_iter()
            .for_each(|innermost| innermost.erred = true);
        *frame = Frame::base();
        // The callee's own frame starts above its slot, so its comparisons go too.
        let above = protection.callee + 1;
        self.put(protection.callee, value)
            .and(self.abandon_comparisons(protection.callee))
            .and(self.close(above))
            .map(|()| Flow::Unwind)
    }

    /// Closes the next open `<close>` variable above the innermost protected call, the last opened
    /// first, by calling its `__close` with its value and the error's value, which waits in the
    /// callee's slot, as PUC-Rio's `prepcallclosemth` calls it: the stack ends after the variable,
    /// and the call goes after it. A `__close` that would be the 201st nested call raises
    /// `C stack overflow` instead. When no variable is left, the protected call ends with `false`
    /// and the error's value.
    pub(super) fn close_next(&mut self, frame: &mut Frame) -> Result<Flow, Error> {
        self.innermost().and_then(|protection| {
            let next = self
                .to_close
                .last()
                .copied()
                .filter(|&slot| slot > protection.callee);
            let Some(slot) = next else {
                let value = self.stack.take(protection.callee);
                return self
                    .stack
                    .truncate(protection.callee, &mut self.heap)
                    .and_then(|()| self.end_protection(frame, protection, Err(value)));
            };
            self.to_close.pop();
            let (closing, value) = (self.stack.get(slot), self.stack.get(protection.callee));
            self.stack
                .truncate(slot + 1, &mut self.heap)
                .and_then(|()| self.heap.metamethod(closing, Event::Close))
                .and_then(|handler| {
                    if self.nested >= MAX_NESTED {
                        return Err(Error::CStackOverflow);
                    }
                    [handler, closing, value].into_iter().try_for_each(|value| {
                        self.heap
                            .increment(value)
                            .and_then(|()| self.stack.push(value, &mut self.heap))
                    })
                })
                .and_then(|()| {
                    self.nested += 1;
                    self.invoke(frame, slot + 1, 2, Kind::Unwind)
                })
        })
    }

    /// Returns the innermost protected call, which a frame of [`Kind::Protected`],
    /// [`Kind::Handler`], or [`Kind::Unwind`] always has.
    pub(super) fn innermost(&self) -> Result<Protection, Error> {
        self.protections.last().copied().ok_or(Error::InvalidCode)
    }

    /// Ends the protected call `protection`, the innermost: with `true` and the `kept` results its
    /// callee left at its slot, or with `false` and the error's value, a counted reference it takes
    /// over; the close of a coroutine that no error reached ends with `true` alone. The frame of the
    /// Lua function that called the native function runs again, and the native's results go on as
    /// its call's kind says.
    pub(super) fn end_protection(
        &mut self,
        frame: &mut Frame,
        protection: Protection,
        outcome: Result<usize, Value>,
    ) -> Result<Flow, Error> {
        self.protections.pop();
        let func = protection.func;
        let placed = match outcome {
            Ok(kept) => self
                .put(func, Value::Boolean(true))
                .and_then(|()| {
                    (0..kept).try_for_each(|index| {
                        let value = self.stack.take(protection.callee + index);
                        self.put(func + 1 + index, value)
                    })
                })
                .map(|()| kept + 1),
            // The value is `nil`, which needs no release.
            Err(_) if !protection.erred => self
                .heap
                .with_room(|heap| self.stack.ensure(func + 1, &mut heap.meter))
                .and_then(|()| self.put(func, Value::Boolean(true)))
                .map(|()| 1),
            Err(value) => self
                .heap
                .with_room(|heap| self.stack.ensure(func + 2, &mut heap.meter))
                .and_then(|()| self.put(func, Value::Boolean(false)))
                .and_then(|()| self.put(func + 1, value))
                .map(|()| 2),
        };
        self.nested = self.nested_base + widen(protection.nested);
        self.nny = widen(protection.nny);
        self.frames.truncate(protection.frames);
        let resumed = if protection.caller {
            self.frames.pop().ok_or(Error::InvalidCode)
        } else {
            Ok(Frame::base())
        };
        placed
            .and_then(|count| {
                resumed.map(|caller| {
                    *frame = caller;
                    count
                })
            })
            .and_then(|count| {
                self.stack.truncate(func + count, &mut self.heap).map(|()| {
                    self.stack.recover();
                    Flow::Returned {
                        func,
                        first: func,
                        count,
                        kind: protection.returns,
                    }
                })
            })
    }
}
