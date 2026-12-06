-- Lists, tuples, and sets beside tables (ADR-0025, ADR-0026, ADR-0050): their literals, lengths,
-- and indexes, `in`, `==`, the orderings, `+`, `*`, and the set operators, tuples as keys by value,
-- the generic `for` over each, the metamethods of their elements, and the loop collector freeing a
-- list that holds itself. Lua 5.5 has no counterpart to compare with, so collections.out holds the
-- output written from the language spec's "Lists, tuples, and sets", which the conformance runner
-- compares with what this script prints. `set` is the base library's, built ahead of the
-- collection libraries of M3.15 (ADR-0055).

-- A list holds `nil` and has an exact length; a negative index counts from the end.
local xs = [3, 1, 2, nil]
print(type(xs), type((1,)), type(set()), #xs, xs[0], xs[-1], xs[-2])
local primes = [2, 3, 5, 7]
for i = 0, #primes do
  print(i, primes[i])
end
xs[-1] = 4
print(#xs, xs[3], #(), #(9,))

-- `in` tests a list's or a tuple's values and a set's members; `==` compares by value.
print(3 in [1, 2, 3], 4 in (1, 2, 3), nil in [nil], "b" in set(["a", "b"]), 2 not in set([1]))
print([1, 2] == [1, 2.0], [1] == (1,), (1, [2]) == (1, [2]), set([1, 2]) == set([2, 1]), [1] != [1])

-- Lists and tuples order by their first unequal elements, then by length; sets as subsets.
print([1, 2] < [1, 3], [1, 2] <= [1, 2], [2] > [1, 5], (1, "a") < (1, "b"), [1] < [1, 0])
print(set([1]) < set([1, 2]), set([1]) < set([1]), set([3]) <= set([1, 2]))

-- `+` joins, `*` repeats, and `|`, `&`, `-`, and `^` combine sets.
local joined = [1] + [2, 3]
local repeated = (0, 1) * 3
print(#joined, joined[-1], #repeated, repeated[4], #([1] * 0), #(2 * [5]))
local a, b = set([1, 2, 3]), set([3, 4])
print(#(a | b), #(a & b), #(a - b), #(a ^ b), 4 in a | b, 3 in a - b)

-- Equal tuples are one key, `nil` and floats with integer values included.
local seen = {}
seen[(1, 2)] = "first"
seen[(1.0, 2)] = "second"
seen[(nil, 0)] = "none"
local keys = 0
for k, v in next, seen do
  keys = keys + 1
end
print(seen[(1, 2)], seen[(nil, 0.0)], seen[(2, 1)], keys)

-- A generic `for` visits a collection's values, `nil` included, and a set's members.
local values, n = {}, 0
for v in [10, nil, 30] do
  values[n] = "none" if v == nil else v
  n = n + 1
end
print(n, values[0], values[1], values[2])
local total = 0
for v in set([1, 2, 3, 3]) do
  total = total + v
end
for v in (4, 5) do
  total = total + v
end
print(total)

-- Elements compare with their metamethods: each pair of different tables calls `__eq`.
local calls = 0
local point = {}
point.__eq = function(p, q)
  nonlocal calls
  calls = calls + 1
  return p.x == q.x
end
local function at(x)
  return setmetatable({x = x}, point)
end
print([at(1), at(2)] == [at(1), at(2)], at(2) in [at(1), at(2)], (at(3),) == (at(4),), calls)

-- Nested lists and tuples order as one level does. Each level finds its first pair that isn't equal
-- by `==`, so `__eq` runs once more at each level down, and only the innermost pair calls `__lt` or
-- `__le`; `>` and `>=` run as `<` and `<=` with their operands swapped. `[[` starts a long string,
-- so a list whose first element is a list takes a space: `[ [high] ]` is a list, and `[[high]]` is
-- the string "high".
local trace = ""
local function note(call)
  nonlocal trace
  trace = call if trace == "" else trace + " " + call
end
local function traced()
  nonlocal trace
  local calls = trace
  trace = ""
  return calls
end
local ranked = {}
ranked.__lt = function(x, y)
  note(f"{x.n}<{y.n}")
  return x.n < y.n
end
ranked.__le = function(x, y)
  note(f"{x.n}<={y.n}")
  return x.n <= y.n
end
ranked.__eq = function(x, y)
  note(f"{x.n}=={y.n}")
  return x.n == y.n
end
local function rank(n)
  return setmetatable({n = n}, ranked)
end
local high, low, five, other = rank(2), rank(1), rank(5), rank(5)
print([[high]] < [[low]], type([[high]]))
local high2, low2, high3, low3 = [ [high] ], [ [low] ], [ [ [high] ] ], [ [ [low] ] ]
print(high2 < low2, traced(), high2 <= low2, traced())
print(high2 > low2, traced(), high2 >= low2, traced())
print(high3 < low3, traced(), high3 <= low3, traced())
print(high3 > low3, traced(), high3 >= low3, traced())
print([ ((high,),) ] < [ ((low,),) ], traced(), [ (high,) ] >= [ (low,) ], traced())
-- When `__eq` finds a pair equal, the next pair decides, or the lengths when there is none.
print([ [five, 1] ] < [ [other, 2] ], traced(), [ [ [five, 1] ] ] < [ [ [other, 2] ] ], traced())
local five3, other3 = [ [ [five] ] ], [ [ [other] ] ]
print(five3 < other3, five3 <= other3, five3 > other3, five3 >= other3, traced())
print([ [five] ] < [ [other], 0 ], traced(), [ [five], 0 ] <= [ [other] ], traced())

-- A list that holds itself, and a list held by a tuple it holds, stay until a collection.
local cache = setmetatable({}, {__mode = "v"})
local loop = [nil]
loop[0] = loop
cache[0] = loop
local box = [nil]
box[0] = (box,)
cache[1] = box
loop, box = nil, nil
print(cache[0] == nil, cache[1] == nil)
collectgarbage()
print(cache[0] == nil, cache[1] == nil)
