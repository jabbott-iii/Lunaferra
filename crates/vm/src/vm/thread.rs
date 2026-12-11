//! Coroutines: the threads a state switches between, and `resume`, `yield`, and `close` (ADR-0053:
//! coroutines as states the one loop switches between). It is a module of its own because a switch
//! exchanges every part of the running thread at once: its register stack, its frames, its open
//! cells and `<close>` variables, its protected calls, its comparisons of collections, and its
//! counts of nested calls.
//!
//! The state holds the parts of the running thread in its own fields, so the interpreter runs a
//! coroutine exactly as it runs the main thread. A coroutine's parts wait in its object while it is
//! suspended, dead, or resuming another, and the main thread's wait in the state's `main` field
//! while a coroutine runs. A resume moves the values passed from the resumer's stack to the
//! coroutine's, exchanges the parts, and goes on with the coroutine's running frame; a yield, a
//! return, or an error that ends the coroutine moves the values back the other way, and the
//! resumer's native function returns them as its results.
//!
//! The main thread has an object too, made the first time something asks for it, so that
//! `coroutine.running` can return it: it never runs from its object, whose status says only that
//! it is the main thread (ADR-0065: the main thread's object, and `coroutine.wrap`'s resumes).

use std::mem;

use super::compare::{LEVEL_CHARGE, Level, WAITING_CHARGE, Waiting};
use super::debug::{Hook, NativeLevel};
use super::metamethods::MAX_NESTED;
use super::protect::Protection;
use super::{
    CLOSE_CHARGE, FRAME_CHARGE, Flow, Frame, Kind, NATIVE_CHARGE, OPEN_CHARGE, Open,
    PROTECTION_CHARGE, Vm, position_at_level,
};
use crate::meter::{self, charge};
use crate::stack::{MAX_SLOTS, Stack};
use crate::{Arenas, Error, Handle, Heap, Object, Value};

/// The parts of a thread that run: what the state's own fields hold for the running thread, and
/// what a thread's object holds while it waits.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(super) stack: Stack,
    pub(super) frames: Vec<Frame>,
    pub(super) open: Vec<Open>,
    pub(super) to_close: Vec<usize>,
    pub(super) top: usize,
    pub(super) protections: Vec<Protection>,
    pub(super) levels: Vec<Level>,
    pub(super) waiting: Vec<Waiting>,
    /// The native functions whose calls are in progress (ADR-0072).
    pub(super) natives: Vec<NativeLevel>,
    /// The thread's hook (ADR-0072).
    pub(super) hook: Hook,
    /// The calls nested in the thread, counted from `nested_base`.
    nested: usize,
    /// The count of nested calls the thread's own start from: the resumer's, plus one for the
    /// resume, as PUC-Rio Lua 5.5.1's `lua_resume` counts them.
    nested_base: usize,
    /// The calls running in the thread that can't yield, as PUC-Rio's `nny` counts them.
    nny: usize,
    /// The first protected call that the innermost loop of the interpreter running in the thread
    /// started, or `None` when no such loop runs in it: a coroutine that no host's call, finalizer,
    /// or plain call runs in, which an error that no protected call catches ends.
    base: Option<usize>,
}

impl State {
    /// Returns the bytes the parts' buffers count: the stack's, and the capacity of each list times
    /// its charge.
    fn parts_charge(&self) -> u64 {
        [
            self.stack.charge(),
            charge(self.frames.capacity(), FRAME_CHARGE),
            charge(self.open.capacity(), OPEN_CHARGE),
            charge(self.to_close.capacity(), CLOSE_CHARGE),
            charge(self.protections.capacity(), PROTECTION_CHARGE),
            charge(self.levels.capacity(), LEVEL_CHARGE),
            charge(self.waiting.capacity(), WAITING_CHARGE),
            charge(self.natives.capacity(), NATIVE_CHARGE),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    /// Returns the values the parts hold counted references to: the stack's slots, the values of
    /// the comparisons in progress, and the hook's function.
    fn references(&self) -> impl Iterator<Item = Value> {
        self.stack
            .slice(0, self.stack.len())
            .iter()
            .copied()
            .chain(self.levels.iter().flat_map(Level::values))
            .chain(Some(self.hook.function).filter(|&function| function != Value::Nil))
    }
}

/// A native function's call that waits for a thread: its slot, where its results go, how its call
/// returns, and whether a Lua function called it, whose frame waits in the thread's list. The
/// host's resume or close of a coroutine is a call of kind [`Kind::Host`] that no Lua function
/// made.
#[derive(Clone, Copy, Debug)]
pub(super) struct Call {
    pub(super) func: usize,
    pub(super) returns: Kind,
    pub(super) caller: bool,
}

/// The thread that resumed or closed a coroutine, and its native function's call, which the
/// coroutine's yield, return, or error ends.
#[derive(Clone, Copy, Debug)]
pub(super) struct Resumer {
    /// The resumer, or `None` for the main thread.
    pub(super) thread: Option<Handle>,
    pub(super) call: Call,
    /// What the call does with the coroutine.
    pub(super) purpose: Purpose,
    /// Whether the last error of the coroutine's close, which the call makes, or the error that
    /// ended the coroutine when no `__close` has replaced it, is a memory error. It stays `false`
    /// while the coroutine runs, since only a close's errors change it.
    memory: bool,
}

/// What a native function's call does with a coroutine, which says what its results are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Resumes it, as `coroutine.resume` does: the results are `true` and the values it yields or
    /// returns, or `false` and the error.
    Resume,
    /// Resumes it, as a function that `coroutine.wrap` made does: the results are the values alone,
    /// and an error is raised, after a close of the coroutine when an error ended it.
    Wrap,
    /// Closes it, as `coroutine.close` does: the results are `true`, or `false` and the error.
    Close,
    /// Closes it for a function that `coroutine.wrap` made, after an error ended it: the close's
    /// error is raised.
    WrapClose,
    /// Resumes it for the host, as [`Vm::resume_coroutine`] does: the results are the values alone,
    /// and an error that ends it passes to the host whole, with its position and hint, as an error
    /// that ends a host's call does. What the end of the call's instruction budget does inside it
    /// is the host's choice.
    Task(OnLimit),
}

impl Purpose {
    /// Returns whether the call closes the coroutine, rather than resuming it.
    const fn closes(self) -> bool {
        matches!(self, Self::Close | Self::WrapClose)
    }

    /// Returns whether the call raises the error that ends it, as a function of `coroutine.wrap`
    /// does, rather than returning `false` and the error.
    const fn raises(self) -> bool {
        matches!(self, Self::Wrap | Self::WrapClose)
    }

    /// Returns whether `true` leads the results of a coroutine that yields, returns, or closes
    /// without an error, as it leads `coroutine.resume`'s and `coroutine.close`'s.
    const fn leads(self) -> bool {
        matches!(self, Self::Resume | Self::Close)
    }
}

/// What the host's resume of a coroutine, [`Vm::resume_coroutine`], does when the call's
/// instruction budget runs out inside it (ADR-0037: scripts that wait on the host).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OnLimit {
    /// Stops the coroutine with [`Error::InstructionLimit`], as the end of the budget stops any
    /// call from the host. The coroutine is then dead.
    #[default]
    Stop,
    /// Pauses the coroutine between two instructions, so that the next resume goes on from the
    /// instruction it stopped before, with that call's budget. The budget can run out only where a
    /// pause can't fall: inside a native function's own work, such as a long `string.rep`, or in
    /// a loop of the interpreter that a native function's plain call, a finalizer, a message
    /// handler, or the `__close` calls of an error or a close started. That stops the coroutine
    /// with the error, as [`OnLimit::Stop`] does, and so does the memory limit.
    Pause,
}

/// What the host's resume of a coroutine, [`Vm::resume_coroutine`], ended with: one of the four
/// ends ADR-0037 gives a task, so a host matches each.
#[derive(Clone, Debug, PartialEq)]
pub enum Resumed {
    /// The coroutine yielded these values, counted references that the caller owns, and is
    /// suspended.
    Yielded(Vec<Value>),
    /// The coroutine's function returned these values, counted references that the caller owns,
    /// and the coroutine is dead.
    Returned(Vec<Value>),
    /// An error that no protected call in the coroutine caught ended it, as it ends a host's call:
    /// an [`Error::Runtime`] with its position and hint, an [`Error::Value`] whose value the
    /// caller owns, or a limit's error. The coroutine is dead, and keeps its frames, its pending
    /// `<close>` variables, and a copy of the error's value for a close, as a coroutine that
    /// `coroutine.resume` resumed does. A limit's error leaves no copy, since no `__close` runs
    /// for it (ADR-0059).
    Failed(Error),
    /// The call's instruction budget ran out between two instructions, as [`OnLimit::Pause`]
    /// allows: the coroutine waits to go on from the instruction it stopped before, as does every
    /// coroutine it resumed that hasn't yielded back yet.
    Paused,
}

/// Where a thread is in its life.
#[derive(Clone, Copy, Debug)]
pub(super) enum Status {
    /// Not started: its stack holds its function, which the first resume calls.
    Fresh,
    /// Suspended by a yield, which the native function's call `Call` asked for.
    Suspended(Call),
    /// Running, or resuming another thread.
    Active,
    /// Returned, closed, or ended by an error: `memory` says whether that error, or the last error
    /// of its close, is a memory error, which a function of `coroutine.wrap` raises without a
    /// position, as PUC-Rio Lua 5.5.1's `auxwrap` raises `LUA_ERRMEM`.
    Dead { memory: bool },
    /// The main thread's object, whose parts are the state's own or wait in its `main` field.
    Main,
    /// A task's coroutine that a pause stopped (ADR-0037): the thread that ran when the call's
    /// budget ran out, this one or one that it resumed, has its running frame on top of its list
    /// of frames, which waits in its object, as the parts of each thread between them do. Its
    /// next resume by the host goes on from that frame's next instruction.
    Paused(Handle),
}

/// A coroutine: its parts while they wait, where it is in its life, the thread that resumed it,
/// and the error that ended it.
#[derive(Debug)]
pub(crate) struct Thread {
    pub(super) state: State,
    pub(super) status: Status,
    /// The thread that resumed or closed it, while it is active.
    pub(super) resumer: Option<Resumer>,
    /// The value of the error that ended it, a counted reference, which `close` returns.
    pub(super) error: Option<Value>,
}

impl Object for Thread {
    /// The slot that holds a thread takes 392 bytes on a 64-bit target, and fewer on a 32-bit one.
    /// The capacities of its stack and its lists count on top of this, at the state's charges.
    const CHARGE: u64 = 392;
}

impl Thread {
    /// Returns the thread's parts while they wait.
    pub(super) const fn state(&self) -> &State {
        &self.state
    }

    /// Returns the thread's parts while they wait, to change them.
    pub(super) const fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }

    /// Returns the bytes the thread's buffers count.
    pub(crate) fn parts_charge(&self) -> u64 {
        self.state.parts_charge()
    }

    /// Returns the values the thread holds counted references to: its stack's, its comparisons',
    /// and its error's.
    pub(crate) fn references(&self) -> impl Iterator<Item = Value> {
        self.state.references().chain(self.error)
    }
}

/// Where a thread is in its life, as `coroutine.status` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ThreadStatus {
    /// Not started, or suspended by a yield: a resume runs it.
    Suspended,
    /// Running.
    Running,
    /// Resuming another coroutine, and waiting for it to yield, return, or end.
    Normal,
    /// Returned, closed, or ended by an error.
    Dead,
}

impl ThreadStatus {
    /// Returns the status's name, as `coroutine.status` gives it: `"suspended"`, `"running"`,
    /// `"normal"`, or `"dead"`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Suspended => "suspended",
            Self::Running => "running",
            Self::Normal => "normal",
            Self::Dead => "dead",
        }
    }
}

/// The values a coroutine gives its resumer, after the boolean that leads them, if any.
#[derive(Clone, Copy, Debug)]
enum Given {
    /// The `count` values from slot `first` of the coroutine's stack.
    Slots { first: usize, count: usize },
    /// One value, a counted reference it takes over.
    One(Value),
}

impl Heap {
    /// Returns a new coroutine that calls `function` when it is first resumed, as a counted
    /// reference that the caller owns, as `coroutine.create` makes it. The thread counts its own
    /// reference to `function`, so the caller keeps its own.
    ///
    /// A thread counts 392 bytes, and 16 for each slot of its stack's capacity, which starts at 4,
    /// plus the charges of the lists its calls grow, as the state's own do.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `function` refers to no live object, and
    /// [`Error::OutOfMemory`] when the system refuses an allocation, or the threads' arena already
    /// holds `u32::MAX` threads.
    pub fn create_thread(&mut self, function: Value) -> Result<Value, Error> {
        let mut stack = Stack::new();
        // The room for the thread and its stack comes first, so that neither can be refused once
        // the stack holds the function.
        self.make_room(Thread::CHARGE.saturating_add(Stack::first_charge()))
            .and_then(|()| self.increment(function))
            .and_then(|()| stack.push(function, self))
            .and_then(|()| {
                // A coroutine gets the mask and the count of the hook of the thread that runs, but no
                // function, as PUC-Rio's `lua_newthread` copies them (ADR-0072).
                let (mask, count) = self.inherited_hook;
                let thread = Thread {
                    state: State {
                        stack,
                        hook: Hook::inherited(mask, count),
                        ..State::default()
                    },
                    status: Status::Fresh,
                    resumer: None,
                    error: None,
                };
                self.threads.insert(thread, &mut self.meter)
            })
            .map(Value::Thread)
    }

    /// Returns a new object for the main thread, a counted reference that the caller owns, which
    /// counts 392 bytes and holds nothing.
    fn create_main_thread(&mut self) -> Result<Handle, Error> {
        self.make_room(Thread::CHARGE).and_then(|()| {
            let thread = Thread {
                state: State::default(),
                status: Status::Main,
                resumer: None,
                error: None,
            };
            self.threads.insert(thread, &mut self.meter)
        })
    }

    /// Drops the references that `thread`, which its arena freed, held, and refunds its buffers'
    /// charges. Every cell open on it held a reference to it, so none is left to close.
    pub(crate) fn free_thread(&mut self, thread: &Thread) -> Result<(), Error> {
        self.meter.refund(thread.parts_charge());
        let mut dropped = Ok(());
        for value in thread.references() {
            dropped = dropped.and(self.decrement(value));
        }
        dropped
    }
}

impl Vm {
    /// Returns where the coroutine `thread` is in its life, as `coroutine.status` gives it. The
    /// main thread's object is running while no coroutine runs, and normal while one does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `thread` names no live thread.
    pub fn thread_status(&self, thread: Handle) -> Result<ThreadStatus, Error> {
        self.heap
            .threads
            .get(thread)
            .map(|object| match object.status {
                Status::Fresh | Status::Suspended(_) => ThreadStatus::Suspended,
                Status::Active if self.running == Some(thread) => ThreadStatus::Running,
                Status::Main if self.running.is_none() => ThreadStatus::Running,
                Status::Active | Status::Main | Status::Paused(_) => ThreadStatus::Normal,
                Status::Dead { .. } => ThreadStatus::Dead,
            })
    }

    /// Returns whether the thread `thread` could yield, as `coroutine.isyieldable` gives it and
    /// PUC-Rio Lua 5.5.1's `lua_isyieldable` finds it: never for the main thread; for a running or
    /// a normal coroutine, when no call that can't yield runs in it, such as a plain call or a
    /// finalizer; and always for a suspended or a dead one.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `thread` names no live thread.
    pub fn is_yieldable(&self, thread: Handle) -> Result<bool, Error> {
        self.heap
            .threads
            .get(thread)
            .map(|object| match object.status {
                Status::Main => false,
                Status::Active if self.running == Some(thread) => self.nny == 0,
                Status::Active | Status::Paused(_) => object.state.nny == 0,
                Status::Fresh | Status::Suspended(_) | Status::Dead { .. } => true,
            })
    }

    /// Returns the main thread's object, a thread that the state makes the first time it is asked
    /// for, and holds a counted reference to until it is dropped, as `coroutine.running` gives it
    /// on the main thread (ADR-0065). A caller that keeps it copies it with [`Heap::increment`].
    ///
    /// The object stands for the main thread: [`Vm::thread_status`] gives
    /// [`ThreadStatus::Running`] for it while no coroutine runs, and [`ThreadStatus::Normal`]
    /// while one does; a resume of it gives `cannot resume non-suspended coroutine`; and a close
    /// of it raises [`Error::CloseMain`], or [`Error::CloseNormal`] from a coroutine.
    ///
    /// # Errors
    ///
    /// Returns [`Error::MemoryLimit`] when the object's 392 bytes would take the heap past its
    /// memory limit, and [`Error::OutOfMemory`] when the system refuses the allocation.
    pub fn main_thread(&mut self) -> Result<Value, Error> {
        match self.main_thread {
            Some(main) => Ok(Value::Thread(main)),
            None => self.heap.create_main_thread().map(|main| {
                self.main_thread = Some(main);
                Value::Thread(main)
            }),
        }
    }

    /// Exchanges the parts of the running thread, in the state's fields, with `state`'s. The count
    /// of nested calls goes into `state` counted from its base, and comes out counted from the
    /// base `state` held.
    fn exchange(&mut self, state: &mut State) {
        mem::swap(&mut self.stack, &mut state.stack);
        mem::swap(&mut self.frames, &mut state.frames);
        mem::swap(&mut self.open, &mut state.open);
        mem::swap(&mut self.to_close, &mut state.to_close);
        mem::swap(&mut self.top, &mut state.top);
        mem::swap(&mut self.protections, &mut state.protections);
        mem::swap(&mut self.levels, &mut state.levels);
        mem::swap(&mut self.waiting, &mut state.waiting);
        mem::swap(&mut self.natives, &mut state.natives);
        mem::swap(&mut self.hook, &mut state.hook);
        self.heap.inherited_hook = (self.hook.mask, self.hook.count);
        mem::swap(&mut self.nny, &mut state.nny);
        mem::swap(&mut self.base, &mut state.base);
        let nested = self.nested.saturating_sub(self.nested_base);
        self.nested = state.nested_base.saturating_add(state.nested);
        state.nested = nested;
        mem::swap(&mut self.nested_base, &mut state.nested_base);
    }

    /// Takes the waiting parts of `thread`, or of the main thread for `None`, out of their place.
    fn take_state(&mut self, thread: Option<Handle>) -> Result<State, Error> {
        match thread {
            None => Ok(mem::take(&mut self.main)),
            Some(thread) => self
                .heap
                .threads
                .get_mut(thread)
                .map(|object| mem::take(&mut object.state)),
        }
    }

    /// Puts `state` in the place of the waiting parts of `thread`, or of the main thread for
    /// `None`.
    fn store_state(&mut self, thread: Option<Handle>, state: State) -> Result<(), Error> {
        match thread {
            None => {
                self.main = state;
                Ok(())
            }
            Some(thread) => self
                .heap
                .threads
                .get_mut(thread)
                .map(|object| object.state = state),
        }
    }

    /// Makes the waiting stack of `thread`, or of the main thread for `None`, at least `len` slots
    /// long, before any part moves, so that a refused allocation changes nothing else.
    fn grow_waiting(&mut self, thread: Option<Handle>, len: usize) -> Result<(), Error> {
        match thread {
            None => self
                .heap
                .with_room(|heap| self.main.stack.ensure(len, &mut heap.meter)),
            Some(thread) => self.heap.with_room(|heap| {
                heap.threads
                    .get_mut(thread)
                    .and_then(|object| object.state.stack.ensure(len, &mut heap.meter))
            }),
        }
    }

    /// Puts `false` and the message of `error` in slot `func` of the running thread's stack, as the
    /// results of the native function's call `call`, whose resume of the coroutine `thread` for
    /// `purpose` was refused, as PUC-Rio's `resume_error` gives them. A function of
    /// `coroutine.wrap` raises the message instead, as [`Vm::wrap_failed`] says, with a counted
    /// reference to the coroutine, since the results overwrite the function's slot, which may hold
    /// the last other one.
    fn refuse(
        &mut self,
        frame: &mut Frame,
        call: Call,
        thread: Handle,
        purpose: Purpose,
        error: Error,
    ) -> Result<Flow, Error> {
        let message = self.error_value(error);
        let kept = if purpose.raises() {
            self.heap.increment(Value::Thread(thread))
        } else {
            Ok(())
        };
        kept.and_then(|()| {
            self.heap
                .with_room(|heap| self.stack.ensure(call.func + 2, &mut heap.meter))
        })
        .and_then(|()| self.put(call.func, Value::Boolean(false)))
        .and_then(|()| self.put(call.func + 1, message))
        .and_then(|()| self.stack.truncate(call.func + 2, &mut self.heap))
        .and_then(|()| {
            if purpose.raises() {
                self.wrap_failed(frame, call, thread, purpose)
            } else {
                Ok(Flow::Returned {
                    func: call.func,
                    first: call.func,
                    count: 2,
                    kind: call.returns,
                })
            }
        })
    }

    /// Resumes the coroutine `thread` with the `pushed` values the native function in slot `func`
    /// pushed last, for the request it made from the running frame `frame`, whose call was of kind
    /// `kind`, as `coroutine.resume` does for [`Purpose::Resume`], and a function of
    /// `coroutine.wrap` for [`Purpose::Wrap`] (ADR-0053, ADR-0065).
    ///
    /// A coroutine that is running or resuming another, the main thread, or a dead coroutine isn't
    /// resumed: the native's results are `false` and PUC-Rio's message, as they are when the
    /// resumer has 200 calls nested, or when the coroutine's stack can't take the values.
    /// Otherwise the resumer's frame waits, the coroutine's count of nested calls starts from the
    /// resumer's plus one, and the coroutine runs: its function is called with the values, or the
    /// yield it waits in returns them.
    pub(super) fn resume_thread(
        &mut self,
        frame: &mut Frame,
        func: usize,
        pushed: usize,
        thread: Handle,
        kind: Kind,
        purpose: Purpose,
    ) -> Result<Flow, Error> {
        let call = Call {
            func,
            returns: kind,
            caller: frame.kind != Kind::Base,
        };
        let found = self
            .heap
            .threads
            .get(thread)
            .map(|object| (object.status, object.state.stack.len()));
        found.and_then(|(status, len)| {
            let start = match status {
                Status::Active | Status::Main | Status::Paused(_) => Err(Error::ResumeNonSuspended),
                Status::Dead { .. } => Err(Error::ResumeDead),
                Status::Fresh => Ok(None),
                Status::Suspended(waiting) => Ok(Some(waiting)),
            }
            .and_then(|start| {
                if self.nested >= MAX_NESTED {
                    Err(Error::CStackOverflow)
                } else if len.saturating_add(pushed) > MAX_SLOTS {
                    Err(Error::ResumeArguments)
                } else {
                    Ok(start)
                }
            });
            match start {
                Ok(start) => self.enter_thread(frame, call, thread, pushed, start, purpose),
                Err(error) => self.refuse(frame, call, thread, purpose, error),
            }
        })
    }

    /// Switches to the coroutine `thread`, which the native function's call `call` resumes for
    /// `purpose` with the `pushed` values it pushed last, and starts it, or returns from the yield
    /// `start` it waits in.
    fn enter_thread(
        &mut self,
        frame: &mut Frame,
        call: Call,
        thread: Handle,
        pushed: usize,
        start: Option<Call>,
        purpose: Purpose,
    ) -> Result<Flow, Error> {
        let resumer = Resumer {
            thread: self.running,
            call,
            purpose,
            memory: false,
        };
        let base = self.nested + 1;
        let first = self.stack.len().saturating_sub(pushed);
        let len = self
            .heap
            .threads
            .get(thread)
            .map_or(0, |object| object.state.stack.len());
        self.grow_waiting(Some(thread), len + pushed)
            .and_then(|()| self.suspend(frame))
            .and_then(|()| self.switch_to(thread, resumer, base, first, len))
            .and_then(|()| match start {
                None => {
                    *frame = Frame::base();
                    self.invoke(frame, 0, pushed, Kind::Coroutine)
                }
                Some(waiting) => self.resume_caller(frame, waiting).map(|()| Flow::Returned {
                    func: waiting.func,
                    first: len,
                    count: pushed,
                    kind: waiting.returns,
                }),
            })
    }

    /// Makes the frame of the Lua function that made the native function's call `waiting` the
    /// running one, or a frame of no function when no Lua function made it.
    fn resume_caller(&mut self, frame: &mut Frame, waiting: Call) -> Result<(), Error> {
        let caller = if waiting.caller {
            self.frames.pop().ok_or(Error::InvalidCode)
        } else {
            Ok(Frame::base())
        };
        caller.map(|caller| *frame = caller)
    }

    /// Switches the running thread to the coroutine `thread`, which `resumer` resumes or closes:
    /// moves the values from slot `first` on of the running thread's stack to slot `at` on of the
    /// coroutine's, which is long enough to hold them, holds a counted reference to the coroutine
    /// while it runs, and exchanges the parts, with the coroutine's count of nested calls starting
    /// from `base`. The running thread's stack then ends at `first`.
    fn switch_to(
        &mut self,
        thread: Handle,
        resumer: Resumer,
        base: usize,
        first: usize,
        at: usize,
    ) -> Result<(), Error> {
        self.heap
            .threads
            .increment(thread)
            .and_then(|()| {
                self.heap.threads.get_mut(thread).map(|object| {
                    object.status = Status::Active;
                    object.resumer = Some(resumer);
                    mem::take(&mut object.state)
                })
            })
            .and_then(|mut state| {
                let moved = (first..self.stack.len())
                    .enumerate()
                    .try_for_each(|(index, slot)| {
                        let value = self.stack.take(slot);
                        state.stack.put(at + index, value, &mut self.heap)
                    });
                let cut = self.stack.truncate(first, &mut self.heap);
                state.nested_base = base;
                self.exchange(&mut state);
                let from = self.running.replace(thread);
                moved.and(cut).and(self.store_state(from, state))
            })
    }

    /// Ends the running coroutine `thread`'s turn and switches back to `resumer`: the resumer's
    /// native function's call gets `lead`, if any, then `given`, as its results, the coroutine's
    /// stack ends at `keep`, and the frame of the Lua function that made the call, if one did,
    /// becomes the running one. A coroutine that gives more values than the resumer's stack can
    /// hold, with `lead` before them, gives `false` and PUC-Rio's `too many results to resume`
    /// instead.
    ///
    /// For a function of `coroutine.wrap`, a `true` lead is left out, and a `false` one goes on as
    /// [`Vm::wrap_failed`] says.
    fn hand_back(
        &mut self,
        frame: &mut Frame,
        thread: Handle,
        resumer: Resumer,
        lead: Option<bool>,
        given: Given,
        keep: usize,
    ) -> Result<Flow, Error> {
        let func = resumer.call.func;
        let head = usize::from(lead.is_some());
        // The values a coroutine gives from its stack stay there when they are too many, and its
        // stack ends at `keep` all the same. A function of `coroutine.wrap` needs the same room as
        // `coroutine.resume`, as PUC-Rio's shared `auxresume` checks it.
        let (lead, given, total) = match given {
            Given::Slots { count, .. } if func.saturating_add(head + count) > MAX_SLOTS => {
                let message = self.error_value(Error::ResumeResults);
                (Some(false), Given::One(message), 2)
            }
            Given::Slots { count, .. } => (lead, given, head + count),
            Given::One(_) => (lead, given, head + 1),
        };
        let (lead, total) = if !resumer.purpose.leads() && lead == Some(true) {
            (None, total - 1)
        } else {
            (lead, total)
        };
        let head = usize::from(lead.is_some());
        self.grow_waiting(resumer.thread, func + total)
            .and_then(|()| self.take_state(resumer.thread))
            .and_then(|mut state| {
                let led = lead.map_or(Ok(()), |lead| {
                    state.stack.put(func, Value::Boolean(lead), &mut self.heap)
                });
                let placed = match given {
                    Given::Slots { first, count } => (0..count).try_for_each(|index| {
                        let value = self.stack.take(first + index);
                        state.stack.put(func + head + index, value, &mut self.heap)
                    }),
                    Given::One(value) => state.stack.put(func + head, value, &mut self.heap),
                };
                let ended = state.stack.truncate(func + total, &mut self.heap);
                let kept = self.stack.truncate(keep, &mut self.heap);
                self.exchange(&mut state);
                self.running = resumer.thread;
                led.and(placed)
                    .and(ended)
                    .and(kept)
                    .and(self.store_state(Some(thread), state))
            })
            .and_then(|()| self.resume_caller(frame, resumer.call))
            .and_then(|()| match (resumer.purpose, lead) {
                (Purpose::Task(_), Some(false)) => {
                    // A task's coroutine closed itself, and its close failed: the host gets the
                    // close's error, as it gets an error that ends the coroutine.
                    let value = self.stack.take(func + 1);
                    self.heap
                        .release(Value::Thread(thread))
                        .and(Err(Error::Value(value)))
                }
                // The reference the switch held passes to the call that goes on, since the results
                // overwrote the slot of the function, which may have held the last other one.
                (purpose, Some(false)) if purpose.raises() => {
                    self.wrap_failed(frame, resumer.call, thread, resumer.purpose)
                }
                _ => self
                    .heap
                    .release(Value::Thread(thread))
                    .map(|()| Flow::Returned {
                        func,
                        first: func,
                        count: total,
                        kind: resumer.call.returns,
                    }),
            })
    }

    /// Goes on with the call `call` of a function that `coroutine.wrap` made, whose resume of the
    /// coroutine `thread`, or whose close of it, for `purpose`, failed with the error's value in
    /// slot `call.func + 1`, as PUC-Rio Lua 5.5.1's `auxwrap` does (ADR-0065). A coroutine that an
    /// error ended, which keeps the error, is closed first, as [`Purpose::WrapClose`], and its
    /// close's error is raised instead. The value raised is a string with the chunk and line of the
    /// Lua function running `frame`, which called the function, and `: ` before it, as
    /// `luaL_where(L, 1)` writes them, unless it is the error of a close whose last error was a
    /// memory error, or the function's caller isn't a Lua function; a value of any other type is
    /// raised as it is. The call holds a counted reference to the coroutine, which this releases.
    fn wrap_failed(
        &mut self,
        frame: &mut Frame,
        call: Call,
        thread: Handle,
        purpose: Purpose,
    ) -> Result<Flow, Error> {
        let value = self.stack.take(call.func + 1);
        let found = self.heap.threads.get(thread).map(|object| {
            let memory = matches!(object.status, Status::Dead { memory: true });
            (object.error.is_some(), memory)
        });
        found.and_then(|(erred, memory)| {
            if erred {
                // The close holds a reference of its own while it runs.
                let closed = self
                    .heap
                    .release(value)
                    .and_then(|()| self.close_waiting(frame, call, thread, Purpose::WrapClose));
                let released = self.heap.release(Value::Thread(thread));
                closed.and_then(|flow| released.map(|()| flow))
            } else {
                let released = self.heap.release(Value::Thread(thread));
                let raised = if memory && purpose == Purpose::WrapClose {
                    Ok(value)
                } else {
                    self.locate(frame, value)
                };
                released
                    .and(raised)
                    .and_then(|value| Err(Error::Value(value)))
            }
        })
    }

    /// Returns `value`, a counted reference it takes over, as an error's value raised in the
    /// running frame `frame`'s call of a native function: a string with the chunk and line of the
    /// Lua function running `frame` and `: ` before it, as PUC-Rio's `luaL_where(L, 1)` writes
    /// them, or `value` itself when it isn't a string or `frame` is no Lua function's.
    fn locate(&mut self, frame: &Frame, value: Value) -> Result<Value, Error> {
        let position = position_at_level(&self.heap, &self.frames, frame, 1);
        match (value, position) {
            (Value::String(handle), Some(position)) => {
                let line = position.line.unwrap_or_default();
                let text = self.heap.string_bytes(handle).map(|bytes| {
                    [
                        position.chunk(),
                        format!(":{line}: ").into_bytes(),
                        bytes.to_vec(),
                    ]
                    .concat()
                });
                let located = text.and_then(|text| self.heap.create_string(&text));
                self.heap.release(value).and(located)
            }
            _ => Ok(value),
        }
    }

    /// Suspends the running coroutine with the `pushed` values the native function in slot `func`
    /// pushed last, for the request it made from the running frame `frame`, whose call was of kind
    /// `kind`, as `coroutine.yield` does: the resumer's native function returns `true` and the
    /// values, and the next resume's values become this native's results.
    ///
    /// # Errors
    ///
    /// Returns [`Error::YieldOutsideCoroutine`] on the main thread, and
    /// [`Error::YieldAcrossBoundary`] while a call that can't yield runs in the coroutine, as
    /// PUC-Rio's `lua_yieldk` raises them.
    pub(super) fn yield_values(
        &mut self,
        frame: &mut Frame,
        func: usize,
        pushed: usize,
        kind: Kind,
    ) -> Result<Flow, Error> {
        let Some(thread) = self.running else {
            return Err(Error::YieldOutsideCoroutine);
        };
        if self.nny > 0 {
            return Err(Error::YieldAcrossBoundary);
        }
        let call = Call {
            func,
            returns: kind,
            caller: frame.kind != Kind::Base,
        };
        let first = self.stack.len().saturating_sub(pushed);
        self.suspend(frame)
            .and_then(|()| {
                self.heap.threads.get_mut(thread).map(|object| {
                    object.status = Status::Suspended(call);
                    object.resumer.take()
                })
            })
            .and_then(|resumer| resumer.ok_or(Error::InvalidCode))
            .and_then(|resumer| {
                self.hand_back(
                    frame,
                    thread,
                    resumer,
                    Some(true),
                    Given::Slots {
                        first,
                        count: pushed,
                    },
                    first,
                )
            })
    }

    /// Ends the running coroutine, whose function returned the `count` values from slot `func`: it
    /// is dead, and its resumer's native function returns `true` and the values.
    pub(super) fn end_coroutine(
        &mut self,
        frame: &mut Frame,
        func: usize,
        count: usize,
    ) -> Result<Flow, Error> {
        self.ended_turn().and_then(|(thread, resumer)| {
            self.hand_back(
                frame,
                thread,
                resumer,
                Some(true),
                Given::Slots { first: func, count },
                0,
            )
        })
    }

    /// Marks the running coroutine dead, and returns it with the thread that resumed it.
    fn ended_turn(&mut self) -> Result<(Handle, Resumer), Error> {
        self.running
            .ok_or(Error::InvalidCode)
            .and_then(|thread| {
                self.heap.threads.get_mut(thread).map(|object| {
                    let resumer = object.resumer.take();
                    object.status = Status::Dead {
                        memory: resumer.is_some_and(|resumer| resumer.memory),
                    };
                    (thread, resumer)
                })
            })
            .and_then(|(thread, resumer)| {
                resumer
                    .ok_or(Error::InvalidCode)
                    .map(|resumer| (thread, resumer))
            })
    }

    /// Ends the running coroutine `thread` with `error`, which no protected call in it caught: it is
    /// dead, it keeps its frames, its open cells, its `<close>` variables, and a copy of the
    /// error's value for `close`, and its resumer's native function returns `false` and the
    /// error's value, with `nil` replaced by `<no error object>`, as PUC-Rio's `luaG_errormsg`
    /// replaces it. A task's coroutine passes the error to the host instead, as
    /// [`Vm::fail_task`] does.
    pub(super) fn kill(
        &mut self,
        frame: &mut Frame,
        thread: Handle,
        error: Error,
    ) -> Result<Flow, Error> {
        let memory = matches!(error, Error::OutOfMemory);
        if self.is_task(thread) {
            return self.fail_task(frame, thread, memory, error);
        }
        let value = self.error_value(error);
        let value = self.no_object(value);
        // The frame the error stopped stays a level of the dead coroutine's stack (ADR-0072).
        if let Err(error) = self.suspend(frame) {
            return self.heap.release(value).and(Err(error));
        }
        self.heap
            .increment(value)
            .and_then(|()| {
                self.heap.threads.get_mut(thread).map(|object| {
                    object.status = Status::Dead { memory };
                    object.error = Some(value);
                    object.resumer.take()
                })
            })
            .and_then(|resumer| resumer.ok_or(Error::InvalidCode))
            .and_then(|resumer| {
                self.hand_back(
                    frame,
                    thread,
                    resumer,
                    Some(false),
                    Given::One(value),
                    usize::MAX,
                )
            })
    }

    /// Ends the running coroutine `thread`, a task's, with `error`, which no protected call in it
    /// caught, as [`Vm::kill`] ends any other: it is dead, and keeps what a coroutine that an error
    /// ended keeps, its copy of the error's value with a counted reference of its own. The host's
    /// call that resumed it then ends with `error` itself, which keeps its position and hint, as
    /// an error that ends a host's call does. `memory` says whether it is a memory error.
    fn fail_task(
        &mut self,
        frame: &mut Frame,
        thread: Handle,
        memory: bool,
        error: Error,
    ) -> Result<Flow, Error> {
        let copy = match &error {
            Error::Value(value) => self.heap.increment(*value).map(|()| *value),
            other => Ok(self.error_value(other.clone())),
        };
        copy.and_then(|copy| {
            let copy = self.no_object(copy);
            self.heap.threads.get_mut(thread).map(|object| {
                object.status = Status::Dead { memory };
                object.error = Some(copy);
                object.resumer.take()
            })
        })
        .and_then(|resumer| resumer.ok_or(Error::InvalidCode))
        .and_then(|resumer| {
            self.hand_back(
                frame,
                thread,
                resumer,
                None,
                Given::Slots { first: 0, count: 0 },
                usize::MAX,
            )
        })
        .and(Err(error))
    }

    /// Returns `value`, an error's value, or the string `<no error object>` in place of `nil`, as
    /// PUC-Rio's `luaG_errormsg` replaces it: `nil` again when the system refuses the string.
    fn no_object(&mut self, value: Value) -> Value {
        match value {
            Value::Nil => self
                .heap
                .create_string(b"<no error object>")
                .unwrap_or(Value::Nil),
            value => value,
        }
    }

    /// Returns whether `thread` is a task's coroutine that the host resumed and that hasn't yielded
    /// or ended since: one whose resumer's purpose is [`Purpose::Task`].
    pub(super) fn is_task(&self, thread: Handle) -> bool {
        self.heap.threads.get(thread).is_ok_and(|object| {
            object
                .resumer
                .is_some_and(|resumer| matches!(resumer.purpose, Purpose::Task(_)))
        })
    }

    /// Closes the coroutine `thread` for the request that the native function in slot `func` made
    /// from the running frame `frame`, whose call was of kind `kind`, as `coroutine.close` does: the
    /// coroutine's frames are left, the cells of their locals close, and its pending `<close>`
    /// variables close one at a time, the last opened first, each `__close` getting the error that
    /// ended the coroutine, or `nil`. An error in a `__close` replaces the error for the rest. The
    /// native's results are then `true`, or `false` and the error, and the coroutine is dead.
    ///
    /// Closing the running coroutine ends it the same way, and its resumer's native function gets
    /// the results.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CloseNormal`] for a coroutine that resumed the running one, or for the main
    /// thread while a coroutine runs, [`Error::CloseMain`] for the main thread while it runs, and
    /// [`Error::YieldAcrossBoundary`] for the running coroutine while a loop of the interpreter
    /// that a host's call, a finalizer, or a plain call started runs in it, which a close can't
    /// leave.
    pub(super) fn close_thread(
        &mut self,
        frame: &mut Frame,
        func: usize,
        thread: Handle,
        kind: Kind,
    ) -> Result<Flow, Error> {
        let call = Call {
            func,
            returns: kind,
            caller: frame.kind != Kind::Base,
        };
        let status = self.heap.threads.get(thread).map(|object| object.status);
        status.and_then(|status| match status {
            Status::Main if self.running.is_some() => Err(Error::CloseNormal),
            Status::Main => Err(Error::CloseMain),
            Status::Active if self.running != Some(thread) => Err(Error::CloseNormal),
            // A paused task's coroutine is in the middle of its run, as a normal one is.
            Status::Paused(_) => Err(Error::CloseNormal),
            Status::Active if self.base.is_some() => Err(Error::YieldAcrossBoundary),
            Status::Active => self.begin_close(frame, None),
            Status::Fresh | Status::Suspended(_) | Status::Dead { .. } => {
                self.close_waiting(frame, call, thread, Purpose::Close)
            }
        })
    }

    /// Switches to the coroutine `thread`, which is suspended or dead, for the native function's
    /// call `call`, which closes it for `purpose`, and starts closing it with the error that ended
    /// it, if it keeps one.
    fn close_waiting(
        &mut self,
        frame: &mut Frame,
        call: Call,
        thread: Handle,
        purpose: Purpose,
    ) -> Result<Flow, Error> {
        let base = self.nested;
        let first = self.stack.len();
        let status = self.heap.threads.get(thread).map(|object| object.status);
        status
            .and_then(|status| {
                let resumer = Resumer {
                    thread: self.running,
                    call,
                    purpose,
                    memory: matches!(status, Status::Dead { memory: true }),
                };
                self.suspend(frame)
                    .and_then(|()| self.switch_to(thread, resumer, base, first, 0))
            })
            .and_then(|()| {
                self.heap
                    .threads
                    .get_mut(thread)
                    .map(|object| object.error.take())
            })
            .and_then(|error| self.begin_close(frame, error))
    }

    /// Notes `error`, which the protected call around a closing coroutine's `<close>` variables
    /// caught, as the close's last error, so that a function of `coroutine.wrap` that closes it
    /// knows whether that error is a memory error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidCode`] when no coroutine with a resumer runs, which only a bug can
    /// cause: only a coroutine's close makes that protected call.
    pub(super) fn note_close_error(&mut self, error: &Error) -> Result<(), Error> {
        let memory = matches!(error, Error::OutOfMemory);
        self.running
            .ok_or(Error::InvalidCode)
            .and_then(|thread| self.heap.threads.get_mut(thread))
            .and_then(|object| object.resumer.as_mut().ok_or(Error::InvalidCode))
            .map(|resumer| resumer.memory = memory)
    }

    /// Starts closing the running coroutine, which `error`, a counted reference it takes over, if
    /// any, ended: abandons its frames and protected calls, puts the error's value, or `nil`, in
    /// slot 0, below every local, closes the cells of its locals, drops its comparisons, and sets up
    /// a protected call of its own around the `<close>` variables, which can't yield, so that an
    /// error in a `__close` is caught and replaces the error, as PUC-Rio's `luaD_closeprotected`
    /// does. The protected call ends with [`Kind::Closing`].
    fn begin_close(&mut self, frame: &mut Frame, error: Option<Value>) -> Result<Flow, Error> {
        self.frames.clear();
        self.natives.clear();
        self.protections.clear();
        *frame = Frame::base();
        let protection = Protection::closing(error.is_some());
        self.heap
            .with_room(|heap| self.stack.ensure(1, &mut heap.meter))
            .and_then(|()| self.put(0, error.unwrap_or(Value::Nil)))
            .and_then(|()| {
                self.heap.with_room(|heap| {
                    meter::reserve(
                        &mut self.protections,
                        1,
                        MAX_SLOTS,
                        PROTECTION_CHARGE,
                        &mut heap.meter,
                    )
                })
            })
            .and_then(|()| {
                self.protections.push(protection);
                self.nested = self.nested_base + 1;
                self.nny = 1;
                self.abandon_comparisons(0)
            })
            .and_then(|()| self.close(1))
            .map(|()| Flow::Unwind)
    }

    /// Ends the close of the running coroutine, whose results, `true`, or `false` and the error,
    /// are the `count` values at slot 0: it is dead, and the native function's call that closed it,
    /// or that resumed it when it closed itself, gets them, as [`Vm::hand_back`] gives them for
    /// its purpose. A coroutine that closed itself and failed keeps the error for a later `close`,
    /// as PUC-Rio's does.
    pub(super) fn end_close(&mut self, frame: &mut Frame, count: usize) -> Result<Flow, Error> {
        let failed = self.stack.get(0) == Value::Boolean(false);
        let error = self.stack.get(1);
        self.ended_turn().and_then(|(thread, resumer)| {
            let kept = if failed && !resumer.purpose.closes() {
                self.heap.increment(error).and_then(|()| {
                    self.heap
                        .threads
                        .get_mut(thread)
                        .map(|object| object.error = Some(error))
                })
            } else {
                Ok(())
            };
            kept.and_then(|()| {
                self.hand_back(
                    frame,
                    thread,
                    resumer,
                    Some(!failed),
                    Given::Slots {
                        first: 1,
                        count: count.saturating_sub(1),
                    },
                    0,
                )
            })
        })
    }

    /// Switches back from every coroutine that runs above the thread `start`, which an internal
    /// error stopped, leaving each dead, so that the error reaches the host with `start` running.
    pub(super) fn abandon_threads(&mut self, start: Option<Handle>) {
        while let Some(thread) = self.running.filter(|&thread| Some(thread) != start) {
            let resumer = self.heap.threads.get_mut(thread).ok().and_then(|object| {
                object.status = Status::Dead { memory: false };
                object.resumer.take()
            });
            // A running coroutine always has a resumer; without one, the switch goes to `start`,
            // which ends the loop.
            let to = resumer.map_or(start, |resumer| resumer.thread);
            let taken = self.take_state(to);
            self.running = to;
            // An internal error already stopped the run, and the switch can fail only on another
            // stale handle, which leaves nothing more to undo.
            let _ = taken.and_then(|mut state| {
                self.exchange(&mut state);
                self.store_state(Some(thread), state)
                    .and(self.heap.release(Value::Thread(thread)))
            });
        }
    }

    /// Returns the task's coroutine that a pause would stop now, when the call's instruction budget
    /// ran out before the running thread's next instruction, or `None` when no pause can fall here.
    ///
    /// A pause can fall only in a coroutine that the host resumed with [`OnLimit::Pause`], or in a
    /// coroutine that it resumed in turn, through any number of coroutines between them, when no
    /// call that can't yield runs in any of them: the interpreter's loop that runs the instruction
    /// is then the host's call's own, and nothing that runs Rust code waits in the middle of it.
    pub(super) fn pausing(&self) -> Option<Handle> {
        let mut thread = self.running;
        let mut nny = self.nny;
        while let Some(current) = thread.filter(|_| nny == 0) {
            let resumer = self
                .heap
                .threads
                .get(current)
                .ok()
                .and_then(|object| object.resumer);
            if let Some(Purpose::Task(on_limit)) = resumer.map(|resumer| resumer.purpose) {
                return (on_limit == OnLimit::Pause).then_some(current);
            }
            thread = resumer.and_then(|resumer| resumer.thread);
            nny = thread
                .and_then(|next| self.heap.threads.get(next).ok())
                .map_or(0, |object| object.state.nny);
        }
        None
    }

    /// Pauses the task whose coroutine is `task`, which [`Vm::pausing`] found, before the running
    /// frame `frame`'s next instruction: the frame waits on top of the running thread's list of
    /// frames, the running thread's parts wait in its object, as those of each coroutine between it
    /// and `task` do, and `task` notes which thread ran. Then the host's call that resumed `task`
    /// ends with no results, and its loop stops.
    pub(super) fn pause(
        &mut self,
        frame: &mut Frame,
        task: Handle,
    ) -> Result<Option<usize>, Error> {
        let top = self.running.unwrap_or(task);
        self.suspend(frame)
            .and_then(|()| {
                self.heap.threads.get_mut(task).map(|object| {
                    object.status = Status::Paused(top);
                    object.resumer.take()
                })
            })
            .and_then(|resumer| resumer.ok_or(Error::InvalidCode))
            .and_then(|resumer| {
                self.take_state(resumer.thread)
                    .and_then(|mut state| {
                        self.exchange(&mut state);
                        self.running = resumer.thread;
                        self.store_state(Some(top), state)
                    })
                    .and_then(|()| self.resume_caller(frame, resumer.call))
                    .map(|()| resumer.call)
            })
            .and_then(|call| {
                self.proceed(
                    frame,
                    Flow::Returned {
                        func: call.func,
                        first: call.func,
                        count: 0,
                        kind: call.returns,
                    },
                )
            })
    }

    /// Starts the host's resume of the coroutine `thread`, whose function is in slot `func` with
    /// the `pushed` values after it, for `on_limit`: goes on with a task that a pause stopped, as
    /// [`Vm::go_on`] does, and otherwise resumes it as [`Vm::resume_thread`] does.
    pub(super) fn start_task(
        &mut self,
        frame: &mut Frame,
        func: usize,
        pushed: usize,
        thread: Handle,
        on_limit: OnLimit,
    ) -> Result<Flow, Error> {
        let purpose = Purpose::Task(on_limit);
        match self.heap.threads.get(thread).map(|object| object.status) {
            Ok(Status::Paused(top)) => self.go_on(frame, func, pushed, thread, top, purpose),
            _ => self.resume_thread(frame, func, pushed, thread, Kind::Host, purpose),
        }
    }

    /// Goes on with the task whose coroutine `task` a pause stopped, for the host's resume in slot
    /// `func`, which pushed `pushed` values: no instruction waits for them, so they are dropped.
    /// The task's resumer becomes the host's call, its count of nested calls starts from the host's
    /// plus one, as a resume's does, and the thread that ran when it paused, `top`, runs again from
    /// the frame on top of its list. The coroutines between them wait as they did.
    fn go_on(
        &mut self,
        frame: &mut Frame,
        func: usize,
        pushed: usize,
        task: Handle,
        top: Handle,
        purpose: Purpose,
    ) -> Result<Flow, Error> {
        let resumer = Resumer {
            thread: self.running,
            call: Call {
                func,
                returns: Kind::Host,
                caller: false,
            },
            purpose,
            memory: false,
        };
        let base = self.nested + 1;
        let first = self.stack.len().saturating_sub(pushed);
        self.stack
            .truncate(first, &mut self.heap)
            .and_then(|()| {
                self.heap.threads.get_mut(task).map(|object| {
                    object.status = Status::Active;
                    object.resumer = Some(resumer);
                    object.state.nested_base = base;
                })
            })
            .and_then(|()| self.take_state(Some(top)))
            .and_then(|mut state| {
                self.exchange(&mut state);
                let from = self.running.replace(top);
                self.store_state(from, state)
            })
            .and_then(|()| self.frames.pop().ok_or(Error::InvalidCode))
            .map(|running| {
                *frame = running;
                Flow::Run
            })
    }

    /// Starts the host's close of the coroutine `thread`, whose slot is `func`, as
    /// `coroutine.close` closes one, for [`Vm::close_coroutine`]. A task that a pause stopped is
    /// closed as a suspended coroutine is, once each coroutine it resumed and that hasn't yielded
    /// back is left dead, as an internal error leaves one: each keeps its frames and its pending
    /// `<close>` variables, and none of them runs.
    pub(super) fn start_close(
        &mut self,
        frame: &mut Frame,
        func: usize,
        thread: Handle,
    ) -> Result<Flow, Error> {
        match self.heap.threads.get(thread).map(|object| object.status) {
            Ok(Status::Paused(top)) => {
                let call = Call {
                    func,
                    returns: Kind::Host,
                    caller: false,
                };
                self.abandon_paused(top)
                    .and_then(|()| self.close_waiting(frame, call, thread, Purpose::Close))
            }
            _ => self.close_thread(frame, func, thread, Kind::Host),
        }
    }

    /// Leaves the task whose coroutine a pause stopped dead, with `top` the thread that ran then,
    /// and each coroutine between them: each drops the counted reference its switch held, and none
    /// keeps an error.
    fn abandon_paused(&mut self, top: Handle) -> Result<(), Error> {
        let mut next = Some(top);
        let mut left = Ok(());
        // The pause took `task`'s resumer, so the walk up the resumers ends there.
        while let Some(thread) = next {
            let resumer = self.heap.threads.get_mut(thread).ok().and_then(|object| {
                object.status = Status::Dead { memory: false };
                object.resumer.take()
            });
            next = resumer.and_then(|resumer| resumer.thread);
            left = left.and(self.heap.release(Value::Thread(thread)));
        }
        left
    }
}
