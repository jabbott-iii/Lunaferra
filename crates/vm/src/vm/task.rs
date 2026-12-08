//! The host's resumes and closes of coroutines: [`Vm::resume_coroutine`], which runs a coroutine as
//! a call from the host and can pause it when the call's instruction budget runs out, and
//! [`Vm::close_coroutine`] (ADR-0037: scripts that wait on the host). It is a module of its own
//! because these calls start from the host, as [`Vm::call`] does, where `coroutine.resume` and
//! `coroutine.close` are requests of a native function's call inside a script.

use super::Vm;
use super::thread::{OnLimit, Resumed, Status};
use crate::stack::MAX_SLOTS;
use crate::{Error, Handle, Value};

impl Vm {
    /// Resumes the coroutine `thread` with `arguments`, which the call borrows, as a call from the
    /// host: it runs until it yields, returns, or fails, or until the call's instruction budget
    /// runs out, which stops it or pauses it as `on_limit` says, and the call ends with
    /// [`Resumed`] (ADR-0037: scripts that wait on the host).
    ///
    /// The coroutine's function gets the arguments at the first resume, and the yield it waits in
    /// returns them at a later one, as at `coroutine.resume`. A coroutine that a pause stopped goes
    /// on from the instruction it stopped before, and the arguments are dropped, since no
    /// instruction waits for them. The call starts an instruction budget of its own, as
    /// [`Vm::call`] does, and its finalizers run before it returns, unless the budget ran out: a
    /// pause, as a limit's error does, holds them for the next collection (ADR-0059).
    ///
    /// An error that ends the coroutine is [`Resumed::Failed`], with its position and its hint, as
    /// [`Vm::call`] returns an error that ends a call: the VM works out a hint for an error that no
    /// protected call in the coroutine catches.
    ///
    /// # Errors
    ///
    /// Returns, without running the coroutine, [`Error::ResumeNonSuspended`] for the main thread's
    /// object, [`Error::ResumeDead`] for a dead coroutine, and [`Error::ResumeArguments`] when the
    /// coroutine's stack can't take the arguments, as `coroutine.resume` refuses them. Returns
    /// [`Error::StaleHandle`] when `thread` or an argument names no live object, and
    /// [`Error::InvalidCode`] when the code breaks the bytecode's rules, which leaves the coroutine
    /// dead. A limit that stops a finalizer after the coroutine yields or returns replaces the
    /// call's outcome, as it does for [`Vm::call`], and the values are released.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, Limits, OnLimit, Resumed, Value, Vm};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// // A loop of 100 additions, which runs past a budget of 50 instructions.
    /// let source = b"local n = 0 for i = 0, 100 do n = n + 1 end return n";
    /// let function = vm.load_text(source, b"=loop", None)?;
    /// let coroutine = vm.heap_mut().create_thread(function)?;
    /// vm.heap_mut().release(function)?;
    /// let Value::Thread(thread) = coroutine else { return Ok(()) };
    /// vm.heap_mut().set_limits(Limits::default().instructions(50));
    /// // Each call pauses where its budget ends, and the last one returns.
    /// let mut pauses = 0;
    /// let results = loop {
    ///     match vm.resume_coroutine(thread, &[], OnLimit::Pause)? {
    ///         Resumed::Paused => pauses += 1,
    ///         Resumed::Returned(results) => break results,
    ///         other => return Err(Error::InvalidCode).map(|()| drop(other)),
    ///     }
    /// };
    /// assert_eq!(results, [Value::Integer(100)]);
    /// // The loop runs at least two instructions an iteration, so 200 or more in all.
    /// assert!(pauses >= 3);
    /// vm.heap_mut().release(coroutine)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn resume_coroutine(
        &mut self,
        thread: Handle,
        arguments: &[Value],
        on_limit: OnLimit,
    ) -> Result<Resumed, Error> {
        self.resumable(thread, arguments.len())?;
        let count = arguments.len();
        let ran = self.host_run(Value::Thread(thread), arguments, |vm, frame, func| {
            vm.start_task(frame, func, count, thread, on_limit)
        });
        let status = self.heap.threads.get(thread).map(|object| object.status);
        let paused = matches!(status, Ok(Status::Paused(_)));
        let stopped = paused || matches!(&ran, Err(error) if error.is_limit());
        self.end_call(ran, stopped)
            .and_then(|ran| match (ran, status) {
                (Ok(_), Ok(Status::Paused(_))) => Ok(Resumed::Paused),
                (Ok(values), Ok(Status::Dead { .. })) => Ok(Resumed::Returned(values)),
                (Ok(values), _) => Ok(Resumed::Yielded(values)),
                (Err(error), Ok(Status::Dead { .. })) if !error.is_internal() => {
                    Ok(Resumed::Failed(error))
                }
                // The resume never started, or an internal error stopped it.
                (Err(error), _) => Err(error),
            })
    }

    /// Returns why the host can't resume the coroutine `thread` with `count` values, if it can't:
    /// it is the main thread's object or dead, or its stack can't take the values. A suspended
    /// coroutine, a new one, and a task that a pause stopped can be resumed.
    fn resumable(&self, thread: Handle, count: usize) -> Result<(), Error> {
        self.heap
            .threads
            .get(thread)
            .and_then(|object| match object.status {
                Status::Active | Status::Main => Err(Error::ResumeNonSuspended),
                Status::Dead { .. } => Err(Error::ResumeDead),
                Status::Fresh | Status::Suspended(_)
                    if object.state.stack.len().saturating_add(count) > MAX_SLOTS =>
                {
                    Err(Error::ResumeArguments)
                }
                Status::Fresh | Status::Suspended(_) | Status::Paused(_) => Ok(()),
            })
    }

    /// Closes the coroutine `thread`, as a call from the host, as `coroutine.close` closes one: its
    /// pending `<close>` variables close, the last opened first, each `__close` getting the error
    /// that ended the coroutine, or `nil`, and the coroutine is dead. A coroutine that a pause
    /// stopped closes as a suspended one does, and each coroutine it resumed that hasn't yielded
    /// back is left dead without closing, as an internal error leaves one. The call starts an
    /// instruction budget of its own, and its finalizers run before it returns.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Value`] with the error that ended the coroutine, or the last error of a
    /// `__close`, which replaces it, as `coroutine.close` returns `false` and the error; the caller
    /// owns its value. Returns [`Error::CloseMain`] for the main thread's object,
    /// [`Error::MemoryLimit`] or [`Error::InstructionLimit`] when a limit stops a `__close`, which
    /// leaves the coroutine dead, and [`Error::StaleHandle`] when `thread` names no live thread.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, OnLimit, Resumed, Value, Vm};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let function = vm.load_text(b"local x <close> = nil coroutine_waits()", b"=body", None);
    /// // The chunk calls a global that no state defines, so a resume fails, and the coroutine
    /// // keeps its error, which its close returns.
    /// let function = function?;
    /// let coroutine = vm.heap_mut().create_thread(function)?;
    /// vm.heap_mut().release(function)?;
    /// let Value::Thread(thread) = coroutine else { return Ok(()) };
    /// let failed = vm.resume_coroutine(thread, &[], OnLimit::Stop)?;
    /// assert!(matches!(failed, Resumed::Failed(Error::Runtime(_))));
    /// let closed = vm.close_coroutine(thread);
    /// assert!(matches!(closed, Err(Error::Value(Value::String(_)))));
    /// # if let Err(Error::Value(value)) = closed { vm.heap_mut().release(value)?; }
    /// vm.heap_mut().release(coroutine)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn close_coroutine(&mut self, thread: Handle) -> Result<(), Error> {
        let ran = self.host_run(Value::Thread(thread), &[], |vm, frame, func| {
            vm.start_close(frame, func, thread)
        });
        let stopped = matches!(&ran, Err(error) if error.is_limit());
        self.end_call(ran, stopped).and_then(|ran| {
            ran.and_then(|results| {
                let mut results = results.into_iter();
                match (results.next(), results.next()) {
                    (Some(Value::Boolean(false)), error) => {
                        Err(Error::Value(error.unwrap_or(Value::Nil)))
                    }
                    _ => Ok(()),
                }
            })
        })
    }
}
