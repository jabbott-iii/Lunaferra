-- Truth by Python's rule (ADR-0025): `nil`, `false`, zeros, the empty string, and a table with no
-- entries and no metatable are false, and every other value is true, a NaN included, unless a
-- table's `__bool` says otherwise (ADR-0026). `places` tests a value in each place that tests
-- truth: `if`, `while`, `repeat`, `not`, `and`, `or`, and a conditional expression, and prints what
-- each decided. An empty list, tuple, or set is false too, and one that holds `nil` is true. Lua
-- 5.5 has no counterpart to compare with, so truth.out holds the output written from the language
-- spec's "Truth", which the conformance runner compares with what this script prints. `set` is the
-- base library's (ADR-0055).

local function places(name, v)
  local by_if = false
  if v then
    by_if = true
  end
  local by_while = false
  while v do
    by_while = true
    break
  end
  local passes = 0
  repeat
    passes = passes + 1
  until v or passes == 2
  local by_and = (v and "yes") == "yes"
  local by_or = (v or "no") != "no"
  print(name, by_if, by_while, passes == 1, not v, by_and, by_or, true if v else false)
end

local nan = 1e309 - 1e309
local emptied = {1}
emptied[0] = nil
places("nil", nil)
places("false", false)
places("true", true)
places("0", 0)
places("1", 1)
places("-1", -1)
places("0.0", 0.0)
places("-0.0", -0.0)
places("0.5", 0.5)
places("nan", nan)
places("inf", 1e309)
places("empty string", "")
places("string", "a")
places("string of a zero", "0")
places("empty table", {})
places("table", {0})
places("table of false", {k = false})
places("table of nil", {nil})
places("emptied table", emptied)
places("function", places)
places("native function", print)
places("empty list", [])
places("list of nil", [nil])
places("empty tuple", ())
places("tuple of a zero", (0,))
places("empty set", set())
places("set of false", set([false]))

-- A metatable makes an empty table an object, which is true, unless its `__bool` returns `false`;
-- `__bool` decides for a table with entries too, and runs once for each test.
places("empty table with a metatable", setmetatable({}, {}))
places("table whose __bool is false", setmetatable({1}, {__bool = function(t) return false end}))
places("table whose __bool is true", setmetatable({}, {__bool = function(t) return true end}))
local calls = {n = 0}
local counted = setmetatable({}, {__bool = function(t)
  calls.n = calls.n + 1
  return false
end})
places("counted", counted)
print(calls.n)

-- `and` and `or` return one of their operands, and constants fold by the same rule.
local count = 0
count = count or 10
print(not 0, not "", not 0.0, 0 or "zero", "" and 1, nil or 0, count, 0 and 1, "a" and "b")
