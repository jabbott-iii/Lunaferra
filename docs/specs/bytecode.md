# Subsystem: `lunaferra-bytecode`

`lunaferra-bytecode` defines the instructions Lunaferra's compiler emits and its VM runs, the
function prototypes that hold them, the binary format of precompiled chunks, and the verifier that
checks a chunk before it runs. The format is Lunaferra's own, and chunks compiled by PUC-Rio's
`luac` don't load (ADR-0010: Lunaferra's own register bytecode, with every precompiled chunk
verified). It lands in M2.1; the chunk format and the verifier land in M3.12.

## Why a register bytecode of Lunaferra's own

A register machine names its operands by slot in the function's frame, as PUC-Rio Lua's has since
5.0, so `a = b + c` is one instruction instead of the four a stack machine needs. Lunaferra keeps
that design but not PUC-Rio's encoding: its VM needs instructions PUC-Rio lacks, for function-wide
locals, collections, f-strings, and Python's operators, and later for strict arity checks and
classes, and PUC-Rio's format changes with each release. A precompiled chunk can come from
anywhere, so the verifier treats it as hostile.

## Instructions

Each instruction is a 32-bit word with an 8-bit opcode. The other 24 bits hold operands in one of
these forms:

| Form | Fields |
| :- | :- |
| `ABC` | three 8-bit operands: usually a destination register and two sources |
| `ABx` | an 8-bit register and a 16-bit unsigned operand, such as a constant index |
| `AsBx` | an 8-bit register and a 16-bit signed operand, a small number |
| `sJ` | a 24-bit signed jump offset |
| `Ax` | a 24-bit unsigned operand, the one an `EXTRA` word holds |

Built in M2.1 as described here, as the `Instruction` type, whose `encode` packs an instruction
into its word and whose `decode` unpacks one:

- The opcode is the word's low byte. The operands fill the other three bytes in order: `A` is bits
  8–15, `B` bits 16–23, and `C` bits 24–31. A 16-bit operand takes the bytes of `B` and `C`, and a
  24-bit one all three, lowest byte first. A signed operand is in two's complement, so `sB` and
  `sC` hold -128 to 127, `sBx` -32,768 to 32,767, and `sJ` -8,388,608 to 8,388,607.
- An instruction that needs a wider operand is followed by an `EXTRA` word: `LOADKX` and `SETLIST`
  always are, and no other instruction is.
- Every operand that an opcode doesn't use is 0, and a flag `k` is 0 or 1, so each instruction has
  exactly one word. `decode` refuses every other word with an error.
- The opcodes take the bytes 0 to 92, in the order of the tables below. Bytes 93 to 127 are free
  for opcodes that later tasks add. Bytes 128 to 255 are kept for the specialized forms of
  ADR-0031 (instructions specialized in place), which exist only inside a state (M5.10), so no
  chunk can hold one.

The tables give each opcode's operands and its effect in this notation:

- `R[x]` is register `x` of the running function's frame, `K[x]` the prototype's constant at index
  `x`, and `U[x]` the function's upvalue `x`: a local variable of an enclosing function, which the
  closure captured.
- "The top" is the register after the last value that the latest `CALL`, `VARARG`, or `VARARGTAB`
  with a count of 0 wrote, so an operand of 0 that means "up to the top" takes every one of them.
- "Skip the next instruction" means go on at the instruction after it. A jump's offset counts from
  the instruction after the jump, so a `JMP` of 0 does nothing and a `JMP` of -1 jumps to itself.

### Moves and loads

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 0 | `MOVE` | ABC | `A B` | `R[A] := R[B]` |
| 1 | `LOADI` | AsBx | `A sBx` | `R[A] := sBx`, an integer |
| 2 | `LOADF` | AsBx | `A sBx` | `R[A] := sBx`, as a float |
| 3 | `LOADK` | ABx | `A Bx` | `R[A] := K[Bx]` |
| 4 | `LOADKX` | ABC | `A` | `R[A] := K[Ax]`, with `Ax` from the `EXTRA` word after it |
| 5 | `LOADFALSE` | ABC | `A` | `R[A] := false` |
| 6 | `LFALSESKIP` | ABC | `A` | `R[A] := false`, then skip the next instruction |
| 7 | `LOADTRUE` | ABC | `A` | `R[A] := true` |
| 8 | `LOADNIL` | ABC | `A B` | `R[A], ..., R[A+B-1] := nil` |

`B` in `LOADNIL` is the number of registers, where PUC-Rio's is one fewer.

### Function-wide locals and global declarations

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 9 | `UNASSIGN` | ABC | `A B` | Mark `R[A], ..., R[A+B-1]` as function-wide locals not yet assigned |
| 10 | `CHECKASSIGNED` | ABx | `A Bx` | If `R[A]` isn't assigned yet, raise `local 'x' read before assignment`, where `x` is `K[Bx-1]` |
| 11 | `CHECKGLOBAL` | ABx | `A Bx` | If `R[A]` isn't `nil`, raise `global 'x' already defined`, where `x` is `K[Bx-1]` |

- A function-wide local starts out unassigned, which differs from `nil`, because assigning `nil`
  counts as assigning it ([`language.md`](language.md#scoping-adr-0025)). The compiler emits
  `CHECKASSIGNED` after each read it can't prove comes after an assignment, of the local's register
  or of the upvalue that captures it ([`compiler.md`](compiler.md#name-resolution)).
- `CHECKGLOBAL` is Lua 5.5's `ERRNNIL`, which PUC-Rio Lua 5.5.1 runs before `global x = 1` and
  `global function x` assign a global, so neither replaces a global that already has a value.
- In both, `Bx` of 0 means the name's index among the constants doesn't fit in 16 bits, and the
  message names `?`, as Lua 5.5's does.

### Upvalues and the running function

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 12 | `GETUPVAL` | ABC | `A B` | `R[A] := U[B]` |
| 13 | `SETUPVAL` | ABC | `A B` | `U[B] := R[A]` |
| 14 | `SELF` | ABC | `A` | `R[A] :=` the running closure |

`SELF` loads the running closure, so a function that calls itself needs no upvalue for its own name
([`compiler.md`](compiler.md#self-recursion)). PUC-Rio's `SELF`, which looks up a method, is
`METHOD` here. The code names `SELF` `Opcode::LoadSelf`, because `Self` is a keyword in Rust.

### Tables and globals

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 15 | `GETTABUP` | ABC | `A B C` | `R[A] := U[B][K[C]]`, where `K[C]` is a string |
| 16 | `GETTABLE` | ABC | `A B C` | `R[A] := R[B][R[C]]` |
| 17 | `GETI` | ABC | `A B sC` | `R[A] := R[B][sC]` |
| 18 | `GETFIELD` | ABC | `A B C` | `R[A] := R[B][K[C]]`, where `K[C]` is a string |
| 19 | `SETTABUP` | ABC | `A B C` | `U[A][K[B]] := R[C]`, where `K[B]` is a string |
| 20 | `SETTABLE` | ABC | `A B C` | `R[A][R[B]] := R[C]` |
| 21 | `SETI` | ABC | `A sB C` | `R[A][sB] := R[C]` |
| 22 | `SETFIELD` | ABC | `A B C` | `R[A][K[B]] := R[C]`, where `K[B]` is a string |
| 23 | `METHOD` | ABC | `A B C` | `R[A+1] := R[B]`, then `R[A] := R[B][K[C]]`, where `K[C]` is a string |

- A global is a field of the `_ENV` upvalue, so `GETTABUP` and `SETTABUP` read and write globals.
- `GETI` and `SETI` take a signed index, so `xs[-1]`, a list's last value, needs no constant.
- Indexing a list or a tuple uses the same instructions as indexing a table.
- A value assigned is always in a register: PUC-Rio's flag that lets `C` name a constant instead
  has no room in a word whose operands fill all 24 bits.

### Constructors

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 24 | `NEWTABLE` | ABC | `A B C` | `R[A] :=` a new table with room for `B` positional fields and `C` others |
| 25 | `SETLIST` | ABC | `A B` | `R[A][Ax+i] := R[A+1+i]` for each `i` from 0 to `B-1`, with `Ax` from the `EXTRA` word after it; `B` of 0 stores every register up to the top |
| 26 | `NEWLIST` | ABx | `A Bx` | `R[A] :=` a new empty list with room for `Bx` values |
| 27 | `APPEND` | ABC | `A B` | Append `R[A+1], ..., R[A+B]` to the list in `R[A]`; `B` of 0 appends every register up to the top |
| 28 | `TUPLE` | ABC | `A` | `R[A] :=` a tuple of the values of the list in `R[A]` |

A table constructor stores its positional fields in batches with `SETLIST`, and a list literal
appends its values in batches with `APPEND`. A tuple can't change once it exists, so a tuple
literal builds a list and `TUPLE` turns it into a tuple; the list was just made, so the VM can move
its values instead of copying them. The room that `NEWTABLE` and `NEWLIST` ask for is only a hint:
a larger constructor asks for the most its operands hold, and the collection grows as it fills.

### Operators

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 29 | `ADD` | ABC | `A B C` | `R[A] := R[B] + R[C]` |
| 30 | `SUB` | ABC | `A B C` | `R[A] := R[B] - R[C]` |
| 31 | `MUL` | ABC | `A B C` | `R[A] := R[B] * R[C]` |
| 32 | `MOD` | ABC | `A B C` | `R[A] := R[B] % R[C]` |
| 33 | `POW` | ABC | `A B C` | `R[A] := R[B] ** R[C]` |
| 34 | `DIV` | ABC | `A B C` | `R[A] := R[B] / R[C]` |
| 35 | `IDIV` | ABC | `A B C` | `R[A] := R[B] // R[C]` |
| 36 | `BAND` | ABC | `A B C` | `R[A] := R[B] & R[C]` |
| 37 | `BOR` | ABC | `A B C` | `R[A] := R[B] \| R[C]` |
| 38 | `BXOR` | ABC | `A B C` | `R[A] := R[B] ^ R[C]` |
| 39 | `SHL` | ABC | `A B C` | `R[A] := R[B] << R[C]` |
| 40 | `SHR` | ABC | `A B C` | `R[A] := R[B] >> R[C]` |
| 41 | `ADDK` | ABC | `A B C` | `R[A] := R[B] + K[C]` |
| 42 | `SUBK` | ABC | `A B C` | `R[A] := R[B] - K[C]` |
| 43 | `MULK` | ABC | `A B C` | `R[A] := R[B] * K[C]` |
| 44 | `MODK` | ABC | `A B C` | `R[A] := R[B] % K[C]` |
| 45 | `POWK` | ABC | `A B C` | `R[A] := R[B] ** K[C]` |
| 46 | `DIVK` | ABC | `A B C` | `R[A] := R[B] / K[C]` |
| 47 | `IDIVK` | ABC | `A B C` | `R[A] := R[B] // K[C]` |
| 48 | `BANDK` | ABC | `A B C` | `R[A] := R[B] & K[C]` |
| 49 | `BORK` | ABC | `A B C` | `R[A] := R[B] \| K[C]` |
| 50 | `BXORK` | ABC | `A B C` | `R[A] := R[B] ^ K[C]` |
| 51 | `SHLK` | ABC | `A B C` | `R[A] := R[B] << K[C]` |
| 52 | `SHRK` | ABC | `A B C` | `R[A] := R[B] >> K[C]` |
| 53 | `ADDI` | ABC | `A B sC` | `R[A] := R[B] + sC` |
| 54 | `UNM` | ABC | `A B` | `R[A] := -R[B]` |
| 55 | `PLUS` | ABC | `A B` | `R[A] := +R[B]` |
| 56 | `BNOT` | ABC | `A B` | `R[A] := ~R[B]` |
| 57 | `NOT` | ABC | `A B` | `R[A] := not R[B]` |
| 58 | `LEN` | ABC | `A B` | `R[A] := #R[B]` |

- Each operator means what [`language.md`](language.md#meanings) says, metamethods included.
  `ADD` adds numbers, joins strings, lists, and tuples, and calls `__add` for anything else, and
  `NOT` tests truth as [`language.md`](language.md#truth-adr-0025) defines it. An operator calls its
  metamethod itself, so nothing follows it the way PUC-Rio's `MMBIN` follows its operators.
- A constant operand is always on the right. Any constant may be one, so `s + "!"` is an `ADDK`;
  the left operand of `"x" + s` goes in a register first, because `+` doesn't commute on strings or
  metamethods.
- `ADDI` adds a small integer, as in `i + 1`. `i - 1` is a `SUBK`, not an `ADDI` of -1, which would
  call `__add` where the script asked for `__sub`.

### f-strings

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 59 | `REPR` | ABC | `A B` | `R[A] :=` the string that a field's `!r` writes for `R[B]` |
| 60 | `FORMAT` | ABC | `A B C` | `R[A] :=` the string that a field writes for `R[B]` with the format spec in `R[C]` |
| 61 | `JOIN` | ABC | `A B` | `R[A] :=` the strings that `tostring` gives for `R[A], ..., R[A+B-1]`, joined into one |

An f-string puts its parts in consecutive registers, from left to right: each stretch of text as a
string constant, and each field's value, through `REPR` when the field asks for `!r` and through
`FORMAT` when it has a spec ([`language.md`](language.md#formatted-string-literals-adr-0025)). One
`JOIN` then makes the f-string's one string from all the parts. A field with no `!r` and no spec,
which writes `tostring` of its value, needs no instruction of its own when it is the last field;
one that another field follows gets a `JOIN` of its register alone, so that it becomes its text
when it is evaluated, before the next field (ADR-0061: each field is written when it is
evaluated). A `JOIN` of one string leaves it as it is. An f-string with more parts than
the registers left free allow joins them in batches, each `JOIN` writing into the first part's
register, which the next batch starts from ([`compiler.md`](compiler.md#registers)).

### Jumps and tests

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 62 | `JMP` | sJ | `sJ` | Jump `sJ` instructions |
| 63 | `EQ` | ABC | `A B k` | If `(R[A] == R[B]) != k`, skip the next instruction |
| 64 | `LT` | ABC | `A B k` | If `(R[A] < R[B]) != k`, skip the next instruction |
| 65 | `LE` | ABC | `A B k` | If `(R[A] <= R[B]) != k`, skip the next instruction |
| 66 | `EQK` | ABC | `A B k` | If `(R[A] == K[B]) != k`, skip the next instruction |
| 67 | `EQI` | ABC | `A sB k` | If `(R[A] == sB) != k`, skip the next instruction |
| 68 | `LTI` | ABC | `A sB k` | If `(R[A] < sB) != k`, skip the next instruction |
| 69 | `LEI` | ABC | `A sB k` | If `(R[A] <= sB) != k`, skip the next instruction |
| 70 | `GTI` | ABC | `A sB k` | If `(R[A] > sB) != k`, skip the next instruction |
| 71 | `GEI` | ABC | `A sB k` | If `(R[A] >= sB) != k`, skip the next instruction |
| 72 | `IN` | ABC | `A B k` | If `(R[A] in R[B]) != k`, skip the next instruction |
| 73 | `IS` | ABC | `A B k` | If `(R[A] is R[B]) != k`, skip the next instruction |
| 74 | `TEST` | ABC | `A k` | If the truth of `R[A]` isn't `k`, skip the next instruction |
| 75 | `TESTSET` | ABC | `A B k` | If the truth of `R[B]` isn't `k`, skip the next instruction; otherwise `R[A] := R[B]` |

- A test is followed by a `JMP`, which runs when the test's result is `k`, as in PUC-Rio's
  bytecode. A comparison used as a value, as in `x = a < b`, jumps over an `LFALSESKIP` to a
  `LOADTRUE`.
- `k` of 0 gives the negated tests: `!=`, `not in`, and `is not`. `a > b` and `a >= b` on two
  registers are `LT` and `LE` with the operands swapped.
- `x is c` for a constant `c` is an `EQK`: a constant is never a table, a userdata, or a collection,
  so `==` and `is` agree on it.
- `TEST` and `TESTSET` test truth as [`language.md`](language.md#truth-adr-0025) defines it, and
  `TESTSET` keeps the value that `and` and `or` return.

### Calls and returns

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 76 | `CALL` | ABC | `A B C` | `R[A], ..., R[A+C-2] := R[A](R[A+1], ..., R[A+B-1])` |
| 77 | `TAILCALL` | ABC | `A B` | `return R[A](R[A+1], ..., R[A+B-1])`, in the running function's frame |
| 78 | `RETURN` | ABC | `A B` | `return R[A], ..., R[A+B-2]` |
| 79 | `RETURN0` | ABC | none | `return` |
| 80 | `RETURN1` | ABC | `A` | `return R[A]` |

- `B` of 0 passes or returns every register up to the top, and `C` of 0 keeps every result and sets
  the top after the last.
- Each return closes the frame's open upvalues and `<close>` variables first. The VM knows which
  are open, so a return needs no flag for them, as PUC-Rio's `k` is.
- The compiler emits no `TAILCALL` in a block with a `<close>` variable, as PUC-Rio's doesn't,
  because the variable must close after the call returns.

### Varargs

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 81 | `VARARG` | ABC | `A C` | `R[A], ..., R[A+C-2] :=` the call's extra arguments |
| 82 | `VARARGTAB` | ABC | `A B C` | `R[A], ..., R[A+C-2] := R[B][0], ..., R[B][n-1]`, where `R[B]` is the vararg table and `n` its field `n` |
| 83 | `VARARGPACK` | ABC | `A` | `R[A] :=` a new vararg table: the extra arguments at 0 to `n-1`, and their count `n` in the field `n` |

- `C` of 0 copies every value and sets the top after the last.
- A function with a named `...`, such as `function f(...args)`, starts with a `VARARGPACK` into the
  register of `args`, and its `...` is a `VARARGTAB` that reads that table, so `...` shows the
  writes the function makes to it, as in Lua 5.5. When the table's field `n` isn't an integer
  from 0 to 1,073,741,823, `...` raises `vararg table has no proper 'n'`, as PUC-Rio Lua 5.5.1's
  `getnumargs` does (M2.8).
- The VM sets up a vararg function's frame when it calls it, from the prototype's `is_vararg`, so
  there is no `VARARGPREP`.

### Loops

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 84 | `FORPREP` | ABx | `A Bx` | Check the start, stop, and step in `R[A]`, `R[A+1]`, and `R[A+2]`; if the loop makes no pass, jump `Bx+1`, past its `FORLOOP`, and otherwise keep the loop's state in `R[A]` and `R[A+1]`, and `R[A+2] :=` the first value |
| 85 | `FORLOOP` | ABx | `A Bx` | Step; if the loop makes another pass, `R[A+2] :=` the next value, and jump back `Bx` |
| 86 | `TFORPREP` | ABx | `A Bx` | Swap `R[A+2]` and `R[A+3]`, the control value and the closing value; mark the closing value, now in `R[A+2]`, as a `<close>` variable; and jump `Bx`, to the `TFORCALL` |
| 87 | `TFORCALL` | ABC | `A C` | `R[A+3], ..., R[A+2+C] := R[A](R[A+1], R[A+3])` |
| 88 | `TFORLOOP` | ABx | `A Bx` | If `R[A+3]` isn't `nil`, jump back `Bx` |

- A numeric `for` stops before its end, and a step of 0 raises an error
  ([`language.md`](language.md#indexes-and-ranges-adr-0023)). `FORPREP` computes an integer loop's
  number of passes before the first, so the variable never overflows.
- The loops lay out their registers as PUC-Rio Lua 5.5.1's do, with one register of state fewer
  than PUC-Rio Lua 5.4's, so a loop's registers and its locals are the ones `luac -l` shows, and
  nested loops reach the limit of 200 local variables where PUC-Rio's do.
- The compiler puts a numeric loop's start, stop, and step in `R[A]`, `R[A+1]`, and `R[A+2]`, as
  the source gives them, and reads `R[A+2]` as the loop's variable once `FORPREP` has run. A
  loop's variable is read-only ([`language.md`](language.md#the-lua-55-baseline)), so only
  `FORPREP` and `FORLOOP` write it. Between passes, `R[A]` and `R[A+1]` hold the loop's state, as
  PUC-Rio Lua 5.5.1's `forprep` keeps it: for an integer loop, the number of passes left after
  this one and the step; for a float loop, the stop and the step. So a body that changes its
  variable through `debug.setlocal` changes the values of the passes after it, and for a float
  loop their number too, as in PUC-Rio. M2.8 built both instructions on this layout, as
  [`vm.md`](vm.md#the-interpreter) describes.
- A generic `for`'s values are its iterator, its state, its control value, and its closing value,
  in `R[A]` to `R[A+3]`. `TFORPREP` swaps the last two, as PUC-Rio Lua 5.5.1's does, so the
  closing value sits in `R[A+2]` for the whole loop, and the loop's variables take `R[A+3]` on,
  the first of them the control value. `TFORCALL` may copy the iterator, the state, and the control value to
  `R[A+3]` to `R[A+5]` to call the iterator, as PUC-Rio's does, so the compiler keeps those
  registers in the frame even for a loop with one variable.
- A generic `for` over a list, a tuple, or a set visits its values, `nil` included
  ([`language.md`](language.md#lists-tuples-and-sets-adr-0025)), so it can't stop at the first
  `nil` as `TFORLOOP` does. M2.18 runs such a loop in these instructions, with no opcode of its own
  (ADR-0050: loops over collections in the `TFOR` instructions): when `R[A]` is a list or a tuple,
  `TFORPREP` puts the position 0 in `R[A+1]`, `TFORCALL` puts the element at the position in
  `R[A+3]` and `nil` in the loop's other variables, and moves the position on, or puts `nil` in
  `R[A+1]` past the last element, and `TFORLOOP` jumps back while `R[A+1]` isn't `nil`. When `R[A]`
  is a set, `TFORCALL` puts the member after `R[A+3]` there, as `next` gives a table's keys, and
  `TFORLOOP` tests `R[A+3]` as for any iterator. [`vm.md`](vm.md#lists-tuples-and-sets) describes
  the rest.

### Closures and `<close>` variables

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 89 | `CLOSURE` | ABx | `A Bx` | `R[A] :=` a new closure of the prototype's child `Bx` |
| 90 | `CLOSE` | ABC | `A` | Close every upvalue and `<close>` variable from `R[A]` up |
| 91 | `TBC` | ABC | `A` | Mark `R[A]` as a `<close>` variable |

### The wider operand

| Byte | Opcode | Form | Operands | Effect |
| :- | :- | :- | :- | :- |
| 92 | `EXTRA` | Ax | `Ax` | Nothing of its own: `Ax` is the wider operand of the `LOADKX` or `SETLIST` before it |

### Opcodes still to come

Two of the language's extensions rest on decision records that are still proposed, so on
2026-11-30 the owner chose to leave their opcodes to the tasks that build them, which take bytes
from 93 on:

- `ARITY`, strict mode's check of a call's argument count (ADR-0008: strict mode with `--!strict`
  or a host option), in M4.7, with the prototype's count of optional parameters.
- Class construction and field access by slot (ADR-0007: classes with a fixed field layout), in
  M4.5.

### What PUC-Rio Lua 5.5.1's set has that this one doesn't

- `CONCAT`, because `..` is gone and `+` joins strings.
- `MMBIN`, `MMBINI`, and `MMBINK`, because each operator calls its own metamethod.
- `SHLI` and `SHRI`, because `SHLK` and `SHRK` take the shift count as a constant.
- `VARARGPREP`, because the VM sets up a vararg frame when it calls the function.
- `GETVARG`, which reads a field of a vararg table that Lua 5.5 builds only when it must. Lunaferra
  always builds the table of a named `...`, and indexes it with the table instructions.

### Limits that the operands set

The operands' widths bound what one prototype can hold and how far its code can jump:

| What | The operands reach |
| :- | :- |
| Registers in a frame, `max_registers` | 255 |
| Upvalues of a function | 256 |
| Constants, by `LOADK` | 65,536 |
| Constants, by `LOADKX` and its `EXTRA` | 16,777,216 |
| Constants, by a `B` or `C` operand | the first 256 |
| Children of a prototype, by `CLOSURE` | 65,536 |
| Instructions a `JMP` jumps | 8,388,608 back, 8,388,607 ahead |
| Instructions a loop's `FORLOOP`, `TFORPREP`, or `TFORLOOP` jumps | 65,535, and `FORPREP` 65,536 |
| Position where a batch of `SETLIST` starts | 16,777,215 |

The compiler stays within these limits, and loads a constant that a `B` or `C` operand can't reach
into a register first. Where a source needs more, it raises an error, such as PUC-Rio's
`control structure too long` for a jump; where PUC-Rio Lua 5.5.1's own limit is lower, such as its
255 upvalues, Lunaferra keeps PUC-Rio's limit and message. M2.5, M2.6, and M2.7 record each one.
M2.5 records the upvalues': a function's 256th upvalue is
`too many upvalues (limit is 255) in function at line N near 'x'`, as
[`compiler.md`](compiler.md#compile-errors) gives it.

M2.6 records the limits of the code an expression and a statement that stores values compile to,
and M2.7 those of the statements that control flow, each as
[`compiler.md`](compiler.md#compile-errors) gives its message:

- Registers: PUC-Rio's limit of 255, `too many registers (limit is 255)`, which is the operands'
  reach too.
- A `RETURN`'s `B` and a `CALL`'s `C` count one more than the values: PUC-Rio's limit,
  `too many returns (limit is 255)` and `too many multiple results (limit is 255)`, stops at 254
  values, which an 8-bit operand counts.
- Constants: 16,777,216, `too many constants (limit is 16777216)`, which only a source of more
  than 32 MB reaches.
- Children: 65,536, `too many functions (limit is 65536)`.
- Jumps: `control structure too long` past 8,388,607 instructions ahead or 8,388,608 back.
- Loops: a `FORLOOP` jumps back over the body and itself, and a `TFORLOOP` over the body, the
  `TFORCALL`, and itself, so a numeric loop's body holds at most 65,534 instructions and a generic
  loop's 65,533, past which the loop is `control structure too long`. PUC-Rio Lua 5.5.1's 17-bit
  `Bx` reaches twice as far.
- A table constructor holds at most 16,777,216 fields,
  `too many items in a constructor (limit is 16777216)`, so each batch of `SETLIST` starts at a
  position its `EXTRA` word holds. `NEWTABLE` asks for at most 255 values of each kind, and
  `NEWLIST` for at most 65,535, and a list, a tuple, and an f-string need no limit of their own:
  each appends or joins its values in batches, from registers it frees after each batch.

## Prototypes

Built in M2.1 as described here:

```rust
#[non_exhaustive]
pub struct Prototype {
    pub code: Vec<u32>,
    pub constants: Vec<Constant>,      // nil, booleans, integers, floats, strings
    pub children: Vec<Prototype>,      // nested functions
    pub upvalues: Vec<UpvalueDesc>,    // where each upvalue comes from
    pub params: u8,
    pub is_vararg: bool,
    pub max_registers: u8,
    pub debug: DebugInfo,              // source name, line and span of each instruction, locals
    pub hints: Vec<TypeHint>,          // JIT hints from type annotations (ADR-0006)
}
```

The code settled what the sketch left open:

- `optional_params` and `strict_arity`, which strict mode's arity checks need, come with `ARITY` in
  M4.7, as the owner chose on 2026-11-30.
- `Prototype` and `DebugInfo` may gain fields, so another crate builds each from its `default` and
  sets the fields.
- A `Constant` is `Nil`, `Boolean`, `Integer`, `Float`, or `String`, which holds any bytes. Two
  constants are equal when they have the same kind and value, with floats compared by their bits,
  so `0.0` and `-0.0` are two constants and a NaN equals itself. That makes `Constant` usable as
  the key of a map, which a compiler needs to keep one copy of each constant.
- An `UpvalueDesc` is `Register(r)`, a register of the enclosing function that the closure
  captures, or `Upvalue(u)`, one of the enclosing function's own upvalues, which it shares.
- `DebugInfo` holds the chunk's name, as any bytes, as `load` was given it; the line and the span
  of each word of code, a span being a `ByteRange` of byte offsets into the source, which the
  compiler records as [`compiler.md`](compiler.md#spans) lists (M2.20); each `LocalVar`, with its name, its register, and the range of code
  where the register holds it; the name of each upvalue; and the lines the function starts and
  ends on, as PUC-Rio Lua 5.5.1's parser counts them, which `debug.getinfo` gives as `linedefined`
  and `lastlinedefined`, 0 for a main chunk; and, for a function whose code has a `SELF`, the name
  of the local function its running closure is, which error messages and `debug.getinfo` give as
  an upvalue's, as PUC-Rio names the upvalue it reads in its place (M3.11). M3.12 settles which
  parts a chunk that `string.dump` strips keeps.
- A `TypeHint` gives a register a `HintType` over a range of code. M4.3, which has the compiler
  record hints, settles which annotations become hints.
- A prototype holds its children, so cloning, comparing, and dropping one recurse once for each
  level of nesting. The parser's limit of 197 levels bounds that for compiled code, and the chunk
  reader of M3.12 must bound it for a loaded chunk.

## Chunk format

A precompiled chunk starts with the bytes `\x1bLunaferra`, then a format version, then the main
prototype, written depth first. Every integer is little-endian on every platform; every count is
checked against the bytes left before anything is allocated, so a chunk can't ask for more memory
than its own length justifies.

## Verifier

The verifier runs on every chunk `load` reads in binary mode, before any of it runs. It checks:

- every register operand is below the prototype's `max_registers`;
- every constant, upvalue, and child index exists;
- every jump lands on an instruction inside the function, and never in the middle of an
  instruction and its `EXTRA` word;
- every opcode is defined, and an `EXTRA` word follows only instructions that take one;
- no opcode is one of the specialized forms that exist only inside a state (ADR-0031: instructions
  specialized in place);
- the code ends with a return on every path;
- the debug information has one line entry per instruction.

The JIT relies on these facts instead of checking them again (ADR-0013), so a hole in the verifier
is a memory-safety bug.

## Invariants

1. Every prototype the compiler emits passes the verifier.
2. Writing a prototype and reading it back gives an equal prototype.
3. The verifier rejects, with an error and never a panic, every chunk that breaks one of its rules.
4. Reading a chunk never allocates more than a fixed multiple of the chunk's length.
5. Every instruction encodes to exactly one word, and decoding that word gives back the
   instruction. Decoding any other word returns an error, never a panic.

## Tests

- Invariant 1: in debug builds, the compiler's tests run the verifier on every prototype they
  build, and so does the conformance runner.
- Invariant 2: a property test on prototypes compiled from generated programs.
- Invariant 3: hostile-input tests with one test per rule, each breaking exactly that rule, and the
  `chunk` fuzz target, which mutates valid chunks.
- Invariant 4: the `chunk` fuzz target runs under a counting allocator with a limit of 64 times the
  input's length.
- Invariant 5: `crates/bytecode/tests/instruction.rs` pins the word of one instruction of each
  opcode, and a property test decodes 20,000 words generated from seed 0, each to an instruction
  that encodes back to it or to the error its bytes call for. `crates/bytecode/tests/spec.rs` reads
  the tables above and checks that they list every opcode once, with its byte, its form, and the
  operands it uses, and that the words those operands allow are exactly the words that decode.
