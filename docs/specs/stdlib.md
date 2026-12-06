# Subsystem: `lunaferra-stdlib`

`lunaferra-stdlib` implements Lua 5.5's standard libraries, §6 of the manual: the base library,
`coroutine`, `package`, `string`, `utf8`, `table`, `math`, `io`, `os`, and `debug`, and the `list`,
`tuple`, and `set` libraries and f-string formatting that Lunaferra adds (ADR-0025: f-strings,
locals by default, lists, tuples, and sets, and Python's truth). Positions count
from 0, ranges stop before their end, and no argument converts between strings and numbers
(ADR-0023: a language of its own, with Python's operators and 0-based indexes). Apart from those
changes, each function returns what PUC-Rio Lua 5.5.1 returns and raises the errors it raises,
word for word, except for the intended differences in [`memory.md`](memory.md) (`collectgarbage`)
and [`sandbox.md`](sandbox.md) (granted libraries, `os.exit`, and file access), and object IDs
where PUC-Rio prints addresses ([Object IDs in output](#object-ids-in-output)). Every function that
can run long counts its work against the instruction limit. M2.13 built the base library, M3.3 the
string library's functions from `byte` to `upper`, and the rest lands in M3.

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
| `string.unpack(fmt, s, pos)` | Reads from `pos`, and returns the next position after the values | `pos` is 0 |
| `table.insert(t, pos, v)` | Inserts at `pos`, from 0 to `#t` | Without `pos`, appends at `#t` |
| `table.remove(t, pos)` | Removes the element at `pos` | `pos` is `#t - 1` |
| `table.concat(t, sep, i, j)` and `table.unpack(t, i, j)` | Elements i to j − 1 | i is 0, j is `#t` |
| `table.move(a1, f, e, t, a2)` | Copies `a1[f]` to `a1[e - 1]` into `a2` from `a2[t]` on | `a2` is `a1` |
| `table.pack(...)` | Stores the arguments at 0 to n − 1, and n in the field `n` | |
| `utf8.codepoint(s, i, j)` and `utf8.len(s, i, j)` | Characters that start in bytes i to j − 1 | i is 0; j is i + 1 for `codepoint` and `#s` for `len` |
| `utf8.offset(s, n, i)` | The start and the end of character n, counting from byte i; n = 0 is the character that contains byte i, and a negative n counts back | i is 0 when n ≥ 0, and `#s` otherwise |
| `utf8.codes(s)` | Gives each character's 0-based byte position and its code point | |
| `math.random(m, n)` | An integer from m to n − 1; `math.random(n)` is from 0 to n − 1, and `math.random(0)` an integer whose bits are all random (ADR-0024) | |
| `debug.getlocal`, `setlocal`, `getupvalue`, `setupvalue`, `upvalueid`, and `upvaluejoin` | Locals and upvalues from 0; a negative number names a vararg, with -1 the first (ADR-0024) | |

Pattern capture numbers, stack levels, line numbers, `file:seek` offsets, and the fields of
`os.date` and `os.time` don't change: `%1` is still the first capture, and a month is still 1 to
12.

## Libraries

| Library | Notes |
| :- | :- |
| Base | `print` writes through the host's output sink, each argument's text as soon as it is made, as PUC-Rio's does, and the sink drops it when the host set none; `warn` joins its arguments into one warning for the host's warning sink, control messages such as `@on` included, which the host decides on; `load` and `loadfile` accept mode `"t"`, and `"b"` only when the host allows precompiled chunks; `collectgarbage` follows [`memory.md`](memory.md#collectgarbage); `_VERSION` is `"Lua 5.5"`; `assert` tests truth as [`language.md`](language.md#truth-adr-0025) defines it; `type` also returns `"list"`, `"tuple"`, and `"set"`; and `list`, `tuple`, `set`, and `format` are new |
| `coroutine` | Every function in §6.2, including `close` and `isyieldable` |
| `package` | `require`, which exists in every state and finds the host's modules first (ADR-0036: modules a host adds for `require`), and, in a package, resolves each name in that package's namespaces (ADR-0038, proposed: packages and modules; [`package.md`](package.md#names-in-require)), `package.loaded`, `package.preload`, `package.path`, `package.searchpath`, and a Lua searcher that reads files through the host's loader; `package.loadlib` returns `nil` and an error message, and `package.cpath` has no searcher (ADR-0017) |
| `string` | Patterns per §6.4.1, `format` with every conversion PUC-Rio supports, `pack`, `packsize`, and `unpack` with every format option, `dump` in Lunaferra's chunk format, and `join` (ADR-0026) |
| `utf8` | Every function, with Lua 5.5's `lax` argument and the end position from `utf8.offset` |
| `table` | `create`, `concat`, `insert`, `move`, `pack`, `remove`, `sort`, and `unpack`; `sort` uses PUC-Rio's algorithm, so equal elements end up in the same order and `invalid order function for sorting` is raised in the same cases |
| `math` | Every function IEEE 754 doesn't define exactly comes from `lunaferra-math`, with the same bits on every target (ADR-0027: six platforms, the same results everywhere); `math.random` uses xoshiro256**, seeded as PUC-Rio seeds it, so `math.randomseed(42)` gives the same sequence; `math.randomseed()` with no argument takes its seed from `RandomState`, or from the host's seed where the standard library has no source of randomness |
| `io` | File handles as userdata with `__close` and `__gc`, shown by their IDs; opened only under the file access policy |
| `os` | Time functions always, from the host's clock where the standard library has none, as on the web ([`lunaferra.md`](lunaferra.md)); the rest only when granted; `os.exit` returns an exit error to the host |
| `debug` | Every function in §6.10, working on Lunaferra's frames, locals, and upvalues; `upvalueid` returns an integer ID |

| `list`, `tuple`, and `set` | The methods of [Lists, tuples, and sets](#lists-tuples-and-sets) |

Built in M2.13 as `lunaferra_stdlib::open_base`, which puts the base library in a state, with every
base function but `dofile` and `loadfile`, which M3.9 builds under the file access policy, and
`list`, `tuple`, `set`, and `format`, which M3.15 and M3.4 build (ADR-0054); M2.14 built `set`
ahead of M3.15, as [Lists, tuples, and sets](#lists-tuples-and-sets) says (ADR-0055). The code
settled what the design left open:

- `load` compiles text with the VM's `Vm::load_text`. It reads no precompiled chunk until M3.12,
  which builds the chunk format: a chunk that starts with the byte 27, as a precompiled one does,
  gives `attempt to load a binary chunk (mode is 't')`, naming the mode it was given, `bt` by
  default, without its `b`. A reader's error, and `reader function must return a string` for a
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
- `pairs`, `ipairs`, `rawlen`, and `tostring` of a list, a tuple, or a set come with M3.15, which
  builds the collections' libraries.

Built in M3.3 as `lunaferra_stdlib::open_string`, which puts the string library in a state with
`string.byte` through `string.upper`, apart from `dump`, `format`, `pack`, `packsize`, `unpack`, and
`join`, which M3.12, M3.4, M3.5, and M3.15 build. It sets the table `string` in the table of globals
and in the registry's `_LOADED`, and gives strings a metatable whose `__index` is that table, so
`s:upper()` calls `string.upper(s)`, as PUC-Rio's `luaopen_string` does. The metatable has no
arithmetic metamethods, because no string converts to a number (ADR-0023). The code settled what
the design left open:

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
  The matcher stops when its steps would pass the work units left, so a backtracking pattern
  stops at the instruction limit. A function that builds a result in a buffer of its own makes
  room for the buffer under the memory limit first, as the heap's own allocations do
  ([`memory.md`](memory.md#schedule)).

## Lists, tuples, and sets

Each collection's methods live in its library, which its shared metatable's `__index` names, so
`xs:append(v)` calls `list.append(xs, v)`
([`language.md`](language.md#lists-tuples-and-sets-adr-0025)). The names and meanings are Python's,
and an argument Python passes by keyword, such as `reverse`, comes last by position. Positions count
from 0 and ranges stop before their end, as everywhere else. M3.15 settles each signature and
records it here.

| Library | Functions |
| :- | :- |
| `list` | `append`, `extend`, `insert`, `pop`, `remove`, `clear`, `index`, `count`, `sort`, `reverse`, `copy`, `slice`, `unpack` |
| `tuple` | `index`, `count`, `slice`, `unpack` |
| `set` | `add`, `remove`, `discard`, `pop`, `clear`, `copy`, `union`, `intersection`, `difference`, `symmetric_difference`, `issubset`, `issuperset`, `isdisjoint` |

- The base functions `list(c)`, `tuple(c)`, and `set(c)` build a collection from a list, a tuple, a
  set, or a table's sequence 0 to `#t - 1`, and an empty one with no argument. Built in M2.14 for
  `set` alone, ahead of M3.15, which builds `list` and `tuple` (ADR-0055: `set` built for the
  scripts that need it): `nil` or no argument gives an empty set, and a table's values are read
  without metamethods, as `rawlen` and `rawget` read them, which M3.15 settles for all three. Any
  other value raises `bad argument #1 to 'set' (list, tuple, set, or table expected, got number)`,
  and an element that can't be a member raises the error a set raises for it, such as
  `unhashable type: 'list'` or `table index is nil`.
- `pairs` and `ipairs` accept a list or a tuple and give its positions and values; `next`,
  `rawget`, and `rawset` take tables only. `#` and `rawlen` give a collection's length.
- `tostring` of a collection writes its elements as an f-string's `!r` does, as in `[1, "a"]`,
  `(1,)`, and `set([1, 2])`, and writes `...` where a collection holds itself (ADR-0026).
- `string.join(sep, c)` joins the strings in a collection, so `(", "):join(xs)` works as Python's
  `", ".join(xs)` does.
- The `table` library stays, for tables.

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
  raises an error, and so does a type that doesn't fit the value, such as `d` with a float. M3.4
  records each message here.
- Each byte a field produces counts as one work unit against the instruction limit, as
  `string.format`'s output does ([`sandbox.md`](sandbox.md#limits)).

## Number formatting

`tostring` on a float, `string.format` with `%a`, `%e`, `%f`, and `%g`, and `%q` all print the
exact characters PUC-Rio prints, which comes from the C library's `printf` on Linux. Lunaferra
formats floats itself, with exact decimal conversion so rounding matches in every case, including
subnormal numbers, `inf`, and `-inf`. Every NaN prints as `nan`, whatever its sign, because
processors give a new NaN different signs and the same script must print the same text on every
target (ADR-0028). PUC-Rio prints `-nan` for a NaN whose sign is set, so conformance
scripts don't print NaN. The VM gives the text `tostring` writes for a number, as
[`vm.md`](vm.md#number-to-string) describes.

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
- For a value with no address, such as `nil` or a number, `%p` prints what PUC-Rio Lua 5.5.1 prints,
  which M3.4 records here.

## Invariants

1. Every standard library function returns and raises what PUC-Rio Lua 5.5.1 does for the same
   arguments, once each position is moved to count from 0 and each range to stop before its end.
2. Every function that can run long stops at the instruction limit.
3. A library the host didn't grant has no function in the state.
4. Formatting any float with `%.17g` and reading it back with `tonumber` gives the same float.
5. No result of any library function contains a memory address.
6. No library function, apart from `print`, `tostring`, `tonumber`, `format`, and
   `string.format`'s `%s`, converts an argument between a string and a number.
7. For every value and spec that Python's `format` accepts for a number or string of the same
   value, `format` gives the string Python gives.

## Tests

- Invariant 1: one conformance script per library, `tests/conformance/string_format.lua` and so
  on, each with a Lua 5.5 reference twin that PUC-Rio runs
  ([`04-quality.md`](../04-quality.md#conformance-scripts)), with argument errors caught by `pcall`
  and printed. The positions and ranges in the table above are checked against output written from
  this spec in `tests/extensions/positions.lua`. Built in M3.3 for the string library as
  `tests/conformance/string.lua` and `tests/conformance/patterns.lua`, and the property test of
  `string.sub` in `crates/stdlib/tests/sub.rs`
  ([`language.md`](language.md#invariants), invariant 4).
- Invariant 2: the limit tests in [`sandbox.md`](sandbox.md#tests), and for the string library,
  `crates/stdlib/tests/string.rs`, which finds the least instruction limit each function runs
  within, by bisection, checks the units it counts for each byte, and checks that it stops at the
  instruction limit and at the memory limit before its work.
- Invariant 3: the allowlist test in `hostile_sandbox.rs`.
- Invariant 4: a property test on generated bit patterns, including every class of special value.
- Invariant 5: `tests/extensions/object_ids.lua` prints the formats in the table above, and a
  test runs every conformance script and checks that no output contains `0x` followed by 12 or
  more hexadecimal digits. Built in M2.14: the conformance runner checks every conformance and
  extension script's output this way (ADR-0055).
- Invariant 6: a test calls every library function with a numeric string where it takes a number,
  and with a number where it takes a string, and checks that each call raises the wrong-type error:
  `no_argument_converts_between_strings_and_numbers` in `crates/stdlib/tests/base.rs` for the base
  library, and `no_string_function_converts_a_number_or_a_numeric_string` in
  `crates/stdlib/tests/string.rs` for the string library.
- Invariant 7: `tests/extensions/format.lua` formats numbers and strings with each part of the
  mini-language, against output written from Python's documentation of it.
