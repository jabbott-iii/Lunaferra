-- Finalizers by reference counting (ADR-0018): a table that `setmetatable` marked, because its
-- metatable had `__gc` then, is finalized at the first safe point after its last reference goes,
-- with no `collectgarbage()`, where PUC-Rio Lua 5.5.1 waits for its collector. The script shows
-- the order of finalizers, a finalizer that brings its table back, a table marked again, an error
-- in a finalizer, which becomes a warning, and the finalizers that run when the state is dropped,
-- in the reverse of the order their tables were marked. Lua 5.5 has no counterpart to compare
-- with, so finalizers.out holds the output written from the memory spec. The conformance runner
-- writes each warning into the output as `lua -W` writes it to standard error (ADR-0055).

local gc = {__gc = function(o) print("finalize", o.name) end}

-- A finalizer runs right after the statement that drops the last reference.
local a = setmetatable({name = "a"}, gc)
print("before")
a = nil
print("after")

-- Tables whose counts reach 0 together are finalized in the order they reached it.
local b = setmetatable({name = "b"}, gc)
local c = setmetatable({name = "c"}, gc)
local pair = {b, c}
b, c = nil, nil
pair = nil
print("after the pair")

-- A finalizer that stores its table brings it back, and it isn't finalized again unless
-- `setmetatable` marks it again.
local saved = {}
local resurrect = {__gc = function(o)
  print("finalize", o.name)
  saved.o = o
end}
local d = setmetatable({name = "d"}, resurrect)
d = nil
print("back", saved.o.name)
saved.o = nil
print("gone without a finalizer")
local e = setmetatable({name = "e"}, resurrect)
e = nil
setmetatable(saved.o, resurrect)
saved.o = nil
saved.o = nil
print("e is gone")

-- A finalizer that a finalizer queues waits for it to return.
local inner = setmetatable({name = "inner"}, gc)
local holder = {name = "outer", inner = inner}
inner = nil
setmetatable(holder, {__gc = function(o)
  print("finalize", o.name)
  o.inner = nil
  print("outer done")
end})
holder = nil

-- `__gc` is read when the table is finalized: a metatable that lost it calls nothing, and one
-- set after `setmetatable` marks nothing.
local lost = {__gc = function(o) print("never") end}
local f = setmetatable({}, lost)
lost.__gc = nil
f = nil
local late = {}
local g = setmetatable({}, late)
late.__gc = function(o) print("never") end
g = nil
print("no finalizers ran")

-- An error in a finalizer stops it and becomes a warning; the script goes on.
local broken = setmetatable({}, {__gc = function(o)
  local missing = nil
  print("finalizing broken")
  return missing.field
end})
broken = nil
local uncallable = setmetatable({}, {__gc = 42})
uncallable = nil
print("the errors became warnings")

-- The tables still marked when the state is dropped are finalized then, the last marked first,
-- and a finalizer that runs then marks no table.
global survivors = {}
survivors.one = setmetatable({name = "marked first"}, gc)
survivors.two = setmetatable({name = "marked second"}, gc)
survivors.three = setmetatable({name = "marked third, marks none"}, {__gc = function(o)
  print("finalize", o.name)
  setmetatable({name = "never finalized"}, gc)
end})
print("the end of the script")
