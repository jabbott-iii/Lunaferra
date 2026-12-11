//! The debug interface: the levels of a thread's stack, with the function, the line, the name, and
//! the locals of each, the upvalues of functions, and each thread's hook, which the `debug` library
//! is built on (ADR-0072). It is a module of its own because it reads the interpreter's frames from
//! outside the loop that runs them, and calls hooks from the points of that loop where calls start
//! and end and instructions run.

use std::cmp::Reverse;
use std::mem;

use lunaferra_bytecode::LocalVar;

use super::metamethods::MAX_NESTED;
use super::{FRAME_CHARGE, Frame, Kind, NATIVE_CHARGE, Vm};
use crate::error::{Variable, VariableKind, chunk_id};
use crate::meter;
use crate::stack::{MAX_SLOTS, Stack};
use crate::{Arenas, Error, Handle, Heap, Value};

/// The bit of a hook's events for each call.
const CALL: u8 = 1;
/// The bit of a hook's events for each return.
const RETURN: u8 = 2;
/// The bit of a hook's events for each new line.
const LINE: u8 = 4;
/// The bit of a hook's events for every so many instructions.
const COUNT: u8 = 8;

/// The bytes each level of a [`StackLevels`] needs while a native function holds it, which the
/// heap makes room for before it reads them.
const LEVEL_BYTES: u64 = 96;

/// A native function whose call is in progress: where it lies, which it is, and how it was called
/// (ADR-0072).
#[derive(Clone, Copy, Debug)]
pub(super) struct NativeLevel {
    /// The stack slot of the function, where its results go.
    pub(super) slot: usize,
    /// The function.
    pub(super) native: Handle,
    /// What its return does, which tells a finalizer's call and a hook's from the others.
    kind: Kind,
    /// The number of `__call` metamethods its call went through.
    extra: u8,
}

impl NativeLevel {
    /// Returns the level of the native function `native`, in slot `slot`, called for a return of
    /// kind `kind` through `extra` `__call` metamethods.
    pub(super) const fn new(slot: usize, native: Handle, kind: Kind, extra: u8) -> Self {
        Self {
            slot,
            native,
            kind,
            extra,
        }
    }
}

/// A thread's hook: the function it calls, the events it runs on, and where it stands (ADR-0072).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Hook {
    /// The function, a counted reference, or `nil` when the thread has none.
    pub(super) function: Value,
    /// The events it runs on: [`CALL`], [`RETURN`], [`LINE`], and [`COUNT`], or none.
    pub(super) mask: u8,
    /// The count `debug.sethook` gave, the instructions between two runs of the count hook.
    pub(super) count: i64,
    /// The instructions left before the count hook runs.
    left: i64,
    /// The index of the instruction the line hook last looked at, as PUC-Rio's `L->oldpc`.
    old_pc: usize,
    /// Whether a hook or a finalizer runs, when no hook runs, as PUC-Rio's `allowhook` is off.
    pub(super) blocked: bool,
    /// The first local and the number of the values that the call or the return a running hook
    /// runs for passes.
    transfer: (usize, usize),
}

impl Hook {
    /// Returns the hook a new coroutine gets: the events and the count of the thread that made it,
    /// and no function, as PUC-Rio's `lua_newthread` copies them.
    pub(super) const fn inherited(mask: u8, count: i64) -> Self {
        Self {
            function: Value::Nil,
            mask,
            count,
            left: count,
            old_pc: 0,
            blocked: false,
            transfer: (0, 0),
        }
    }
}

/// A thread's hook as `debug.sethook` sets it and `debug.gethook` reads it, which
/// [`NativeCall::set_hook`](super::NativeCall::set_hook) takes and
/// [`NativeCall::hook`](super::NativeCall::hook) gives (ADR-0072).
///
/// A hook runs as a plain call of its function, with the event's name, `call`, `tail call`,
/// `return`, `line`, or `count`, and the new line for `line`, as PUC-Rio Lua 5.5.1's `hookf` calls
/// it. It can't yield, and no hook runs while a hook or a finalizer of its thread runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HookSpec {
    /// The function the hook calls, or `nil` for a coroutine that got its events and its count
    /// from the thread that made it, whose hook calls nothing.
    pub function: Value,
    /// Whether it runs when a function is called.
    pub on_call: bool,
    /// Whether it runs when a function returns.
    pub on_return: bool,
    /// Whether it runs when a Lua function starts a new line, or jumps back.
    pub on_line: bool,
    /// The number of instructions it runs after, again and again, when it is above 0.
    pub count: i64,
}

impl HookSpec {
    /// Returns the events of the hook as a thread's mask.
    const fn mask(&self) -> u8 {
        let mut mask = 0;
        if self.on_call {
            mask |= CALL;
        }
        if self.on_return {
            mask |= RETURN;
        }
        if self.on_line {
            mask |= LINE;
        }
        if self.count > 0 {
            mask |= COUNT;
        }
        mask
    }
}

/// What `debug.getinfo` gives of a level of a stack or of a function (ADR-0072), each field named
/// after the field of the table it fills.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Info {
    /// The function, without a counted reference of its own, or `nil` for the main thread's last
    /// level, the host's, which has none: `func`.
    pub function: Value,
    /// The chunk's name as a message shows it, as PUC-Rio's `luaO_chunkid` writes it, at most 59
    /// bytes, or `[C]` for a native function or the host: `short_src`. [`Heap::function_source`]
    /// gives the whole name, `source`.
    pub short_source: Vec<u8>,
    /// The line the function starts on, 0 for a main chunk, and −1 for a native function or the
    /// host: `linedefined`.
    pub line_defined: i64,
    /// The line the function ends on, 0 for a main chunk, and −1 for a native function or the
    /// host: `lastlinedefined`.
    pub last_line_defined: i64,
    /// `Lua` for a Lua function, `main` for a main chunk, and `C` for a native function or the
    /// host: `what`.
    pub what: &'static str,
    /// The line the level runs, or −1 for a native function, the host, a function given as itself,
    /// or a line the debug information doesn't give: `currentline`.
    pub current_line: i64,
    /// The number of upvalues: `nups`.
    pub upvalues: usize,
    /// The number of fixed parameters, 0 for a native function: `nparams`.
    pub params: u8,
    /// Whether the function takes extra arguments, which a native function always does:
    /// `isvararg`.
    pub is_vararg: bool,
    /// The name the level's caller gave the function, if any: `name`, and `namewhat` from its
    /// kind.
    pub name: Option<Variable>,
    /// Whether a tail call made the level: `istailcall`.
    pub tail_call: bool,
    /// The number of `__call` metamethods the level's call went through, each of which added an
    /// argument: `extraargs`.
    pub extra_args: u8,
    /// For the level that a call or return hook runs for, the number of the first local that the
    /// call or the return passes, counted from 0, and the number of values it passes; `(0, 0)`
    /// otherwise: `ftransfer` and `ntransfer`.
    pub transfer: (usize, usize),
}

impl Info {
    /// Returns the information of the native function `function`, which has `upvalues` upvalues,
    /// or of the host for `nil`.
    fn native(function: Value, upvalues: usize) -> Self {
        Self {
            function,
            short_source: b"[C]".to_vec(),
            line_defined: -1,
            last_line_defined: -1,
            what: "C",
            current_line: -1,
            upvalues,
            params: 0,
            is_vararg: true,
            name: None,
            tail_call: false,
            extra_args: 0,
            transfer: (0, 0),
        }
    }
}

/// What a level of a stack is.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// A Lua function's frame.
    Lua(Frame),
    /// A native function whose call is in progress.
    Native(NativeLevel),
    /// The host, below the first function it called in the main thread.
    Host,
}

impl Place {
    /// Returns the stack slot of the level's function, which is 0 for the host's.
    const fn slot(&self) -> usize {
        match self {
            Self::Lua(frame) => frame.func,
            Self::Native(native) => native.slot,
            Self::Host => 0,
        }
    }

    /// Returns what the return of the level's function does, and whether a tail call made it, or
    /// `None` for the host's.
    const fn call(&self) -> Option<(Kind, bool)> {
        match self {
            Self::Lua(frame) => Some((frame.kind, frame.tail)),
            Self::Native(native) => Some((native.kind, false)),
            Self::Host => None,
        }
    }
}

/// A level of a stack, with the slot past the last one it may use.
#[derive(Clone, Copy, Debug)]
struct Level {
    place: Place,
    /// The first slot the level above uses, as [`Vm::lowest_slot`] gives it, or the end of the
    /// stack for the top level: its temporaries lie below it.
    limit: usize,
}

/// A thread's stack, suspended frames, native functions' calls in progress, and hook.
type Parts<'a> = (&'a Stack, &'a [Frame], &'a [NativeLevel], &'a Hook);

/// Which thread's stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// The thread that runs.
    Running,
    /// The main thread, while a coroutine runs.
    Main,
    /// A coroutine that doesn't run.
    Coroutine(Handle),
}

/// The levels of a thread's stack, from the function that runs down, as PUC-Rio Lua 5.5.1's
/// `lua_getstack` numbers them, which [`NativeCall::stack_levels`](super::NativeCall::stack_levels)
/// reads (ADR-0072).
///
/// They are a Lua function's frame for each Lua function whose call is in progress and a level for
/// each native function whose call is in progress, in the order of their stack slots, and, at the
/// bottom of the main thread, the host's. They hold while the native function that read them does
/// nothing else with the state's stacks: a call, a push, or a request changes them.
#[derive(Clone, Debug)]
pub struct StackLevels {
    target: Target,
    levels: Vec<Level>,
    /// The level that a running hook of the thread runs for, with the values its call or return
    /// passes, if any.
    hooked: Option<(usize, (usize, usize))>,
}

impl StackLevels {
    /// Returns the number of levels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.levels.len()
    }

    /// Returns whether there are none, which never holds for the thread that runs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }
}

impl Vm {
    /// Records the call of the native function of `level` as in progress, until its results are
    /// placed or an error leaves it (ADR-0072).
    pub(super) fn begin_native(&mut self, level: NativeLevel) -> Result<(), Error> {
        let len = self.natives.len() + 1;
        self.heap
            .with_room(|heap| {
                meter::reserve(
                    &mut self.natives,
                    len,
                    MAX_SLOTS,
                    NATIVE_CHARGE,
                    &mut heap.meter,
                )
            })
            .map(|()| self.natives.push(level))
    }

    /// Ends the calls in progress of the native functions in slot `func` and above. The list is in
    /// the order of their slots, since each call starts above every call in progress.
    pub(super) fn drop_natives(&mut self, func: usize) {
        while self.natives.last().is_some_and(|level| level.slot >= func) {
            self.natives.pop();
        }
    }

    /// Returns which thread `thread` names: the running one for `None`. A coroutine's handle that
    /// names no live thread fails where its parts are read.
    fn target(&self, thread: Option<Handle>) -> Target {
        match thread {
            None => Target::Running,
            Some(thread) if Some(thread) == self.running => Target::Running,
            Some(thread) if Some(thread) == self.main_thread => {
                if self.running.is_none() {
                    Target::Running
                } else {
                    Target::Main
                }
            }
            Some(thread) => Target::Coroutine(thread),
        }
    }

    /// Returns the stack, the suspended frames, the native functions' calls in progress, and the
    /// hook of `target`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StaleHandle`] for a coroutine that was freed.
    fn parts(&self, target: Target) -> Result<Parts<'_>, Error> {
        match target {
            Target::Running => Ok((&self.stack, &self.frames, &self.natives, &self.hook)),
            Target::Main => Ok((
                &self.main.stack,
                &self.main.frames,
                &self.main.natives,
                &self.main.hook,
            )),
            Target::Coroutine(thread) => self.heap.threads.get(thread).map(|object| {
                let state = object.state();
                (
                    &state.stack,
                    &state.frames[..],
                    &state.natives[..],
                    &state.hook,
                )
            }),
        }
    }

    /// Returns the hook of `target`, to change it.
    fn hook_mut(&mut self, target: Target) -> Result<&mut Hook, Error> {
        match target {
            Target::Running => Ok(&mut self.hook),
            Target::Main => Ok(&mut self.main.hook),
            Target::Coroutine(thread) => self
                .heap
                .threads
                .get_mut(thread)
                .map(|object| &mut object.state_mut().hook),
        }
    }

    /// Reads the levels of the stack of `thread`, or of the running thread for `None`, for a native
    /// function that the frame `caller` called, whose plain call that `failed` says failed, if
    /// any, left frames that aren't its levels. It counts a work unit for each frame and each
    /// native call it looks at, and makes room for the levels first.
    ///
    /// A frame that waits twice, as the frame of a Lua function that called a native function whose
    /// plain call failed does once a message handler runs, is one level.
    pub(super) fn stack_levels(
        &mut self,
        thread: Option<Handle>,
        caller: &Frame,
        failed: Option<(usize, usize)>,
    ) -> Result<StackLevels, Error> {
        let target = self.target(thread);
        // A coroutine's handle that names no live thread has no levels to count, and fails below.
        let count = self
            .parts(target)
            .map_or(0, |(_, frames, natives, _)| frames.len() + natives.len())
            .saturating_add(2);
        let bytes = u64::try_from(count)
            .unwrap_or(u64::MAX)
            .saturating_mul(LEVEL_BYTES);
        self.heap.make_room(bytes)?;
        self.heap.spend(count)?;
        let (stack, frames, natives, hook) = self.parts(target)?;
        // The frames and native calls of a plain call that failed lie above this function's.
        let (frames, natives, caller) = if target == Target::Running {
            let (at, kept) = failed.unwrap_or((usize::MAX, frames.len()));
            let below = natives.partition_point(|level| level.slot < at);
            (
                frames.get(..kept).unwrap_or(frames),
                natives.get(..below).unwrap_or(natives),
                Some(*caller).filter(|caller| caller.kind != Kind::Base),
            )
        } else {
            (frames, natives, None)
        };
        let host = match target {
            Target::Running => self.running.is_none(),
            Target::Main => true,
            Target::Coroutine(_) => false,
        };
        let mut places = Vec::new();
        places.try_reserve(count).map_err(Error::from).map(|()| {
            places.extend(frames.iter().copied().map(Place::Lua));
            places.extend(caller.map(Place::Lua));
            places.extend(natives.iter().copied().map(Place::Native));
            places.sort_by_key(|place| Reverse(place.slot()));
            places.dedup_by_key(|place| place.slot());
            if host {
                places.push(Place::Host);
            }
            let mut limit = stack.len();
            let levels = places
                .into_iter()
                .map(|place| {
                    let level = Level { place, limit };
                    limit = self.lowest_slot(place);
                    level
                })
                .collect::<Vec<_>>();
            let hooked = levels
                .iter()
                .position(|level| {
                    level
                        .place
                        .call()
                        .is_some_and(|(kind, _)| kind == Kind::Hook)
                })
                .map(|at| (at + 1, hook.transfer));
            StackLevels {
                target,
                levels,
                hooked,
            }
        })
    }

    /// Returns the first slot that level `place` uses, past which the temporaries of the level below
    /// it end: its function's slot, or for a Lua function that takes extra arguments, the slot of
    /// its register 0, above the arguments, where PUC-Rio Lua 5.5.1's `luaT_adjustvarargs` moves
    /// the function.
    fn lowest_slot(&self, place: Place) -> usize {
        match place {
            Place::Lua(frame)
                if self
                    .heap
                    .prototypes
                    .get(frame.proto)
                    .is_ok_and(|proto| proto.is_vararg) =>
            {
                frame.base
            }
            other => other.slot(),
        }
    }

    /// Returns what `debug.getinfo` gives of level `level` of `levels`, or `None` past the last.
    pub(super) fn level_info(&self, levels: &StackLevels, level: usize) -> Option<Info> {
        let at = levels.levels.get(level)?;
        let info = match at.place {
            Place::Lua(frame) => {
                self.heap
                    .function_info(Value::Function(frame.closure))
                    .map(|info| Info {
                        current_line: self.heap.line_at(frame.proto, frame.pc.saturating_sub(1)),
                        tail_call: frame.tail,
                        extra_args: frame.extra,
                        ..info
                    })
            }
            Place::Native(native) => {
                self.heap
                    .function_info(Value::Native(native.native))
                    .map(|info| Info {
                        extra_args: native.extra,
                        ..info
                    })
            }
            Place::Host => Some(Info::native(Value::Nil, 0)),
        };
        let transfer = levels
            .hooked
            .filter(|&(hooked, _)| hooked == level)
            .map_or((0, 0), |(_, transfer)| transfer);
        info.map(|info| Info {
            name: self.level_name(at, levels.levels.get(level + 1)),
            transfer,
            ..info
        })
    }

    /// Returns the name the caller of the level `at`, the level `below`, gave its function, as
    /// PUC-Rio Lua 5.5.1's `getfuncname` finds it: none for a level a tail call made; `__gc` as a
    /// metamethod for a finalizer, and `?` as a hook for a hook's function; and for a function a
    /// Lua function called, the variable its call read it from, or the event of the metamethod it
    /// is.
    fn level_name(&self, at: &Level, below: Option<&Level>) -> Option<Variable> {
        let (kind, tail) = at.place.call()?;
        match kind {
            _ if tail => None,
            Kind::Finalizer => Some(Variable::new(VariableKind::Metamethod, "__gc")),
            Kind::Hook => Some(Variable::new(VariableKind::Hook, "?")),
            _ => match below?.place {
                Place::Lua(caller) => self.called_as(&caller),
                Place::Native(_) | Place::Host => None,
            },
        }
    }

    /// Returns the name of local `n` of level `level` of `levels` and the stack slot that holds it,
    /// as PUC-Rio Lua 5.5.1's `luaG_findlocal` finds it, with locals counted from 0 (ADR-0072):
    ///
    /// - For a Lua function, the locals active at the instruction it runs, in the order of the
    ///   debug information, each in its own register; past them, `(temporary)` for each register
    ///   above the last that holds an active local, up to the level above's function; and for a
    ///   negative `n`, `(vararg)` for extra argument −`n`, from 1.
    /// - For a native function, `(C temporary)` for its arguments and the values it pushed, up to
    ///   the level above's function.
    ///
    /// Returns `None` for a local the level doesn't have, and for the host's level.
    fn find_local(&self, levels: &StackLevels, level: usize, n: i64) -> Option<(Box<str>, usize)> {
        let at = levels.levels.get(level)?;
        match at.place {
            Place::Lua(frame) => self
                .heap
                .prototypes
                .get(frame.proto)
                .ok()
                .and_then(|proto| {
                    // An `i64`'s magnitude fits a `usize` on every target the VM runs on (64-bit).
                    let index = usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX);
                    if n < 0 {
                        // Extra argument `index`, from 1, lies `varargs - index + 1` slots below the
                        // frame's base.
                        return (proto.is_vararg && index <= frame.varargs).then(|| {
                            let below = frame.varargs - index + 1;
                            (Box::from("(vararg)"), frame.base.saturating_sub(below))
                        });
                    }
                    let pc = frame.pc.saturating_sub(1);
                    let (mut count, mut top) = (0, 0);
                    for local in active_locals(&proto.debug.locals, pc) {
                        if count == index {
                            return Some((
                                local.name.clone(),
                                frame.base + usize::from(local.register),
                            ));
                        }
                        count += 1;
                        top = top.max(usize::from(local.register) + 1);
                    }
                    // `index` is at least `count` here, since the loop ended without reaching it.
                    let slot = frame.base.saturating_add(top).saturating_add(index - count);
                    (slot < at.limit).then(|| (Box::from("(temporary)"), slot))
                }),
            Place::Native(native) => usize::try_from(n)
                .ok()
                .map(|n| native.slot.saturating_add(n).saturating_add(1))
                .filter(|&slot| slot < at.limit)
                .map(|slot| (Box::from("(C temporary)"), slot)),
            Place::Host => None,
        }
    }

    /// Returns the number of the local of the Lua function's frame `frame` that names stack slot
    /// `slot`, as [`Vm::find_local`] counts them, for a hook's `ftransfer`.
    fn local_number(&self, frame: &Frame, slot: usize) -> usize {
        let register = slot.saturating_sub(frame.base);
        let pc = frame.pc.saturating_sub(1);
        self.heap
            .prototypes
            .get(frame.proto)
            .map_or(register, |proto| {
                let (mut count, mut top) = (0, 0);
                for local in active_locals(&proto.debug.locals, pc) {
                    if usize::from(local.register) == register {
                        return count;
                    }
                    count += 1;
                    top = top.max(usize::from(local.register) + 1);
                }
                register
                    .checked_sub(top)
                    .map_or(register, |above| count + above)
            })
    }

    /// Returns the name and the value, without a counted reference of its own, of local `n` of
    /// level `level` of `levels`, as `debug.getlocal` gives them, with `nil` for a function-wide
    /// local that no assignment has reached. Returns `None` when the level has no local `n`.
    pub(super) fn level_local(
        &self,
        levels: &StackLevels,
        level: usize,
        n: i64,
    ) -> Option<(Box<str>, Value)> {
        self.find_local(levels, level, n).and_then(|(name, slot)| {
            self.parts(levels.target).ok().map(|(stack, ..)| {
                let value = match stack.get(slot) {
                    Value::Unassigned => Value::Nil,
                    value => value,
                };
                (name, value)
            })
        })
    }

    /// Sets local `n` of level `level` of `levels` to `value`, which its slot then holds a counted
    /// reference to, as `debug.setlocal` does, and returns its name, or `None` and changes nothing
    /// when the level has no local `n`.
    pub(super) fn set_level_local(
        &mut self,
        levels: &StackLevels,
        level: usize,
        n: i64,
        value: Value,
    ) -> Result<Option<Box<str>>, Error> {
        let Some((name, slot)) = self.find_local(levels, level, n) else {
            return Ok(None);
        };
        let thread = match levels.target {
            Target::Running => self.running,
            Target::Main => None,
            Target::Coroutine(thread) => Some(thread),
        };
        self.heap
            .increment(value)
            .and_then(|()| self.store_in(thread, slot, value))
            .map(|()| Some(name))
    }

    /// Returns the name and the value, without a counted reference of its own, of upvalue `n`,
    /// counted from 0, of `function`, as `debug.getupvalue` gives them: for a Lua function, the
    /// upvalue's name, or `(no name)` when the debug information has none, and for a native
    /// function, an empty name. Returns `None` for an upvalue the function doesn't have, and for a
    /// value that isn't a function.
    pub(super) fn function_upvalue(&self, function: Value, n: usize) -> Option<(Box<str>, Value)> {
        match function {
            Value::Function(closure) => self.closure_cell(closure, n).map(|cell| {
                let value = match self.cell_value(Some(cell)) {
                    Value::Unassigned => Value::Nil,
                    value => value,
                };
                (self.upvalue_name(closure, n), value)
            }),
            Value::Native(native) => self
                .heap
                .native_upvalue(native, n)
                .ok()
                .flatten()
                .map(|value| (Box::from(""), value)),
            _ => None,
        }
    }

    /// Returns the name of upvalue `n` of the Lua function `closure`, or `(no name)` when its
    /// debug information has none.
    fn upvalue_name(&self, closure: Handle, n: usize) -> Box<str> {
        self.heap
            .closures
            .get(closure)
            .and_then(|closure| self.heap.prototypes.get(closure.proto))
            .ok()
            .and_then(|proto| proto.debug.upvalue_names.get(n).cloned())
            .unwrap_or_else(|| Box::from("(no name)"))
    }

    /// Sets upvalue `n`, counted from 0, of `function` to `value`, which the upvalue then holds a
    /// counted reference to, as `debug.setupvalue` does, and returns its name, as
    /// [`Vm::function_upvalue`] gives it; or returns `None` and changes nothing for an upvalue the
    /// function doesn't have, or a value that isn't a function.
    pub(super) fn set_function_upvalue(
        &mut self,
        function: Value,
        n: usize,
        value: Value,
    ) -> Result<Option<Box<str>>, Error> {
        match function {
            Value::Function(closure) => match self.closure_cell(closure, n) {
                Some(cell) => {
                    let name = self.upvalue_name(closure, n);
                    self.store_cell(Some(cell), value).map(|()| Some(name))
                }
                None => Ok(None),
            },
            Value::Native(native) => self
                .heap
                .set_native_upvalue(native, n, value)
                .map(|set| set.then_some(Box::from(""))),
            _ => Ok(None),
        }
    }

    /// Sets the hook of `thread`, or of the running thread for `None`, to `spec`, as
    /// `debug.sethook` does: a hook with no events has no function, and the count restarts. The
    /// running thread's events and count are those a new coroutine gets.
    pub(super) fn set_hook(&mut self, thread: Option<Handle>, spec: HookSpec) -> Result<(), Error> {
        let target = self.target(thread);
        let mask = spec.mask();
        let function = if mask == 0 { Value::Nil } else { spec.function };
        self.heap.increment(function)?;
        let old = match self.hook_mut(target) {
            Ok(hook) => {
                hook.mask = mask;
                hook.count = spec.count;
                hook.left = spec.count;
                mem::replace(&mut hook.function, function)
            }
            Err(error) => return self.heap.release(function).and(Err(error)),
        };
        if target == Target::Running {
            self.heap.inherited_hook = (mask, spec.count);
        }
        self.heap.release(old)
    }

    /// Returns the hook of `thread`, or of the running thread for `None`, as `debug.gethook` gives
    /// it, or `None` when it has no events.
    pub(super) fn hook_of(&self, thread: Option<Handle>) -> Result<Option<HookSpec>, Error> {
        self.parts(self.target(thread)).map(|(.., hook)| {
            (hook.mask != 0).then_some(HookSpec {
                function: hook.function,
                on_call: hook.mask & CALL != 0,
                on_return: hook.mask & RETURN != 0,
                on_line: hook.mask & LINE != 0,
                count: hook.count,
            })
        })
    }

    /// Calls the running thread's hook function with `event` and `line`, or `nil` for no line, as
    /// PUC-Rio Lua 5.5.1's `luaD_hook` and `hookf` call it, unless it has none or a hook or a
    /// finalizer of the thread runs, and returns whether it called it.
    ///
    /// `running`, the frame the interpreter runs, waits in the list of suspended frames meanwhile,
    /// as if its next instruction were `ahead` further on, so that it is a level of the hook's
    /// stack, and `transfer` gives the values a call or a return passes, for `debug.getinfo`. The
    /// hook runs as a plain call that can't yield, with hooks off, and the 201st nested call raises
    /// `C stack overflow`. An error leaves its frames for the protected call that catches it, as a
    /// plain call's does.
    fn call_hook(
        &mut self,
        running: &Frame,
        ahead: usize,
        event: &[u8],
        line: Option<i64>,
        transfer: (usize, usize),
    ) -> Result<bool, Error> {
        let function = self.hook.function;
        if self.hook.blocked || function == Value::Nil {
            return Ok(false);
        }
        if self.nested >= MAX_NESTED {
            return Err(Error::CStackOverflow);
        }
        let (frames, nested, top) = (self.frames.len(), self.nested, self.top);
        let func = self.stack.len();
        let waits = if running.kind == Kind::Base {
            Ok(())
        } else {
            self.heap
                .with_room(|heap| {
                    meter::reserve(
                        &mut self.frames,
                        frames + 1,
                        MAX_SLOTS,
                        FRAME_CHARGE,
                        &mut heap.meter,
                    )
                })
                .map(|()| {
                    self.frames.push(Frame {
                        pc: running.pc.saturating_add(ahead),
                        ..*running
                    });
                })
        };
        self.hook.blocked = true;
        self.hook.transfer = transfer;
        self.nested += 1;
        let ran = waits
            .and_then(|()| self.heap.increment(function))
            .and_then(|()| self.stack.push(function, &mut self.heap))
            .and_then(|()| self.heap.create_string(event))
            .and_then(|event| self.stack.push(event, &mut self.heap))
            .and_then(|()| {
                let line = line.map_or(Value::Nil, Value::Integer);
                self.stack.push(line, &mut self.heap)
            })
            .and_then(|()| self.run(func, 2, Kind::Hook))
            .and_then(|results| {
                results
                    .into_iter()
                    .try_for_each(|result| self.heap.release(result))
            });
        self.nested = nested;
        self.top = top;
        self.hook.blocked = false;
        self.hook.transfer = (0, 0);
        ran.map(|()| {
            self.frames.truncate(frames);
            true
        })
    }

    /// Runs the call hook, if it is on, for the Lua function whose frame, `frame`, starts, as
    /// PUC-Rio Lua 5.5.1's `luaD_hookcall` does: `tail call` for a frame a tail call made, with its
    /// parameters as the values passed. The line hook then sees the first instruction as a new
    /// line.
    pub(super) fn hook_lua_call(&mut self, frame: &Frame) -> Result<(), Error> {
        if self.hook.mask == 0 {
            return Ok(());
        }
        self.hook.old_pc = 0;
        if self.hook.mask & CALL == 0 {
            return Ok(());
        }
        let params = self
            .heap
            .prototypes
            .get(frame.proto)
            .map_or(0, |proto| usize::from(proto.params));
        let event: &[u8] = if frame.tail { b"tail call" } else { b"call" };
        self.call_hook(frame, 1, event, None, (0, params)).map(drop)
    }

    /// Runs the call hook, if it is on, for the native function whose call, with `count`
    /// arguments, the running frame `caller` makes, as PUC-Rio Lua 5.5.1's `precallC` does.
    pub(super) fn hook_native_call(&mut self, caller: &Frame, count: usize) -> Result<(), Error> {
        if self.hook.mask & CALL == 0 {
            return Ok(());
        }
        self.call_hook(caller, 0, b"call", None, (0, count))
            .map(drop)
    }

    /// Runs the return hook, if it is on, for the Lua function whose frame, `callee`, returns the
    /// `count` values from slot `first`, as PUC-Rio Lua 5.5.1's `rethook` does.
    pub(super) fn hook_return(
        &mut self,
        callee: &Frame,
        first: usize,
        count: usize,
    ) -> Result<(), Error> {
        if self.hook.mask & RETURN == 0 {
            return Ok(());
        }
        let local = self.local_number(callee, first);
        self.call_hook(callee, 0, b"return", None, (local, count))
            .map(drop)
    }

    /// Runs the return hook, if it is on, for the native function in slot `func`, if its call is
    /// the innermost in progress, which returns the `count` values from slot `first` to `frame`,
    /// the frame that runs.
    pub(super) fn hook_native_return(
        &mut self,
        frame: &Frame,
        func: usize,
        first: usize,
        count: usize,
    ) -> Result<(), Error> {
        if self.hook.mask & RETURN == 0
            || !self.natives.last().is_some_and(|level| level.slot == func)
        {
            return Ok(());
        }
        let local = first.saturating_sub(func + 1);
        self.call_hook(frame, 0, b"return", None, (local, count))
            .map(drop)
    }

    /// Notes that a call returned to the Lua function whose frame is `frame`, so that the line hook
    /// sees the instruction after the call as on the call's line, as PUC-Rio Lua 5.5.1's `rethook`
    /// sets `oldpc` while any hook is on.
    pub(super) const fn returned_to(&mut self, frame: &Frame) {
        if self.hook.mask != 0 {
            self.hook.old_pc = frame.pc.saturating_sub(1);
        }
    }

    /// Runs the count hook and the line hook, if they are on, before the instruction that the
    /// running frame `frame` runs next, as PUC-Rio Lua 5.5.1's `luaG_traceexec` does: the count
    /// goes down at each instruction, even in a hook, and the count hook runs when it reaches 0,
    /// which starts it again; the line hook runs at an instruction on another line than the one
    /// it last looked at, or at or before that one, as after a jump back. A hook that runs sets
    /// what the line hook last looked at to the instruction, as its return does in PUC-Rio.
    pub(super) fn trace(&mut self, frame: &Frame) -> Result<(), Error> {
        let mask = self.hook.mask;
        if mask & (LINE | COUNT) == 0 || frame.kind == Kind::Base {
            return Ok(());
        }
        if mask & COUNT != 0 {
            self.hook.left = self.hook.left.saturating_sub(1);
            if self.hook.left <= 0 {
                self.hook.left = self.hook.count;
                if self.call_hook(frame, 1, b"count", None, (0, 0))? && self.hook.mask != 0 {
                    self.hook.old_pc = frame.pc;
                }
            }
        }
        if mask & LINE == 0 {
            return Ok(());
        }
        let npc = frame.pc;
        let (new, line) = self
            .heap
            .prototypes
            .get(frame.proto)
            .map_or((false, None), |proto| {
                let lines = &proto.debug.lines;
                let old = if self.hook.old_pc < proto.code.len() {
                    self.hook.old_pc
                } else {
                    0
                };
                let line = lines.get(npc).copied();
                (npc <= old || lines.get(old).copied() != line, line)
            });
        if new {
            self.call_hook(frame, 1, b"line", line.map(i64::from), (0, 0))?;
        }
        self.hook.old_pc = npc;
        Ok(())
    }
}

/// Returns the locals of `locals` that are active at instruction `pc`, in their order.
fn active_locals(locals: &[LocalVar], pc: usize) -> impl Iterator<Item = &LocalVar> {
    locals.iter().filter(move |local| {
        usize::try_from(local.start).is_ok_and(|start| start <= pc)
            && usize::try_from(local.end).is_ok_and(|end| pc < end)
    })
}

impl Heap {
    /// Returns the name of the chunk that defined `function`, as `load` was given it, such as
    /// `@main.lua`, or `=[C]` for any other value, as `debug.getinfo` gives it as `source`.
    ///
    /// # Example
    ///
    /// ```
    /// use lunaferra_vm::{Error, Vm};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut vm = Vm::with_seed(1)?;
    /// let chunk = vm.load_text(b"return 1", b"@main.lua", None)?;
    /// assert_eq!(vm.heap().function_source(chunk), b"@main.lua");
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn function_source(&self, function: Value) -> &[u8] {
        let source = match function {
            Value::Function(handle) => self
                .closures
                .get(handle)
                .and_then(|closure| self.prototypes.get(closure.proto))
                .ok()
                .map(|proto| &*proto.debug.source),
            _ => None,
        };
        source.unwrap_or(b"=[C]")
    }

    /// Returns what `debug.getinfo` gives of `function` itself, apart from a level: its source,
    /// lines, kind, upvalues, and parameters, with no current line, name, or transfer. Returns
    /// `None` for a value that isn't a function, or names no live object.
    #[must_use]
    pub fn function_info(&self, function: Value) -> Option<Info> {
        match function {
            Value::Function(handle) => self
                .closures
                .get(handle)
                .and_then(|closure| {
                    self.prototypes
                        .get(closure.proto)
                        .map(|proto| (closure, proto))
                })
                .ok()
                .map(|(closure, proto)| {
                    let debug = &proto.debug;
                    Info {
                        function,
                        short_source: chunk_id(&debug.source),
                        line_defined: i64::from(debug.line_defined),
                        last_line_defined: i64::from(debug.last_line_defined),
                        what: if debug.line_defined == 0 {
                            "main"
                        } else {
                            "Lua"
                        },
                        current_line: -1,
                        upvalues: closure.cells.len(),
                        params: proto.params,
                        is_vararg: proto.is_vararg,
                        name: None,
                        tail_call: false,
                        extra_args: 0,
                        transfer: (0, 0),
                    }
                }),
            Value::Native(handle) => self
                .natives
                .get(handle)
                .ok()
                .map(|native| Info::native(function, native.upvalues().len())),
            _ => None,
        }
    }

    /// Returns the line of instruction `pc` of the prototype `proto`, or −1 when the debug
    /// information doesn't give it.
    fn line_at(&self, proto: Handle, pc: usize) -> i64 {
        self.prototypes
            .get(proto)
            .ok()
            .and_then(|proto| proto.debug.lines.get(pc).copied())
            .map_or(-1, i64::from)
    }

    /// Returns the lines that the code of the Lua function `function` is on, each once, from the
    /// lowest, which `debug.getinfo`'s `activelines` holds, or `None` for a native function or a
    /// value that isn't a function.
    #[must_use]
    pub fn active_lines(&self, function: Value) -> Option<Vec<u32>> {
        let Value::Function(handle) = function else {
            return None;
        };
        self.closures
            .get(handle)
            .and_then(|closure| self.prototypes.get(closure.proto))
            .ok()
            .map(|proto| {
                let mut lines = proto.debug.lines.clone();
                lines.sort_unstable();
                lines.dedup();
                lines
            })
    }

    /// Returns the name of parameter `n`, counted from 0, of the Lua function `function`: its local
    /// `n` among those active at its first instruction, as `debug.getlocal` gives it for a
    /// function, but only among its fixed parameters, as PUC-Rio Lua 5.5.1's `(vararg table)`
    /// starts after its first instruction. Returns `None` for a native function, a value that isn't
    /// a function, or a parameter it doesn't have.
    #[must_use]
    pub fn parameter_name(&self, function: Value, n: usize) -> Option<&str> {
        let Value::Function(handle) = function else {
            return None;
        };
        self.closures
            .get(handle)
            .and_then(|closure| self.prototypes.get(closure.proto))
            .ok()
            .and_then(|proto| {
                active_locals(&proto.debug.locals, 0)
                    .take(usize::from(proto.params))
                    .nth(n)
                    .map(|local| &*local.name)
            })
    }

    /// Makes upvalue `n1`, counted from 0, of the Lua function `f1` refer to the cell of upvalue
    /// `n2` of the Lua function `f2`, as `debug.upvaluejoin` does, and returns `true`; or returns
    /// `false` and changes nothing when either isn't a Lua function or hasn't that upvalue.
    ///
    /// # Errors
    ///
    /// Returns the errors of freeing the cell `f1` held, when nothing else holds it.
    pub fn join_upvalues(
        &mut self,
        f1: Value,
        n1: usize,
        f2: Value,
        n2: usize,
    ) -> Result<bool, Error> {
        let (Value::Function(f1), Value::Function(f2)) = (f1, f2) else {
            return Ok(false);
        };
        let cell = self
            .closures
            .get(f2)
            .ok()
            .and_then(|closure| closure.cells.get(n2).copied());
        let has = self
            .closures
            .get(f1)
            .is_ok_and(|closure| n1 < closure.cells.len());
        let Some(cell) = cell.filter(|_| has) else {
            return Ok(false);
        };
        self.cells
            .increment(cell)
            .and_then(|()| {
                // `f1` was just found live, with an upvalue `n1`.
                let old = self
                    .closures
                    .get_mut(f1)
                    .ok()
                    .and_then(|closure| closure.cells.get_mut(n1))
                    .map(|place| mem::replace(place, cell));
                old.map_or(Ok(()), |old| {
                    self.decrement_cell(old, true)
                        .and_then(|()| self.free_pending())
                })
            })
            .map(|()| true)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::{LEVEL_BYTES, Level, NATIVE_CHARGE, NativeLevel};

    #[test]
    fn a_native_level_takes_no_more_than_its_charge() {
        assert!(size_of::<NativeLevel>() <= usize::try_from(NATIVE_CHARGE).unwrap_or(0));
    }

    #[test]
    fn a_stack_level_takes_no_more_than_the_room_made_for_it() {
        assert!(size_of::<Level>() <= usize::try_from(LEVEL_BYTES).unwrap_or(0));
    }
}
