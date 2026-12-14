//! A state and the chunks it runs: [`Lua`], the [`Options`] and [`Gc`] schedule it is made with,
//! and [`Chunk`], which [`Lua::load`] gives. They are a module of their own because they are the
//! host's way into the VM: every operation outside a Rust function starts from a [`Lua`].

use std::rc::Rc;

use std::io::Read;

use lunaferra_stdlib::{FileAccess, Loader, add_module, add_source_module};
use lunaferra_vm::{
    Arenas, Clock, Collection, CollectorParam, Heap, Limits, SinkFlow, TopLevel, Vm,
};

use crate::api;
use crate::error::{Fault, bare};
use crate::function::create;
use crate::libraries::{self, Libraries};
use crate::multi::{counted_all, owned_all, release_all};
use crate::state::{Access, Shared, create_table, enter, sealed};
use crate::userdata::{self, UserData};
use crate::{
    Api, Context, Error, FromLuaMulti, Function, IntoLua, IntoLuaMulti, Table, Task, Thread,
    UserDataRef, Value, Values,
};

/// The most bytes of a chunk's name that a message shows: PUC-Rio Lua 5.5.1's `LUA_IDSIZE`, which
/// counts the C string's terminating zero.
const ID_SIZE: usize = 60;

/// The options a state is made with.
///
/// More will come, such as the JIT mode (M5.4), so a host starts from [`Options::default`] and
/// changes what it needs:
///
/// ```
/// use std::time::Duration;
///
/// use lunaferra::{Clock, FileAccess, Gc, Libraries, Limits, Options};
///
/// /// A clock stopped at one time, as a test or a replay of a recorded run gives.
/// #[derive(Debug)]
/// struct Stopped;
///
/// impl Clock for Stopped {
///     fn time(&self) -> i64 {
///         1_700_000_000
///     }
///
///     fn processor_time(&self) -> Duration {
///         Duration::ZERO
///     }
/// }
///
/// let options = Options::default()
///     .hash_seed(7)
///     .gc(Gc { pause: 200, automatic: true })
///     .limits(Limits::default().memory(1 << 20).instructions(1_000_000))
///     .clock(Stopped)
///     .libraries(Libraries::SAFE | Libraries::IO | Libraries::PACKAGE)
///     .file_access(FileAccess::ReadWrite("saves".into()))
///     .loader(FileAccess::ReadOnly("scripts".into()));
/// assert_eq!(options.hash_seed, Some(7));
/// assert_eq!(options.gc.pause, 200);
/// assert_eq!(options.limits.memory, Some(1 << 20));
/// assert_eq!(options.clock.map(|clock| clock.time()), Some(1_700_000_000));
/// assert!(options.libraries.contains(Libraries::IO));
/// assert_eq!(options.file_access, FileAccess::ReadWrite("saves".into()));
/// assert_eq!(
///     format!("{:?}", options.loader),
///     r#"Some(ReadOnly("scripts"))"#
/// );
/// ```
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Options {
    /// The seed of the state's string hashes, or `None` for a random one, as PUC-Rio Lua 5.5
    /// takes. Two states with the same seed that run the same script visit each table's keys in
    /// the same order and collect at the same points, so a host that needs runs to repeat exactly
    /// fixes it, giving up the defense a random seed gives against keys chosen to collide
    /// (ADR-0020: the probe steps of table operations are bounded and counted).
    ///
    /// On `wasm32-unknown-unknown`, where the standard library has no source of randomness, `None`
    /// gives the fixed seed 0, the same in every run, so a web host that runs scripts it didn't
    /// write passes a seed from the browser's `crypto.getRandomValues` (ADR-0028).
    pub hash_seed: Option<u64>,
    /// The loop collector's schedule.
    pub gc: Gc,
    /// The limits the state's scripts run under, [`Limits::default`] by default: 256 MB of memory,
    /// 1,000,000,000 instructions and work units for each call from the host, and sources of up to
    /// 16 MB, so a host that sets nothing still bounds every script (ADR-0030: finite limits by
    /// default). [`Options::trusted`] sets [`Limits::none`].
    pub limits: Limits,
    /// The clock the state's time functions read, `os.time`, `os.clock`, and `os.date`, with its
    /// time zone, or `None` for the standard library's: a [`SystemClock`] that the state makes as
    /// it is made, so that its processor clock counts from the state's start, and whose zone is
    /// UTC (ADR-0067: the clock is a trait, and the standard library's processor clock counts from
    /// the state's start; ADR-0068: local time comes from the clock).
    ///
    /// On `wasm32-unknown-unknown`, where the standard library has no clock, `None` leaves the
    /// state without one, so a web host passes a clock that reads the browser's (ADR-0028). A state
    /// without a clock has no `os.time` or `os.clock`, and its `os.date` needs a time.
    ///
    /// [`SystemClock`]: crate::SystemClock
    pub clock: Option<Rc<dyn Clock>>,
    /// The libraries the state opens, [`Libraries::SAFE`] by default: the libraries that only
    /// compute, and the time functions of `os`. A script reaches no other library, and every state
    /// has `require`, which finds the modules the host added (ADR-0014: the VM is the sandbox;
    /// ADR-0074: libraries granted with a set of flags).
    pub libraries: Libraries,
    /// The files that every function that names one reaches: `io`, `dofile`, `loadfile`,
    /// `os.remove`, `os.rename`, `os.tmpname`, and `os.execute`, and the modules of `package`
    /// unless [`Options::loader`] gives another loader. [`FileAccess::NoFiles`], the default,
    /// reaches none, though the standard streams, which go through the host, still work;
    /// [`FileAccess::ReadOnly`] and [`FileAccess::ReadWrite`] reach the files under one directory;
    /// and [`FileAccess::Unrestricted`] every file, commands, and temporary files (ADR-0068). It
    /// grants no library: [`Libraries::IO`], [`Libraries::OS_SYSTEM`], and [`Libraries::PACKAGE`]
    /// do.
    pub file_access: FileAccess,
    /// The loader through which `package` loads a module's source, from the file a template of
    /// `package.path` names, such as `./game/rules.lua` for `require("game.rules")`, or `None`,
    /// the default, for the [`Options::file_access`] policy. A host's own [`Loader`] loads modules
    /// from anywhere else, such as sources compiled into its binary (ADR-0070: the host gives
    /// the loader, `package.path` is `./?.lua;./?/init.lua`, and no C module loads). It grants no
    /// library: [`Libraries::PACKAGE`] does.
    pub loader: Option<Rc<dyn Loader>>,
}

impl Options {
    /// Returns the options of a state for a host that runs only its own scripts: every library,
    /// [`Libraries::ALL`]; no limits, [`Limits::none`]; and every file,
    /// [`FileAccess::Unrestricted`], as PUC-Rio Lua 5.5.1's `lua` gives its scripts (ADR-0030:
    /// finite limits by default; ADR-0075: a trusted state reaches every file). The rest is as
    /// [`Options::default`] has it, and each builder method changes it as it changes any options.
    ///
    /// A trusted state's scripts read and write every file the process may, run commands through
    /// `os.execute` and `io.popen`, and run until they end, so a host never runs a script it
    /// didn't write in one. A host that only wants the limits off sets [`Limits::none`] on
    /// [`Options::default`] instead, which keeps [`Libraries::SAFE`] and
    /// [`FileAccess::NoFiles`].
    ///
    /// ```
    /// use lunaferra::{Error, FileAccess, Libraries, Limits, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let options = Options::trusted();
    /// assert_eq!(options.libraries, Libraries::ALL);
    /// assert_eq!(options.limits, Limits::none());
    /// assert_eq!(options.file_access, FileAccess::Unrestricted);
    ///
    /// let mut lua = Lua::new(options)?;
    /// let granted: (bool, bool) = lua.load("return io.popen != nil, debug != nil").eval()?;
    /// assert_eq!(granted, (true, true));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn trusted() -> Self {
        Self::default()
            .libraries(Libraries::ALL)
            .limits(Limits::none())
            .file_access(FileAccess::Unrestricted)
    }

    /// Returns these options with `seed` as the hash seed.
    #[must_use]
    pub fn hash_seed(self, seed: u64) -> Self {
        Self {
            hash_seed: Some(seed),
            ..self
        }
    }

    /// Returns these options with `gc` as the loop collector's schedule.
    #[must_use]
    pub fn gc(self, gc: Gc) -> Self {
        Self { gc, ..self }
    }

    /// Returns these options with `limits` as the state's limits.
    #[must_use]
    pub fn limits(self, limits: Limits) -> Self {
        Self { limits, ..self }
    }

    /// Returns these options with `clock` as the clock the state's time functions read, in place
    /// of the standard library's.
    #[must_use]
    pub fn clock(self, clock: impl Clock + 'static) -> Self {
        Self {
            clock: Some(Rc::new(clock)),
            ..self
        }
    }

    /// Returns these options with `libraries` as the libraries the state opens.
    #[must_use]
    pub fn libraries(self, libraries: Libraries) -> Self {
        Self { libraries, ..self }
    }

    /// Returns these options with `files` as the policy of every function that names a file.
    #[must_use]
    pub fn file_access(self, files: FileAccess) -> Self {
        Self {
            file_access: files,
            ..self
        }
    }

    /// Returns these options with `loader` as the loader of `package`'s modules, in place of the
    /// file access policy.
    #[must_use]
    pub fn loader(self, loader: impl Loader + 'static) -> Self {
        Self {
            loader: Some(Rc::new(loader)),
            ..self
        }
    }
}

/// Returns the clock a state gets when its host gives none: a [`SystemClock`] that counts its
/// processor time from now.
///
/// [`SystemClock`]: lunaferra_vm::SystemClock
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn standard_clock() -> Option<Rc<dyn Clock>> {
    Some(Rc::new(lunaferra_vm::SystemClock::new()))
}

/// Returns `None`, the clock a state gets on `wasm32-unknown-unknown` when its host gives none,
/// since the standard library has no clock there.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
const fn standard_clock() -> Option<Rc<dyn Clock>> {
    None
}

/// The schedule of a state's loop collector, which the memory spec's "Schedule" section
/// describes: when it runs on its own, between the collections the host asks for with
/// [`Lua::collect`] and scripts with `collectgarbage`.
///
/// A script changes both values with `collectgarbage`, as it can in PUC-Rio Lua 5.5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gc {
    /// A collection runs once the bytes allocated since the last one pass this percent of the
    /// bytes in use after it, as `collectgarbage("param", "pause")` sets it. The default is 100:
    /// a collection runs each time the heap's allocations since the last one match what it kept.
    pub pause: u32,
    /// Whether the schedule runs collections at all, as `collectgarbage("stop")` and
    /// `collectgarbage("restart")` turn it off and on. The default is `true`. Without it, only
    /// [`Lua::collect`] and `collectgarbage("collect")` run one.
    pub automatic: bool,
}

impl Default for Gc {
    /// Returns the schedule PUC-Rio Lua 5.5.1 starts with: a pause of 100, running on its own.
    fn default() -> Self {
        Self {
            pause: 100,
            automatic: true,
        }
    }
}

/// A Lunaferra state: a heap, its globals, its registry, and the [`Libraries`] its host granted,
/// which runs the chunks the host loads.
///
/// A state isn't `Send`, nor is any handle to its values, so it stays on the thread that made it
/// (ADR-0058: a state stays on one thread). Every handle keeps a weak link to it: using one after
/// the state is dropped returns [`Error::StateDropped`], and using one with another state returns
/// [`Error::WrongState`].
///
/// Dropping the state runs the finalizers of the objects still marked for one, which may print
/// through the output sink, and frees every object.
#[derive(Debug)]
pub struct Lua {
    /// The VM, which is dropped first, so the Rust functions in it drop their links to `shared`
    /// before it goes.
    vm: Vm,
    /// The link that handles keep to the state.
    shared: Rc<Shared>,
}

impl Lua {
    /// Returns a new state with the libraries that `options` grant, [`Libraries::SAFE`] unless
    /// they say otherwise, and `require` in any case, whose hash seed, loop collector's schedule,
    /// limits, clock, file access policy, and loader of modules `options` fix. The hash seed fixes
    /// `math.random`'s first seed too. The limits hold from the end of this call on: the libraries
    /// are made first, and count toward the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, FileAccess, Libraries, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let granted: (bool, bool, bool, bool) = lua
    ///     .load("return io != nil, os.date != nil, os.exit != nil, debug != nil")
    ///     .eval()?;
    /// assert_eq!(granted, (false, true, false, false));
    ///
    /// let mut lua = Lua::new(Options::default().libraries(Libraries::SAFE | Libraries::DEBUG))?;
    /// let line: i64 = lua.load("return debug.getinfo(1, 'l').currentline").eval()?;
    /// assert_eq!(line, 1);
    ///
    /// let options = Options::default()
    ///     .libraries(Libraries::ALL)
    ///     .file_access(FileAccess::NoFiles);
    /// let mut lua = Lua::new(options)?;
    /// let opened = lua.load("return io.open('notes.txt')").exec();
    /// assert_eq!(
    ///     opened.unwrap_err().to_string(),
    ///     "[string \"return io.open('notes.txt')\"]:1: bad argument #1 to 'open' (no file access)"
    /// );
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation.
    pub fn new(options: Options) -> Result<Self, Error> {
        let Options {
            hash_seed,
            gc,
            limits,
            clock,
            libraries,
            file_access,
            loader,
        } = options;
        hash_seed
            .map_or_else(Vm::new, Vm::with_seed)
            .and_then(|mut vm| {
                // The clock comes first, since `os` has `os.time` and `os.clock` only with one.
                vm.set_clock(clock.or_else(standard_clock));
                libraries::open(&mut vm, libraries, file_access, loader).map(|()| vm)
            })
            .map(|mut vm| {
                let heap = vm.heap_mut();
                heap.set_collector_param(CollectorParam::Pause, gc.pause);
                heap.set_automatic(gc.automatic);
                heap.set_limits(limits);
                Self {
                    vm,
                    shared: Shared::new(),
                }
            })
            .map_err(bare)
    }

    /// Sets the limits the state's scripts run under, in place of those set before, from the next
    /// call on (ADR-0021: instructions are limited per call). A memory limit below the bytes the
    /// state holds refuses every allocation until enough are freed.
    ///
    /// ```
    /// use lunaferra::{Error, Limit, Limits, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// lua.set_limits(Limits::default().instructions(1000));
    /// // `pcall` can't catch a limit's error.
    /// let looped = lua.load("pcall(function() while true do end end)").exec();
    /// assert_eq!(looped, Err(Error::Limit(Limit::Instructions(1000))));
    /// // The next call counts from 0 again. The loop stops before its end, as Python's `range` does,
    /// // so it adds 0 to 9.
    /// let sum: i64 = lua.load("local s = 0 for i = 0, 10 do s = s + i end return s").eval()?;
    /// assert_eq!(sum, 45);
    /// assert_eq!(lua.limits().instructions, Some(1000));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_limits(&mut self, limits: Limits) {
        self.vm.heap_mut().set_limits(limits);
    }

    /// Returns the limits the state's scripts run under.
    #[must_use]
    pub fn limits(&self) -> Limits {
        self.vm.heap().limits()
    }

    /// Returns the clock the state's time functions read: the one its [`Options`] gave, or else
    /// the standard library's, made with the state, or `None` on `wasm32-unknown-unknown` when the
    /// host gave none (ADR-0028).
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let lua = Lua::new(Options::default())?;
    /// # #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    /// # {
    /// let clock = lua.clock().expect("the standard library's clock");
    /// // Past 2023-11-14, when the Unix time passed 1,700,000,000 seconds.
    /// assert!(clock.time() > 1_700_000_000);
    /// # }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn clock(&self) -> Option<&dyn Clock> {
        self.vm.clock()
    }

    /// Sends what `print` writes to `sink`, in place of the sink set before, in the pieces `print`
    /// writes: each argument's text, the tab before it, and the line feed at the end; and what
    /// scripts write to `io.stdout`, in the pieces each write gives it (ADR-0068). A state without
    /// a sink drops its output, as the sandbox spec's default does.
    ///
    /// The sink returns `()`, or a [`ControlFlow`](std::ops::ControlFlow) that says whether the
    /// script goes on ([`SinkFlow`]). On `ControlFlow::Break`, the script stops as a limit stops
    /// it, and the call that ran it returns [`Error::Stopped`], so that a host can stop a script
    /// whose output has nowhere to go (ADR-0079).
    ///
    /// ```
    /// use std::ops::ControlFlow;
    ///
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let mut room = 3;
    /// lua.set_output_sink(move |text| {
    ///     room -= 1;
    ///     if room == 0 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    /// });
    /// let ran = lua.load("for i = 1, 10 do pcall(print, i) end").exec();
    /// assert_eq!(ran, Err(Error::Stopped));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_output_sink<R: SinkFlow + 'static>(
        &mut self,
        sink: impl FnMut(&[u8]) -> R + 'static,
    ) {
        self.vm.set_output_sink(sink);
    }

    /// Sends what scripts write to `io.stderr` to `sink`, in place of the sink set before, in the
    /// pieces each write gives it. A state without a sink drops it (ADR-0068).
    pub fn set_error_sink(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.vm.set_error_sink(sink);
    }

    /// Gives scripts `source` to read as `io.stdin`, and as the chunk of `dofile()` and
    /// `loadfile()` without a name, in place of the source set before. A state without a source
    /// finds the end of its input at once (ADR-0068). A read waits as long as `source` does, which
    /// the instruction limit doesn't count.
    ///
    /// ```
    /// use lunaferra::{Error, Libraries, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default().libraries(Libraries::SAFE | Libraries::IO))?;
    /// lua.set_input_source(&b"3 4\nrest of the line\n"[..]);
    /// let read: (i64, i64, String) = lua.load("return io.read('n', 'n', 'l')").eval()?;
    /// assert_eq!(read, (3, 4, String::new()));
    /// let line: String = lua.load("return io.read()").eval()?;
    /// assert_eq!(line, "rest of the line");
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_input_source(&mut self, source: impl Read + 'static) {
        self.vm.set_input_source(source);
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

    /// Returns a chunk of `source`, Lunaferra source text, or a precompiled chunk once
    /// [`Chunk::mode`] allows one, ready to run in this state with [`Chunk::exec`] or
    /// [`Chunk::eval`], or to make a function of with [`Chunk::into_function`]. Nothing is
    /// compiled until then.
    pub fn load<'lua, S: AsRef<[u8]> + ?Sized>(&'lua mut self, source: &'lua S) -> Chunk<'lua> {
        Chunk {
            lua: self,
            source: source.as_ref(),
            name: None,
            args: Vec::new(),
            mode: ChunkMode::Text,
            env: None,
            top_level: TopLevel::Locals,
        }
    }

    /// Returns the table of globals, which a chunk the host loads has as its `_ENV`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let globals = lua.globals()?;
    /// globals.raw_set(&mut lua, "width", 640)?;
    /// assert_eq!(lua.load("return width * 2").eval::<i64>()?, 1280);
    /// # Ok(())
    /// # }
    /// ```
    pub fn globals(&mut self) -> Result<Table, Error> {
        enter(&self.shared, &mut self.vm, |shared, vm| {
            let globals = vm.globals();
            held(shared, vm.heap_mut(), globals)
        })
    }

    /// Returns the registry: a table that scripts can't reach, where a host keeps values of its
    /// own under keys it chooses, as PUC-Rio Lua 5.5's registry holds them. A handle keeps its
    /// value alive too; the registry is for values that the state, not the host, should own.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn registry(&mut self) -> Result<Table, Error> {
        enter(&self.shared, &mut self.vm, |shared, vm| {
            vm.registry()
                .map_err(Fault::Vm)
                .and_then(|registry| held(shared, vm.heap_mut(), registry))
        })
    }

    /// Returns a new, empty table.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_table(&mut self) -> Result<Table, Error> {
        create_table(self)
    }

    /// Returns a new function that runs `function`, a Rust function, when a script or the host
    /// calls it.
    ///
    /// The function gets the call's [`Context`], to use handles with and make values in, and its
    /// arguments converted into `A`: one [`FromLua`](crate::FromLua) type, a tuple of them, or
    /// [`Variadic`](crate::Variadic), as [`FromLuaMulti`] describes. An argument that its type
    /// can't hold raises the error that PUC-Rio's `luaL_argerror` writes, such as
    /// `bad argument #1 to 'greet' (String expected, got number)`. The results it returns are
    /// converted from `R` as [`IntoLuaMulti`] describes. An error it returns is raised where it
    /// was called: a [`RuntimeError`](crate::RuntimeError) with its value, as `error` raises one,
    /// so a script's `pcall` catches it, and [`Error::runtime`] makes one from a message.
    ///
    /// The function lives in the state as long as a script, a value, or a handle refers to it;
    /// what its closure captures is freed with it. Handles it captures keep their objects alive
    /// meanwhile, and the loop collector can't see through them: a function that captures a
    /// handle to a table that refers back to the function keeps both alive until the state is
    /// dropped.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let greet = lua.create_function(|_, name: String| Ok(format!("hello, {name}")))?;
    /// lua.globals()?.raw_set(&mut lua, "greet", greet)?;
    /// let greeting: String = lua.load("return greet('world')").eval()?;
    /// assert_eq!(greeting, "hello, world");
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_function<A, R, F>(&mut self, function: F) -> Result<Function, Error>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static,
    {
        create(self, function)
    }

    /// Returns a new userdata that holds `value`, a Rust value whose type's
    /// [`UserData::add_methods`] gives it its methods, fields, and metamethods, as [`UserData`]
    /// describes. The first value of a type that a state makes builds the type's metatable.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_userdata<T: UserData>(&mut self, value: T) -> Result<UserDataRef, Error> {
        userdata::create(self, value)
    }

    /// Installs what `api` describes, item by item in the order it lists them: each function as a
    /// global that runs it, each constant as a global with its value, each module as a global
    /// table that holds its items, and each userdata type's metatable, as [`Api`] describes. A
    /// global of the same name that a script or the host set before is replaced.
    ///
    /// # Errors
    ///
    /// Returns the first error an item gives, and leaves the items before it installed:
    /// [`Error::StateDropped`] or [`Error::WrongState`] for a constant that is a handle of another
    /// state, [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Api, Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let api = Api::new()
    ///     .function("double", |_, n: i64| Ok(n * 2))
    ///     .doc("Returns twice `n`.")
    ///     .params(["n"])
    ///     .module("limits", Api::new().constant("MAX", 99));
    /// let mut lua = Lua::new(Options::default())?;
    /// lua.install(&api)?;
    /// assert_eq!(lua.load("return double(limits.MAX)").eval::<i64>()?, 198);
    /// # Ok(())
    /// # }
    /// ```
    pub fn install(&mut self, api: &Api) -> Result<(), Error> {
        self.globals()
            .and_then(|globals| api::install(self, &globals, api.items()))
    }

    /// Adds `module` as the host's module `name`, which `require(name)` returns in this state,
    /// with `package` or without it, before any module that `package.loaded` holds or a searcher
    /// finds (ADR-0036: modules a host adds for `require`). It replaces a module of that name that
    /// the host added before, loaded or not, from the next `require` on. A `nil` module is stored
    /// as `true`, as `require` stores a loader's `nil`.
    ///
    /// The state keeps the module in a cache of its own in the registry, which no script reaches,
    /// so no script can replace it, even through `package.loaded` (ADR-0071: the host's modules'
    /// cache). A name the host didn't add, in a state without `package`, makes `require` raise
    /// `module 'name' not found`, and when that error leaves the script, its
    /// [`RuntimeError`](crate::RuntimeError) has the kind
    /// [`ErrorKind::ModuleNotFound`](crate::ErrorKind::ModuleNotFound) and the hint of the
    /// module the host added whose name is closest, such as ``did you mean `game`?``.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when `module` is a handle of
    /// another state, [`Error::Memory`] when the system refuses an allocation, and
    /// [`Error::Limit`] when one would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let game = lua.create_table()?;
    /// game.raw_set(&mut lua, "level", 3)?;
    /// lua.add_module("game", game)?;
    /// assert_eq!(lua.load("return require('game').level").eval::<i64>()?, 3);
    ///
    /// let missing = lua.load("require('gmae')").exec().unwrap_err();
    /// assert_eq!(
    ///     missing.to_string(),
    ///     "[string \"require('gmae')\"]:1: module 'gmae' not found"
    /// );
    /// if let Error::Runtime(error) = missing {
    ///     assert_eq!(error.hint.as_deref(), Some("did you mean `game`?"));
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn add_module(
        &mut self,
        name: impl AsRef<[u8]>,
        module: impl IntoLua,
    ) -> Result<(), Error> {
        module.into_lua(self).and_then(|module| {
            self.enter(|shared, vm| {
                module
                    .to_counted(shared, vm.heap_mut())
                    .and_then(|counted| {
                        let added = add_module(vm, name.as_ref(), counted);
                        vm.heap_mut().release(counted).and(added).map_err(Fault::Vm)
                    })
            })
        })
    }

    /// Adds `source`, Lunaferra source text, as the host's module `name`, which `require(name)`
    /// compiles and runs the first time a script asks for it, as it runs a file's module, and
    /// returns after that without running it again. It is found before any module of `package`, in
    /// this state, with `package` or without it, and replaces a module of that name that the host
    /// added before, loaded or not, from the next `require` on (ADR-0036: modules a host adds for
    /// `require`).
    ///
    /// The chunk is named `=name`, so its errors show `name:3:`, and it gets the name and `:host:`
    /// as `...`, as a file's module gets the name and its file's. `require` returns its first
    /// result, or `true` when it gives `nil`, and `:host:` the first time, and keeps the module in
    /// the cache that [`Lua::add_module`] describes (ADR-0071). The source is read as a file is:
    /// past a byte order mark and a first line that starts with `#`, counting a work unit for each
    /// byte against the instruction limit, and refused past the source length. A syntax error
    /// raises `error loading module 'name' from the host:`, a line feed, a tab, and its message.
    /// The source's bytes stay outside the memory the state counts until a script requires it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// lua.add_source_module("counter", "global count count = count + 1 return {start = 10}")?;
    /// lua.globals()?.raw_set(&mut lua, "count", 0)?;
    /// let start: i64 = lua
    ///     .load("return require('counter').start + require('counter').start")
    ///     .eval()?;
    /// assert_eq!(start, 20);
    /// // The module ran once.
    /// assert_eq!(lua.load("return count").eval::<i64>()?, 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn add_source_module(
        &mut self,
        name: impl AsRef<[u8]>,
        source: impl AsRef<[u8]>,
    ) -> Result<(), Error> {
        self.enter(|_, vm| add_source_module(vm, name.as_ref(), source.as_ref()).map_err(Fault::Vm))
    }

    /// Returns a new thread, a coroutine whose body is `function`, which a script resumes with
    /// `coroutine.resume`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when `function` isn't of this
    /// state, [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when one
    /// would pass the memory limit.
    pub fn create_thread(&mut self, function: &Function) -> Result<Thread, Error> {
        self.enter(|shared, vm| thread_of(shared, vm.heap_mut(), function))
    }

    /// Returns a new [`Task`]: `function` in a coroutine of its own, which the host runs with
    /// [`Task::resume`], and whose first resume calls the function with `args`, then the resume's
    /// own values (ADR-0037: scripts that wait on the host). Nothing runs until then.
    ///
    /// # Errors
    ///
    /// Returns [`Error::StateDropped`] or [`Error::WrongState`] when `function` or an argument
    /// isn't of this state, [`Error::Memory`] when the system refuses an allocation, and
    /// [`Error::Limit`] when one would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options, Poll};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let add = lua.load("local a, b = ... return a + b").into_function()?;
    /// let mut task = lua.spawn(&add, 40)?;
    /// assert_eq!(task.resume(&mut lua, 2)?, Poll::Done(42_i64));
    /// # Ok(())
    /// # }
    /// ```
    pub fn spawn<A: IntoLuaMulti>(&mut self, function: &Function, args: A) -> Result<Task, Error> {
        args.into_lua_multi(self).and_then(|args| {
            self.enter(|shared, vm| {
                let heap = vm.heap_mut();
                // Each argument is checked to be of this state now, not at the first resume.
                counted_all(shared, heap, &args)
                    .and_then(|counted| release_all(heap, counted).map_err(Fault::Vm))
                    .and_then(|()| thread_of(shared, heap, function))
            })
            .map(|thread| Task::new(thread, args))
        })
    }

    /// Releases the values of the handles dropped since the state's last operation, then runs the
    /// finalizers that wait, one loop collection, and the finalizers it queued, as
    /// `collectgarbage()` does (ADR-0021: a collection's finalizers run in the call that ran it).
    ///
    /// A collection frees each group of objects that refer only to one another, such as a table
    /// that holds itself once the host drops its handle, and never an object that a handle, a
    /// global, or the registry still reaches. An error in a finalizer becomes a warning, as it
    /// does in PUC-Rio Lua 5.5.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Memory`] when the system refuses an allocation, and [`Error::Limit`] when a
    /// limit stops a finalizer, after which the finalizers left wait for the next collection.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options, Table};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let table: Table = lua.load("local t = {} t.self = t return t").eval()?;
    /// lua.record_collections();
    /// drop(table);
    /// lua.collect()?;
    /// // The table that held itself was freed.
    /// assert_eq!(lua.collections().len(), 1);
    /// assert_eq!(lua.collections()[0].freed.len(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn collect(&mut self) -> Result<(), Error> {
        enter(&self.shared, &mut self.vm, |_, vm| {
            vm.collect().map_err(Fault::Vm)
        })
    }
}

impl Lua {
    /// Runs `operation` with the state's VM, as [`enter`] does.
    pub(crate) fn enter<R>(
        &mut self,
        operation: impl FnOnce(&Rc<Shared>, &mut Vm) -> Result<R, Fault>,
    ) -> Result<R, Error> {
        enter(&self.shared, &mut self.vm, operation)
    }
}

impl sealed::Sealed for Lua {
    fn parts(&mut self) -> (&Rc<Shared>, &mut dyn Access) {
        (&self.shared, &mut self.vm)
    }
}

/// Returns a handle to a new thread in `heap`, the heap of the state that `shared` links to, whose
/// body is `function`.
fn thread_of(shared: &Rc<Shared>, heap: &mut Heap, function: &Function) -> Result<Thread, Fault> {
    function.0.value_in(shared).and_then(|function| {
        heap.create_thread(function)
            .and_then(|thread| Value::from_owned(shared, heap, thread))
            .map_err(Fault::Vm)
            .and_then(|thread| Thread::of(thread).map_err(Fault::Api))
    })
}

/// Returns a handle to the table `table`, a value that the state holds a counted reference to.
fn held(shared: &Rc<Shared>, heap: &mut Heap, table: lunaferra_vm::Value) -> Result<Table, Fault> {
    heap.increment(table)
        .and_then(|()| Value::from_owned(shared, heap, table))
        .map_err(Fault::Vm)
        .and_then(|table| Table::of(table).map_err(Fault::Api))
}

/// Which kinds of chunk a [`Chunk`] reads: source text, a precompiled chunk, which starts with the
/// byte 27, or either, as the mode `t`, `b`, or `bt` of PUC-Rio Lua 5.5.1's `luaL_loadbufferx`
/// says (ADR-0073).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChunkMode {
    /// Source text only, the default, so that a host that passes bytes it didn't write never
    /// loads a precompiled chunk by accident.
    #[default]
    Text,
    /// Precompiled chunks only, such as one that `string.dump` wrote.
    Binary,
    /// Either, by the chunk's first byte.
    TextOrBinary,
}

impl ChunkMode {
    /// Returns the error PUC-Rio's `checkmode` gives for a chunk of the kind that `binary` says,
    /// or `None` when the mode allows that kind.
    const fn refusal(self, binary: bool) -> Option<&'static str> {
        match (self, binary) {
            (Self::Text, true) => Some("attempt to load a binary chunk (mode is 't')"),
            (Self::Binary, false) => Some("attempt to load a text chunk (mode is 'b')"),
            (Self::Text, false) | (Self::Binary, true) | (Self::TextOrBinary, _) => None,
        }
    }
}

/// The byte every precompiled chunk starts with: 27, the escape character.
const CHUNK_START: u8 = 27;

/// A chunk of source text, or a precompiled chunk, that [`Lua::load`] gives, to name, give
/// arguments, and then run or make a function of.
#[derive(Debug)]
#[must_use = "a chunk does nothing until `exec`, `eval`, or `into_function` runs it"]
pub struct Chunk<'lua> {
    lua: &'lua mut Lua,
    source: &'lua [u8],
    name: Option<Vec<u8>>,
    args: Vec<Value>,
    mode: ChunkMode,
    env: Option<Table>,
    top_level: TopLevel,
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

    /// Returns the chunk with `mode` as the kinds of chunk it reads, in place of
    /// [`ChunkMode::Text`], whatever [`Libraries::BINARY_CHUNKS`] grants scripts, since the host
    /// asks for it.
    /// A chunk of a kind the mode doesn't allow gives PUC-Rio's [`Error::Syntax`],
    /// `attempt to load a binary chunk (mode is 't')` or
    /// `attempt to load a text chunk (mode is 'b')`, and a precompiled chunk that the reader or the
    /// verifier refuses gives `name: bad binary format (why)`.
    ///
    /// ```
    /// use lunaferra::{ChunkMode, Error, Function, Libraries, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let options = Options::default().libraries(Libraries::SAFE | Libraries::BINARY_CHUNKS);
    /// let mut lua = Lua::new(options)?;
    /// let chunk: Vec<u8> = lua
    ///     .load("return string.dump(function(n) return n * 2 end)")
    ///     .eval()?;
    /// let double: Function = lua.load(&chunk).mode(ChunkMode::Binary).into_function()?;
    /// assert_eq!(double.call::<_, _, i64>(&mut lua, 21)?, 42);
    ///
    /// let refused = lua.load(&chunk).name("=compiled").exec();
    /// assert_eq!(
    ///     refused.unwrap_err().to_string(),
    ///     "attempt to load a binary chunk (mode is 't')"
    /// );
    /// # Ok(())
    /// # }
    /// ```
    pub fn mode(self, mode: ChunkMode) -> Self {
        Self { mode, ..self }
    }

    /// Returns the chunk with `env` as its `_ENV`, the table it reads and writes its globals in, in
    /// place of the table of globals, as the fourth argument of PUC-Rio's `load` gives a chunk
    /// one. The functions the chunk makes find their globals there too.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let sandbox = lua.create_table()?;
    /// sandbox.raw_set(&mut lua, "width", 640)?;
    /// lua.load("global height = width / 2").env(sandbox.clone()).exec()?;
    /// let height: f64 = sandbox.raw_get(&mut lua, "height")?;
    /// assert_eq!(height, 320.0);
    /// assert_eq!(lua.load("return height").eval::<Option<f64>>()?, None);
    /// # Ok(())
    /// # }
    /// ```
    pub fn env(self, env: Table) -> Self {
        Self {
            env: Some(env),
            ..self
        }
    }

    /// Returns the chunk with `top_level` saying what the names that its main function assigns,
    /// where no local of its own is in scope and no declaration names them, become:
    /// [`TopLevel::Locals`], the default, as in any function (ADR-0025: locals by default), or
    /// [`TopLevel::Globals`], as if `global *` covered the main function's own body but not the
    /// functions nested in it, as the interactive prompt compiles each line it reads (ADR-0033).
    /// A precompiled chunk was compiled already, so it keeps what it was compiled with.
    ///
    /// ```
    /// use lunaferra::{Error, Lua, Options, TopLevel};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// lua.load("count = 1").exec()?;
    /// assert_eq!(lua.load("return count").eval::<Option<i64>>()?, None);
    ///
    /// lua.load("count = 2 function bump() count = 0 end")
    ///     .top_level(TopLevel::Globals)
    ///     .exec()?;
    /// // `bump` assigns a local of its own, so the global keeps its value.
    /// assert_eq!(lua.load("bump() return count").eval::<i64>()?, 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn top_level(self, top_level: TopLevel) -> Self {
        Self { top_level, ..self }
    }

    /// Compiles the chunk and runs it, dropping its results at once.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Syntax`] when the chunk doesn't compile, [`Error::Runtime`] for an error
    /// it raised that nothing caught, [`Error::StateDropped`] or [`Error::WrongState`] when an
    /// argument or the [`Chunk::env`] isn't of the chunk's state, [`Error::Memory`] when the
    /// system refuses an allocation, and [`Error::Limit`] when a limit of the state's stops the
    /// chunk, or reading it would pass the memory limit. A source longer than the state's source
    /// length is an [`Error::Syntax`].
    pub fn exec(self) -> Result<(), Error> {
        self.run(|_, heap, results| release_all(heap, results).map_err(Fault::Vm))
            .1
    }

    /// Compiles the chunk, runs it, and returns its results converted into `R`: one Rust type for
    /// the first result, or `nil` when there is none, or a tuple of them for several, as
    /// [`FromLuaMulti`] describes.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Chunk::exec`], and [`Error::FromLua`] when `R` can't hold the
    /// results.
    pub fn eval<R: FromLuaMulti>(self) -> Result<R, Error> {
        let (lua, results) = self.run(owned_all);
        results.and_then(|results| R::from_lua_multi(&mut Values::new(results), lua))
    }

    /// Compiles the chunk and returns it as a function, which runs it each time it is called,
    /// without running it. The chunk's arguments are left out: each call gives its own.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Syntax`] when the chunk doesn't compile, [`Error::StateDropped`] or
    /// [`Error::WrongState`] when the [`Chunk::env`] isn't of the chunk's state, [`Error::Memory`]
    /// when the system refuses an allocation, and [`Error::Limit`] when reading the chunk, or the
    /// function made of it, would pass the memory limit.
    ///
    /// ```
    /// use lunaferra::{Error, Function, Lua, Options};
    ///
    /// # fn main() -> Result<(), Error> {
    /// let mut lua = Lua::new(Options::default())?;
    /// let double: Function = lua.load("local n = ... return n * 2").into_function()?;
    /// assert_eq!(double.call::<_, _, i64>(&mut lua, 21)?, 42);
    /// # Ok(())
    /// # }
    /// ```
    pub fn into_function(self) -> Result<Function, Error> {
        let name = self.chunk_name();
        let how = How {
            mode: self.mode,
            env: self.env.as_ref(),
            top_level: self.top_level,
        };
        let Lua { vm, shared } = self.lua;
        enter(shared, vm, |shared, vm| {
            load(shared, vm, self.source, &name, &how)
                .and_then(|function| {
                    Value::from_owned(shared, vm.heap_mut(), function).map_err(Fault::Vm)
                })
                .and_then(|function| Function::of(function).map_err(Fault::Api))
        })
    }

    /// Returns the chunk's name: the one [`Chunk::name`] gave, or else its source, as
    /// `luaL_loadstring` names one, cut to its first [`ID_SIZE`] bytes, which messages show alike,
    /// so that the copy of the name that the chunk's prototypes share stays short. A source that
    /// starts with `@` keeps every byte, because a message shows the end of such a name; it
    /// doesn't compile, so no prototype holds it.
    fn chunk_name(&self) -> Vec<u8> {
        self.name.clone().unwrap_or_else(|| {
            let kept = if self.source.first() == Some(&b'@') {
                self.source.len()
            } else {
                self.source.len().min(ID_SIZE)
            };
            self.source[..kept].to_vec()
        })
    }

    /// Compiles the chunk and calls it with its arguments, and returns the state with what `keep`
    /// makes of the chunk's results, which are counted references that `keep` owns, or the error
    /// that stopped it.
    fn run<T>(
        self,
        keep: impl FnOnce(&Rc<Shared>, &mut Heap, Vec<lunaferra_vm::Value>) -> Result<T, Fault>,
    ) -> (&'lua mut Lua, Result<T, Error>) {
        let name = self.chunk_name();
        let (source, args) = (self.source, self.args);
        let how = How {
            mode: self.mode,
            env: self.env.as_ref(),
            top_level: self.top_level,
        };
        let Lua { vm, shared } = &mut *self.lua;
        let kept = enter(shared, vm, |shared, vm| {
            load(shared, vm, source, &name, &how)
                .and_then(|function| {
                    let results = counted_all(shared, vm.heap_mut(), &args).and_then(|args| {
                        let results = Access::call(vm, function, &args);
                        release_all(vm.heap_mut(), args)
                            .and(results)
                            .map_err(Fault::Vm)
                    });
                    vm.heap_mut()
                        .release(function)
                        .map_err(Fault::Vm)
                        .and(results)
                })
                .and_then(|results| keep(shared, vm.heap_mut(), results))
        });
        (self.lua, kept)
    }
}

/// How a [`Chunk`] loads: the kinds of chunk it reads, its `_ENV` if not the table of globals,
/// and what the names its main function assigns become.
struct How<'a> {
    mode: ChunkMode,
    env: Option<&'a Table>,
    top_level: TopLevel,
}

/// Reads `source`, a chunk named `name`, in `vm`, the VM of the state that `shared` links to, as
/// text or as a precompiled chunk, by its first byte, when `how.mode` allows that kind, and returns
/// a function of it, as a counted reference that the caller owns, with `how.env` as its `_ENV`; or
/// the error PUC-Rio's `checkmode` gives when the mode doesn't allow it.
fn load(
    shared: &Rc<Shared>,
    vm: &mut Vm,
    source: &[u8],
    name: &[u8],
    how: &How<'_>,
) -> Result<lunaferra_vm::Value, Fault> {
    let binary = source.first() == Some(&CHUNK_START);
    if let Some(refusal) = how.mode.refusal(binary) {
        return Err(Fault::Vm(lunaferra_vm::Error::Syntax(Box::from(
            refusal.as_bytes(),
        ))));
    }
    let env = how.env.map(|env| env.0.value_in(shared)).transpose()?;
    if binary {
        vm.load_binary(source, name, env)
    } else {
        vm.load_text_with(source, name, env, how.top_level)
    }
    .map_err(Fault::Vm)
}
