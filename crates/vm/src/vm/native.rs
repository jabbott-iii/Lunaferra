//! Native functions' calls: [`NativeCall`], what a native function gets, with the plain calls it
//! makes and the requests that end its call: a protected call, or a coroutine's resume, yield, or
//! close. It is a module of its own because a native function's call reaches into the whole state:
//! its stack for the arguments and the results, its frames for positions, and its loop for plain
//! calls (ADR-0051, ADR-0053).

use super::metamethods::MAX_NESTED;
use super::{FRAME_CHARGE, Frame, Kind, ThreadStatus, Vm, position_at_level};
use crate::error::Position;
use crate::meter;
use crate::stack::MAX_SLOTS;
use crate::{Arenas, Error, Handle, Heap, Value};

/// What a native function gets when a script or the host calls it: its arguments, the heap, the
/// place for its results, the positions of the Lua functions that called it, and the state's loop,
/// for the plain calls it makes and the requests that end its call.
///
/// The arguments are borrowed: the call holds their counted references, so a native function that
/// keeps one copies it with [`Heap::increment`]. A result pushed with [`NativeCall::push`] is a
/// counted reference that the call takes over.
///
/// # Example
///
/// ```
/// use lunaferra_vm::{Error, NativeCall, Value, Vm};
///
/// /// Returns its arguments in the opposite order.
/// fn reverse(call: &mut NativeCall<'_>) -> Result<(), Error> {
///     let arguments = call.arguments().to_vec();
///     for &argument in arguments.iter().rev() {
///         call.heap().increment(argument)?;
///         call.push(argument)?;
///     }
///     Ok(())
/// }
///
/// # fn main() -> Result<(), Error> {
/// let mut vm = Vm::with_seed(1)?;
/// let function = vm.heap_mut().create_native(reverse)?;
/// let results = vm.call(function, &[Value::Integer(1), Value::Boolean(true)])?;
/// assert_eq!(results, [Value::Boolean(true), Value::Integer(1)]);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct NativeCall<'a> {
    vm: &'a mut Vm,
    /// The stack slot of the first argument.
    first: usize,
    /// The number of arguments.
    count: usize,
    /// The frame of the Lua function that called the native function, or a frame of no function
    /// when the host or the VM did.
    caller: Frame,
    /// The request the native function made, if any.
    pub(super) request: Option<Request>,
    /// The slot and the length of the list of frames where a plain call that an error stopped
    /// began: its frames stay until the native function returns, so that the protected call that
    /// catches the error closes their `<close>` variables.
    pub(super) failed: Option<(usize, usize)>,
}

/// What a native function's call ends with, once the native function returns.
#[derive(Clone, Copy, Debug)]
pub(super) enum Request {
    /// A protected call of the first value it pushed with the others, with the message handler, a
    /// counted reference, if any.
    Protected { handler: Option<Value> },
    /// A resume of the coroutine with the values it pushed.
    Resume(Handle),
    /// A yield of the running coroutine with the values it pushed.
    Yield,
    /// A close of the coroutine.
    Close(Handle),
}

impl<'a> NativeCall<'a> {
    /// Returns the call of a native function whose `count` arguments start at slot `first` of
    /// `vm`'s stack, which the frame `caller` made.
    pub(super) const fn new(vm: &'a mut Vm, first: usize, count: usize, caller: Frame) -> Self {
        Self {
            vm,
            first,
            count,
            caller,
            request: None,
            failed: None,
        }
    }
}

impl NativeCall<'_> {
    /// Returns the heap, to make values, read them, and count their references.
    pub const fn heap(&mut self) -> &mut Heap {
        &mut self.vm.heap
    }

    /// Returns the call's arguments, in order. The call holds their counted references.
    #[must_use]
    pub fn arguments(&self) -> &[Value] {
        self.vm.stack.slice(self.first, self.count)
    }

    /// Leaves the frames of a plain call that failed, whose error the native function dropped,
    /// without calling the `__close` metamethods of their `<close>` variables, so that the values
    /// it pushes next follow those it pushed before.
    fn settle(&mut self) -> Result<(), Error> {
        self.failed
            .take()
            .map_or(Ok(()), |(at, frames)| self.vm.unwind(at, frames))
    }

    /// Adds `value`, a counted reference that the call takes over, to the call's results, after
    /// those pushed before it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StackOverflow`] when the register stack already holds 1,000,000 slots, and
    /// [`Error::OutOfMemory`] when it can't grow. The call releases `value` then.
    pub fn push(&mut self, value: Value) -> Result<(), Error> {
        let settled = self.settle();
        let pushed = self.vm.stack.push(value, &mut self.vm.heap);
        settled.and(pushed)
    }

    /// Calls `function` with `arguments`, and returns its results, as counted references that the
    /// native function owns, as `lua_call` does (ADR-0053). The arguments are borrowed: the call
    /// counts its own references to them.
    ///
    /// The call runs in a loop of the interpreter inside this native function's call, so it counts
    /// as a nested call, and the 201st nested at once raises [`Error::CStackOverflow`]. A coroutine
    /// can't yield inside it: a yield raises [`Error::YieldAcrossBoundary`], as a yield inside
    /// `table.sort`'s comparator does in PUC-Rio Lua 5.5.1. The Lua function that called this native
    /// function stays a level of [`NativeCall::position`] inside it.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, NativeCall, Value, Vm};
    ///
    /// /// Calls its first argument with its second, twice, and returns the second result.
    /// fn twice(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     let (function, argument) = (call.arguments()[0], call.arguments()[1]);
    ///     let once = call.call(function, &[argument])?;
    ///     let again = call.call(function, &once)?;
    ///     for value in once {
    ///         call.heap().release(value)?;
    ///     }
    ///     for value in again {
    ///         call.push(value)?;
    ///     }
    ///     Ok(())
    /// }
    ///
    /// /// Returns its argument plus one.
    /// fn next(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     match call.arguments() {
    ///         [Value::Integer(n)] => call.push(Value::Integer(n + 1)),
    ///         _ => Ok(()),
    ///     }
    /// }
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let twice = vm.heap_mut().create_native(twice)?;
    /// let next = vm.heap_mut().create_native(next)?;
    /// assert_eq!(vm.call(twice, &[next, Value::Integer(40)])?, [Value::Integer(42)]);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error that stopped the call, which no protected call inside it caught. The
    /// frames it stopped stay on the stack until the native function returns, so that a protected
    /// call around the native's call that catches the error closes their `<close>` variables with
    /// it; a native function returns the error, as PUC-Rio's `lua_call` raises it. A native function
    /// that drops the error instead has those frames left without their `__close` calls, the next
    /// time it pushes, calls, or makes a request, or when it returns.
    pub fn call(&mut self, function: Value, arguments: &[Value]) -> Result<Vec<Value>, Error> {
        let settled = self.settle();
        let (at, frames) = (self.vm.stack.len(), self.vm.frames.len());
        settled
            .and_then(|()| self.vm.plain_call(&self.caller, function, arguments))
            .inspect_err(|_| self.failed = Some((at, frames)))
    }

    /// Makes `request` the one the call ends with, replacing the earlier one, whose message handler,
    /// if any, it releases.
    fn ask(&mut self, request: Request) -> Result<(), Error> {
        let settled = self.settle();
        let released = match self.request.replace(request) {
            Some(Request::Protected {
                handler: Some(handler),
            }) => self.vm.heap.release(handler),
            _ => Ok(()),
        };
        settled.and(released)
    }

    /// Ends the call with a protected call, as `pcall` and `xpcall` do (ADR-0051): once the native
    /// function returns `Ok`, the VM calls the first value it pushed with the others as arguments,
    /// and the call's results are then `true` and that call's results, or `false` and the error's
    /// value when it raised an error that a protected call catches, which every error but
    /// [`Error::StaleHandle`] and [`Error::InvalidCode`] is. Pushing no value calls `nil`.
    ///
    /// With `handler`, a counted reference that the call takes over, an error's value goes to it
    /// first, as to `xpcall`'s message handler: it is called where the error was raised, before any
    /// frame is left, and its first result is the error's new value. An error in the handler calls
    /// it again with that error's value, until 220 calls are nested, when the value becomes
    /// `error in error handling`, as in PUC-Rio Lua 5.5.1.
    ///
    /// A runtime error's value is its message string, with its position and variable, as PUC-Rio
    /// Lua 5.5.1's is, or `nil` when the system refuses the string's allocation, and an error
    /// value's is its own value, with `nil` replaced by `<no error object>` after the handler. The
    /// callee runs as a frame of the interpreter's loop, and a protected call counts as a nested
    /// call: the 201st nested at once ends with `false` and `C stack overflow`. A coroutine can
    /// yield inside the callee, but not inside the handler.
    ///
    /// Asking again, or making another request, replaces the earlier request, releasing its
    /// handler. An error the native function returns cancels the request.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, NativeCall, Value, Vm};
    ///
    /// /// Calls its first argument with the others in a protected call, as `pcall` does.
    /// fn pcall(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     let arguments = call.arguments().to_vec();
    ///     for argument in arguments {
    ///         call.heap().increment(argument)?;
    ///         call.push(argument)?;
    ///     }
    ///     call.protected_call(None)
    /// }
    ///
    /// /// Raises its argument as an error.
    /// fn raise(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     let value = call.arguments().first().copied().unwrap_or(Value::Nil);
    ///     call.heap().increment(value)?;
    ///     Err(Error::Value(value))
    /// }
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let pcall = vm.heap_mut().create_native(pcall)?;
    /// let raise = vm.heap_mut().create_native(raise)?;
    /// let results = vm.call(pcall, &[raise, Value::Integer(42)])?;
    /// assert_eq!(results, [Value::Boolean(false), Value::Integer(42)]);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of releasing an earlier request's handler, which only a stale handle
    /// gives, and [`Error::StackOverflow`] or [`Error::OutOfMemory`] when the native pushed nothing
    /// and the stack can't hold the `nil` to call.
    pub fn protected_call(&mut self, handler: Option<Value>) -> Result<(), Error> {
        // With nothing pushed, the function called is `nil`, in a slot of its own.
        self.ask(Request::Protected { handler }).and_then(|()| {
            if self.vm.stack.len() > self.first + self.count {
                Ok(())
            } else {
                self.push(Value::Nil)
            }
        })
    }

    /// Ends the call with a resume of the coroutine `thread`, as `coroutine.resume` does
    /// (ADR-0053): once the native function returns `Ok`, the coroutine runs with the values the
    /// native pushed, and the call's results are then `true` and the values the coroutine yields or
    /// returns, or `false` and the error's value when an error that no protected call in it caught
    /// ended it, or when it can't be resumed: `cannot resume non-suspended coroutine` for one that
    /// is running or that resumed the one running, `cannot resume dead coroutine`,
    /// `C stack overflow` once 200 calls are nested, `too many arguments to resume`, and
    /// `too many results to resume`, as PUC-Rio Lua 5.5.1 gives them. An internal error passes
    /// through to the host, and leaves the coroutine dead.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Arenas, Error, NativeCall, Value, Vm};
    ///
    /// /// Resumes its first argument, a coroutine, with the others.
    /// fn resume(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     let arguments = call.arguments().to_vec();
    ///     for &argument in &arguments[1..] {
    ///         call.heap().increment(argument)?;
    ///         call.push(argument)?;
    ///     }
    ///     match arguments[0] {
    ///         Value::Thread(thread) => call.resume(thread),
    ///         _ => Ok(()),
    ///     }
    /// }
    ///
    /// /// Yields its arguments.
    /// fn yield_values(call: &mut NativeCall<'_>) -> Result<(), Error> {
    ///     let arguments = call.arguments().to_vec();
    ///     for argument in arguments {
    ///         call.heap().increment(argument)?;
    ///         call.push(argument)?;
    ///     }
    ///     call.yield_values()
    /// }
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let resume = vm.heap_mut().create_native(resume)?;
    /// let body = vm.heap_mut().create_native(yield_values)?;
    /// let coroutine = vm.heap_mut().create_thread(body)?;
    /// // The coroutine's function yields what the first resume passes, and returns what the next
    /// // one passes.
    /// let first = vm.call(resume, &[coroutine, Value::Integer(1)])?;
    /// assert_eq!(first, [Value::Boolean(true), Value::Integer(1)]);
    /// let second = vm.call(resume, &[coroutine, Value::Integer(2)])?;
    /// assert_eq!(second, [Value::Boolean(true), Value::Integer(2)]);
    /// vm.heap_mut().release(coroutine)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of releasing an earlier request's handler, which only a stale handle
    /// gives.
    pub fn resume(&mut self, thread: Handle) -> Result<(), Error> {
        self.ask(Request::Resume(thread))
    }

    /// Ends the call with a yield of the running coroutine, as `coroutine.yield` does (ADR-0053):
    /// once the native function returns `Ok`, the coroutine is suspended, the native function that
    /// resumed it returns `true` and the values this one pushed, and this call's results are the
    /// values of the next resume. The yield raises [`Error::YieldOutsideCoroutine`] on the main
    /// thread, and [`Error::YieldAcrossBoundary`] while a plain call, a finalizer, a message
    /// handler, or the `__close` calls of an error or a close run in the coroutine, as PUC-Rio Lua
    /// 5.5.1's does.
    ///
    /// # Errors
    ///
    /// Returns the error of releasing an earlier request's handler, which only a stale handle
    /// gives.
    pub fn yield_values(&mut self) -> Result<(), Error> {
        self.ask(Request::Yield)
    }

    /// Ends the call with a close of the coroutine `thread`, as `coroutine.close` does (ADR-0053):
    /// once the native function returns `Ok`, the coroutine's pending `<close>` variables close,
    /// the last opened first, each `__close` getting the error that ended the coroutine, or `nil`,
    /// and the call's results are `true`, or `false` and the error, which an error in a `__close`
    /// replaces. The coroutine is then dead. Closing the running coroutine ends it, and the native
    /// function that resumed it gets the results. Closing a coroutine that resumed the running one
    /// raises [`Error::CloseNormal`], as PUC-Rio Lua 5.5.1's does.
    ///
    /// # Errors
    ///
    /// Returns the error of releasing an earlier request's handler, which only a stale handle
    /// gives.
    pub fn close_thread(&mut self, thread: Handle) -> Result<(), Error> {
        self.ask(Request::Close(thread))
    }

    /// Returns where the coroutine `thread` is in its life, as [`Vm::thread_status`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] when `thread` names no live thread.
    pub fn thread_status(&self, thread: Handle) -> Result<ThreadStatus, Error> {
        self.vm.thread_status(thread)
    }

    /// Returns the chunk and line that the Lua function `level` levels up is running, as PUC-Rio
    /// Lua 5.5.1's `luaL_where` finds them for `error` and the library's argument errors: level 1
    /// is the function that called this native function, level 2 the one that called that, and so
    /// on. Returns `None` for level 0, which is this function, for a level that is a native
    /// function, such as `pcall` below the function it called, or the host, and past the last.
    #[must_use]
    pub fn position(&self, level: usize) -> Option<Position> {
        // The frames of a plain call that failed are above this function's levels.
        let frames = self
            .failed
            .map_or(self.vm.frames.len(), |(_, frames)| frames);
        let below = self.vm.frames.get(..frames).unwrap_or(&[]);
        position_at_level(&self.vm.heap, below, &self.caller, level)
    }
}

impl Vm {
    /// Calls `function` with `arguments` for a native function that the frame `caller` called, in a
    /// loop of the interpreter of its own, as [`NativeCall::call`] describes: the caller's frame
    /// waits in the list of suspended frames meanwhile, so that it stays a level of the positions
    /// inside the call.
    fn plain_call(
        &mut self,
        caller: &Frame,
        function: Value,
        arguments: &[Value],
    ) -> Result<Vec<Value>, Error> {
        if self.nested >= MAX_NESTED {
            return Err(Error::CStackOverflow);
        }
        let (func, frames, nested) = (self.stack.len(), self.frames.len(), self.nested);
        // A Lua function's frame waits below the call; the host's place has no frame.
        let (kind, waiting) = if caller.kind == Kind::Base {
            (Kind::Host, Ok(()))
        } else {
            let reserved = meter::reserve(
                &mut self.frames,
                frames + 1,
                MAX_SLOTS,
                FRAME_CHARGE,
                &mut self.heap.meter,
            );
            (Kind::Plain, reserved.map(|()| self.frames.push(*caller)))
        };
        self.nested += 1;
        let results = waiting
            .and_then(|()| {
                std::iter::once(&function)
                    .chain(arguments)
                    .try_for_each(|&value| {
                        self.heap
                            .increment(value)
                            .and_then(|()| self.stack.push(value, &mut self.heap))
                    })
            })
            .and_then(|()| self.run(func, arguments.len(), kind));
        self.nested = nested;
        results.inspect(|_| self.frames.truncate(frames))
    }
}
