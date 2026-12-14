# Subsystem: `lunaferra-stdlib`

`lunaferra-stdlib` implements Lua 5.5's standard libraries, §6 of the manual: the base library,
`coroutine`, `package`, `string`, `utf8`, `table`, `math`, `io`, `os`, and `debug`, and the `list`,
`tuple`, and `set` libraries and f-string formatting that Lunaferra adds (ADR-0025: f-strings,
locals by default, lists, tuples, and sets, and Python's truth). Positions count
from 0, ranges stop before their end, and no argument converts between strings and numbers
(ADR-0023: a language of its own, with Python's operators and 0-based indexes). Apart from those
changes, each function returns what PUC-Rio Lua 5.5.1 returns and raises the errors it raises,
word for word, except for the intended differences in [`memory.md`](memory.md) (`collectgarbage`)
and [`sandbox.md`](sandbox.md) (granted libraries, `os.exit`, and file access), `os.clock`'s
standard clock, which counts the wall time since the state was made ([Libraries](#libraries);
ADR-0067), and object IDs where PUC-Rio prints addresses
([Object IDs in output](#object-ids-in-output)). Every function that
can run long counts its work against the instruction limit. M2.13 built the base library, M3.3 to
M3.5 the string library apart from `dump` and `join`, M3.6 the table library, M3.7 the `math` and
`utf8` libraries, M3.8 the `coroutine` library, and M3.15 the `list`, `tuple`, and `set` libraries
and `string.join`, M3.9 the `io` and `os` libraries, `dofile`, and `loadfile`, M3.10 the
`package` library and `require`, M3.11 the `debug` library, and M3.12 `string.dump` and the
reading of precompiled chunks.

## Why port behavior and never code

Scripts depend on exact output: the digits `string.format("%g", x)` prints, the matches a pattern
finds, the order `table.sort` leaves equal elements in. Matching PUC-Rio means reproducing its
behavior, which conformance scripts record. ADR-0002 (no third-party code) means Lunaferra writes
each function itself instead of copying PUC-Rio's C. A task may read PUC-Rio's source to learn what
it does, and its conformance scripts then prove the Rust version does the same.

## Arguments and errors

Every function checks its arguments as PUC-Rio's `luaL_check*` functions do, with the same
messages, such as `bad argument #1 to 'insert' (table expected, got nil)`, except that it converts
nothing:

- A parameter that takes a number rejects a string, and one that takes a string rejects a number,
  so `string.rep("x", "3")`, `string.len(123)`, and `table.concat({1, 2})` raise errors (ADR-0023).
- A parameter that takes an integer rejects a float, even one with an integer value such as `3.0`
  (ADR-0024: the details Python's operators and 0-based indexes leave open).
- `print`, `tostring`, and `string.format`'s `%s` still turn any value into a string, because that
  is what they are for, and `tonumber` still reads a number from a string.

Argument numbers in messages still count from 1, so `#1` is the first argument. A helper module,
`crates/stdlib/src/arguments.rs` since M2.13, gives every library the same checks, so the wording
can't drift between them. Its `argument_error`, public since M3.1, makes the error for one argument
of a native function's call, so the embedding API's Rust functions word their argument errors the
same way. An argument error is an error value: the string of its message, with the
chunk and line of the Lua function that called the library function before it, as PUC-Rio's
`luaL_error` writes them, such as `main.lua:3: bad argument #1 to 'select' (number expected, got
string)`, and with none when a native function or the host called it, as `pcall(select, "x")` does
(ADR-0054: M2.13's choices). The message in the parentheses says what was wrong:

| Argument | Message |
| :- | :- |
| Absent where any value goes | `value expected` |
| Of the wrong type | `string expected, got number`: the type expected, then the type that came, named by the value's metatable's `__name` when that is a string, or `no value` past the last argument |
| A float with an integer value, such as `3.0`, where an integer goes | `integer expected, got float` |
| Any other float where an integer goes | `number has no integer representation`, as in PUC-Rio |
| A string that names no option | `invalid option 'name'` |
| Outside a range the function sets | The function's own, such as `base out of range` for `tonumber` or `index out of range` for `select` |

The function is named as its call names it, as PUC-Rio's `getfuncname` finds it: by the variable
the call reads, so `local s = select s("x")` names `s`; as `for iterator` for a generic `for`'s
iterator; or by a metamethod's event without `__`, such as `index`. A method call, `t:f(...)`,
counts its arguments from the one after `t`, and an error in `t` itself is
`calling 'f' on bad self (message)`. A function that no call names, such as one that `pcall` calls,
is named by its key in a table of the registry's `_LOADED`, after that table's own key and a `.`, as
PUC-Rio's `pushglobalfuncname` finds it, without the `_G.` of the table of globals, or `?` when no
table holds it. Lunaferra doesn't yet count the object that a `__call` metamethod adds before the
arguments, which PUC-Rio's message calls `bad extra argument #1`.

## Positions and ranges

A position counts from 0, and a negative position counts back from the end, with -1 the last. A
range from i to j covers i and stops before j, as Python's slices do, and a range that runs past
either end is cut to fit, as in Lua and Python
([`language.md`](language.md#indexes-and-ranges-adr-0023)).

| Function | What its positions name | Defaults |
| :- | :- | :- |
| `select(i, ...)` | The arguments from i on; a negative i counts back from the last, and one before the first raises `index out of range` | None |
| `ipairs(t)` | `t[0]`, `t[1]`, and so on, read through `__index`, to the first `nil`; it returns its iteration function, `t`, and -1, the position before the first | |
| `string.sub(s, i, j)` | Bytes i to j − 1 | j is `#s` |
| `string.byte(s, i, j)` | Bytes i to j − 1 | i is 0; j is i + 1, or `#s` when i is -1, so that a lone i names one byte at either end |
| `string.find(s, p, init, plain)` | Searches from `init`, and returns the match's start and its end, so `s:sub(start, stop)` is the match; an `init` past `#s` finds nothing | `init` is 0 |
| `string.match` and `string.gmatch` | Search from `init`; a position capture `()` gives a 0-based position | `init` is 0 |
| `string.gsub(s, p, r, n)` | A position capture gives a 0-based position to a replacement function or table, and its decimal text to `%1` to `%9` in a replacement string | |
| `string.unpack(fmt, s, pos)` | Reads from `pos`, and returns the next position after the values; a negative `pos` counts back from the end, one before the start reads from 0, and one past `#s` raises `initial position out of string` | `pos` is 0 |
| `table.insert(t, pos, v)` | Inserts at `pos`, from 0 to `#t` | Without `pos`, appends at `#t` |
| `table.remove(t, pos)` | Removes the element at `pos`, from 0 to `#t`; a `pos` of `#t - 1` isn't checked, so on an empty table it removes `t[-1]` | `pos` is `#t - 1` |
| `table.concat(t, sep, i, j)` and `table.unpack(t, i, j)` | Elements i to j − 1 | i is 0, j is `#t` |
| `table.move(a1, f, e, t, a2)` | Copies `a1[f]` to `a1[e - 1]` into `a2` from `a2[t]` on | `a2` is `a1` |
| `table.pack(...)` | Stores the arguments at 0 to n − 1, and n in the field `n` | |
| `utf8.codepoint(s, i, j)` and `utf8.len(s, i, j)` | Characters that start in bytes i to j − 1; `len`'s `fail` comes with the 0-based position of the first byte that starts no character | i is 0; j is the byte after i for `codepoint`, once a negative i is counted from the end, so `utf8.codepoint(s, -1)` reads the last byte, and `#s` for `len` |
| `utf8.offset(s, n, i)` | Character n, counting from the one that contains byte i: 0 is that character, 1 the next, and -1 the one before (ADR-0064); it returns the position of the character's first byte and the position after its last, so `s:sub(utf8.offset(s, n))` is the character | i is 0 when n ≥ 0, and `#s` otherwise |
| `utf8.codes(s)` | Gives each character's 0-based byte position and its code point; it returns its iteration function, `s`, and -1, the position before the first | |
| `math.random(m, n)` | An integer from m to n − 1; `math.random(n)` is from 0 to n − 1, and `math.random(0)` an integer whose bits are all random (ADR-0024) | |
| `debug.getlocal`, `setlocal`, `getupvalue`, `setupvalue`, `upvalueid`, and `upvaluejoin` | Locals and upvalues from 0; a negative number names a vararg, with -1 the first (ADR-0024) | |

A table function's position is PUC-Rio's position minus 1, so it never counts back from the end:
a negative position names a negative key, as `table.unpack(t, -1, 1)` returns `t[-1]` and `t[0]`
(ADR-0062: the table library's positions are shifted, and only shifted).

Pattern capture numbers, stack levels, line numbers, `file:seek` offsets, and the fields of
`os.date` and `os.time` don't change: `%1` is still the first capture, and a month is still 1 to
12.

## Libraries

| Library | Notes |
| :- | :- |
| Base | `print` writes through the host's output sink, each argument's text as soon as it is made, as PUC-Rio's does, and the sink drops it when the host set none; `warn` joins its arguments into one warning for the host's warning sink, control messages such as `@on` included, which the host decides on; `load` and `loadfile` accept mode `"t"`, and `"b"` only when the host allows precompiled chunks; `collectgarbage` follows [`memory.md`](memory.md#collectgarbage); `_VERSION` is `"Lua 5.5"`; `assert` tests truth as [`language.md`](language.md#truth-adr-0025) defines it; `type` also returns `"list"`, `"tuple"`, and `"set"`; `format` is new; and `list`, `tuple`, and `set` are libraries of their own, below |
| `coroutine` | Every function in §6.2, including `close` and `isyieldable`; `running` gives the main thread as a thread value of its own (ADR-0065: the main thread's object, and `wrap`'s resumes) |
| `package` | `require`, which exists in every state and finds the host's modules first (ADR-0036: modules a host adds for `require`), and, in a package, resolves each name in that package's namespaces (ADR-0038, proposed: packages and modules; [`package.md`](package.md#names-in-require)), `package.loaded`, `package.preload`, `package.path`, `package.searchpath`, and a Lua searcher that reads files through the host's loader; `package.loadlib` returns `nil` and an error message, and `package.cpath` has no searcher (ADR-0017) |
| `string` | Patterns per §6.4.1, `format` with every conversion PUC-Rio supports, `pack`, `packsize`, and `unpack` with every format option, `dump` in Lunaferra's chunk format, and `join` (ADR-0026) |
| `utf8` | Every function, with Lua 5.5's `lax` argument, tested by Python's truth, and the end position from `utf8.offset` |
| `table` | `create`, `concat`, `insert`, `move`, `pack`, `remove`, `sort`, and `unpack`; `sort` uses PUC-Rio's algorithm, so equal elements end up in the same order and `invalid order function for sorting` is raised in the same cases |
| `math` | Every function IEEE 754 doesn't define exactly comes from `lunaferra-math`, with the same bits on every target (ADR-0027: six platforms, the same results everywhere); `math.random` uses xoshiro256**, seeded as PUC-Rio seeds it, so `math.randomseed(42)` gives the same sequence; the generator's first seed, and the seed that `math.randomseed()` takes without an argument, come from `Heap::make_seed`, a keyed hash of the state's seed (ADR-0064: seeds from the state's seed, `utf8.offset` from 0, and a work unit for each byte) |
| `io` | File handles as userdata with `__close` and `__gc`, shown by their IDs; opened only under the file access policy; the standard files go through the host's sinks and input source (ADR-0068) |
| `os` | Time functions always, read through `NativeCall::clock` from the state's clock: the host's, or else the standard library's, whose processor clock for `os.clock` counts the wall time since the state was made, not the processor time its process used, and none on the web without the host's ([`lunaferra.md`](lunaferra.md#the-api); ADR-0067: the host's clock as a `Clock` trait); the rest only when granted; `os.exit` returns an exit error to the host |
| `debug` | Every function in §6.10, working on Lunaferra's frames, locals, and upvalues, with locals, upvalues, and user values counted from 0; `upvalueid` returns an integer ID; hooks run as plain calls (ADR-0072: `debug` on a list of native calls in progress) |
| `list`, `tuple`, and `set` | The methods of [Lists, tuples, and sets](#lists-tuples-and-sets) |

Built in M2.13 as `lunaferra_stdlib::open_base`, which puts the base library in a state, with every
base function but `dofile` and `loadfile`, which M3.9 built into `open_io`, under the file access
policy, as the paragraph on `io` and `os` below says (ADR-0054); M3.4 built `format`, as [Formatted strings](#formatted-strings) says. M2.14 built `set`
in it ahead of M3.15 (ADR-0055: `set` built for the scripts that need it), and M3.15 moved it to
the `set` library, as [Lists, tuples, and sets](#lists-tuples-and-sets) says (ADR-0063: callable
collection libraries). The code settled what the design left open:

- `load` compiles text with the VM's `Vm::load_text`, and reads a precompiled chunk, one that
  starts with the byte 27, with `Vm::load_binary`, as [`bytecode.md`](bytecode.md#chunk-format)
  describes, when its mode allows `b` and the host grants precompiled chunks with
  `Vm::set_binary_chunks` (ADR-0073: precompiled chunks only when the host grants them). Without
  the grant, `load` reads text only, whatever its mode: a precompiled chunk gives
  `attempt to load a binary chunk (mode is 't')`, naming the mode it was given, `bt` by default,
  without its `b`, as M2.13 built it (ADR-0054). A chunk the reader or the verifier refuses gives
  `nil` and `<name>: bad binary format (<why>)`, the name without its first `@` or `=`, or
  `binary string` for a name that starts with the byte 27, as PUC-Rio's `luaU_undump` names it,
  so `load(c)` of a damaged chunk `c` names the chunk `binary string`. A function loaded from a
  chunk gets fresh upvalues, the first the globals or `env`, whatever its name, and the others
  `nil`, as in PUC-Rio. A reader's error, and `reader function must return a string` for a
  piece that isn't a string, a number included, become `load`'s `nil` and message, as in PUC-Rio.
  Since M3.2, `load` stops calling a reader once its pieces pass the state's source length, so a
  reader that never ends gives `nil` and `source of 18 bytes is longer than the limit of 16 bytes`
  under a limit of 16 bytes with pieces of 2, as a string too long does. A limit's error inside
  `load`, such as the memory limit's when reading the source would pass it, passes `load` to the
  host ([`sandbox.md`](sandbox.md#limits)).
- `pairs` calls `__pairs` by a plain call and keeps its first four results, so a coroutine can't
  yield inside `__pairs`, which PUC-Rio Lua 5.5.1 allows: an intended difference. `tostring`,
  `print`, and `ipairs` call `__tostring` and `__index` by plain calls, as PUC-Rio does.
- `pairs` and `ipairs` return the same iteration function on every call, which the registry
  keeps, so `pairs({}) == next`, as in PUC-Rio.
- `tostring` returns what `__tostring` returns when that is a string or a number, as PUC-Rio does,
  and raises `'__tostring' must return a string` for anything else.
- `collectgarbage` returns `fail` for every option inside a finalizer, and -1 for `param`, as
  PUC-Rio Lua 5.5.1's `lua_gc` makes it; a parameter's value above 4,294,967,295 is stored as that.
- Since M3.15, `ipairs` gives every position of a list or a tuple from 0 to `#xs - 1` with its
  element, `nil` included, reading each element as it is when its turn comes, as `for v in xs`
  does, and `pairs` of a list or a tuple without a `__pairs` gives the same as `ipairs`
  (ADR-0063). A set has no positions, so `pairs` gives it `next`, which takes tables only, as for
  any other value. `rawlen` gives a collection's length, and `tostring` writes a collection as
  [Lists, tuples, and sets](#lists-tuples-and-sets) says.

Built in M3.3 as `lunaferra_stdlib::open_string`, which puts the string library in a state with
`string.byte` through `string.upper`, apart from `dump` and `join`. M3.4 added `format` in its
place in PUC-Rio's order, as [Number formatting](#number-formatting) says, M3.5 added `pack`,
`packsize`, and `unpack` after `upper`, as [Packing binary data](#packing-binary-data) says, M3.15
added `join` after them, as [Lists, tuples, and sets](#lists-tuples-and-sets) says, and M3.12
added `dump` last, in a state whose host grants precompiled chunks.
It sets the table `string` in the table of globals and in the registry's `_LOADED`, and gives
strings a metatable whose `__index` is that table, so `s:upper()` calls `string.upper(s)`, as
PUC-Rio's `luaopen_string` does. The metatable has no arithmetic metamethods, because no string
converts to a number (ADR-0023). The code settled what the design left open:

- `string.find` tests `plain` by Python's truth ([`language.md`](language.md#truth-adr-0025)), so
  `0`, `""`, and `{}` search for a pattern, and a `__bool` that returns no boolean raises its error.
  A pattern without a special byte, one of `^$*+?.([%-`, is searched for as plain text, as in
  PUC-Rio.
- `gsub` refuses a number as its replacement, with
  `bad argument #3 to 'gsub' (string/function/table expected, got number)`, and as what a
  replacement function or table returns, with `invalid replacement value (a number)` (ADR-0060:
  native functions hold values, the string functions count their work, the fuzzer runs the string
  library, and `gsub` refuses numbers). `nil` or `false` from either keeps the match, and a
  replacement that changes no match returns the subject itself, as in PUC-Rio.
- The pattern matcher, in `crates/stdlib/src/pattern.rs`, follows PUC-Rio's `lstrlib.c` for every
  item, class, set, and error message, with its limits: 32 captures, and 200 levels of the matcher
  calling itself, which each capture adds, and each item with `?`, `*`, `+`, or `-` whose class
  matches the next byte, past which it raises `pattern too complex`. The classes follow the C
  locale, so `%a` and the others name ASCII bytes only. Where PUC-Rio's C reads the terminator
  after a string, the matcher reads a byte 0, so a `%` at the end of a replacement string raises
  `invalid use of '%' in replacement string`, as it does in PUC-Rio.
- `string.dump(f, strip)` writes a Lua function as a precompiled chunk, with all its debug
  information, or stripped when `strip` is true by Python's truth, as
  [`bytecode.md`](bytecode.md#chunk-format) describes; a stripped function's errors read `?:-1:`,
  and `error` adds no position in it, as in PUC-Rio. It raises
  `bad argument #1 to 'string.dump' (function expected, got no value)` for a value that isn't a
  function, naming `string.dump` as PUC-Rio does, and `unable to dump given function` for a native
  function. The chunk drops the function's type hints, which a state doesn't keep, and its
  upvalues' values, as PUC-Rio's does. It makes room under the memory limit for three times what
  the function's prototypes take, before it copies them and writes the chunk, and counts a work
  unit for each byte of the chunk. A state has `dump` only when its host grants precompiled
  chunks with `Vm::set_binary_chunks`, which `lunaferra`'s `Libraries::BINARY_CHUNKS` sets since
  M3.13 (ADR-0073, ADR-0074).
- `gmatch`'s iteration function is a native function that keeps the subject, the pattern, where
  the next search starts, and where the last match ended in its values (ADR-0060). A `^` at the
  start of its pattern is a byte to match, as in PUC-Rio.
- Each function counts its work in work units, before it starts the work wherever it knows the
  work's size first (ADR-0060): one for each byte that `sub`, `lower`, `upper`, `reverse`, `rep`, and `char` make,
  for each value that `byte` returns, for each byte of a replacement string, which `gsub` copies
  before it searches, and for each byte that `gsub` adds to its result; and the matcher's steps. A
  step is an item tried at a position; a byte tested against a single-character class, which
  costs the length of the class's text in the pattern, so 1 for `x`, 2 for `%a`, and the whole of
  `[...]`; a byte that `%b` reads or a back reference compares; a byte that a plain search
  compares; and a byte of the pattern that `find` reads to see whether it holds a special byte.
  `pack`, `packsize`, and `unpack` count the units that
  [Packing binary data](#packing-binary-data) lists.
  The matcher stops when its steps would pass the work units left, so a backtracking pattern
  stops at the instruction limit. A function that builds a result in a buffer of its own makes
  room for the buffer under the memory limit first, as the heap's own allocations do
  ([`memory.md`](memory.md#schedule)).

Built in M3.6 as `lunaferra_stdlib::open_table`, which puts the table library in a state, with
`concat`, `create`, `insert`, `pack`, `unpack`, `remove`, `move`, and `sort`, in PUC-Rio's order,
in the table `table`, which it sets in the table of globals and in the registry's `_LOADED`, as
PUC-Rio's `luaopen_table` does. Each function is a port of PUC-Rio Lua 5.5.1's `ltablib.c`. The
code settled what the design left open (ADR-0062: shifted positions, pivots from the state's seed,
work units for each element, and lengths that must be integers):

- Each function reads elements through `__index`, writes them through `__newindex`, and takes a
  length through `__len`, as PUC-Rio's `lua_geti`, `lua_seti`, and `luaL_len` do, by plain calls
  through `NativeCall::index`, `set_index`, and `length` ([`vm.md`](vm.md)). A value that isn't a
  table stands in for one when its metatable has the metamethods the function needs, as PUC-Rio's
  `checktab` allows: `__index` to read, `__newindex` to write, and `__len` for the length, which a
  string doesn't need. Anything else raises `table expected`.
- A length must be an integer: a `__len` that returns `2.0` or `"2"`, which PUC-Rio takes, raises
  `object length is not an integer`, as one that returns `2.5` does in PUC-Rio.
- `concat` joins strings only, so a number in the table raises
  `invalid value (number) at index 0 in table for 'concat'`, with the element's 0-based position
  (ADR-0023).
- `create(nseq, nrec)` takes each size from 0 to 2^31 − 1, and raises `out of range` for any other.
  A hash part of more than 2^30 nodes raises `table overflow`, as in PUC-Rio.
- `move` compares its two tables with `==`, through `NativeCall::equal`, which calls `__eq`, only
  when the ranges overlap, as PUC-Rio's `lua_compare` does, to choose whether to copy from the
  first element or from the last.
- `unpack` returns at most 2^31 − 1 values, and no more than the stack has room for, which
  `NativeCall::can_push` tells it, as PUC-Rio's `lua_checkstack` does; past either it raises
  `too many results to unpack`.
- `sort` is PUC-Rio's quicksort: it orders the first, the middle, and the last element of a range,
  partitions the range around the middle one, sorts the smaller part first, and raises
  `invalid order function for sorting` where PUC-Rio's does, so equal elements end in the same
  order. It compares with `<` through `NativeCall::less_than`, which calls `__lt`, or calls its
  order function by a plain call, so the order function can't yield (ADR-0053), and tests the
  function's first result by Python's truth ([`language.md`](language.md#truth-adr-0025)). Once a
  partition leaves its smaller part shorter than a 128th of its larger part, PUC-Rio picks the
  pivot of each range of more than 100 elements that it sorts after that at random, from bits that
  `luaL_makeseed` makes from the current time and a stack address; `sort` takes them from
  `Heap::pivot_bits`, a stream from the state's seed, so a state with the same seed sorts the same
  way on every run, and a script that doesn't know the seed can't make every partition uneven.
- Each function counts a work unit for each element it reads or writes, `concat` one for each byte
  it makes, and `create` one for each slot of its array part and each node of its hash part, which
  holds the next power of two of `nrec`, before it starts the work wherever it knows the work's
  size first. `sort` counts each read and write as it makes it.

Built in M3.7 as `lunaferra_stdlib::open_math`, which puts the math library in a state, with `abs`
through `type` in PUC-Rio's order, then `pi`, `huge`, `maxinteger`, `mininteger`, `random`, and
`randomseed`, in the table `math`, which it sets in the table of globals and in the registry's
`_LOADED`, as PUC-Rio's `luaopen_math` does. Each function is a port of PUC-Rio Lua 5.5.1's
`lmathlib.c`. The code settled what the design left open (ADR-0064):

- `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `exp`, and `log` come from `lunaferra-math`
  ([`math.md`](math.md)). `sqrt`, `floor`, `ceil`, `fmod`, `modf`, `frexp`, `ldexp`, `deg`, and
  `rad` are exact operations of IEEE 754, or a single multiplication, which the module computes
  itself: `ldexp` multiplies by powers of two as musl's `scalbn` does, so a result among the
  subnormal numbers rounds once, and `frexp` gives a zero, an infinity, or a NaN with an exponent of
  0, as glibc's does.
- `abs`, `floor`, `ceil`, `fmod`, `modf`, and `tointeger` keep an integer an integer, and `floor`,
  `ceil`, and `modf` give an integer for a float result that one holds, as PUC-Rio's `pushnumint`
  does, so `math.floor(2.5)` is 2 and `math.floor(1e300)` is the float `1e+300`.
- `fmod` of two integers raises the argument error `zero` for a divisor of 0, and gives 0 for -1,
  so `math.fmod(math.mininteger, -1)` doesn't overflow, as in PUC-Rio.
- `tointeger` returns `fail` for a string, a numeric one included, as for any value that isn't a
  number, where PUC-Rio converts the string.
- `ldexp(x, e)` takes the low 32 bits of `e` as a C `int`, as PUC-Rio's cast does on x86-64 Linux,
  so `math.ldexp(1, 4294967297)` is 2.0.
- `min` and `max` compare with `<` through `NativeCall::less_than`, which calls `__lt` by a plain
  call, so they take strings and values with `__lt` as PUC-Rio's `lua_compare` does, and raise
  what `<` raises, such as `attempt to compare number with table`. They count a work unit for each
  argument after the first; the other functions do a fixed amount of work and count none.
- `random` and `randomseed` share one xoshiro256** generator, which `Generator::seeded` seeds as
  PUC-Rio's `setseed` does: the words n1, 255, n2, and 0, then 16 outputs dropped. `random` draws
  before it checks its arguments, so a call that raises an error still advances the generator, as
  in PUC-Rio, and projects a draw onto a range by keeping the low bits of the least number of the
  form 2^k − 1 that holds the range and drawing again while they fall past it, as PUC-Rio's
  `project` does. So `math.random(m, n)` draws what PUC-Rio's `math.random(m, n - 1)` draws, and
  `math.randomseed(42)` gives PUC-Rio's sequence. A range with no integer raises
  `interval is empty`, and more than two arguments `wrong number of arguments`.
- The generator's first seeds are `Heap::make_seed()` and 0, and `math.randomseed()` without an
  argument takes `Heap::make_seed()` and the generator's next output, and returns both, as
  PUC-Rio's takes `luaL_makeseed` and its next output. `Heap::make_seed` hashes a count of the
  seeds it gave before with SipHash-1-3, under a key made from the bitwise complement of the
  state's seed, so a state with a fixed seed draws the same numbers on every run, and a seed that
  `randomseed` returns gives away neither the hash key nor `table.sort`'s pivots
  ([`vm.md`](vm.md)).

Built in M3.7 as `lunaferra_stdlib::open_utf8`, which puts the `utf8` library in a state, with
`offset`, `codepoint`, `char`, `len`, `codes`, and `charpattern`, in the table `utf8`, which it sets
in the table of globals and in the registry's `_LOADED`, as PUC-Rio's `luaopen_utf8` does. Each
function is a port of PUC-Rio Lua 5.5.1's `lutf8lib.c`. The code settled what the design left open
(ADR-0064):

- Without `lax`, `len`, `codepoint`, and `codes` decode code points up to U+10FFFF, surrogates
  excepted; with it, any up to 2^31 − 1, in up to six bytes. Either way an encoding longer than its
  code point needs, a byte from 0x80 to 0xBF or from 0xFE up where a character starts, and too few
  continuation bytes encode none. `lax` is tested by Python's truth
  ([`language.md`](language.md#truth-adr-0025)), so `0` and `""` decode strictly, and `codes` reads
  it before its string, as PUC-Rio does.
- `char` encodes each code point from 0 to 2^31 − 1 as PUC-Rio's `luaO_utf8esc` does, and raises
  `value out of range` for any other integer.
- `codepoint` raises `out of bounds` for an i before the start or a j past the end, returns nothing
  for an empty range, raises `stack overflow (string slice too long)` for a range of more bytes
  than the stack has room for values, as PUC-Rio's `luaL_checkstack` does, and raises
  `invalid UTF-8 code` for a byte sequence that encodes no code point.
- `offset` raises `position out of bounds` for an i outside the string, and
  `initial position is a continuation byte` for an i in the middle of a character with an n other
  than 0, or where the character it reaches starts with a continuation byte. It returns `fail`
  when the string ends before character n. The place just past the last character counts as one
  more character, which `offset` gives as `#s` and `#s + 1`, where PUC-Rio gives `#s + 1` twice.
- `codes` returns the same iteration function on every call, one for strict decoding and one for
  `lax`, which its native function keeps, as PUC-Rio returns the same C function. The iteration
  function starts from the byte after its control value, skips continuation bytes, and raises
  `invalid UTF-8 code` at a byte sequence that encodes no code point or is followed by a
  continuation byte. A control value that isn't an integer stands for -1, the first, as PUC-Rio's
  `lua_tointeger` reads a value it can't convert as 0, its first; a float is no integer, even one
  with an integer value (ADR-0024).
- Each function counts a work unit for each byte it reads or makes: `len` and `codepoint` one for
  each byte of their range, before they read it; `offset` one for each byte it moves its position
  over; the iteration function one for each byte from its position to the end of the character it
  returns; and `char` one for each byte it makes, before it makes them, with room for them under the
  memory limit. A scan that can't know its length first stops after the units left, so a long run
  of continuation bytes stops at the instruction limit.

Built in M3.8 as `lunaferra_stdlib::open_coroutine`, which puts the `coroutine` library in a state,
with `create`, `resume`, `running`, `status`, `wrap`, `yield`, `isyieldable`, and `close`, in
PUC-Rio's order, in the table `coroutine`, which it sets in the table of globals and in the
registry's `_LOADED`, as PUC-Rio's `luaopen_coroutine` does. Each function is a port of PUC-Rio Lua
5.5.1's `lcorolib.c`, built on the VM's threads and the requests that end a native function's call
([`vm.md`](vm.md#coroutines)). The code settled what the design left open (ADR-0065):

- The main thread is a thread value, which the state makes the first time a script asks for it,
  with `coroutine.running()`, and keeps until it is dropped. `coroutine.running()` returns it and
  `true` on the main thread, and the running coroutine and `false` inside one. `status` names the
  main thread `running`, or `normal` while a coroutine runs; `resume` refuses it with
  `cannot resume non-suspended coroutine`; `isyieldable` gives `false` for it; and `close` raises
  `cannot close main thread` on the main thread and `cannot close a normal coroutine` inside a
  coroutine, each with the position of its caller, as PUC-Rio's `luaL_error` gives them.
- `isyieldable(co)` gives `true` for a new, suspended, or dead coroutine, and for a normal one that
  could yield when it resumed another; with no argument, whether the running thread can yield now,
  which a coroutine can't inside a sort's comparator or another plain call.
- A function that `wrap` makes holds its coroutine as a value of its own, and resumes it with
  `NativeCall::resume_wrapped`, a request, so the coroutine runs in the interpreter's one loop, as
  `coroutine.resume`'s does, without a loop in Rust for each call. It returns the values the
  coroutine yields or returns, without `true`. It raises a refused resume's message, and closes a
  coroutine that an error ended before it raises the error, or the last error of the coroutine's
  `__close` calls, as PUC-Rio's `auxwrap` does. A string gets the position of the function's caller
  before it, none when `pcall` or the host calls the function, and none for a memory error, as
  PUC-Rio raises `LUA_ERRMEM`.
- No function counts work units of its own: each passes values that the instructions that made
  them already counted, as `select` and `pcall` pass theirs. A coroutine's instructions count
  against the limits of the host's call that resumed it, as the main thread's do
  ([`sandbox.md`](sandbox.md#limits)).

Built in M3.9 as `lunaferra_stdlib::open_io` and `open_os` (ADR-0068: interim options that grant
`io` and the rest of `os`, the standard streams through the host, local time from the clock, and
`os.exit` as an error). `open_io` takes a file access policy, a `FileAccess`, and puts the `io`
library in a state: `close`, `flush`, `input`, `lines`, `open`, `output`, `popen`, `read`,
`tmpfile`, `type`, and `write`, and the files `stdin`, `stdout`, and `stderr`, in the table `io`,
which it sets in the table of globals and in the registry's `_LOADED`, as PUC-Rio's `luaopen_io`
does. A file handle is a userdata whose metatable, `FILE*` in the registry, gives the methods
`read`, `write`, `lines`, `flush`, `seek`, `close`, and `setvbuf`, and `__gc`, `__close`, and
`__tostring`. `open_io` also sets the base functions `dofile` and `loadfile`, under the same
policy. `open_os` takes an `Os`, `Os::Time` for `clock`, `date`, `difftime`, and `time`,
`Os::System` for `execute`, `exit`, `getenv`, `remove`, `rename`, `setlocale`, and `tmpname`, which
M3.13 added so that a host grants each part with a flag of its own (ADR-0074), or `Os::All` for
every function of §6.9, and the policy that `remove`, `rename`, `tmpname`, and `execute` follow.
Each function is a port of PUC-Rio Lua 5.5.1's `liolib.c`, `loslib.c`, or `luaL_loadfilex`, and
returns what PUC-Rio's returns, on x86-64 Linux with glibc, apart from the differences below. The
code settled what the design left open:

- Every path goes through the policy before it reaches the system, as
  [`sandbox.md`](sandbox.md#file-access) says: a refusal raises argument 1's error, or argument
  2's for the new name of `os.rename`, with `no file access`, `path outside the allowed directory`,
  or `path is read-only`. `io.popen`, `io.tmpfile`, `os.tmpname`, and `os.execute` with a command
  reach outside any directory, so under any other policy than `Unrestricted` they raise
  `no unrestricted file access`, or `no file access` under `NoFiles`, and `os.execute()` gives
  `false`, as it would on a system without a shell. A path ends at its first zero byte, as C reads
  it.
- `io.stdout` and `io.write` write to the host's output sink, which `print` writes to, so what a
  script writes reaches the host in order; `io.stderr` writes to the error sink, and `io.stdin`
  reads from the input source ([`lunaferra.md`](lunaferra.md#the-api)). Each is a file that can't
  be closed, `cannot close standard file`, nor moved in, `Illegal seek`. Without a sink, what is
  written is dropped, and without an input source, a read finds the end of the file. Since M3.18,
  an output sink that stops the script stops `print` and each write to `io.stdout` at the piece
  it stopped on, with the VM's `Error::Stopped` (ADR-0079: an output sink may stop the script).
- The system's errors are what PUC-Rio's `luaL_fileresult` returns: `nil`, the message, after the
  file's name and `: ` where PUC-Rio names it, and the error's number. On Unix, the number and
  message are the system's; on other targets, they are those glibc gives the error's kind, so that a
  twin recorded on Linux reads the same.
- A folder opens for reading, as glibc's `fopen` opens one: each read gives `Is a directory`, 21,
  and a mode that writes can't open it, with that error. Windows opens no folder as a file, so
  there `io` makes the folder's stream itself, whose writes give `Bad file descriptor` and whose
  seeks give 0, where Linux moves within a folder as its file system allows. `require` and
  `package.searchpath`, which open files through the host's loader, skip a folder there as a
  missing file, where on Linux they find it and fail to read it.
- Under a directory policy, a path resolves by the system's rules. Unix looks for each folder
  before it reads a `..` or a name inside it, so `missing/..` gives `No such file or directory`,
  2, and `file.txt/x`, a path through a file, gives `Not a directory`, 20. Windows takes
  `missing\..` out of a path before it looks at the disk, so `missing/..` names the directory
  itself, and finds that a path through a file is missing only when it opens it, so `file.txt/x`
  gives `No such file or directory`, 2, from the open. Neither path leaves the directory on either
  system.
- A file or a pipe is buffered as C buffers one: fully, in a 4,096-byte buffer, unless `setvbuf`
  changes it. What goes to the host's sinks goes at once. A read after a write writes the buffer
  first, and a write after a read lands where the read stopped, where C needs a `seek` or a
  `flush` between them. The buffers of a file, one for reading ahead and one for writing, are
  memory outside the state's count. `__gc` closes a file the script dropped, and `os.exit` writes
  every open file's buffer first, as C's `exit` flushes every stream.
- `read` and `lines` read each format as PUC-Rio's `g_read` does: `n` by `read_number`'s rules, at
  most 200 bytes of a numeral; `l`, `L`, and `a`, with or without a `*`; and a count, where 0 tests
  for the end. A count is an integer, never a float (ADR-0024). A negative count raises
  `resulting string too large`, as PUC-Rio's buffer does for its size, and a count past what is
  left reads what is left: PUC-Rio makes room for the whole count first and raises
  `not enough memory` when it can't, an intended difference, so a script can't make a state reserve
  memory it never fills. `lines` takes at most 250 formats, and raises
  `too many arguments` for argument 252, as PUC-Rio does.
- `write` writes a number as `tostring` writes it, as PUC-Rio's does (ADR-0068). `io.input` and
  `io.output` take a file or a name, and a number is neither (ADR-0024).
- `tostring` of an open file gives its object ID, `file (#42)`, and of a closed one
  `file (closed)` ([Object IDs in output](#object-ids-in-output)).
- `io.popen` and `os.execute` run their command with `/bin/sh -c`, or `cmd /C` on Windows, and
  the command reads and writes the process's own streams, not the host's sinks. PUC-Rio's
  `io.popen` writes every file's buffer first, with `fflush(NULL)`, and Lunaferra's doesn't. A
  command that can't start, such as one longer than the system takes, gives `nil`, the system's
  message, and its number, where glibc's `system` gives `nil`, `exit`, and 127.
- `io.tmpfile` and `os.tmpname` make a file named `lua_` and six letters and digits, as `mkstemp`
  names one, in the system's directory for temporary files, drawn from `Heap::make_seed`.
  `io.tmpfile` removes its name at once, and `os.tmpname` raises
  `unable to generate a unique filename` after 100 names that files already have.
- `loadfile` and `dofile` read a chunk as `luaL_loadfilex` does: past a byte order mark and a first
  line that starts with `#`, which keeps the lines' numbers, and past that line's line feed when a
  precompiled chunk follows it, at most the state's source length, and named after the file, or
  `stdin` from the input source without a name. They read a precompiled chunk as `load` does, only
  when the host grants them. `loadfile` returns
  `nil` and `cannot open` or `cannot read` and the name and message, or the chunk's syntax error,
  and `dofile` raises them. `dofile` runs the chunk with a plain call, so a yield inside it raises
  `attempt to yield across a C-call boundary`, an intended difference (ADR-0068).
- `os.date` writes each conversion of C99's `strftime`, and its `E` and `O` forms, as glibc writes
  them in the C locale, years before 1 and past 9999 included, and a year past 2,147,483,647, which
  glibc computes in an `int`, wrapped as glibc wraps it. Local time is the zone of the state's
  clock, `Clock::zone`, which is UTC unless the host's clock gives another zone, an intended
  difference from PUC-Rio's system zone; `!` gives UTC, which `%Z` names `GMT`. A time whose year
  less 1900 doesn't fit in a C `int` raises
  `date result cannot be represented in this installation`.
- `os.time` with a table reads `year`, `month`, `day`, `hour`, `min`, `sec`, and `isdst` in that
  order, through `__index`, and normalizes the date as glibc's `mktime` does, moving it by an hour
  when `isdst` asks for daylight saving time that the zone doesn't have then. It writes the
  fields back through `__newindex`, and raises
  `time result cannot be represented in this installation` for the time -1, as PUC-Rio does. A
  date it can't represent raises the same error without writing the fields back, where PUC-Rio
  writes what `mktime` left. A field takes integers only (ADR-0068), and `isdst` is tested by
  Python's truth (ADR-0025).
- `os.setlocale` knows only the locale `C`: it gives `C` for no locale, `C`, `POSIX`, and the empty
  string, which names the native locale in PUC-Rio, and `nil` for any other (ADR-0068).
- `os.exit` raises the VM's `Error::Exit` with its status, 0 for `true`, 1 for `false`, or the low
  32 bits of an integer, and whether to close the state, by its second argument's truth. No
  protected call catches it, as [`sandbox.md`](sandbox.md#exiting) says.
- Without a clock, `os.time` and `os.clock` are absent, and `os.date` needs its time; if a host
  removes the clock later, they raise `no clock` ([`lunaferra.md`](lunaferra.md#the-api)).
- Each function counts a work unit for each byte it reads, skips, or writes, and makes room under
  the memory limit for a result before it grows, as ADR-0060 (every string function counts the work
  it does) has the string functions do. A read that waits on a pipe or on the host's input source
  isn't counted while it waits, so the instruction limit can't stop it (ADR-0068).

Built in M3.10 as `lunaferra_stdlib::open_package`, which takes a `Loader` and puts the `package`
library and the global `require` in a state (ADR-0070: the host's loader, the default path, and two
searchers). M3.23 gives a state without `package` a `require` of its own, as the host's modules
below describe. `open_package` sets the table `package` in the table of
globals and in the registry's `_LOADED`, as PUC-Rio's `luaopen_package` does, with `loaded`, which
is the registry's `_LOADED`; `preload`, the registry's `_PRELOAD`; `path`, `cpath`, `config`,
`searchers`, `searchpath`, and `loadlib`. `Loader` has one method, `open`, which opens the file a
template of `package.path` names, as C's `fopen` does for PUC-Rio's searcher, and `FileAccess`
implements it under its policy, so a path that the policy refuses fails to open. Each function is a
port of PUC-Rio Lua 5.5.1's `loadlib.c`, and returns what PUC-Rio's returns, apart from the
differences below. The code settled what the design left open:

- `package.searchers` holds two searchers, the preload searcher at 0 and the Lua searcher at 1, and
  `require` calls them with the name, each with a plain call, from 0 to the first `nil`. No C module
  loads (ADR-0017), so there is no C searcher, `package.cpath` is the empty string, and
  `package.loadlib` returns `nil`, `dynamic libraries not enabled; check your Lua installation`,
  and `absent`, as PUC-Rio built without dynamic libraries does. `package.config` is `/`, `;`, `?`,
  `!`, and `-`, a line each, on every target.
- `package.path` is `./?.lua;./?/init.lua` on every target, and no environment variable changes
  it: PUC-Rio's default path also searches the folders of a Lua 5.5 installation, whose modules
  Lunaferra can't run. A `module 'x' not found` message therefore lists the preload field and the
  files of the path only.
- The Lua searcher, as `package.searchpath` does, replaces each `.` of the name with `/`, and each
  `?` of the path's templates with the name, and opens each file in turn through the loader. A
  file that the loader can't open, for any reason, is a file that isn't there, as one that
  `fopen` can't open is for PUC-Rio. The searcher reads the file it opens as `loadfile` reads one,
  past a byte order mark and a first line that starts with `#`, at most the state's source length,
  and loads it with mode `bt`. A failed read gives `cannot read` and the file's name, and a syntax
  error, a source past the source length among them, gives its message, each raised after
  `error loading module 'x' from file 'f':`, a line feed, and a tab, as PUC-Rio's `checkload`
  raises it.
- A name, `package.path`, and each argument of `package.searchpath` must be a string, never a
  number, and a searcher's message counts only when it is a string (ADR-0023). Each is read up to
  its first zero byte, as C reads it, though a loader gets the name as `require` got it.
  `package.searchpath` checks its arguments from the last to the first, as PUC-Rio built by GCC on
  x86-64 Linux does, since C leaves the order of a call's arguments to the compiler, so a call
  with two bad arguments names the same one.
- `require` takes a module as loaded when `package.loaded` holds neither `nil` nor `false` for it,
  as library functions test for "no value" (ADR-0026), so a module that returns `0`, `""`, or an
  empty table loads once, as in PUC-Rio. It reads and writes the registry's `_LOADED`, and the
  preload searcher reads `_PRELOAD`, through their metamethods, so a metatable that a script sets
  on `package.loaded` or `package.preload` takes effect. At each call, `require` reads
  `package.searchers`, and the Lua searcher `package.path`, from the `package` table, through its
  metamethods too.
- The loader runs with a plain call, so a yield inside a module raises
  `attempt to yield across a C-call boundary`, as in PUC-Rio. A module that requires itself while
  it runs, directly or through others, runs again, since `package.loaded` doesn't hold it yet.
  Modules that require each other with no end raise `C stack overflow` when 200 plain calls are
  nested. PUC-Rio's parser counts its nesting against the same limit of 200 C calls and reaches it
  first, so PUC-Rio raises `error loading module 'b' from file './b.lua':`, a line feed, a tab, and
  `C stack overflow`, an intended difference: Lunaferra's parser has its own depth limit, which the
  plain calls don't share.
- `require` and `package.searchpath` count a work unit for each byte they compare or make while
  they build the names of the files and the message of the files they tried, and make room under
  the memory limit before each name grows; `require` counts one for each searcher it tries, and
  the Lua searcher one for each byte it reads, as `loadfile` does (ADR-0060).

The host's modules, which `require` finds before any other, were built in M3.23 as
`lunaferra_stdlib::add_module`, `add_source_module`, and `open_require`, which `Lua::add_module` and
`Lua::add_source_module` call ([`sandbox.md`](sandbox.md#modules); ADR-0036: modules a host adds
for `require`; ADR-0071: their cache, and the error of a module not found):

- `open_require` puts the global `require` in a state without `package`. It finds the host's
  modules and no others, so a name the host didn't add raises `module 'x' not found`, with no
  colon after it. `open_package` puts in a `require` that looks through `package` after the host's
  modules.
- The first module the host adds makes the registry's table `_HOST_MODULES`, so a state without
  host modules holds no more bytes than before. It maps each name to its module once it has loaded,
  or to a userdata that holds a source module's bytes until it does. No script reaches it, and
  `package.loaded` never holds a host's module.
- `add_module(name, value)` stores the value at once, or `true` for `nil`, as `require` stores
  `true` for a loader's `nil`; `false` stays `false`, and is a loaded module, unlike `false` in
  `package.loaded`. `add_source_module(name, source)` stores the source. Either replaces what the
  name held, loaded or not, from the next `require` on.
- `require` returns a loaded module alone. For a source module, it reads the source as the Lua
  searcher reads a file, names the chunk `=name`, so a message shows `game:3:`, and calls it with a
  plain call, with the name and `:host:`, as the preload searcher's loaders get `:preload:`. It
  stores the first result, or `true` for `nil`, and returns it and `:host:`. A syntax error raises
  `error loading module 'x' from the host:`, a line feed, a tab, and its message, and leaves the
  source in place, so the next `require` reads it again. A module that requires itself while it
  runs runs again, and modules that require each other with no end raise `C stack overflow`, as
  files' modules do.
- When `module 'x' not found` leaves the script, which `NativeCall::error_leaves_script` tells,
  `require` raises it as the VM's `Error::ModuleNotFound` inside `Error::Runtime`, with its
  caller's chunk and line and the hint that `NativeCall::did_you_mean` gives over the names of the
  host's modules ([`vm.md`](vm.md#errors)). Otherwise it raises the message's string, as PUC-Rio's
  `luaL_error` does, so a script that catches it sees the same message.

Built in M3.11 as `lunaferra_stdlib::open_debug`, which puts the `debug` library in a state, with
its 16 functions, in PUC-Rio's order, in the table `debug`, which it sets in the table of globals
and in the registry's `_LOADED`, as PUC-Rio's `luaopen_debug` does. Each function is a port of
PUC-Rio Lua 5.5.1's `ldblib.c`, and `traceback` of `luaL_traceback`, built on the VM's levels and
hooks ([`vm.md`](vm.md#debug-hooks)). The code settled what the design left open (ADR-0072: `debug`
on a list of native calls in progress, hooks run as plain calls, `Options::debug`, and the host as
the main thread's last level):

- Stack levels count as PUC-Rio counts them: level 0 is the running native function, such as
  `debug.getinfo` itself, and level 1 the function that called it. Below the first function the
  host called, the main thread has a level for the host, with no function, which `getinfo` gives
  as `what` `C` and a traceback as `[C]: in ?`, as `lua`'s `pmain` shows. A coroutine has none.
- Locals, upvalues, and user values count from 0 (ADR-0024: what Python's operators and 0-based
  indexes leave open). Local 0 of a level is the first local active where it runs, as PUC-Rio's
  local 1 is; past the active locals come `(temporary)` registers, a native function's locals are
  `(C temporary)`, and a negative number names an extra argument, -1 the first, as `(vararg)`. A
  function-wide local that no assignment has reached reads as `nil`. For a function, `getlocal`
  gives the name of fixed parameter n, or `nil`. `getuservalue` and `setuservalue` take user
  value 0 when they're given no number, where PUC-Rio takes 1; a number past the userdata's user
  values, or below 0, gives `nil` and changes nothing, as `Heap::user_value` and
  `Heap::set_user_value` report one a userdata lacks (M3.26).
- `getinfo` fills each option's fields in PUC-Rio's order, so its table's keys come in PUC-Rio's
  order. `source` is the whole chunk name `load` was given, and `short_src` at most 59 bytes of it,
  as PUC-Rio's `luaO_chunkid` writes it. `linedefined` and `lastlinedefined` are the lines of
  `function` and its `end`, 0 for a main chunk and -1 for a native function. `name` and `namewhat`
  are the name an error message gives the function ([`vm.md`](vm.md#debug-hooks)), and `namewhat`
  is the empty string when there is none. `ftransfer` counts from 0, as the locals do, so
  `debug.getlocal(2, ftransfer)` in a hook reads the first value transferred. `activelines` holds
  every line the function's code is on, so a function with a function-wide local has the line of
  its `function` too, where the `UNASSIGN` that Lunaferra adds for the local runs. A level the
  stack doesn't have gives `nil` before the options are checked, as in PUC-Rio, and an option `>`
  raises `invalid option '>'`.
- `traceback` writes PUC-Rio's lines: where each level runs, the name of its function, first the
  name its caller gave it, then `main chunk`, then a global name found in `_LOADED` with `_G.`
  removed, as `function 'name'`, then `function <file:line>`, else `?`, and
  `(...tail calls...)` after a level a tail call made. Past 22 levels it shows the first 10, a line
  that says how many it skips, and the last 11. Its level is 1 by default for the running thread
  and 0 for another. A message that isn't a string or `nil` comes back untouched, a number too,
  since no argument converts between strings and numbers (ADR-0023), where PUC-Rio's
  `lua_tostring` turns `12` into `"12"`.
- `upvalueid` returns an integer, the object ID of the cell that holds a Lua function's upvalue,
  which every function that shares the upvalue shares, or an ID of its own for a native function's
  upvalue (ADR-0019: object IDs, never memory addresses). `upvaluejoin` makes the first function's
  upvalue share the second's cell, and raises `invalid upvalue index` and `Lua function expected`
  as PUC-Rio does.
- `sethook` sets the hook of the running thread, or of the thread it is given: its function runs
  on each call for a `c` in the mask, each return for an `r`, each new line for an `l`, and every
  `count` instructions for a count above 0, as a plain call that can't yield. Without a function,
  the thread has no hook. A coroutine made afterward gets the mask and the count but not the
  function, so `gethook` on it gives `nil`, the mask, and the count. The hook's function stays in
  its thread, so the registry holds no `_HOOKKEY`. The count counts Lunaferra's instructions,
  which differ from PUC-Rio's where Lunaferra adds one, so a count hook can run at another point.
- `getmetatable` and `setmetatable` reach a metatable that `__metatable` protects, and
  `setmetatable` of a value that isn't a table or a userdata sets its type's metatable, as
  `Heap::metatable` and `Heap::set_metatable` do (M2.10). `getregistry` returns `Vm::registry`,
  with `_LOADED`, the base library's `_NEXT` and `_IPAIRS`, and `_HOST_MODULES` once the host adds
  a module, so a script with `debug` can replace a host's module.
- `debug.debug` reads each line, at most 249 bytes, as `fgets` with PUC-Rio's buffer of 250 reads
  it, from the input source that `io.stdin` reads, and writes its prompt, `lua_debug> `, and each
  failed line's error, from `tostring` with a line feed, to the error sink that `io.stderr`
  writes to (ADR-0068), until the input ends or a line is `cont`. It runs each line as a chunk
  named `=(debug command)`.
- Reading a stack's levels counts a work unit for each frame and native call it looks at, and
  makes room for them under the memory limit first, and `traceback` counts a unit for each byte it
  writes and makes room for its text before it grows. The other functions count none of their own,
  apart from the table reads that name functions in a traceback, which count as table reads do.

## Lists, tuples, and sets

Each collection's methods live in its library, which its shared metatable's `__index` names, so
`xs:append(v)` calls `list.append(xs, v)`
([`language.md`](language.md#lists-tuples-and-sets-adr-0025)). The names and meanings are Python's,
and an argument Python passes by keyword, such as `reverse`, comes last by position. Positions count
from 0 and ranges stop before their end, as everywhere else.

| Library | Functions |
| :- | :- |
| `list` | `append`, `extend`, `insert`, `pop`, `remove`, `clear`, `index`, `count`, `sort`, `reverse`, `copy`, `slice`, `unpack` |
| `tuple` | `index`, `count`, `slice`, `unpack` |
| `set` | `add`, `remove`, `discard`, `pop`, `clear`, `copy`, `union`, `intersection`, `difference`, `symmetric_difference`, `issubset`, `issuperset`, `isdisjoint` |

- `list(c)`, `tuple(c)`, and `set(c)` build a collection from a list, a tuple, a set, or a table's
  sequence 0 to `#t - 1`, and an empty one with no argument.
- `pairs` and `ipairs` accept a list or a tuple and give its positions and values; `next`,
  `rawget`, and `rawset` take tables only. `#` and `rawlen` give a collection's length.
- `tostring` of a collection writes its elements as an f-string's `!r` does, as in `[1, "a"]`,
  `(1,)`, and `set([1, 2])`, and writes `...` where a collection holds itself (ADR-0026).
- `string.join(sep, c)` joins the strings in a collection, so `(", "):join(xs)` works as Python's
  `", ".join(xs)` does.
- The `table` library stays, for tables.

Built in M3.15 as `lunaferra_stdlib::open_list`, `open_tuple`, and `open_set`, each of which puts
its library in a state, with `string.join` in `open_string` and the text of a collection in the VM
([`vm.md`](vm.md)). M2.14 built `set` as a base function ahead of them (ADR-0055), which
`open_set` replaces. The code settled what the design left open (ADR-0063: callable libraries,
Python's sort, errors without the missing value, and `ipairs` to a list's length):

- **Callable libraries.** Each opener sets the table `list`, `tuple`, or `set` in the table of
  globals and in the registry's `_LOADED`, gives it a metatable whose `__call` builds a
  collection, and gives the type a metatable shared by every value of it, whose `__index` is the
  table, as `open_string` does for strings. So `type(set)` is `"table"`, and a state without the
  `set` library has no `set`.
- **Signatures.** Every function takes its collection first, so `xs:f(...)` and `list.f(xs, ...)`
  are the same call. `i` and `j` are the bounds of a Python slice: a negative one counts back from
  the end, each is cut to fit, and `nil` stands for 0 and the length.

  | Function | What it does |
  | :- | :- |
  | `list([c])`, `tuple([c])`, `set([c])` | Return a new collection of the values of `c`, or an empty one when `c` is `nil` or absent |
  | `list.append(xs, v)` | Adds `v` at the end |
  | `list.extend(xs, c)` | Adds the values of `c` at the end, in order, as they were when it was called, so `xs:extend(xs)` doubles `xs` |
  | `list.insert(xs, i, v)` | Inserts `v` before position `i`, which counts back from the end when negative: one before the start inserts at the start, and one past the end at the end |
  | `list.pop(xs [, i])` | Removes and returns the element at `i`, the last by default, which counts back from the end when negative |
  | `list.remove(xs, x)` | Removes the first element equal to `x` |
  | `list.clear(xs)` | Removes every element |
  | `list.index(xs, x [, i [, j]])`, `tuple.index` | Returns the first position from `i` to `j - 1` whose element equals `x` |
  | `list.count(xs, x)`, `tuple.count` | Returns how many elements equal `x` |
  | `list.sort(xs [, key [, reverse]])` | Sorts the elements in place, as the next item says |
  | `list.reverse(xs)` | Reverses the order of the elements in place |
  | `list.copy(xs)` | Returns a new list of the elements |
  | `list.slice(xs [, i [, j]])`, `tuple.slice` | Returns a new list or tuple, of the kind of `xs`, of the elements from `i` to `j - 1` |
  | `list.unpack(xs [, i [, j]])`, `tuple.unpack` | Returns the elements from `i` to `j - 1` |
  | `set.add(s, x)` | Adds `x`, unless `s` holds an equal member already |
  | `set.remove(s, x)`, `set.discard(s, x)` | Remove the member equal to `x`; `discard` does nothing when there is none |
  | `set.pop(s)` | Removes and returns the member `next` would visit first |
  | `set.clear(s)` | Removes every member |
  | `set.copy(s)` | Returns a new set of the members |
  | `set.union(s, ...)`, `set.intersection(s, ...)`, `set.difference(s, ...)` | Return a new set of the members of `s` combined with each later argument in turn, or a copy of `s` without one |
  | `set.symmetric_difference(s, c)` | Returns a new set of the members of one of `s` and `c` but not both |
  | `set.issubset(s, c)`, `set.issuperset(s, c)`, `set.isdisjoint(s, c)` | Return whether `c` holds every member of `s`, `s` every member of `c`, or the two no member in common |
  | `string.join(sep, c)` | Returns the strings of `c` with `sep` between each two |

- **Other collections.** The constructors, `extend`, the set functions after `copy`, and
  `string.join` read a list's or a tuple's elements, a set's members in the order `next` visits
  them, or a table's values at the keys 0 to `#t - 1`, read without metamethods, as `rawlen` and
  `rawget` read them. Any other value raises
  `bad argument #2 to 'extend' (list, tuple, set, or table expected, got number)`, and a
  constructor, which is the library called through `__call`, writes the argument as `#1` and names
  the function as its call names it, or by its type: `bad argument #1 to 'list' (...)`. A set
  function builds a set of another collection's values for the call, and a set refuses a value
  that can't be a member with the error a set raises for it, such as `unhashable type: 'list'`,
  `table index is nil`, or `table index is NaN`.
- **Comparisons.** `index`, `count`, and `remove` compare each element with `==`, element first,
  as `in` compares them, calling `__eq`, and read each element as it is when its turn comes, since
  an `__eq` may change the list. An error in `__eq` stops the search.
- **Sorting.** `sort` is a stable merge sort, as Python's is: elements whose keys neither is less
  than the other keep their order. It compares with `<`, calling `__lt`, or, given a `key`
  function, calls it once for each element by a plain call before it compares any, and sorts by
  the keys it returns. A true `reverse`, by Python's truth, reverses the elements, sorts them, and
  reverses them again, so equal elements still keep their order. The list is empty while it sorts,
  as in CPython, so a `key` or an `__lt` that reads it finds it empty; a change to it in that time
  raises `list modified during sort` once the sorted elements are back, and an error in `key` or
  `__lt` leaves the elements in their order before the sort.
- **Errors.** A missing value's error doesn't write the value, since writing it could call
  `__tostring`: `list.remove(x): x not in list`, `list.index(x): x not in list`,
  `tuple.index(x): x not in tuple`, `set.remove(x): x not in set`, `pop from empty list`,
  `pop index out of range`, and `pop from an empty set`. `unpack` raises
  `too many results to unpack` when the stack has no room for its results, as `table.unpack`
  does. `string.join` checks that every value is a string before it joins any, and raises
  `sequence item 1: expected string instance, number found` for the first one that isn't, at its
  position from 0 (ADR-0061: CPython's messages, lowercased, with Lunaferra's type names).
- **The text of a collection.** The VM writes it: each element as an f-string's `!r` writes it, a
  string in double quotes, `", "` between elements, `(1,)` for a tuple of one element, `set()` for
  an empty set, and `[...]`, `(...)`, or `set(...)` where a collection holds itself, so a list that
  holds itself writes `[[...]]`. Each level of collections counts as a nested call, so more than
  200 at once raise `C stack overflow`, and each byte of the text counts a work unit, with room
  made for it under the memory limit first.
- **Work units.** Each function counts a work unit for each element or member it reads, writes,
  moves, or compares, and `string.join` one for each value it reads and each byte it makes, before
  it starts the work wherever it knows the work's size first, as the table functions do (ADR-0062).
  `sort` counts one for each element, then one for each comparison as it makes it, and makes room
  under the memory limit for its buffers of the list's length before it starts.

## Formatted strings

An f-string field with a spec, and the base function `format(value, spec)`, format one value with
Python's format specification mini-language
([`language.md`](language.md#formatted-string-literals-adr-0025)):

```text
spec ::= [[fill]align][sign]['z']['#']['0'][width][grouping]['.' precision][type]
```

- `align` is `<`, `>`, `^`, or `=`; `sign` is `+`, `-`, or a space; `grouping` is `,` or `_`.
- Integers take the types `b`, `c`, `d`, `o`, `x`, `X`, and `n`; floats take `e`, `E`, `f`, `F`,
  `g`, `G`, `n`, and `%`; strings take `s`. Without a type, an integer formats as `d`, a string as
  `s`, and a float with the digits `tostring` prints, unless a precision is given.
- `n` formats as `d` or `g` does, because Lunaferra has no locale.
- Floats use the same exact decimal conversion as `string.format`, below.
- A value whose metatable has `__format` is formatted by `__format(value, spec)`, which must
  return a string (ADR-0026). A spec on any other value that isn't a number or a string
  raises an error, and so does a type that doesn't fit the value, such as `d` with a float.
- Each byte a field produces counts as one work unit against the instruction limit, as
  `string.format`'s output does ([`sandbox.md`](sandbox.md#limits)).

Built in M3.4 as described here, in `crates/vm/src/format.rs`, which follows CPython 3.12's
`formatter_unicode.c` rule by rule, with the base function `format(value [, spec])` in the base
library and the instruction `FORMAT` in the VM ([`vm.md`](vm.md#f-string-instructions)). The code
and ADR-0061 (format widths count UTF-8 characters, spec errors use Python's words, and each
f-string field is written when it is evaluated) settled what the design left open:

- `format(value, spec)` gives what the field `{value:spec}` writes, and `format(value)`, or a `nil`
  spec, what the field `{value}` writes: `tostring`'s text, without calling `__format`, so that an
  f-string is its text joined with `format` of each field
  ([`language.md`](language.md#invariants), invariant 7). An empty spec, as in `{t:}`, calls
  `__format` with `""`, and gives `tostring`'s text for any other value, as Python's `format` does
  for `object`. A spec that isn't a string raises `bad argument #2 to 'format' (string expected,
  got number)`.
- The width, the precision, and the fill count characters: each sequence of bytes that is one code
  point in UTF-8, as `utf8.len` accepts it, and each other byte on its own. A fill may be any one
  such character, and a precision never cuts inside one. `string.format` counts bytes, as C does.
- A float with neither a type nor a precision writes the digits `tostring` writes, so `{x}` and
  `{x:>8}` write the same digits: `1e+15` and `0.12345678901234559`, where Python writes
  `1000000000000000.0` and `0.1234567890123456`, its shortest digits that read back. With a
  precision and no type, a float writes as `g` does, with at least one digit after the point, as
  in Python. An integer with a float's type, such as `{42:.2f}`, is converted to the nearest float.
- Each error has CPython 3.12's message, with a lowercase first letter, no final period, and
  Lunaferra's type names, `integer`, `float`, and `string`: `unknown format code 'd' for object of
  type 'float'`, `invalid format specifier 'abc' for object of type 'integer'`, `cannot specify
  both ',' and '_'`, `cannot specify ',' with 's'`, `format specifier missing precision`, `too many
  decimal digits in format string`, `precision too big`, `precision not allowed in integer format
  specifier`, `sign not allowed in string format specifier`, the same for a space, the alternate
  form (#), and negative zero coercion (z), `'=' alignment not allowed in string format
  specifier`, `%c arg not in range(0x110000)`, and `sign not allowed with integer format specifier
  'c'`, with the alternate form (#) too. A spec on another value with no `__format` raises
  `attempt to format a table value`, named for its type, with the variable that held the value
  when an f-string field raises it, as in `(local 't')`, and a `__format` that returns another
  value raises `'__format' must return a string`. Each has the position of the Lua function where
  the field or the call of `format` is.
- The work units are counted, and room is made for the text under the memory limit, before any
  byte is written, so `format(1, ">1000000000")` stops at the instruction limit without
  allocating.

## Number formatting

`tostring` on a float, `string.format` with `%a`, `%e`, `%f`, and `%g`, and `%q` all print the
exact characters PUC-Rio prints, which comes from the C library's `printf` on Linux. Lunaferra
formats floats itself, with exact decimal conversion so rounding matches in every case, including
subnormal numbers, `inf`, and `-inf`. Every NaN prints as `nan`, whatever its sign, because
processors give a new NaN different signs and the same script must print the same text on every
target (ADR-0028). PUC-Rio prints `-nan` for a NaN whose sign is set, so conformance
scripts don't print NaN. The VM gives the text `tostring` writes for a number, as
[`vm.md`](vm.md#number-to-string) describes.

Built in M3.4 as `string.format`, in `crates/stdlib/src/format.rs`, a port of the behavior of
PUC-Rio Lua 5.5.1's `str_format`, with floats written by `lunaferra_vm::format_float`
([`vm.md`](vm.md#number-to-string)). The code settled what the design left open:

- Each conversion takes C's flags, width, and precision with PUC-Rio's checks: `d` and `i` take
  `-`, `+`, `0`, and a space; `u` takes `-` and `0`; `o`, `x`, and `X` take `-`, `#`, and `0`; the
  float conversions take all five; and `c`, `p`, and `s` take `-` only. The integer and float
  conversions and `s` take a precision. A width or a
  precision has at most two digits. A format item that breaks these rules raises `invalid
  conversion specification: '%100d'`, one too long to read raises `invalid format (too long)`, and
  an unknown conversion raises `invalid conversion '%y' to 'format'`, as in PUC-Rio.
- `%a` and `%A` write what glibc's `printf` writes: rounded ties to even, `0x0p+0` for zero, a
  subnormal number as `0x0.` and its digits with the exponent `p-1022`, and a carry into the
  leading digit kept, as in `0x2.0p+0` for `%.1a` of 1.96875.
- `%p` writes `#` and the object ID of a table, a function, a thread, a userdata, a string, a list,
  a tuple, or a set, and `(null)` for any other value, padded to the width, as PUC-Rio Lua 5.5.1
  writes `(null)` for a value whose `lua_topointer` is `NULL`.
- `%q` writes a string quoted as an f-string's `!r` writes it, an integer in decimal, or the least
  integer as `0x8000000000000000`, a finite float in `%a` form, such as `0x1p+63` for 2^63,
  `1e9999`, `-1e9999`, and `(0/0)` for the infinities and NaN, and `nil` and the booleans by name,
  as PUC-Rio does. A value of another type raises `value has no literal form`. Lunaferra
  raises an error on `0/0`, so `(0/0)` doesn't read back as NaN.
- A numeric string where a number goes raises `number expected, got string`, and the format itself
  must be a string (ADR-0023). A float where an integer goes raises
  `number has no integer representation`, as in PUC-Rio, or `integer expected, got float` when it
  has an integer value, which PUC-Rio would take (ADR-0024). `%s` takes any value, as `tostring`
  does.
- Every NaN prints as `nan`, or `NAN` for `%E`, `%G`, and `%A`, with the flags of an infinity, so
  `%+f` gives `+nan` whatever the NaN's sign.
- `string.format` counts a work unit for each byte it writes, of the format's text and of each
  conversion, and makes room for its buffer under the memory limit before each piece it adds
  (ADR-0060).

## Packing binary data

`string.pack`, `string.packsize`, and `string.unpack` read a format, a string of options such as
`<i4 z d`, as §6.4.2 of the manual describes, and write the values it lists as bytes or read them
back. A packed string reads back the same on every target, so the sizes and the byte order that
PUC-Rio takes from its C compiler are fixed: each is the one PUC-Rio Lua 5.5.1 has on x86-64
Linux, where the conformance scripts' output is recorded, and only a NaN's bits can differ between
targets (ADR-0028: the same results on every target). PUC-Rio built with Microsoft's compiler packs
`l` in 4 bytes, for example, and on macOS for AArch64 a `!` without a size aligns to 8; Lunaferra
packs and aligns as on x86-64 Linux everywhere.

| Option | Lunaferra, on every target |
| :- | :- |
| `h` and `H` | 2 bytes |
| `i` and `I` without a size | 4 bytes |
| `l`, `L`, `j`, `J`, and `T` | 8 bytes |
| `s` without a size | A length of 8 bytes before the string |
| `f`, and `d` and `n` | 4 bytes, and 8 bytes |
| `=` | Little-endian, as `<` sets |
| `!` without a size | Aligns to 16 bytes, the alignment of C's `long double` on x86-64 Linux |

Built in M3.5 as described here, in `crates/stdlib/src/pack.rs`, a port of the behavior of PUC-Rio
Lua 5.5.1's `str_pack`, `str_packsize`, and `str_unpack`, and of `getoption` and `getdetails`, which
read a format. The code settled what the design left open:

- `string.unpack` starts at `pos`, 0 by default, and returns the position after the last byte it
  read, counted from 0, so `string.unpack("b", "abc", 1)` returns 98 and 2. A negative `pos` counts
  back from the end, one before the start reads from 0, and one past `#s` raises
  `initial position out of string`, as in PUC-Rio. Alignment counts from the start of the string,
  not from `pos`, as in PUC-Rio.
- A format ends at its first zero byte, where PUC-Rio's C string ends, so
  `string.packsize("i\0i")` is 4.
- A size stops before a digit that could take it past the largest integer, and the next item
  starts at that digit, so `c9223372036854775807` raises `invalid format option '7'`, as in
  PUC-Rio. An integer's size outside 1 to 16 raises `integral size (17) out of limits [1,16]`, with
  the size's low 32 bits written as a C `int`, because PUC-Rio passes a `size_t` where
  `luaL_error`'s `%d` reads an `int`: `i4294967297` names a size of 1.
- `string.pack` marks the end of its arguments with a `nil`, as PUC-Rio's `str_pack` pushes one, so
  a missing value raises `bad argument #2 to 'pack' (number expected, got nil)`, where the other
  functions write `got no value`.
- No option converts between strings and numbers: `i4` refuses `"1"`, and `z` refuses 1
  (ADR-0023). An integer option refuses a float, even one with an integer value such as `2.0`,
  with `integer expected, got float` (ADR-0024). A float option takes an integer, converted to the
  nearest float, as in PUC-Rio.
- `string.unpack` raises `stack overflow (too many results)` when its values would fill the register
  stack's 1,000,000 slots, as PUC-Rio's `luaL_checkstack` does.
- Each function counts a work unit for each item of the format it reads, where an item is an option
  with its size, such as `i4`, `c10`, or `<`, or an `X` with the option after it. `string.pack`
  counts one more for each byte it writes, padding included, and `string.unpack` one for each byte
  of each string it returns; each is counted, and room is made for the bytes under the memory
  limit, before they are made (ADR-0060).

## Object IDs in output

Where PUC-Rio Lua prints an address, Lunaferra prints the object's ID from
[`memory.md`](memory.md#object-ids), written `#` followed by the number in decimal (ADR-0019).
The `#` keeps an ID from reading as a number or as an address.

| Where | PUC-Rio prints | Lunaferra prints |
| :- | :- | :- |
| `tostring` and `print` of a table, function, thread, or userdata without `__tostring` | `table: 0x5581f1a3c2a0` | `table: #42` |
| The same, with a string `__name` in the metatable | `Point: 0x5581f1a3c2a0` | `Point: #42` |
| `tostring` of an open file handle | `file (0x5581f1a3c2a0)` | `file (#42)` |
| `string.format("%p", v)` for a table, function, thread, userdata, or string | `0x5581f1a3c2a0` | `#42` |
| `debug.upvalueid(f, n)` | A light userdata | The upvalue's ID, as an integer |

- The text before the ID is the text PUC-Rio Lua 5.5.1 prints before the address: `table: `,
  `function: ` for Lua and native functions alike, `thread: `, or a string `__name` and `: `.
  PUC-Rio Lua 5.5.1's `lua`, run on 2026-12-03, printed `function: 0x...` for `print` and for a
  Lua function alike. M2.13 built the IDs of `tostring` and `print`, which an f-string's fields
  write too.
- For a value with no address, such as `nil` or a number, `%p` prints what PUC-Rio Lua 5.5.1
  prints, `(null)`, padded to the width: `string.format("%8p", nil)` gives `  (null)`. M3.4 built
  `%p`, with IDs for strings, lists, tuples, and sets, whose text shows no ID; two short strings
  with the same bytes are one string, with one ID ([`memory.md`](memory.md#object-ids)).

## Invariants

1. Every standard library function returns and raises what PUC-Rio Lua 5.5.1 does for the same
   arguments, once each position is moved to count from 0 and each range to stop before its end.
2. Every function that can run long stops at the instruction limit.
3. A library the host didn't grant has no function in the state.
4. Formatting any finite float with `%.17g` and reading it back with `tonumber` gives the same
   float. The infinities and NaN format as `inf`, `-inf`, and `nan`, as in PUC-Rio, and `tonumber`
   reads none of them.
5. No result of any library function contains a memory address.
6. No library function, apart from `print`, `tostring`, `tonumber`, `format`, and
   `string.format`'s `%s`, converts an argument between a string and a number.
7. For every value and spec that Python's `format` accepts for a number or string of the same
   value, `format` gives the string Python gives, apart from a float with neither a type nor a
   precision, which writes the digits `tostring` writes, as [Formatted strings](#formatted-strings)
   says.
8. For every format that `string.pack` accepts and values that fit it, `string.unpack` returns the
   values, each string of fixed size padded with zeros to its size, then the position after the
   packed bytes, and `string.packsize` gives the packed string's length when the format holds no
   `s` or `z`.
9. `list.sort` keeps elements whose keys neither is less than the other in the order they had,
   with or without `reverse`.

## Tests

- Invariant 1: one conformance script per library, `tests/conformance/string_format.lua` and so
  on, each with a Lua 5.5 reference twin that PUC-Rio runs
  ([`04-quality.md`](../04-quality.md#conformance-scripts)), with argument errors caught by `pcall`
  and printed. The positions and ranges in the table above are checked against output written from
  this spec in `tests/extensions/positions.lua`. Built in M3.3 for the string library as
  `tests/conformance/string.lua` and `tests/conformance/patterns.lua`, and the property test of
  `string.sub` in `crates/stdlib/tests/sub.rs`
  ([`language.md`](language.md#invariants), invariant 4), and in M3.4 for `string.format` as
  `tests/conformance/string_format.lua`, which prints every conversion with its flags, subnormal
  numbers, the largest and smallest floats, the infinities, and each error, and
  `tests/extensions/format.lua`, which prints where Lunaferra differs: every NaN as `nan`, and the
  errors of a numeric string or a float where PUC-Rio would convert it. Built in M3.5 for
  `string.pack`, `string.packsize`, and `string.unpack` as `tests/conformance/pack.lua`, which packs
  every option in each byte order and alignment and prints each error, and in
  `crates/stdlib/tests/string.rs`, which checks the errors of a numeric string or a float where
  PUC-Rio would convert it. Built in M3.6 for the table library as `tests/conformance/table.lua`,
  which runs each function on tables, on tables whose metamethods stand in for elements, and on
  strings, prints the order of equal elements after `sort`, and prints each error;
  `tests/extensions/positions.lua`, which prints the table functions' positions and the errors of a
  numeric string or a float where PUC-Rio would convert it; and `crates/stdlib/tests/table.rs`,
  which checks a userdata that stands in for a table, a length that isn't an integer, an error in a
  metamethod partway through each function, an order function that yields, and the count of
  results that fits on the stack. Built in M3.7 for the `math` and `utf8` libraries as
  `tests/conformance/math.lua`, which prints each float with `%.12g` so a last-bit difference from
  the C library doesn't show, and `tests/conformance/utf8.lua`, each with every function, its edges,
  and each error; `tests/extensions/positions.lua`, which prints the `utf8` functions' positions,
  `utf8.offset`'s characters from 0, and `math.random`'s ranges; `tests/extensions/truth.lua`, which
  prints `lax` tested by Python's truth; and `crates/stdlib/tests/math.rs` and
  `crates/stdlib/tests/utf8.rs`, which check `math.random`'s seeds from the state's seed and from
  `randomseed`, a draw before a failing call's error, `min` and `max` through `__lt`, the count of
  `utf8.codepoint`'s results that fits on the stack, a `lax` whose `__bool` raises an error, and
  the control value of `codes`'s iteration function. Built in M3.8 for the `coroutine` library as
  `tests/conformance/coroutine.lua`, which passes values both ways, names the main thread, yields
  across `pcall`, `xpcall`, metamethods, and `__close`, prints the positions of `wrap`'s errors,
  closes coroutines with pending `<close>` variables, and prints each error; and
  `crates/stdlib/tests/coroutine.rs`, which checks memory errors through `wrap`, `resume`, and
  `close`, the functions called by the host, and the main thread's one object under the memory
  limit. Built in M3.9 for the `io` and `os` libraries as `tests/conformance/io.lua`, which opens
  files in each mode, writes them, reads them by every format, seeks, closes them, reads lines
  with formats, sets the default files, loads chunks past a byte order mark and a first line that
  starts with `#`, and prints the system's errors and each argument error, and
  `tests/conformance/os.lua`, which writes dates by every conversion before, near, and after 1970
  and at the ends of what a date holds, normalizes date tables through `__index` and
  `__newindex`, and prints each error; `tests/extensions/files.lua`, which prints where `io` and
  `os` differ on purpose, against output written from this spec and the sandbox spec: file
  handles' IDs, a count past what is left, date fields that take only integers, `isdst` tested by
  Python's truth, `setlocale`'s C, and the paths and commands a directory's policy refuses;
  `crates/stdlib/tests/io.rs`, which checks the room a read's formats need on the stack, a write
  after a read, and what `os.exit` writes before it stops a script, with and without `io`; and
  `crates/stdlib/tests/os.rs`, which checks the local time of a clock whose zone has daylight
  saving time, a clock the host takes away or that gives the time -1, and `os.remove` on an empty
  folder and a full one. Since ADR-0069 (protected calls of a native's own arguments),
  `crates/stdlib/tests/base.rs` checks that `pcall` and `xpcall` take as many arguments as fill the
  stack, and that an overflow inside their call is theirs to catch. Built in M3.10 for `package` and
  `require` as `tests/conformance/require.lua`, which requires the modules of
  `tests/conformance/require/`, whose twin requires copies of them: modules that load once, as
  files, folders' `init.lua`, and preload loaders, with the name and data they get; what `require`
  stores; modules that require themselves or each other; `package.searchpath` with each
  separator; searchers of a script's own; `package`'s fields read through metamethods; and each
  error; `tests/extensions/package.lua`, which prints where `package` differs on purpose, against
  output written from this spec: `loadlib`, the defaults, searchers from 0, numbers refused, and
  modules whose value Python's truth calls false; and `crates/stdlib/tests/package.rs`, which
  checks a loader of the host's own and one whose reader fails, a module that is a directory, the
  searchers' argument errors, errors in `package`'s metamethods, and modules that require each
  other with no end. Built in M3.23 for the host's modules: the examples of `open_require` and
  `add_source_module`, and `crates/lunaferra/tests/modules.rs`, as
  [`lunaferra.md`](lunaferra.md#tests) lists. Built in M3.11 for the `debug` library as
  `tests/conformance/debug.lua`, which prints tracebacks of the running thread, of a message
  handler's error, and of coroutines suspended, running, normal, and ended by an error; `getinfo`
  with each option on levels and functions, with the names callers give functions; locals and
  upvalues read, set, and joined, on levels, on other threads, and of a native function; hooks of each event, a tail
  call's among them, in the running thread and in a coroutine; metatables past `__metatable`; user
  values; and each argument error; `tests/extensions/debug.lua`, which prints where `debug`
  differs on purpose, against output written from this spec: `ftransfer` from 0, integer upvalue
  IDs, a number as a traceback's message, the host's level, the names and values of Lunaferra's
  metamethods and function-wide locals, the active lines that a function-wide local's mark adds,
  and options that must be a string; `crates/stdlib/tests/debug.rs`, which checks `debug.debug`'s
  commands, the results it releases, errors, prompts, and input that ends, fails, or runs past 249
  bytes, a call hook when the host calls a native function, a hook's results dropped, a hook 201
  plain calls deep, errors in count and line hooks, a host's userdata's user values, and the IDs
  of a native function and its upvalues refunded when it is freed, each upvalue that has one; and `crates/vm/tests/debug.rs`, which checks the levels, locals,
  upvalues, and hooks that the VM gives for values a script can't reach: the host's native call, a
  freed thread, freed values set as a hook or a local, an upvalue with no name, and values that
  aren't live functions.
  Since M3.12, `string.dump` and the precompiled chunks of `load`, `loadfile`, `dofile`, and
  `require` have `tests/extensions/chunks.lua`, which prints a chunk's start, functions loaded back
  with fresh upvalues, each mode, a stripped function's errors and `debug.getinfo`, each refusal of
  the reader, a refusal of the verifier, and a native function that can't be dumped, against
  output written from this spec and [`bytecode.md`](bytecode.md#chunk-format), since Lua 5.5
  writes chunks of its own format; and `crates/stdlib/tests/chunks.rs`, which checks a state
  without the grant, each mode with strings and readers, each refusal's message, `dump`'s argument
  errors, `strip` by Python's truth and the error of its `__bool`, the memory limit's error when
  it leaves no room for the chunk, the work units `dump` counts, and `loadfile`, `dofile` past a
  `#!` line, and `require` of a precompiled module.
- Invariant 2: the limit tests in [`sandbox.md`](sandbox.md#tests), and for the string library,
  `crates/stdlib/tests/string.rs`, which finds the least instruction limit each function runs
  within, by bisection, checks the units it counts for each byte, and checks that it stops at the
  instruction limit and at the memory limit before its work; since M3.4 it checks `string.format`'s
  too, with the unit each `%%` counts and the 32 bytes of the ID that `%p` gives, and since M3.5
  those of `string.pack`, `string.packsize`, and `string.unpack`, and `crates/vm/tests/library.rs`
  checks those of `format` and f-string fields. Since M3.6, `crates/stdlib/tests/table.rs` checks
  the units each table function counts, that `sort` stops with the limit's error at every limit
  below the one it needs, that `concat`, `pack`, and `unpack` stop at the memory limit, and that a
  sort against McIlroy's adversary (a comparator that orders the elements as the sort asks, to make
  each partition as uneven as it can) draws its pivots from the state's seed. Since M3.15,
  `crates/stdlib/tests/collections.rs` checks the units each function of the `list`, `tuple`, and
  `set` libraries and `string.join` counts, by bisection, and that `sort` and `join` stop at the
  memory limit before their work, and `crates/vm/tests/library.rs` checks the units and room that
  the text of a collection takes. Since M3.7, `crates/stdlib/tests/math.rs` checks that `min` and
  `max` count a unit for each argument after the first and the other math functions none, and
  `crates/stdlib/tests/utf8.rs` the units each `utf8` function counts, a long run of continuation
  bytes among them, by bisection. Since M3.8, `crates/stdlib/tests/coroutine.rs` checks that the
  `coroutine` functions count no units of their own, and `hostile_sandbox.rs` that a limit stops a
  coroutine that a script resumes. Since M3.9, `crates/stdlib/tests/io.rs` checks that each read
  counts a unit for each byte it reads and stops at the instruction limit, that a read makes room
  for what it reads before it reads, and that `dofile` and `loadfile` stop at the memory limit
  both in reading a chunk and in compiling it, and `crates/stdlib/tests/os.rs` checks the unit
  `os.date` counts for each byte it writes and the room it makes for them. Since M3.10,
  `crates/stdlib/tests/package.rs` checks that a search stops at the instruction limit for the
  bytes it compares in a name and a path and makes of the files it tried, and at the memory limit
  before the names it makes, that a module's read stops at either limit and its compile at the
  memory limit, and that a long list of searchers stops at the instruction limit. Since M3.11,
  `crates/stdlib/tests/debug.rs` checks that a traceback, `getinfo` of levels and of a function,
  the reads and changes of locals, upvalues, hooks, and metatables, and the frame that a coroutine
  an error ended keeps stop with the limit's error at every instruction limit and every memory
  limit below the ones they need.
- Invariant 3: the allowlist test in `hostile_sandbox.rs`.
- Invariant 4: a property test on generated bit patterns, including every class of special value.
  Built in M3.4 as `crates/stdlib/tests/format.rs`: 20,000 floats made from random bits, subnormal
  numbers, numbers near both ends of the exponents, integers, and the special values with any sign
  and payload, and the ends of each class, each of which reads back, or prints its name.
- Invariant 5: `tests/extensions/object_ids.lua` prints the formats in the table above, and a
  test runs every conformance script and checks that no output contains `0x` followed by 12 or
  more hexadecimal digits. Built in M2.14: the conformance runner checks every conformance and
  extension script's output this way (ADR-0055). Since M3.4, `object_ids.lua` prints `%p` of each
  kind of object and of values with no address.
- Invariant 6: a test calls every library function with a numeric string where it takes a number,
  and with a number where it takes a string, and checks that each call raises the wrong-type error:
  `no_argument_converts_between_strings_and_numbers` in `crates/stdlib/tests/base.rs` for the base
  library, `no_string_function_converts_a_number_or_a_numeric_string` in
  `crates/stdlib/tests/string.rs` for the string library, and
  `no_table_function_converts_a_number_or_a_numeric_string` in `crates/stdlib/tests/table.rs` for
  the table library, and `no_math_function_converts_a_numeric_string` in
  `crates/stdlib/tests/math.rs` and `no_utf8_function_converts_a_number_or_a_numeric_string` in
  `crates/stdlib/tests/utf8.rs` for the `math` and `utf8` libraries. Since M3.9,
  `tests/extensions/files.lua` passes a number to each `io` and `os` function that takes a name, a
  mode, a format, a command, a locale, or an option, and a numeral or a float to each that takes
  an integer, `os.time`'s fields among them.
- Invariant 7: `tests/extensions/format.lua` formats numbers and strings with each part of the
  mini-language, against output written from Python's documentation of it. Built in M3.4: Python
  3.12 printed the same lines for the script's first part, its f-strings down to NaN, on
  2026-12-05, and the rest checks Lunaferra's own rules and each error's message. Unit tests in
  `crates/vm/src/format.rs` check each rule and error with the results CPython 3.12 gives.
- Invariant 8: a property test, `unpack_reads_back_what_pack_writes` in
  `crates/stdlib/tests/pack.rs`, built in M3.5, packs and unpacks 2,000 generated formats from
  seed 0, with every option, byte order, and alignment, integers at the ends of their sizes, and
  floats of any bits, NaNs among them for `d` and `n`, read from 0, from a later position, and from
  a negative one. Unit tests in `crates/stdlib/src/pack.rs` check the reading of each option and
  setting, and each format error.
- Invariant 9: `sort_is_stable_by_lt_or_by_key_and_reverses_on_request` in
  `crates/stdlib/tests/collections.rs`, built in M3.15, sorts 50 tuples by a key with five values
  and checks the order Rust's stable sort gives, and sorts by key in reverse, where equal keys keep
  their order; `tests/extensions/collections.lua` prints the same for a list of words. The other
  tests in `collections.rs` check each function's outcomes and errors, an `__eq` that changes the
  list it searches, a `key` or `__lt` that changes or reads the list it sorts, and that every
  function releases each value it counts, and `collections.lua` prints the results and errors of
  each function against output written from this spec.
