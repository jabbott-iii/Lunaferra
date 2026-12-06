-- The Lua 5.5 twin of ../table.lua. It passes each position that counts from 0 in the script as
-- one that counts from 1, i + 1, and each end of a range, which the script's ranges stop before,
-- as the last position the range covers, which keeps its number. It gives each element of a table
-- the script builds a key 1 more, runs each numeric for over the same values, and its show prints
-- the index in concat's error less 1, so each line prints what the script's prints, with the
-- chunk name `table.lua` and the lines of this file, which keeps the script's statements line for
-- line. It joins strings with `..` where the script joins them with `+`, and appends with
-- `t[#t + 1]` where the script appends with `t[#t]`. `cargo xtask record` runs this script on
-- PUC-Rio Lua 5.5.1 and saves what it prints to table.out. The comments above each group of calls
-- are the script's, word for word, and say what the group checks.

-- show prints what pcall returned, and seq prints the elements of a sequence, from position 0 to
-- before its length.
local function show(ok, result) if type(result) == "string" then result = string.gsub(result, "at index (%-?%d+)", function(i) return "at index " .. (tonumber(i) - 1) end) end print(ok, result) end
local function seq(t) print(#t, table.unpack(t)) end

-- create makes an empty table with room for a sequence and for other keys, from 0 to 2^31 - 1
-- each, and refuses any other size.
local made = table.create(4)
print(type(made), #made, next(made))
made = table.create(0, 3)
made.a = 1
print(#made, made.a)
print(next(table.create(0)), #table.create(3, 0))
show(pcall(table.create, -1))
show(pcall(table.create, 2147483648))
show(pcall(table.create, 0, -1))
show(pcall(table.create, 0, 2147483648))
show(pcall(table.create, 1.5))
show(pcall(table.create))

-- concat joins strings from position i to before j, with sep between them, and the empty string
-- for an empty range; every element in the range must be a string.
local words = {"alpha", "beta", "gamma", "delta"}
print(table.concat(words))
print(table.concat(words, ", "))
print(table.concat(words, "-", 2))
print(table.concat(words, "-", 2, 3))
print(table.concat(words, "-", 3, 3))
print("[" .. table.concat(words, "-", 4, 3) .. "]")
print("[" .. table.concat(words, "-", 4, 1) .. "]")
print("[" .. table.concat({}) .. "]")
print(table.concat({[-1] = "x", [0] = "y", "z"}, "", -1, 1))
show(pcall(table.concat, {"a", {}, "c"}))
show(pcall(table.concat, {"a", "b"}, "", 1, 3))
show(pcall(table.concat, words, {}))
show(pcall(table.concat, {}, "", 0.5))
show(pcall(table.concat))
show(pcall(table.concat, "abc"))
show(pcall(function() local s = table.concat({true}) end))

-- insert appends without a position, and inserts at a position from 0 to #t, moving the elements
-- from there on up by one; any other position, and any other number of arguments, is an error.
local t = {10, 20, 30}
table.insert(t, 40)
seq(t)
table.insert(t, 1, 5)
seq(t)
table.insert(t, 3, 15)
seq(t)
table.insert(t, #t + 1, 50)
seq(t)
show(pcall(table.insert, t, #t + 2, 0))
show(pcall(table.insert, t, 0, 0))
show(pcall(table.insert, t, 1, 1, 2))
show(pcall(table.insert, t))
show(pcall(table.insert, nil, 1))
show(pcall(table.insert, t, 1.5, 0))
show(pcall(function() table.insert({}, 1, 1, 2) end))

-- remove takes out the element at a position from 0 to #t, the last by default, moves the
-- elements after it down by one, and returns it, which at #t is the nil there. It doesn't check a
-- position of #t - 1, so on an empty table it removes the key -1.
t = {"a", "b", "c", "d", "e"}
print(table.remove(t), #t)
print(table.remove(t, 1), #t)
seq(t)
print(table.remove(t, 2), #t)
seq(t)
print(table.remove(t, #t + 1), #t)
print(table.remove({}), table.remove({}, 1))
local negative = {[0] = "minus one", [-1] = "minus two"}
print(table.remove(negative, 0), negative[0], negative[-1])
show(pcall(table.remove, t, #t + 2))
show(pcall(table.remove, t, 0))
show(pcall(table.remove, {}, 2))
show(pcall(table.remove, {}, -1))
show(pcall(table.remove, 1))

-- move copies a1[f] to a1[e - 1] into a2 from a2[t] on, into a1 itself when a2 is missing or nil,
-- and returns a2. It copies backward when the ranges overlap with t past f, so nothing is copied
-- over before it is read.
local a = {1, 2, 3, 4, 5}
print(table.move(a, 1, 3, 3) == a)
seq(a)
a = {1, 2, 3, 4, 5}
table.move(a, 3, 5, 1)
seq(a)
local b = table.move({1, 2, 3}, 1, 3, 2, {"x"})
seq(b)
print(#table.move({1, 2}, 2, 0, 1, {}))
print(table.move(a, 1, 0, 1, nil) == a)
show(pcall(table.move, {}, 0, 9223372036854775807, 1))
show(pcall(table.move, {1, 2}, 1, 2, 9223372036854775807))
show(pcall(table.move, {}, 1, 1))
show(pcall(table.move, {}, 1, 1, 1, 2))
show(pcall(table.move, 1, 1, 1, 1))

-- pack stores its arguments from position 0 on and their count in n, and unpack returns the
-- elements from position i to before j, nothing for an empty range, and refuses 2^31 elements or
-- more.
local packed = table.pack(1, nil, 3)
print(packed.n, packed[1], packed[2], packed[3], packed[4])
print(table.pack().n, next(table.pack(), "n"))
print(table.unpack({1, 2, 3}))
print(table.unpack({1, 2, 3}, 2))
print(table.unpack({1, 2, 3}, 1, 2))
print(table.unpack({1, 2, 3}, 3, 5))
print(select("#", table.unpack({1, 2, 3}, 4)), select("#", table.unpack({1, 2, 3}, 3, 0)))
print(table.unpack({[0] = "minus one", "zero"}, 0, 1))
print(table.unpack("abc"))
print(select("#", table.unpack({}, 1, 1000)))
show(pcall(table.unpack, {}, 1, 2147483648))
show(pcall(table.unpack, {}, -9223372036854775807, 9223372036854775807))
show(pcall(table.unpack, {}, 0.5))
show(pcall(table.unpack))
show(pcall(table.unpack, 1))

-- Each function reads through __index, writes through __newindex, and takes the length from
-- __len, so a table with these metamethods stands in for a sequence it holds no element of. move
-- compares two tables with __eq to choose its direction, and an error in a metamethod stops the
-- function.
local back = {"one", "two", "three"}
local proxy = setmetatable({}, {__index = back, __newindex = back, __len = function() return #back end})
print(table.concat(proxy, " "))
table.insert(proxy, 1, "zero")
table.insert(proxy, "four")
print(table.concat(back, " "))
print(table.remove(proxy, 2), table.concat(back, " "))
table.move(proxy, 1, 2, 3)
print(table.concat(back, " "))
table.sort(proxy)
print(table.concat(back, " "))
print(table.unpack(proxy, 2, 3))
local writes = {}
local logged = setmetatable({}, {__newindex = function(_, _, v) writes[#writes + 1] = v end})
table.move({"p", "q", "r"}, 1, 3, 1, logged)
print(table.concat(writes, ","))
local same = {__eq = function() return true end}
local left, right = setmetatable({"l", "m", "n"}, same), setmetatable({}, {__eq = same.__eq, __newindex = function(_, _, v) writes[#writes + 1] = v end})
table.move(left, 1, 3, 2, right)
print(table.concat(writes, ","))
local ref = setmetatable({}, {__index = function() error("no read") end, __len = function() return 2 end})
show(pcall(table.concat, ref))
show(pcall(table.unpack, ref))
show(pcall(table.insert, setmetatable({}, {__len = function() return 2.5 end}), 1))
show(pcall(table.insert, setmetatable({}, {__len = function() return 0 end}), 1))
show(pcall(table.remove, setmetatable({}, {__index = back, __len = function() return 1 end})))
show(pcall(table.concat, setmetatable({}, {__len = function() return 0 end})))
show(pcall(table.sort, setmetatable({}, {__index = back, __newindex = back, __len = function() return 2147483647 end})))
show(pcall(table.insert, setmetatable({}, {__len = function() error("no length") end}), 1))
show(pcall(function() table.insert(setmetatable({}, {__len = function() return 2.5 end}), 1) end))

-- sort orders the elements from position 0 to before #t in place with <, or with an order
-- function, which returns whether its first argument goes before its second. Equal elements end
-- in the order PUC-Rio's algorithm leaves them, which isn't stable.
local numbers = {5, 2, 8, 1, 9, 3, 7, 4, 6, 0}
table.sort(numbers)
seq(numbers)
table.sort(numbers, function(x, y) return x > y end)
seq(numbers)
local names = {"pear", "fig", "apple", "kiwi", "banana", "cherry"}
table.sort(names)
print(table.concat(names, " "))
table.sort(names, function(x, y) return #x < #y end)
print(table.concat(names, " "))
local people = {}
for _, name in ipairs({"Ana", "Bo", "Cy", "Di", "Ed", "Flo", "Gus", "Hal", "Ivy", "Jo", "Kai", "Lu"}) do people[#people + 1] = {name = name, age = string.byte(name) % 3} end
table.sort(people, function(x, y) return x.age < y.age end)
local order = {}
for _, person in ipairs(people) do order[#order + 1] = person.name .. ":" .. tostring(person.age) end
print(table.concat(order, " "))
table.sort(people, function(x, y) return x.age > y.age end)
order = {}
for _, person in ipairs(people) do order[#order + 1] = person.name end
print(table.concat(order, " "))
local mixed = {3, 1.5, 2, -1, 2.0, 0.5}
table.sort(mixed)
seq(mixed)
local ties = {}
for i = 0, 39 do ties[#ties + 1] = {key = i % 4, id = i} end
table.sort(ties, function(x, y) return x.key < y.key end)
order = {}
for _, tie in ipairs(ties) do order[#order + 1] = tostring(tie.id) end
print(table.concat(order, " "))
local big, x = {}, 12345
for i = 0, 119 do x = (x * 1103515245 + 12345) % 2147483648 big[#big + 1] = x % 1000 end
table.sort(big)
local sorted = true
for i = 2, #big do sorted = sorted and big[i - 1] <= big[i] end
print(sorted, #big, big[1], big[61], big[120])
table.sort(big, function(x, y) return x > y end)
print(big[1], big[61], big[120])
local versions = {}
local version = {__lt = function(x, y) return x.n < y.n end}
for _, n in ipairs({3, 1, 2}) do versions[#versions + 1] = setmetatable({n = n}, version) end
table.sort(versions)
print(versions[1].n, versions[2].n, versions[3].n)
table.sort({})
table.sort({1})
print(pcall(table.sort, {3, 1, 2}, nil))
show(pcall(table.sort, {{}, {}}))
show(pcall(table.sort, {1, "x"}))
show(pcall(table.sort, {1, 2}, 3))
show(pcall(table.sort, {1, 2, 3, 4, 5}, function() return true end))
-- This order function puts the pivot, a 2, before every element, so the search down passes i.
show(pcall(table.sort, {2, 1, 1, 1, 2}, function(x, y) return x > 1 end))
show(pcall(table.sort, {3, 1, 2}, function(x, y) error("order") end))
show(pcall(table.sort))
show(pcall(function() table.sort({5, 4, 3, 2, 1, 6, 7}, function() return true end) end))
