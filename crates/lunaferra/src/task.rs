//! Scripts that wait on the host (ADR-0037): [`Yield`], which a Rust function returns to suspend
//! the coroutine that called it, and [`Task`], a function in a coroutine of its own that
//! [`Lua::spawn`] makes and the host runs with [`Task::resume`], each resume ending with a
//! [`Poll`]. It is a module of its own because a task, unlike a handle, is something the host
//! runs, and it closes its coroutine when it is dropped.

use std::rc::Rc;

use lunaferra_vm::{OnLimit, Resumed, Vm};

use crate::error::{Fault, convert};
use crate::multi::{counted_all, owned_all, release_all};
use crate::state::{Shared, State};
use crate::{
    Error, FromLuaMulti, IntoLuaMulti, Lua, Thread, Type, TypeInfoMulti, Types, Value, Values,
};

/// Values that a Rust function returns to suspend the coroutine that called it, as
/// `coroutine.yield` suspends one: the resume that ran the coroutine gets them, and the function's
/// call returns the values of the next resume (ADR-0037: scripts that wait on the host).
///
/// `T` is any [`IntoLuaMulti`] type: one value, a tuple of them, `()`, or a
/// [`Variadic`](crate::Variadic). A function that returns `Yield` called where no coroutine can
/// yield raises PUC-Rio Lua 5.5.1's errors: `attempt to yield from outside a coroutine` on the main
/// thread, as in a call from the host, and `attempt to yield across a C-call boundary` inside a
/// call that a native function makes, such as a `table.sort` comparator's.
///
/// ```
/// use lunaferra::{Error, Lua, Options, Poll, Value, Yield};
///
/// # fn main() -> Result<(), Error> {
/// let mut lua = Lua::new(Options::default())?;
/// let wait = lua.create_function(|_, seconds: f64| Ok(Yield(seconds)))?;
/// lua.globals()?.raw_set(&mut lua, "wait", wait)?;
/// let script = lua.load("local n = wait(0.5) return n * 2").into_function()?;
/// let mut task = lua.spawn(&script, ())?;
/// // The script waits, and the host gets the seconds that `wait` yielded.
/// assert_eq!(task.resume(&mut lua, ())?, Poll::Yielded(Value::Float(0.5)));
/// // The host resumes it with a value, which `wait` returns.
/// assert_eq!(task.resume(&mut lua, 21)?, Poll::Done(Value::Integer(42)));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Yield<T>(pub T);

impl<T> TypeInfoMulti for Yield<T> {
    /// Returns the types of the values that the function's call returns: any values, since they are
    /// the ones the next resume gives.
    fn type_info_multi() -> Types {
        Types::new(Vec::new(), Some(Type::Any))
    }
}

impl<T: IntoLuaMulti> IntoLuaMulti for Yield<T> {
    const YIELDS: bool = true;

    fn into_lua_multi<S: State>(self, lua: &mut S) -> Result<Vec<Value>, Error> {
        self.0.into_lua_multi(lua)
    }
}

/// What a resume of a [`Task`] ended with: the task yielded, returned, failed, or ran out of its
/// call's instruction budget.
#[derive(Clone, Debug, PartialEq)]
pub enum Poll<R> {
    /// The task yielded these values, converted into `R`, and waits for the next resume: a Rust
    /// function returned [`Yield`], or the script called `coroutine.yield`.
    Yielded(R),
    /// The task's function returned these values, converted into `R`. The task is done.
    Done(R),
    /// An error that nothing in the task caught ended it: a
    /// [`RuntimeError`](crate::RuntimeError), with its location and hint, [`Error::Memory`], or
    /// [`Error::Limit`] for a limit that stopped it. The task is done.
    Failed(Error),
    /// The call's instruction budget ran out between two instructions of a task that
    /// [`Task::pause_on_limit`] made pause, and the task waits to go on from the instruction it
    /// stopped before.
    OutOfBudget,
}

impl Poll<Vec<Value>> {
    /// Returns the poll with its values converted into `R`, in `lua`.
    fn convert<R: FromLuaMulti>(self, lua: &mut Lua) -> Result<Poll<R>, Error> {
        match self {
            Self::Yielded(values) => {
                R::from_lua_multi(&mut Values::new(values), lua).map(Poll::Yielded)
            }
            Self::Done(values) => R::from_lua_multi(&mut Values::new(values), lua).map(Poll::Done),
            Self::Failed(error) => Ok(Poll::Failed(error)),
            Self::OutOfBudget => Ok(Poll::OutOfBudget),
        }
    }
}

/// A function that runs in a coroutine of its own, which the host resumes until it ends:
/// [`Lua::spawn`] makes one, and [`Task::resume`] runs it until it yields, returns, or fails, or
/// until the call's instruction budget runs out (ADR-0037: scripts that wait on the host).
///
/// A task has no lifetime, as a handle has none (ADR-0034), so a host keeps it wherever it likes,
/// such as in a list of the scripts that wait for the next frame. Dropping it closes its coroutine
/// at the state's next operation, as `coroutine.close` closes one: its pending `<close>` variables
/// close, the last opened first, and the errors of the close are dropped. A task dropped after its
/// state closes nothing.
///
/// A script reaches the task's coroutine with `coroutine.running`, and can resume or close it as
/// any other; [`Task::resume`] then gives the error `coroutine.resume` would.
#[derive(Debug)]
#[must_use = "a task does nothing until `resume` runs it"]
pub struct Task {
    /// The task's coroutine.
    thread: Thread,
    /// The values [`Lua::spawn`] got, which the first resume passes before its own.
    args: Vec<Value>,
    /// What the task does when a call's instruction budget runs out inside it.
    on_limit: OnLimit,
}

impl Task {
    /// Returns a task that runs the coroutine `thread`, whose first resume passes `args` first,
    /// and that stops when a call's instruction budget runs out.
    pub(crate) const fn new(thread: Thread, args: Vec<Value>) -> Self {
        Self {
            thread,
            args,
            on_limit: OnLimit::Stop,
        }
    }

    /// Returns the task, made to pause when a call's instruction budget runs out inside it, in
    /// place of the limit's error: the resume gives [`Poll::OutOfBudget`], and the next one goes on
    /// from the instruction it stopped before, with that call's budget. A script that runs a slice
    /// at a time this way prints what it would print in one call with no limit.
    ///
    /// A pause falls only between two instructions of the task, or of a coroutine it resumed, that
    /// no call that can't yield runs inside. So the budget still stops the task with
    /// [`Error::Limit`] when it runs out inside a library function's own work, such as a long
    /// `string.rep`, or inside a call that a native function makes, a finalizer, a message handler,
    /// or the `__close` calls of an error or a close. The memory limit stops it too.
    ///
    /// ```
    /// use lunaferra::{Error, Limits, Lua, Options, Poll};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default().limits(Limits::default().instructions(100)))?;
    /// let script = lua
    ///     .load("local n = 0 for i = 0, 1000 do n = n + i end return n")
    ///     .into_function()?;
    /// let mut task = lua.spawn(&script, ())?.pause_on_limit();
    /// // Each call runs at most 100 instructions, so the loop takes several.
    /// let mut slices = 1;
    /// let sum: i64 = loop {
    ///     match task.resume(&mut lua, ())? {
    ///         Poll::OutOfBudget => slices += 1,
    ///         Poll::Done(sum) => break sum,
    ///         other => return Err(Error::runtime(format!("unexpected {other:?}"))),
    ///     }
    /// };
    /// assert_eq!(sum, 499_500);
    /// assert!(slices > 10);
    /// # Ok(())
    /// # }
    /// ```
    pub fn pause_on_limit(mut self) -> Self {
        self.on_limit = OnLimit::Pause;
        self
    }

    /// Resumes the task with `args` and returns what the resume ended with, its values converted
    /// into `R`, as [`FromLuaMulti`] describes.
    ///
    /// The first resume calls the task's function with the values [`Lua::spawn`] got, then these.
    /// A later one returns them from the yield the task waits in: from a Rust function's call that
    /// returned [`Yield`], or from `coroutine.yield`. A task that paused goes on from where it
    /// stopped, and the values are dropped, since nothing waits for them. Each resume is a call
    /// from the host, with an instruction budget of its own, as
    /// [`Function::call`](crate::Function::call) is, and a failure in the task, a limit's
    /// included, is [`Poll::Failed`].
    ///
    /// # Errors
    ///
    /// Returns, without running the task, a [`RuntimeError`](crate::RuntimeError) with the message
    /// `cannot resume dead coroutine` once the task is done, and `cannot resume non-suspended
    /// coroutine` while another task that resumed its coroutine is paused. Returns
    /// [`Error::StateDropped`] or [`Error::WrongState`] when the task or an argument isn't of
    /// `lua`'s state, [`Error::Limit`] when a limit stops a finalizer after the task yields or
    /// returns, which drops its values, [`Error::FromLua`] when `R` can't hold them, and
    /// [`Error::Internal`] for code that breaks the bytecode's rules, which leaves the task done.
    pub fn resume<A: IntoLuaMulti, R: FromLuaMulti>(
        &mut self,
        lua: &mut Lua,
        args: A,
    ) -> Result<Poll<R>, Error> {
        args.into_lua_multi(lua)
            .and_then(|args| lua.enter(|shared, vm| self.run(shared, vm, &args)))
            .and_then(|poll| poll.convert(lua))
    }

    /// Resumes the task's coroutine in `vm`, the VM of the state that `shared` links to, with the
    /// values that wait for the first resume and `args`, and returns what the resume ended with.
    fn run(
        &mut self,
        shared: &Rc<Shared>,
        vm: &mut Vm,
        args: &[Value],
    ) -> Result<Poll<Vec<Value>>, Fault> {
        let given: Vec<Value> = self.args.iter().chain(args).cloned().collect();
        self.thread
            .0
            .handle_in(shared)
            .and_then(|thread| {
                counted_all(shared, vm.heap_mut(), &given).and_then(|counted| {
                    // The values the task was spawned with go to the first resume, whatever it
                    // ends with.
                    self.args.clear();
                    let resumed = vm.resume_coroutine(thread, &counted, self.on_limit);
                    release_all(vm.heap_mut(), counted)
                        .and(resumed)
                        .map_err(Fault::Vm)
                })
            })
            .and_then(|resumed| {
                let heap = vm.heap_mut();
                match resumed {
                    Resumed::Yielded(values) => owned_all(shared, heap, values).map(Poll::Yielded),
                    Resumed::Returned(values) => owned_all(shared, heap, values).map(Poll::Done),
                    Resumed::Failed(error) => Ok(Poll::Failed(convert(shared, heap, error))),
                    Resumed::Paused => Ok(Poll::OutOfBudget),
                }
            })
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // The VM may be running a script now, so the state closes the coroutine at its next
        // operation from the host.
        if let Some(shared) = self.thread.0.state() {
            shared.close(self.thread.clone());
        }
    }
}
