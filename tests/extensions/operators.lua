-- Lunaferra's operators where they differ from Lua 5.5's (ADR-0023: Python's operators; ADR-0024:
-- the details they leave open; ADR-0047: `**` keeps the results of IEEE 754): integer powers,
-- NaN, XOR, shifts that keep the sign, unary `+`, chained comparisons, `in`, `is`, conditional
-- expressions, and f-strings. Lua 5.5 has no counterpart to compare with, so operators.out holds
-- the output written from the language spec's "Meanings". The conformance runner (M2.14) will
-- compare the two; until then, `crates/vm/tests/scripts.rs` runs this script through the VM. The
-- errors that only Lunaferra raises, such as `"10" + 1`, `1 / 0`, `1 << -1`, and `3.0 | 1`, are
-- checked by the VM's tests, in `crates/vm/tests/operators.rs` and `crates/vm/tests/errors.rs`.

-- `**` gives an integer for two integers when the exponent isn't negative, wrapping around as `*`
-- does, and groups from the right.
print(2 ** 10, 3 ** 0, (-2) ** 3, 2 ** 63, 2 ** 64, 10 ** 18, 7 ** 2 ** 2)

-- Any other pair gives a float, with the results of IEEE 754: zero to a negative power is inf.
print(2 ** -1, 2.0 ** 2, 2 ** 0.5 == 2.0 ** 0.5, 0 ** -1, 0 ** -2, (-0.0) ** -1, 10 ** 400.0)

-- Every NaN prints as nan, equals nothing, and orders with nothing.
local nan = 1e309 - 1e309
print(nan, -nan, (-8.0) ** 0.5, nan == nan, nan != nan, nan < 1, nan >= nan, 1e309 * 0)

-- `+` joins two strings.
print("ab" + "cd", "" + "x" + "", "n = " + tostring(3))

-- `^` is XOR, and `>>` keeps the sign. A shift of 64 or more gives 0, or -1 for `>>` of a
-- negative number.
print(5 ^ 3, -1 ^ 0, -8 >> 1, -1 >> 1, -8 >> 64, -8 << 1, 1 << 63 >> 63, 8 >> 64)

-- Unary `+` returns a number unchanged.
print(+3, +-2.5, -+4, +0x7fffffffffffffff)

-- Chained comparisons: `a < b < c` means `a < b and b < c`, with `b` evaluated once, and the chain
-- stops at the first comparison that is false.
local calls = 0
local function middle(v)
  nonlocal calls
  calls = calls + 1
  return v
end
print(1 < 2 < 3, 3 > 2 > 1, 1 < 3 < 2, 1 == 1.0 == 1, 1 < middle(2) <= 2, calls)
print(5 > middle(9) < middle(20), calls, 1 < 2 < 3 < 4 < 5, 1 < 2 > 1 != 0, "a" < "b" < "c")

-- `in` tests a table's keys, without metamethods, and plain text in a string.
local t = {10, 20, k = "v"}
print(0 in t, 1 in t, 2 in t, "k" in t, "v" in t, nil in t, 0.0 in t, 3 not in t)
print("b" in "abc", "bc" in "abc", "" in "", "ac" in "abc", "abcd" in "abc", "B" not in "abc")

-- `is` compares without metamethods: tables and functions by identity, other values by value.
local u = {}
print(u is u, u is {}, 1 is 1.0, "ab" is "a" + "b", nil is nil, nil is false, print is print)
print(u is not u, u is not {}, 1 is not 2)

-- A conditional expression evaluates its condition, then one branch.
print("yes" if 1 < 2 else "no", "yes" if 2 < 1 else "no", nil if true else 1, (1 if nil else 2) + 1)
print("never" if middle(false) else "once", calls)

-- `!=` is `not (a == b)`, and nothing converts between strings and numbers.
print(1 != 2, 1 != 1.0, "1" != 1, {} != {})

-- An f-string writes the text `tostring` gives for each field, and `!r` and `=` quote a string as
-- `string.format("%q")` does.
local name, n, ratio = "Ada", 3, 2.5
print(f"{name} has {n} items at {ratio}", f"{nil} {true} {false} {-0.0} {1e100} {n * ratio}")
print(f"{name!r}", f"{n!r}", f"{name=}", f"{'a\"b\\c'!r}", f"{'\0' + '1'!r}", f"{'\r\t'!r}")
print(f"{'line\nbreak'!r}", f"{{n}} is {n}", f"{name!s}", f"[{''}]")
