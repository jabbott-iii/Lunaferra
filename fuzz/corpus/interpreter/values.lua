-- Values: lists, tuples, and sets and their operators, negative indexes, f-strings, varargs,
-- closures that share cells, numeric and generic `for` loops, `goto`, `load` with a reader and an
-- environment, and the conversions of `tostring` and `tonumber`.
local l, p, s = [1, 2.5, "x"], (1, [2]), set([1, 2, 3])
l[-1] = l[0] + l[-2]
print(#(l + l), #(l * 2), #(p + p), #(s | set([4])), #(s & set([1])), #(s ^ set([1, 5])), #(s - set([2])), 2 in s)
print(#l, l[-3], p[1][0], [0] * 3 == [0, 0, 0], (1, 2) < (1, 3), [[]] == [[]], 2 in l)
local function counter()
  local n = 0
  return function() nonlocal n n = n + 1 return n end, function() return n end
end
local up, get = counter()
up() up()
local function va(...) return select("#", ...), ... end
print(get(), va(), va(nil, nil), f"{l[0]!r} {p[0]} {get()} {"inner"}")
for i = 10, 0, -3 do l = l + [i] end
for i = 0.5, 2 do l = l + [i] end
for k, v in pairs({a = 1, b = 2, 3}) do l = l + [k] end
for i, v in ipairs({4, 5}) do l = l + [v] end
local i = 0
::top::
i = i + 1
if i < 5 then goto top end
local parts, n = ["return ", "...", " + 1"], -1
local chunk = load(function() nonlocal n n = n + 1 return parts[n] if n < #parts else nil end)
print(chunk(41), load("return x", "=env", "t", {x = 1})(), load("x = = 1"))
print(tostring(1e15), tostring(2**63), tonumber("0x10"), tonumber("z", 36), tonumber("1e1"), 7 // 2, 7.0 // 2)
print(math, 1 << 64, -1 >> 1, pcall(function() return 3 / 0 end), 2**53 + 1.0 == 2**53)
print("done")
