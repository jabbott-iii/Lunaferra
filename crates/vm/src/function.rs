//! Functions: the prototypes that hold a state's compiled code, the Lua closures and native
//! functions that scripts call, and the cells that hold the locals closures capture. It is a module
//! of its own because these four kinds of object refer to each other, and the heap and the
//! interpreter both build on them.
//!
//! A closure shares its prototype with every other closure of the same function, so the
//! prototype is an object of its own, counted like any other: each closure and each enclosing
//! prototype holds a reference to it. A captured local lives in a cell. While the local's frame
//! runs, the cell is *open* and names the local's stack slot; when the frame returns, or a `CLOSE`
//! leaves the local's block, the cell is *closed* and holds the value itself, so closures made in
//! one call share the local and keep it after the call returns.

use lunaferra_bytecode::{Constant, DebugInfo, Prototype, UpvalueDesc};

use crate::error::Position;
use crate::meter::charge;
use crate::stack::Stack;
use crate::vm::{Frame, position_at_level};
use crate::{Arenas, Error, Handle, Heap, Object, Value};

/// The bytes each word of a prototype's code counts.
const WORD_CHARGE: u64 = 4;

/// The bytes each constant of a prototype counts: a [`Value`].
const CONSTANT_CHARGE: u64 = 16;

/// The bytes each child of a prototype counts: a [`Handle`].
const CHILD_CHARGE: u64 = 8;

/// The bytes each upvalue description of a prototype counts.
const UPVALUE_CHARGE: u64 = 2;

/// The bytes each line of a prototype's debug information counts.
const LINE_CHARGE: u64 = 4;

/// The bytes each span of a prototype's debug information counts.
const SPAN_CHARGE: u64 = 8;

/// The bytes each local variable of a prototype's debug information counts, on top of its name's.
const LOCAL_CHARGE: u64 = 32;

/// The bytes each upvalue name of a prototype's debug information counts, on top of its bytes.
const NAME_CHARGE: u64 = 16;

/// The bytes each cell of a closure counts: a [`Handle`].
const CELL_CHARGE: u64 = 8;

/// A function's compiled code in a state: a [`Prototype`] whose constants are values in the heap
/// and whose children are prototypes in the heap.
#[derive(Debug)]
pub(crate) struct Proto {
    /// The instructions, one word each.
    pub(crate) code: Vec<u32>,
    /// The constants, each a counted reference.
    pub(crate) constants: Vec<Value>,
    /// The prototypes of the functions defined in this one, each a counted reference.
    pub(crate) children: Vec<Handle>,
    /// Where each upvalue of a closure of this prototype comes from.
    pub(crate) upvalues: Vec<UpvalueDesc>,
    /// The number of fixed parameters.
    pub(crate) params: u8,
    /// Whether the function takes extra arguments with `...`.
    pub(crate) is_vararg: bool,
    /// The number of registers the function's frame needs.
    pub(crate) max_registers: u8,
    /// The names, lines, and spans of the code.
    pub(crate) debug: DebugInfo,
}

impl Object for Proto {
    /// The slot that holds a prototype takes 232 bytes on a 64-bit target, and fewer on a 32-bit
    /// one. Its code, constants, children, upvalue descriptions, and debug information count on top
    /// of this.
    const CHARGE: u64 = 232;
}

impl Proto {
    /// Returns the bytes the prototype's parts count, by their lengths: 4 for each word of code, 16
    /// for each constant, 8 for each child, 2 for each upvalue description, and for its debug
    /// information 1 for each byte of the chunk's name, 4 for each line, 8 for each span, 32 and
    /// its name's bytes for each local, and 16 and its bytes for each upvalue name.
    pub(crate) fn parts_charge(&self) -> u64 {
        let debug = &self.debug;
        let locals = debug.locals.iter().fold(0, |bytes: u64, local| {
            bytes
                .saturating_add(LOCAL_CHARGE)
                .saturating_add(charge(local.name.len(), 1))
        });
        let names = debug.upvalue_names.iter().fold(0, |bytes: u64, name| {
            bytes
                .saturating_add(NAME_CHARGE)
                .saturating_add(charge(name.len(), 1))
        });
        [
            charge(self.code.len(), WORD_CHARGE),
            charge(self.constants.len(), CONSTANT_CHARGE),
            charge(self.children.len(), CHILD_CHARGE),
            charge(self.upvalues.len(), UPVALUE_CHARGE),
            charge(debug.source.len(), 1),
            charge(debug.lines.len(), LINE_CHARGE),
            charge(debug.spans.len(), SPAN_CHARGE),
            locals,
            names,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

/// A Lua function: a prototype, and a cell for each of its upvalues.
#[derive(Debug)]
pub(crate) struct Closure {
    /// The prototype, a counted reference.
    pub(crate) proto: Handle,
    /// The cells of the upvalues, in the order of the prototype's upvalue descriptions, each a
    /// counted reference.
    pub(crate) cells: Vec<Handle>,
}

impl Object for Closure {
    /// The slot that holds a closure takes 48 bytes on a 64-bit target, and fewer on a 32-bit one.
    /// Its cells count 8 bytes each on top of this.
    const CHARGE: u64 = 48;
}

impl Closure {
    /// Returns the bytes the closure's cells count: 8 for each.
    pub(crate) fn parts_charge(&self) -> u64 {
        charge(self.cells.len(), CELL_CHARGE)
    }
}

/// A Rust function that scripts call as they call a Lua function.
///
/// It gets a [`NativeCall`], which holds the call's arguments and the heap, and returns its
/// results by pushing them with [`NativeCall::push`]. An error it returns is raised where the
/// script called it.
///
/// A native function can't call Lua and go on afterward, but it can end its call with a protected
/// call of a function, as `pcall` does, with [`NativeCall::protected_call`], whose outcome becomes
/// its results (ADR-0051).
pub type NativeFunction = fn(&mut NativeCall<'_>) -> Result<(), Error>;

/// A native function in the heap.
#[derive(Debug)]
pub(crate) struct Native {
    /// The Rust function.
    pub(crate) function: NativeFunction,
}

impl Object for Native {
    /// The slot that holds a native function takes 24 bytes on a 64-bit target, and fewer on a
    /// 32-bit one.
    const CHARGE: u64 = 24;
}

/// A cell that holds a local variable a closure captured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cell {
    /// The local's frame still runs, and the local is in this slot of the register stack, which
    /// holds the counted reference.
    Open(usize),
    /// The local's frame returned, or its block ended, and the cell holds its value, a counted
    /// reference.
    Closed(Value),
}

impl Object for Cell {
    /// The slot that holds a cell takes 40 bytes on a 64-bit target, and fewer on a 32-bit one.
    const CHARGE: u64 = 40;
}

/// What a native function gets when a script or the host calls it: its arguments, the heap, the
/// place for its results, and the positions of the Lua functions that called it.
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
    pub(crate) heap: &'a mut Heap,
    pub(crate) stack: &'a mut Stack,
    /// The stack slot of the first argument.
    pub(crate) first: usize,
    /// The number of arguments.
    pub(crate) count: usize,
    /// The frames of the Lua functions that wait for a call to return.
    pub(crate) frames: &'a [Frame],
    /// The frame of the Lua function that called the native function, or a frame of no function
    /// when the host or the VM did.
    pub(crate) caller: Frame,
    /// The protected call the native function asked for, if any.
    pub(crate) request: Option<Request>,
}

/// A protected call a native function asked for: the VM calls the first value it pushed with the
/// others, and the native's results are the outcome.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Request {
    /// The message handler, a counted reference, if any.
    pub(crate) handler: Option<Value>,
}

impl NativeCall<'_> {
    /// Returns the heap, to make values, read them, and count their references.
    pub const fn heap(&mut self) -> &mut Heap {
        self.heap
    }

    /// Returns the call's arguments, in order. The call holds their counted references.
    #[must_use]
    pub fn arguments(&self) -> &[Value] {
        self.stack.slice(self.first, self.count)
    }

    /// Adds `value`, a counted reference that the call takes over, to the call's results, after
    /// those pushed before it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StackOverflow`] when the register stack already holds 1,000,000 slots, and
    /// [`Error::OutOfMemory`] when it can't grow. The call releases `value` then.
    pub fn push(&mut self, value: Value) -> Result<(), Error> {
        self.stack.push(value, self.heap)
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
    /// call: the 201st nested at once ends with `false` and `C stack overflow`.
    ///
    /// Asking again replaces the earlier request, releasing its handler. An error the native
    /// function returns cancels the request.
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
        let earlier = self.request.replace(Request { handler });
        let released = match earlier {
            Some(Request {
                handler: Some(handler),
            }) => self.heap.release(handler),
            _ => Ok(()),
        };
        // With nothing pushed, the function called is `nil`, in a slot of its own.
        let pushed = self.stack.len() > self.first + self.count;
        released.and_then(|()| {
            if pushed {
                Ok(())
            } else {
                self.push(Value::Nil)
            }
        })
    }

    /// Returns the chunk and line that the Lua function `level` levels up is running, as PUC-Rio
    /// Lua 5.5.1's `luaL_where` finds them for `error` and the library's argument errors: level 1
    /// is the function that called this native function, level 2 the one that called that, and so
    /// on. Returns `None` for level 0, which is this function, for a level that is a native
    /// function, such as `pcall` below the function it called, or the host, and past the last.
    #[must_use]
    pub fn position(&self, level: usize) -> Option<Position> {
        position_at_level(self.heap, self.frames, &self.caller, level)
    }
}

/// A prototype waiting for its children to load, with the handles of those loaded so far.
struct Pending {
    prototype: Prototype,
    children: std::vec::IntoIter<Prototype>,
    loaded: Vec<Result<Handle, Error>>,
}

impl Pending {
    /// Returns `prototype`, with its children taken out to load first.
    fn new(mut prototype: Prototype) -> Self {
        let children = std::mem::take(&mut prototype.children).into_iter();
        Self {
            prototype,
            children,
            loaded: Vec::new(),
        }
    }
}

impl Heap {
    /// Puts `root` and every prototype nested in it in the heap, children first, and returns the
    /// root's handle, a counted reference that the caller owns. Each string constant becomes a
    /// string in the heap. It works from a list of its own instead of recursing, so a prototype
    /// nested to any depth takes the same stack.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when an allocation fails. The objects made before it stay in
    /// the heap until it is dropped, as [`Arena::insert`](crate::Arena::insert) leaves an object's
    /// references when it can't insert it.
    pub(crate) fn load(&mut self, root: Prototype) -> Result<Handle, Error> {
        let mut parents: Vec<Pending> = Vec::new();
        let mut current = Pending::new(root);
        loop {
            if let Some(child) = current.children.next() {
                parents.push(std::mem::replace(&mut current, Pending::new(child)));
                continue;
            }
            let loaded = self.insert_proto(current.prototype, current.loaded);
            match parents.pop() {
                Some(parent) => {
                    current = parent;
                    current.loaded.push(loaded);
                }
                None => return loaded,
            }
        }
    }

    /// Puts `prototype`, whose children are already in the heap as `children`, in the heap.
    fn insert_proto(
        &mut self,
        prototype: Prototype,
        children: Vec<Result<Handle, Error>>,
    ) -> Result<Handle, Error> {
        let Prototype {
            code,
            constants,
            upvalues,
            params,
            is_vararg,
            max_registers,
            debug,
            ..
        } = prototype;
        children
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .and_then(|children| {
                constants
                    .into_iter()
                    .map(|constant| self.constant(constant))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|constants| Proto {
                        code,
                        constants,
                        children,
                        upvalues,
                        params,
                        is_vararg,
                        max_registers,
                        debug,
                    })
            })
            .and_then(|proto| {
                let charge = proto.parts_charge();
                self.prototypes
                    .insert(proto, &mut self.meter)
                    .inspect(|_| self.meter.charge(charge))
            })
    }

    /// Returns `constant` as a value, a counted reference that the caller owns.
    fn constant(&mut self, constant: Constant) -> Result<Value, Error> {
        match constant {
            Constant::Nil => Ok(Value::Nil),
            Constant::Boolean(value) => Ok(Value::Boolean(value)),
            Constant::Integer(value) => Ok(Value::Integer(value)),
            Constant::Float(value) => Ok(Value::Float(value)),
            Constant::String(bytes) => self.create_string(&bytes),
        }
    }

    /// Returns a new closure of the prototype `proto` with `cells`, taking over the counted
    /// references to both, as a counted reference that the caller owns. A closure counts 48 bytes
    /// and 8 for each cell.
    pub(crate) fn create_closure(
        &mut self,
        proto: Handle,
        cells: Vec<Handle>,
    ) -> Result<Handle, Error> {
        let closure = Closure { proto, cells };
        let charge = closure.parts_charge();
        self.closures
            .insert(closure, &mut self.meter)
            .inspect(|_| self.meter.charge(charge))
    }

    /// Returns a new cell holding `cell`, as a counted reference that the caller owns. A cell
    /// counts 40 bytes.
    pub(crate) fn create_cell(&mut self, cell: Cell) -> Result<Handle, Error> {
        self.cells.insert(cell, &mut self.meter)
    }

    /// Closes the open cell `cell` over `value`, the value of its slot, which it then holds a
    /// counted reference to. A cell that no closure holds any more was freed, and closing it does
    /// nothing.
    pub(crate) fn close_cell(&mut self, cell: Handle, value: Value) -> Result<(), Error> {
        if self.cells.get(cell).is_err() {
            return Ok(());
        }
        self.increment(value).and_then(|()| {
            self.cells
                .get_mut(cell)
                .map(|place| *place = Cell::Closed(value))
        })
    }

    /// Returns a new native function that calls `function`, as a counted reference that the
    /// caller owns. A native function counts 24 bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OutOfMemory`] when the system refuses an allocation, or the arena of native
    /// functions already holds `u32::MAX` of them.
    pub fn create_native(&mut self, function: NativeFunction) -> Result<Value, Error> {
        self.natives
            .insert(Native { function }, &mut self.meter)
            .map(Value::Native)
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use lunaferra_bytecode::{ByteRange, LocalVar};

    use super::*;

    // `Arena::new` checks each object's charge against its slot when it compiles, so these check
    // the elements of the buffers the objects hold.
    #[test]
    fn the_charges_cover_the_types_they_stand_for() {
        assert!(size_of::<u32>() as u64 <= WORD_CHARGE);
        assert!(size_of::<Value>() as u64 <= CONSTANT_CHARGE);
        assert!(size_of::<Handle>() as u64 <= CHILD_CHARGE);
        assert!(size_of::<Handle>() as u64 <= CELL_CHARGE);
        assert!(size_of::<UpvalueDesc>() as u64 <= UPVALUE_CHARGE);
        assert!(size_of::<u32>() as u64 <= LINE_CHARGE);
        assert!(size_of::<ByteRange>() as u64 <= SPAN_CHARGE);
        assert!(size_of::<LocalVar>() as u64 <= LOCAL_CHARGE);
        assert!(size_of::<Box<str>>() as u64 <= NAME_CHARGE);
    }

    #[test]
    fn a_prototype_counts_each_of_its_parts() {
        let mut debug = DebugInfo::default();
        debug.source = Box::from(&b"=test"[..]);
        debug.lines = vec![1, 1];
        debug.spans = vec![ByteRange::default()];
        debug.locals = vec![LocalVar {
            name: Box::from("x"),
            register: 0,
            start: 0,
            end: 2,
        }];
        debug.upvalue_names = vec![Box::from("_ENV")];
        let proto = Proto {
            code: vec![0, 0],
            constants: vec![Value::Nil; 3],
            children: Vec::new(),
            upvalues: vec![UpvalueDesc::Register(0)],
            params: 0,
            is_vararg: false,
            max_registers: 1,
            debug,
        };
        // 2 words, 3 constants, 1 upvalue description, then 5 bytes of name, 2 lines, 1 span,
        // a local of 1 byte, and an upvalue name of 4.
        assert_eq!(
            proto.parts_charge(),
            2 * 4 + 3 * 16 + 2 + 5 + 2 * 4 + 8 + (32 + 1) + (16 + 4)
        );
    }
}
