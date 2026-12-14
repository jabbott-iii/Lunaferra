//! The state that runs code: [`Vm`] holds a heap, the register stack, the frames of the Lua
//! functions that are running, the cells of the locals they captured, their `<close>` variables,
//! and the protected calls in progress, and runs prototypes in its interpreter. It is a module of
//! its own because calls, returns, errors, and closing cells change all of these together; the
//! interpreter's loop, in a module inside this one, runs the instructions, and the metamethods,
//! finalizers, protected calls, native functions' calls, coroutines, and names of errors are in
//! modules of their own.

mod compare;
mod debug;
mod finalizers;
mod for_loop;
mod hints;
mod interpreter;
mod load;
mod metamethods;
mod names;
mod native;
mod operators;
mod protect;
mod task;
mod text;
mod thread;

use std::convert::identity;
use std::fmt;
use std::io::{self, Read};
use std::iter;
use std::ops::ControlFlow;
use std::rc::Rc;

use lunaferra_bytecode::Prototype;

use crate::error::Position;
use crate::function::Cell;
use crate::meter;
use crate::stack::{MAX_SLOTS, Stack};
use crate::{Arenas, Clock, Error, Handle, Heap, Object, Value};

use debug::{Hook, NativeLevel};
use metamethods::Finish;
use native::{Called, Request};
use protect::Protection;
use thread::State;

pub use debug::{HookSpec, Info, StackLevels};
pub use native::NativeCall;
pub use text::{quote, quoted_len};
pub(crate) use thread::Thread;
pub use thread::{OnLimit, Resumed, ThreadStatus};

/// The bytes each frame of the list of suspended frames counts.
const FRAME_CHARGE: u64 = 64;

/// The bytes each entry of the list of open cells counts: a slot and a handle.
const OPEN_CHARGE: u64 = 16;

/// The bytes each entry of the list of `<close>` variables counts: a slot.
const CLOSE_CHARGE: u64 = 8;

/// The bytes each entry of the list of protected calls in progress counts.
const PROTECTION_CHARGE: u64 = 48;

/// The bytes each entry of the list of native functions' calls in progress counts: a slot, the
/// function, and how it was called (ADR-0072).
const NATIVE_CHARGE: u64 = 24;

/// A state that runs Lunaferra's bytecode: a [`Heap`], the register stack, the frames of the Lua
/// functions that are running, and the table of globals.
///
/// [`Vm::load`] puts a chunk's compiled [`Prototype`] in the heap and returns a function of it,
/// and [`Vm::call`] calls a function with arguments and returns its results. The interpreter runs
/// every instruction of the [bytecode spec]. [`Vm::load_text`] compiles source text and loads it
/// the same way.
///
/// # What the standard library gets
///
/// [`Vm::set_output_sink`] sets where `print` writes, [`Vm::set_clock`] gives the state the clock
/// that the time functions read, and [`Vm::registry`] gives a table the state keeps for the
/// standard library's own values (ADR-0054). A native function's [`NativeCall`] gives it the
/// state's clock, a value's text, an index and a test of truth through metamethods, the name its
/// call gives it, and an error's Lua value, which the base library's functions build on.
///
/// # Calls
///
/// A call keeps the function and its arguments in the register stack, and a Lua function's
/// registers after them, so a call takes no memory of its own beyond its slots. The interpreter
/// runs a Lua function called from another without calling itself in Rust, so nesting depth costs
/// no native stack, and a tail call reuses the frame of the function that makes it: a loop of
/// tail calls of any length runs in the stack of one call. A call that would need more than
/// 1,000,000 slots raises [`Error::StackOverflow`], as PUC-Rio Lua 5.5.1's does.
///
/// A native function runs to its end before the call returns. It can call a function and go on
/// with its results ([`NativeCall::call`]), which runs a loop of the interpreter inside its call,
/// counted as a nested call. It can end its call with a protected call, as `pcall` does
/// ([`NativeCall::protected_call`]), which the interpreter runs as a frame of its loop too, so
/// protected calls nest without using the native stack.
///
/// # Coroutines
///
/// [`Heap::create_thread`] makes a coroutine, which a native function resumes with
/// [`NativeCall::resume`] or [`NativeCall::resume_wrapped`], suspends with
/// [`NativeCall::yield_values`], and closes with [`NativeCall::close_thread`], as the `coroutine`
/// library does (ADR-0053, ADR-0065). [`Vm::main_thread`] gives the main thread's object. A
/// coroutine has its own
/// register stack and frames, and the interpreter runs it in the same loop, switching between the
/// threads' stacks and frames, so a coroutine needs no native stack of its own. It yields across
/// `pcall`, `xpcall`, and metamethods, but not across a plain call, a finalizer, a message handler,
/// or the `__close` calls of an error or a `close`, where a yield raises
/// [`Error::YieldAcrossBoundary`], as PUC-Rio Lua 5.5.1's does. [`Vm::thread_status`] gives a
/// coroutine's [`ThreadStatus`], and [`Vm::is_yieldable`] whether it could yield.
///
/// The host resumes a coroutine itself with [`Vm::resume_coroutine`], a call of its own, which can
/// pause the coroutine between two instructions when the call's instruction budget runs out, and
/// closes one with [`Vm::close_coroutine`] (ADR-0037: scripts that wait on the host).
///
/// # Metamethods
///
/// The interpreter calls the metamethods of §2.4 of the Lua 5.5 manual that the VM reads, plus
/// `__contains` for `in` and `__bool` for truth, as [`Heap::set_metatable`] gives values
/// metatables. A metamethod that is a Lua function runs in a frame of its own, as any Lua call
/// does, and its result finishes the instruction that called it when it returns, so metamethods
/// nest without using the native stack. More than 200 of them waiting at once raise
/// [`Error::CStackOverflow`], as PUC-Rio Lua 5.5.1's limit on nested C calls does.
///
/// `==`, `<`, `<=`, and `in` of lists and tuples compare their elements as those operators do,
/// calling `__eq`, `__lt`, or `__le` for a pair of tables (ADR-0050). Such a comparison waits while
/// each metamethod that is a Lua function runs, and goes on when it returns; collections nested more
/// than 200 deep in one comparison raise [`Error::CStackOverflow`].
///
/// # Finalizers
///
/// A table marked for finalization goes to a queue when its last reference is dropped, and its
/// `__gc` runs at the next safe point: after the running instruction, or before [`Vm::call`]
/// returns. A finalizer runs to its end before the next one starts, and one that raises an error
/// is stopped there and gives the warning `error in __gc (` and the error's message and `)`, which
/// goes to the sink [`Vm::set_warning_sink`] set. Before a finalizer runs, its table, and what only
/// the tables waiting for finalizers reach, leave every table of weak values, as §2.5.4 of the Lua
/// 5.5 manual says. Dropping the state runs the finalizers still waiting, then those of every table
/// still marked, in the reverse of the order they were marked.
///
/// # The loop collector
///
/// After an instruction whose allocations pass the schedule's pause, the safe point runs a loop
/// collection ([`Heap::collect`]) before the finalizers that wait, so the finalizers of the marked
/// tables it finds run there too, in the reverse of the order the tables were marked.
/// [`Vm::collect`] runs one on request, as `collectgarbage()` will. No collection runs while a
/// finalizer runs.
///
/// # Errors
///
/// An error unwinds to the innermost protected call, or stops the call that [`Vm::call`] made when
/// none catches it (ADR-0051: protected calls as frames of the one loop). A protected call's
/// message handler runs first, where the error was raised. Then the frames above the protected call
/// are left: the cells of the locals they captured close, so closures made in them keep their
/// values, and their open `<close>` variables close one at a time, the last opened first, each
/// `__close` getting the error's value as its second argument, as PUC-Rio Lua 5.5.1 does. An error
/// that an instruction raises is an [`Error::Runtime`], with the chunk and line it was raised at
/// and the variable its message names, as PUC-Rio's message gives them; its kind is PUC-Rio Lua
/// 5.5.1's where Lua 5.5 has the same error.
///
/// # Example
///
/// ```
/// use lunaferra_compiler::compile;
/// use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};
/// use lunaferra_vm::{Arenas, Value, Vm};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let source = b"local function swap(a, b) return b, a end return swap(1, 2)";
/// let lexed = lex(source, SourceId::new(0), Origin::String, &Limits::default())?;
/// let tree = CompactTree::build(source, &lexed, &parse(source, &lexed)?)?;
///
/// let mut vm = Vm::with_seed(7)?;
/// let chunk = vm.load(compile(source, &lexed, &tree)?)?;
/// assert_eq!(vm.call(chunk, &[])?, [Value::Integer(2), Value::Integer(1)]);
/// vm.heap_mut().release(chunk)?;
/// # Ok(())
/// # }
/// ```
///
/// [bytecode spec]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/bytecode.md
#[derive(Debug)]
pub struct Vm {
    heap: Heap,
    stack: Stack,
    /// The frames of the running thread's Lua functions that called the running one and wait for it
    /// to return, the latest last. The running frame is the interpreter's own.
    frames: Vec<Frame>,
    /// The open cells, by the stack slot each names, from the lowest.
    open: Vec<Open>,
    /// The slots of the open `<close>` variables, from the lowest.
    to_close: Vec<usize>,
    /// The slot after the last value that the latest instruction with open results wrote: "the
    /// top" of the bytecode spec.
    top: usize,
    /// The table of globals, which each loaded chunk gets as its `_ENV`.
    globals: Handle,
    /// The metamethods, finalizers, protected calls, message handlers, plain calls, and resumes
    /// called and not yet returned, in every thread that runs or resumed the running one.
    nested: usize,
    /// The count of nested calls that the running thread's own start from.
    nested_base: usize,
    /// The calls running in the running thread that can't yield.
    nny: usize,
    /// The first protected call that the innermost loop of the interpreter running in the running
    /// thread started, or `None` in a coroutine that no such loop runs in.
    base: Option<usize>,
    /// The protected calls in progress, the innermost last.
    protections: Vec<Protection>,
    /// The running thread's native functions whose calls are in progress, from the lowest slot
    /// (ADR-0072).
    natives: Vec<NativeLevel>,
    /// The running thread's hook (ADR-0072).
    hook: Hook,
    /// Whether the last [`Error::NotIndexable`] that an index or an assignment raised was about the
    /// value the instruction gave it, not about a value its `__index` or `__newindex` led to, so
    /// that the error names the instruction's operand.
    operand_fault: bool,
    /// The levels of the comparisons of lists and tuples in progress, the latest last.
    levels: Vec<compare::Level>,
    /// The comparisons that wait for a metamethod's result, the latest last.
    waiting: Vec<compare::Waiting>,
    /// Where warnings go.
    warnings: Sink<Write>,
    /// Where `print` writes (ADR-0054), and `io.stdout` (ADR-0068).
    output: Sink<Output>,
    /// Where `io.stderr` writes (ADR-0068).
    errors: Sink<Write>,
    /// What `io.stdin` reads (ADR-0068).
    input: Source,
    /// The clock the host gave the state, which the time functions read, or `None` when it gave
    /// none (ADR-0067).
    clock: Option<Rc<dyn Clock>>,
    /// Whether the state's scripts may load and dump precompiled chunks (ADR-0073).
    binary_chunks: bool,
    /// The registry, a table the state makes the first time something asks for it, which holds
    /// the standard library's own values (ADR-0054).
    registry: Option<Handle>,
    /// The running coroutine, or `None` for the main thread.
    running: Option<Handle>,
    /// The main thread's object, which the state makes the first time something asks for it
    /// (ADR-0065).
    main_thread: Option<Handle>,
    /// The main thread's stack, frames, and the rest while a coroutine runs, which hold their
    /// defaults while the main thread runs.
    main: State,
}

/// A closure that gets each whole warning a state raises, or each piece scripts write to
/// `io.stderr`.
type Write = dyn FnMut(&[u8]);

/// A closure that gets each piece of what `print` and `io.stdout` write, and returns whether the
/// script goes on.
type Output = dyn FnMut(&[u8]) -> ControlFlow<()>;

/// A sink the host sets: a closure `W` that gets each warning, each piece of output, or each piece
/// of what scripts write to `io.stderr`, or none, when they are dropped.
struct Sink<W: ?Sized>(Option<Box<W>>);

impl<W: ?Sized> Default for Sink<W> {
    fn default() -> Self {
        Self(None)
    }
}

impl Sink<Write> {
    /// Sends `bytes` to the sink's closure, if the host set one.
    fn send(&mut self, bytes: &[u8]) {
        if let Some(sink) = &mut self.0 {
            sink(bytes);
        }
    }
}

impl Sink<Output> {
    /// Sends `bytes` to the sink's closure, if the host set one, and returns whether the script
    /// goes on: always, without a closure.
    fn send(&mut self, bytes: &[u8]) -> ControlFlow<()> {
        self.0
            .as_mut()
            .map_or(ControlFlow::Continue(()), |sink| sink(bytes))
    }
}

/// What an output sink returns ([`Vm::set_output_sink`]): `()`, when the script always goes on, or
/// a [`ControlFlow`], whose `Break` stops the script with [`Error::Stopped`] (ADR-0079: an output
/// sink may stop the script).
pub trait SinkFlow {
    /// Returns whether the script goes on.
    fn into_flow(self) -> ControlFlow<()>;
}

impl SinkFlow for () {
    fn into_flow(self) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }
}

impl SinkFlow for ControlFlow<()> {
    fn into_flow(self) -> ControlFlow<()> {
        self
    }
}

impl<W: ?Sized> fmt::Debug for Sink<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "Sink(set)"
        } else {
            "Sink(none)"
        })
    }
}

/// The source of a state's standard input that the host sets, or none, when a read finds the end
/// of the input at once.
#[derive(Default)]
struct Source(Option<Box<dyn Read>>);

impl Source {
    /// Reads into `buffer` from the source, as [`Read::read`] does, or reads nothing when the host
    /// set none.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.as_mut().map_or(Ok(0), |source| source.read(buffer))
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "Source(set)"
        } else {
            "Source(none)"
        })
    }
}

/// What the return of a call does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// The call the host or a finalizer made: its return ends the interpreter's loop, and leaves
    /// every result at its function's slot.
    Host,
    /// A call from Lua code, whose caller keeps this many results, or every one for `None`.
    Lua(Option<u8>),
    /// A metamethod's call, whose return finishes the instruction that called it.
    Meta(Finish),
    /// The callee of the innermost protected call: its return ends the protected call with `true`
    /// and its results.
    Protected,
    /// The message handler of the innermost protected call: its first result is the error's new
    /// value, and its return goes on to leave the frames above the protected call.
    Handler,
    /// A `__close` that leaving the frames above the innermost protected call called: its return
    /// goes on with closing them.
    Unwind,
    /// No Lua function: the place of the host, or of the native function a protected call ended,
    /// below the frames that run. A frame of this kind never runs.
    Base,
    /// A coroutine's function: its return ends the coroutine, and its resumer's native function
    /// returns `true` and its results.
    Coroutine,
    /// A protected call's only: the close of a coroutine, whose end gives the native function that
    /// closed it, or that resumed it when it closed itself, its results.
    Closing,
    /// A plain call that a native function called by a Lua function made: its return ends the loop
    /// that runs it, as a host's call's does, and below it is the native function.
    Plain,
    /// A finalizer's call: its return ends the loop that runs it, as a host's call's does, and its
    /// name is `__gc`'s (ADR-0072).
    Finalizer,
    /// A hook's call: its return ends the loop that runs it, as a host's call's does, and below it
    /// is the function the hook runs for (ADR-0072).
    Hook,
}

impl Kind {
    /// Returns the number of results the caller keeps, or `None` for every result.
    const fn wanted(self) -> Option<u8> {
        match self {
            Self::Host
            | Self::Protected
            | Self::Base
            | Self::Coroutine
            | Self::Closing
            | Self::Plain
            | Self::Finalizer
            | Self::Hook => None,
            Self::Lua(wanted) => wanted,
            Self::Meta(Finish::Discard) | Self::Unwind => Some(0),
            Self::Meta(_) | Self::Handler => Some(1),
        }
    }
}

/// What the interpreter's loop does after a call ends or an error is caught.
#[derive(Clone, Copy, Debug)]
enum Flow {
    /// The running frame goes on.
    Run,
    /// The host's call ended with this many results at its function's slot.
    Done(usize),
    /// A call of kind `kind`, whose function was in slot `func`, ended with `count` results from
    /// slot `first`, which its kind delivers.
    Returned {
        func: usize,
        first: usize,
        count: usize,
        kind: Kind,
    },
    /// Leaving the frames above the innermost protected call goes on, with the error's value at
    /// the top of the stack.
    Unwind,
}

/// What the interpreter knows of a running Lua function.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    /// The closure, which the slot `func` holds a counted reference to.
    closure: Handle,
    /// The closure's prototype.
    proto: Handle,
    /// The index of the next instruction.
    pc: usize,
    /// The slot of the function, where its results go.
    func: usize,
    /// The slot of register 0.
    base: usize,
    /// The slot after the last register.
    extent: usize,
    /// The number of extra arguments, which sit directly below `base`.
    varargs: usize,
    /// What its return does.
    kind: Kind,
    /// Whether a tail call made it, in the place of the frame that made the call.
    tail: bool,
    /// The number of `__call` metamethods its call went through, each of which added an argument
    /// (ADR-0072).
    extra: u8,
}

/// Returns the chunk and line of the instruction that `frame`, a Lua function's, runs: the one
/// before its next, which for a waiting frame is the call it waits on. A line the debug information
/// doesn't give is no position, as PUC-Rio's `luaL_where` gives none.
fn frame_position(heap: &Heap, frame: &Frame) -> Option<Position> {
    heap.prototypes.get(frame.proto).ok().and_then(|proto| {
        proto
            .debug
            .lines
            .get(frame.pc.saturating_sub(1))
            .map(|&line| Position::new(&proto.debug.source, Some(line)))
    })
}

/// Returns the chunk and line of the Lua function `level` levels above a native function that
/// `caller` called, with `frames` suspended below, as PUC-Rio Lua 5.5.1's `luaL_where` finds them:
/// `None` for level 0, a native function, the host, or past the last level.
///
/// The levels go down from `caller`, or from a native function when the host or the VM called the
/// native function, such as `pcall` calling `error`. Below a Lua function's frame is the frame
/// that called it, and below a protected call's callee, a `__close` an error called, or a plain
/// call's callee, the native function that made the call; a host's call and a coroutine's function
/// have nothing below them.
pub(crate) fn position_at_level(
    heap: &Heap,
    frames: &[Frame],
    caller: &Frame,
    level: usize,
) -> Option<Position> {
    /// One level: a Lua function's frame with the number of frames below it, a native function
    /// with the number of frames below it, or the end.
    #[derive(Clone, Copy)]
    enum Level {
        Lua(Frame, usize),
        Native(usize),
        End,
    }
    let lua_below = |below: usize| {
        below
            .checked_sub(1)
            .and_then(|index| frames.get(index).map(|&frame| Level::Lua(frame, index)))
            .unwrap_or(Level::End)
    };
    if level == 0 {
        return None;
    }
    let mut at = if caller.kind == Kind::Base {
        Level::Native(frames.len())
    } else {
        Level::Lua(*caller, frames.len())
    };
    for _ in 1..level {
        at = match at {
            Level::Lua(frame, below) => match frame.kind {
                Kind::Host | Kind::Base | Kind::Coroutine | Kind::Closing | Kind::Finalizer => {
                    Level::End
                }
                Kind::Protected | Kind::Unwind | Kind::Plain => Level::Native(below),
                Kind::Lua(_) | Kind::Meta(_) | Kind::Handler | Kind::Hook => lua_below(below),
            },
            Level::Native(below) => lua_below(below),
            Level::End => break,
        };
    }
    match at {
        Level::Lua(frame, _) => frame_position(heap, &frame),
        Level::Native(_) | Level::End => None,
    }
}

impl Frame {
    /// Returns a frame of [`Kind::Base`], which stands for the host or a native function below
    /// the frames that run, and names no closure.
    const fn base() -> Self {
        let none = Handle {
            index: u32::MAX,
            generation: u32::MAX,
        };
        Self {
            closure: none,
            proto: none,
            pc: 0,
            func: 0,
            base: 0,
            extent: 0,
            varargs: 0,
            kind: Kind::Base,
            tail: false,
            extra: 0,
        }
    }
}

/// An open cell, and the slot it names.
#[derive(Clone, Copy, Debug)]
struct Open {
    slot: usize,
    cell: Handle,
}

impl Vm {
    /// Returns a state with an empty table of globals and a heap with a random seed, as
    /// [`Heap::new`] makes it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation.
    pub fn new() -> Result<Self, Error> {
        Self::with_heap(Heap::new())
    }

    /// Returns a state with an empty table of globals and a heap whose hashes use `seed`, as
    /// [`Heap::with_seed`] makes it. Two states with the same seed that do the same things visit
    /// each table's keys in the same order.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation.
    pub fn with_seed(seed: u64) -> Result<Self, Error> {
        Self::with_heap(Heap::with_seed(seed))
    }

    /// Returns a state over `heap`, with a new table of globals.
    ///
    /// The schedule by allocation count starts from the bytes the heap counts then, as if a
    /// collection had just ended.
    fn with_heap(mut heap: Heap) -> Result<Self, Error> {
        heap.new_table(0, 0).map(|globals| {
            heap.restart_schedule();
            Self {
                heap,
                stack: Stack::new(),
                frames: Vec::new(),
                open: Vec::new(),
                to_close: Vec::new(),
                top: 0,
                globals,
                nested: 0,
                nested_base: 0,
                nny: 0,
                base: None,
                protections: Vec::new(),
                natives: Vec::new(),
                hook: Hook::default(),
                operand_fault: false,
                levels: Vec::new(),
                waiting: Vec::new(),
                warnings: Sink::default(),
                output: Sink::default(),
                errors: Sink::default(),
                input: Source::default(),
                clock: None,
                binary_chunks: false,
                registry: None,
                running: None,
                main_thread: None,
                main: State::default(),
            }
        })
    }

    /// Sends each warning the state raises to `sink`, in place of the sink set before, if any. A
    /// warning is a whole message, such as `error in __gc (attempt to call a nil value)`, which
    /// PUC-Rio Lua 5.5.1 sends to its warning function in pieces. A state without a sink drops its
    /// warnings, as `lua` does until a script calls `warn("@on")` (ADR-0048: warnings go to a sink
    /// the host sets).
    ///
    /// The warnings of the finalizers that run when the state is dropped reach the sink too.
    pub fn set_warning_sink(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.warnings = Sink(Some(Box::new(sink)));
    }

    /// Sends `message` to the warning sink, if the host set one.
    fn warn(&mut self, message: &[u8]) {
        self.warnings.send(message);
    }

    /// Sends what `print` writes to `sink`, in place of the sink set before, if any, in the pieces
    /// `print` writes: each argument's text, the tab before it, and the line feed at the end, as
    /// PUC-Rio Lua 5.5.1's `lua_writestring` gets them. A state without a sink drops its output, as
    /// the sandbox spec's default does (ADR-0054).
    ///
    /// The sink returns `()`, or a [`ControlFlow`] that says whether the script goes on
    /// ([`SinkFlow`]). On `ControlFlow::Break`, the write fails with [`Error::Stopped`], which
    /// stops the script as a limit does, so that a host can stop a script whose output has nowhere
    /// to go (ADR-0079).
    pub fn set_output_sink<R: SinkFlow + 'static>(
        &mut self,
        mut sink: impl FnMut(&[u8]) -> R + 'static,
    ) {
        self.output = Sink(Some(Box::new(move |bytes: &[u8]| sink(bytes).into_flow())));
    }

    /// Sends what scripts write to `io.stderr` to `sink`, in place of the sink set before, if any,
    /// in the pieces each write gives it. A state without a sink drops it (ADR-0068: the standard
    /// streams go through the host).
    pub fn set_error_sink(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.errors = Sink(Some(Box::new(sink)));
    }

    /// Gives scripts `source` to read as `io.stdin`, in place of the source set before, if any. A
    /// state without a source finds the end of its input at once (ADR-0068). A read waits as long
    /// as `source` does, which the instruction limit doesn't count.
    pub fn set_input_source(&mut self, source: impl Read + 'static) {
        self.input = Source(Some(Box::new(source)));
    }

    /// Gives the state `clock`, in place of the clock it had, or takes its clock away with `None`.
    /// The time functions of the `os` library read it through [`NativeCall::clock`]. A state starts with no clock, since the standard library has none on
    /// `wasm32-unknown-unknown` (ADR-0028); the `lunaferra` crate gives each state a
    /// [`SystemClock`](crate::SystemClock) where the standard library has one, unless its host
    /// gives another.
    pub fn set_clock(&mut self, clock: Option<Rc<dyn Clock>>) {
        self.clock = clock;
    }

    /// Returns the clock that [`Vm::set_clock`] gave the state, or `None` for none.
    #[must_use]
    pub fn clock(&self) -> Option<&dyn Clock> {
        self.clock.as_deref()
    }

    /// Lets the state's scripts load and dump precompiled chunks, or stops them, as a host grants
    /// the libraries that do (ADR-0073: precompiled chunks only when the host grants them, which
    /// `Libraries::BINARY_CHUNKS` of the `lunaferra` crate does since ADR-0074). A state starts
    /// without them. The standard library reads the switch through
    /// [`NativeCall::binary_chunks`]: `load`, `loadfile`, `dofile`, and `require` take a binary
    /// chunk only with it, and the string library has `string.dump` only when the switch is on as
    /// it is opened. [`Vm::load_binary`] and [`Vm::dump`], which only the host calls, don't read it.
    pub const fn set_binary_chunks(&mut self, on: bool) {
        self.binary_chunks = on;
    }

    /// Returns whether the state's scripts may load and dump precompiled chunks, as
    /// [`Vm::set_binary_chunks`] set it.
    #[must_use]
    pub const fn binary_chunks(&self) -> bool {
        self.binary_chunks
    }

    /// Returns the registry, a table that the state makes the first time it is asked for, and
    /// holds a counted reference to until it is dropped, as PUC-Rio Lua 5.5.1's registry holds the
    /// standard library's own values. A caller that keeps it copies it with [`Heap::increment`].
    /// Scripts can't reach it, until M3.11's `debug.getregistry`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses the table's allocation.
    pub fn registry(&mut self) -> Result<Value, Error> {
        match self.registry {
            Some(registry) => Ok(Value::Table(registry)),
            None => self.heap.new_table(0, 0).map(|registry| {
                self.registry = Some(registry);
                Value::Table(registry)
            }),
        }
    }

    /// Returns the state's heap.
    #[must_use]
    pub const fn heap(&self) -> &Heap {
        &self.heap
    }

    /// Returns the state's heap, to make values and change them.
    pub const fn heap_mut(&mut self) -> &mut Heap {
        &mut self.heap
    }

    /// Returns the table of globals, which the state holds a counted reference to. A caller that
    /// keeps it copies it with [`Heap::increment`].
    #[must_use]
    pub const fn globals(&self) -> Value {
        Value::Table(self.globals)
    }

    /// Puts `prototype`, a chunk's main prototype, and every prototype nested in it in the heap,
    /// and returns a Lua function of it, as a counted reference that the caller owns.
    ///
    /// The function's first upvalue is the table of globals, the chunk's `_ENV`, and any other
    /// upvalue is `nil`, as PUC-Rio's `lua_load` sets them. Each prototype counts the charges of the
    /// memory spec, and the function counts a closure's and a cell's for each upvalue.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation. The objects made
    /// before it stay in the heap until it is dropped.
    pub fn load(&mut self, prototype: Prototype) -> Result<Value, Error> {
        self.load_with(prototype, self.globals())
    }

    /// Calls `function` with `arguments`, and returns its results, as counted references that the
    /// caller owns. The arguments are borrowed: the call counts its own references to them.
    ///
    /// # Errors
    ///
    /// Returns the error that stopped the call, which no protected call in it caught:
    /// [`Error::NotCallable`] when `function` isn't a function and has no `__call` metamethod,
    /// [`Error::StaleHandle`] when it or an argument refers to no live object, an
    /// [`Error::Runtime`] that an instruction of a Lua function raised, with its position, an
    /// [`Error::Value`] that `error` raised, whose value the caller owns, or an error a native
    /// function returned. The state is ready for another call afterward.
    ///
    /// The finalizers that wait run before the call returns, whether it returns its results or an
    /// error, unless a limit or `os.exit` stopped the call: they wait for the next collection then
    /// (ADR-0059).
    ///
    /// The call runs under the state's [`Limits`](crate::Limits): its instruction limit counts the
    /// instructions and work units from the start of the call, finalizers included (ADR-0021), and
    /// a limit's error, [`Error::MemoryLimit`] or [`Error::InstructionLimit`], passes every
    /// protected call and coroutine on its way out, with no message handler or `__close` run for
    /// it, as [`Error::Exit`] from `os.exit` does (ADR-0068).
    pub fn call(&mut self, function: Value, arguments: &[Value]) -> Result<Vec<Value>, Error> {
        let count = arguments.len();
        let results = self.host_run(function, arguments, |vm, frame, func| {
            vm.invoke(frame, func, count, Kind::Host)
        });
        let stopped = matches!(&results, Err(error) if error.is_stop());
        self.end_call(results, stopped).and_then(identity)
    }

    /// Runs a call from the host: starts the instruction budget, pushes `first` and `arguments`
    /// after it, and runs a loop of the interpreter from what `start` makes of the slot of `first`,
    /// the call's function, or the coroutine the host resumes or closes. Returns the results the
    /// loop leaves at that slot, as counted references that the caller owns, or the error that
    /// stopped the call, after abandoning every frame above the slot, so that the stack is as it
    /// was before.
    fn host_run(
        &mut self,
        first: Value,
        arguments: &[Value],
        start: impl FnOnce(&mut Self, &mut Frame, usize) -> Result<Flow, Error>,
    ) -> Result<Vec<Value>, Error> {
        self.heap.start_budget();
        let func = self.stack.len();
        // An error leaves the metamethods it stopped uncounted as they return, so the count goes
        // back to what it was when the call ends either way.
        let nested = self.nested;
        let results = iter::once(&first)
            .chain(arguments)
            .try_for_each(|&value| {
                self.heap
                    .increment(value)
                    .and_then(|()| self.stack.push(value, &mut self.heap))
            })
            .and_then(|()| self.run_from(func, |vm, frame| start(vm, frame, func)))
            .or_else(|error| self.unwind(func, 0).and(Err(error)));
        self.nested = nested;
        self.stack.recover();
        results
    }

    /// Ends a call from the host that `ran` ended: holds every finalizer that waits for the next
    /// collection when the call's instruction budget ran out, as `stopped` says (ADR-0059), and
    /// otherwise runs them. A limit that stops a finalizer then replaces the call's outcome, which
    /// is dropped, and is returned as the error; any other outcome is returned as it was.
    fn end_call(
        &mut self,
        ran: Result<Vec<Value>, Error>,
        stopped: bool,
    ) -> Result<Result<Vec<Value>, Error>, Error> {
        if stopped {
            self.heap.hold_finalizers();
            Ok(ran)
        } else {
            match self.run_finalizers() {
                Ok(()) => Ok(ran),
                // A limit stopped a finalizer, so the call's outcome is dropped for its error.
                Err(limit) => self.drop_outcome(ran).and(Err(limit)),
            }
        }
    }

    /// Releases what `outcome`, a call's, holds: its results, or its error's value.
    fn drop_outcome(&mut self, outcome: Result<Vec<Value>, Error>) -> Result<(), Error> {
        match outcome {
            Ok(results) => results
                .into_iter()
                .try_for_each(|result| self.heap.release(result)),
            Err(error) => self.discard(error),
        }
    }

    /// Returns the first of `results`, a counted reference that the caller owns, or `nil` when
    /// there are none, releasing the others.
    pub(super) fn keep_first(&mut self, results: Vec<Value>) -> Result<Value, Error> {
        let mut results = results.into_iter();
        let first = results.next().unwrap_or(Value::Nil);
        results
            .try_for_each(|other| self.heap.release(other))
            .map(|()| first)
    }

    /// Releases the value of `error` when it is an [`Error::Value`], whose counted reference
    /// whoever drops the error owns.
    fn discard(&mut self, error: Error) -> Result<(), Error> {
        match error {
            Error::Value(value) => self.heap.release(value),
            _ => Ok(()),
        }
    }

    /// Runs the finalizers that wait, those held for this collection first, one loop collection,
    /// and the finalizers it queued, as the host's `Lua::collect` does (ADR-0021: a collection's
    /// finalizers run in the call that ran it). [`Heap::collect`] describes the collection. It is a
    /// call from the host, whose instruction limit counts from its start.
    ///
    /// # Errors
    ///
    /// Returns the error of [`Heap::collect`], and the error of a limit that stopped a finalizer,
    /// after holding the finalizers left for the next collection (ADR-0059). Any other error of a
    /// finalizer becomes a warning instead.
    pub fn collect(&mut self) -> Result<(), Error> {
        self.heap.start_budget();
        self.heap.release_finalizers();
        self.run_finalizers().and_then(|()| {
            let collected = self.heap.collect();
            self.run_finalizers().and(collected.map(drop))
        })
    }

    /// Calls the function in slot `func` with the `count` arguments after it, in a loop of the
    /// interpreter of its own, and returns its results, leaving the stack as long as it was before
    /// the function went in. The call is of kind `kind`, a host's call or a plain call, whose return
    /// ends the loop. It can't yield. Only the protected calls it starts catch its errors; an error
    /// that none catches leaves its frames for the caller to abandon, and leaves each coroutine
    /// that it resumed and that still runs dead.
    fn run(&mut self, func: usize, count: usize, kind: Kind) -> Result<Vec<Value>, Error> {
        self.run_from(func, |vm, frame| vm.invoke(frame, func, count, kind))
    }

    /// Runs a loop of the interpreter as [`Vm::run`] does, from what `begin` starts with the
    /// frame of no function in the host's place: a call of the function in slot `func`, or the
    /// host's resume or close of the coroutine in that slot, whose results the loop leaves there.
    fn run_from(
        &mut self,
        func: usize,
        begin: impl FnOnce(&mut Self, &mut Frame) -> Result<Flow, Error>,
    ) -> Result<Vec<Value>, Error> {
        let (start, outer, nny) = (self.running, self.base, self.nny);
        let base = self.protections.len();
        self.base = Some(base);
        self.nny += 1;
        let mut frame = Frame::base();
        let ran = begin(self, &mut frame)
            .and_then(|flow| self.proceed(&mut frame, flow))
            .or_else(|error| self.catch(&mut frame, error))
            .and_then(|done| match done {
                Some(kept) => Ok(kept),
                None => self.execute(frame),
            });
        if ran.is_err() {
            self.abandon_threads(start);
            self.protections.truncate(base);
        }
        self.base = outer;
        self.nny = nny;
        let kept = ran?;
        let results = (func..func + kept)
            .map(|slot| self.stack.take(slot))
            .collect();
        self.stack.truncate(func, &mut self.heap).map(|()| results)
    }

    /// Abandons every frame of the call whose function is in slot `func`, all but the first
    /// `frames` of the list of suspended frames: closes the cells of the locals they captured,
    /// forgets their `<close>` variables and the comparisons of collections they were running, and
    /// releases every value from `func` on.
    fn unwind(&mut self, func: usize, frames: usize) -> Result<(), Error> {
        self.frames.truncate(frames);
        self.drop_natives(func);
        let open = self.to_close.partition_point(|&slot| slot < func);
        self.to_close.truncate(open);
        self.abandon_comparisons(func)
            .and(self.close(func))
            .and(self.stack.truncate(func, &mut self.heap))
    }

    /// Returns the frame of a call of the Lua function `closure`, in slot `func`, with the `count`
    /// arguments after it, whose caller keeps `wanted` results.
    ///
    /// The stack ends after the arguments the function takes, which releases the values above
    /// them, then grows to the frame's last register, with `nil` in each new slot. A vararg
    /// function's frame starts after all its arguments: its fixed parameters move up to its first
    /// registers, and its extra arguments stay below them, where `VARARG` reads them.
    fn enter(
        &mut self,
        closure: Handle,
        func: usize,
        count: usize,
        kind: Kind,
    ) -> Result<Frame, Error> {
        self.heap
            .closures
            .get(closure)
            .map(|closure| closure.proto)
            .and_then(|proto| {
                self.heap.prototypes.get(proto).map(|prototype| {
                    (
                        proto,
                        usize::from(prototype.params),
                        prototype.is_vararg,
                        usize::from(prototype.max_registers),
                    )
                })
            })
            .and_then(|(proto, params, is_vararg, registers)| {
                let (kept, base, varargs, moved) = if is_vararg {
                    let base = func + 1 + count.max(params);
                    (count, base, count.saturating_sub(params), params)
                } else {
                    (count.min(params), func + 1, 0, 0)
                };
                let extent = base + registers;
                self.stack
                    .truncate(func + 1 + kept, &mut self.heap)
                    .and_then(|()| {
                        self.heap
                            .with_room(|heap| self.stack.ensure(extent, &mut heap.meter))
                    })
                    .and_then(|()| {
                        (0..moved).try_for_each(|index| {
                            let value = self.stack.take(func + 1 + index);
                            self.stack.put(base + index, value, &mut self.heap)
                        })
                    })
                    .map(|()| Frame {
                        closure,
                        proto,
                        pc: 0,
                        func,
                        base,
                        extent,
                        varargs,
                        kind,
                        tail: false,
                        extra: 0,
                    })
            })
    }

    /// Calls the native function of `level`, in its slot, with the `count` arguments after it, for
    /// the running frame `caller`, and returns the number of values it pushed after them and the
    /// request it made, if any. Its call is in progress from now until its results are placed, and
    /// the call hook runs first, if one is set (ADR-0072). An error it returns gets no position, as
    /// an error a C function raises gets none in PUC-Rio (ADR-0051). The frames of a plain call
    /// that failed, and whose error the native dropped, are left before its results are counted.
    fn call_native(
        &mut self,
        caller: &Frame,
        level: NativeLevel,
        count: usize,
    ) -> Result<(usize, Option<Request>), Error> {
        let (native, func) = (level.native, level.slot);
        let first = func + 1;
        let end = first + count;
        let mut request = None;
        let mut failed = None;
        let called = self
            .stack
            .truncate(end, &mut self.heap)
            .and_then(|()| self.begin_native(level))
            .and_then(|()| self.hook_native_call(caller, count))
            .and_then(|()| {
                self.heap
                    .natives
                    .get(native)
                    .map(|native| Rc::clone(&native.function))
            })
            .and_then(|function| {
                let mut call = NativeCall::new(self, native, first, count, *caller);
                let called = function.run(&mut call);
                request = call.request.take();
                failed = call.failed.take();
                called
            });
        match called {
            Ok(()) => failed
                .map_or(Ok(()), |(at, frames)| self.unwind(at, frames))
                .map(|()| {
                    // A protected call of the native's arguments counts them as values it pushed.
                    let start = match request {
                        Some(Request::Protected {
                            called: Called::Arguments,
                            ..
                        }) => first,
                        _ => end,
                    };
                    (self.stack.len().saturating_sub(start), request)
                }),
            Err(error) => {
                let error = if caller.kind == Kind::Base {
                    error
                } else {
                    error.raised_by_native()
                };
                // The handler of a protected call the native asked for is the request's to release.
                match request {
                    Some(Request::Protected {
                        handler: Some(handler),
                        ..
                    }) => self.heap.release(handler).and(Err(error)),
                    _ => Err(error),
                }
            }
        }
    }

    /// Moves the `count` results from slot `first` down to slot `func`, keeping `wanted` of them,
    /// with `nil` for each one missing, or every one for `None`. The stack then ends after the
    /// last kept, which releases every value above it. Returns the number kept.
    fn place_results(
        &mut self,
        func: usize,
        first: usize,
        count: usize,
        wanted: Option<u8>,
    ) -> Result<usize, Error> {
        let kept = wanted.map_or(count, usize::from);
        self.drop_natives(func);
        (0..kept)
            .try_for_each(|index| {
                let value = if index < count {
                    self.stack.take(first + index)
                } else {
                    Value::Nil
                };
                self.stack.put(func + index, value, &mut self.heap)
            })
            .and_then(|()| self.stack.truncate(func + kept, &mut self.heap))
            .map(|()| kept)
    }

    /// Returns from the running frame, `frame`, with the `count` values from slot `first`: closes
    /// the cells of its locals, places its results for its caller, and makes the caller's frame
    /// the running one. A metamethod's return then finishes the instruction that called it. The
    /// return of a protected call's callee, of a message handler, or of a `__close` that an error
    /// called goes on as [`Vm::complete`] says, and a host's call ends the loop.
    fn leave(&mut self, frame: &mut Frame, first: usize, count: usize) -> Result<Flow, Error> {
        let callee = *frame;
        self.close(callee.base)
            .and_then(|()| self.hook_return(&callee, first, count))
            .and_then(|()| self.place_results(callee.func, first, count, callee.kind.wanted()))
            .and_then(|kept| {
                self.top = callee.func + kept;
                match callee.kind {
                    // A frame of no function never runs, so it never returns.
                    Kind::Host | Kind::Base | Kind::Plain | Kind::Finalizer | Kind::Hook => {
                        Ok(Flow::Done(kept))
                    }
                    // A Lua function's frame and a metamethod's always have a caller.
                    Kind::Lua(_) | Kind::Meta(_) => self
                        .frames
                        .pop()
                        .ok_or(Error::InvalidCode)
                        .and_then(|caller| {
                            *frame = caller;
                            self.returned_to(&caller);
                            self.heap
                                .with_room(|heap| self.stack.ensure(caller.extent, &mut heap.meter))
                        })
                        .and_then(|()| match callee.kind {
                            Kind::Meta(finish) => {
                                self.nested -= 1;
                                self.finish(frame, callee.func, finish)
                            }
                            _ => Ok(()),
                        })
                        .map(|()| Flow::Run),
                    Kind::Protected
                    | Kind::Handler
                    | Kind::Unwind
                    | Kind::Coroutine
                    | Kind::Closing => Ok(Flow::Returned {
                        func: callee.func,
                        first: callee.func,
                        count: kept,
                        kind: callee.kind,
                    }),
                }
            })
    }

    /// Delivers the `count` results from slot `first` of a call of kind `kind` whose function was
    /// in slot `func`: runs the return hook of a native function's call, if one is set, places as
    /// many as the kind keeps at `func`, then goes on as the kind says, for `frame`, the caller's
    /// frame when the call was a Lua function's or a metamethod's.
    fn complete(
        &mut self,
        frame: &mut Frame,
        func: usize,
        first: usize,
        count: usize,
        kind: Kind,
    ) -> Result<Flow, Error> {
        let kept = self
            .hook_native_return(frame, func, first, count)
            .and_then(|()| self.place_results(func, first, count, kind.wanted()));
        kept.and_then(|kept| match kind {
            // A frame of no function never calls, so no call returns to one.
            Kind::Host | Kind::Base | Kind::Plain | Kind::Finalizer | Kind::Hook => {
                self.top = func + kept;
                Ok(Flow::Done(kept))
            }
            Kind::Lua(_) => {
                self.top = func + kept;
                self.returned_to(frame);
                self.heap
                    .with_room(|heap| self.stack.ensure(frame.extent, &mut heap.meter))
                    .map(|()| Flow::Run)
            }
            Kind::Meta(finish) => {
                self.top = func + kept;
                self.returned_to(frame);
                self.heap
                    .with_room(|heap| self.stack.ensure(frame.extent, &mut heap.meter))
                    .and_then(|()| {
                        self.nested -= 1;
                        self.finish(frame, func, finish)
                    })
                    .map(|()| Flow::Run)
            }
            Kind::Protected => self
                .innermost()
                .and_then(|protection| self.end_protection(frame, protection, Ok(kept))),
            Kind::Handler => {
                let value = self.stack.take(func);
                self.stack
                    .truncate(func, &mut self.heap)
                    .and_then(|()| self.innermost())
                    .and_then(|protection| self.unwind_to(frame, protection, value))
            }
            Kind::Unwind => {
                self.nested = self.nested.saturating_sub(1);
                self.stack
                    .truncate(func, &mut self.heap)
                    .map(|()| Flow::Unwind)
            }
            Kind::Coroutine => self.end_coroutine(frame, func, kept),
            Kind::Closing => self.end_close(frame, kept),
        })
    }

    /// Goes on from `flow` until a Lua frame runs, returning `None`, or the host's call ends,
    /// returning its number of results: delivers each call's results, and leaves the frames above
    /// the innermost protected call while an error unwinds to it.
    fn proceed(&mut self, frame: &mut Frame, flow: Flow) -> Result<Option<usize>, Error> {
        let mut flow = flow;
        loop {
            flow = match flow {
                Flow::Run => return Ok(None),
                Flow::Done(kept) => return Ok(Some(kept)),
                Flow::Returned {
                    func,
                    first,
                    count,
                    kind,
                } => self.complete(frame, func, first, count, kind)?,
                Flow::Unwind => self.close_next(frame)?,
            };
        }
    }

    /// Closes every open cell that names slot `level` or one above it, over the value of its slot.
    fn close(&mut self, level: usize) -> Result<(), Error> {
        let start = self.open.partition_point(|open| open.slot < level);
        self.open
            .drain(start..)
            .try_for_each(|open| self.heap.close_cell(open.cell, self.stack.get(open.slot)))
    }

    /// Returns the open cell that names `slot` of the running thread's stack, with one more counted
    /// reference, making a new one when no closure holds one, as a counted reference that the
    /// caller owns. Closures made in one frame that capture the same local share its cell. A
    /// coroutine's cell holds a counted reference to the coroutine.
    fn open_cell(&mut self, slot: usize) -> Result<Handle, Error> {
        let at = self.open.partition_point(|open| open.slot < slot);
        let len = self.open.len() + 1;
        let found = self
            .open
            .get(at)
            .filter(|open| open.slot == slot)
            .map(|open| open.cell);
        match found {
            Some(cell) if self.heap.cells.increment(cell).is_ok() => Ok(cell),
            // The list doesn't hold its cells, so one that every closure let go of was freed, and
            // a new cell takes its place.
            // The list's room and the cell's come first, so that the cell, which holds a reference
            // to the coroutine, can't be refused for want of memory.
            _ => self
                .heap
                .with_room(|heap| {
                    meter::reserve(&mut self.open, len, MAX_SLOTS, OPEN_CHARGE, &mut heap.meter)
                })
                .and_then(|()| self.heap.make_room(Cell::CHARGE))
                .and_then(|()| {
                    self.running
                        .map_or(Ok(()), |thread| self.heap.threads.increment(thread))
                })
                .and_then(|()| {
                    self.heap.create_cell(Cell::Open {
                        thread: self.running,
                        slot: u32::try_from(slot).unwrap_or(u32::MAX),
                    })
                })
                .inspect(|&cell| {
                    let open = Open { slot, cell };
                    match self.open.get_mut(at).filter(|place| place.slot == slot) {
                        Some(place) => *place = open,
                        None => self.open.insert(at, open),
                    }
                }),
        }
    }
}

#[cfg(test)]
mod tests {
    use lunaferra_compiler::compile;
    use lunaferra_syntax::{CompactTree, Limits, Origin, SourceId, lex, parse};

    use super::*;
    use crate::Arenas;

    /// Compiles `source`, runs it in `vm`, and returns how many results it gave, releasing them.
    fn run(vm: &mut Vm, source: &str) -> usize {
        let bytes = source.as_bytes();
        let lexed = lex(bytes, SourceId::new(0), Origin::String, &Limits::default()).unwrap();
        let tree = CompactTree::build(
            bytes,
            &lexed,
            &parse(bytes, &lexed).expect("the source reads within the budget"),
        )
        .unwrap();
        let chunk = vm.load(compile(bytes, &lexed, &tree).unwrap()).unwrap();
        let results = vm.call(chunk, &[]).unwrap();
        let count = results.len();
        for value in results.into_iter().chain([chunk]) {
            vm.heap.release(value).unwrap();
        }
        count
    }

    /// Returns a chunk of `n` functions, each calling the one before it, in a tail call when
    /// `tail` is true; the first returns a string, and the chunk calls the last.
    fn chain(n: usize, tail: bool) -> String {
        let mut source = String::from("local function f0() return \"done\" end\n");
        for index in 1..n {
            let previous = index - 1;
            let body = if tail {
                format!("return f{previous}()")
            } else {
                format!("local result = f{previous}() return result")
            };
            source.push_str(&format!("local function f{index}() {body} end\n"));
        }
        source.push_str(&format!("return f{}()", n - 1));
        source
    }

    #[test]
    fn a_chain_of_tail_calls_suspends_no_frame() {
        let mut vm = Vm::with_seed(0).unwrap();
        assert_eq!(run(&mut vm, &chain(150, true)), 1);
        assert_eq!(vm.frames.capacity(), 0);
        // Without tail calls, the 149 callers of the first wait, and the list grows by the rule
        // to 256 frames.
        assert_eq!(run(&mut vm, &chain(150, false)), 1);
        assert_eq!(vm.frames.capacity(), 256);
        assert!(vm.frames.is_empty());
    }

    #[test]
    fn a_frame_takes_no_more_than_its_charge() {
        assert!(size_of::<Frame>() as u64 <= FRAME_CHARGE);
        assert!(size_of::<Open>() as u64 <= OPEN_CHARGE);
        assert!(size_of::<usize>() as u64 <= CLOSE_CHARGE);
        assert!(size_of::<Protection>() as u64 <= PROTECTION_CHARGE);
    }

    #[test]
    fn a_sink_shows_whether_it_is_set() {
        let mut vm = Vm::with_seed(0).unwrap();
        assert_eq!(format!("{:?}", vm.warnings), "Sink(none)");
        // Without a sink, a warning goes nowhere.
        vm.warn(b"dropped");
        let warnings = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&warnings);
        vm.set_warning_sink(move |warning| sink.borrow_mut().push(warning.to_vec()));
        assert_eq!(format!("{:?}", vm.warnings), "Sink(set)");
        vm.warn(b"kept");
        assert_eq!(*warnings.borrow(), [b"kept".to_vec()]);
    }
}
