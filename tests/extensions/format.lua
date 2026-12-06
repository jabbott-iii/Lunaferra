-- Formatting by Python's format specification mini-language, which an f-string field's spec and
-- the base function `format` use (ADR-0025: f-strings; ADR-0026: their details; ADR-0061: widths
-- count UTF-8 characters, errors use Python's words in lowercase, and each field is written when
-- it is evaluated), `__format`, and where `string.format` differs from PUC-Rio's: every NaN prints
-- as `nan` (ADR-0028), and no string stands in for a number, nor a float for an integer (ADR-0023,
-- ADR-0024). Lua 5.5 has no counterpart to compare with, so format.out holds the output written
-- from the standard library spec's "Formatted strings" and Python 3.12's documentation of the
-- mini-language, which the conformance runner compares with what this script prints. Python 3.12
-- prints the same lines for each `print` of an f-string in the first part, down to the NaN.

local nan = 1e309 - 1e309

-- fill and align: `<` left, `>` right, `^` centered with the odd space on the right, and `=` puts
-- the padding after the sign. Strings align left by default, and numbers right.
print(f"[{'ab':<6}][{'ab':>6}][{'ab':^6}][{'ab':^7}][{'ab':*^7}][{'ab':-<4}][{'ab':1}]")
print(f"[{42:<6}][{42:>6}][{42:^6}][{-42:=6}][{-42:0=6}][{42:_<6}][{-42:*=+7}]")
print(f"[{'ab':6}][{42:6}][{1.5:6}][{-1.5:6}]")

-- sign: `+` on every number, `-` on negative ones only, and a space before positive ones; `z`
-- turns a negative zero into zero after rounding.
print(f"[{1:+}][{-1:+}][{1:-}][{-1:-}][{1: }][{-1: }][{1.5:+}][{-0.0:+}][{0.0: }][{-2.5: }]")
print(f"[{-0.0:z}][{-0.0:zf}][{-0.001:z.2f}][{-0.001:.2f}][{-0.0:z.1e}][{-0.4:z.0f}][{0.0:z}]")

-- `#` adds a prefix to binary, octal, and hexadecimal, and keeps the point of a float; `0` pads
-- with zeros after the sign and the prefix.
print(f"{255:#x} {255:#X} {255:#o} {5:#b} {1.0:#.0f} {1.0:#g} {1:#.0e} {0:#x} {-255:#x}")
print(f"[{42:05}][{-42:05}][{1.5:08.3f}][{-1.5:08.3f}][{'ab':05}][{42:<05}][{255:#010x}][{-1.5:+010.2e}]")

-- `,` and `_` group by thousands, and `_` by four digits in binary, octal, and hexadecimal.
print(f"{1234567:,} {1234567:_} {-1234567:,d} {1234567.891:,.2f} {1234567.891:_.1f} {12345:010,}")
print(f"{255:_b} {65535:_x} {1234567:_o} {1e400:,} {123:,} {-1234.5:,}")

-- The types of integers: b, c, d, o, x, X, and n, which is d without a locale; and the types of
-- floats, which take integers too: e, E, f, F, g, G, n, and %.
print(f"{10:b} {65:c} {10:d} {8:o} {255:x} {255:X} {1234567:n} {-10:b} {9223372036854775807:x} {0:b} {9731:c}")
print(f"{1234.5678:e} {1234.5678:E} {1234.5678:f} {1234.5678:F} {1234.5678:g} {0.00001234:G} {1234.5678:n} {0.25:%}")
print(f"{1234.5678:.2e} {1234.5678:.2f} {1234.5678:.2g} {1234.5678:.10g} {0.125:.1%} {2.5:.0f} {3.5:.0f} {0.5:.0%}")
print(f"{42:.2f} {42:e} {42:%} {42:g} {-7:.1f} {1e16:g} {1e-5:g} {123456789:G}")

-- A precision with no type writes at most that many significant digits, with a point.
print(f"{1.0:.2} {1234.5:.2} {0.0001:.3} {1e-5:.3} {123456789.0:.3} {1.5:.0} {2.5:.0} {0.5:.0}")

-- The infinities and NaN, with any sign, take the flags but never zeros.
print(f"{1e400:f} {-1e400:F} {1e400:e} {-1e400:G} {1e400:%} {1e400:+} {1e400:010} {-1e400:<6}|")
print(f"{nan} {nan:f} {nan:+} {-nan:+e} {nan:010} {nan:%} {-nan:F} {nan:^7}|")

-- A precision cuts a string; widths, precisions, and fills count characters, so text that isn't
-- ASCII lines up as it does in Python.
print(f"{'abc':.2} {'abc':.0}|{'abc':5.1}|{'abc':>5.2}|{'abc':^6.3}|{'abc':s}")
print(f"[{'é':<3}][{'日本':>5}][{'ab':★^6}][{'éé':.1}][{'naïve':^9}]")

-- Lunaferra's own rules, which Python has no counterpart for, start here. A float field with no
-- type writes the digits tostring writes, so a field with no spec, which writes tostring's text,
-- writes what format(x) does; Python writes the shortest digits that read back instead.
print(f"{1e15} {1e15:>8} {format(1e15)} {0.1 + 0.2:<5} {format(1e100, '>8')}")

-- Each byte that doesn't start a UTF-8 sequence, or is left over from one, is a character of its
-- own, and a precision never cuts inside a sequence. string.format counts bytes, as C does.
print(#format("\xff", ">3"), #format("é", ">3"), #format("\xe6\x97", "<3"), format("日本語", ".2"))
print(string.format("[%5s]", "é"), f"[{'é':>5}]", string.format("[%.1s]", "日") == "[\xe6]")

-- `!s` and `!r` convert a field's value before its spec, and `=` writes the expression's text first.
local x = 3.14159
print(f"{x!r:>10}|{x=:>10}|{'ab'!r:>6}|{x=}|{x=:.2f}|{'s'=}|{x!s:<8}|")

-- A spec may hold fields of its own, and gives what format gives for the same spec.
local w, p = 9, 2
print(f"[{x:>{w}.{p}f}]", f"[{x:>{w}.{p}f}]" == "[" + format(x, f">{w}.{p}f") + "]")

-- format(value, spec) gives what a field with that spec writes, and format(value) what a field
-- with no spec writes, tostring's text; an empty spec gives tostring's text too, for any value
-- without `__format`.
print(format(42), format(-1.5), format("s"), format(nil), format(true), format(42, "x"), format(""))
local plain = {}
print(format(plain) == tostring(plain), format(plain, "") == f"{plain}", format(plain, "") == f"{plain:}")

-- `__format` formats a value that has it, with its spec, empty for a field with `:` and no spec;
-- a field without `:`, and format with no spec, write tostring's text, as `!s` does.
local custom = setmetatable({}, {
  __format = function(value, spec) return "<" + spec + ">" end,
  __tostring = function() return "T" end,
})
print(f"{custom}|{custom:}|{custom:>5}|{custom!r}|{custom=}|{custom!s:>3}|")
print(format(custom), format(custom, ""), format(custom, "abc"))

-- Each field is written when it is evaluated, left to right, so its `__tostring` and its side
-- effects run in the order a reader sees them.
local order = ""
local function mark(name)
  nonlocal order
  order = order + name
  return name
end
local noted = setmetatable({}, {__tostring = function() return mark("T") end})
print(f"{mark('a')}{mark('b'):>2}{mark('c')!r}{noted}{mark('d')}", order)

-- Each error a spec raises, in Python's words with a lowercase first letter, no final period,
-- and Lunaferra's type names.
local function show(spec, value)
  print(pcall(function() return format(value, spec) end))
end
show("d", 1.5)
show("f", "a")
show("abc", 1)
show(",_", 1)
show(",s", "a")
show("_c", 1)
show(".", 1.5)
show("99999999999999999999", 1)
show(".2", 1)
show("z", 1)
show("+", "a")
show(" ", "a")
show("#", "a")
show("z", "a")
show("=5", "a")
show("c", -1)
show("c", 1114112)
show("+c", 65)
show("#c", 65)
show(".2147483648", 1.5)

-- A spec on a value that isn't a number or a string, and has no `__format`, and a `__format` that
-- returns another value; format's spec must be a string.
local t = {}
print(pcall(function() return f"{t:>5}" end))
print(pcall(function() return f"{setmetatable({}, {__format = function() return 1 end}):x}" end))
print(pcall(format, 1, 2))
print(pcall(format))

-- string.format writes every NaN as nan, whatever its sign, with the flags of an infinity, and %q
-- writes PUC-Rio's (0/0).
print(string.format("%f %e %g %a %+f %5.1f| %-5G| %q", nan, -nan, nan, -nan, -nan, nan, -nan, nan))

-- string.format takes no numeric string for a number, nor a float for an integer, and its format
-- must be a string.
print(pcall(string.format, "%d", "1"))
print(pcall(string.format, "%5.1f", "1.5"))
print(pcall(string.format, "%x", 1.0))
print(pcall(string.format, "%c", 65.0))
print(pcall(string.format, 42))
