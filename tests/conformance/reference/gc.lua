-- The Lua 5.5 twin of ../gc.lua. It writes `~=` for the script's `!=`, and numbers its array
-- slots and loops from 1 where the script does from 0. It looks at weak tables and finalizers
-- only after `collectgarbage()`, so it prints what the script prints although Lunaferra frees
-- values outside loops earlier (ADR-0018), and it prints no table, which `tostring` writes as an
-- address on PUC-Rio. Every loop is built inside a function that returns, so no register of the
-- main chunk holds a part of it, on PUC-Rio or on Lunaferra. `cargo xtask record` runs this script
-- on PUC-Rio Lua 5.5.1 and saves what it prints to gc.out. Its header has as many lines as the
-- script's, so each statement stays on the same line in both.

local seen = setmetatable({}, {__mode = "v"})

local function count(t)
  local n = 0
  local key = next(t)
  while key ~= nil do
    n = n + 1
    key = next(t, key)
  end
  return n
end

-- A table that refers to itself.
local function self_loop()
  local t = {}
  t.self = t
  seen.self = t
end
self_loop()
print(seen.self ~= nil)
collectgarbage()
print(seen.self)

-- A parent and children that refer back to it, and a doubly linked list of 100 nodes.
local function family()
  local parent = {children = {}}
  for i = 1, 3 do
    parent.children[i] = {parent = parent}
  end
  seen.parent = parent
  seen.child = parent.children[2]
  local head = {}
  local node = head
  for i = 1, 99 do
    local next_node = {previous = node}
    node.next = next_node
    node = next_node
  end
  seen.head, seen.tail = head, node
end
family()
collectgarbage()
print(seen.parent, seen.child, seen.head, seen.tail)

-- A loop through a closure: the function's upvalue holds the table that holds it.
local function closure_loop()
  local t = {}
  t.f = function() return t end
  seen.closure = t.f
  seen.closure_table = t
end
closure_loop()
collectgarbage()
print(seen.closure, seen.closure_table)

-- A class whose `__index` is itself, and an instance of it.
local function class_loop()
  local Class = {}
  Class.__index = Class
  function Class.name() return "instance" end
  local object = setmetatable({}, Class)
  seen.class, seen.object = Class, object
  return object.name()
end
print(class_loop())
collectgarbage()
print(seen.class, seen.object)

-- A loop that a local still reaches survives every collection.
local kept = {}
kept.self = kept
seen.kept = kept
collectgarbage()
collectgarbage()
print(seen.kept == kept, rawequal(kept.self, kept))

-- An ephemeron table: a value that refers back to its own key keeps neither alive, but a key that
-- something else holds keeps its value.
local ephemerons = setmetatable({}, {__mode = "k"})
local held_key = {}
local function ephemeron_loops()
  local key = {}
  ephemerons[key] = {key = key}
  seen.ephemeron_value = ephemerons[key]
  ephemerons[held_key] = {key = held_key}
  seen.held_value = ephemerons[held_key]
end
ephemeron_loops()
print(count(ephemerons))
collectgarbage()
print(count(ephemerons), seen.ephemeron_value, seen.held_value == ephemerons[held_key])

-- Finalizers of a loop run once `collectgarbage()` finds it, in the reverse of the order their
-- tables were marked, and a finalized table leaves weak values before its finalizer runs, but
-- stays a weak key until the collection after it (§2.5.4 of the manual).
local weak_keys = setmetatable({}, {__mode = "k"})
local function finalized_loop()
  local gc = {__gc = function(o)
    print("finalize", o.name, seen.finalized == o, weak_keys[o])
  end}
  local first = setmetatable({name = "marked first"}, gc)
  local second = setmetatable({name = "marked second"}, gc)
  first.other, second.other = second, first
  seen.finalized = first
  weak_keys[first] = "a weak key"
end
finalized_loop()
print("before the collection")
collectgarbage()
print("after the collection", count(weak_keys))
collectgarbage()
print("after the next", count(weak_keys))

-- The options that report the collector's state.
print(collectgarbage("isrunning"), collectgarbage("stop"), collectgarbage("isrunning"))
print(collectgarbage("restart"), collectgarbage("isrunning"), type(collectgarbage("count")))
-- The standalone `lua` starts in generational mode and a library state in incremental mode, so the
-- script sets a mode before it prints one.
collectgarbage("generational")
print(collectgarbage("incremental"), collectgarbage("incremental"))
print(collectgarbage("collect"), collectgarbage())
