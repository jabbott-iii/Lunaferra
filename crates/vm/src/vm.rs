//! The state that runs code: [`Vm`] holds a heap, the register stack, the frames of the Lua
//! functions that are running, and the cells of the locals they captured, and runs prototypes in
//! its interpreter. It is a module of its own because calls, returns, and closing cells change all
//! of these together; the interpreter's loop, in a module inside this one, runs the instructions.

mod for_loop;
mod interpreter;
mod operators;
mod text;

use std::iter;

use lunaferra_bytecode::Prototype;

use crate::function::{Cell, NativeCall};
use crate::meter;
use crate::stack::{MAX_SLOTS, Stack};
use crate::{Error, Handle, Heap, Value};

/// The bytes each frame of the list of suspended frames counts.
const FRAME_CHARGE: u64 = 64;

/// The bytes each entry of the list of open cells counts: a slot and a handle.
const OPEN_CHARGE: u64 = 16;

/// A state that runs Lunaferra's bytecode: a [`Heap`], the register stack, the frames of the Lua
/// functions that are running, and the table of globals.
///
/// [`Vm::load`] puts a chunk's compiled [`Prototype`] in the heap and returns a function of it,
/// and [`Vm::call`] calls a function with arguments and returns its results. The interpreter runs
/// every instruction of the [bytecode spec] but those of lists and tuples, which M2.18 builds, and
/// an f-string field's format spec, which M3.4 builds: until then, each raises
/// [`Error::NotRunYet`] (ADR-0046, ADR-0047), as does an f-string field that holds a table or a
/// function, whose text M2.13 builds. Tables are read and written without metamethods, which M2.10
/// builds, so the operators work on numbers, strings, and tables as they are.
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
/// A native function runs to its end before the call returns, and can't call back into Lua yet.
///
/// # Errors
///
/// An error stops the call that [`Vm::call`] made, closes the cells of the locals its frames
/// captured, so closures made in it keep their values, and releases every value its frames held.
/// Its message is PUC-Rio Lua 5.5.1's where Lua 5.5 has the same error, without the `chunk:line:`
/// before it or the variable it names after it, which M2.11 adds.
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
/// let tree = CompactTree::build(source, &lexed, &parse(source, &lexed))?;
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
    /// The frames of the Lua functions that called the running one and wait for it to return,
    /// the latest last. The running frame is the interpreter's own.
    frames: Vec<Frame>,
    /// The open cells, by the stack slot each names, from the lowest.
    open: Vec<Open>,
    /// The slot after the last value that the latest instruction with open results wrote: "the
    /// top" of the bytecode spec.
    top: usize,
    /// The table of globals, which each loaded chunk gets as its `_ENV`.
    globals: Handle,
}

/// What the interpreter knows of a running Lua function.
#[derive(Clone, Copy, Debug)]
struct Frame {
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
    /// The number of results the caller keeps, or `None` for every result.
    wanted: Option<u8>,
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
    fn with_heap(mut heap: Heap) -> Result<Self, Error> {
        heap.new_table(0, 0).map(|globals| Self {
            heap,
            stack: Stack::new(),
            frames: Vec::new(),
            open: Vec::new(),
            top: 0,
            globals,
        })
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
        let upvalues = prototype.upvalues.len();
        let globals = self.globals();
        self.heap
            .load(prototype)
            .and_then(|proto| {
                iter::once(globals)
                    .chain(iter::repeat(Value::Nil))
                    .take(upvalues)
                    .map(|value| {
                        self.heap
                            .increment(value)
                            .and_then(|()| self.heap.create_cell(Cell::Closed(value)))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .and_then(|cells| self.heap.create_closure(proto, cells))
            })
            .map(Value::Function)
    }

    /// Calls `function` with `arguments`, and returns its results, as counted references that the
    /// caller owns. The arguments are borrowed: the call counts its own references to them.
    ///
    /// # Errors
    ///
    /// Returns the error that stopped the call: [`Error::NotCallable`] when `function` isn't a
    /// function, [`Error::StaleHandle`] when it or an argument refers to no live object, a runtime
    /// error a Lua function raised, or an error a native function returned. The state is ready for
    /// another call afterward.
    pub fn call(&mut self, function: Value, arguments: &[Value]) -> Result<Vec<Value>, Error> {
        let func = self.stack.len();
        iter::once(&function)
            .chain(arguments)
            .try_for_each(|&value| {
                self.heap
                    .increment(value)
                    .and_then(|()| self.stack.push(value, &mut self.heap))
            })
            .and_then(|()| self.run(func, arguments.len()))
            .or_else(|error| self.unwind(func).and(Err(error)))
    }

    /// Calls the function in slot `func` with the `count` arguments after it, and returns its
    /// results, leaving the stack as long as it was before the function went in.
    fn run(&mut self, func: usize, count: usize) -> Result<Vec<Value>, Error> {
        let kept = match self.stack.get(func) {
            Value::Function(closure) => self
                .enter(closure, func, count, None)
                .and_then(|frame| self.execute(frame)),
            Value::Native(native) => self
                .call_native(native, func, count)
                .and_then(|results| self.place_results(func, func + 1 + count, results, None)),
            other => Err(Error::NotCallable(other.type_name())),
        }?;
        let results = (func..func + kept)
            .map(|slot| self.stack.take(slot))
            .collect();
        self.stack.truncate(func, &mut self.heap).map(|()| results)
    }

    /// Abandons every frame of the call whose function is in slot `func`: closes the cells of the
    /// locals they captured, and releases every value from `func` on.
    fn unwind(&mut self, func: usize) -> Result<(), Error> {
        self.frames.clear();
        self.close(func)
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
        wanted: Option<u8>,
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
                    .and_then(|()| self.stack.ensure(extent, &mut self.heap.meter))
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
                        wanted,
                    })
            })
    }

    /// Calls the native function `native`, in slot `func`, with the `count` arguments after it,
    /// and returns the number of results it pushed after them.
    fn call_native(&mut self, native: Handle, func: usize, count: usize) -> Result<usize, Error> {
        let first = func + 1;
        let end = first + count;
        self.stack
            .truncate(end, &mut self.heap)
            .and_then(|()| self.heap.natives.get(native).map(|native| native.function))
            .and_then(|function| {
                function(&mut NativeCall {
                    heap: &mut self.heap,
                    stack: &mut self.stack,
                    first,
                    count,
                })
            })
            .map(|()| self.stack.len().saturating_sub(end))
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
    /// the running one. Returns the number of results when the frame was the one the host called,
    /// whose results stay at its function's slot.
    fn leave(
        &mut self,
        frame: &mut Frame,
        first: usize,
        count: usize,
    ) -> Result<Option<usize>, Error> {
        self.close(frame.base)
            .and_then(|()| self.place_results(frame.func, first, count, frame.wanted))
            .and_then(|kept| {
                self.top = frame.func + kept;
                match self.frames.pop() {
                    Some(caller) => {
                        *frame = caller;
                        self.stack
                            .ensure(caller.extent, &mut self.heap.meter)
                            .map(|()| None)
                    }
                    None => Ok(Some(kept)),
                }
            })
    }

    /// Closes every open cell that names slot `level` or one above it, over the value of its slot.
    fn close(&mut self, level: usize) -> Result<(), Error> {
        let start = self.open.partition_point(|open| open.slot < level);
        self.open
            .drain(start..)
            .try_for_each(|open| self.heap.close_cell(open.cell, self.stack.get(open.slot)))
    }

    /// Returns the open cell that names `slot`, with one more counted reference, making a new one
    /// when no closure holds one, as a counted reference that the caller owns. Closures made in
    /// one frame that capture the same local share its cell.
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
            _ => self.heap.create_cell(Cell::Open(slot)).and_then(|cell| {
                meter::reserve(
                    &mut self.open,
                    len,
                    MAX_SLOTS,
                    OPEN_CHARGE,
                    &mut self.heap.meter,
                )
                .map(|()| {
                    let open = Open { slot, cell };
                    match self.open.get_mut(at).filter(|place| place.slot == slot) {
                        Some(place) => *place = open,
                        None => self.open.insert(at, open),
                    }
                    cell
                })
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
        let tree = CompactTree::build(bytes, &lexed, &parse(bytes, &lexed)).unwrap();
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
    }
}
