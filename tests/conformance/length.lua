-- The lengths of tables with and without holes. `#t` gives a border of `t`: an n where t[n - 1]
-- isn't nil and t[n] is, or 0 when t[0] is nil. A table with holes has several borders, and `#t`
-- gives the one PUC-Rio Lua 5.5.1 gives for the same table with every integer key one higher, so
-- each table here is built the way its twin's is: the same constructors, then the same assignments
-- in the same order. The conformance runner (M2.14) will compare what this script prints with
-- reference/length.out, which PUC-Rio Lua 5.5.1 printed for its twin, reference/length.lua. Until
-- then, `crates/vm/tests/tables.rs` builds the same tables through the VM's API. The script uses
-- only `print` and operators, so that it can run as soon as the base library does.

-- Constructors, whose positional fields fill the array part.
print(#{}, #{10}, #{10, 20, 30}, #{nil}, #{10, nil}, #{nil, 20})
print(#{10, nil, 30}, #{nil, nil, 30}, #{10, 20, nil}, #{nil, 20, nil})
print(#{10, nil, 30, nil, 50}, #{10, 20, nil, nil, 50, nil}, #{nil, 20, 30, 40})
print(#{nil, nil, nil, nil, nil, nil, nil, 80}, #{x = 1}, #{10, 20, x = 1, y = 2})

-- A sequence built by assignment, then emptied from its end.
local t = {}
for i = 0, 10 do
  t[i] = i
end
print(#t)
for i = 9, -1, -1 do
  t[i] = nil
  print(#t)
end

-- Appends with `a[#a] = v`, then holes in the middle.
local a = {}
for i = 0, 20 do
  a[#a] = i
end
print(#a)
a[10] = nil
print(#a)
a[19] = nil
print(#a)
a[5] = nil
a[18] = nil
print(#a)
a[17] = nil
a[16] = nil
a[15] = nil
a[14] = nil
print(#a)

-- Tables whose border is in the hash part: the array part is full, and the next key is in the
-- hash part, where the constructor left room for it.
local h = {x = 1, y = 2, z = 3}
h[0] = 10
print(#h)
h[1] = 20
print(#h)
local g = {10, 20, x = 1, y = 2, z = 3}
g[2] = 30
print(#g)
g[3] = 40
print(#g)

-- A key past the array part's end, which makes a rehash grow the array part past it.
local s = {10, 20, nil}
s[5] = 60
print(#s)

-- An array part that a rehash finds almost empty and removes, moving its last entry to the hash
-- part.
local w = {1, 2, 3, 4, 5, 6, 7, 8}
for i = 0, 7 do
  w[i] = nil
end
w[100] = 1
print(#w)
w[0] = 1
print(#w)

-- Integer keys in the hash part, two of them deleted before more are added. The table grows when
-- its twin's does, because it fills the same nodes.
local p = {}
p[9] = 1
p[19] = 1
p[29] = 1
p[39] = 1
p[19] = nil
p[29] = nil
p[0] = 1
print(#p)
p[2] = 1
print(#p)
p[3] = 1
p[5] = 1
print(#p)
