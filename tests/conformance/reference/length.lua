-- The Lua 5.5 twin of ../length.lua. Each table has the same entries as the script's, with every
-- integer key one higher, and is built the same way: the same constructors, then the same
-- assignments in the same order, so that `#` meets the same table. Each length is the same number
-- in both languages: a border n of the script's table, where t[n - 1] isn't nil and t[n] is, is a
-- border n of the twin's, where t[n] isn't nil and t[n + 1] is. Each loop runs over the same keys,
-- one higher, so its bounds differ from the script's. `cargo xtask record` runs this script on
-- PUC-Rio Lua 5.5.1 and saves what it prints to length.out. Its header has as many lines as the
-- script's, so each statement stays on the same line in both.

-- Constructors, whose positional fields fill the array part.
print(#{}, #{10}, #{10, 20, 30}, #{nil}, #{10, nil}, #{nil, 20})
print(#{10, nil, 30}, #{nil, nil, 30}, #{10, 20, nil}, #{nil, 20, nil})
print(#{10, nil, 30, nil, 50}, #{10, 20, nil, nil, 50, nil}, #{nil, 20, 30, 40})
print(#{nil, nil, nil, nil, nil, nil, nil, 80}, #{x = 1}, #{10, 20, x = 1, y = 2})

-- A sequence built by assignment, then emptied from its end.
local t = {}
for i = 1, 10 do
  t[i] = i - 1
end
print(#t)
for i = 10, 1, -1 do
  t[i] = nil
  print(#t)
end

-- Appends with `a[#a + 1] = v`, then holes in the middle.
local a = {}
for i = 1, 20 do
  a[#a + 1] = i - 1
end
print(#a)
a[11] = nil
print(#a)
a[20] = nil
print(#a)
a[6] = nil
a[19] = nil
print(#a)
a[18] = nil
a[17] = nil
a[16] = nil
a[15] = nil
print(#a)

-- Tables whose border is in the hash part: the array part is full, and the next key is in the
-- hash part, where the constructor left room for it.
local h = {x = 1, y = 2, z = 3}
h[1] = 10
print(#h)
h[2] = 20
print(#h)
local g = {10, 20, x = 1, y = 2, z = 3}
g[3] = 30
print(#g)
g[4] = 40
print(#g)

-- A key past the array part's end, which makes a rehash grow the array part past it.
local s = {10, 20, nil}
s[6] = 60
print(#s)

-- An array part that a rehash finds almost empty and removes, moving its last entry to the hash
-- part.
local w = {1, 2, 3, 4, 5, 6, 7, 8}
for i = 1, 7 do
  w[i] = nil
end
w[101] = 1
print(#w)
w[1] = 1
print(#w)

-- Integer keys in the hash part, two of them deleted before more are added. The table grows when
-- its twin's does, because it fills the same nodes.
local p = {}
p[10] = 1
p[20] = 1
p[30] = 1
p[40] = 1
p[20] = nil
p[30] = nil
p[1] = 1
print(#p)
p[3] = 1
print(#p)
p[4] = 1
p[6] = 1
print(#p)
