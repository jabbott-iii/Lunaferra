# Subsystem: `lunaferra`

The `lunaferra` crate is the one a host adds to embed Lua. It creates states with chosen libraries,
limits, and JIT mode; loads and runs chunks; moves values between Rust and Lua; registers Rust
functions and Rust types for scripts to use; and exposes the debugger interface. It wires the
compiler, the VM, and the standard library together, and the JIT too when its `jit` feature is on,
which it is not by default (ADR-0022: the JIT is an optional feature of `lunaferra`, off by
default). It adds no third-party crate to the host's build. Its API holds Rust's guarantees: a
value can't outlive its state or be used with another state. M2.14 built a minimal API, which
[The minimal API](#the-minimal-api) describes, and M3.1 built the core of the full one, which
[The API as M3.1 built it](#the-api-as-m31-built-it) describes, M3.26 built userdata, which
[Userdata as M3.26 built it](#userdata-as-m326-built-it) describes, M3.21 built the host's API
described once, which [The host's API as M3.21 built it](#the-hosts-api-as-m321-built-it)
describes, M3.22 built host functions that yield and tasks, which
[Tasks as M3.22 built them](#tasks-as-m322-built-them) describes, and M3.16 built the clock and the
hash seed a host gives a state, which [The API](#the-api) describes; later tasks build the rest of
what that section sketches.

## Why handles with no lifetime, checked against their state

Every Lua value a host holds is a reference into one state's heap, counted like any other
([`memory.md`](memory.md)). A handle has no lifetime parameter (ADR-0034: handles with no
lifetime, checked against their state), so a host stores values and callbacks in its own types,
such as an entity's `on_hit` handler, as it would any other field. Each handle keeps a weak link to
its state, built on the standard library's `Rc` and `Weak`. Using a handle after its state is
dropped returns `Error::StateDropped`, and using it with another state returns
`Error::WrongState`, so a mistake is caught when the handle is used instead of when the host
compiles. The registry stays,
for hosts that want keys.

A handle kept inside a userdata's Rust data is a reference the loop collector can't see, so a loop
through it lives until the state is dropped. A userdata holds Lua values in its user values
instead, which the collector sees.

## The minimal API

Built in M2.14, with the base library in every state, as the crate's documentation describes
(ADR-0055: every script runs through the embedding API), the string library too since M3.3, the
table library since M3.6, the `list`, `tuple`, and `set` libraries since M3.15, the `math` and
`utf8` libraries since M3.7, and the `coroutine` library since M3.8:

- `Lua::new(Options)` makes a state and opens the base, string, table, `list`, `tuple`, `set`,
  `math`, `utf8`, and `coroutine` libraries, and since M3.9 the time functions of `os`, and `io`,
  `dofile`, `loadfile`, and the rest of `os` when the options grant them, and since M3.10
  `package` and `require` when they grant a loader. Since M3.13 it opens the `Libraries` that
  `Options::libraries` grants, `Libraries::SAFE` by default, and `require` in every state.
  `Options` is `#[non_exhaustive]`, so a host starts from `Options::default()`; its first field,
  `hash_seed`, is `None` for a random seed, and `Options::hash_seed(seed)` fixes it, which fixes
  `math.random`'s sequence too (ADR-0064). M3.1 added `gc`, M3.2 `limits`, and M3.16 `clock`, after which
  `Options` is still `Clone` but no longer `Copy` or `Eq` (ADR-0067: the host's clock as a `Clock`
  trait).
- `Lua::set_output_sink` and `Lua::set_warning_sink` take closures that get what `print` writes,
  in the pieces it writes, and each whole warning, control messages such as `@on` included, which
  the host decides on. A state without a sink drops what would go to it. Since M3.9, `io.stdout`
  and `io.write` write to the output sink too, and `Lua::set_error_sink` and
  `Lua::set_input_source` give `io.stderr` a closure and `io.stdin` a `Read` (ADR-0068). Since
  M3.18, the output sink returns `()` or a `ControlFlow<()>`, both of the trait `SinkFlow`,
  re-exported from `lunaferra-vm`, and `ControlFlow::Break` stops the script with
  `Error::Stopped`, which passes every protected call as `Error::Exit` does (ADR-0079: an output
  sink may stop the script).
- `Lua::load(source)` gives a `Chunk`, which borrows the state and the source. `Chunk::name` sets
  the chunk's name as `lua_load` takes one, such as `=input` or `@main.lua`; without one, a chunk is
  named by its source, as `luaL_loadstring` names one, cut to the 60 bytes a message can show,
  except a source that starts with `@`, whose message shows the end of its name.
  `Chunk::exec` compiles and runs the chunk, and `Chunk::eval` returns its first result, or `nil`
  for none, converted through `FromLua`. M3.1 made `Chunk::eval` convert every result through
  `FromLuaMulti`, so one `FromLua` type still takes the first.
- `Chunk::args(values)`, which M2.15 added for `lunaferra run` (ADR-0057: a chunk's arguments),
  gives the chunk the `Value`s it gets as `...`, in place of any given before; without it, a chunk
  gets none. The API releases each string it made for them once the call ends.
- `Chunk::mode(ChunkMode)`, which M3.12 added, says which kinds of chunk the source may be:
  `ChunkMode::Text`, the default, `ChunkMode::Binary`, or `ChunkMode::TextOrBinary`, as
  `lua_load`'s mode `t`, `b`, or `bt`. A source of the wrong kind fails with PUC-Rio's
  `attempt to load a binary chunk (mode is 't')` or `attempt to load a text chunk (mode is 'b')`,
  and a precompiled chunk that the reader or the verifier refuses fails with
  `<name>: bad binary format (<why>)`, each as a syntax error. A host's chunk reads as binary only
  when the host asks, whatever `Libraries::BINARY_CHUNKS` grants scripts (ADR-0073: precompiled
  chunks only when the host grants them).
- `Chunk::env(table)`, which M3.19 added for the interactive prompt
  ([`cli.md`](cli.md#the-interactive-prompt-adr-0033)), gives the chunk `table` as its `_ENV`, in
  place of the state's globals, for source text and precompiled chunks alike, as `load`'s fourth
  argument does. A table of another state fails with `Error::WrongState`, and one of a state
  dropped with `Error::StateDropped`, when the chunk loads.
- `Chunk::top_level(TopLevel)`, which M3.19 added, says what the names that a chunk of source text
  assigns in its main function become: `TopLevel::Locals`, the default, locals by default as in
  any chunk (ADR-0025: locals by default, for the whole function), or `TopLevel::Globals`, globals,
  as if `global *` covered the main function but not the functions in it. The prompt compiles each
  chunk with `TopLevel::Globals` and the session's table as its `env`, so a name one chunk assigns
  is there on the next (ADR-0033). The crate re-exports `TopLevel` from `lunaferra-compiler`.
- `Options::binary_chunks()`, which M3.12 added, let the state's scripts load precompiled chunks
  with `load`, `loadfile`, `dofile`, and `require`, and write them with `string.dump`, until M3.13
  replaced it with `Libraries::BINARY_CHUNKS` (ADR-0074). `lunaferra run` and the conformance
  runner grant it.
- `Value` holds `nil`, a boolean, an integer, a float, or a copy of a string's bytes, so the
  minimal API has no handles; a result of any other type fails to convert. `FromLua` converts to
  `Value`, `bool`, `i64`, `f64`, `String`, `Vec<u8>`, and `Option<T>`, and converts nothing between
  strings and numbers, never a float to an integer, and an integer to the nearest float. M3.1 gave
  `Value` a handle for each other type, and `FromLua` the state it converts in.
- `Error` is `Syntax`, with PUC-Rio's message for a chunk's first error; `Runtime`, with a
  `RuntimeError` for an error that nothing caught, which releases the value of an error value; or
  `FromLua`, which names the Lua type and the Rust type. M3.1 added `Memory`, `Internal`,
  `StateDropped`, and `WrongState`, gave a `RuntimeError` its kind and its Lua value, and boxed
  it.
- `RuntimeError`, built in M2.20 as ADR-0056 decided (a struct with the message, its location, and
  a hint), holds the `message`, the text `lua` writes; its `location`, if an instruction raised the
  error: a `Location` with the chunk's name as the host gave it, the line, and the byte offsets
  `start` and `end` of the span in that chunk's source, as [`vm.md`](vm.md#errors) picks it; and
  its `hint`, if the VM worked one out. Both structs are `#[non_exhaustive]`, so a host reads their
  fields, and `Display` of the error writes the message alone. An error that `error` or a library
  function raised has no location and no hint.
- `Lua::record_collections` starts the state's collection log and `Lua::collections` returns it,
  as `lunaferra::Collection`s, each naming the `Collectable` objects it freed
  ([`memory.md`](memory.md#determinism)).

## The API as M3.1 built it

Built in M3.1, on top of the minimal API, as the crate's documentation on docs.rs describes item by
item. ADR-0058 (a state stays on one thread) decided that neither `Lua` nor any handle is `Send`,
so a state and the values taken from it stay on the thread that made it, and moved the limits to
M3.2 and userdata to M3.26.

### Every operation takes its state

A state that runs a script has its whole VM borrowed, so a Rust function that the script calls
can't reach the `Lua` the host holds. Every operation of a handle therefore takes, as its first
argument, the state it runs in: `table.raw_get(&mut lua, key)` from the host, or
`table.raw_get(cx, key)` inside a Rust function, where `cx` is the call's `Context`. Both implement
`State`, a trait sealed so that only the crate implements it. The operation checks the handle's
link against that state, and returns `Error::StateDropped` once its own state is gone or
`Error::WrongState` for another state, as ADR-0034 (handles with no lifetime, checked against their
state) asks. The other design, a handle that reaches its state through its link alone, needs the
VM behind a `RefCell`, which a Rust function would find already borrowed by the script that called
it.

### Values and handles

- `Value` is `Nil`, `Boolean`, `Integer`, `Float`, `String`, or a handle: `Table`, `Function`,
  `List`, `Tuple`, `Set`, or `Thread`, and since M3.26 `UserData`, which holds a `UserDataRef`. A
  string crosses as a copy of its bytes, as in the minimal API, because a string never changes and
  a copy can be read without its state.
- A handle holds a counted reference to its object, which keeps it alive, and a weak link to its
  state. Clones share the one reference, and `==` is true for handles to the same object of the
  same state.
- Dropping the last clone can't release the object at once, because a running script may have the
  heap borrowed. The handle queues the object in its state instead, and the state releases the
  queue at the start of its next operation, and as each Rust function returns. A host that drops
  the same handles before the same calls frees the same objects at the same points, so the
  collection log stays the same from run to run. Dropping a handle after its state is gone does
  nothing, and dropping a state frees every object in it, even one that a handle still names.
- `Table::raw_get` and `Table::raw_set` read and write without metamethods, as `rawget` and
  `rawset` do; no task builds the forms with metamethods yet. `Function::call` calls a function
  with arguments and converts its results. `Chunk::into_function` compiles a chunk without running
  it.
- `Lua::create_table`, `Lua::create_function`, and `Lua::create_thread` make values; `Context` has
  the first two. A thread is a coroutine, which a script runs with `coroutine.resume`.
- `Lua::globals` returns the table of globals. `Lua::registry` returns the registry, a table that
  scripts can't reach, where a host keeps values the state should own, as PUC-Rio's registry holds
  them.
- `Lua::collect` releases the queue of dropped handles, then runs the finalizers that wait, one
  loop collection, and the finalizers it queued (ADR-0021: a collection's finalizers run in the
  call that ran it).

### Conversions

`FromLua::from_lua(value, lua)` and `IntoLua::into_lua(self, lua)` take the state, because
converting a collection makes or walks an object in its heap. No conversion turns a string into a
number or a number into a string (ADR-0023), or a float into an integer (ADR-0024):

| Rust type | From a Lua value | Into a Lua value |
| :- | :- | :- |
| `Value` | any value | itself |
| `bool` | a boolean, never another value's truth | a boolean |
| `i64` | an integer, never a float | an integer |
| `f64` | a float, or an integer as the nearest float | a float |
| `String` | a string whose bytes are valid UTF-8 | a string |
| `&str` | none | a string |
| `Vec<u8>` and `&[u8]` | a string's bytes, for `Vec<u8>` | a string |
| `Option<T>` | `nil` as `None`, else what `T` converts | `None` as `nil` |
| `Vec<T>` | a list, or a table's values at the keys 0 to `#t - 1` | a new list |
| `HashSet<T>` | a set | a new set |
| `HashMap<K, V>` | a table | a new table |
| `Table`, `Function`, `List`, `Tuple`, `Set`, `Thread` | a value of its type | itself |
| `UserDataRef`, since M3.26 | a userdata | itself |
| A `UserData` type, since M3.26 | none | a new userdata |

- `Vec<u8>` is a string's bytes, as in Rust's own byte strings, so a host that wants a list of
  small integers converts a `Vec<i64>`.
- `Error::FromLua { from, to }` names the Lua type, as `type` gives it, and the Rust type: `to` is
  `Vec` for any `Vec<T>` but `Vec<u8>`, and `HashSet` or `HashMap` for those.
- A `HashSet` or a `HashMap` visits its items in an order that changes from one run to the next,
  so the set or table made from it can differ in order between runs.
- `FromLuaMulti` and `IntoLuaMulti` convert the values of calls: one `FromLua` type takes the first
  value, `nil` when there is none; a tuple of up to 8 takes one value for each; `()` takes none; and
  `Variadic<T>` takes all that are left. `Values` holds the values a `FromLuaMulti` type takes.

### Rust functions

- `Lua::create_function(f)` takes `f: Fn(&mut Context<'_>, A) -> Result<R, Error> + 'static`, with
  `A: FromLuaMulti` and `R: IntoLuaMulti`. `f` need not be `Send` (ADR-0058).
- In the VM, the function is a native function whose closure the native function's arena slot
  holds through an `Rc`, which `Heap::create_native_closure` makes. The slot stays 24 bytes, so the
  memory spec's charges and the stored collection logs don't change; what the closure captures
  isn't counted. Freeing the native function drops the closure.
- An argument that its type can't hold raises PUC-Rio's `luaL_argerror` message, built by
  `lunaferra_stdlib::argument_error`, with the Rust type's name:
  `bad argument #1 to 'greet' (String expected, got number)`, or `got no value` for a missing
  argument. A method call counts the arguments after `self`.
- An error the function returns is raised where it was called. A `RuntimeError` is raised as it
  was: one that an instruction raised keeps its kind, and an error value its value.
  `Error::runtime(message)` raises the message's string, as `error(message, 0)` does.
  `Error::Memory` raises `not enough memory`, `Error::Internal` passes every `pcall`, and any other
  error raises the string of its message.
- A handle that the closure captures is a reference the loop collector can't see, as ADR-0034 says
  of one inside a userdata, so a loop through it lives until the state is dropped.

### Options and errors

- `Options::gc(Gc { pause, automatic })` sets the loop collector's schedule, as
  `collectgarbage("param", "pause")` and `collectgarbage("stop")` do; the default is a pause of 100,
  running on its own ([`memory.md`](memory.md#schedule)). `Options::hash_seed` stays.
- `Error` is `Syntax`, `Runtime(Box<RuntimeError>)`, `Memory`, `Internal(ErrorKind)`,
  `FromLua { from, to }`, `StateDropped`, or `WrongState`, and `#[non_exhaustive]`. `ErrorKind` is
  `lunaferra_vm::Error`. The runtime error is boxed so that a `Result` with an `Error` stays small:
  unboxed, its variant takes at least 176 bytes, past the 128 that Clippy's `result_large_err` lint
  allows.
- `RuntimeError` adds `value`, the error's Lua value as a `pcall` in the script would get it, and
  `kind()`, the VM's error for one that an instruction or the VM raised, and `None` for an error
  value.

## Userdata as M3.26 built it

Built in M3.26, which ADR-0058 (a state stays on one thread) split from M3.1, as the crate's
documentation on docs.rs describes item by item. A userdata is a host's Rust value that scripts
use as a Lua value, such as a window or an entity: `type` gives `userdata`, and `tostring` writes
it with its type's name and its object ID, as in `Point: #1` (ADR-0019: objects print as IDs,
never addresses). [`memory.md`](memory.md) gives its charge and its place in the loop collector.

### Types and their metatables

- A host makes a Rust type a userdata type by implementing the `UserData` trait. `NAME` is the
  type's name, which its metatable holds as `__name`. `USER_VALUES` is how many user values each
  value has, none by default: slots, each `nil` at first, where the host keeps the Lua values that
  the Rust value needs, as [User values](#user-values) describes. `add_methods` adds what scripts
  use to a `UserDataMethods<Self>`:
  - `add_method(name, f)` and `add_method_mut(name, f)` add a method that scripts call as
    `value:name(...)`, with `f: Fn(&mut Context<'_>, &T, A) -> Result<R, Error>`, or `&mut T`, and
    the arguments after the userdata converted into `A`, as a Rust function's are.
  - `add_getter(name, f)` and `add_setter(name, f)` add a field that scripts read as `value.name`
    and write as `value.name = x`.
  - `add_meta_method(event, f)` and `add_meta_method_mut(event, f)` add a metamethod that borrows
    the Rust value of its first argument, and `add_meta_function(event, f)` one that takes all its
    arguments, for an operator whose userdata may be either operand, as in `1 + point`. The event
    is a `MetaMethod`, which is `lunaferra_vm::Event`.
- `Lua::create_userdata(value)` and `Context::create_userdata(value)` move a value into the state
  and return a `UserDataRef`. Every `UserData` type implements `IntoLua` too, so a Rust function
  can return the value itself.
- A state builds a type's metatable the first time it makes a value of the type, and keeps it, by
  the type's `TypeId`, until the state is dropped, so every value of the type shares one metatable
  and each method is one function. The metatable holds:
  - `__name`, the type's `NAME`.
  - When the type has a getter, a method, or an `__index` metamethod, an `__index` Rust function.
    It reads a field through its getter, or else returns the method of that name, or else calls the
    type's `__index` metamethod, or else gives `nil`.
  - When the type has a setter or a `__newindex` metamethod, a `__newindex` Rust function. It
    writes a field through its setter, or else calls the type's `__newindex` metamethod, or else
    raises `Point has no field 'z' to set`, or `Point has no field to set at a number key` for a key
    that isn't a string.
  - Every other metamethod, under its event's key.

  A type with no `__index` keeps Lua's error for an index, `attempt to index a userdata value`.

### The Rust value

- The VM's userdata holds the Rust value as an `Rc<dyn Any>` of a `RefCell<T>`, and each
  `UserDataRef` holds another `Rc` to it. The value isn't counted in the state's bytes, as a Rust
  function's closure isn't, and it is dropped once the userdata is freed and the last handle to it
  is dropped.
- A method, a getter, a setter, or a metamethod borrows the value for its call only, so it can call
  back into the script. One that borrows a value that a running method holds, mutably or, for a
  mutable borrow, at all, raises `the Point value is already borrowed`, the message of
  `Error::Borrowed(name)`, an error that M3.26 added.
- `UserDataRef::borrow::<T>()` and `UserDataRef::borrow_mut::<T>()` give the host the value, with
  the same rule. They take no state, because the value isn't in the heap, so they read it even after
  the state is dropped. A value of another type returns `Error::FromLua { from: "userdata", to }`,
  with the type's `NAME`.
- A method called on a value that isn't of its type raises PUC-Rio's argument error, such as
  `calling 'length' on bad self (Point expected, got table)`, or
  `bad argument #1 to 'f' (Point expected, got number)` for a call that isn't a method call. A
  userdata of another type is `got userdata`, not its `__name` as PUC-Rio's `luaL_checkudata`
  writes, because `Error::FromLua` names types with `&'static str`. A setter whose value its type
  can't hold raises `bad value for field 'x' of Point (`, the conversion's message, and `)`.

### User values

- `UserDataRef::user_value(lua, n)` reads user value `n`, counted from 0, and
  `UserDataRef::set_user_value(lua, n, value)` writes it and returns `true`. Past the last user
  value, the first gives `nil` and the second returns `false` and changes nothing, as
  `lua_getiuservalue` and `lua_setiuservalue` do. Both check the handle against their state.
- The userdata holds a counted reference to each user value, which the loop collector sees, unlike
  a handle inside the Rust value. `Lua::collect` therefore frees a loop through a user value, such
  as a table in a user value that holds the userdata, once the host drops its handles: the first
  collection runs the userdata's `__gc` once, and the next frees the loop.

## The host's API as M3.21 built it

Built in M3.21, as ADR-0035 (the host's API described once) decided and as the crate's
documentation on docs.rs describes item by item. A host describes what it gives scripts once, in
an `Api`, and the same description makes the bindings now and is meant to write the declaration
file (M6.12) and give strict mode the host's globals (M4.6). On 2026-12-04 the owner chose three
points the design left open, which the roadmap's note on M3.21 records: `TypeInfo` is a supertrait
of the conversion traits, installing a userdata type sets no global, and the doc comments of a
userdata type's methods and fields wait for M6.12.

### Types from Rust signatures

- `TypeInfo::type_info()` gives a Rust type's Lunaferra type, a `Type`, and
  `TypeInfoMulti::type_info_multi()` the types of a call's values, a `Types`: the type of each
  value, and the type of every value after them for a Rust type that takes or gives any number
  more. `TypeInfo` is a supertrait of `FromLua` and `IntoLua`, and `TypeInfoMulti` of
  `FromLuaMulti` and `IntoLuaMulti`: a type must implement it to implement them. So every type
  that converts has its type, and a host type that implements a conversion implements `TypeInfo`
  too. The other design, a separate trait that
  only `Api` asks for, would let a host type convert without a type, and then an `Api` couldn't
  describe a function that takes it.
- `Type` is `#[non_exhaustive]`, and `Display` writes it in the syntax of the type annotations in
  [`language.md`](language.md#type-annotations-adr-0006):

  | Rust type | Lunaferra type |
  | :- | :- |
  | `Value` | `any` |
  | `bool` | `boolean` |
  | `i64` | `integer` |
  | `f64` | `number`, since an integer converts into an `f64` too |
  | `String`, `&str`, `Vec<u8>`, and `&[u8]` | `string` |
  | `Option<T>` | `T?`, or `T` when `T` already holds `nil`: `Option<Value>` is `any` |
  | `Vec<T>` | `list<T>` |
  | `HashSet<T>` | `set<T>` |
  | `HashMap<K, V>` | `{[K]: V}` |
  | `Table`, `Function`, and `Thread` | `table`, `function`, and `thread` |
  | `List`, `Set`, and `Tuple` | `list<any>`, `set<any>`, and `tuple` |
  | `UserDataRef` | `userdata` |
  | A `UserData` type | its `NAME`, such as `Point` |

- A `Vec<T>` also converts from a table's values at the keys 0 to `#t - 1`, which `list<T>`
  doesn't show, as ADR-0035's consequences expect of a type read from a Rust signature.
- For the values of a call, a `TypeInfo` type is one value of its type, a tuple of up to 8 of them
  one value of each, `()` no value, and `Variadic<T>` any number of values of `T`'s type.

### `Api` and its items

- `Api::new()` starts an empty description, and each builder method adds an item at the end and
  returns the `Api`:
  - `function(name, f)` adds a function, with `f` as `Lua::create_function` takes it. Its
    `Signature` holds its parameter types, `A`'s, and its result types, `R`'s, from
    `TypeInfoMulti`.
  - `constant(name, value)` adds a constant, of any `IntoLua + Clone` type, with that type's
    `TypeInfo`.
  - `module(name, api)` adds a module, which holds what another `Api` describes.
  - `userdata::<T>()` adds the userdata type `T`, under its `NAME`.
- `doc(text)` gives the item added last its doc comment, and `params(names)` names the parameters
  of the function added last. Each replaces what was there. With no item, or after an item that
  isn't a function for `params`, they change nothing, since a builder that returns the `Api` can't
  report an error and no API call panics.
- An item with the name of an earlier function, constant, or module replaces it, and a userdata
  type replaces the same type added before, so each name is described once. A module and a
  userdata type may share a name, as `Point` the constructor's module and `Point` the type do.
- `Api::items()` gives the items in order. An `Item` has its `name()`, its `doc()`, and its
  `kind()`, an `ItemKind`: `Function(&Signature)`, `Constant(&Type)`, `Module(&Api)`, or
  `UserData`. `Signature` holds `param_names`, `params`, and `results`.

### Installing

- `Lua::install(&api)` installs the items in order: each function as a global that runs it, each
  constant as a global with its value, each module as a global table that holds its items, under
  their names, and each userdata type's metatable, which the state builds as making the type's
  first value would. A module's own modules become tables in its table.
  A userdata type sets no global; a function that makes values of it, such as `Point.new`, goes in
  a module. A global of the same name is replaced, and the others stay.
- One `Api` installs in any number of states. Each state gets a native function of its own for
  each function, and all of them run the same Rust closure, shared through an `Rc`, so what the
  closure captures is shared between states. Each state converts a clone of a constant's value,
  so a `Vec` becomes a new list in each.
- Install stops at the first item that fails and returns its error, and the items before it stay
  installed: `Error::WrongState` or `Error::StateDropped` for a constant that is a handle of
  another state, or `Error::Memory`.
- An installed function raises the argument errors of a Rust function: a function in a module is
  named by its field, as in `bad argument #2 to 'spawn' (f64 expected, got no value)`.

## Tasks as M3.22 built them

Built in M3.22, as ADR-0037 (scripts that wait on the host, and a budget that pauses a script
instead of stopping it) decided, with the choices of ADR-0066 (tasks run only from the host, each
resume has one result type, a dropped task closes at the next operation, and a pause holds a
task's whole chain of coroutines). [`vm.md`](vm.md#coroutines) describes the VM's side:
the host's resumes of coroutines, and their pauses.

- **`Yield`.** A Rust function that returns `Yield(values)`, where `values` is any `IntoLuaMulti`
  type, suspends the coroutine that called it with those values, and its call returns the values
  of the next resume, as `coroutine.yield`'s does. The associated constant `IntoLuaMulti::YIELDS`,
  `true` only for `Yield`, tells `create_function` and `Api::function` to end the call with a
  yield. Called on the main thread, as from `exec` or `Function::call`, the function raises
  `attempt to yield from outside a coroutine`, and inside a plain call, the call a native function
  makes, such as a `table.sort` comparator's, `attempt to yield across a C-call boundary`. It
  yields across `pcall`. The type info of its results is any number of `any`, since they are the
  next resume's values.
- **`Lua::spawn(&function, args)`** checks that the function and each argument are of the state,
  makes a coroutine of the function, and returns a `Task`, which holds the coroutine, the
  arguments, and what it does at the instruction limit. Nothing runs until the first resume.
- **`Task::resume(&mut lua, args)`** resumes the task as a call from the host, with an instruction
  budget of its own, and returns `Result<Poll<R>, Error>`, converting the values it yields or
  returns into `R: FromLuaMulti`. The first resume passes the spawn's arguments, then its own; a
  later one returns its own from the yield the task waits in. `Poll` is `Yielded(R)`, `Done(R)`,
  `Failed(Error)`, for an error that ended the task, a limit's included, with the location and hint
  of an error that leaves a host's call, or `OutOfBudget`. `Err` is for a resume that can't run,
  as `coroutine.resume` refuses it (`cannot resume dead coroutine`, or
  `cannot resume non-suspended coroutine` for a coroutine that a paused task resumed), a task or
  an argument of another state or a dropped one, a value `R` can't hold, an internal error, and a
  limit that stops a finalizer after the task yields or returns. A task is resumed only from the
  host, with the `Lua`, since a Rust function's call can't start a budget.
- **`Task::pause_on_limit(self)`** makes the task pause where its budget runs out between two
  instructions, as [`vm.md`](vm.md#coroutines) says a pause can fall: inside the task or inside a
  coroutine the task resumed, when no call that can't yield runs. The resume gives
  `Poll::OutOfBudget`, and the next goes on from the instruction that stopped, dropping the values
  it passes. A budget that runs out inside a library function's own work, such as a long
  `string.rep`, or inside a plain call, a finalizer, a message handler, or the `__close` calls of
  an error or a close, stops the task with `Error::Limit` as `Poll::Failed`, as the memory limit
  does. A pause holds the call's waiting finalizers for the next collection, as a limit does.
- **Dropping a task** queues its coroutine in the state's link, beside the values of dropped
  handles. The state closes it at its next operation from the host, before the operation, as
  `coroutine.close` closes one, with a budget of its own: its pending `<close>` variables close,
  the last opened first. The close's error is dropped and its value released. A task dropped
  inside a Rust function waits for the host's next operation, since a native function's call
  can't start a budget, and a task dropped after its state closes nothing. A script reaches the
  task's coroutine with `coroutine.running`, and resumes or closes it as any other.

## The API

The sketch below shows the shape of the full API, with the names M3.1 settled; the crate's
documentation on docs.rs is the reference. The parts built so far run as written:

```rust
use lunaferra::{FileAccess, Gc, Libraries, Limits, Lua, Options};

let options = Options::default()
    .gc(Gc { pause: 100, automatic: true })   // the loop collector's schedule
    .hash_seed(7)                             // a fixed seed makes runs repeat exactly
    .limits(Limits::default().memory(64 << 20).instructions(10_000_000))
    .libraries(Libraries::SAFE | Libraries::IO)  // the libraries scripts reach
    .file_access(FileAccess::ReadOnly("assets".into())); // the files they reach
// Planned, a field of `Options`: the JIT mode (M5.4).
let mut lua = Lua::new(options)?;

let greet = lua.create_function(|_cx, name: String| Ok(format!("hello, {name}")))?;
lua.globals()?.raw_set(&mut lua, "greet", greet)?;

let result: String = lua.load("return greet('world')").name("example").eval()?;
assert_eq!(result, "hello, world");
```

- `Lua::load` returns a chunk builder with `name`, `args`, and `mode`, then `exec`, `eval`, or
  `into_function`, as built; `mode` came with M3.12's precompiled chunks. `strict` comes with
  M4.6's strict mode; no task builds `env` yet.
- `Value` and typed handles such as `Table`, `Function`, `List`, and `Thread` count their
  references, and release them at the state's next operation once dropped; dropping one after its
  state is gone does nothing. Built in M3.1.
- Built in M3.1: conversions between Rust and Lua values go through `IntoLua` and `FromLua` traits, implemented
  for numbers, strings, booleans, `Option`, `Vec`, `HashSet`, `HashMap`, and tuples for multiple
  values. A `Vec` converts to and from a list and a `HashSet` to and from a set, with `v[i]` as the
  list's `xs[i]`, since both count from 0, and a `HashMap` to and from a table (ADR-0025: lists,
  tuples, and sets beside tables; ADR-0026). `FromLua` also reads a `Vec` from a table's
  keys 0 to `#t - 1`. None converts between strings and numbers.
- Built in M3.26: `UserData` lets a Rust type become userdata with methods, fields, and
  metamethods, as [Userdata as M3.26 built it](#userdata-as-m326-built-it) describes.
- Built in M3.21: an `Api` builder describes the functions, constants, modules, and userdata
  types a host gives scripts, each once, with its doc comment and parameter names (ADR-0035: the
  host's API described once). The types come from the Rust signatures through a `TypeInfo` trait,
  which every `FromLua` and `IntoLua` type implements: `String` is `string`, `Vec<T>` is
  `list<T>`, and `Option<T>` is `T?`. `lua.install(&api)` registers the bindings, as
  [The host's API as M3.21 built it](#the-hosts-api-as-m321-built-it) describes. Planned:
  `api.declarations()` writes the declaration file that the type checker and the language server
  read (M6.12), and strict mode and the type checker take the host's globals from the names an
  installed `Api` defines (M4.6). `create_function` stays, for functions a host makes on the fly.
- Built in M3.23: `Lua::add_module(name, value)` and `Lua::add_source_module(name, source)` add
  modules that `require` finds in every state, even without `package`, before any module of
  `package`, and that load once per state (ADR-0036: modules a host adds for `require`). They load
  into a cache in the registry that no script reaches, and a name that no module answers raises
  `module 'x' not found`; when that error reaches the host, `RuntimeError::kind` gives
  `ErrorKind::ModuleNotFound`, and `RuntimeError::hint` names the closest module the host added
  (ADR-0071: the host's modules' cache, and the error of a module not found), as
  [`sandbox.md`](sandbox.md#modules) describes.
- `Packages` holds the packages of one lock file, read through a loader trait the host implements:
  from a folder, or from sources compiled into the host's binary. `Lua::add_packages(packages)`
  installs them, and `ChunkOptions::package` names the package a chunk the host loads belongs to.
  `require` resolves each name in the namespaces of the package that holds the calling function,
  after the host's modules (ADR-0038, proposed: packages and modules, as Cargo has; M14.5), as
  [`package.md`](package.md#how-a-state-uses-the-graph) describes.
- Built in M3.22: a Rust function returns `Yield(values)` to suspend the coroutine that called
  it, and `Lua::spawn(&function, args)` starts a `Task` that the host runs with
  `Task::resume(&mut lua, args)`, which gives `Poll::Yielded`, `Poll::Done`, `Poll::Failed`, or,
  for a task made with `pause_on_limit`, `Poll::OutOfBudget` when a call's instruction budget runs
  out (ADR-0037: scripts that wait on the host). Dropping a task closes its coroutine, as
  [Tasks as M3.22 built them](#tasks-as-m322-built-them) describes.
- Built in M3.13 (ADR-0074: libraries granted with a set of flags, beside one file access
  policy and a loader): `Libraries`, a `Copy` set of 15 flags, one for each row of the sandbox
  spec's table of libraries, which `|` and `union` combine, `-` and `difference` take apart, and
  `contains` tests, with the sets `Libraries::NONE`, `SAFE`, and `ALL`, each a constant. Its
  `Debug` writes the names of its flags, as `Libraries(MATH | UTF8)`. `Options::libraries` sets a
  state's, `SAFE` by default, and `Lua::new` opens them in the order of the table, with `require`
  in every state, as [`sandbox.md`](sandbox.md#libraries) describes. `Options::file_access` sets
  the policy of every function that names a file, and `Options::loader` gives `package` a loader
  other than that policy. The interim options of M3.9, M3.10, M3.11, and M3.12 are gone, and
  `lunaferra` no longer re-exports `Os`.
- Built in M3.9 (ADR-0068: interim options that grant `io` and the rest of `os`, the standard
  streams through the host, and `os.exit` as an error): `io`, `dofile`, and `loadfile` under one of
  the file access policies of [`sandbox.md`](sandbox.md#file-access), `FileAccess::NoFiles`,
  `ReadOnly(dir)`, `ReadWrite(dir)`, or `Unrestricted`, and the rest of `os`, whose file functions
  follow the same policy and reach no file without one, each granted with an option of its own until
  M3.13's `Libraries::IO` and `Libraries::OS_SYSTEM`. `FileAccess` is re-exported from
  `lunaferra-stdlib`, and `Zone` from `lunaferra-vm`. `os.exit` stops the script with
  `Error::Exit { status, close }`, which no protected call catches and after which the state takes
  another call; the host decides whether to end its process and whether to drop the state first,
  which runs its finalizers, as `lunaferra run` does when `close` is true.
- Built in M3.10 (ADR-0070: the host's loader, the default path, and two searchers): `package`
  and `require`, with a loader of the `Loader` trait, re-exported from `lunaferra-stdlib`, whose
  one method, `open(&self, path: &[u8])`, opens the file a template of `package.path` names and
  returns a reader of it. A `FileAccess` policy is a loader, and a host's own type can be one,
  such as one over sources compiled into its binary on the web. Since M3.13,
  `Libraries::PACKAGE` grants `package`, and `Options::loader` gives the loader, or else the
  `Options::file_access` policy is the loader. Since M3.23, a state without `package` has a
  `require` that finds the host's modules alone.
- Built in M3.11 (ADR-0072: the `debug` library, granted with `Options::debug`): the `debug`
  library, every function of §6.10, which `Libraries::DEBUG` grants since M3.13. It reads and
  changes any local, upvalue, and metatable, so a host that runs untrusted scripts leaves it off
  ([`sandbox.md`](sandbox.md)). `lunaferra run` and the conformance runner grant it, as `lua` has
  it.
- `Lua::collect`, built in M3.1, runs the loop collector and the finalizers it queues, at a point
  the host chooses ([`memory.md`](memory.md#schedule)). It is a call like any other: since M3.2,
  its finalizers count against the instruction limit, and if the limit stops them, it returns the
  limit error and the rest run first in the next collection (ADR-0021: instructions are limited
  per call, a collection's finalizers included, and bytes are counted alike on every target).
- Built in M3.2: `Limits` holds a state's memory limit in bytes, its instruction limit for each
  call from the host, and the longest source it reads, each set with a builder method, as in
  `Limits::default().memory(1 << 20)`; it is `lunaferra_vm::Limits`, re-exported.
  `Options::limits` sets them when the state is made, after the libraries, whose bytes count
  toward the memory limit. `Lua::set_limits` changes them between calls, and `Lua::limits`
  returns them. The instruction limit applies to each call from the host on its own: `exec`,
  `eval`, a call of a `Function`, and `Lua::collect` ([`sandbox.md`](sandbox.md#limits)).
- Built in M3.2: a limit that stops a script gives `Error::Limit`, with a `Limit` that names it:
  `Limit::Memory(bytes)` or `Limit::Instructions(count)`, the limit that was set. Its text is the
  VM's, which since M3.20 names the setting that raises the limit,
  `memory limit of 1048576 bytes reached (Limits::memory)` or
  `instruction limit of 1000 reached in one call (Limits::instructions)` (ADR-0075: a limit's error
  names its setting). Every operation that allocates can return it, the host's own, such as
  `Lua::create_table`, included. A Rust function that returns `Error::Limit` raises the limit's
  error, which no protected call catches. A source longer than
  the source length gives `Error::Syntax` with the syntax crate's message and, since M3.20, the
  setting, as `source of 17 bytes is longer than the limit of 16 bytes (Limits::source_len)`, and
  one whose reading would pass the memory limit gives `Error::Limit`.
- `JitMode` and `Options::jit` exist in both builds, so turning the `jit` feature on changes no
  host's code. Without the feature, the default is `JitMode::Off`, and `Lua::new` refuses
  `JitMode::On` and `JitMode::Forced` with an error that names the feature
  ([`jit.md`](jit.md#modes)). On iOS and the web, which have no JIT, the same holds with the
  feature on, and the error names the target. Where the operating system refuses executable
  memory, a state in `JitMode::On` runs interpreted, and `Lua::jit_running` tells the host
  (ADR-0028: the targets, host services, math, and tests of the six platforms).
- Built in M3.16 (ADR-0067: the host's clock as a `Clock` trait, whose standard processor clock
  counts from the state's start): `Options::clock(clock)` gives a state a clock, any type that
  implements `Clock`, whose `time()` gives the wall clock's whole seconds since the Unix epoch,
  rounded down, and whose `processor_time()` gives a `Duration` of which only the difference
  between two readings has a meaning. The state holds it as an `Rc<dyn Clock>`, so states made
  from clones of one `Options` share it, and `Lua::clock` returns it. `os.time`, `os.clock`, and
  `os.date`, which M3.9 built, read it, through `NativeCall::clock`, and since M3.9 its `zone(time)`
  gives local time, UTC unless the clock gives another zone ([`vm.md`](vm.md#the-hosts-clock);
  ADR-0068).
  Without one, `Options::clock` is `None`, and the state makes a `SystemClock` as it is made: the
  system's time from `SystemTime`, and the time since the state was made, from `Instant`, as its
  processor clock, because the standard library has no clock of the processor time a program
  uses. On `wasm32-unknown-unknown`, which has no clock, `SystemClock` doesn't exist and a state
  given no clock has none, so `os.time` and `os.clock` are absent there without the host's clock,
  and `os.date` needs its time (ADR-0028). A state given no `hash_seed` there takes the fixed seed
  0, the same in every run, so a web host that runs scripts it didn't write passes one from the
  browser's `crypto.getRandomValues`.
- The crate builds for every target in [`03-platforms.md`](../03-platforms.md#targets) (ADR-0027:
  six platforms).
- Built in M3.20 (ADR-0030: finite limits by default): `Options::default()` sets 256 MB of memory,
  1,000,000,000 instructions for each call, and 16 MB of source for one chunk, the limits that
  `Limits::default()` holds and a new heap starts with. `Options::trusted()` gives every library,
  no limits, and every file, `Libraries::ALL`, `Limits::none()`, and `FileAccess::Unrestricted`,
  for a host that runs only its own scripts, as PUC-Rio's `lua` gives its scripts (ADR-0075: a
  trusted state reaches every file). `Limits::none()` turns the limits off, with sources up to the
  4,294,967,294 bytes `lunaferra-syntax` reads, and leaves the libraries and the files as they are.
- A runtime error carries the failing expression's span and, where Lunaferra can work one out, a
  hint, beside its unchanged message (ADR-0029: runtime errors with their source line, a caret, and
  a hint), as [The minimal API](#the-minimal-api) describes.
- `Error` covers syntax errors, runtime errors with their Lua value, a refused allocation,
  internal errors, conversions, and handles of another state, as built in M3.1, and limit errors,
  as built in M3.2, and `Error::Exit`, with the status of `os.exit` and whether to close the
  state, as built in M3.9, and `Error::Stopped`, when the output sink stops the script, as built
  in M3.18; then a JIT mode asked for without the `jit` feature or on a target
  without a JIT (M5.4).

A host function that makes a script wait, and the task that runs it, look like this:

```rust
use lunaferra::{Api, Lua, Options, Poll, Value, Yield};

let api = Api::new()
    .function("wait", |_, seconds: f64| Ok(Yield(seconds)))
    .doc("Pauses the script until the host resumes it.")
    .params(["seconds"]);
let mut lua = Lua::new(Options::default())?;
lua.install(&api)?;
let script = lua.load("wait(1.0) return 'later'").into_function()?;
let mut task = lua.spawn(&script, ())?;
// The script waits, and the host gets the seconds.
assert_eq!(task.resume(&mut lua, ())?, Poll::Yielded(Value::Float(1.0)));
// The host resumed it, and it ran to its end.
assert_eq!(task.resume(&mut lua, ())?, Poll::Done(Value::String(b"later".to_vec())));
```

## Open questions

- Whether the API needs a `LuaString` handle, which ADR-0034 lists among the handles with no
  lifetime. M3.1 builds none: a string crosses as a copy of its bytes, as in the minimal API, and
  a host that keeps a string keeps the copy. A handle would let a host pass a long string back to
  a script without copying it. Whether `Lua` implements `Send` is settled: it doesn't (ADR-0058).

## Invariants

1. Using a value after its state is dropped returns `Error::StateDropped`, and never reads freed
   memory.
2. Using a value with a state other than its own returns `Error::WrongState`.
3. No API call panics on any input.
4. A host that adds only `lunaferra` builds no third-party crate.
5. Without the `jit` feature, a build of `lunaferra` contains no `lunaferra-jit`, and so no
   Lunaferra code with `unsafe`.

## Tests

- The minimal API: `crates/lunaferra/tests/api.rs` checks each operation, output and warnings, the
  name a chunk gets, its arguments of each type and their release, each conversion of `FromLua` and
  each it refuses, each error, a state's drop, and the collection log. Since M3.19, it checks
  `Chunk::env` with source text and with a precompiled chunk, and with a table of another state and
  of a state dropped, and `Chunk::top_level`, alone and with a session's table that falls back to
  the globals, as the prompt uses them.
  `crates/lunaferra/tests/conformance.rs`, the conformance runner, runs every script in
  `tests/conformance/` and `tests/extensions/` through it, as
  [`04-quality.md`](../04-quality.md#conformance-scripts) describes, and
  `crates/lunaferra/tests/numeric_for.rs` checks invariant 4 of
  [`language.md`](language.md#invariants) for the numeric `for`. `crates/lunaferra/tests/hints.rs`
  checks the location and the hint of runtime errors, each hint with scripts that get it and near
  misses that get none.
- The API of M3.1: `crates/lunaferra/tests/handles.rs` checks that `Lua::collect` frees a loop the
  host dropped and never a value the host holds, that a dropped handle's object is released at the
  state's next operation, each handle type's conversions and equality, the globals, the registry,
  `Function::call`, `Chunk::into_function`, threads, and the loop collector's options.
  `crates/lunaferra/tests/conversions.rs` checks each conversion in
  [the table of conversions](#conversions) and each it refuses, and the values of calls.
  `crates/lunaferra/tests/functions.rs` checks Rust functions: their arguments and results, the
  argument errors, each kind of error they return, their calls back into the state, and what their
  closures capture. `crates/vm/tests/interpreter.rs` checks that a native closure keeps what it
  captures until the VM frees it.
- Userdata, built in M3.26: `crates/lunaferra/tests/userdata.rs` checks that scripts read and write
  fields, call methods, and use metamethods, and that `type` gives `userdata`; the `__index` and
  `__newindex` metamethods of a type; each error a method, a field, or a borrow raises; the host's
  borrows; user values; and that `Lua::collect` frees a loop through a user value that the host
  dropped and runs its `__gc` once. `crates/vm/tests/userdata.rs` checks the VM's userdata: its
  charges, metatable, user values, metamethods, truth, equality, finalizers, weak tables, and loops.
- The host's API, built in M3.21: `crates/lunaferra/tests/install.rs` checks that an `Api` with a
  function, a constant, a module, and a userdata type installs bindings that scripts use; the
  argument errors and raised errors of installed functions; that a userdata type's metatable is
  built once for each state; that one `Api` installs in several states, which share its
  functions' closures and convert its constants anew; that a failed install returns its error and
  keeps the items before it; nested modules; replaced globals and replaced items; `doc` and
  `params`; and each item's kind, types, and `Debug` form. `crates/lunaferra/tests/type_info.rs`
  checks the `Type` of every type in [the table of types](#types-from-rust-signatures), the
  `Types` of a call's values for tuples of every size, `()`, and `Variadic`, and that each type
  admits the value its conversion makes, which converts back unchanged. A unit test in
  `crates/lunaferra/src/userdata.rs` checks that a method's types start with its userdata type.
- Tasks, built in M3.22: `crates/lunaferra/tests/tasks.rs` checks a script that calls a host
  `wait()` three times, which yields three times and runs to its end; a task made with
  `pause_on_limit` that runs a slice of 25 instructions at a time, through loops, a generator, and
  a protected call, prints what one run prints, and pauses at the same points every time; a task
  that runs out inside `string.rep`, inside a `table.sort` comparator, and at the memory limit,
  which fail with the limit; yields of any number of values, across `pcall`, outside a coroutine,
  and inside a plain call, and from a function that `Api` installs, with its type info; a failure's
  location, hint, and value; a resume's conversions and refusals, and a limit that stops a
  finalizer after a task returns, which is the resume's error; the close of a dropped task at the
  next operation, from the host and from inside a Rust function, with its errors dropped and their
  values released; a paused task's close, which leaves the coroutine it resumed dead; and the
  states a task is checked against.
  `crates/vm/tests/coroutines.rs` checks `Vm::resume_coroutine` and `Vm::close_coroutine`: each end
  of a resume, each refusal, an internal error, pauses and the statuses scripts see meanwhile, the
  close of a paused coroutine, and a coroutine the host resumed that closes itself.
- Precompiled chunks, built in M3.12: `crates/lunaferra/tests/chunks.rs` checks that each
  `ChunkMode` reads the kinds of chunk it allows and refuses the other with its message, that a
  refused chunk's message names it as PUC-Rio's does, and that only a state with
  `Libraries::BINARY_CHUNKS` gives its scripts `string.dump` and binary `load`.
  `crates/lunaferra/tests/hostile_sandbox.rs` checks that a script in a state without the grant
  loads no binary chunk in any mode, and that a chunk whose code breaks a rule of the verifier
  never runs.
- The clock and the hash seed, built in M3.16: `crates/lunaferra/tests/clock.rs` checks that
  `Options` start with no clock, that a state reads the clock its host gave, that states made from
  clones of one `Options` share its clock, and that a state given no clock reads the system's time
  and counts processor time from its own start. Unit tests in `crates/vm/src/clock.rs` check that
  `SystemClock` counts whole seconds and rounds a time before the epoch down, and
  `crates/vm/tests/clock.rs` checks that a native function reads the host's clock each time it
  asks, and none when the host gave none. On `wasm32-unknown-unknown`, where Rust's test harness
  can't run, M3.17's web runner will check that a state given no seed takes the seed 0 and one
  given no clock has none; until then a module built for the check runs in a headless browser by
  hand (ADR-0067).
- The libraries, built in M3.13: `crates/lunaferra/tests/libraries.rs` checks that `SAFE` is the
  default, that no two flags overlap, that `SAFE` and `ALL` hold the flags the sandbox spec lists,
  and how sets combine, come apart, contain each other, and print.
  `crates/lunaferra/tests/hostile_sandbox.rs` checks the names each set gives a state, as
  [`sandbox.md`](sandbox.md#tests) describes for its invariant 1.
- The host's modules, built in M3.23: `crates/lunaferra/tests/modules.rs` checks that `require`
  returns a module the host added, in a state without `package` and before `package.preload`,
  `package.loaded`, and files in one with it; that a source module runs once, gets its name and
  `:host:`, and returns `:host:` the first time; that `nil` loads as `true` and `false` stays
  `false`; that adding a name again replaces its module; the message, kind, and hint of a module
  not found, with and without `package`, from the main chunk and from a task, and the string a
  protected call, a message handler, and a coroutine of the script get instead; a source module's
  syntax and runtime errors; modules that require each other with no end; a handle of another
  state; and a source module under the memory limit, the instruction limit, and the source
  length. `crates/vm/src/error.rs` checks `Error::ModuleNotFound`'s message with and without what
  the searchers said, and with a name that isn't valid UTF-8.
- Invariant 1: `using_a_handle_after_its_state_is_dropped_returns_state_dropped` in
  `crates/lunaferra/tests/handles.rs` keeps a value, a table, a function, a list, and a set, drops
  their state, and checks that each use returns `Error::StateDropped` and each drop does nothing.
  Since M3.22 it keeps a task too, which it resumes and spawns with the other state, and drops.
  `a_userdata_handle_is_checked_against_its_state` in
  `crates/lunaferra/tests/userdata.rs` does the same for a userdata's user values.
- Invariant 2: `using_a_handle_with_another_state_returns_wrong_state` in
  `crates/lunaferra/tests/handles.rs` uses handles, keys, values, and arguments with a second
  state, and `crates/lunaferra/tests/conversions.rs` and `functions.rs` convert and return them.
  `a_userdata_handle_is_checked_against_its_state` in `crates/lunaferra/tests/userdata.rs` uses a
  userdata and a user value with a second state.
- Invariant 3: the `api` fuzz target calls API functions with generated values and scripts.
- Invariant 4: the `cargo tree` check in [`../04-quality.md`](../04-quality.md#automated-checks).
- Invariant 5: `cargo tree -p lunaferra --edges normal --prefix none` lists no `lunaferra-jit`, a
  check that M5.4 adds to the automated checks.
