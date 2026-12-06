-- The table library: each function, positions from 0 and ranges that stop before their end, a
-- table and a string that stand in for one through metamethods, a sort of more than 100 elements,
-- sorts by <, __lt, a Lua order function, and a native one, and the errors of bad arguments,
-- lengths, positions, ranges, and order functions, caught by `pcall`.
local t = table.create(8, 2)
for i = 0, 8 do table.insert(t, i * 5 % 8) end
table.insert(t, 0, -1)
table.insert(t, #t, 9)
print(#t, table.concat({"a", "b", "c"}, ", ", 1), table.unpack(t, 2, 6))
print(table.remove(t), table.remove(t, 0), table.remove(t, 3), table.remove({}), #t)
print(table.unpack(table.move(t, 0, 4, 2)), table.unpack(table.move(t, 2, 6, 0, {})))
local p = table.pack(1, nil, "x")
print(p.n, table.unpack(p, 0, p.n), table.unpack("abc", 0, 2), select("#", table.unpack({}, 0, 99)))
table.sort(t)
print(table.unpack(t))
table.sort(t, function(x, y) return x > y end)
print(table.unpack(t))
local big, x = {}, 7
for i = 0, 120 do x = (x * 75 + 74) % 65537 big[i] = x % 50 end
table.sort(big)
print(big[0], big[60], big[119])
local v, objs = {__lt = function(a, b) return a[0] < b[0] end}, {}
for i = 0, 6 do objs[i] = setmetatable({i * 3 % 5}, v) end
table.sort(objs)
print(objs[0][0], objs[5][0])
local back = {"b", "c", "a"}
local proxy = setmetatable({}, {__index = back, __newindex = back, __len = function() return #back end})
table.insert(proxy, 1, "d")
table.sort(proxy)
print(table.concat(proxy, "-"), table.remove(proxy, 0), table.concat(back), table.unpack(proxy, 1))
local huge = setmetatable({}, {__index = back, __newindex = back, __len = function() return 2147483647 end})
local float = setmetatable({}, {__len = function() return 2.0 end})
local fails = setmetatable({}, {__index = function() error("no read") end, __len = function() return 2 end})
for case in [
  {table.create, -1}, {table.create, 0, 1 << 31}, {table.create, 1.5}, {table.concat, 1},
  {table.concat, {1}}, {table.concat, {}, "", 0, 1}, {table.concat, "abc"}, {table.concat, {"a"}, {}},
  {table.insert, t, -1, 0}, {table.insert, t, #t + 1, 0}, {table.insert, t}, {table.insert, t, 0, 1, 2},
  {table.remove, t, #t + 1}, {table.remove, {}, -2}, {table.remove, "abc"}, {table.insert, float, 1},
  {table.move, {}, -1, 9223372036854775807, 0}, {table.move, {1, 2}, 0, 2, 9223372036854775806},
  {table.move, {}, 0, 1}, {table.move, {}, 0, 1, 0, 2}, {table.unpack, {}, 0, 1 << 31},
  {table.unpack, {}, -9223372036854775807 - 1, 9223372036854775807}, {table.unpack, fails},
  {table.sort, huge}, {table.sort, {1, 2}, 3}, {table.sort, {1, "x"}}, {table.sort, {{}, {}}},
  {table.sort, {1, 2, 3, 4, 5}, function() return true end}, {table.sort, {3, 1, 2}, rawequal},
  {table.sort, {3, 1, 2}, function() error("order") end}, {table.pack}, {table.unpack}
] do
  print(pcall(table.unpack(case)))
end
