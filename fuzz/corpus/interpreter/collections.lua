-- The list, tuple, and set libraries: each function, constructors from each kind of collection,
-- positions from 0 and slices cut to fit, a stable sort of more than 100 elements by `<`, by a key,
-- and in reverse, an `__eq` and a key that change the list they search or sort, the text of
-- collections that hold themselves or nest past 200 levels, `string.join`, `ipairs` and `pairs` of
-- a list, and the errors of bad arguments, missing values, and unhashable members, caught by `pcall`.
local xs = list((3, 1, 2))
xs:append(4)
xs:extend({5, 6})
xs:extend(set([7]))
xs:insert(0, 0)
xs:insert(-1, 9)
list.insert(xs, 100, 8)
print(xs, #xs, xs:pop(), xs:pop(0), xs:pop(-2), xs:index(2), xs:index(2, 1, -1), xs:count(1))
xs:remove(7)
xs:reverse()
print(xs, xs:copy(), xs:slice(1, -1), xs:slice(-100, 100), xs:unpack(2, 4))
local big, x = [], 7
for i = 0, 120 do
  x = (x * 75 + 74) % 65537
  big:append(x % 50)
end
big:sort()
print(big[0], big[-1], #big)
big:sort(function(v) return -v end)
print(big[0], big[-1])
local keyed = [(2, "a"), (1, "b"), (2, "c"), (1, "d")]
keyed:sort(function(p) return p[0] end, true)
print(keyed)
local mt = {}
local ts
mt.__eq = function() ts:pop() return false end
ts = [setmetatable({}, mt), setmetatable({}, mt), setmetatable({}, mt)]
print(pcall(ts.index, ts, setmetatable({}, mt)), #ts)
local ys = [3, 1, 2]
print(pcall(ys.sort, ys, function(v) ys:append(v) return v end), ys)
print(pcall(ys.sort, ys, function(v) return ys[0] end), ys)
print(pcall(ys.sort, ys, function(v) error("key") end), pcall(ys.sort, ys, 5), ys)
local t = tuple([5, 6, 5, nil])
print(t:index(5, 1), t:count(5), t:count(nil), t:slice(1), t:unpack(-2), pcall(t.index, t, 7))
local s = set([1, 2, 3])
s:add(4)
s:remove(1)
s:discard(9)
print(#s, 1 in s, pcall(s.remove, s, 1))
local u = s:union([5], (6,), {7}, set([8]))
print(#u, #s:intersection({2, 3}), #s:difference([2]), #s:symmetric_difference(set([3, 9])))
print(s:issubset(u), u:issuperset(s), s:isdisjoint([10]), s:copy() == s, s:pop() in u)
print(pcall(s.add, s, []), pcall(s.union, s, 5), pcall(set, [nil]), pcall(set.pop, set()))
s:clear()
local me = [1, "a", (2,), set(), nil, true, 2.5]
me:append(me)
local box = ([], set([1]))
box[0]:append(box)
print(me, box, f"{me!r}", tostring((1,)))
local deep = []
for i = 0, 210 do
  deep = [deep]
end
print(pcall(tostring, deep))
print((", "):join(["a", "b"]), ("-"):join(set(["x"])), (""):join({}), pcall(string.join, ",", [1]))
for i, v in ipairs([nil, 2]) do
  print(i, v)
end
for i, v in pairs((7,)) do
  print(i, v)
end
print(rawlen(me), rawlen(box), rawlen(set([1, 2])))
print(pcall(list, 5), pcall(tuple, "x"), pcall(list.append, (1,), 2), pcall(list.insert, [], "a", 1))
print(pcall(list.pop, []), pcall(list.pop, [1], 5), pcall(list.remove, [1], 2), select("#", ([0] * 99):unpack()))
