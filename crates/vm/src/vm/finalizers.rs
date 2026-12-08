//! Finalizers: running the `__gc` metamethods of the tables and userdata queued for finalization,
//! at the safe points of the memory spec, and when the state is dropped. It is a module of its own
//! because a finalizer runs as a call of its own, apart from the instruction it follows, and turns
//! its error into a warning instead of stopping the script, unless a limit or `os.exit` stopped it,
//! which stops the call it runs in and holds the finalizers that wait for the next collection
//! (ADR-0059, ADR-0068).

use super::metamethods::MAX_NESTED;
use super::{Kind, Vm};
use crate::error::{RuntimeError, Variable, VariableKind};
use crate::meta::Event;
use crate::{Arenas, Error, Value};

impl Vm {
    /// Runs every pending finalizer, in the order its object was queued, including those that the
    /// finalizers themselves queue, unless a finalizer is running already: then they wait for it to
    /// return, as PUC-Rio Lua 5.5.1 runs no finalizer inside another. The registers' top is kept,
    /// so the instruction that follows sees what it would have seen. Those held for the next
    /// collection don't run.
    ///
    /// # Errors
    ///
    /// Returns the error that stopped a finalizer, a limit's, [`Error::MemoryLimit`] or
    /// [`Error::InstructionLimit`], or [`Error::Exit`], after holding every finalizer that waits
    /// for the next collection (ADR-0059).
    pub(super) fn run_finalizers(&mut self) -> Result<(), Error> {
        if self.heap.finalizing {
            return Ok(());
        }
        self.heap.finalizing = true;
        let top = self.top;
        let mut ran = Ok(());
        while ran.is_ok()
            && let Some(object) = self.heap.next_finalizer()
        {
            ran = self.finalize(object);
        }
        if ran.is_err() {
            self.heap.hold_finalizers();
        }
        self.top = top;
        self.heap.finalizing = false;
        ran
    }

    /// Calls the `__gc` metamethod of `object`, which the queue held a counted reference to, as
    /// PUC-Rio's `GCTM` does: looked up now, and not called when it is `nil`. First the object, and
    /// what only it and the other objects waiting for their finalizers reach, leave every table of
    /// weak values, as §2.5.4 of the Lua 5.5 manual says. An error stops the finalizer and becomes
    /// the warning `error in __gc (` and its message and `)`, apart from one that stops the script,
    /// a limit's or [`Error::Exit`], which is returned.
    fn finalize(&mut self, object: Value) -> Result<(), Error> {
        let (func, frames, nested) = (self.stack.len(), self.frames.len(), self.nested);
        let left = self.heap.leave_weak_values(object);
        let ran = left
            .and_then(|()| self.heap.metamethod(object, Event::Gc))
            .and_then(|gc| {
                if gc == Value::Nil {
                    return self.heap.release(object);
                }
                if self.nested >= MAX_NESTED {
                    return self.heap.release(object).and(Err(Error::CStackOverflow));
                }
                self.nested += 1;
                // The object goes first, taking the queue's reference, so that a failure to grow the
                // stack releases it; then the function goes in front of it.
                self.stack
                    .push(object, &mut self.heap)
                    .and_then(|()| self.heap.increment(gc))
                    .and_then(|()| self.stack.push(gc, &mut self.heap))
                    .and_then(|()| {
                        let argument = self.stack.take(func);
                        let function = self.stack.take(func + 1);
                        self.put(func, function).and(self.put(func + 1, argument))
                    })
                    .and_then(|()| self.run(func, 1, Kind::Host))
                    .and_then(|results| {
                        results
                            .into_iter()
                            .try_for_each(|result| self.heap.release(result))
                    })
            });
        self.nested = nested;
        if let Err(error) = ran {
            // The error is the finalizer's to report, as a warning; unwinding its frames releases
            // what they held, and its own errors would come from the same broken state.
            let _ = self.unwind(func, frames);
            if error.is_stop() {
                return Err(error);
            }
            let error = match error {
                // A `__gc` that can't be called: PUC-Rio's `funcnamefromcall` names it as a
                // finalizer's metamethod.
                Error::NotCallable(_) => Error::Runtime(Box::new(RuntimeError::new(
                    error,
                    None,
                    Some(Variable::new(VariableKind::Metamethod, "__gc")),
                ))),
                other => other,
            };
            // PUC-Rio's `luaE_warnerror` writes a string error object, and no other.
            let message = match &error {
                Error::Value(Value::String(_)) => self.heap.error_text(&error),
                Error::Value(_) => b"error object is not a string".to_vec(),
                other => other.to_string().into_bytes(),
            };
            // Releasing an error value can only fail on a stale handle, which leaves nothing to do.
            let _ = self.discard(error);
            self.warn(&[&b"error in __gc ("[..], &message, b")"].concat());
        }
        Ok(())
    }
}

impl Drop for Vm {
    /// Runs the finalizers that wait, those held for the next collection first, then those of every
    /// table and userdata still marked for finalization, in the reverse of the order they were
    /// marked, as `lua_close` does, before the heap frees what is left. They run as one call from
    /// the host, under the state's limits (ADR-0059). Their errors become warnings, which reach the
    /// sink the host set; one that stops the script, a limit's or [`Error::Exit`], becomes the
    /// warning `error in __gc (` and its message and `)`, and the finalizers left don't run.
    fn drop(&mut self) {
        self.heap.start_budget();
        self.heap.release_finalizers();
        let ran = self.run_finalizers().and_then(|()| {
            self.heap.queue_marked();
            self.run_finalizers()
        });
        if let Err(error) = ran {
            self.warn(&[&b"error in __gc ("[..], error.to_string().as_bytes(), b")"].concat());
        }
    }
}
