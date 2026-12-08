//! What each operation of the API runs in: [`State`], which [`Lua`] and a Rust function's
//! [`Context`] implement, the link that handles keep to their state, and the queue of the values
//! that dropped handles held. It is a module of its own because every handle, conversion, and call
//! reaches the VM through it.
//!
//! A state runs a script with its whole VM borrowed, so a Rust function that the script calls can
//! reach the state only through what its call gives it. Every operation therefore takes the state
//! it runs in as an argument: the `Lua` from the host, or the `Context` inside a Rust function.

use std::any::TypeId;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use lunaferra_vm::{Arenas, Heap, NativeCall, Vm};

use crate::error::Fault;
use crate::function::create;
use crate::userdata::{self, UserData};
use crate::{
    Error, ErrorKind, FromLuaMulti, Function, IntoLuaMulti, Lua, Table, Thread, UserDataRef, Value,
};

/// A state that handles are used with and values are made in: a [`Lua`] from the host, or the
/// [`Context`] of a Rust function's call.
///
/// Every operation of a handle takes the state it runs in, such as
/// [`Table::raw_get`]`(&mut lua, key)`, because a state that runs a script has its VM borrowed, and
/// a Rust function that the script calls reaches it only through its [`Context`]. The operation
/// checks that the handle's state is still there and is the one it is used with: otherwise it
/// returns [`Error::StateDropped`] or [`Error::WrongState`] (ADR-0034).
///
/// The trait is sealed: only this crate implements it.
pub trait State: sealed::Sealed {}

impl State for Lua {}

impl State for Context<'_> {}

/// The trait that seals [`State`], in a module that hosts can't name.
pub(crate) mod sealed {
    use std::rc::Rc;

    use super::{Access, Shared};

    /// What the API needs of a state: its link, and the part of its VM that runs code.
    pub trait Sealed {
        /// Returns the state's link and the part of its VM that runs code: the whole VM from the
        /// host, or the call of a native function inside a Rust function.
        fn parts(&mut self) -> (&Rc<Shared>, &mut dyn Access);
    }
}

/// The part of a state that runs code: its VM, which the host calls, or the call of a native
/// function in it, which a Rust function gets.
pub trait Access: fmt::Debug {
    /// Returns the state's heap.
    fn heap(&mut self) -> &mut Heap;

    /// Calls `function` with `arguments`, which the call borrows, and returns its results, as
    /// counted references that the caller owns.
    fn call(
        &mut self,
        function: lunaferra_vm::Value,
        arguments: &[lunaferra_vm::Value],
    ) -> Result<Vec<lunaferra_vm::Value>, ErrorKind>;

    /// Settles what dropped handles and tasks left for the state that `shared` links to: releases
    /// their values, and, from the host, closes the coroutines of the dropped tasks, which a call
    /// of a native function leaves for the host's next operation.
    fn settle(&mut self, shared: &Rc<Shared>) -> Result<(), ErrorKind>;
}

impl Access for Vm {
    fn heap(&mut self) -> &mut Heap {
        self.heap_mut()
    }

    fn call(
        &mut self,
        function: lunaferra_vm::Value,
        arguments: &[lunaferra_vm::Value],
    ) -> Result<Vec<lunaferra_vm::Value>, ErrorKind> {
        Self::call(self, function, arguments)
    }

    fn settle(&mut self, shared: &Rc<Shared>) -> Result<(), ErrorKind> {
        shared.close_tasks(self)
    }
}

impl Access for NativeCall<'_> {
    fn heap(&mut self) -> &mut Heap {
        Self::heap(self)
    }

    fn call(
        &mut self,
        function: lunaferra_vm::Value,
        arguments: &[lunaferra_vm::Value],
    ) -> Result<Vec<lunaferra_vm::Value>, ErrorKind> {
        Self::call(self, function, arguments)
    }

    fn settle(&mut self, shared: &Rc<Shared>) -> Result<(), ErrorKind> {
        shared.settle(Self::heap(self))
    }
}

/// What a state shares with its handles, which keep a weak link to it: the values of the handles
/// dropped since the state last ran an operation, the coroutines of the tasks dropped since it
/// last ran one from the host, and the metatables of the userdata types it made values of.
///
/// A handle can't release its value when it is dropped, because that needs the state's heap, which
/// a running script has borrowed. It queues the value instead, and the state releases the queue at
/// the start of its next operation, so a host that drops the same handles before the same calls
/// frees the same objects at the same points. A dropped task queues its coroutine alike, which the
/// state closes at the start of its next operation from the host, the only one that can run the
/// coroutine's `__close` metamethods with a budget of their own.
pub struct Shared {
    /// The values of dropped handles, each a counted reference.
    released: Cell<Vec<lunaferra_vm::Value>>,
    /// The coroutines of dropped tasks, to close.
    closing: Cell<Vec<Thread>>,
    /// The metatable of each userdata type, by the type's ID, which the state keeps until it is
    /// dropped.
    metatables: Cell<BTreeMap<TypeId, Table>>,
}

impl Shared {
    /// Returns a new link, with nothing released.
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            released: Cell::new(Vec::new()),
            closing: Cell::new(Vec::new()),
            metatables: Cell::new(BTreeMap::new()),
        })
    }

    /// Returns the metatable of the userdata type `id`, if the state has made one.
    pub(crate) fn metatable(&self, id: TypeId) -> Option<Table> {
        let metatables = self.metatables.take();
        let found = metatables.get(&id).cloned();
        self.metatables.set(metatables);
        found
    }

    /// Keeps `table` as the metatable of the userdata type `id`.
    pub(crate) fn keep_metatable(&self, id: TypeId, table: Table) {
        let mut metatables = self.metatables.take();
        metatables.insert(id, table);
        self.metatables.set(metatables);
    }

    /// Queues `value`, a dropped handle's counted reference, for the state to release.
    pub(crate) fn release(&self, value: lunaferra_vm::Value) {
        let mut released = self.released.take();
        released.push(value);
        self.released.set(released);
    }

    /// Queues `thread`, a dropped task's coroutine, for the state to close.
    pub(crate) fn close(&self, thread: Thread) {
        let mut closing = self.closing.take();
        closing.push(thread);
        self.closing.set(closing);
    }

    /// Closes the coroutines queued since the state last did, each as a call from the host in
    /// `vm`, and releases the values queued, as [`Shared::settle`] does, until neither queue holds
    /// any: a close may drop handles and tasks in turn, such as the ones a freed Rust function
    /// held.
    ///
    /// A close's error is dropped, since the task that would get it is gone, and its value
    /// released. Every value is released, even after one fails, and the first failure is
    /// returned.
    fn close_tasks(self: &Rc<Self>, vm: &mut Vm) -> Result<(), ErrorKind> {
        let mut settled = Ok(());
        loop {
            settled = settled.and(self.settle(vm.heap_mut()));
            let closing = self.closing.take();
            if closing.is_empty() {
                return settled;
            }
            for thread in closing {
                let closed = thread
                    .0
                    .handle_in(self)
                    .map_or(Ok(()), |thread| vm.close_coroutine(thread));
                if let Err(ErrorKind::Value(value)) = closed {
                    settled = settled.and(vm.heap_mut().release(value));
                }
            }
        }
    }

    /// Releases the values queued since the state last did, and the values of the handles that
    /// those releases drop in turn, such as the ones a freed Rust function held.
    ///
    /// Every value is released, even after one fails, and the first failure is returned.
    pub(crate) fn settle(&self, heap: &mut Heap) -> Result<(), ErrorKind> {
        let mut settled = Ok(());
        loop {
            let released = self.released.take();
            if released.is_empty() {
                return settled;
            }
            settled = released
                .into_iter()
                .map(|value| heap.release(value))
                .fold(settled, Result::and);
        }
    }
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

/// Runs `operation` with `access`, a state's part that runs code, once what dropped handles and
/// tasks left is settled, as [`Access::settle`] settles it, and returns its result, with a failure
/// as the API's error.
pub(crate) fn enter<A, R>(
    shared: &Rc<Shared>,
    access: &mut A,
    operation: impl FnOnce(&Rc<Shared>, &mut A) -> Result<R, Fault>,
) -> Result<R, Error>
where
    A: Access + ?Sized,
{
    access
        .settle(shared)
        .map_err(Fault::Vm)
        .and_then(|()| operation(shared, access))
        .map_err(|fault| fault.into_error(shared, access.heap()))
}

/// Runs `operation` in `state`, as [`enter`] does.
pub(crate) fn within<S, R>(
    state: &mut S,
    operation: impl FnOnce(&Rc<Shared>, &mut dyn Access) -> Result<R, Fault>,
) -> Result<R, Error>
where
    S: State + ?Sized,
{
    let (shared, access) = state.parts();
    // The closure lets the borrow of the state's part shorten to the call's.
    enter(shared, access, |shared, access| operation(shared, access))
}

/// What a Rust function gets when a script or the host calls it: the state it runs in, to use
/// handles with and make values in, as [`Lua`] is outside a call.
///
/// [`Lua::create_function`] describes Rust functions.
#[derive(Debug)]
pub struct Context<'a> {
    /// The native function's call, which the Rust function runs in.
    access: &'a mut (dyn Access + 'a),
    /// The state's link.
    shared: Rc<Shared>,
}

impl<'a> Context<'a> {
    /// Returns the context of a call of a native function, `call`, in the state that `shared`
    /// links to.
    pub(crate) fn new(call: &'a mut NativeCall<'_>, shared: Rc<Shared>) -> Self {
        Self {
            access: call,
            shared,
        }
    }
}

impl Context<'_> {
    /// Returns a new, empty table, as [`Lua::create_table`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_table(&mut self) -> Result<Table, Error> {
        create_table(self)
    }

    /// Returns a new function that runs `function`, as [`Lua::create_function`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_function<A, R, F>(&mut self, function: F) -> Result<Function, Error>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
    {
        create(self, function)
    }

    /// Returns a new userdata that holds `value`, as [`Lua::create_userdata`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_userdata<T: UserData>(&mut self, value: T) -> Result<UserDataRef, Error> {
        userdata::create(self, value)
    }
}

impl sealed::Sealed for Context<'_> {
    fn parts(&mut self) -> (&Rc<Shared>, &mut dyn Access) {
        (&self.shared, self.access)
    }
}

/// Returns a new, empty table in `state`.
pub(crate) fn create_table<S: State + ?Sized>(state: &mut S) -> Result<Table, Error> {
    within(state, |shared, access| {
        let heap = access.heap();
        heap.create_table(0, 0)
            .and_then(|table| Value::from_owned(shared, heap, table))
            .map_err(Fault::Vm)
            .and_then(|table| Table::of(table).map_err(Fault::Api))
    })
}
