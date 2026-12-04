//! A state and the chunks it runs: [`Lua`], the [`Options`] it is made with, and [`Chunk`], which
//! [`Lua::load`] gives. They are a module of their own because they are the API's one way into the
//! VM: each call goes through them to `lunaferra-vm` and `lunaferra-stdlib`.

use lunaferra_stdlib::open_base;
use lunaferra_vm::{Arenas, Collection, Heap, Vm};

use crate::error::{convert, runtime};
use crate::{Error, FromLua, Value};

/// The most bytes of a chunk's name that a message shows: PUC-Rio Lua 5.5.1's `LUA_IDSIZE`, which
/// counts the C string's terminating zero.
const ID_SIZE: usize = 60;

/// The options a state is made with.
///
/// The minimal API has one; M3.1 adds the libraries, the limits, the loop collector's schedule,
/// and the clock that [`specs/lunaferra.md`] sketches. More will come, so a host starts from
/// [`Options::default`] and changes what it needs:
///
/// ```
/// use lunaferra::Options;
///
/// let options = Options::default().hash_seed(7);
/// assert_eq!(options.hash_seed, Some(7));
/// ```
///
/// [`specs/lunaferra.md`]: https://github.com/jabbott-iii/Lunaferra/blob/main/docs/specs/lunaferra.md
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Options {
    /// The seed of the state's string hashes, or `None` for a random one, as PUC-Rio Lua 5.5
    /// takes. Two states with the same seed that run the same script visit each table's keys in
    /// the same order and collect at the same points, so a host that needs runs to repeat exactly
    /// fixes it (ADR-0020).
    pub hash_seed: Option<u64>,
}

impl Options {
    /// Returns these options with `seed` as the hash seed.
    #[must_use]
    pub const fn hash_seed(self, seed: u64) -> Self {
        Self {
            hash_seed: Some(seed),
        }
    }
}

/// A Lunaferra state: a heap, its globals, and the base library, which runs the chunks the host
/// loads.
///
/// Dropping the state runs the finalizers of the objects still marked for one, which may print
/// through the output sink, and frees every object.
#[derive(Debug)]
pub struct Lua {
    vm: Vm,
}

impl Lua {
    /// Returns a new state with the base library, whose hash seed `options` fixes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Runtime`] with `not enough memory` when the system refuses an allocation.
    pub fn new(options: Options) -> Result<Self, Error> {
        options
            .hash_seed
            .map_or_else(Vm::new, Vm::with_seed)
            .and_then(|mut vm| open_base(&mut vm).map(|()| Self { vm }))
            .map_err(runtime)
    }

    /// Sends what `print` writes to `sink`, in place of the sink set before, in the pieces `print`
    /// writes: each argument's text, the tab before it, and the line feed at the end. A state
    /// without a sink drops its output, as the sandbox spec's default does.
    pub fn set_output_sink(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.vm.set_output_sink(sink);
    }

    /// Sends each warning to `sink`, in place of the sink set before: what `warn` joins, control
    /// messages such as `@on` included, which the host decides on, and the warning of an error in
    /// a finalizer, such as `error in __gc (attempt to call a nil value)`. A state without a sink
    /// drops its warnings.
    pub fn set_warning_sink(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.vm.set_warning_sink(sink);
    }

    /// Starts the collection log anew: from now on, each loop collection adds a [`Collection`] to
    /// the list [`Lua::collections`] returns, which tells where it ran, how many bytes the heap
    /// counted before and after it, and what it freed (ADR-0055). The log's memory isn't counted.
    pub fn record_collections(&mut self) {
        self.vm.heap_mut().record_collections();
    }

    /// Returns the collections logged since [`Lua::record_collections`], in the order they ran, or
    /// none when the log isn't on. Given the same script, options, and hash seed, a state logs the
    /// same collections on every target.
    #[must_use]
    pub fn collections(&self) -> &[Collection] {
        self.vm.heap().collections()
    }

    /// Returns a chunk of `source`, Lunaferra source text, ready to run in this state with
    /// [`Chunk::exec`] or [`Chunk::eval`]. Nothing is compiled until then.
    pub fn load<'lua, S: AsRef<[u8]> + ?Sized>(&'lua mut self, source: &'lua S) -> Chunk<'lua> {
        Chunk {
            lua: self,
            source: source.as_ref(),
            name: None,
            args: Vec::new(),
        }
    }
}

/// A chunk of source text that [`Lua::load`] gives, to name, give arguments, and then run.
#[derive(Debug)]
#[must_use = "a chunk does nothing until `exec` or `eval` runs it"]
pub struct Chunk<'lua> {
    lua: &'lua mut Lua,
    source: &'lua [u8],
    name: Option<Vec<u8>>,
    args: Vec<Value>,
}

impl<'lua> Chunk<'lua> {
    /// Returns the chunk with `name` as its name, which messages show as PUC-Rio's `lua_load`
    /// takes a chunk name: `=input` as `input`, `@main.lua` as `main.lua`, and any other name as
    /// `[string "..."]`. Without a name, a chunk is named by its source, as `luaL_loadstring` names
    /// one.
    pub fn name(self, name: impl AsRef<[u8]>) -> Self {
        Self {
            name: Some(name.as_ref().to_vec()),
            ..self
        }
    }

    /// Returns the chunk with `args` as the values it gets as `...`, in place of the ones given
    /// before, as PUC-Rio's `lua` passes a script the arguments after its name (ADR-0057). Without
    /// them, a chunk gets none.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options, Value};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let count: i64 = lua
    ///     .load("return select('#', ...)")
    ///     .args([Value::String(b"in.txt".to_vec()), Value::Integer(3)])
    ///     .eval()?;
    /// assert_eq!(count, 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn args(self, args: impl IntoIterator<Item = Value>) -> Self {
        Self {
            args: args.into_iter().collect(),
            ..self
        }
    }

    /// Compiles the chunk and runs it, dropping its results.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Syntax`] when the chunk doesn't compile, and [`Error::Runtime`] for an
    /// error it raised that nothing caught, or when the system refuses an allocation.
    pub fn exec(self) -> Result<(), Error> {
        let (vm, results) = self.run();
        results
            .and_then(|results| release_all(vm.heap_mut(), results))
            .map_err(|error| convert(vm, error))
    }

    /// Compiles the chunk, runs it, and returns its first result, or `nil` when it returns none,
    /// converted into `T`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Chunk::exec`], and [`Error::FromLua`] when `T` can't hold the
    /// result. A result that isn't `nil`, a boolean, a number, or a string gives
    /// [`Error::FromLua`] with `to` set to `Value`, whatever `T` is, because the minimal API's
    /// [`Value`] can't hold it yet.
    pub fn eval<T: FromLua>(self) -> Result<T, Error> {
        let (vm, results) = self.run();
        results
            .and_then(|results| {
                let first = results.first().copied().unwrap_or(lunaferra_vm::Value::Nil);
                let value = Value::from_vm(vm.heap(), first);
                release_all(vm.heap_mut(), results).map(|()| value)
            })
            .map_err(|error| convert(vm, error))
            .and_then(|value| value.and_then(T::from_lua))
    }

    /// Compiles the chunk and calls it with its arguments, and returns the state's VM with the
    /// chunk's results, as counted references that the caller releases, or the error that stopped
    /// it.
    fn run(
        self,
    ) -> (
        &'lua mut Vm,
        Result<Vec<lunaferra_vm::Value>, lunaferra_vm::Error>,
    ) {
        let name = self.name.unwrap_or_else(|| default_name(self.source));
        let args = self.args;
        let vm = &mut self.lua.vm;
        let results = vm.load_text(self.source, &name, None).and_then(|function| {
            let results = args
                .iter()
                .map(|arg| arg.to_vm(vm.heap_mut()))
                .collect::<Result<Vec<_>, _>>()
                .and_then(|args| {
                    let results = vm.call(function, &args);
                    release_all(vm.heap_mut(), args).and(results)
                });
            vm.heap_mut().release(function).and(results)
        });
        (vm, results)
    }
}

/// Returns the name a chunk gets without [`Chunk::name`]: its source, as `luaL_loadstring` names
/// one, cut to its first [`ID_SIZE`] bytes, which messages show alike, so that each prototype's copy
/// of the name stays short. A source that starts with `@` keeps every byte, because a message shows
/// the end of such a name; it doesn't compile, so no prototype copies it.
fn default_name(source: &[u8]) -> Vec<u8> {
    let kept = if source.first() == Some(&b'@') {
        source.len()
    } else {
        source.len().min(ID_SIZE)
    };
    source[..kept].to_vec()
}

/// Releases each of `values`, counted references that the caller owned.
fn release_all(
    heap: &mut Heap,
    values: Vec<lunaferra_vm::Value>,
) -> Result<(), lunaferra_vm::Error> {
    values.into_iter().try_for_each(|value| heap.release(value))
}
