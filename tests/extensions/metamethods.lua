-- The metamethods only Lunaferra has, and the ones whose results Python's truth tests:
-- `__contains`, which `in` and `not in` call with the container and then the key (ADR-0024),
-- `__add` reached from a string, since `+` joins only two strings (ADR-0023), and the results of
-- `__eq`, `__lt`, `__le`, and `__contains`, which a test of truth decides, `__bool` included
-- (ADR-0026). Lua 5.5 has no counterpart to compare with, so metamethods.out holds the output
-- written from the language spec. Until the conformance runner (M2.14) runs it,
-- `crates/vm/tests/scripts.rs` runs it through the VM (ADR-0048).

-- `__contains` gets the container, then the key, and its result's truth is the answer.
local seen = {}
local evens = {}
setmetatable(evens, {__contains = function(set, n)
  seen.set = rawequal(set, evens)
  return n % 2 == 0
end})
print(4 in evens, 3 in evens, 3 not in evens, seen.set)
local counts = setmetatable({}, {__contains = function(set, n) return n end})
print(0 in counts, 2 in counts)
-- Without `__contains`, `in` looks for the key itself, without `__index`.
local fallback = setmetatable({}, {__index = function(t, k) return true end})
print("x" in fallback, fallback.x)

-- `+` with a string and a table calls the table's `__add`.
local suffix = setmetatable({text = "!"}, {__add = function(a, b)
  return a + b.text if type(a) == "string" else a.text + b
end})
print("hello" + suffix, suffix + "?")

-- A comparison's metamethod may return any value, whose truth decides.
local Weird = {}
Weird.__eq = function(a, b) return 0 end
Weird.__lt = function(a, b) return "" end
Weird.__le = function(a, b) return setmetatable({}, {__bool = function(t) return true end}) end
local p, q = setmetatable({}, Weird), setmetatable({}, Weird)
print(p == q, p != q, p < q, p <= q, p > q, p >= q)
