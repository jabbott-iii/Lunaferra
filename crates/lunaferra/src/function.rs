//! Rust functions that scripts call: each is a native function of the VM whose closure converts
//! the call's arguments, runs the host's function with the call's [`Context`], and converts its
//! results or its error back. It is a module of its own because it is the one place where the
//! VM calls into the host's code.

use std::rc::Rc;

use lunaferra_stdlib::argument_error;
use lunaferra_vm::NativeCall;

use crate::error::{Fault, raise};
use crate::multi::{borrowed_all, counted_all};
use crate::state::{Shared, State, within};
use crate::{Context, Error, ErrorKind, FromLuaMulti, Function, IntoLuaMulti, Value, Values};

/// A Rust function as the VM runs it, before a state holds it: what it does with a call in the
/// state that the link it gets names. Its type is the same for every Rust function, so a
/// userdata type can keep its methods, and an [`Api`](crate::Api) its functions, before there is
/// a state to make them in.
pub(crate) type Run = dyn Fn(&Rc<Shared>, &mut NativeCall<'_>) -> Result<(), ErrorKind>;

/// A Rust function as the VM runs it, which one state's native function will own.
pub(crate) type Raw = Box<Run>;

/// Returns `function` as the VM runs it: converting each call's arguments into `A`, and its results
/// from `R`.
pub(crate) fn raw<A, R, F>(function: F) -> Raw
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
{
    Box::new(move |shared, call| run(shared, call, &function))
}

/// Returns a new function in `state` that runs `function`.
pub(crate) fn create<S, A, R, F>(state: &mut S, function: F) -> Result<Function, Error>
where
    S: State + ?Sized,
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
{
    create_raw(state, raw(function))
}

/// Returns a new function in `state` that runs `function`, a Rust function as the VM runs it.
pub(crate) fn create_raw<S: State + ?Sized>(
    state: &mut S,
    function: Raw,
) -> Result<Function, Error> {
    within(state, |shared, access| {
        // The VM holds the closure, and the state holds the VM, so the closure's link to the state
        // keeps nothing alive longer than the state.
        let link = Rc::clone(shared);
        let heap = access.heap();
        heap.create_native_closure(move |call| function(&link, call))
            .and_then(|native| Value::from_owned(shared, heap, native))
            .map_err(Fault::Vm)
            .and_then(|native| Function::of(native).map_err(Fault::Api))
    })
}

/// Why a Rust function's call failed: an argument its types can't hold, or an error to raise.
enum Failure {
    /// Argument `n`, counted from 1, and what is wrong with it, as `luaL_argerror` writes it.
    Argument { n: usize, extra: Vec<u8> },
    /// An error to raise where the function was called.
    Raise(Error),
}

impl Failure {
    /// Returns the failure of converting the arguments with `error`, when `n` values were taken
    /// of the `count` the call got: an argument error for a value that its Rust type can't hold,
    /// which names a missing argument `no value`, and the error itself for any other.
    fn argument(error: Error, n: usize, count: usize) -> Self {
        match error {
            Error::FromLua { from, to } => {
                let got = if n > count { "no value" } else { from };
                Self::Argument {
                    n: n.max(1),
                    extra: format!("{to} expected, got {got}").into_bytes(),
                }
            }
            other => Self::Raise(other),
        }
    }
}

/// Runs `function` for `call`, a call of the native function that wraps it, in the state that
/// `shared` links to: converts the call's arguments into `A`, runs the function, and pushes its
/// results, which the call yields when `R` is a [`Yield`](crate::Yield), or returns its error for
/// the VM to raise.
fn run<A, R, F>(
    shared: &Rc<Shared>,
    call: &mut NativeCall<'_>,
    function: &F,
) -> Result<(), ErrorKind>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Context<'_>, A) -> Result<R, Error>,
{
    let arguments = call.arguments().to_vec();
    let count = arguments.len();
    let outcome = {
        let mut cx = Context::new(call, Rc::clone(shared));
        within(&mut cx, |shared, access| {
            borrowed_all(shared, access.heap(), &arguments)
        })
        .map_err(Failure::Raise)
        .and_then(|arguments| {
            let mut values = Values::new(arguments);
            A::from_lua_multi(&mut values, &mut cx)
                .map_err(|error| Failure::argument(error, values.taken(), count))
        })
        .and_then(|arguments| {
            function(&mut cx, arguments)
                .and_then(|results| results.into_lua_multi(&mut cx))
                .and_then(|results| {
                    within(&mut cx, |shared, access| {
                        counted_all(shared, access.heap(), &results)
                    })
                })
                .map_err(Failure::Raise)
        })
    };
    // The handles the function dropped release their objects now, not at the state's next call.
    let settled = shared.settle(call.heap());
    match outcome {
        Ok(results) => results
            .into_iter()
            .map(|value| call.push(value))
            .fold(settled, Result::and)
            .and_then(|()| {
                if R::YIELDS {
                    call.yield_values()
                } else {
                    Ok(())
                }
            }),
        Err(Failure::Argument { n, extra }) => settled.and(Err(argument_error(call, n, &extra))),
        Err(Failure::Raise(error)) => settled.and(Err(raise(shared, call.heap(), error))),
    }
}
