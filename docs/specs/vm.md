# Subsystem: `lunaferra-vm`

`lunaferra-vm` runs bytecode. It owns the heap of reference-counted values and the deterministic
loop collector ([`memory.md`](memory.md)), the tables, the interpreter loop, metamethods, error
handling, coroutines, the limits of [`sandbox.md`](sandbox.md), and the hooks the debugger uses.
Where the language keeps Lua 5.5's behavior, it matches PUC-Rio Lua 5.5.1's results and error
messages, and it contains no `unsafe` code (ADR-0011: the heap is safe Rust with generational
handles). It doesn't depend on the JIT: it defines a trait that a compiled tier implements, and the
`lunaferra` crate plugs the JIT in. It lands in M2.2–M2.12.

## Why an interpreter in safe Rust

The interpreter is the reference for every JIT tier, and the tier that runs everything the JIT
doesn't compile. Writing it in safe Rust means a bug in it can produce a wrong result or an
internal error, but can't corrupt memory. The cost is bounds and generation checks that a C
interpreter wouldn't make. The interpreter keeps them cheap by checking a frame's register range
once on entry.

## Strings

Strings are immutable byte strings. Strings of 40 bytes or fewer are interned: the state keeps one
copy of each, in a table keyed by content, so comparing two short strings compares their handles.
Longer strings are compared by content, and their hash is computed on first use. The hash is
seeded per state: from the standard library's `RandomState` by default, so a script can't choose
keys that collide, or from `Options::hash_seed` when a host needs runs to repeat exactly
([`lunaferra.md`](lunaferra.md)).

The hash is SipHash-1-3, a keyed hash whose output no one can predict without its key, written in
`lunaferra-vm` (ADR-0043: strings hash with SipHash-1-3 of Lunaferra's own). A state's 64-bit seed
expands into SipHash's 128-bit key as the first two outputs of SplitMix64 started from the seed, so
the same seed gives the same hashes on every target and with every Rust release, and so the same
`pairs` order (ADR-0020: reference keys hashed by handle, and probe steps bounded).

Built in M2.3 as `lunaferra_vm::Heap`, which holds a state's strings and its seed, and
`lunaferra_vm::Value`, which holds a number, a boolean, `nil`, or a string's handle until later
tasks add the other kinds of object:

- `Heap::create_string` returns the live short string with the same bytes, with one more
  reference, or makes a new string. `Heap::new` takes its seed from `RandomState`, and
  `Heap::with_seed` takes the caller's.
- The intern table is a hash set of the live short strings, with open addressing (each entry sits
  in the table's own array of buckets, not in a list per bucket): an entry goes in the first empty
  bucket at or after the one its hash's low bits pick, and the table doubles before an entry would
  fill more than 3/4 of its buckets. A removal moves back the entries after it that a lookup would
  otherwise miss, so it leaves no marker behind.
- A short string leaves the intern table when its last reference is dropped, before its arena frees
  it, so the table holds only live strings, and making a string with the same bytes then makes a
  new one.
- `Heap::strings_equal` compares two short strings by handle and two long ones by their bytes, and
  `Heap::string_hash` hashes a long string the first time it is asked, and keeps the hash.

Each bucket that a lookup, an insertion, or a removal in the intern table examines after its first
counts one work unit against the instruction limit, as a table's probe steps do (ADR-0020,
ADR-0043: the intern table's probes count as work units). `Heap::work_units` reports the count.

`s = s + t` and `s += t` on a local append to `s` in place when its count shows that nothing else
holds it and it is longer than 40 bytes, so it isn't interned (ADR-0032: strings and lists grow in
place when only one place holds them). The result is the value a copy would give, the append drops
the cached hash, and lists follow the same rule (M4.9).

## Tables

A table has an array part for keys 0 to n − 1 and a hash part for the rest (ADR-0023: a language
of its own, with Python's operators and 0-based indexes). The hash part keeps each entry in its own
array of nodes, laid out as PUC-Rio's is ("Keys and nodes" below). Float keys with integer values,
such as `2.0`, are stored as integers, and `nil` and NaN keys raise PUC-Rio's errors.

- A table, a function, a thread, or a userdata used as a key is hashed from its handle, its slot
  and generation, mixed with the seed, never from an address. Under a fixed seed, `next` then
  visits every kind of key in the same order in every run (ADR-0020).
- No set of keys makes one table operation run long, even under a seed a script knows (ADR-0020):
  each probe step past the first, in a lookup, an insertion, or `next`, counts as one work unit
  against the instruction limit of [`sandbox.md`](sandbox.md#limits). The owner chose counting
  over a cap on 2026-11-24. A cap would also bound a host that sets no limit, but it needs a
  fallback structure for keys that share a full hash, and more code in every table operation.

- `#t` returns a border: an n where `t[n - 1]` isn't `nil` and `t[n]` is, or 0 when `t[0]` is
  `nil`. When a table has several borders, Lunaferra returns the one PUC-Rio Lua 5.5.1's algorithm
  returns for the same table with every integer key one higher, so `#{1, nil, 3}` gives what
  PUC-Rio gives for its own `{1, nil, 3}`.
- `next` visits the array part in order, then the hash part, and continues correctly while the
  loop assigns `nil` to visited fields, as §6.1 of the manual allows.
- Each table keeps a count of its entries, so a truth test knows in one step whether a table is
  empty (ADR-0025: Python's truth).

Built in M2.4 as `Heap::create_table`, which a constructor's `NEWTABLE` calls with the room it
asks for, and `Heap::table_get`, `Heap::table_set`, `Heap::table_length`, `Heap::table_next`, and
`Heap::table_entries`, which work without metamethods, as `rawget`, `rawset`, `rawlen`, and `next`
do. `Value::Table` holds a table's handle.

### Why a table follows PUC-Rio's layout

When a table has holes, which border `#t` gives depends on how big its array part is and on where
`#` last stopped, and both change as the table grows. A table can give PUC-Rio's border only if it
has the twin's array part at every step, so it must rehash at the same insertions and choose the
same sizes. On 2026-11-30 the owner chose to port the layout of PUC-Rio Lua 5.5.1's `ltable.c`
rather than use linear probing, as the intern table does, with PUC-Rio's sizes. Linear probing
would match PUC-Rio's sizes only while no key is deleted, and its lookups slow down as the part
fills, which a table must do before it grows. The port costs more code, which tests check against
PUC-Rio's results.

The rules below work in *Lua indices*: an integer key plus one, the key the same entry has in the
twin's table. The array part holds the Lua indices 1 to its length.

### Keys and nodes

- The hash part is a power of two of nodes, or none. A key goes in its *main position*, the node
  its hash picks. Keys that share a main position form a chain through the nodes, linked by index,
  so each entry sits in the table's own array of nodes. A new key whose main position holds a key
  of another chain takes the node, and that key moves to a free node (Brent's variation). Free
  nodes are found by a search from the end down, which never goes back up until a rehash.
- An integer key's main position is PUC-Rio's for its Lua index: the index modulo the number of
  nodes minus one, made odd. A float's is PUC-Rio's `l_hashfloat` of it, and a boolean's is 0 or 1.
  A table of numbers and booleans therefore fills the same nodes as its twin's. A string's main
  position is the low bits of its hash, and a table's the low bits of SipHash-1-3, under the
  heap's key, of its handle: its slot's index and then its generation, each as four
  little-endian bytes.
- Keys compare as Lua's raw equality does: short strings and tables by handle, long strings by
  their bytes, numbers by value. A float with an integer value is stored as the integer, and so
  is read as the integer by `table_get`. `table_next` doesn't convert a float, so
  `next(t, 1.0)` raises `invalid key to 'next'`, as in PUC-Rio.
- Setting a `nil` or NaN key raises `table index is nil` or `table index is NaN`, whatever the
  value; reading one gives `nil`.
- A table holds a counted reference to each value, and to the key of each entry. Setting a value
  to `nil` deletes the entry and drops both references, but the node keeps the key's handle, so
  that `next` can go on from it. A deleted key then matches only the same value, as PUC-Rio's dead
  keys do; setting it again takes the node and its reference back. An insertion whose main
  position is a deleted entry's node takes the node over.

### Sizes

- `create_table(array, hash)` gives an array part of exactly `array` slots and a hash part of the
  power of two of nodes at or above `hash`, as `luaH_resize` does for a constructor. An array part
  of more than 2^31 slots, or a hash part of more than 2^30 nodes, raises `table overflow`. These
  are PUC-Rio's limits on a 64-bit target, and Lunaferra keeps them on every target, so that the
  same keys go to the array part everywhere.
- A new key that finds no free node rehashes the table, as `rehash` does. The array part becomes
  the largest power of two in which at least a third of the slots would hold a value, and the hash
  part holds every other key, with a quarter more room when it held a deleted entry. A table with
  no hash part counts as holding a deleted entry, as PUC-Rio's shared empty node does. The new
  parts take the entries of the old array part's slots past the new end first, then the old
  nodes' entries, node by node.
- After a resize, `#` starts from half the array part's length.

### Borders

`#t` follows `luaH_getn`. When the array part has slots, `#` looks first at the slot of its *hint*,
where it stopped last time, and at up to four slots on the side where the border must be, then
searches by halves. When the array part has no slots, or its last slot holds a value, and the hash
part has a value for the next Lua index, `#` searches the hash part. It jumps ahead by a random
amount from 1 to the array part's length rounded up to a power of two, then doubles, adding a
random bit each time, until it finds an index with no value, and searches by halves between the
two. PUC-Rio takes those random bits from its state's seed, so that a script can't fill just the
indices the search will probe. Lunaferra takes them from the third output of SplitMix64 started
from the heap's seed, after the two that make the key, so a script that learns them learns nothing
of the key. A table with several borders in its hash part can
therefore give different lengths under different seeds, as on PUC-Rio, and conformance scripts
avoid such tables.

### Work units

Each probe step past the first counts one work unit, which `Heap::work_units` reports:

- a lookup counts each link it follows along a chain;
- an insertion counts each node the search for a free node examines, and each link it follows to
  the node before a key it moves;
- a rehash counts its insertions;
- `next` counts the probe steps of finding its key, and each slot or node it examines past the
  first;
- `#` counts the probe steps of its lookups in the hash part.

Keys crafted to share a main position build a long chain, so a lookup counts one unit for each
key ahead of its own in the chain. M3.2 enforces the instruction limit on these units.

## Lists, tuples, and sets

Lists, tuples, and sets are values of their own, with an arena each
([`memory.md`](memory.md#objects-and-arenas)), as
[`language.md`](language.md#lists-tuples-and-sets-adr-0025) defines them (ADR-0025: lists, tuples,
and sets beside tables).

- A list is a growable array of values, `nil` included, with its length; a tuple is a fixed array
  that never changes, with its hash computed on first use. Indexing either checks the index
  against the length, so it never reads past the end.
- A set is a hash set over the same seeded hash as tables, with reference values hashed by handle
  (ADR-0020) and tuples by value, and the same probe-step counting against the instruction limit.
- Each type has one metatable per state, which scripts can read with `getmetatable` but not
  replace.
- Joining, repeating, and comparing collections, and the set operators, count one work unit per
  element they visit or produce, as library calls count their work
  ([`sandbox.md`](sandbox.md#limits)).

## The interpreter

The interpreter is a loop that decodes one instruction and runs it, with a `match` on the opcode.
A call pushes a frame with a base register and a return address; a tail call reuses the frame, so
proper tail calls use no stack. Native functions, the ones written in Rust, are called with a view
of their argument registers and return values the same way.

Operators follow [`language.md`](language.md#meanings): integer operations wrap around on overflow,
`//` and `%` round toward minus infinity, `**` of two integers gives an integer when the exponent
isn't negative, `>>` keeps the sign, division by zero raises an error, and nothing converts between
strings and numbers. A truth test follows [`language.md`](language.md#truth-adr-0025): it checks the
value's type, then for a table its count of entries and its metatable's `__bool`. M2.9 records each
operator's edge cases and error messages here. Number-to-string conversion prints floats with enough
digits to read back the same value, as Lua 5.5 does, using PUC-Rio's exact rules, which M2.9 records
here.

The interpreter rewrites an instruction that keeps seeing the same kinds of operands into a form
for them, such as an integer add, and rewrites it back when they change (ADR-0031: instructions
specialized in place). Both forms give the same results and count the same work units, so limits
stop a script at the same point, and specialized opcodes never leave the state: `string.dump`
writes the generic ones (M5.10).

## Metamethods

Every event in §2.4 of the manual is supported: arithmetic, bitwise, `__len`, `__eq`, `__lt`,
`__le`, `__index`, `__newindex`, `__call`, `__close`, `__gc`, `__mode`, `__name`, `__tostring`,
`__metatable`, and `__pairs`, apart from `__concat`, which went with `..`. Three are new:
`__contains`, for `in` (ADR-0024: the details Python's operators and 0-based indexes leave open),
and `__bool`, for truth, and `__format`, for an f-string field with a spec (ADR-0026:
the details of f-strings, locals, collections, and truth). A chain of
`__index` or `__newindex` tables stops at PUC-Rio Lua 5.5.1's limit, with its message, which M2.10
records here. A chain of `__call` stops after 15 objects, as §8.1 of the manual says.

## Errors

A Lua error is a value carried in `Err` back through each frame, never a panic. Each frame on the
way closes its `<close>` variables. `pcall` and `xpcall` catch errors, except the limit errors of
[`sandbox.md`](sandbox.md). Runtime messages for the errors Lunaferra shares with Lua 5.5 match
PUC-Rio Lua 5.5.1's, including the variable description the bytecode allows, as in
`attempt to index a nil value (global 'config')` and `attempt to call a nil value (method 'draw')`.
An error with a `nil` value becomes a string, as Lua 5.5 does.

Beside each message, which stays as it is, an error carries the span of the failing expression
from the debug information and, once it reaches the host, a hint such as "did you mean `print`?"
(ADR-0029: runtime errors with their source line, a caret, and a hint). The VM works out no hint
while the script runs, so `pcall` and its cost don't change (M2.20).

## Coroutines

Each coroutine has its own register stack and frame list in the threads arena. `resume` switches
the interpreter to the coroutine's frames, and `yield` switches back, so a yield needs no native
stack of its own. A native function that calls back into Lua, such as `pcall`, `table.sort`'s
comparator, or a `string.gsub` callback, may let the callback yield only where PUC-Rio allows it.
`pcall` and `xpcall` allow it; the others raise `attempt to yield across a C-call boundary`.

A Rust function can suspend the coroutine that called it, as `coroutine.yield` does, and a
coroutine that the host started with `pause_on_limit` pauses between two instructions when a
call's instruction budget runs out, to go on in the next call (ADR-0037: scripts that wait on the
host). A library call that runs out partway still stops with the limit error, and so does the
memory limit (M3.22).

## Debug hooks

The VM can call a hook on each new line, each call, each return, and every n instructions, as
`debug.sethook` describes. The debugger ([`dap.md`](dap.md)) uses the same hooks, plus line
breakpoints, which the interpreter checks only in functions that have one. A function with a
breakpoint always runs interpreted.

## The compiled tier

```rust
pub trait Tier {
    fn on_hot(&mut self, vm: &mut Vm, proto: ProtoHandle);
    fn run(&mut self, vm: &mut Vm, frame: FrameId) -> Result<Exit, LuaError>;
}
```

The interpreter calls `on_hot` when a function's call or loop counter passes its threshold, and
calls `run` when a function has compiled code. `Exit` says where the interpreter continues.
[`jit.md`](jit.md) implements it.

## Invariants

1. Every conformance script prints its recorded output.
2. No input, script, or bytecode panics the VM.
3. A proper tail call in a loop runs in constant stack: 10,000,000 tail calls use the stack of one.
4. Every runtime error message that Lua 5.5 shares matches what PUC-Rio Lua 5.5.1 gives for the
   conformance script's reference twin.
5. `#t` returns the border PUC-Rio Lua 5.5.1 returns for the table the reference twin builds, whose
   integer keys are each one higher.
6. A script gives the same output, errors, work units, and collection log with specialization on
   and off.
7. An append in place gives the value a copy would, and only when nothing else holds the value.
8. Working out a hint never changes an error's message or what the script sees.
9. Two live short strings with the same bytes are one object, and the intern table holds exactly
   the live short strings.
10. A seed gives the same string hashes on every target, in every run, and with every Rust release.
11. Two heaps with the same seed that make the same objects and the same tables visit each table's
    keys in the same order.
12. Each probe step past the first, in a table's hash part or in the intern table, counts exactly
    one work unit, for keys crafted to collide as for any others.

## Tests

- Invariants 1, 4, and 5: the conformance scripts, which print error messages caught with `pcall`
  and lengths of tables with holes. Until the conformance runner of M2.14,
  `crates/vm/tests/tables.rs` builds the tables of `tests/conformance/length.lua` through the
  heap's API and compares each `#` with the twin's recorded output, under four seeds. Unit tests in
  `crates/vm/src/table.rs` check node layouts, sizes after a rehash, each path of `#`, and the
  float hash against the values PUC-Rio Lua 5.5.1's code gives.
- Invariant 2: the `interpreter` fuzz target runs generated programs under instruction and memory
  limits.
- Invariant 3: `tests/conformance/tail_calls.lua`, and a unit test that measures the frame count.
- Invariant 6: the conformance runner runs every script with specialization on and off and
  compares both outputs and logs (M5.10).
- Invariant 7: a property test builds strings and lists by `+` with and without other holders and
  compares each result with a copy (M4.9).
- Invariant 8: `tests/conformance/errors.lua` prints each caught message, which stays its recorded
  output with hints on (M2.20).
- Invariant 9: `crates/vm/tests/strings.rs` runs generated sequences of creating, copying, and
  releasing strings against a model, and checks that held short strings with the same bytes share
  one handle; unit tests in `crates/vm/src/string.rs` check the intern table's buckets after each
  insertion, removal, and growth, and that a string leaves the table with its last reference.
- Invariant 10: `crates/vm/tests/strings.rs` pins the hashes of five strings under three fixed
  seeds, and checks that two states with the same seed hash generated strings alike; unit tests in
  `crates/vm/src/hash.rs` check the same code run as SipHash-2-4 against the standard library's
  `SipHasher` and the SipHash paper's test vector, and SipHash-1-3 against CPython 3.12's hashes.
- Invariant 11: `crates/vm/tests/tables.rs` builds a table with strings, tables, integers, floats,
  and booleans as keys in two heaps with one seed, and compares the orders `next` gives; another
  seed gives another order. M2.8 adds functions as keys.
- Invariant 12: `crates/vm/tests/tables.rs` and `crates/vm/tests/strings.rs` craft strings whose
  hashes collide under a known seed and check the exact units each store, lookup, and interning
  counts, and those of keys that don't collide; unit tests in `crates/vm/src/table.rs` and
  `crates/vm/src/string.rs` check the units of each kind of probe.
