# Subsystem: `memory`

This spec is the contract for how Lunaferra stores and frees Lua values. Every value is reference
counted and freed when its count reaches zero. A deterministic loop collector frees the values that
only reference loops keep alive, at points the program itself fixes (ADR-0018: reference counting
plus a loop collector run by allocation count and on request). Values live in per-state arenas and
are reached through generational handles, so the heap is safe Rust and a counting bug can't read
freed memory (ADR-0011: the heap is safe Rust, with generational handles). Bytes are counted by
fixed charges, so collections fall at the same points on every target, and each collection's
finalizers run in the call that ran it (ADR-0021: instructions are limited per call, a collection's
finalizers included, and bytes are counted alike on every target). `lunaferra-vm` implements it:
the counted heap in M2.2, and the loop collector in M2.17. `lunaferra-jit` and `lunaferra-stdlib`
follow its rules.

## Why reference counting with a loop collector

A tracing garbage collector, such as PUC-Rio Lua's, finds every value still reachable from the
program and frees the rest, so it frees loops, but nothing is freed until it runs, and the VM must
tell it about every store. Reference counting frees each value at a known point, the way Rust's
`Rc` does, but can't free a loop of values that refer to each other. Lunaferra uses both: counting
frees most values at once, and a collector that looks only at suspected loops frees the rest.

Both run at points the program fixes, never on a timer or another thread. The same run therefore
frees the same values in the same order every time, which tests, replays, and games kept in
lockstep across machines depend on. The cost is a count update on every copy of a reference, and a
pause whenever the loop collector runs.

## Objects and arenas

Each kind of heap object has an arena: a growable array of slots, with a list of free slots and a
list of dying ones, whose objects' counts have reached zero and wait to be freed.

| Arena | Holds | Can be in a loop |
| :- | :- | :- |
| Strings | Immutable byte strings, short ones interned (see [`vm.md`](vm.md)) | No |
| Prototypes | The compiled code of a function, shared by its closures | No |
| Tables | Array part, hash part, count of entries, metatable, and weak mode | Yes |
| Lists and tuples | A list's growable array, or a tuple's fixed one, of values (ADR-0025: lists, tuples, and sets beside tables) | Yes |
| Sets | A hash set of values | Yes |
| Closures | A Lua function: its prototype and upvalue cells | Yes |
| Native functions | A Rust function the host or the standard library registered, with the Lua values it holds (ADR-0060) | Yes |
| Upvalue cells | A captured local after its frame returns | Yes |
| Userdata | A host's Rust value, with a metatable and user values | Yes |
| Threads | A coroutine's stack and frames | Yes |
| Classes and instances | A class's methods and field layout, and an instance's fields (ADR-0007) | Yes |

Built in M2.2 as `lunaferra_vm::Arena`, with this slot and handle. M2.10 keeps the mark for
finalization in `link`, which a live slot doesn't otherwise use: while an object is marked, its
`link` is the position, plus one, of its entry in the heap's list of marks. M2.17 added the loop
collector's field, `collector`, which takes the 4 bytes of padding that every kind of object's slot
had on a 64-bit target, so no object's charge changed: it is 0, or 1 while the object is in the
list of candidates, or, during a collection, the position plus 2 of the object's entry in the
collector's table. M2.13 keeps the flag for an object ID in the top bit of `collector`, because the
slot has no padding left and a native function's 24-byte charge is its whole slot; the collector
reads and writes its field without that bit, so a collection's table holds at most 2^31 − 2
entries (ADR-0054).

```rust
struct Slot<T> {
    generation: u32,
    count: u32,                 // the references to a live object; 0 when dying or free
    link: Option<NonZeroU32>,   // the next dying or free slot's index plus one, so it takes 4 bytes
    collector: u32,             // the loop collector's: 0, 1 for a candidate, or an entry plus 2;
                                // its top bit says the object has an ID
    object: Option<T>,          // None when free
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle {
    index: u32,
    generation: u32,
}
```

A handle names a slot and the generation it expects. Each time a slot is freed, its generation
goes up by one, so an old handle no longer matches. Reading through a stale handle returns an
internal error, `Error::StaleHandle`, never another object's data. A slot whose generation reaches
`u32::MAX` is retired instead of freed: it never joins the free list again, so no handle, however
old, matches a reused slot. The free list hands slots out last in, first out, so the same sequence
of frees and allocations always gives the same slots.

Each kind of object implements the `Object` trait, which gives its charge (see "Memory accounting"
below). A heap implements the `Arenas` trait for the set of its arenas, which the freeing loop
walks (see "Freeing" below). An arena holds at most `u32::MAX` slots, so each slot's index fits a
handle's 32 bits, and the index plus one fits a link.

## Values

```rust
enum Value {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(Handle),
    Table(Handle),
    List(Handle),
    Tuple(Handle),
    Set(Handle),
    Function(Handle),   // a Lua closure
    Native(Handle),     // a native function
    Userdata(Handle),
    Thread(Handle),
    Unassigned,         // the mark of a function-wide local not yet assigned
}
```

A `Value` is 16 bytes, the same size as PUC-Rio's. Lunaferra has no light userdata, because it has
no C API (ADR-0017). Classes and instances appear as variants of their own once ADR-0007 settles
how `type` reports them.

Built in M2.3 as `lunaferra_vm::Value`, with `Nil`, `Boolean`, `Integer`, `Float`, and `String`,
and M2.4 added `Table`. M2.8 added `Function`, for a Lua closure; `Native`, for a native function,
which has an arena of its own, so a handle alone doesn't say which arena it names; and
`Unassigned`, the mark that `UNASSIGN` puts in the register of a function-wide local that no
assignment has reached yet. No script sees `Unassigned`: `CHECKASSIGNED` raises an error when it
reads one ([`bytecode.md`](bytecode.md#function-wide-locals-and-global-declarations)), and it holds
no object. M2.18 added `List`, `Tuple`, and `Set`; a list and a tuple name slots of the same arena.
M2.12 added `Thread`, a coroutine (ADR-0053: coroutines as states the one loop switches between).
M3.26 added `Userdata`, which holds a host's Rust value.
Each later task adds the variant of the object it builds, so the enum is `#[non_exhaustive]` until
the last one joins. `lunaferra_vm::Heap` implements `Arenas` with
`Value` as its counted reference.

## Object IDs

Lua code never sees a handle or an address. Wherever PUC-Rio would show an object's address,
Lunaferra shows the object's ID instead (ADR-0019: objects print as IDs, never addresses).

- An object has no ID until `tostring`, `string.format("%p")`, `debug.upvalueid`, or the debugger
  asks for one. Then the state's counter, which starts at 1, gives it the next number.
- A side table maps the object's handle to its ID, and a flag in the slot says the object has an
  entry, so freeing the object removes the entry.
- The counter only goes up, so an ID is never reused in its state, even after its object is freed.
  The counter is 64 bits wide, so it can't run out.
- IDs depend only on the order of requests, so they repeat from run to run with the rest of the
  program (see "Determinism" below).

Built in M2.13 as `Heap::object_id`, which `tostring`, `print`, and f-strings ask, as described
here, for tables, Lua and native functions, and threads; M3.4 extended it to strings, lists,
tuples, and sets for `%p`, whose slots take the same flag. Two short strings with the same bytes are
one interned string, so they share one ID, while two long strings are two objects with two IDs. The
side table is a hash table keyed by the object, never walked, so its order never shows, and each
entry counts 32 bytes until its object is freed, whether its last reference goes or the loop
collector frees it (ADR-0054); a string, which the loop collector never frees, leaves it when its
last reference goes.

## Counting

Every place that holds a `Value` holds a counted reference:

- each register and stack slot;
- each table entry, key and value, except the weak ones;
- each upvalue cell, closure, and metatable link;
- the registry, the string metatable, and the loaded-module table;
- each value the host or a native function holds through the embedding API
  ([`lunaferra.md`](lunaferra.md)).

Copying a value into one of these increments its count, and overwriting or dropping one decrements
it. The string intern table names its strings without counting them: a short string leaves it when
its last counted reference goes ([`vm.md`](vm.md#strings)). So does the list of open upvalue cells:
a cell that every closure let go of is freed while its local's frame still runs, and the next
closure that captures the local gets a new cell (M2.8). Each closure holds a counted reference to
its prototype and to each of its cells, and each prototype to its constants and to the prototypes
of the functions nested in it. Since M2.12, a cell open on a coroutine's local holds a counted
reference to the coroutine, whose stack holds the local, so the coroutine lives while a closure can
read it; a cell open on the main thread's local holds none (ADR-0053). A thread holds a counted
reference to each value of its stack and of its comparisons in progress, and to the error that
ended it, while it waits; the running thread's are the state's own. A count that would pass `u32::MAX`
stays at `u32::MAX`, and that object is freed only when the state is dropped. The memory limit
makes this unreachable in practice, because four billion references need at least 64 GB.

## Freeing

When a count reaches zero:

1. If the object is marked for finalization, it moves to the queue of pending finalizers, which
   holds one count. An object is marked when `setmetatable` gives it a metatable that has `__gc`
   at that moment, as §2.5.3 of the manual describes.
2. Otherwise, the object joins its arena's dying list. The freeing loop takes it from that list,
   clears its slot, raises the slot's generation, and puts the slot on the free list. Then it
   decrements each value the object held, which can add more objects to the dying lists.

M2.2 built the second step, and M2.10 the first.

The dying lists are the freeing loop's work list. They link the dying slots through the slots
themselves, so freeing uses no recursion and allocates nothing: freeing a linked list of ten million
nodes uses the same stack as freeing one. The loop, `Arenas::release`, takes from the arenas in a
fixed order, and from each arena the object that died last, so every run frees the same objects in
the same order. A dying object keeps its slot and its charge until the loop takes it, but a handle
to it is already stale.

`lunaferra_vm::Heap` takes from its arenas in the order of the table in "Objects and arenas":
strings, prototypes, tables, lists and tuples, sets, closures, native functions, upvalue cells,
userdata, then threads (M2.4, M2.8, M2.12, M2.18, M3.26). A freed table decrements its metatable,
each value it held, and the key of each entry it hadn't deleted, apart from the weak ones it never
counted (M2.10); a freed prototype its constants and its children; a freed closure its prototype and
its cells; a freed cell that was closed its value, and one that was open its coroutine; a freed
userdata its metatable and its user values, and drops its hold on the host's Rust value; and a freed
thread the values of its stack and its comparisons, and its error. No cell is open on a thread its
count freed, since each such cell held a reference to it. Each decrements them all even when one
fails, and returns the first error.

### Finalizers

Lunaferra runs pending finalizers at safe points: after the current instruction finishes, before a
call returns to the host, and when a script calls `collectgarbage`. Objects freed by counting are
finalized in the order they reached zero, and objects freed by one loop collection in the reverse
of the order they were marked, as PUC-Rio does. A finalizer never runs in the middle of an
instruction or inside a library function, so library code never sees Lua code run while it holds a
half-updated table.

Each finalizer runs in the call from the host that queued it, and counts against that call's
instruction limit ([`sandbox.md`](sandbox.md#limits); ADR-0021):

- An object freed by counting is finalized at the next safe point of the call that freed it.
- The objects one loop collection queues are finalized in the call that ran the collection,
  whether `Lua::collect`, `collectgarbage`, the schedule, or the run before a memory error started
  it.
- When a limit stops a call, the finalizers still waiting, those that releasing the call's values
  queues included, are held in their order for the next collection, which runs them first, before
  its own. No other call's safe point runs them (ADR-0059: no Lua code runs after a limit stops a
  call).

Two more rules hold for every finalizer:

- A finalizer that stores its object somewhere brings it back; the object's count rises, and the
  finalizer doesn't run again unless `setmetatable` marks the object again.
- An error in a finalizer becomes a warning, as in Lua 5.5, with PUC-Rio Lua 5.5.1's wording:
  `error in __gc (`, the error's message, and `)`, such as
  `error in __gc (attempt to call a number value)`. The warning goes to the warning sink the host
  set on the state, a closure that gets each whole warning, and a state without one drops it, as
  `lua` drops warnings until a script calls `warn("@on")` (ADR-0048: warnings go to a sink the host
  sets). PUC-Rio's `luaE_warnerror` sends the same text in pieces.

Built in M2.10 as described here, for objects freed by counting, and in M2.17 for the objects a
loop collection queues, which wait for the next safe point of the call that ran the collection: the
safe point after the instruction that called `collectgarbage`, or after the instruction whose safe
point ran the schedule, or before `Vm::collect` returns; and in M3.2 for the finalizers a limit
leaves. The code settled what the design left open:

- **Marking.** `Heap::set_metatable` marks a table when the metatable's `__gc` isn't `nil` at that
  moment, unless the table is marked already or the state is being dropped, and since M3.26 a
  userdata the same way. The heap keeps a list of the marked objects in the order they were marked,
  which dropping the state reads, and M2.17's collector will. An entry whose object was since queued
  or freed stays until the list is full, when the list drops such entries, if they are at least half
  of it, before it grows.
- **The queue.** An object marked for finalization whose count reaches 0 loses its mark and goes to
  the queue of pending finalizers, which takes over its last reference. Marking an object makes room
  in the queue for it, so queueing never allocates and never fails.
- **Safe points.** The interpreter runs the queue after each instruction and before `Vm::call`
  returns, whether with results or an error. The queue runs in order, those that finalizers queue
  included, and a finalizer runs to its end before the next starts: finalizers never nest, as
  PUC-Rio runs none inside another. The interpreter keeps the top of the registers across them, so
  the instruction that follows sees the values the instruction before left.
- **Held finalizers.** When a limit stops a call, the heap counts every entry of the queue as held.
  Held entries stay at the front, and the safe points take only the entries behind them, so the
  objects a later call queues still run at its safe points. `Heap::collect` and `Vm::collect` let
  the held entries run again, first, and a limit that stops a finalizer holds the rest once more.
  `Vm::collect` runs the queue before its collection and again after it, so the held finalizers run
  before those the collection queues.
- **A finalizer's call.** The finalizer is the object's `__gc` at that moment, as PUC-Rio's `GCTM`
  reads it: `nil` calls nothing, and any other value is called as `Vm::call` calls a value, through
  `__call` metamethods, with the object as its one argument. Its results are dropped. A finalizer
  counts as one of the 200 nested calls of [`vm.md`](vm.md#metamethods), so one that a safe point
  meets at that limit gives the warning `error in __gc (C stack overflow)`. An error stops it,
  releases what its frames held, and becomes a warning; the script goes on.
- **No collection inside a finalizer.** While a finalizer runs, the schedule runs no collection and
  `Heap::collect` returns `false` without running one, as PUC-Rio Lua 5.5.1 runs no collector step
  and makes `collectgarbage` return `fail` there (M2.17).
- **Weak values first.** Before a finalizer runs, its object, the other objects waiting in the queue
  behind it, and every object that only those reach leave every table of weak values, as §2.5.4 of
  the manual says; they leave tables of weak keys only when they are freed (ADR-0049: §2.5.4 for
  every finalized object). The VM finds what only they reach by the same trial deletion a collection
  makes, with the queue's reference to each taken away, and the queue remembers which of its objects
  have left, so a batch of finalizers takes one look. Holding the queue forgets which have left, so
  the held finalizers take a look of their own when they run. A state with no table of weak values
  skips the look. The finalizers that run when the state is dropped take nothing out, as `lua_close`
  takes nothing out.

### Recursion without a loop

A local function that refers to itself, as in

```lua
local function fact(n)
  if n <= 1 then return 1 end
  return n * fact(n - 1)
end
```

would hold a counted reference to itself through its upvalue, a loop the collector would have to
find. The same holds for a function-wide local assigned a function once, such as
`function fact(n) ... end` at a chunk's top level, which is a local of the chunk (ADR-0025: locals
by default; ADR-0026). The compiler sees that `fact` is assigned only once, by its own
definition, so every use of `fact` inside the body is the function that is running. It compiles
those uses to "the running function" and creates no upvalue, so no loop forms and the closure is
freed by counting alone. A closure nested inside the body that uses `fact` gets the running function
from the function around it, so it refers to `fact` without `fact` referring to itself. A local
function that is assigned anywhere else keeps an ordinary upvalue, and so does a function-wide
local whose definition may run again in the same call, in a loop or after a label, because each run
assigns the one variable again (ADR-0044: the rules for declarations and self-recursion that name
resolution settled).

## The loop collector

Values that refer to each other in a loop keep each other's counts above zero after the program
drops its last reference to the loop. Common sources are `Class.__index = Class` without Lunaferra's
class syntax, trees whose children point to their parents, doubly linked lists, a coroutine whose
function refers to the coroutine, and local functions that call each other. The loop collector
frees them by trial deletion, the synchronous algorithm of Bacon and Rajan's "Concurrent Cycle
Collection in Reference Counted Systems" (2001).

### Candidates

A loop becomes unreachable at the moment some reference into it is dropped and its target's count
stays above zero. So whenever a decrement leaves a count above zero, on an object of a kind that
can be in a loop, the VM records that object as a candidate, once, in the order the decrements
happen. A candidate whose count later reaches zero is freed by counting as usual, and the collector
skips its stale entry.

### Trial deletion

A collection works on the candidates and every object they reach, in three phases. It keeps trial
counts in a table of its own, so the real counts never change during a collection.

1. **Subtract:** starting from each candidate, in the order recorded, the collector visits every
   object it reaches. Each visit sets the object's trial count to its real count, minus one for each
   reference to it from another visited object. Strings and prototypes are never visited, because
   they can't be in a loop.
2. **Restore:** an object whose trial count is still above zero is referenced from outside the
   visited group: a register, the registry, the host, or a value that wasn't visited. It survives,
   and so does everything it reaches.
3. **Free:** every visited object that didn't survive is reachable only through loops.
   - Objects marked for finalization, and everything they reach, are kept and queued for their
     finalizers, following the rules of §2.5.4 for objects being finalized in weak tables.
   - The rest are freed in ascending order of arena and slot.

The collector needs no list of roots, because every place that holds a value holds a count. A value
the host holds through the embedding API keeps its count, so the collector never frees it.

Built in M2.17 as `Heap::collect` in `crates/vm/src/collector.rs`, as described here. The code
settled what the design left open:

- **Which objects.** Tables, lists, tuples, sets, Lua functions, native functions, the cells of
  captured locals, and threads can be in a loop, as `lunaferra_vm::Collectable` names them; a
  native function refers to the values it holds, since M3.3 (ADR-0060: native functions hold
  values), and can be an ephemeron key. A list or a tuple refers to its values, and a set
  to its members, and a tuple, which never changes, is in a loop only through a list or a table
  that holds it. Strings and prototypes are never visited. Threads joined in M2.12: a thread refers
  to its stack's values, its comparisons' values, and its error, while it waits, and a cell open on
  a coroutine's local refers to the coroutine, so a coroutine whose function refers to the
  coroutine is freed by a collection (ADR-0053). The running thread's parts are the state's own,
  so its object refers to nothing, and its values live on through their counts. Userdata joined in
  M3.26: a userdata refers to its metatable and its user values, but never to a handle inside the
  host's Rust value, which the collector can't see, so a host keeps the Lua values its Rust value
  needs in user values.
- **The list of candidates.** A decrement that leaves an object's count above 0 records it, unless
  its `collector` field says it is already in the list, or its count stays at `u32::MAX`. A full
  list first drops the entries whose objects were freed, and grows by the memory spec's rule only
  when more than half of it is left. A collection takes the whole list and frees its memory. A
  weak table's store, which counts a weak part and gives the count back at once to check its handle,
  records nothing. A list that can't grow, at the memory limit or when the system refuses the
  allocation, records nothing, and the decrement still goes through: a decrement runs while counts
  and references are apart, so it can't fail or run a collection. The next collection then takes
  every live object that can be in a loop as a candidate, in the order of the table of arenas and
  then by slot, so it misses no loop (M3.2).
- **The table of trial counts.** Each visited object gets an entry: its count, less one for each
  reference from a visited object, and its state. Its `collector` field names the entry while the
  collection runs, so finding an object's entry takes no search, and a collection's working lists
  live only while it runs, so they aren't counted. The collector follows references with lists of
  its own, never recursion, so a loop of any length takes the same stack.
- **Ephemerons.** An ephemeron entry's reference to its value counts once, when the first of its
  table and its key is visited, and the value survives through the entry only once its table and
  its key both do.
- **Freeing.** The garbage is freed in the order of the memory spec's table of arenas, tables, lists
  and tuples, sets, Lua functions, native functions, cells, userdata, then threads, and by slot
  within each. Then the references it held to objects that live on are released without recording
  them as candidates, because something outside reaches each of them; the strings and prototypes it
  held are freed by counting.
- **Finalizers.** The tables and userdata marked for finalization among the garbage, and every
  garbage object they reach, through ephemeron entries too, are kept; the marked ones lose their
  marks and go to the queue of pending finalizers, each with a counted reference, in the reverse of
  the order they were marked. Once their finalizers have run, the next collection frees the loop,
  without a finalizer unless `setmetatable` marked a table or a userdata again.

### Schedule

The collector runs only at safe points, and only in these cases:

- **By allocation count:** when the bytes the state has allocated since the last collection pass
  `pause` percent of the bytes in use right after it. `pause` is 100 by default, so the collector
  runs once the program has allocated as much again as it held. The host sets it in
  `lunaferra::Options`, and a script with `collectgarbage("param", "pause", n)`.
- **On request:** when a script calls `collectgarbage()` or `collectgarbage("step")`, or the host
  calls `Lua::collect`.
- **Before a memory error:** when an allocation would fail or pass the host's limit, the VM runs
  one collection first, inside the allocation, and tries the allocation once more. Every value the
  running instruction holds is counted, so none is freed; the finalizers this collection queues
  wait for the next safe point. No collection runs while a finalizer does, so an allocation in a
  finalizer that the limit refuses fails at once.

`collectgarbage("stop")` turns off the runs by allocation count, and `collectgarbage("restart")`
turns them back on. A collection with no candidates frees nothing.

Built in M2.17 for the first two cases, and in M3.2 for the run before a memory error: each
allocation that can be tried again whole, such as a string, a table, or a store in a table, runs
inside `Heap::with_room`, and an allocation that hands over counted references, such as a closure
taking its cells, makes room for its bytes with `Heap::make_room` before it takes them. The meter
keeps the total of every charge since the heap was made, refunds left out, and the schedule compares
it with the total and the bytes in use when the last collection ended. A new `Vm` starts the
schedule from the bytes it counts once it has made its table of globals, and the interpreter checks
it after each instruction, before it runs the finalizers that wait, so a scheduled collection's
finalizers run at the same safe point. No scheduled collection runs while a finalizer does.
`Heap::set_automatic`, `Heap::set_collector_param` with `CollectorParam::Pause`, and `Vm::collect`
are the operations behind the first two cases, which M2.13's `collectgarbage` and M3.1's
`lunaferra::Options` and `Lua::collect` give scripts and hosts.

### Determinism

Given the same script, the same inputs, the same calls from the host, the same options, and the same
hash seed, on any target, every collection runs after the same instruction, and every value is
freed and finalized in the same order.

- The threshold counts only the bytes the state allocates for Lua values. Machine code from the JIT
  and the compiler's working memory don't count, so a script collects at the same points interpreted
  and compiled.
- Bytes are counted by fixed charges, never by the target or the allocator (see "Memory accounting"
  below), so the schedule, the host's memory limit, and `collectgarbage("count")` agree on every
  target. Only an allocation that the system itself refuses, below the host's limit, can fail at a
  point that differs between machines.
- Candidates are processed in the order they were recorded, collected objects are freed in slot
  order, and slots are reused last in, first out, so no order depends on an address or a hash.
- The string hash seed is random by default, so the order `pairs` visits keys changes between runs,
  as it does in PUC-Rio Lua 5.5. A host that needs runs to repeat exactly fixes the seed with
  `Options::hash_seed`. On `wasm32-unknown-unknown`, where the standard library has no source of
  randomness, the default is the fixed seed 0, so runs there repeat without one (ADR-0067). Tables,
  functions, threads, and userdata used as keys hash by their handles, which slots reused in a fixed
  order make the same in every run (ADR-0020).
- In tests, the VM can record a collection log: each collection's position in the instruction
  count, the counted bytes before and after it, and the handles it freed, in order. Built in M2.17:
  `Heap::record_collections` starts it, `Heap::collections` returns each `lunaferra_vm::Collection`,
  and a collection's text is one line, such as
  `instruction 152: 9400 -> 8200 bytes, freed table 12.0 table 13.0`, where each object is its
  kind, its slot, and its generation. The position is the number of instructions the interpreter
  has run, the one that called `collectgarbage` included. Hosts read the same log through the
  embedding API's `Lua::record_collections` and `Lua::collections` (M2.14; ADR-0055: hosts can read
  the collection log).

## Weak tables

A table with `__mode` holding `"k"`, `"v"`, or `"kv"` keeps its weak keys or values as uncounted
handles. When the object a weak entry names is freed, its generation changes, and the table treats
the entry as absent from then on. As in Lua, strings, numbers, and booleans are never removed from
a weak table, so those entries stay counted.

A table with weak keys and strong values is an ephemeron table. For the loop collector, an entry
whose key is an object keeps its value alive only while both the table and the key are alive, as
§2.5.4 of the manual requires. A value that refers back to its own key therefore doesn't keep the
pair alive, and neither does a table that only the values it holds reach. When a weak key is freed,
its entry is removed and its value released at the next collection, or when the table next resizes,
whichever comes first.

Built in M2.10 as described here, and the collection in M2.17. The code settled what the design
left open:

- **When `__mode` counts.** A table's weak mode is read from its metatable's `__mode` when
  `Heap::set_metatable` gives it the metatable, as an object is marked for finalization then
  (ADR-0048: `__mode` takes effect at `setmetatable`). A later change to the metatable's `__mode`
  takes effect at the table's next `setmetatable`, which is an intended difference from PUC-Rio
  Lua 5.5.1, whose collector reads `__mode` at each collection, so a script that sets `__mode` after
  `setmetatable` keeps a strong table here.
- **Changing the mode.** A `setmetatable` that changes a table's mode first deletes its dead
  entries, then counts the parts that become strong and stops counting those that become weak, so
  an object that only the table held is freed at once.
- **What counts as weak.** Tables, lists, sets, functions, Lua and native, userdata, and threads are
  weak in a weak part, and every later kind of object will be. A tuple isn't: a table finds a tuple
  key by its value, so a node must read its key's hash for as long as it holds it, and a freed
  tuple's is gone. A weak table holds a tuple as it holds a string, counted (ADR-0050). Each
  operation of a weak table checks the handles of its weak parts, so `next`, `#`, a lookup, and the
  count of entries skip a dead entry.
- **Removal.** A dead entry is deleted when the table rehashes, before it counts its keys, so the new
  sizes are those PUC-Rio gives after its collector cleared the entry, and the counted part of the
  entry, a string key or a strong value, is released then.
- **Objects being finalized.** Until M2.17, an object that counting queued for finalization stayed
  in weak tables while its finalizer ran. Since M2.17 it leaves the tables of weak values first,
  whatever queued it, as "Finalizers" above says (ADR-0049).
- **The list of weak tables.** The heap keeps a list of its weak tables, whose entries hold no
  counts: `setmetatable`
  adds a table whose mode becomes weak, making room first so that a refused allocation changes
  nothing, and takes out one whose mode becomes strong. The collector reads it for the ephemeron
  rule, and sweeps every table in it before and after each collection: it deletes their dead
  entries and releases what those held. The sweep after a collection skips a part that names an
  object the collection itself freed, since freeing it already let go of it. A table of weak values
  therefore lets go of a strong key at the collection after its value went; when counting freed the
  value earlier, that collection is the next one, so the key, and what only it reaches, can go one
  collection earlier than on PUC-Rio Lua 5.5.1, which keeps a strong key through the collection that
  clears its value.

## Memory accounting

Every allocation the state makes, from an arena slot to a table's array part, is counted in bytes.
The count is a charge this section sets, never `size_of`, `Vec::capacity`, or what the allocator
returns (ADR-0021), so the same allocations count the same bytes on every target and with every
allocator:

- An object counts its kind's charge, which covers its slot, from its allocation until it is freed.
- A buffer counts its capacity times a charge for each element: 16 bytes, the size of a `Value`, for
  each slot of a table's array part or a thread's stack, and 1 for each byte of a string.
- Lunaferra sizes each buffer by its own growth rules and reserves exactly that capacity with
  `try_reserve_exact`, so a failed allocation returns an error instead of aborting the process.
- The tables that index objects, such as the string intern table and the object-ID side table,
  charge a fixed amount for each entry.

The task that builds each kind of object or buffer, such as hash nodes, call frames, and
instructions, records its charges here. Each charge is no smaller than `size_of` of the type it
stands for, which `Arena::new` checks at compile time for an object's slot, and a test checks for
each buffer's element. The count leaves out the allocator's own overhead and the free slots an
arena keeps for reuse. After the collection that runs before a memory error:

- without a host limit, a failed allocation raises `not enough memory`, which `pcall` can catch, as
  in PUC-Rio Lua;
- with a host limit, an allocation that would still pass it stops the script with a limit error
  that `pcall` can't catch ([`sandbox.md`](sandbox.md)).

### Charges and growth

Built in M2.2: `lunaferra_vm::Meter` holds the count, and these rules hold for every kind of object
and every buffer.

- An object's charge is `Object::CHARGE`, a fixed number of bytes for its kind, the same on every
  target. `Arena::insert` charges it, and the freeing loop refunds it when it takes the object from
  its dying list, so a dying object counts until then.
- Every allocation admits its charge before it allocates, and `Meter::admit` refuses a charge that
  would pass the host's memory limit, so the count never passes the limit, and a refused
  allocation leaves the heap as it was (M3.2).
- `Arena::new` checks at compile time that a kind's charge is no smaller than
  `size_of::<Slot<T>>()`, the slot that holds an object of that kind, on the target being built. A
  kind whose charge is too small doesn't build.
- A full buffer grows to twice its capacity, to at least 4 elements, and to no more than its
  maximum, and reserves exactly that capacity with `try_reserve_exact`. A buffer that a later task
  builds follows this rule unless that task records another here.
- An arena's slots grow by the same rule, up to `u32::MAX` slots, and count nothing beyond the
  charges of the objects in them. An arena that can't grow, because it holds `u32::MAX` slots or
  the system refuses the allocation, returns `Error::OutOfMemory`, whose message is
  `not enough memory`.

Each task that builds a kind of object or a buffer records its charges here:

| What | Charge | Task |
| :- | :- | :- |
| A string | 48 bytes for its object, and 1 for each of its bytes | M2.3 |
| An entry of the string intern table | 32 bytes for each short string the table holds: four thirds of a bucket of 24 bytes, the buckets each entry takes when the table is fullest, at 3/4 | M2.3 |
| A table | 104 bytes for its object, 88 until M2.10 gave it its metatable; 16 for each slot of its array part, and 40 for each node of its hash part: two values and a link | M2.4, M2.10 |
| A list or a tuple | 56 bytes for its object, and 16 for each slot of its buffer's capacity: a list's grows by the rule above, and a tuple's holds exactly its values | M2.18 |
| A set | What a table with its members as keys counts: 104 bytes for its object, and its parts' slots and nodes | M2.18 |
| The list of levels of the comparisons of collections in progress | 56 bytes for each entry of its capacity: the goal, the two values, the position, and the frame | M2.18 |
| The list of comparisons that wait for a metamethod | 32 bytes for each entry of its capacity: the frame, the instruction, the first level, and the result | M2.18 |
| A prototype | 256 bytes for its object, 232 until M3.11 gave its debug information the first and last lines of its function and the name of its running closure; 4 for each word of code, 16 for each constant, 8 for each child, and 2 for each upvalue description; and for its debug information, 1 for each byte of the chunk's name, 4 for each line, 8 for each span, 32 and the bytes of its name for each local, 16 and its bytes for each upvalue's name, and 1 for each byte of its running closure's name | M2.8, M3.11 |
| A closure | 48 bytes for its object, and 8 for each of its cells | M2.8 |
| A native function | 24 bytes for its object, and 16 for each of the values it holds, a number fixed when it is made; a Rust function's closure, which the object holds through an `Rc`, and what the closure captures aren't counted | M2.8, M3.1, M3.3 |
| An upvalue cell | 40 bytes for its object; an open cell names its thread and a slot of 32 bits since M2.12, in the same slot | M2.8, M2.12 |
| The register stack | 16 bytes for each slot of its capacity, which grows by the rule above, or to the slots a call needs when that is more, up to 1,000,000 slots, and 200 more while the error of an overflow is handled | M2.8, M2.11 |
| The list of frames that wait for a call to return | 64 bytes for each frame of its capacity | M2.8 |
| The list of open upvalue cells | 16 bytes for each entry of its capacity: a slot and a handle | M2.8 |
| The list of objects marked for finalization | 16 bytes for each entry of its capacity: a value | M2.10 |
| The queue of pending finalizers | 16 bytes for each entry of its capacity: a value | M2.10 |
| The list of open `<close>` variables | 8 bytes for each entry of its capacity: a slot | M2.10 |
| The list of native functions' calls in progress | 24 bytes for each entry of its capacity: the native function's slot and handle, how its call returns, and the `__call` metamethods its call went through (ADR-0072) | M3.11 |
| The list of protected calls in progress | 48 bytes for each entry of its capacity: the slots of the native function and its callee, how the native's call returns, the frames below, and the counts of nested calls and of calls that can't yield (ADR-0051, ADR-0053) | M2.11, M2.12 |
| A userdata | 64 bytes for its object, and 16 for each of its user values, a number fixed when it is made; the host's Rust value, which the object holds through an `Rc`, isn't counted, as a native function's closure isn't | M3.26 |
| A thread | 392 bytes for its object, 304 until M3.11 gave it its list of native functions' calls in progress and its hook; its register stack and its lists of frames, open cells, `<close>` variables, protected calls, native functions' calls, levels, and waiting comparisons count by their capacities at the charges of the state's own, which a new thread's stack starts at 4 slots of (ADR-0053) | M2.12, M3.11 |
| The name of each metamethod event the heap looks up, such as `__index` | A string's charges, from the first lookup of the event until the heap is dropped | M2.10 |
| The list of candidates for the loop collector | 16 bytes for each entry of its capacity, a value's charge for an object's kind and handle, until a collection frees the list (ADR-0049) | M2.17 |
| The list of weak tables | 8 bytes for each entry of its capacity: a handle (ADR-0049) | M2.17 |
| An entry of the table of object IDs | 32 bytes for each object that has an ID, and since M3.11 for each upvalue of a native function that `debug.upvalueid` gave an ID: its kind and handle, its ID, and the hash table's room around them (ADR-0054) | M2.13, M3.11 |
| The registry | A table's charges, from the first time something asks for it until the state is dropped (ADR-0054) | M2.13 |

The intern table's buckets grow by the rule above, before an entry would fill more than 3/4 of
them, and never shrink. Like an arena's free slots, its empty buckets count nothing beyond the
entries' charges.

A prototype's parts count by their lengths, as the compiler made them: a prototype never grows, so
the same chunk counts the same bytes on every target. The register stack and the lists of frames,
open cells, levels, waiting comparisons, and protected calls keep their capacity once they have
grown, so a state's bytes show the deepest its calls and comparisons went.

A table's parts don't follow the rule above: they take the sizes PUC-Rio Lua 5.5.1 gives them, so
that `#` gives PUC-Rio's border ([`vm.md`](vm.md#sizes)). A constructor asks for the slots and the
nodes it needs, and a rehash sizes both parts again, each reserved exactly. A hash part has a power
of two of nodes, and every node counts, free or not.

## `collectgarbage`

| Option | Lunaferra's behavior |
| :- | :- |
| `"collect"` (the default) | Runs pending finalizers, a full loop collection, and the finalizers it queued; returns `0` |
| `"count"` | Returns the bytes in use divided by 1,024, as a float |
| `"step"` | Runs a full loop collection and its finalizers, and returns `true` |
| `"isrunning"` | Returns `false` after `"stop"`, and `true` otherwise |
| `"stop"` and `"restart"` | Turn the collections by allocation count off and on |
| `"incremental"` and `"generational"` | Return the previous mode's name, `"incremental"` at first, and store the new one; the collector has one mode |
| `"param"` | `"pause"` sets the threshold above; the other parameters are stored and returned, with no effect |

A script that calls `collectgarbage()` and then checks what was freed sees what it sees on PUC-Rio.
A script that observes freeing without calling it can differ, because counting frees values earlier
than PUC-Rio's collector does, and so can a script whose weak table of values held a strong key
whose value counting freed (see "Weak tables" above).

Built in M2.17 as operations on the heap, which M2.13's `collectgarbage` calls with its argument
checks: `Heap::collect`, `Heap::bytes`, `Heap::set_automatic` and `Heap::is_automatic`,
`Heap::set_collector_mode`, and `Heap::collector_param` and `Heap::set_collector_param`. Inside a
finalizer, `Heap::collect` runs nothing and returns `false`, and `Heap::is_finalizing` says so,
so that `collectgarbage` returns `fail` there for every option, and -1 for `"param"`, as PUC-Rio
Lua 5.5.1's does; M2.13 built it so. A heap starts in the `"incremental"` mode, as PUC-Rio's
library does; the standalone `lua` switches to `"generational"` when it starts. The parameters
start at PUC-Rio Lua 5.5.1's values, 20 for `"minormul"`, 50 for `"majorminor"`, 70 for
`"minormajor"`, and 200 for `"stepmul"`, apart from `"pause"`, which is 100, and `"stepsize"`,
which is 20,800, 200 tables of Lunaferra's charge, where PUC-Rio's is 200 of its own `Table`, whose
size depends on the target. Each is stored as given, where PUC-Rio rounds it to a byte of its own
floating-point encoding.

## Dropping a state

Dropping a state runs every pending finalizer, then the finalizers of every object still marked,
in the reverse of the order they were marked, as `lua_close` does. It then drops the arenas, which
frees every value left.

Built in M2.10 as `Drop` for `lunaferra_vm::Vm`: a marked object that something still holds is
queued with a counted reference of its own, and no `setmetatable` marks an object from then on, as
PUC-Rio's `GCSTPCLS` stops it. A finalizer's warning still reaches the state's warning sink. A
`Heap` dropped alone runs no finalizer, because only the interpreter calls Lua code. Since M3.2,
the finalizers run as one call from the host under the state's limits (ADR-0059): the held ones
first, then the waiting ones, then those of the marked objects, against one instruction budget.
When a limit stops them, its error becomes the warning `error in __gc (` and its message and `)`,
and the rest don't run; the arenas still free every object.

## Invariants

1. Once a state is dropped, every byte it allocated is freed.
2. An object outside any loop is freed, or its finalizer queued, as soon as its count reaches zero.
3. After `collectgarbage()`, no object remains that only loops keep alive, apart from those kept for
   their finalizers.
4. The loop collector never frees an object that a register, the registry, or the host can still
   reach.
5. No operation reads an object through a stale handle; a stale handle returns an internal error.
6. Freeing and collecting use a bounded amount of stack, whatever the structure's depth.
7. A state's counted bytes never pass its host's memory limit.
8. Two runs with the same script, inputs, host calls, options, and hash seed give the same
   collection log, interpreted and with the JIT forced on.
9. A finalizer runs at most once each time its object is marked, and the finalizers of one
   collection run in the reverse of the order their objects were marked.
10. A self-recursive local function makes no loop.
11. `lunaferra-vm` contains no `unsafe` code.
12. No two objects in a state ever get the same ID, and no ID is reused after its object is
    freed.
13. The counted bytes depend only on the allocations Lunaferra makes, so the same run gives the same
    collection log, counted bytes included, on every target.
14. Each charge is no smaller than `size_of` of the type it stands for.
15. The finalizers one collection queues run only in the call that ran it, or at the start of a
    later collection.

## Tests

- Invariant 1: `crates/vm/tests/heap.rs` drops an arena that holds live objects, a dying one, and a
  loop, and checks that every object in it was dropped; safe Rust then frees the arena's own
  memory. A test allocator that counted the bytes themselves would need `unsafe`, which
  `lunaferra-vm` forbids (invariant 11), so no test measures them.
- Invariants 2 and 10: `crates/vm/tests/heap.rs` checks counts, frees, and counted bytes against a
  model of reference counting, over generated sequences of insertions, copies, and releases. Tests
  also read the heap's object count before and after creating and dropping values, including
  100,000 recursive local functions.
- Invariant 3: tests build loops of each kind in the arena table, drop them, call
  `collectgarbage()`, and expect the heap back at its size before; `tests/conformance/gc.lua` does
  the same through weak tables, with output recorded from PUC-Rio. Built in M2.17:
  `crates/vm/tests/collector.rs` frees 100,000 tables that each refer to themselves with one
  collection and finds the heap at its size before, and frees loops of tables, Lua functions,
  native functions, open and closed cells, and ephemerons. Since M2.18,
  `crates/vm/tests/collections.rs` frees a list that holds itself with one collection, and loops
  through tuples and sets, checks the collection log's names for each kind, and checks that a weak
  table lets go of lists and sets but keeps tuples. Since M3.26, `crates/vm/tests/userdata.rs`
  frees loops through a userdata's user values and its metatable, and
  `crates/lunaferra/tests/userdata.rs` frees one that the host dropped with `Lua::collect`.
- Invariant 4: a property test builds random graphs of tables, holds random parts from registers,
  the registry, and the host, collects, and checks that exactly the unreachable objects are gone.
  Built in M2.17 in `crates/vm/tests/collector.rs`, with tables of every weak mode: one collection
  frees every table the roots never reached, and once more collections change nothing, the live
  tables are exactly those that the roots reach in the heap as it is then, which a walk with `next`
  finds without a reference to a freed table. A host-held table stands in for the registry, which
  hosts reach through `Lua::registry` since M3.1.
- Invariant 5: `crates/vm/tests/heap.rs` frees an object, reuses its slot, and reads, changes,
  counts, and releases through the old handle, expecting the internal error each time. A unit test
  in `crates/vm/src/arena.rs` retires a slot at the last generation.
- Invariant 6: `crates/vm/tests/heap.rs` releases a chain of 10,000,000 objects, and drops an arena
  that holds one, each on a thread with 256 KiB of stack, which freeing would overflow if it
  recursed. M2.17 added `crates/vm/tests/collector.rs`'s collection of a loop of 1,000,000 tables
  on the same stack, which a recursion a few thousand levels deep would overflow; a loop of
  10,000,000 tables would take about 3 GB of memory while it is built, where each link of the chain
  above is an object of 32 bytes, a sixth of a table with its array part.
- Invariant 7: hostile-input tests allocate past limits of 0 bytes, 1 byte, and 1 MB, with and
  without garbage loops the emergency collection can free. Built in M3.2:
  `crates/lunaferra/tests/hostile_sandbox.rs` runs scripts that allocate each kind of object
  without end under every limit from the bytes the state holds to 1,023 bytes more, finds the least
  limit a script runs within and checks that one byte less stops it, and runs 10,000 garbage loops
  within a limit of 64 KiB more than the state holds, which keeping them passes.
  `crates/vm/tests/coroutines.rs` does the same for threads, and `crates/vm/tests/collector.rs`
  checks that a candidate the full list has no room for is still freed.
- Invariant 8: the conformance runner records the collection log of each script twice with a fixed
  seed, and once with the JIT forced on, and compares them; the `differential` fuzz target does the
  same on generated programs (M5.8). Built in M2.14 without the JIT's run, which M5 adds:
  `crates/lunaferra/tests/conformance.rs` runs every script twice with seed 0 and compares the two
  logs, which it reads through `Lua::collections` (ADR-0055).
- Invariant 9: `tests/extensions/gc/` covers resurrection, re-marking, errors in finalizers, the
  order within a collection, and the order at state drop. Built in M2.10:
  `tests/extensions/gc/finalizers.lua` covers each of them but the order within a collection, which
  M2.17 added in `tests/extensions/gc/order.lua`, with §2.5.4 for objects that counting queues in
  `tests/extensions/gc/resurrected.lua`, and `crates/vm/tests/metamethods.rs` checks finalizers of
  each kind, their errors
  and warnings, a table marked twice, the list of marks that drops what it no longer needs, and the
  order at state drop. `tests/extensions/gc/weak.lua` and `crates/vm/tests/metatables.rs` check
  weak tables of each mode, a mode set after `setmetatable`, and the removal of dead entries. Since
  M3.26, `crates/vm/tests/userdata.rs` and `crates/lunaferra/tests/userdata.rs` check that a
  userdata's finalizer runs once, whether counting or a collection finds it, or the state is
  dropped, and `crates/vm/tests/userdata.rs` that a weak table lets go of a userdata.
- Invariant 11: the workspace lint `unsafe_code = "forbid"` applies to `lunaferra-vm`.
- Invariant 12: a property test creates, names, and frees objects in generated orders, and
  checks that every ID it saw is distinct.
- Invariant 13: `crates/vm/tests/heap.rs` checks that a fixed sequence of insertions and frees
  counts exactly the bytes its charges add up to. The conformance runner compares each script's
  collection log with the log stored for it in `tests/conformance/logs/`, on every target in
  [`../03-platforms.md`](../03-platforms.md) once M3.18 runs the tests there; M2.14 built the
  comparison, which runs on x86-64 Linux (ADR-0049, ADR-0055).
- Invariant 14: `Arena::new` checks each object's charge against its slot at compile time, and the
  `compile_fail` example in its docs shows a charge that is too small failing to build. A unit test
  in `lunaferra-vm` compares each buffer element's charge with `size_of` of its type, and one in
  `crates/vm/src/userdata.rs` a user value's.
- Invariant 15: `crates/lunaferra/tests/hostile_sandbox.rs` stops a collection at its instruction
  limit partway through its finalizers, and checks where the rest run
  ([`sandbox.md`](sandbox.md#tests)). Built in M3.2, with a dropped state whose finalizers a limit
  stops, and finalizers that count against the call they run in.
